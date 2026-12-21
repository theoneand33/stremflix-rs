//! Seek previews of a torrent being streamed: reads the pieces already on disk straight from the file, which
//! librqbit doesn't notice, and asks it for a missing one through a short-lived stream.

use librqbit::{Api, ManagedTorrent};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::player::ByteSource;

/// Where a file's bytes lie among the torrent's pieces.
struct Layout {
    /// The file's first byte in the torrent.
    offset: u64,
    size: u64,
    piece: u64,
}

impl Layout {
    /// Of `want` bytes at `pos`, how many lie in one piece the file has; `None` if that piece is missing.
    fn on_hand(&self, pos: u64, want: u64, have: impl Fn(usize) -> bool) -> Option<u64> {
        let abs = self.offset + pos;
        have((abs / self.piece) as usize).then(|| want.min(self.piece - abs % self.piece).min(self.size.saturating_sub(pos)))
    }
}

/// One file of a torrent; see [`TorrentEngine::preview_source`](super::TorrentEngine::preview_source).
pub(super) struct PreviewSource {
    api: Api,
    torrent: Arc<ManagedTorrent>,
    file: usize,
    path: PathBuf,
    layout: Layout,
    /// Opened on the first read.
    open: Mutex<Option<std::fs::File>>,
    rt: tokio::runtime::Handle,
}

impl PreviewSource {
    pub(super) fn new(api: Api, torrent: Arc<ManagedTorrent>, file: usize, rt: tokio::runtime::Handle) -> Option<Self> {
        let (name, layout) = torrent
            .with_metadata(|m| {
                let f = m.file_infos.get(file)?;
                Some((f.relative_filename.clone(), Layout { offset: f.offset_in_torrent, size: f.len, piece: m.lengths().default_piece_length().into() }))
            })
            .ok()??;
        let path = torrent.output_folder().join(name);
        Some(Self { api, torrent, file, path, layout, open: Mutex::default(), rt })
    }
}

/// Whether piece `i` is downloaded and checked. An error means the torrent is not ready (still checking its files): nothing is there yet.
fn has(api: &Api, torrent: &ManagedTorrent, i: usize) -> bool {
    api.api_dump_haves(torrent.id().into()).is_ok_and(|(have, _)| have.get(i).is_some_and(|b| *b))
}

impl ByteSource for PreviewSource {
    fn size(&self) -> u64 {
        self.layout.size
    }

    fn read(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let Some(n) = self.layout.on_hand(pos, buf.len() as u64, |i| has(&self.api, &self.torrent, i)) else { return Ok(None) };
        let mut open = self.open.lock().unwrap();
        if open.is_none() {
            *open = Some(std::fs::File::open(&self.path)?);
        }
        let Some(f) = open.as_mut() else { return Ok(None) };
        f.seek(SeekFrom::Start(pos))?;
        f.read(&mut buf[..n as usize]).map(Some)
    }

    fn fetch(&self, pos: u64, keep: &dyn Fn() -> bool) -> bool {
        // On the runtime, not blocking on it from here: this is mpv's thread, and the runtime may shut down meanwhile.
        let (tx, rx) = std::sync::mpsc::channel();
        let (api, torrent, file, piece) = (self.api.clone(), self.torrent.clone(), self.file, self.layout.piece);
        let index = ((self.layout.offset + pos) / piece) as usize;
        let task = self.rt.spawn(async move {
            let there = || has(&api, &torrent, index);
            let _ = tx.send(bring(&torrent, file, pos, piece, there).await.is_ok());
        });
        let got = loop {
            match rx.recv_timeout(POLL) {
                Ok(got) => break got,
                Err(RecvTimeoutError::Timeout) if keep() => {}
                Err(_) => break false,
            }
        };
        task.abort();
        got
    }
}

const POLL: Duration = Duration::from_millis(50);

/// Pieces the torrent completes before a stream asking for one has almost surely been served: about each time one
/// completes, a peer reserves another, for this stream or playback's at even odds, so 6 miss it 1 time in 64.
const TURNS: u64 = 6;

/// Wait for a reserved piece before asking again, in case its peer went away.
const ASK_AGAIN: Duration = Duration::from_secs(5);

/// Returns once the piece with byte `pos` of `file` is in.
async fn bring(torrent: &Arc<ManagedTorrent>, file: usize, pos: u64, piece: u64, there: impl Fn() -> bool) -> anyhow::Result<()> {
    // librqbit has no lower priority than a stream's, and a stream asks for the 32 MB from its position on, taking turns
    // with playback's. So one is open only until a peer has almost surely reserved the wanted piece, not until it arrives.
    loop {
        let asked = torrent.stats().progress_bytes;
        let mut s = torrent.clone().stream(file).await?;
        s.seek(SeekFrom::Start(pos)).await?;
        while torrent.stats().progress_bytes < asked + TURNS * piece {
            if let Ok(got) = tokio::time::timeout(POLL, s.read_u8()).await {
                return Ok(got.map(|_| ())?);
            }
        }
        drop(s);
        let until = Instant::now() + ASK_AGAIN;
        while Instant::now() < until {
            if there() {
                return Ok(());
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Profile, TorrentEngine};
    use super::*;
    use librqbit::{AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions, create_torrent, spawn_utils::BlockingSpawner};

    #[test]
    fn layout_maps_a_file_onto_the_torrents_pieces() {
        // 10-byte pieces; the file is bytes 25..60 of the torrent, so pieces 2 to 5.
        let l = Layout { offset: 25, size: 35, piece: 10 };
        assert_eq!(l.on_hand(0, 100, |p| p == 2), Some(5), "up to the piece's end");
        assert_eq!(l.on_hand(5, 3, |p| p == 3), Some(3), "no more than wanted");
        assert_eq!(l.on_hand(5, 3, |p| p == 2), None, "the next piece is missing");
        assert_eq!(l.on_hand(33, 100, |p| p == 5), Some(2), "up to the file's end");
    }

    const PIECE: usize = 64 * 1024;

    /// Bytes that differ from piece to piece and are never zero, unlike a hole in the file.
    fn content(pieces: usize) -> Vec<u8> {
        (0..pieces * PIECE).map(|i| (i / PIECE % 250 + 1) as u8).collect()
    }

    #[test]
    fn a_fetch_gives_up_when_told_or_when_the_app_quits() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        // No peers, so the piece never comes.
        let (_engine, src) = rt.block_on(async {
            let media = dir.path().join("a.mkv");
            std::fs::write(&media, content(4)).unwrap();
            let t = create_torrent(&media, Default::default(), &BlockingSpawner::new(1)).await.unwrap();
            let file = dir.path().join("a.torrent");
            std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
            let engine = TorrentEngine::start(dir.path().join("dl"), false, 0, Profile::Default, (0, 0), Default::default()).await.unwrap();
            let (url, _) = engine.stream_url(file.to_str().unwrap(), None, false).await.unwrap();
            let src = engine.preview_source(&url).unwrap();
            (engine, src)
        });
        let began = Instant::now();
        assert!(!src.fetch(0, &|| began.elapsed() < Duration::from_millis(200)));
        assert!(began.elapsed() < Duration::from_secs(5), "ended once told to");
        let fetching = std::thread::spawn(move || src.fetch(0, &|| true));
        std::thread::sleep(Duration::from_millis(200));
        rt.shutdown_background();
        assert!(!fetching.join().expect("no panic on mpv's thread"), "the runtime is gone");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_what_is_there_and_fetches_a_missing_piece_early() {
        let dir = tempfile::tempdir().unwrap();
        let (seed, dl) = (dir.path().join("seed"), dir.path().join("dl"));
        std::fs::create_dir_all(&seed).unwrap();
        // 48 MB: more than the 32 MB a stream asks for, so the far end is out of playback's reach.
        let data = content(768);
        std::fs::write(seed.join("a.mkv"), &data).unwrap();
        let opts = CreateTorrentOptions { piece_length: Some(PIECE as u32), ..Default::default() };
        let t = create_torrent(&seed.join("a.mkv"), opts, &BlockingSpawner::new(1)).await.unwrap();
        // A seeder slow enough (4 MB/s) that the torrent stays partial through the test.
        let mut so = SessionOptions { persistence: None, dht: None, disable_local_service_discovery: true, ..Default::default() };
        so.listen = Some(ListenerOptions { listen_addr: "127.0.0.1:0".parse().unwrap(), ..Default::default() });
        so.ratelimits.upload_bps = std::num::NonZeroU32::new(4 << 20);
        let seeder = Session::new_with_opts(seed.clone(), so).await.unwrap();
        let add = AddTorrentOptions { overwrite: true, output_folder: Some(seed.to_string_lossy().into_owned()), disable_trackers: true, ..Default::default() };
        let hash = t.info_hash().as_string();
        seeder.add_torrent(AddTorrent::from_bytes(t.as_bytes().unwrap()), Some(add)).await.unwrap().into_handle().unwrap().wait_until_completed().await.unwrap();

        let engine = TorrentEngine::start(dl, false, u64::MAX, Profile::Default, (0, 0), Default::default()).await.unwrap();
        let magnet = format!("magnet:?xt=urn:btih:{hash}&x.pe={}", seeder.listen_addr().unwrap());
        let (url, id) = engine.stream_url(&magnet, None, false).await.unwrap();
        // Playback: a client that reads from the start.
        let playing = tokio::spawn({
            let url = url.clone();
            async move { reqwest::Client::builder().no_proxy().build().unwrap().get(url).send().await.unwrap().bytes().await.map(|b| b.len()) }
        });
        assert!(engine.preview_source("http://example.com/torrents/0/stream/0").is_none(), "not one of the engine's URLs");
        let src = engine.preview_source(&url).unwrap();
        assert_eq!(src.size(), data.len() as u64);

        let far = 700 * PIECE as u64 + 5;
        let got = tokio::task::spawn_blocking(move || {
            let mut buf = [0; 100];
            let until = Instant::now() + Duration::from_secs(60);
            while src.read(0, &mut buf).unwrap().is_none() {
                assert!(Instant::now() < until, "playback never started");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(buf, [1; 100], "the first piece's bytes");
            assert_eq!(src.read(far, &mut buf).unwrap(), None, "a hole is reported, not read as zeros");
            assert!(src.fetch(far, &|| Instant::now() < until));
            assert_eq!(src.read(far, &mut buf).unwrap(), Some(100));
            buf
        })
        .await
        .unwrap();
        assert_eq!(got, [(700 % 250 + 1) as u8; 100]);
        let there = engine.session.get(id.into()).unwrap().stats().progress_bytes;
        // In file order, the piece would come after 91% of the file.
        assert!(there < data.len() as u64 * 9 / 10, "jumped the queue: {there} of {} bytes were there", data.len());
        playing.abort();
    }
}
