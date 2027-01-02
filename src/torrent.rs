//! Torrent engine: an embedded librqbit session plus its HTTP API bound to
//! 127.0.0.1, which serves torrent files with Range support for mpv.

use anyhow::{Context, Result, bail};
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Api, ListenerOptions, Session, SessionOptions};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::addon::{magnet_peers, parse_magnet_hash};
use crate::i18n::mark;
use crate::library::media_extension;

mod nat_pmp;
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
            Profile::Default => mark("Default"),
            Profile::Soft => mark("Soft"),
            Profile::Fast => mark("Fast"),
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

/// The port peers can connect to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Listen {
    /// 0 takes no incoming connections; peers are then only connected to from here.
    pub port: u16,
    /// Ask the router to forward the port, with UPnP and NAT-PMP.
    pub forward: bool,
}

/// How a [`TorrentEngine`] runs.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Off is for offline and CI use.
    pub dht: bool,
    /// Bytes of stopped torrents kept on disk for a quick replay; 0 deletes them at once.
    pub cache: u64,
    pub profile: Profile,
    /// (download, upload) in bytes/s; 0 is unlimited.
    pub limits: (u32, u32),
    pub seed: SeedLimit,
    pub listen: Listen,
}

/// One torrent for the manager list.
pub struct TorrentRow {
    pub id: usize,
    pub name: String,
    pub progress: (u64, u64),
    pub uploaded: u64,
    pub paused: bool,
}

/// Bytes of `h` fetched so far, in every file. `progress_bytes` leaves out files no longer selected, such as the
/// episodes of a season pack played before the last one.
fn downloaded(h: &librqbit::ManagedTorrent) -> u64 {
    h.stats().file_progress.iter().sum()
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

// mpv handles more formats than the picker lists. Only demote known extras so
// an unlisted movie format still beats a smaller sample or soundtrack.
fn playback_priority(path: &std::path::Path, len: u64) -> (bool, u64) {
    let extra = path.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
        ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "exe", "bin", "nfo", "txt"].iter().any(|e| e.eq_ignore_ascii_case(ext))
    });
    (!extra, len)
}

/// `(index, name, size)` of the playable files, largest first.
pub fn media_files(files: &[(String, u64)]) -> Vec<(usize, String, u64)> {
    let mut v: Vec<_> = files
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| n.rsplit_once('.').and_then(|(_, e)| media_extension(e)).is_some())
        .map(|(i, (n, l))| (i, n.clone(), *l))
        .collect();
    v.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    v
}

/// The files of torrent `id` among `held`.
fn files_of<'a>(id: usize, held: impl Iterator<Item = &'a (usize, usize)>) -> impl Iterator<Item = usize> {
    held.filter(move |h| h.0 == id).map(|h| h.1)
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct TorrentEngine {
    session: Arc<Session>,
    http: SocketAddr,
    /// Forwards the listen port while the engine lives.
    _forward: Option<AbortOnDrop>,
    /// Bytes of stopped torrents kept on disk for a quick replay; 0 deletes them at once.
    cache: u64,
    /// `(torrent, file)` being downloaded, once per download: never stopped by [`release_except`](Self::release_except).
    /// Held across a whole release and across [`stream_url`](Self::stream_url)'s unpause+pin, so neither interleaves.
    pinned: tokio::sync::Mutex<Vec<(usize, usize)>>,
    seed: SeedLimit,
    /// The torrent and file being played (set by an unpinned `stream_url`, dropped by `release_except`): `remove` refuses it.
    active: std::sync::Mutex<Option<(usize, usize)>>,
    /// Released, finished torrents still seeding, with when they started.
    seeding: std::sync::Mutex<std::collections::HashMap<usize, Instant>>,
    /// Releases asked for so far, and (watched) how many have run: they run in order, and a `stream_url`
    /// first waits for every release asked before it, so a release never stops the torrent played after it.
    releases: std::sync::Mutex<u64>,
    released: tokio::sync::watch::Sender<u64>,
}

/// Whether another program listens on `port`. librqbit can't tell on Windows: it binds with SO_REUSEADDR, which there
/// shares the other program's port instead of failing.
fn port_taken(port: u16) -> bool {
    let taken = |ip: std::net::IpAddr| std::net::TcpListener::bind((ip, port)).is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse);
    let taken = taken(std::net::Ipv6Addr::UNSPECIFIED.into()) || taken(std::net::Ipv4Addr::UNSPECIFIED.into());
    if taken {
        crate::elog!("torrent port {port} is taken");
    }
    taken
}

impl TorrentEngine {
    /// Must be called inside a tokio runtime.
    /// Clears `download_dir` first: without session persistence, leftover files belong to no torrent.
    pub async fn start(download_dir: PathBuf, o: Options) -> Result<Arc<Self>> {
        let _ = std::fs::remove_dir_all(&download_dir);
        std::fs::create_dir_all(&download_dir)?;
        // librqbit only speaks SOCKS5: peers and HTTP trackers go through it; DHT and UDP trackers don't.
        let proxy = crate::addon::proxy().filter(|p| p.scheme() == "socks5h");
        let options = |listen: Option<ListenerOptions>| {
            let mut opts = SessionOptions { persistence: None, fastresume: false, peer_limit: o.profile.peer_limit(), listen, ..Default::default() };
            opts.ratelimits.download_bps = std::num::NonZeroU32::new(o.limits.0);
            opts.ratelimits.upload_bps = std::num::NonZeroU32::new(o.limits.1);
            if !o.dht {
                opts.dht = None;
            }
            opts.connect = proxy.as_ref().map(|p| librqbit::ConnectionOptions { proxy_url: Some(p.to_string()), ..Default::default() });
            opts
        };
        // Peers connecting straight to this computer would go around the proxy.
        // [::] takes IPv4 too, but needs a system with IPv6.
        let any: std::net::IpAddr = if std::net::UdpSocket::bind("[::]:0").is_ok() { std::net::Ipv6Addr::UNSPECIFIED.into() } else { std::net::Ipv4Addr::UNSPECIFIED.into() };
        let listen = (o.listen.port != 0 && proxy.is_none() && !port_taken(o.listen.port)).then(|| ListenerOptions { listen_addr: (any, o.listen.port).into(), enable_upnp_port_forwarding: o.listen.forward, ..Default::default() });
        let session = match listen {
            Some(l) => match Session::new_with_opts(download_dir.clone(), options(Some(l))).await {
                Ok(s) => s,
                // A taken port must not stop playback: go on without incoming connections.
                Err(e) => {
                    crate::elog!("torrent port {}: {e:#}", o.listen.port);
                    Session::new_with_opts(download_dir, options(None)).await.context("start torrent session")?
                }
            },
            None => Session::new_with_opts(download_dir, options(None)).await.context("start torrent session")?,
        };
        let forward = session.listen_addr().filter(|_| o.listen.forward).map(|a| AbortOnDrop(tokio::spawn(nat_pmp::keep_forwarded(a.port()))));
        let listener = librqbit_dualstack_sockets::TcpListener::bind_tcp(
            "127.0.0.1:0".parse().unwrap(),
            Default::default(),
        )
        .context("bind torrent HTTP")?;
        let http = listener.bind_addr();
        let api = Api::new(session.clone(), None, None);
        let server = librqbit::http_api::HttpApi::new(api, Some(librqbit::http_api::HttpApiOptions { read_only: true, ..Default::default() }));
        tokio::spawn(server.make_http_api_and_run(listener, None));
        let engine = Arc::new(Self { session, http, _forward: forward, cache: o.cache, pinned: Default::default(), seed: o.seed, active: Default::default(), seeding: Default::default(), releases: Default::default(), released: tokio::sync::watch::Sender::new(0) });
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
            if pinned.iter().any(|p| p.0 == id) || !self.seeding.lock().unwrap().contains_key(&id) {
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

    /// The port peers can connect to; `None` when off, behind a SOCKS5 proxy, or when the port could not be opened.
    pub fn listening(&self) -> Option<u16> {
        self.session.listen_addr().map(|a| a.port())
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
        anyhow::ensure!(!pinned.iter().any(|p| p.0 == id) && self.active.lock().unwrap().is_none_or(|a| a.0 != id), "torrent {id} is in use");
        self.seeding.lock().unwrap().remove(&id);
        self.session.delete(id.into(), true).await.with_context(|| format!("delete torrent {id}"))
    }

    /// Add a magnet or local `.torrent` file, downloading nothing of it yet; returns its handle and the file index chosen by a magnet's `so=`.
    async fn add(&self, magnet: &str) -> Result<(Arc<librqbit::ManagedTorrent>, Option<usize>)> {
        let (add, peers, so) = if is_magnet(magnet) {
            let magnet = normalize_magnet(magnet);
            let magnet = magnet.as_str();
            parse_magnet_hash(magnet).context("invalid magnet link")?;
            // `so=<idx>` (BEP 53 select-only) carries the addon's fileIdx through saved progress.
            let so = url::Url::parse(magnet).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "so").and_then(|(_, v)| v.parse().ok()));
            (AddTorrent::from_url(magnet.to_string()), magnet_peers(magnet), so)
        } else {
            let len = tokio::fs::metadata(magnet).await.with_context(|| format!("open {magnet}"))?.len();
            anyhow::ensure!(len <= MAX_TORRENT_FILE, "{magnet} is too large for a .torrent file");
            (AddTorrent::from_bytes(tokio::fs::read(magnet).await?), Vec::new(), None)
        };
        let opts = AddTorrentOptions {
            overwrite: true,
            only_files: Some(Vec::new()),
            initial_peers: (!peers.is_empty()).then_some(peers),
            ..Default::default()
        };
        // A magnet waits for its metadata from peers; with none, it would wait forever.
        let added = tokio::time::timeout(METADATA_TIMEOUT, self.session.add_torrent(add, Some(opts)))
            .await
            .map_err(|_| anyhow::anyhow!("no peers sent the torrent's metadata within {}s", METADATA_TIMEOUT.as_secs()))??;
        match added {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => Ok((h, so)),
            AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
        }
    }

    /// The media files of a torrent with no chosen file, largest first, when there is more than one to pick from.
    pub async fn media_choices(&self, magnet: &str) -> Result<Vec<(usize, String, u64)>> {
        if magnet_chooses_file(magnet) {
            return Ok(Vec::new());
        }
        let (handle, _) = self.add(magnet).await?;
        let files: Vec<(String, u64)> = handle.with_metadata(|m| m.file_infos.iter().map(|f| (f.relative_filename.to_string_lossy().into_owned(), f.len)).collect())?;
        let media = media_files(&files);
        Ok(if media.len() > 1 { media } else { Vec::new() })
    }

    /// Add a magnet or local `.torrent` file and return a local HTTP URL streaming the chosen file, or the largest one excluding known extras, and the torrent's id.
    /// Only files being streamed or downloaded are fetched, not the rest of the torrent.
    /// `pin` holds the torrent for a download (see `pinned`); undo with [`unpin`](Self::unpin).
    pub async fn stream_url(&self, magnet: &str, pin: bool) -> Result<(String, usize)> {
        let asked = *self.releases.lock().unwrap();
        self.released_up_to(asked).await;
        let (handle, so) = self.add(magnet).await?;
        let idx = handle.with_metadata(|m| match so {
            Some(i) if i < m.file_infos.len() => Ok(i),
            Some(i) => bail!("fileIdx {i} out of range ({} files)", m.file_infos.len()),
            None => m.file_infos.iter().enumerate()
                .max_by_key(|(_, f)| playback_priority(&f.relative_filename, f.len))
                .map(|(i, _)| i).context("torrent has no files"),
        })??;
        // librqbit can't change the selection while it checks the files on disk.
        handle.wait_until_initialized().await?;
        // A cached torrent was paused when its playback stopped. Last, so a pin can't leak on an error above.
        let mut pinned = self.pinned.lock().await;
        self.seeding.lock().unwrap().remove(&handle.id());
        let playing = if pin { *self.active.lock().unwrap() } else { None };
        let wanted = files_of(handle.id(), pinned.iter().chain(&playing)).chain([idx]).collect();
        self.session.update_only_files(&handle, &wanted).await?;
        if handle.is_paused() {
            self.session.unpause(&handle).await?;
        }
        if pin {
            pinned.push((handle.id(), idx));
        } else {
            *self.active.lock().unwrap() = Some((handle.id(), idx));
        }
        Ok((format!("http://{}/torrents/{}/stream/{idx}", self.http, handle.id()), handle.id()))
    }

    /// The file behind a `url` from [`stream_url`](Self::stream_url), for seek previews: only what is downloaded, plus a
    /// piece at a time on request. `None` for any other URL or a torrent that is gone. Call inside a tokio runtime.
    pub fn preview_source(&self, url: &str) -> Option<Arc<dyn crate::player::ByteSource>> {
        let (id, file) = self.stream_of(url)?;
        let torrent = self.session.get(id.into())?;
        let api = Api::new(self.session.clone(), None, None);
        Some(Arc::new(preview::PreviewSource::new(api, torrent, file, tokio::runtime::Handle::current())?))
    }

    /// Torrent id and file index behind a URL from [`stream_url`](Self::stream_url).
    fn stream_of(&self, url: &str) -> Option<(usize, usize)> {
        let (id, file) = url.strip_prefix(&format!("http://{}/torrents/", self.http))?.split_once("/stream/")?;
        Some((id.parse().ok()?, file.parse().ok()?))
    }

    /// Peers and speeds of torrent `id`; `None` if it is gone or not live yet.
    pub fn net_stats(&self, id: usize) -> Option<NetStats> {
        let live = self.session.get(id.into())?.stats().live?;
        Some(NetStats { peers: live.snapshot.peer_stats.live, down: live.download_speed.as_bytes(), up: live.upload_speed.as_bytes() })
    }

    /// Drop one download's hold on the file behind `url`, taken by `stream_url(.., pin: true)`.
    pub async fn unpin(&self, url: &str) {
        let Some(held) = self.stream_of(url) else { return };
        let mut pinned = self.pinned.lock().await;
        if let Some(i) = pinned.iter().position(|p| *p == held) {
            pinned.remove(i);
        }
        self.reselect(held.0, &pinned).await;
    }

    /// Fetch only the files of torrent `id` that are still in use, after one stopped being.
    async fn reselect(&self, id: usize, pinned: &[(usize, usize)]) {
        let active = *self.active.lock().unwrap();
        let wanted: HashSet<usize> = files_of(id, pinned.iter().chain(&active)).collect();
        // With none left the selection stays: it tells a finished torrent, which may seed, from a partial one.
        if let Some(h) = self.session.get(id.into()).filter(|_| !wanted.is_empty())
            && let Err(e) = self.session.update_only_files(&h, &wanted).await
        {
            crate::elog!("torrent {id}: {e:#}");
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
        self.active.lock().unwrap().take_if(|a| Some(a.0) != keep);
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
        let active = self.active.lock().unwrap().map(|a| a.0);
        for id in pinned.iter().map(|p| p.0).collect::<HashSet<_>>() {
            self.reselect(id, &pinned).await;
        }
        let candidates: Vec<_> = self.session.with_torrents(|it| it.filter(|(id, _)| Some(*id) != keep && Some(*id) != active && !pinned.iter().any(|p| p.0 == *id)).map(|(id, h)| (id, h.clone())).collect());
        // A finished torrent keeps seeding under the limit; its files stay, so it is not evicted.
        let keep_seeding = |id: usize, h: &Arc<librqbit::ManagedTorrent>, seeding: &mut std::collections::HashMap<usize, Instant>| {
            let st = h.stats();
            // A torrent only opened to list its files has none selected, which counts as finished.
            if !self.seed.enabled() || !st.finished || st.progress_bytes == 0 || h.is_paused() && !seeding.contains_key(&id) {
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
        let sizes: Vec<(usize, u64)> = stopped.iter().map(|(id, h)| (*id, downloaded(h))).collect();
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

    /// Offline, with `cache` bytes kept.
    pub(super) fn offline(cache: u64) -> Options {
        Options { dht: false, cache, profile: Profile::Default, limits: (0, 0), seed: Default::default(), listen: Default::default() }
    }

    #[tokio::test]
    async fn listens_on_the_chosen_port_and_goes_on_without_it_when_taken() {
        let dir = tempfile::tempdir().unwrap();
        // Taken by another program, on every address like the engine's own listener.
        let taken = std::net::TcpListener::bind("[::]:0").or_else(|_| std::net::TcpListener::bind("0.0.0.0:0")).unwrap();
        let port = taken.local_addr().unwrap().port();
        let start = |name: &str, port| TorrentEngine::start(dir.path().join(name), Options { listen: Listen { port, forward: false }, ..offline(0) });
        assert_eq!(start("off", 0).await.unwrap().listening(), None);
        assert_eq!(start("taken", port).await.unwrap().listening(), None);
        drop(taken);
        let engine = start("free", port).await.unwrap();
        assert_eq!(engine.listening(), Some(port));
        tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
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
        let engine = TorrentEngine::start(dir.path().join("dl"), offline(u64::MAX)).await.unwrap();
        let (url, id) = engine.stream_url(file.to_str().unwrap(), true).await.unwrap();
        let paused = || engine.session.get(id.into()).unwrap().is_paused();
        engine.release_except(None).await;
        assert!(!paused(), "pinned: kept running");
        assert!(engine.remove(id).await.is_err(), "pinned: delete refused");
        engine.unpin(&url).await;
        engine.release_except(None).await;
        assert!(paused(), "unpinned: stopped");
        assert_eq!(engine.list().len(), 1);
        engine.remove(id).await.unwrap();
        assert!(engine.list().is_empty());
    }

    #[test]
    fn an_unlisted_movie_outranks_samples_and_archives() {
        let files = [("Movie.m2ts", 8000), ("sample.mkv", 50), ("theme.mp3", 10), ("extras.ZIP", 9000)];
        let best = files.iter().max_by_key(|(name, len)| playback_priority(name.as_ref(), *len));
        assert_eq!(best, Some(&files[0]));
    }

    #[tokio::test]
    async fn only_the_files_in_use_are_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("pack");
        std::fs::create_dir_all(&src).unwrap();
        for n in 1..=3u8 {
            std::fs::write(src.join(format!("e{n}.mkv")), vec![n; 64 * 1024 * n as usize]).unwrap();
        }
        std::fs::write(src.join("extras.zip"), vec![0; 256 * 1024]).unwrap();
        let t = librqbit::create_torrent(&src, Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        let file = dir.path().join("pack.torrent");
        std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
        let file = file.to_str().unwrap();
        let engine = TorrentEngine::start(dir.path().join("dl"), offline(u64::MAX)).await.unwrap();
        assert_eq!(engine.media_choices(file).await.unwrap().iter().map(|f| f.2 / 1024).collect::<Vec<_>>(), [192, 128, 64]);
        let id = engine.list()[0].id;
        let selected = || {
            let mut v = engine.session.get(id.into()).unwrap().only_files().unwrap();
            v.sort();
            v
        };
        assert!(selected().is_empty(), "listing files downloads none");
        let media = engine.media_choices(file).await.unwrap();
        let largest = media[0].0;
        let (played, _) = engine.stream_url(file, false).await.unwrap();
        assert_eq!(selected(), [largest]);
        // Another file is downloaded while that one plays, as a magnet's `so=` would ask.
        let other = media[1].0;
        engine.pinned.lock().await.push((id, other));
        let (url, _) = engine.stream_url(file, true).await.unwrap();
        assert_eq!(url, played);
        assert_eq!(selected().len(), 2, "the played file and the downloads");
        engine.unpin(&url).await;
        assert_eq!(selected().len(), 2, "still playing");
        engine.release_except(None).await;
        assert_eq!(selected(), [other], "playback stopped, the download goes on");
    }

    #[tokio::test]
    async fn the_cache_counts_every_file_played_not_only_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("pack");
        let write = |to: &std::path::Path| {
            std::fs::create_dir_all(to).unwrap();
            for n in 1..=2u8 {
                std::fs::write(to.join(format!("e{n}.mkv")), vec![n; 64 * 1024]).unwrap();
            }
        };
        write(&src);
        // Pieces smaller than a file, or selecting one file would take in the other.
        let options = librqbit::CreateTorrentOptions { piece_length: Some(16 * 1024), ..Default::default() };
        let t = librqbit::create_torrent(&src, options, &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        let file = dir.path().join("pack.torrent");
        std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
        // Room for one of the two files.
        let engine = TorrentEngine::start(dir.path().join("dl"), offline(100 * 1024)).await.unwrap();
        // Both were downloaded before.
        write(&dir.path().join("dl").join("pack"));
        let (_, id) = engine.stream_url(file.to_str().unwrap(), false).await.unwrap();
        let h = engine.session.get(id.into()).unwrap();
        assert_eq!(downloaded(&h), 128 * 1024);
        assert_eq!(h.only_files().unwrap().len(), 1, "one is selected");
        engine.release_except(None).await;
        assert!(engine.list().is_empty(), "over the limit, so deleted");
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
        let engine = TorrentEngine::start(dir.path().join("dl"), offline(u64::MAX)).await.unwrap();
        let (_, id) = engine.stream_url(file.to_str().unwrap(), false).await.unwrap();
        // Leave it, then play it again: the release is asked first but runs only after the new play got going.
        let release = engine.release_except(None);
        let play = tokio::spawn({
            let (engine, file) = (engine.clone(), file.clone());
            async move { engine.stream_url(file.to_str().unwrap(), false).await.unwrap().1 }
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
        let engine = TorrentEngine::start(dir.path().join("dl"), Options { seed, ..offline(u64::MAX) }).await.unwrap();
        // The data is already in place, so the initial check finishes the torrent without peers.
        std::fs::copy(src.join("a.mkv"), dir.path().join("dl/a.mkv")).unwrap();
        let (_, id) = engine.stream_url(file.to_str().unwrap(), false).await.unwrap();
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
