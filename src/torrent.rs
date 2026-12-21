//! Torrent engine: an embedded librqbit session plus its HTTP API bound to
//! 127.0.0.1, which serves torrent files with Range support for mpv.

use anyhow::{Context, Result, bail};
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Api, Session, SessionOptions};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::addon::{magnet_peers, parse_magnet_hash};
use crate::library::MEDIA_EXTS;

mod preview;

/// What librqbit accepts: it only recognises a lower-case `magnet:` prefix, so trim and lower-case just the scheme.
fn normalize_magnet(s: &str) -> String {
    let s = s.trim();
    if is_magnet(s) { format!("magnet:{}", &s[7..]) } else { s.into() }
}

/// A magnet link in any scheme case, even an invalid one (so it reports "invalid magnet link" and is never read as a file).
fn is_magnet(s: &str) -> bool {
    s.trim_start().get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
}

/// How long to wait for peers to send a magnet's metadata.
const METADATA_TIMEOUT: Duration = Duration::from_secs(60);

/// Cap on a local `.torrent` file; real ones are a few hundred KB.
const MAX_TORRENT_FILE: u64 = 16 * 1024 * 1024;

/// Peer connections per torrent: Soft is gentle on slow links, Fast opens many.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Profile {
    Default,
    Soft,
    Fast,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Default, Profile::Soft, Profile::Fast];

    pub fn label(self) -> &'static str {
        match self {
            Profile::Default => "Default",
            Profile::Soft => "Soft",
            Profile::Fast => "Fast",
        }
    }

    /// Parses a stored [`label`](Self::label); anything else is Default.
    pub fn from_label(s: &str) -> Self {
        Self::ALL.into_iter().find(|p| p.label() == s).unwrap_or(Profile::Default)
    }

    /// `None` keeps librqbit's default (128).
    fn peer_limit(self) -> Option<usize> {
        match self {
            Profile::Default => None,
            Profile::Soft => Some(40),
            Profile::Fast => Some(300),
        }
    }
}

/// How long a finished torrent keeps seeding once released: until the upload ratio or the time is reached.
/// Zero means no limit of that kind; both zero stops it at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SeedLimit {
    pub ratio: f64,
    pub secs: u64,
}

impl SeedLimit {
    fn enabled(self) -> bool {
        self.ratio > 0.0 || self.secs > 0
    }

    /// Whether a torrent that uploaded `up` of `size` bytes over `elapsed` has hit a limit.
    pub fn reached(self, up: u64, size: u64, elapsed: Duration) -> bool {
        (self.ratio > 0.0 && up as f64 >= self.ratio * size as f64) || (self.secs > 0 && elapsed.as_secs() >= self.secs)
    }
}

/// One torrent for the manager list.
pub struct TorrentRow {
    pub id: usize,
    pub name: String,
    pub progress: (u64, u64),
    pub uploaded: u64,
    pub paused: bool,
}

/// Torrent ids (oldest first, with their downloaded bytes) to delete so the rest fit in `cache` bytes.
pub fn evict(torrents: &[(usize, u64)], cache: u64) -> Vec<usize> {
    let mut total: u64 = torrents.iter().map(|t| t.1).sum();
    let mut sorted = torrents.to_vec();
    sorted.sort();
    // Ids grow with each add, so lower ids are older.
    sorted.into_iter().take_while(|&(_, b)| (cache == 0 || total > cache) && { total -= b; true }).map(|t| t.0).collect()
}

/// Live numbers for one torrent, for the player's stats overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetStats {
    pub peers: u32,
    /// Bytes per second.
    pub down: u64,
    pub up: u64,
}

/// "1.5 MB/s" from bytes per second.
pub fn fmt_rate(bytes: u64) -> String {
    let (mut v, mut u) = (bytes as f64, 0);
    while v >= 1024.0 && u < 3 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B/s") } else { format!("{v:.1} {}/s", ["B", "KB", "MB", "GB"][u]) }
}

/// `(index, name, size)` of the playable files, largest first.
pub fn media_files(files: &[(String, u64)]) -> Vec<(usize, String, u64)> {
    let mut v: Vec<_> = files
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| n.rsplit_once('.').is_some_and(|(_, e)| MEDIA_EXTS.contains(&e.to_ascii_lowercase().as_str())))
        .map(|(i, (n, l))| (i, n.clone(), *l))
        .collect();
    v.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    v
}

pub struct TorrentEngine {
    session: Arc<Session>,
    http: SocketAddr,
    /// Bytes of stopped torrents kept on disk for a quick replay; 0 deletes them at once.
    cache: u64,
    /// Torrents being downloaded, once per download: never stopped by [`release_except`](Self::release_except).
    /// Held across a whole release and across [`stream_url`](Self::stream_url)'s unpause+pin, so neither interleaves.
    pinned: tokio::sync::Mutex<Vec<usize>>,
    seed: SeedLimit,
    /// The torrent being played (set by an unpinned `stream_url`, reset by `release_except`): `remove` refuses it.
    active: std::sync::Mutex<Option<usize>>,
    /// Released, finished torrents still seeding, with when they started.
    seeding: std::sync::Mutex<std::collections::HashMap<usize, Instant>>,
    /// Releases asked for so far, and (watched) how many have run: they run in order, and a `stream_url`
    /// first waits for every release asked before it, so a release never stops the torrent played after it.
    releases: std::sync::Mutex<u64>,
    released: tokio::sync::watch::Sender<u64>,
}

impl TorrentEngine {
    /// Must be called inside a tokio runtime. `dht=false` is for offline/CI use. `limits` is (download, upload) in bytes/s; 0 is unlimited.
    /// Clears `download_dir` first: without session persistence, leftover files belong to no torrent.
    pub async fn start(download_dir: PathBuf, dht: bool, cache: u64, profile: Profile, limits: (u32, u32), seed: SeedLimit) -> Result<Arc<Self>> {
        let _ = std::fs::remove_dir_all(&download_dir);
        std::fs::create_dir_all(&download_dir)?;
        let mut opts = SessionOptions { persistence: None, fastresume: false, peer_limit: profile.peer_limit(), ..Default::default() };
        opts.ratelimits.download_bps = std::num::NonZeroU32::new(limits.0);
        opts.ratelimits.upload_bps = std::num::NonZeroU32::new(limits.1);
        if !dht {
            opts.dht = None;
        }
        // librqbit only speaks SOCKS5: peers and HTTP trackers go through it; DHT and UDP trackers don't.
        if let Some(p) = crate::addon::PROXY.get().filter(|p| p.scheme() == "socks5h") {
            opts.connect = Some(librqbit::ConnectionOptions { proxy_url: Some(p.to_string()), ..Default::default() });
        }
        let session = Session::new_with_opts(download_dir, opts).await.context("start torrent session")?;
        let listener = librqbit_dualstack_sockets::TcpListener::bind_tcp(
            "127.0.0.1:0".parse().unwrap(),
            Default::default(),
        )
        .context("bind torrent HTTP")?;
        let http = listener.bind_addr();
        let api = Api::new(session.clone(), None, None);
        let server = librqbit::http_api::HttpApi::new(api, Some(librqbit::http_api::HttpApiOptions { read_only: true, ..Default::default() }));
        tokio::spawn(server.make_http_api_and_run(listener, None));
        let engine = Arc::new(Self { session, http, cache, pinned: Default::default(), seed, active: Default::default(), seeding: Default::default(), releases: Default::default(), released: tokio::sync::watch::Sender::new(0) });
        // Weak: the sweep must not keep a dropped engine alive.
        let weak = Arc::downgrade(&engine);
        tokio::spawn(async move {
            while let Some(e) = weak.upgrade() {
                e.stop_seeded().await;
                drop(e);
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        Ok(engine)
    }

    /// Pause seeding torrents that reached the limit. shortcut: they stay on disk until the next release evicts them.
    async fn stop_seeded(&self) {
        let due: Vec<_> = {
            let seeding = self.seeding.lock().unwrap();
            self.session.with_torrents(|it| it.filter_map(|(id, h)| seeding.get(&id).map(|t| (id, h.clone(), t.elapsed()))).collect())
        };
        for (id, h, elapsed) in due {
            let st = h.stats();
            if !(h.is_paused() || self.seed.reached(st.uploaded_bytes, st.total_bytes, elapsed)) {
                continue;
            }
            // Held through the pause so stream_url can't unpause and pin this torrent in between.
            let pinned = self.pinned.lock().await;
            if pinned.contains(&id) || !self.seeding.lock().unwrap().contains_key(&id) {
                continue;
            }
            // Untracked only once paused, so a failed pause is retried by the next sweep.
            if !h.is_paused() && let Err(e) = self.session.pause(&h).await {
                crate::elog!("pause torrent {id}: {e:#}");
                continue;
            }
            self.seeding.lock().unwrap().remove(&id);
        }
    }

    pub fn list(&self) -> Vec<TorrentRow> {
        self.session.with_torrents(|it| {
            it.map(|(id, h)| {
                let st = h.stats();
                TorrentRow { id, name: h.name().unwrap_or_else(|| format!("torrent {id}")), progress: (st.progress_bytes, st.total_bytes), uploaded: st.uploaded_bytes, paused: h.is_paused() }
            })
            .collect()
        })
    }

    /// Stop torrent `id` and delete its files; refuses a torrent a download or stream holds.
    pub async fn remove(&self, id: usize) -> Result<()> {
        // Held through the delete so stream_url can't pin the torrent in between.
        let pinned = self.pinned.lock().await;
        anyhow::ensure!(!pinned.contains(&id) && *self.active.lock().unwrap() != Some(id), "torrent {id} is in use");
        self.seeding.lock().unwrap().remove(&id);
        self.session.delete(id.into(), true).await.with_context(|| format!("delete torrent {id}"))
    }

    /// Add a magnet or local `.torrent` file; returns its handle and the file index chosen by `file_idx` or a magnet's `so=`.
    async fn add(&self, magnet: &str, file_idx: Option<usize>) -> Result<(Arc<librqbit::ManagedTorrent>, Option<usize>)> {
        let (add, peers, file_idx) = if is_magnet(magnet) {
            let magnet = normalize_magnet(magnet);
            let magnet = magnet.as_str();
            parse_magnet_hash(magnet).context("invalid magnet link")?;
            // `so=<idx>` (BEP 53 select-only) carries the addon's fileIdx through saved progress.
            let so = url::Url::parse(magnet).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "so").and_then(|(_, v)| v.parse().ok()));
            (AddTorrent::from_url(magnet.to_string()), magnet_peers(magnet), file_idx.or(so))
        } else {
            let len = tokio::fs::metadata(magnet).await.with_context(|| format!("open {magnet}"))?.len();
            anyhow::ensure!(len <= MAX_TORRENT_FILE, "{magnet} is too large for a .torrent file");
            (AddTorrent::from_bytes(tokio::fs::read(magnet).await?), Vec::new(), file_idx)
        };
        let opts = AddTorrentOptions {
            overwrite: true,
            initial_peers: (!peers.is_empty()).then_some(peers),
            ..Default::default()
        };
        // A magnet waits for its metadata from peers; with none, it would wait forever.
        let added = tokio::time::timeout(METADATA_TIMEOUT, self.session.add_torrent(add, Some(opts)))
            .await
            .map_err(|_| anyhow::anyhow!("no peers sent the torrent's metadata within {}s", METADATA_TIMEOUT.as_secs()))??;
        match added {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => Ok((h, file_idx)),
            AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
        }
    }

    /// The media files of a torrent with no chosen file, largest first, when there is more than one to pick from.
    pub async fn media_choices(&self, magnet: &str) -> Result<Vec<(usize, String, u64)>> {
        if magnet_chooses_file(magnet) {
            return Ok(Vec::new());
        }
        let (handle, _) = self.add(magnet, None).await?;
        let files: Vec<(String, u64)> = handle.with_metadata(|m| m.file_infos.iter().map(|f| (f.relative_filename.to_string_lossy().into_owned(), f.len)).collect())?;
        let media = media_files(&files);
        Ok(if media.len() > 1 { media } else { Vec::new() })
    }

    /// Add a magnet or local `.torrent` file and return a local HTTP URL streaming the chosen (or largest) file, and the torrent's id.
    /// `pin` holds the torrent for a download (see `pinned`); undo with [`unpin`](Self::unpin).
    pub async fn stream_url(&self, magnet: &str, file_idx: Option<usize>, pin: bool) -> Result<(String, usize)> {
        let asked = *self.releases.lock().unwrap();
        self.released_up_to(asked).await;
        let (handle, file_idx) = self.add(magnet, file_idx).await?;
        let lengths: Vec<u64> = handle.with_metadata(|m| m.file_infos.iter().map(|f| f.len).collect())?;
        let idx = match file_idx {
            Some(i) if i < lengths.len() => i,
            Some(i) => bail!("fileIdx {i} out of range ({} files)", lengths.len()),
            None => (0..lengths.len()).max_by_key(|&i| lengths[i]).context("torrent has no files")?,
        };
        // A cached torrent was paused when its playback stopped. Last, so a pin can't leak on an error above.
        let mut pinned = self.pinned.lock().await;
        self.seeding.lock().unwrap().remove(&handle.id());
        if handle.is_paused() {
            self.session.unpause(&handle).await?;
        }
        if pin {
            pinned.push(handle.id());
        } else {
            *self.active.lock().unwrap() = Some(handle.id());
        }
        Ok((format!("http://{}/torrents/{}/stream/{idx}", self.http, handle.id()), handle.id()))
    }

    /// The file behind a `url` from [`stream_url`](Self::stream_url), for seek previews: only what is downloaded, plus a
    /// piece at a time on request. `None` for any other URL or a torrent that is gone. Call inside a tokio runtime.
    pub fn preview_source(&self, url: &str) -> Option<Arc<dyn crate::player::ByteSource>> {
        let (id, file) = url.strip_prefix(&format!("http://{}/torrents/", self.http))?.split_once("/stream/")?;
        let torrent = self.session.get(id.parse::<usize>().ok()?.into())?;
        let api = Api::new(self.session.clone(), None, None);
        Some(Arc::new(preview::PreviewSource::new(api, torrent, file.parse().ok()?, tokio::runtime::Handle::current())?))
    }

    /// Peers and speeds of torrent `id`; `None` if it is gone or not live yet.
    pub fn net_stats(&self, id: usize) -> Option<NetStats> {
        let live = self.session.get(id.into())?.stats().live?;
        Some(NetStats { peers: live.snapshot.peer_stats.live, down: live.download_speed.as_bytes(), up: live.upload_speed.as_bytes() })
    }

    /// Drop one download's hold on torrent `id` taken by `stream_url(.., pin: true)`.
    pub async fn unpin(&self, id: usize) {
        let mut p = self.pinned.lock().await;
        if let Some(i) = p.iter().position(|&x| x == id) {
            p.remove(i);
        }
    }

    /// Waits until releases `..=n` have run. Bounded: librqbit can stall deleting files on a slow disk, and playback must not hang on it.
    async fn released_up_to(&self, n: u64) {
        let mut rx = self.released.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|done| *done >= n)).await;
    }

    /// Stop every torrent but `keep` and pinned ones, so none keeps downloading or seeding. Stopped torrents stay on disk
    /// while they fit in the cache; the oldest are deleted with their files first. Takes effect for `stream_url` calls
    /// made after this call even before the returned future runs, so it can run in the background.
    pub fn release_except(self: &Arc<Self>, keep: Option<usize>) -> impl Future<Output = ()> + Send + 'static {
        *self.active.lock().unwrap() = keep;
        let n = {
            let mut asked = self.releases.lock().unwrap();
            *asked += 1;
            *asked
        };
        let engine = self.clone();
        async move {
            engine.released_up_to(n - 1).await;
            engine.release(keep).await;
            engine.released.send_modify(|done| *done = (*done).max(n));
        }
    }

    async fn release(&self, keep: Option<usize>) {
        let pinned = self.pinned.lock().await;
        // A torrent played after this release was asked (past `released_up_to`'s bound) is active by now: keep it too.
        let active = *self.active.lock().unwrap();
        let candidates: Vec<_> = self.session.with_torrents(|it| it.filter(|(id, _)| Some(*id) != keep && Some(*id) != active && !pinned.contains(id)).map(|(id, h)| (id, h.clone())).collect());
        // A finished torrent keeps seeding under the limit; its files stay, so it is not evicted.
        let keep_seeding = |id: usize, h: &Arc<librqbit::ManagedTorrent>, seeding: &mut std::collections::HashMap<usize, Instant>| {
            let st = h.stats();
            if !self.seed.enabled() || !st.finished || h.is_paused() && !seeding.contains_key(&id) {
                return false;
            }
            !self.seed.reached(st.uploaded_bytes, st.total_bytes, seeding.entry(id).or_insert_with(Instant::now).elapsed())
        };
        // Sync guard, dropped before the first await: edits the shared map in place so concurrent `remove` isn't lost.
        let stopped: Vec<_> = {
            let mut seeding = self.seeding.lock().unwrap();
            let stopped: Vec<_> = candidates.into_iter().filter(|(id, h)| !keep_seeding(*id, h, &mut seeding)).collect();
            seeding.retain(|id, _| !stopped.iter().any(|(s, _)| s == id));
            stopped
        };
        for (_, h) in stopped.iter().filter(|(_, h)| !h.is_paused()) {
            if let Err(e) = self.session.pause(h).await {
                crate::elog!("pause torrent {}: {e:#}", h.id());
            }
        }
        // shortcut: counts downloaded bytes, not on-disk size (sparse files make them close); use file lengths if they drift.
        let sizes: Vec<(usize, u64)> = stopped.iter().map(|(id, h)| (*id, h.stats().progress_bytes)).collect();
        for id in evict(&sizes, self.cache) {
            if let Err(e) = self.session.delete(id.into(), true).await {
                crate::elog!("delete torrent {id}: {e:#}");
            }
        }
    }
}

/// A magnet with any `so` key already names its file, so the picker is skipped. Any value counts,
/// since the picker appends its own `so=` and a BEP 53 range (`so=1-3`) would duplicate it.
pub fn magnet_chooses_file(magnet: &str) -> bool {
    url::Url::parse(magnet).is_ok_and(|u| u.query_pairs().any(|(k, _)| k == "so"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_normalization() {
        assert_eq!(normalize_magnet("MAGNET:?xt=urn:btih:AbC&dn=X"), "magnet:?xt=urn:btih:AbC&dn=X");
        assert_eq!(normalize_magnet("  magnet:?xt=a \n"), "magnet:?xt=a");
        assert_eq!(normalize_magnet("magnet:?xt=a"), "magnet:?xt=a");
        assert_eq!(normalize_magnet("/m/a.torrent"), "/m/a.torrent");
    }

    #[test]
    fn magnet_classification() {
        for yes in ["magnet:?xt=bad", "MAGNET:?xt=bad", "  Magnet:?xt=bad"] {
            assert!(is_magnet(yes), "{yes}");
        }
        for no in ["/m/magnet.torrent", "C:\\m\\a.torrent", "mag"] {
            assert!(!is_magnet(no), "{no}");
        }
    }

    #[test]
    fn formats_rates() {
        assert_eq!(fmt_rate(0), "0 B/s");
        assert_eq!(fmt_rate(1023), "1023 B/s");
        assert_eq!(fmt_rate(1536), "1.5 KB/s");
        assert_eq!(fmt_rate(5 * 1024 * 1024), "5.0 MB/s");
    }

    #[test]
    fn magnet_with_so_skips_picker() {
        assert!(magnet_chooses_file("magnet:?xt=urn:btih:abc&so=2"));
        assert!(magnet_chooses_file("magnet:?xt=urn:btih:abc&so=1-3"), "BEP 53 range also counts");
        assert!(!magnet_chooses_file("magnet:?xt=urn:btih:abc&dn=x"));
    }

    #[test]
    fn media_files_filters_and_sorts_largest_first() {
        let f = |n: &str, l| (n.to_string(), l);
        let files = [f("a/readme.txt", 9), f("a/small.MKV", 5), f("a/big.mp4", 50), f("a/sample.mkv", 5), f("noext", 99)];
        assert_eq!(media_files(&files), vec![(2, "a/big.mp4".into(), 50), (1, "a/small.MKV".into(), 5), (3, "a/sample.mkv".into(), 5)]);
    }

    #[test]
    fn evicts_oldest_until_cache_fits() {
        let t = [(3, 30), (1, 10), (2, 20)];
        assert_eq!(evict(&t, 0), [1, 2, 3], "no cache: delete all");
        assert_eq!(evict(&t, 45), [1, 2], "oldest first");
        assert_eq!(evict(&t, 50), [1]);
        assert!(evict(&t, 60).is_empty() && evict(&t, u64::MAX).is_empty());
        assert_eq!(evict(&[(1, 0)], 0), [1], "empty torrents go too");
        assert_eq!((Profile::from_label("Fast"), Profile::from_label("junk")), (Profile::Fast, Profile::Default));
    }

    #[test]
    fn seed_limit_reached_by_ratio_or_time() {
        let l = SeedLimit { ratio: 1.0, secs: 60 };
        let s = Duration::from_secs;
        assert!(!l.reached(99, 100, s(59)) && l.reached(100, 100, s(0)) && l.reached(0, 100, s(60)));
        assert!(!SeedLimit { ratio: 0.0, secs: 0 }.reached(u64::MAX, 1, s(u64::MAX)), "no limit never trips");
        assert!(!SeedLimit { ratio: 2.0, secs: 0 }.reached(150, 100, s(9999)));
        assert!(SeedLimit { ratio: 1.0, secs: 0 }.reached(0, 0, s(0)), "zero-byte torrent has nothing to seed: done, not seeding forever");
    }

    #[tokio::test]
    async fn pinned_torrent_survives_release() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.mkv"), vec![7u8; 64 * 1024]).unwrap();
        let t = librqbit::create_torrent(&src.join("a.mkv"), Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        let file = dir.path().join("a.torrent");
        std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
        let engine = TorrentEngine::start(dir.path().join("dl"), false, u64::MAX, Profile::Default, (0, 0), Default::default()).await.unwrap();
        let (_, id) = engine.stream_url(file.to_str().unwrap(), None, true).await.unwrap();
        let paused = || engine.session.get(id.into()).unwrap().is_paused();
        engine.release_except(None).await;
        assert!(!paused(), "pinned: kept running");
        assert!(engine.remove(id).await.is_err(), "pinned: delete refused");
        engine.unpin(id).await;
        engine.release_except(None).await;
        assert!(paused(), "unpinned: stopped");
        assert_eq!(engine.list().len(), 1);
        engine.remove(id).await.unwrap();
        assert!(engine.list().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_release_in_the_background_never_stops_the_torrent_played_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.mkv"), vec![7u8; 64 * 1024]).unwrap();
        let t = librqbit::create_torrent(&src.join("a.mkv"), Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        let file = dir.path().join("a.torrent");
        std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
        let engine = TorrentEngine::start(dir.path().join("dl"), false, u64::MAX, Profile::Default, (0, 0), Default::default()).await.unwrap();
        let (_, id) = engine.stream_url(file.to_str().unwrap(), None, false).await.unwrap();
        // Leave it, then play it again: the release is asked first but runs only after the new play got going.
        let release = engine.release_except(None);
        let play = tokio::spawn({
            let (engine, file) = (engine.clone(), file.clone());
            async move { engine.stream_url(file.to_str().unwrap(), None, false).await.unwrap().1 }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        release.await;
        assert_eq!(play.await.unwrap(), id);
        assert!(!engine.session.get(id.into()).unwrap().is_paused(), "played after the release: running");
        assert!(engine.remove(id).await.is_err(), "it is the active torrent");
    }

    #[tokio::test]
    async fn finished_torrent_seeds_until_the_limit_then_pauses() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.mkv"), vec![7u8; 64 * 1024]).unwrap();
        let t = librqbit::create_torrent(&src.join("a.mkv"), Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        let file = dir.path().join("a.torrent");
        std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
        let seed = SeedLimit { ratio: 0.0, secs: 1 };
        let engine = TorrentEngine::start(dir.path().join("dl"), false, u64::MAX, Profile::Default, (0, 0), seed).await.unwrap();
        // The data is already in place, so the initial check finishes the torrent without peers.
        std::fs::copy(src.join("a.mkv"), dir.path().join("dl/a.mkv")).unwrap();
        let (_, id) = engine.stream_url(file.to_str().unwrap(), None, false).await.unwrap();
        let h = engine.session.get(id.into()).unwrap();
        for _ in 0..100 {
            if h.stats().finished {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(h.stats().finished, "initial check found the file");
        engine.release_except(None).await;
        assert!(!h.is_paused(), "finished and under the limit: keeps seeding");
        engine.stop_seeded().await;
        assert!(!h.is_paused(), "limit not reached yet");
        tokio::time::sleep(Duration::from_millis(1100)).await;
        engine.stop_seeded().await;
        assert!(h.is_paused(), "time limit reached: paused");
        assert!(engine.seeding.lock().unwrap().is_empty(), "no longer tracked");
    }
}
