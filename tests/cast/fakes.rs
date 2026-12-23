//! A Chromecast and a DLNA renderer that "play" by the clock: they fetch the start of what they are given, like a TV would,
//! then report a position. The Cast wire format is written out here again, so a mistake in the app's own can't cancel itself out.

use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls;

/// What a fake device was told and does.
#[derive(Default)]
pub struct Tv {
    pub url: String,
    pub mime: String,
    pub subs: Option<String>,
    /// Status and body of its request for the first 4 bytes of the video, and the text of the subtitles.
    pub fetched: Option<(u16, Vec<u8>)>,
    pub subs_text: String,
    /// "PLAYING", "PAUSED", "BUFFERING", "IDLE" or empty.
    pub state: &'static str,
    pos: f64,
    since: Option<Instant>,
    pub dur: f64,
    pub volume: f64,
    pub muted: bool,
    /// Seconds playback started at.
    pub started_at: f64,
    /// The app closed the player.
    pub closed: bool,
    /// Drop the player like a TV whose user pressed Home.
    pub leave: bool,
    /// How many more seeks the renderer accepts and ignores, as real ones do while they open a file.
    pub deaf_seeks: u32,
    /// The renderer doesn't tell how long the video is.
    pub no_dur: bool,
}

pub type Shared = Arc<Mutex<Tv>>;

pub fn tv(dur: f64) -> Shared {
    Arc::new(Mutex::new(Tv { dur, volume: 0.4, ..Default::default() }))
}

impl Tv {
    pub fn pos(&self) -> f64 {
        (self.pos + self.since.map_or(0.0, |t| t.elapsed().as_secs_f64())).min(self.dur)
    }

    fn go(&mut self, state: &'static str, pos: f64) {
        self.pos = pos;
        self.since = (state == "PLAYING").then(Instant::now);
        self.state = state;
    }

    fn at_end(&mut self) -> bool {
        self.state == "PLAYING" && self.pos() >= self.dur
    }
}

/// Fetches like a TV; false when the file can't be had.
async fn fetch(tv: &Shared) -> bool {
    let (url, subs) = { let t = tv.lock().unwrap(); (t.url.clone(), t.subs.clone()) };
    let http = reqwest::Client::new();
    let Ok(r) = http.get(&url).header("Range", "bytes=0-3").header("Origin", "https://www.gstatic.com").send().await else { return false };
    let ok = r.status().is_success();
    let code = r.status().as_u16();
    let body = r.bytes().await.map(|b| b.to_vec()).unwrap_or_default();
    let text = match subs {
        Some(u) => http.get(u).send().await.unwrap().text().await.unwrap(),
        None => String::new(),
    };
    let mut t = tv.lock().unwrap();
    (t.fetched, t.subs_text) = (Some((code, body)), text);
    ok
}

const APP: &str = "CC1AD845";

fn frame(from: &str, ns: &str, v: &Value) -> Vec<u8> {
    let mut m = vec![0x08, 0];
    for (tag, s) in [(0x12, from), (0x1a, "*"), (0x22, ns)] {
        m.push(tag);
        m.push(s.len() as u8);
        m.extend(s.as_bytes());
    }
    let s = v.to_string();
    m.extend([0x28, 0, 0x32, (s.len() & 0x7f) as u8 | 0x80, (s.len() >> 7) as u8]);
    m.extend(s.as_bytes());
    [&(m.len() as u32).to_be_bytes()[..], &m].concat()
}

/// Destination, namespace and payload.
fn unframe(m: &[u8]) -> (String, String, Value) {
    let (mut i, mut f) = (0, [const { String::new() }; 8]);
    while i < m.len() {
        let tag = m[i];
        i += 1;
        let (mut n, mut shift) = (0usize, 0);
        loop {
            n |= ((m[i] & 0x7f) as usize) << shift;
            shift += 7;
            i += 1;
            if m[i - 1] < 0x80 {
                break;
            }
        }
        if tag & 7 == 2 {
            f[(tag >> 3) as usize] = String::from_utf8(m[i..i + n].to_vec()).unwrap();
            i += n;
        }
    }
    (f[3].clone(), f[4].clone(), serde_json::from_str(&f[6]).unwrap())
}

/// Runs a Chromecast; its address.
pub async fn chromecast(ip: IpAddr, tv: Shared) -> SocketAddr {
    let cert = rcgen::generate_simple_self_signed(["fake".to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert.cert.der().clone()], key).unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let l = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((c, _)) = l.accept().await {
            if let Ok(c) = tls.accept(c).await {
                tokio::spawn(cast_session(c, tv.clone()));
            }
        }
    });
    addr
}

async fn cast_session(c: tokio_rustls::server::TlsStream<tokio::net::TcpStream>, tv: Shared) {
    const MEDIA: &str = "urn:x-cast:com.google.cast.media";
    const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
    let (mut r, mut w) = tokio::io::split(c);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        while let Ok(n) = r.read_u32().await {
            let mut b = vec![0; n as usize];
            if r.read_exact(&mut b).await.is_err() || tx.send(unframe(&b)).await.is_err() {
                return;
            }
        }
    });
    let (mut running, mut item, mut connected) = (false, 0, false);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
    let receiver_status = |running: bool, id: &Value| {
        let t = tv.lock().unwrap();
        let apps = if running { json!([{ "appId": APP, "sessionId": "s1", "transportId": "web-1" }]) } else { json!([]) };
        json!({ "type": "RECEIVER_STATUS", "requestId": id, "status": { "applications": apps, "volume": { "level": t.volume, "muted": t.muted } } })
    };
    let media_status = |item: i64, idle: Option<&str>, id: &Value| {
        let t = tv.lock().unwrap();
        let mut s = json!({ "mediaSessionId": item, "playerState": t.state, "currentTime": t.pos(), "media": { "contentId": t.url, "duration": t.dur } });
        if let Some(why) = idle {
            (s["playerState"], s["idleReason"]) = ("IDLE".into(), why.into());
        }
        json!({ "type": "MEDIA_STATUS", "requestId": id, "status": [s] })
    };
    loop {
        let (to, ns, v) = tokio::select! {
            m = rx.recv() => match m { Some(m) => m, None => return },
            _ = tick.tick() => {
                let (end, leave) = { let mut t = tv.lock().unwrap(); (t.at_end(), std::mem::take(&mut t.leave)) };
                if end {
                    { let mut t = tv.lock().unwrap(); let d = t.dur; t.go("IDLE", d); }
                    w.write_all(&frame("web-1", MEDIA, &media_status(item, Some("FINISHED"), &json!(0)))).await.unwrap();
                }
                if leave {
                    running = false;
                    w.write_all(&frame("receiver-0", RECEIVER, &receiver_status(running, &json!(0)))).await.unwrap();
                }
                continue;
            }
        };
        let id = v["requestId"].clone();
        let reply = match (ns.as_str(), v["type"].as_str().unwrap()) {
            (RECEIVER, "LAUNCH") => { assert_eq!(v["appId"], APP); running = true; Some((RECEIVER, receiver_status(running, &id))) }
            (RECEIVER, "GET_STATUS") => Some((RECEIVER, receiver_status(running, &id))),
            (RECEIVER, "SET_VOLUME") => {
                { let mut t = tv.lock().unwrap(); t.volume = v["volume"]["level"].as_f64().unwrap_or(t.volume); t.muted = v["volume"]["muted"].as_bool().unwrap_or(t.muted); }
                Some((RECEIVER, receiver_status(running, &id)))
            }
            (RECEIVER, "STOP") => { assert_eq!(v["sessionId"], "s1"); let mut t = tv.lock().unwrap(); t.closed = true; t.go("IDLE", 0.0); None }
            (ns, "CONNECT") if ns.ends_with("tp.connection") => { connected |= to == "web-1"; None }
            (ns, "PING") => { assert!(ns.ends_with("tp.heartbeat")); w.write_all(&frame("receiver-0", ns, &json!({ "type": "PONG" }))).await.unwrap(); None }
            (MEDIA, kind) => {
                assert!(connected && to == "web-1", "media messages go to the app, after a CONNECT to it");
                if kind == "LOAD" {
                    // The item it replaces is reported first, as an answer to the same request.
                    if !matches!(tv.lock().unwrap().state, "" | "IDLE") {
                        w.write_all(&frame("web-1", MEDIA, &media_status(item, Some("INTERRUPTED"), &id))).await.unwrap();
                    }
                    {
                        let mut t = tv.lock().unwrap();
                        (t.url, t.mime) = (v["media"]["contentId"].as_str().unwrap().into(), v["media"]["contentType"].as_str().unwrap().into());
                        t.subs = (v["activeTrackIds"] == json!([1])).then(|| v["media"]["tracks"][0]["trackContentId"].as_str().unwrap().into());
                        t.started_at = v["currentTime"].as_f64().unwrap();
                        t.go("BUFFERING", 0.0);
                    }
                    item += 1;
                    if fetch(&tv).await {
                        w.write_all(&frame("web-1", MEDIA, &media_status(item, None, &id))).await.unwrap();
                        let mut t = tv.lock().unwrap();
                        let at = t.started_at;
                        t.go("PLAYING", at);
                    } else {
                        w.write_all(&frame("web-1", MEDIA, &json!({ "type": "LOAD_FAILED", "requestId": id }))).await.unwrap();
                        continue;
                    }
                } else {
                    assert_eq!(v["mediaSessionId"], item);
                    let mut t = tv.lock().unwrap();
                    let pos = t.pos();
                    match kind {
                        "PLAY" => t.go("PLAYING", pos),
                        "PAUSE" => t.go("PAUSED", pos),
                        "SEEK" => { let s = t.state; t.go(s, v["currentTime"].as_f64().unwrap()) }
                        "GET_STATUS" if t.state == "IDLE" => continue,
                        "GET_STATUS" => {}
                        k => panic!("unexpected {k}"),
                    }
                }
                Some((MEDIA, media_status(item, None, &id)))
            }
            other => panic!("unexpected {other:?}"),
        };
        if let Some((ns, v)) = reply {
            w.write_all(&frame(if ns == MEDIA { "web-1" } else { "receiver-0" }, ns, &v)).await.unwrap();
        }
    }
}

/// Runs a DLNA renderer; the URL of its description.
pub async fn renderer(ip: IpAddr, name: &str, tv: Shared) -> String {
    use axum::{Router, extract::State, http::HeaderMap, routing::{get, post}};
    let desc = format!(r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device><deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType><friendlyName>{name}</friendlyName><UDN>uuid:fake</UDN><serviceList>
        <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/ctl</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/ctl</controlURL></service>
        </serviceList></device></root>"#);
    async fn call(State(tv): State<Shared>, h: HeaderMap, body: String) -> (axum::http::StatusCode, String) {
        let doc = roxmltree::Document::parse(&body).unwrap();
        let get = |n: &str| doc.descendants().find(|x| x.tag_name().name() == n).and_then(|x| x.text()).unwrap_or("").to_string();
        let action = h["SOAPACTION"].to_str().unwrap().trim_matches('"').split_once('#').unwrap().1.to_string();
        assert_eq!(get("InstanceID"), "0");
        let clock = |s: f64| format!("{}:{:02}:{:02}", s as u64 / 3600, s as u64 / 60 % 60, s as u64 % 60);
        let mut out = String::new();
        match action.as_str() {
            "SetAVTransportURI" => {
                let didl = get("CurrentURIMetaData");
                let meta = roxmltree::Document::parse(&didl).unwrap();
                let res: Vec<_> = meta.descendants().filter(|n| n.tag_name().name() == "res").map(|n| (n.attribute("protocolInfo").unwrap().split(':').nth(2).unwrap().to_string(), n.text().unwrap().to_string())).collect();
                let mut t = tv.lock().unwrap();
                t.url = get("CurrentURI");
                assert_eq!(res[0].1, t.url);
                (t.mime, t.subs) = (res[0].0.clone(), res.get(1).map(|r| r.1.clone()));
                t.go("IDLE", 0.0);
            }
            "Play" => {
                let paused = tv.lock().unwrap().state == "PAUSED";
                if !paused && !fetch(&tv).await {
                    return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "<e><errorCode>716</errorCode><errorDescription>Resource not found</errorDescription></e>".into());
                }
                let mut t = tv.lock().unwrap();
                let pos = t.pos();
                t.go("PLAYING", pos);
            }
            "Pause" => { let mut t = tv.lock().unwrap(); let pos = t.pos(); t.go("PAUSED", pos) }
            "Stop" => { let mut t = tv.lock().unwrap(); t.closed = true; t.go("IDLE", 0.0) }
            "Seek" => {
                assert_eq!(get("Unit"), "REL_TIME");
                let s = get("Target").split(':').fold(0.0, |a, p| a * 60.0 + p.parse::<f64>().unwrap());
                let mut t = tv.lock().unwrap();
                if t.deaf_seeks > 0 {
                    t.deaf_seeks -= 1;
                } else {
                    let st = t.state;
                    t.go(st, s);
                }
            }
            "GetTransportInfo" => {
                let mut t = tv.lock().unwrap();
                if t.at_end() || std::mem::take(&mut t.leave) {
                    t.go("IDLE", 0.0);
                }
                let st = match t.state { "PLAYING" => "PLAYING", "PAUSED" => "PAUSED_PLAYBACK", _ => "STOPPED" };
                out = format!("<CurrentTransportState>{st}</CurrentTransportState><CurrentTransportStatus>OK</CurrentTransportStatus>");
            }
            "GetPositionInfo" => { let t = tv.lock().unwrap(); out = format!("<TrackDuration>{}</TrackDuration><RelTime>{}</RelTime>", if t.no_dur { "NOT_IMPLEMENTED".into() } else { clock(t.dur) }, clock(t.pos())) }
            "GetVolume" => out = format!("<CurrentVolume>{:.0}</CurrentVolume>", tv.lock().unwrap().volume * 100.0),
            "GetMute" => out = format!("<CurrentMute>{}</CurrentMute>", tv.lock().unwrap().muted as u8),
            "SetVolume" => tv.lock().unwrap().volume = get("DesiredVolume").parse::<f64>().unwrap() / 100.0,
            "SetMute" => tv.lock().unwrap().muted = get("DesiredMute") == "1",
            other => panic!("unexpected {other}"),
        }
        (axum::http::StatusCode::OK, format!("<Envelope><Body><{action}Response>{out}</{action}Response></Body></Envelope>"))
    }
    let app = Router::new().route("/desc.xml", get(move || async move { desc })).route("/ctl", post(call)).with_state(tv);
    let l = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/desc.xml")
}
