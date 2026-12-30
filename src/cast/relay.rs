//! HTTP server on the LAN that hands the item being cast to the device. A TV can't open local files or the
//! loopback torrent stream, and can't send the headers or use the proxy a stream may need, so it asks here.
//! Paths start with a random token per item: other machines on the network can't guess them.

use super::{Item, Subtitle, subs};
use anyhow::{Context, Result, ensure};
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Real subtitle files are well under 1 MB.
const MAX_SUBS: usize = 4 * 1024 * 1024;

/// A local file can grow after the metadata check. Read one extra byte to distinguish
/// an exact fit from an oversized file without passing truncated cues to the TV.
async fn read_subtitle(reader: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    reader.take(MAX_SUBS as u64 + 1).read_to_end(&mut body).await?;
    ensure!(body.len() <= MAX_SUBS, "the file is too large");
    Ok(body)
}

/// An [`Item`] as the device sees it.
pub struct Media {
    pub url: String,
    pub mime: &'static str,
    pub title: String,
    pub start: f64,
    /// 0 if unknown.
    pub dur: f64,
    pub subs: Option<SubUrls>,
}

pub struct SubUrls {
    pub vtt: String,
    pub srt: String,
    pub lang: String,
}

struct Hosted {
    token: String,
    item: Item,
    cues: Vec<subs::Cue>,
    /// Closes when the item is replaced or the relay dropped.
    live: watch::Receiver<()>,
}

impl Hosted {
    async fn ended(&self) {
        let mut live = self.live.clone();
        while live.changed().await.is_ok() {}
    }
}

struct Shared {
    client: reqwest::Client,
    hosted: Mutex<Option<Arc<Hosted>>>,
}

/// Runs until dropped.
pub struct Relay {
    base: String,
    shared: Arc<Shared>,
    /// The other end of [`Hosted::live`].
    live: watch::Sender<()>,
    _server: JoinSet<()>,
}

impl Relay {
    pub async fn start(ip: IpAddr) -> Result<Self> {
        // No total timeout: a movie can take hours.
        let client = crate::addon::with_proxy(reqwest::Client::builder().connect_timeout(Duration::from_secs(15)))?.build()?;
        let shared = Arc::new(Shared { client, hosted: Mutex::new(None) });
        let listener = tokio::net::TcpListener::bind((ip, 0)).await.context("open a port for the TV")?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = axum::Router::new().route("/{token}/{file}", axum::routing::any(serve)).with_state(shared.clone());
        let mut server = JoinSet::new();
        server.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { base, shared, live: watch::Sender::new(()), _server: server })
    }

    /// Serve `item` instead of the one before. The second value says why its subtitles are missing, if they are.
    pub async fn host(&mut self, item: Item) -> Result<(Media, Option<String>)> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token)?;
        let token = data_encoding::HEXLOWER.encode(&token);
        let (cues, why) = match &item.subtitle {
            Some(s) => match tokio::time::timeout(Duration::from_secs(8), self.cues(s)).await {
                Ok(Ok(cues)) => (cues, None),
                Ok(Err(e)) => (vec![], Some(format!("casting without subtitles: {e:#}"))),
                Err(_) => (vec![], Some("casting without subtitles: they took too long to load".into())),
            },
            None => (vec![], None),
        };
        let at = |file: &str| format!("{}/{token}/{file}", self.base);
        let media = Media {
            // A playlist's segments are relative to its own URL, so the device opens that itself.
            url: if item.is_playlist() { item.source.clone() } else { at(&format!("video.{}", item.ext)) },
            mime: item.mime,
            title: item.title.clone(),
            start: item.start,
            dur: item.dur,
            subs: (item.subtitle.as_ref()).filter(|_| !cues.is_empty()).map(|s| SubUrls { vtt: at("subs.vtt"), srt: at("subs.srt"), lang: s.lang.clone() }),
        };
        let (live, watch) = watch::channel(());
        *self.shared.hosted.lock().unwrap() = Some(Arc::new(Hosted { token, item, cues, live: watch }));
        self.live = live;
        Ok((media, why))
    }

    async fn cues(&self, s: &Subtitle) -> Result<Vec<subs::Cue>> {
        let file = match crate::addon::safe_http_url(&s.source) {
            Some(url) => {
                let resp = self.shared.client.get(url).header(header::USER_AGENT, crate::addon::user_agent()).send().await?;
                crate::addon::complete_body(resp, MAX_SUBS).await?
            }
            None => {
                let meta = tokio::fs::metadata(&s.source).await?;
                ensure!(meta.is_file(), "expected a regular subtitle file");
                ensure!(meta.len() <= MAX_SUBS as u64, "the file is too large");
                read_subtitle(tokio::fs::File::open(&s.source).await?).await?
            }
        };
        let cues = subs::parse(&file, s.delay);
        ensure!(!cues.is_empty(), "only SRT and WebVTT files can be cast");
        Ok(cues)
    }
}

async fn serve(State(shared): State<Arc<Shared>>, Path((token, file)): Path<(String, String)>, method: Method, asked: HeaderMap) -> Response {
    let Some(hosted) = shared.hosted.lock().unwrap().clone().filter(|h| h.token == token) else { return StatusCode::NOT_FOUND.into_response() };
    let mut resp = match method {
        Method::OPTIONS => StatusCode::NO_CONTENT.into_response(),
        Method::GET | Method::HEAD => match file.as_str() {
            "subs.vtt" => ([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], subs::to_vtt(&hosted.cues)).into_response(),
            "subs.srt" => ([(header::CONTENT_TYPE, "text/srt; charset=utf-8")], subs::to_srt(&hosted.cues)).into_response(),
            _ => tokio::select! {
                r = video(&shared.client, &hosted.item, method.clone(), &asked) => r.map(|b| while_live(b, hosted)),
                _ = hosted.ended() => return StatusCode::NOT_FOUND.into_response(),
            },
        },
        _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
    };
    let h = resp.headers_mut();
    // A Chromecast reads the video and its subtitles from a web page, so both need CORS.
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, asked.get(header::ORIGIN).cloned().unwrap_or(HeaderValue::from_static("*")));
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("Content-Type, Accept-Encoding, Range"));
    h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"));
    // DLNA devices look for these before they allow seeking.
    h.insert("transferMode.dlna.org", HeaderValue::from_static("Streaming"));
    h.insert("contentFeatures.dlna.org", HeaderValue::from_static(super::dlna::FEATURES));
    if method == Method::HEAD {
        *resp.body_mut() = Body::empty();
    }
    resp
}

/// Passes `body` on until `hosted` ends. A task of its own reads it: a paused TV stops taking data, and then the server
/// wouldn't look at the body again, keeping its source (maybe the only connection a host allows) open.
fn while_live(body: Body, hosted: Arc<Hosted>) -> Body {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        let mut data = body.into_data_stream();
        let pass = async {
            while let Some(chunk) = data.next().await {
                if tx.send(chunk).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            _ = pass => {}
            _ = hosted.ended() => {}
            _ = tx.closed() => {}
        }
    });
    Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
}

/// The item's bytes, or the range of them the headers in `asked` name.
async fn video(client: &reqwest::Client, item: &Item, method: Method, asked: &HeaderMap) -> Response {
    let Some(url) = crate::addon::safe_http_url(&item.source) else { return local(item, method, asked).await };
    let mut up = client.get(url);
    if !item.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
        up = up.header(header::USER_AGENT, crate::addon::user_agent());
    }
    for (k, v) in &item.headers {
        up = up.header(k, v);
    }
    for k in [header::RANGE, header::IF_RANGE] {
        if let Some(v) = asked.get(&k) {
            up = up.header(k, v);
        }
    }
    match up.send().await {
        Ok(r) => {
            let mut h = HeaderMap::new();
            for k in [header::CONTENT_LENGTH, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::ETAG, header::LAST_MODIFIED] {
                if let Some(v) = r.headers().get(&k) {
                    h.insert(k, v.clone());
                }
            }
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(item.mime));
            (r.status(), h, Body::from_stream(r.bytes_stream())).into_response()
        }
        Err(e) => {
            crate::elog!("cast: {e}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

async fn local(item: &Item, method: Method, asked: &HeaderMap) -> Response {
    let mut ask = Request::new(Body::empty());
    *ask.method_mut() = method;
    *ask.headers_mut() = asked.clone();
    let mut file = tower_http::services::ServeFile::new(&item.source);
    match file.try_call(ask).await {
        Ok(mut r) => {
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(item.mime));
            r.map(Body::new).into_response()
        }
        // Moved, deleted or unmounted since: not a server fault the TV should retry.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::NotADirectory) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            crate::elog!("cast: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn online_subtitles_require_a_complete_response_even_if_a_cue_parses() {
        let app = axum::Router::new().route("/{total}", axum::routing::get(|Path(total): Path<String>| async move {
            let cue = "1\n00:00:01,000 --> 00:00:02,000\nHi\n";
            let size = if total == "complete" { cue.len() } else { 999 };
            (StatusCode::PARTIAL_CONTENT, [("content-range", format!("bytes 0-{}/{size}", cue.len() - 1))], cue)
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut relay = Relay::start(std::net::Ipv4Addr::LOCALHOST.into()).await.unwrap();
        for (path, complete) in [("partial", false), ("complete", true)] {
            let mut item = Item::new("movie.mp4", "mp4", vec![], "Movie").unwrap();
            item.subtitle = Some(Subtitle { source: format!("{base}/{path}"), lang: "en".into(), delay: 0.0 });
            let (media, warning) = relay.host(item).await.unwrap();
            assert_eq!(media.subs.is_some(), complete);
            assert_eq!(warning.is_none(), complete);
        }
        server.abort();
    }

    #[tokio::test]
    async fn non_file_subtitles_leave_the_video_available() {
        let dir = tempfile::tempdir().unwrap();
        let mut relay = Relay::start(std::net::Ipv4Addr::LOCALHOST.into()).await.unwrap();
        let mut item = Item::new("movie.mp4", "mp4", vec![], "Movie").unwrap();
        item.subtitle = Some(Subtitle { source: dir.path().to_string_lossy().into_owned(), lang: "en".into(), delay: 0.0 });
        let (media, warning) = relay.host(item).await.unwrap();
        assert!(media.subs.is_none());
        assert!(warning.unwrap().contains("regular subtitle file"));
    }

    #[tokio::test]
    async fn subtitle_read_stops_at_the_first_excess_byte() {
        let bytes = vec![b'x'; MAX_SUBS + 2];
        assert_eq!(read_subtitle(&bytes[..MAX_SUBS]).await.unwrap().len(), MAX_SUBS);
        let mut growing = bytes.as_slice();
        assert!(read_subtitle(&mut growing).await.is_err());
        assert_eq!(growing.len(), 1);
    }
}
