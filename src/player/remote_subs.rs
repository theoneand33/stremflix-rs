//! Fetches online subtitles for mpv, which then opens local files. mpv's own requests would carry the stream's headers
//! (often its access token) to the subtitle's host, go around the proxy for a local video, and have no size limit.

use crate::addon::AddonClient;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Requests at once.
const PARALLEL: usize = 4;
/// Bytes kept for one video.
const MAX_TOTAL: usize = 64 * 1024 * 1024;

/// A subtitle's file, or why there is none.
pub type Fetched = Result<PathBuf, String>;

pub struct RemoteSubs {
    client: AddonClient,
    rt: tokio::runtime::Handle,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Made for the first one, owner-only, and deleted with this.
    dir: Option<Arc<tempfile::TempDir>>,
    /// By URL; `None` while on its way.
    files: HashMap<String, Option<Fetched>>,
    tx: Sender<(String, Fetched)>,
    /// In a mutex only so that the player can be shared between threads.
    rx: Mutex<Receiver<(String, Fetched)>>,
    slots: Arc<Semaphore>,
    total: Arc<AtomicUsize>,
    /// Requests made, which name the files.
    asked: usize,
    /// Ends with this.
    tasks: JoinSet<()>,
}

impl RemoteSubs {
    /// `wake` runs when [`receive`](Self::receive) has news.
    pub fn new(client: AddonClient, rt: tokio::runtime::Handle, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = channel();
        Self { client, rt, wake, dir: None, files: HashMap::new(), tx, rx: Mutex::new(rx), slots: Arc::new(Semaphore::new(PARALLEL)), total: Arc::default(), asked: 0, tasks: JoinSet::new() }
    }

    /// The file of `url` once it is here. The first call starts the request.
    pub fn get(&mut self, url: &str) -> Option<Fetched> {
        if let Some(f) = self.files.get(url) {
            return f.clone();
        }
        let dir = match &self.dir {
            Some(d) => d.clone(),
            None => match tempfile::tempdir() {
                Ok(d) => self.dir.insert(Arc::new(d)).clone(),
                Err(e) => return Some(Err(e.to_string())),
            },
        };
        let path = dir.path().join(format!("{}.{}", self.asked, extension(url)));
        self.asked += 1;
        self.files.insert(url.into(), None);
        let (client, slots, total, tx, wake, url) = (self.client.clone(), self.slots.clone(), self.total.clone(), self.tx.clone(), self.wake.clone(), url.to_owned());
        self.tasks.spawn_on(async move {
            let fetch = async {
                let _slot = slots.acquire().await?;
                anyhow::ensure!(total.load(Ordering::Relaxed) < MAX_TOTAL, "this video's subtitles are too large");
                let body = client.subtitle_file(&url).await?;
                total.fetch_add(body.len(), Ordering::Relaxed);
                tokio::fs::write(&path, body).await?;
                anyhow::Ok(path)
            };
            let res = fetch.await.map_err(|e| format!("{e:#}"));
            // Held until the file is written.
            drop(dir);
            let _ = tx.send((url, res));
            wake();
        }, &self.rt);
        None
    }

    /// Calls `wake` after `time`.
    pub fn wake_in(&mut self, time: std::time::Duration) {
        let wake = self.wake.clone();
        self.tasks.spawn_on(async move {
            tokio::time::sleep(time).await;
            wake();
        }, &self.rt);
    }

    /// Lets the next [`get`](Self::get) of `url` ask again if it failed.
    pub fn retry(&mut self, url: &str) {
        if matches!(self.files.get(url), Some(Some(Err(_)))) {
            self.files.remove(url);
        }
    }

    /// Takes in what came, or failed, since the last call, for [`get`](Self::get) to return.
    pub fn receive(&mut self) {
        for (url, res) in self.rx.get_mut().unwrap_or_else(|e| e.into_inner()).try_iter() {
            self.files.insert(url, Some(res));
        }
    }

    /// The URL that `path` was fetched from.
    pub fn url_of(&self, path: &str) -> Option<&str> {
        self.files.iter().find(|(_, f)| matches!(f, Some(Ok(p)) if p.as_os_str() == path)).map(|(u, _)| u.as_str())
    }
}

/// The subtitle type `url` names, else `srt`: mpv looks at the content, but needs the name for some types.
fn extension(url: &str) -> String {
    let named = url::Url::parse(url).ok().and_then(|u| Some(u.path().rsplit_once('.')?.1.to_ascii_lowercase()));
    named.filter(|e| super::SUB_EXTS.contains(&e.as_str())).unwrap_or_else(|| "srt".into())
}

/// What the track list calls the subtitle at `url`: its file name, as for one mpv opens by itself, without the query.
pub fn title(url: &str) -> String {
    let name = url::Url::parse(url).ok().and_then(|u| u.path_segments()?.next_back().map(str::to_owned)).unwrap_or_default();
    crate::addon::sanitize_text(&percent_encoding::percent_decode_str(&name).decode_utf8_lossy(), 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_only_what_is_known() {
        assert_eq!(extension("https://a.example/x/Movie.ASS?k=v"), "ass");
        assert_eq!(extension("https://a.example/x/../../evil.sh"), "srt");
        assert_eq!(extension("https://a.example/download/123"), "srt");
        assert_eq!(title("https://a.example/s/My%20Movie.srt?token=SECRET"), "My Movie.srt");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fetches_once_without_the_streams_headers() {
        let asked = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new().route("/{file}", axum::routing::get({
            let asked = asked.clone();
            move |axum::extract::Path(f): axum::extract::Path<String>, h: axum::http::HeaderMap| async move {
                asked.fetch_add(1, Ordering::Relaxed);
                assert!(!h.contains_key("authorization"));
                if f == "a.vtt" { Ok("WEBVTT") } else { Err(axum::http::StatusCode::NOT_FOUND) }
            }
        }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let mut subs = RemoteSubs::new(AddonClient::new(), tokio::runtime::Handle::current(), Arc::new(|| {}));
        let (good, bad) = (format!("{base}/a.vtt"), format!("{base}/b.srt"));
        assert!(subs.get(&good).is_none() && subs.get(&good).is_none() && subs.get(&bad).is_none());
        let pause = || tokio::time::sleep(std::time::Duration::from_millis(25));
        for _ in 0..400 {
            subs.receive();
            if subs.get(&good).is_some() && subs.get(&bad).is_some() {
                break;
            }
            pause().await;
        }
        let path = subs.get(&good).unwrap().unwrap();
        assert_eq!((std::fs::read(&path).unwrap(), subs.url_of(path.to_str().unwrap())), (b"WEBVTT".to_vec(), Some(good.as_str())));
        assert!(subs.get(&bad).unwrap().is_err());
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        subs.retry(&good);
        subs.retry(&bad);
        assert!(subs.get(&good).is_some() && subs.get(&bad).is_none(), "only the failed one is asked for again");
        drop(subs);
        // A request still running holds the folder until it is cancelled.
        for _ in 0..400 {
            if !path.exists() {
                return;
            }
            pause().await;
        }
        panic!("the files stay behind");
    }
}
