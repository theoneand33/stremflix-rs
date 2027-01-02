//! Downloads for offline playback: a stream (http URL, or the torrent engine's local stream URL) saved to a file.

use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

use crate::db::{Db, Download};
use crate::addon::byte_range;
use crate::library::media_extension;
use crate::torrent::TorrentEngine;

/// No path separators, `..` or control characters, so addon text can't escape the downloads folder.
fn safe_stem(title: &str) -> String {
    let mut stem: String = title.chars().map(|c| if c.is_alphanumeric() || " -_()[],'&".contains(c) { c } else { '_' }).collect();
    // Bytes, not chars: file systems cap names at 255 bytes, and non-ASCII takes up to 4 each.
    while stem.len() > 120 {
        stem.pop();
    }
    let stem = stem.trim();
    let stem = if stem.is_empty() { "download" } else { stem };
    // Windows reserves these device names even with an extension.
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
    ];
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) { format!("_{stem}") } else { stem.to_string() }
}

/// The extension comes from `hint` (a file name or URL path) if it's a media type.
pub fn file_name(title: &str, hint: Option<&str>) -> String {
    let stem = safe_stem(title);
    let ext = hint.and_then(|h| Path::new(h).extension()?.to_str()).and_then(media_extension).unwrap_or("mkv");
    format!("{stem}.{ext}")
}

/// `<sanitized title> <lang>.srt`; addon text never reaches the path. mpv sniffs the format, so `.srt` fits any text subtitle.
pub fn subtitle_name(title: &str, lang: &str) -> String {
    let mut stem = safe_stem(title);
    if !lang.trim().is_empty() {
        let lang = safe_stem(lang);
        // Leave room for the longest reservation suffix even when both parts reach their byte limit.
        let budget = 255 - "  (999).srt.part".len() - lang.len();
        stem.truncate(stem.floor_char_boundary(budget));
        stem.push(' ');
        stem.push_str(&lang);
    }
    format!("{stem}.srt")
}

/// Write `data` to a free `subtitle_name` in `dir`; the path it landed at.
pub async fn save_subtitle(dir: &Path, title: &str, lang: &str, data: &[u8]) -> Result<PathBuf> {
    write_subtitle(reserve(dir, &subtitle_name(title, lang))?, data).await
}

/// Use the local video's actual stem so the player discovers the file on the next open.
pub async fn save_for_video(source: &Path, downloads: &Path, title: &str, lang: &str, data: &[u8]) -> Result<PathBuf> {
    if !source.is_file() {
        return save_subtitle(downloads, title, lang, data).await;
    }
    let dir = source.parent().context("missing video directory")?;
    let stem = source.file_stem().and_then(|s| s.to_str()).context("invalid video name")?;
    // Keep the copy number after a dot even when the addon supplies no language.
    let tag = if lang.trim().is_empty() { "und".into() } else { safe_stem(lang) };
    let name = format!("{stem}.{tag}.srt");
    // A truncated video stem would not match. Keep the original save behavior for oversized names.
    match reserve_fitting(dir, &name)? {
        Some(path) => write_subtitle(path, data).await,
        None => save_subtitle(dir, title, lang, data).await,
    }
}

async fn write_subtitle(path: PathBuf, data: &[u8]) -> Result<PathBuf> {
    let tmp = tempfile::TempPath::try_from_path(part(&path))?;
    tokio::fs::write(&tmp, data).await?;
    publish_subtitle(tmp, &path, data).await.with_context(|| format!("save {}", path.display()))?;
    Ok(path)
}

async fn publish_subtitle(tmp: tempfile::TempPath, path: &Path, data: &[u8]) -> std::io::Result<()> {
    match tmp.persist_noclobber(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => return Err(e.error),
        // Volumes without no-replace rename or hard links report different errors across platforms.
        // We still have the bytes and exclusive creation protects the destination independently.
        Err(_) => {}
    }
    let mut file = tokio::fs::File::create_new(path).await?;
    let result = async {
        file.write_all(data).await?;
        file.flush().await
    }.await;
    if result.is_err() {
        drop(file);
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}

/// Where a download is written until it completes.
pub fn part(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    p.into()
}

/// Claim a free path for `name` in `dir` (`name (2).ext`, ... if taken) by creating its `.part` file.
fn reserve(dir: &Path, name: &str) -> Result<PathBuf> {
    reserve_fitting(dir, name)?.context("file name too long")
}

/// None when the next available copy would exceed the filename budget.
fn reserve_fitting(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    crate::private::create_dir(dir)?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "mkv"));
    for n in 1..1000 {
        let candidate = if n == 1 { name.to_string() } else { format!("{stem} ({n}).{ext}") };
        if candidate.len() + ".part".len() > 255 {
            return Ok(None);
        }
        let path = dir.join(candidate);
        if path.exists() {
            continue;
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(part(&path)) {
            Ok(_) => return Ok(Some(path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("create {}", part(&path).display())),
        }
    }
    anyhow::bail!("no free file name for {name}")
}

/// At most this many downloads transfer at once; the rest wait queued.
const MAX_ACTIVE: usize = 2;
/// Disk space that downloads leave free.
const RESERVE: u64 = 512 * 1024 * 1024;
/// Bytes written between two looks at the free space.
const SPACE_CHECK: u64 = 64 * 1024 * 1024;
/// Largest automatic download; the biggest single episodes are a few tens of GB.
const MAX_AUTO: u64 = 50 * 1024 * 1024 * 1024;
/// A server must send this much in every [`SLOW_WINDOW`] (10 KB/s), or it would hold one of the few slots for days.
const SLOW_BYTES: u64 = 3 * 1024 * 1024;
const SLOW_WINDOW: Duration = Duration::from_secs(300);
/// An automatic download that failed this often waits for the user.
const MAX_FAILURES: u32 = 3;

/// Where a download is in the queue (finished ones leave it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Queued,
    Active,
    Paused,
    Failed,
    /// Failed because the disk is full. Automatic downloads wait until the user resumes or removes it.
    DiskFull,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::DiskFull => "disk_full",
        }
    }

    /// An `active` row means the app quit mid-transfer, so it comes back paused.
    pub fn from_db(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "failed" => Self::Failed,
            "disk_full" => Self::DiskFull,
            _ => Self::Paused,
        }
    }
}

/// A download that is waiting, running, paused or failed.
pub struct Job {
    pub d: Download,
    pub state: State,
    pub got: u64,
    pub total: u64,
    /// Bytes per second, smoothed.
    pub speed: f64,
    pub err: Option<String>,
    /// http URL or magnet.
    source: String,
    headers: Vec<(String, String)>,
    /// Which transfer this job is on, so a stopped one's late events can be told from the current one's.
    run: u64,
    /// When and at how many bytes the speed was last measured.
    last: (Instant, u64),
    /// Dropping or sending on it stops the transfer.
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    /// ETag or Last-Modified (or `IMMUTABLE`) of the file as first fetched; Resume restarts if it is empty or changed.
    validator: String,
    /// A transfer task is still alive (a paused one flushes its last write first); no new run starts until it reports.
    running: bool,
    /// How often an automatic download failed; `None` for one the user asked for.
    auto: Option<u32>,
}

impl Job {
    /// Queued by automatic downloads, not by the user.
    pub fn is_auto(&self) -> bool {
        self.auto.is_some()
    }

    /// An automatic download that failed, but not too often to try again.
    pub fn can_retry(&self) -> bool {
        self.state == State::Failed && self.auto.is_some_and(|n| n < MAX_FAILURES)
    }

    fn new(d: Download, source: String, headers: Vec<(String, String)>, state: State, validator: String, total: u64, auto: Option<u32>) -> Self {
        let got = part_len(&d.path);
        // A torrent stream is fixed by its info hash, so it needs no validator.
        let validator = if is_torrent(&source) { IMMUTABLE.into() } else { validator };
        Self { d, source, headers, state, run: 0, got, total, speed: 0.0, last: (Instant::now(), got), cancel: None, err: None, validator, running: false, auto }
    }
}

fn is_torrent(source: &str) -> bool {
    crate::addon::parse_magnet_hash(source).is_some()
}

fn part_len(path: &Path) -> u64 {
    std::fs::metadata(part(path)).map_or(0, |m| m.len())
}

/// A transfer the queue started, for the caller to run with [`run`].
pub struct Transfer {
    pub path: PathBuf,
    run: u64,
    source: String,
    headers: Vec<(String, String)>,
    prev: (String, u64),
    limits: Limits,
    cancel: tokio::sync::oneshot::Receiver<()>,
}

/// What a running transfer reports back to [`Queue::on_event`].
#[derive(Debug)]
pub enum Event {
    /// Bytes got, total and the file's validator, about 4 times a second.
    Progress { path: PathBuf, run: u64, got: u64, total: u64, validator: String },
    /// Finished, failed or stopped.
    Done { path: PathBuf, run: u64, res: std::result::Result<(), Failure> },
}

/// Why a transfer ended early.
#[derive(Debug)]
pub struct Failure {
    why: String,
    disk_full: bool,
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        use std::io::ErrorKind::{QuotaExceeded, StorageFull};
        let disk_full = e.chain().filter_map(|c| c.downcast_ref::<std::io::Error>()).any(|e| matches!(e.kind(), StorageFull | QuotaExceeded));
        Self { why: format!("{e:#}"), disk_full }
    }
}

/// What a queue change asks of the caller: transfers to run, errors to show, a download that finished.
#[derive(Default)]
#[must_use = "started transfers only run when the caller spawns them"]
pub struct Step {
    pub start: Vec<Transfer>,
    pub errors: Vec<String>,
    pub finished: Option<Download>,
    /// A transfer just failed because the disk is full.
    pub disk_full: bool,
}

/// Downloads waiting, running, paused or failed, oldest first, into `<data>/downloads`; at most `MAX_ACTIVE` transfer at once.
pub struct Queue {
    dir: PathBuf,
    jobs: Vec<Job>,
    runs: u64,
}

impl Queue {
    /// The unfinished downloads of `db`; a download that was transferring when the app quit comes back paused,
    /// or queued if it is an automatic one: nobody is there to resume it.
    /// `.part` files no job owns are deleted.
    pub fn load(db: &Db, data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("downloads");
        let autos = db.auto_downloads()?;
        let job = |q: crate::db::QueuedDownload| {
            let auto = autos.get(&q.d.path).map(|a| a.failures);
            let state = if auto.is_some() && q.status == State::Active.as_str() { State::Queued } else { State::from_db(&q.status) };
            Job::new(q.d, q.source, q.headers, state, q.validator, q.total, auto)
        };
        let jobs: Vec<Job> = db.download_queue()?.into_iter().map(job).collect();
        clear_partial(&dir, &jobs.iter().map(|j| j.d.path.clone()).collect::<Vec<_>>());
        Ok(Self { dir, jobs, runs: 0 })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    /// Queue `source` (http URL or magnet) as `d`, named from its title; `hint` (a file name or URL path) gives the extension.
    pub fn add(&mut self, db: &Db, d: Download, source: String, headers: Vec<(String, String)>, hint: Option<&str>) -> Step {
        self.enqueue(db, d, source, headers, hint, None)
    }

    /// [`Queue::add`] for automatic downloads.
    pub fn add_auto(&mut self, db: &Db, d: Download, source: String, headers: Vec<(String, String)>, hint: Option<&str>) -> Step {
        self.enqueue(db, d, source, headers, hint, Some(0))
    }

    fn enqueue(&mut self, db: &Db, mut d: Download, source: String, headers: Vec<(String, String)>, hint: Option<&str>, auto: Option<u32>) -> Step {
        let res = reserve(&self.dir, &file_name(&d.title, hint)).and_then(|p| {
            d.path = p;
            db.transaction(|| {
                db.queue_download(&d, &source, &headers, State::Queued.as_str())?;
                if auto.is_some() { db.mark_auto(&d) } else { Ok(()) }
            })
            .inspect_err(|_| drop(std::fs::remove_file(part(&d.path))))
        });
        if let Err(e) = res {
            return Step { errors: vec![format!("download: {e:#}")], ..Default::default() };
        }
        self.jobs.push(Job::new(d, source, headers, State::Queued, String::new(), 0, auto));
        self.pump(db, Step::default())
    }

    /// Stop job `i`'s transfer; it keeps its `.part` file.
    pub fn pause(&mut self, db: &Db, i: usize) -> Step {
        if let Some(c) = self.jobs[i].cancel.take() {
            let _ = c.send(());
        }
        let step = self.set_state(db, i, State::Paused, Step::default());
        self.pump(db, step)
    }

    /// Resuming one that ran out of disk space also says there is some again, so the others like it no longer hold
    /// automatic downloads back.
    pub fn resume(&mut self, db: &Db, i: usize) -> Step {
        let was_full = self.jobs[i].state == State::DiskFull;
        let mut step = self.set_state(db, i, State::Queued, Step::default());
        for i in 0..self.jobs.len() {
            if was_full && self.jobs[i].state == State::DiskFull {
                step = self.set_state(db, i, State::Failed, step);
            }
        }
        self.pump(db, step)
    }

    /// Start waiting automatic downloads after a restart. Does nothing without any.
    pub fn start_auto(&mut self, db: &Db) -> Step {
        if self.jobs.iter().any(Job::is_auto) { self.pump(db, Step::default()) } else { Step::default() }
    }

    /// Try the failed job `i` again from `source`, looked up anew: links often expire.
    pub fn retry(&mut self, db: &Db, i: usize, source: String, headers: Vec<(String, String)>) -> Step {
        if let Err(e) = self.set_source(db, i, source, headers) {
            return Step { errors: vec![format!("saving download state: {e:#}")], ..Default::default() };
        }
        let step = self.set_state(db, i, State::Queued, Step::default());
        self.pump(db, step)
    }

    fn set_source(&mut self, db: &Db, i: usize, source: String, headers: Vec<(String, String)>) -> Result<()> {
        let j = &mut self.jobs[i];
        if j.source != source {
            db.set_download_source(&j.d, &source, &headers)?;
            j.validator = if is_torrent(&source) { IMMUTABLE.into() } else { String::new() };
            (j.source, j.headers, j.got, j.total) = (source, headers, 0, 0);
        } else if j.headers != headers {
            // Credentials can rotate on each lookup. Let If-Range decide whether the partial file still matches.
            db.set_download_headers(&j.d, &headers)?;
            j.headers = headers;
        }
        Ok(())
    }

    /// Drop every unfinished automatic download, as their addons may be hidden now. Those that ran out of disk space stay,
    /// to go on holding the others back, but without their link: resumed, they fail and get a new one.
    pub fn forget_auto(&mut self, db: &Db) -> Step {
        let mut step = Step::default();
        for i in (0..self.jobs.len()).rev().filter(|&i| self.jobs[i].is_auto()).collect::<Vec<_>>() {
            let kept = self.jobs[i].state == State::DiskFull && self.set_source(db, i, String::new(), vec![]).inspect_err(|e| step.errors.push(format!("saving download state: {e:#}"))).is_ok();
            if !kept {
                let removed = self.remove(db, i);
                step.start.extend(removed.start);
                step.errors.extend(removed.errors);
            }
        }
        // Removing one can start another that is then removed as well.
        step.start.retain(|t| self.jobs.iter().any(|j| j.d.path == t.path && j.run == t.run));
        step
    }

    /// Forget job `i`: stop it, delete its `.part` file and its row.
    pub fn remove(&mut self, db: &Db, i: usize) -> Step {
        let j = self.jobs.remove(i);
        if let Some(c) = j.cancel {
            let _ = c.send(());
        }
        drop(std::fs::remove_file(part(&j.d.path)));
        let mut step = Step::default();
        if let Err(e) = db.remove_download(&j.d) {
            step.errors.push(format!("removing download {}: {e:#}", j.d.title));
        }
        self.pump(db, step)
    }

    /// Apply what a transfer reported; events of a stopped or replaced run are dropped.
    pub fn on_event(&mut self, db: &Db, e: Event) -> Step {
        let mut step = Step::default();
        match e {
            Event::Progress { path, run, got, total, validator } => {
                let Some(j) = self.jobs.iter_mut().find(|j| j.d.path == path && j.run == run && j.state == State::Active) else { return step };
                if (j.total, &j.validator) != (total, &validator) {
                    (j.total, j.validator) = (total, validator);
                    if let Err(e) = db.set_download_meta(&j.d, &j.validator, j.total) {
                        step.errors.push(format!("saving download state: {e:#}"));
                    }
                }
                let dt = j.last.0.elapsed().as_secs_f64();
                if dt > 0.0 {
                    let rate = got.saturating_sub(j.last.1) as f64 / dt;
                    j.speed = if j.speed == 0.0 { rate } else { j.speed * 0.5 + rate * 0.5 };
                }
                (j.got, j.total, j.last) = (got, total, (Instant::now(), got));
                step
            }
            Event::Done { path, run, res } => {
                let Some(i) = self.jobs.iter().position(|j| j.d.path == path && j.run == run) else {
                    // Removed just as it finished: nothing lists the file, so it goes too.
                    if res.is_ok() && !self.jobs.iter().any(|j| j.d.path == path) {
                        drop(std::fs::remove_file(&path));
                    }
                    return step;
                };
                self.jobs[i].running = false;
                // A paused download's error only frees its slot; it was flushed, so Resume continues from the `.part` length.
                // A finished one (paused as it completed) is already renamed into place, so it is kept.
                if self.jobs[i].state != State::Active && res.is_err() {
                    self.jobs[i].got = part_len(&path);
                    return self.pump(db, step);
                }
                match res {
                    // The `.part` stays so Resume can continue it.
                    Err(e) => {
                        step.disk_full = e.disk_full;
                        let j = &mut self.jobs[i];
                        j.err = Some(e.why);
                        if let Some(n) = &mut j.auto {
                            *n += 1;
                            if let Err(e) = db.set_auto_failures(&j.d, *n) {
                                step.errors.push(format!("saving download state: {e:#}"));
                            }
                            // Nobody asked for it right now, so it gives back the space the rest of the system needs.
                            if e.disk_full && std::fs::File::create(part(&path)).is_ok() {
                                j.got = 0;
                            }
                        }
                        step = self.set_state(db, i, if e.disk_full { State::DiskFull } else { State::Failed }, step);
                    }
                    Ok(()) => {
                        let d = self.jobs.remove(i).d;
                        // A finished file the database can't list would be orphaned on disk, so it goes.
                        match db.add_download(&d).inspect_err(|_| drop(std::fs::remove_file(&d.path))) {
                            Ok(()) => step.finished = Some(d),
                            Err(e) => step.errors.push(format!("download {}: {e:#}", d.title)),
                        }
                    }
                }
                self.pump(db, step)
            }
        }
    }

    fn set_state(&mut self, db: &Db, i: usize, state: State, mut step: Step) -> Step {
        let j = &mut self.jobs[i];
        (j.state, j.speed) = (state, 0.0);
        if let Err(e) = db.set_download_state(&j.d, state.as_str()) {
            step.errors.push(format!("saving download state: {e:#}"));
        }
        step
    }

    /// Start queued jobs, the user's own before automatic ones and then oldest first, while fewer than `MAX_ACTIVE` transfer.
    fn pump(&mut self, db: &Db, mut step: Step) -> Step {
        // A stopped job whose task is still flushing keeps its slot and can't restart yet.
        let busy = self.jobs.iter().filter(|j| j.running || j.state == State::Active).take(MAX_ACTIVE).count();
        if busy == MAX_ACTIVE {
            return step;
        }
        let slots = MAX_ACTIVE - busy;
        let queued = |auto| self.jobs.iter().enumerate().filter_map(move |(i, j)| {
            (j.state == State::Queued && !j.running && j.is_auto() == auto).then_some(i)
        });
        let mut start: Vec<_> = queued(false).take(slots).collect();
        if start.len() < slots && !self.jobs.iter().any(|j| j.state == State::DiskFull && j.is_auto()) {
            start.extend(queued(true).take(slots - start.len()));
        }
        for i in start {
            step = self.set_state(db, i, State::Active, step);
            self.runs += 1;
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let j = &mut self.jobs[i];
            (j.run, j.cancel, j.err, j.last, j.running) = (self.runs, Some(cancel), None, (Instant::now(), j.got), true);
            step.start.push(Transfer { path: j.d.path.clone(), run: j.run, source: j.source.clone(), headers: j.headers.clone(), prev: (j.validator.clone(), j.total), limits: if j.is_auto() { Limits::AUTO } else { Limits::ASKED }, cancel: cancelled });
        }
        step
    }
}

/// Run a transfer to its end, reporting through `report`. `engine` is awaited only for a magnet, whose torrent is
/// pinned meanwhile so playing or stopping another title doesn't pause it mid-download.
pub async fn run(t: Transfer, engine: impl Future<Output = Result<std::sync::Arc<TorrentEngine>>>, report: impl Fn(Event)) {
    let Transfer { path, run, source, headers, prev, limits, mut cancel } = t;
    let res = async {
        let (url, headers, pin) = if is_torrent(&source) {
            let engine = engine.await?;
            let (url, _) = engine.stream_url(&source, true).await?;
            (url.clone(), vec![], Some((engine, url)))
        } else {
            (source, headers, None)
        };
        let progress = |got, total, validator: &str| report(Event::Progress { path: path.clone(), run, got, total, validator: validator.to_string() });
        // Pausing or dropping the job sends or drops the sender; fetch flushes its file before returning.
        let res = fetch_within(limits, &url, &headers, &path, (&prev.0, prev.1), &mut cancel, progress).await;
        // shortcut: a paused torrent is unpinned but keeps its cache copy until the next playback releases it; resume re-adds it.
        if let Some((engine, url)) = pin {
            engine.unpin(&url).await;
        }
        res
    };
    let res = res.await.map_err(Failure::from);
    report(Event::Done { path, run, res });
}

/// Delete `.part` files left by downloads cut off when the app quit, except those of `keep` (queued or paused downloads).
fn clear_partial(dir: &Path, keep: &[PathBuf]) {
    let keep: Vec<PathBuf> = keep.iter().map(|p| part(p)).collect();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "part") && !keep.contains(&e.path()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Stored in place of an ETag for sources that cannot change under us (a torrent stream is fixed by its info hash).
const IMMUTABLE: &str = "immutable";

/// Byte offset to continue from after asking for `bytes=have-`: `have` only if the server answered 206
/// with a `Content-Range` that covers the rest of the expected file, else 0 (start over).
pub fn resume_start(have: u64, status: u16, content_range: Option<&str>, total: u64) -> u64 {
    match content_range.and_then(byte_range) {
        Some((start, end, all)) if status == 206 && start == have && all == total && start < total && end == total - 1 => have,
        _ => 0,
    }
}

/// What a transfer may write.
#[derive(Clone, Copy)]
struct Limits {
    /// Largest file.
    max: u64,
    /// Disk space to leave free.
    reserve: u64,
    /// Nobody chose this file.
    auto: bool,
}

impl Limits {
    const ASKED: Self = Self { max: u64::MAX, reserve: RESERVE, auto: false };
    const AUTO: Self = Self { max: MAX_AUTO, reserve: RESERVE, auto: true };
    /// For the app itself.
    const NONE: Self = Self { max: u64::MAX, reserve: 0, auto: false };

    /// Fails like a full disk when writing `bytes` more would leave less than the reserve. Unknown free space is no reason to fail.
    fn check_space(self, file: &Path, bytes: u64) -> Result<()> {
        let Some(Ok(free)) = file.parent().map(fs2::available_space) else { return Ok(()) };
        // A full disk stops all automatic downloads, which one file that is too large for this disk must not.
        ensure!(!self.auto || free < self.reserve || free - self.reserve >= bytes, "the file is larger than the free disk space");
        if free < bytes.saturating_add(self.reserve) {
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull)).context("not enough free disk space");
        }
        Ok(())
    }
}

/// [`fetch_within`] no limits.
pub async fn fetch(url: &str, headers: &[(String, String)], dest: &Path, prev: (&str, u64), cancel: &mut tokio::sync::oneshot::Receiver<()>, progress: impl FnMut(u64, u64, &str)) -> Result<()> {
    fetch_within(Limits::NONE, url, headers, dest, prev, cancel, progress).await
}

/// Download `url` (with the addon's request `headers`) into `part(dest)`, then move it to `dest`.
/// Continues a `.part` left by a pause only if the file is unchanged: `prev` is the validator (ETag or
/// Last-Modified, sent as `If-Range`) and total size stored when it started; without them it restarts.
/// `progress(got, total, validator)` runs about 4 times a second. When `cancel` fires (or its sender
/// drops) the written bytes are flushed first, so the `.part` length is the resume offset.
async fn fetch_within(limits: Limits, url: &str, headers: &[(String, String)], dest: &Path, prev: (&str, u64), cancel: &mut tokio::sync::oneshot::Receiver<()>, mut progress: impl FnMut(u64, u64, &str)) -> Result<()> {
    // No total timeout: a movie can take hours. A stalled connection still fails.
    let client = crate::addon::with_proxy(reqwest::Client::builder().user_agent(crate::addon::user_agent()).connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(120)))?.build()?;
    let tmp = part(dest);
    let mut have = tokio::fs::metadata(&tmp).await.map_or(0, |m| m.len());
    if prev.0.is_empty() || prev.1 == 0 {
        have = 0;
    }
    let (mut resp, start) = loop {
        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            if prev.0 != IMMUTABLE {
                req = req.header(reqwest::header::IF_RANGE, prev.0);
            }
        }
        let resp = tokio::select! { r = req.send() => r.map_err(reqwest::Error::without_url).context("download")?, _ = &mut *cancel => anyhow::bail!("stopped") };
        // 416: the `.part` is not a prefix of the file (or is all of it); start over.
        if have > 0 && resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            have = 0;
            continue;
        }
        let resp = resp.error_for_status().map_err(reqwest::Error::without_url)?;
        // reqwest can return a redirect without a usable Location. Its body is not the file.
        ensure!(resp.status().is_success(), "unexpected download response: {}", resp.status());
        let cr = resp.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok());
        let start = if have > 0 { resume_start(have, resp.status().as_u16(), cr, prev.1) } else { 0 };
        // Some servers ignore If-Range even when a different file has the same size.
        // A 206 may omit the validator, so compare only when the server repeats it.
        // Some servers send unquoted ETags. Only a date belongs to Last-Modified.
        let field = if jiff::fmt::rfc2822::parse(prev.0).is_ok() { reqwest::header::LAST_MODIFIED } else { reqwest::header::ETAG };
        let changed = prev.0 != IMMUTABLE && resp.headers().get(field).is_some_and(|v| v != prev.0);
        // A server may cap open-ended ranges. Try the whole file once before giving up.
        if have > 0 && (start == 0 || changed) && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            have = 0;
            continue;
        }
        // Content-Length on a 206 counts only this response. A shorter range would
        // otherwise be marked finished and replace a good partial download.
        if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            let (first, last, total) = cr.and_then(byte_range).context("invalid download range")?;
            ensure!(first == start && start < total && last == total - 1 && resp.content_length() == Some(total - start), "the server sent only part of the video");
        }
        break (resp, start);
    };
    let kind = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    ensure!(!["mpegurl", "dash+xml"].iter().any(|t| kind.contains(t)), "{kind} is a streaming playlist, not a video file, so it can't be downloaded");
    ensure!(!kind.starts_with("text/html"), "the server sent a web page, not a video file");
    // Some providers return an error document with HTTP 200 even for a direct video URL.
    let media_type = kind.split(';').next().unwrap_or_default().trim();
    ensure!(!matches!(media_type, "application/json" | "text/json") && !media_type.ends_with("+json"), "the server sent JSON instead of a media file");
    // A live or endless stream has no length; refusing it keeps a download from filling the disk.
    let Some(body) = resp.content_length() else { anyhow::bail!("the server gave no file size (likely a live stream), so it can't be downloaded") };
    ensure!(body > 0 || start > 0, "the server sent an empty file");
    let len = start.saturating_add(body);
    ensure!(len <= limits.max, "the file is too large for an automatic download");
    limits.check_space(&tmp, body)?;
    let h = |n| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    // A matching If-Range response may omit the validator. Keep it for the next interruption.
    let fallback = if start > 0 || prev.0 == IMMUTABLE { prev.0 } else { "" };
    let validator = h("etag").filter(|e| !e.starts_with("W/")).or_else(|| h("last-modified")).unwrap_or_else(|| fallback.into());
    let mut f = tokio::fs::OpenOptions::new().write(true).create(true).append(start > 0).truncate(start == 0).open(&tmp).await?;
    let mut got = start;
    let mut last = Instant::now();
    // A torrent waits for its peers, not for a server.
    let (mut window, mut space_at) = ((Instant::now(), got), got);
    progress(got, len, &validator);
    loop {
        let chunk = tokio::select! {
            c = resp.chunk() => c.map_err(reqwest::Error::without_url)?,
            _ = &mut *cancel => {
                // Await the last buffered write so the `.part` length is exactly what was received.
                f.flush().await?;
                f.sync_all().await?;
                anyhow::bail!("stopped")
            }
        };
        let Some(chunk) = chunk else { break };
        f.write_all(&chunk).await?;
        got += chunk.len() as u64;
        if got - space_at >= SPACE_CHECK {
            space_at = got;
            limits.check_space(&tmp, 0)?;
        }
        if prev.0 != IMMUTABLE && window.0.elapsed() >= SLOW_WINDOW {
            if got - window.1 < SLOW_BYTES {
                f.flush().await?;
                f.sync_all().await?;
                anyhow::bail!("the server sends too slowly");
            }
            window = (Instant::now(), got);
        }
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            progress(got, len, &validator);
        }
    }
    ensure!(len == got, "download cut off at {got} of {len} bytes");
    f.flush().await?;
    f.sync_all().await?;
    finish(&tmp, dest)
}

/// Move `part` to `dest`, failing rather than overwriting a file created there since `reserve`.
fn finish(part: &Path, dest: &Path) -> Result<()> {
    match std::fs::hard_link(part, dest) {
        Ok(()) => {
            // The file is complete; a stale `.part` is cleared at the next start.
            let _ = std::fs::remove_file(part);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e).with_context(|| format!("{} already exists", dest.display())),
        // shortcut: no hard links on this file system (e.g. FAT), so check then rename; racy, but only against other apps writing our downloads folder.
        Err(_) => {
            ensure!(!dest.exists(), "{} already exists", dest.display());
            Ok(std::fs::rename(part, dest)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_disk_counts_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.part");
        let full = |l: Limits, bytes| l.check_space(&file, bytes).map_err(|e| Failure::from(e).disk_full);
        let huge = Limits { reserve: u64::MAX, ..Limits::AUTO };
        assert_eq!((full(Limits::NONE, 1), full(Limits::ASKED, u64::MAX)), (Ok(()), Err(true)));
        assert_eq!((full(Limits { reserve: 0, ..Limits::AUTO }, u64::MAX), full(huge, 0)), (Err(false), Err(true)), "one file that doesn't fit, and no room at all");
    }

    #[tokio::test]
    async fn long_video_stems_keep_each_copy_that_fits() {
        let dir = tempfile::tempdir().unwrap();
        let stem = "v".repeat(238);
        let video = dir.path().join(format!("{stem}.mkv"));
        std::fs::write(&video, "").unwrap();
        for suffix in [".en.srt", ".en (2).srt"] {
            let path = save_for_video(&video, dir.path(), "Movie", "en", b"text").await.unwrap();
            assert_eq!(path, dir.path().join(format!("{stem}{suffix}")));
        }
    }

    #[tokio::test]
    async fn saved_subtitles_reopen_with_the_local_video() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.2026.mkv");
        std::fs::write(&video, "").unwrap();
        let downloads = dir.path().join("downloads");
        for name in ["Movie.2026.pt-BR.srt", "Movie.2026.pt-BR (2).srt"] {
            assert_eq!(save_for_video(&video, &downloads, "Movie", "pt-BR", b"text").await.unwrap(), dir.path().join(name));
        }
        let tracks = crate::player::sidecar_subs(&video);
        assert_eq!(tracks.iter().map(|(_, lang)| lang.as_str()).collect::<Vec<_>>(), ["pt-br", "pt-br"]);
        for lang in ["", "", "../eng"] {
            let path = save_for_video(&video, &downloads, "Movie", lang, b"text").await.unwrap();
            assert_eq!(path.parent(), Some(dir.path()));
        }
        assert_eq!(crate::player::sidecar_subs(&video).len(), 5);
        let remote = Path::new("https://example.org/video");
        assert_eq!(save_for_video(remote, &downloads, "Movie", "eng", b"text").await.unwrap(), downloads.join("Movie eng.srt"));
    }

    #[test]
    fn file_names_stay_in_the_folder() {
        assert_eq!(file_name("Movie: The Sequel", Some("Movie.2024.1080p.MP4")), "Movie_ The Sequel.mp4");
        assert_eq!(file_name("../../etc/passwd", None), "______etc_passwd.mkv");
        assert_eq!(file_name("a\\b\u{202e}c\n", Some("/stream/0")), "a_b_c_.mkv");
        assert_eq!(file_name("  ", Some("x.exe")), "download.mkv", "blank title, non-media extension");
        assert_eq!(file_name("..", None), "__.mkv");
        assert_eq!(file_name(&"x".repeat(500), None).len(), 124);
        assert!(file_name(&"é".repeat(500), None).len() <= 124, "capped by bytes");
        assert_eq!(file_name("nul", None), "_nul.mkv");
        assert_eq!(file_name("com¹", Some("a.mp4")), "_com¹.mp4");
        assert_eq!(subtitle_name("LpT²", ""), "_LpT².srt");
        assert_eq!(file_name("COM³", None), "_COM³.mkv");
        assert_eq!(file_name("Film²", None), "Film².mkv");
        assert_eq!(subtitle_name("../x/Film: 2", "eng"), "___x_Film_ 2 eng.srt");
        assert_eq!(subtitle_name("Film", "../eng"), "Film ___eng.srt");
        assert_eq!(subtitle_name("Film", ""), "Film.srt");
    }

    #[tokio::test]
    async fn long_subtitle_names_keep_the_language() {
        let dir = tempfile::tempdir().unwrap();
        let title = "映画".repeat(40);
        for lang in ["eng", "pt-BR"] {
            let path = save_subtitle(dir.path(), &title, lang, b"hello").await.unwrap();
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("映画") && name.ends_with(&format!(" {lang}.srt")), "{name}");
            assert_eq!(std::fs::read(path).unwrap(), b"hello");
        }
    }

    #[test]
    fn a_subtitle_save_preserves_a_file_created_after_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("Film eng.srt");
        let rt = tokio::runtime::Builder::new_current_thread().max_blocking_threads(1).build().unwrap();
        rt.block_on(async {
            // Hold the filesystem worker so the other writer can claim the name before the write completes.
            let (release, wait) = tokio::sync::oneshot::channel::<()>();
            let worker = tokio::task::spawn_blocking(move || wait.blocking_recv());
            let mut save = std::pin::pin!(save_subtitle(dir.path(), "Film", "eng", b"download"));
            assert!(futures_util::poll!(&mut save).is_pending());
            std::fs::write(&dest, b"other writer").unwrap();
            release.send(()).unwrap();
            worker.await.unwrap().unwrap();
            assert!(save.await.is_err());
        });
        assert_eq!(std::fs::read(&dest).unwrap(), b"other writer");
        assert!(!part(&dest).exists());
    }

    #[tokio::test]
    async fn subtitle_fallback_only_writes_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("Film eng.srt");
        // A missing temporary file forces a non-collision publish error on every filesystem.
        let missing = || tempfile::TempPath::try_from_path(part(&dest)).unwrap();
        publish_subtitle(missing(), &dest, b"first").await.unwrap();
        assert_eq!(publish_subtitle(missing(), &dest, b"second").await.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dest).unwrap(), b"first");
    }

    #[test]
    fn subtitle_names_leave_room_for_numbered_partial_files() {
        let name = subtitle_name(&"映".repeat(40), &"語".repeat(40));
        let stem = name.strip_suffix(".srt").unwrap();
        assert!(stem.ends_with(&"語".repeat(40)));
        assert!(part(Path::new(&format!("{stem} (999).srt"))).as_os_str().len() <= 255);
    }

    #[test]
    fn reserve_picks_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let a = reserve(dir.path(), "A.mkv").unwrap();
        let b = reserve(dir.path(), "A.mkv").unwrap();
        assert_eq!((a.file_name().unwrap(), b.file_name().unwrap()), ("A.mkv".as_ref(), "A (2).mkv".as_ref()));
        assert!(part(&a).exists() && !a.exists());
        clear_partial(dir.path(), std::slice::from_ref(&b));
        assert!(part(&b).exists() && !part(&a).exists());
        clear_partial(dir.path(), &[]);
        assert!(!part(&a).exists() && !part(&b).exists());
    }

    fn queue() -> (tempfile::TempDir, Db, Queue) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let q = Queue::load(&db, dir.path()).unwrap();
        (dir, db, q)
    }

    fn add(db: &Db, q: &mut Queue, title: &str) -> Step {
        let d = Download { path: PathBuf::new(), kind: "movie".into(), meta_id: title.into(), video_id: title.into(), title: title.into() };
        q.add(db, d, format!("https://x.example/{title}.mkv"), vec![], None)
    }

    fn done(q: &mut Queue, db: &Db, t: &Transfer, res: std::result::Result<(), String>) -> Step {
        q.on_event(db, Event::Done { path: t.path.clone(), run: t.run, res: res.map_err(|e| anyhow::anyhow!(e).into()) })
    }

    #[test]
    fn queue_runs_the_oldest_up_to_the_limit() {
        let (_d, db, mut q) = queue();
        let a = add(&db, &mut q, "A").start;
        let b = add(&db, &mut q, "B").start;
        assert!(add(&db, &mut q, "C").start.is_empty(), "both slots taken");
        assert_eq!(q.jobs().iter().map(|j| j.state).collect::<Vec<_>>(), [State::Active, State::Active, State::Queued]);
        // A paused job keeps its slot until its task has flushed and reported.
        assert!(q.pause(&db, 0).start.is_empty());
        let next = done(&mut q, &db, &a[0], Err("cancelled".into())).start;
        assert_eq!(next.len(), 1);
        assert_eq!(q.jobs()[0].state, State::Paused);
        assert!(q.jobs()[0].err.is_none(), "a pause is not a failure");
        // A finished job leaves the queue for the finished list.
        let fin = done(&mut q, &db, &b[0], Ok(()));
        assert_eq!(fin.finished.map(|d| d.title), Some("B".into()));
        assert_eq!(db.downloads().unwrap().len(), 1);
        let failed = done(&mut q, &db, &next[0], Err("404".into()));
        assert!(failed.finished.is_none());
        assert_eq!((q.jobs()[1].state, q.jobs()[1].err.as_deref()), (State::Failed, Some("404")));
        // Resume restarts the paused one; removing forgets it.
        assert_eq!(q.resume(&db, 0).start.len(), 1);
        _ = q.remove(&db, 0);
        assert_eq!(q.jobs().len(), 1);
    }

    #[test]
    fn events_of_a_replaced_run_are_dropped() {
        let (_d, db, mut q) = queue();
        let first = add(&db, &mut q, "A").start;
        _ = q.pause(&db, 0);
        _ = done(&mut q, &db, &first[0], Err("cancelled".into()));
        let second = q.resume(&db, 0).start;
        let progress = |t: &Transfer, got| Event::Progress { path: t.path.clone(), run: t.run, got, total: 10, validator: "v".into() };
        _ = q.on_event(&db, progress(&first[0], 7));
        assert_eq!(q.jobs()[0].got, 0, "the old run's progress is ignored");
        _ = q.on_event(&db, progress(&second[0], 4));
        assert_eq!((q.jobs()[0].got, q.jobs()[0].total), (4, 10));
        assert!(done(&mut q, &db, &first[0], Ok(())).finished.is_none());
        assert_eq!(q.jobs()[0].state, State::Active);
    }

    #[test]
    fn a_download_cut_off_by_quitting_comes_back_paused() {
        let (dir, db, mut q) = queue();
        _ = add(&db, &mut q, "A");
        let q = Queue::load(&db, dir.path()).unwrap();
        assert_eq!(q.jobs()[0].state, State::Paused);
        assert_eq!(State::from_db(State::Queued.as_str()), State::Queued);
    }

    fn add_auto(db: &Db, q: &mut Queue, title: &str) -> Step {
        let d = Download { path: PathBuf::new(), kind: "series".into(), meta_id: "s".into(), video_id: title.into(), title: title.into() };
        q.add_auto(db, d, format!("https://x.example/{title}.mkv"), vec![], None)
    }

    #[test]
    fn an_automatic_download_goes_on_after_a_restart() {
        let (dir, db, mut q) = queue();
        _ = add_auto(&db, &mut q, "A");
        _ = add(&db, &mut q, "B");
        let mut q = Queue::load(&db, dir.path()).unwrap();
        assert_eq!(q.jobs().iter().map(|j| (j.is_auto(), j.state)).collect::<Vec<_>>(), [(true, State::Queued), (false, State::Paused)]);
        assert_eq!(q.start_auto(&db).start.len(), 1);
        // Paused by the user: it stays so.
        _ = q.pause(&db, 0);
        let mut q = Queue::load(&db, dir.path()).unwrap();
        assert!(q.start_auto(&db).start.is_empty() && q.jobs()[0].state == State::Paused);
    }

    #[test]
    fn a_failing_automatic_download_is_retried_a_few_times_only() {
        let (dir, db, mut q) = queue();
        let mut t = add_auto(&db, &mut q, "A").start;
        for n in 1..=MAX_FAILURES {
            assert_eq!(t.len(), 1, "transfer {n}");
            assert!(done(&mut q, &db, &t[0], Err("404".into())).start.is_empty(), "not at once");
            // The count outlives a restart.
            q = Queue::load(&db, dir.path()).unwrap();
            assert!(q.start_auto(&db).start.is_empty(), "only with a new lookup");
            assert_eq!(q.jobs()[0].can_retry(), n < MAX_FAILURES);
            if n < MAX_FAILURES {
                t = q.retry(&db, 0, format!("https://x.example/{n}"), vec![]).start;
                assert_eq!(t[0].source, format!("https://x.example/{n}"));
            }
        }
        assert_eq!(q.resume(&db, 0).start.len(), 1, "the user still can");
        // One the user asked for is never retried.
        let (_d, db, mut q) = queue();
        let t = add(&db, &mut q, "M").start;
        _ = done(&mut q, &db, &t[0], Err("404".into()));
        assert!(!q.jobs()[0].can_retry());
    }

    #[test]
    fn retry_uses_refreshed_headers_at_the_same_url() {
        let (dir, db, mut q) = queue();
        let first = add_auto(&db, &mut q, "A").start;
        let t = &first[0];
        std::fs::write(part(&t.path), b"ab").unwrap();
        _ = q.on_event(&db, Event::Progress { path: t.path.clone(), run: t.run, got: 2, total: 10, validator: "old".into() });
        _ = done(&mut q, &db, t, Err("403".into()));

        let headers = vec![("Referer".into(), "https://new.example/".into())];
        let retry = q.retry(&db, 0, t.source.clone(), headers.clone()).start;
        assert_eq!(retry[0].headers, headers);
        assert_eq!(retry[0].prev, ("old".into(), 10));

        let restarted = Queue::load(&db, dir.path()).unwrap().start_auto(&db).start;
        assert_eq!(restarted[0].headers, headers);
        assert_eq!(restarted[0].prev, ("old".into(), 10));
    }

    #[test]
    fn the_users_downloads_go_before_automatic_ones() {
        let (_d, db, mut q) = queue();
        let a = add_auto(&db, &mut q, "A").start;
        for t in ["B", "C"] {
            _ = add_auto(&db, &mut q, t);
        }
        assert!(add(&db, &mut q, "M").start.is_empty(), "both slots taken");
        let next = done(&mut q, &db, &a[0], Err("404".into())).start;
        assert!(next.len() == 1 && next[0].source.ends_with("M.mkv"));
    }

    #[test]
    fn a_download_removed_as_it_finishes_leaves_no_file() {
        let (_d, db, mut q) = queue();
        let t = add(&db, &mut q, "A").start;
        std::fs::rename(part(&t[0].path), &t[0].path).unwrap();
        _ = q.remove(&db, 0);
        assert!(done(&mut q, &db, &t[0], Ok(())).finished.is_none());
        assert!(!t[0].path.exists());
    }

    #[test]
    fn a_full_disk_holds_automatic_downloads_until_the_user_acts() {
        let (dir, db, mut q) = queue();
        let mut run = add_auto(&db, &mut q, "A").start;
        run.extend(add_auto(&db, &mut q, "B").start);
        assert!(add_auto(&db, &mut q, "C").start.is_empty());
        std::fs::write(part(&run[0].path), b"half").unwrap();
        for t in &run {
            let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
            let step = q.on_event(&db, Event::Done { path: t.path.clone(), run: t.run, res: Err(anyhow::Error::from(full).context("write").into()) });
            assert!(step.disk_full && step.start.is_empty(), "C doesn't run into it too");
        }
        assert_eq!(part_len(&run[0].path), 0, "its part file gives the space back");
        // Also after a restart, and through the regular retries. A download the user asks for still runs.
        let mut q = Queue::load(&db, dir.path()).unwrap();
        assert_eq!(q.jobs().iter().map(|j| j.state).collect::<Vec<_>>(), [State::DiskFull, State::DiskFull, State::Queued]);
        assert!(q.start_auto(&db).start.is_empty());
        assert_eq!(add(&db, &mut q, "M").start.len(), 1);
        _ = q.remove(&db, 3);
        // Resuming something else says nothing about the disk.
        let m = add(&db, &mut q, "M").start;
        _ = q.pause(&db, 3);
        _ = done(&mut q, &db, &m[0], Err("stopped".into()));
        assert!(q.resume(&db, 3).start.iter().all(|t| t.source.ends_with("M.mkv")) && q.jobs()[0].state == State::DiskFull);
        _ = q.remove(&db, 3);
        assert_eq!(q.resume(&db, 0).start.len(), 2, "A and the waiting C");
        assert_eq!(q.jobs()[1].state, State::Failed);
    }

    #[test]
    fn forgetting_automatic_downloads_keeps_the_full_disk_stop_without_the_link() {
        let (dir, db, mut q) = queue();
        let t = add_auto(&db, &mut q, "A").start;
        _ = add_auto(&db, &mut q, "B");
        _ = add(&db, &mut q, "M");
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        _ = q.on_event(&db, Event::Done { path: t[0].path.clone(), run: t[0].run, res: Err(anyhow::Error::from(full).into()) });
        _ = q.forget_auto(&db);
        for q in [&q, &Queue::load(&db, dir.path()).unwrap()] {
            assert_eq!(q.jobs().iter().map(|j| (j.d.title.as_str(), j.source.as_str())).collect::<Vec<_>>(), [("A", ""), ("M", "https://x.example/M.mkv")]);
            assert_eq!(q.jobs()[0].state, State::DiskFull);
        }
        assert!(add_auto(&db, &mut q, "C").start.is_empty(), "still held");
    }

    #[test]
    fn resume_needs_a_matching_206() {
        assert_eq!(resume_start(5, 206, Some("bytes 5-9/10"), 10), 5);
        assert_eq!(resume_start(5, 206, Some("bytes 5-7/10"), 10), 0, "capped range");
        assert_eq!(resume_start(5, 200, None, 10), 0, "range ignored");
        assert_eq!(resume_start(5, 206, Some("bytes 0-9/10"), 10), 0, "wrong offset");
        assert_eq!(resume_start(5, 206, Some("bytes 5-12/13"), 10), 0, "file size changed");
        assert_eq!(resume_start(5, 206, Some("bytes 5-9/*"), 10), 0, "unknown total");
        assert_eq!(resume_start(5, 206, None, 10), 0);
    }

    #[test]
    fn finish_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"new").unwrap();
        std::fs::write(&dest, b"theirs").unwrap();
        assert!(finish(&part(&dest), &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"theirs");
        std::fs::remove_file(&dest).unwrap();
        finish(&part(&dest), &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert!(!part(&dest).exists());
    }

    #[tokio::test]
    async fn fetch_writes_the_file() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0; 1024]);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("", 0), &mut rx, |_, _, _| {}).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        assert!(!part(&dest).exists());
    }

    /// Serves one canned response per connection and returns the lower-cased requests.
    fn serve(responses: Vec<&'static [u8]>) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            use std::io::{Read, Write};
            responses
                .into_iter()
                .map(|r| {
                    let (mut s, _) = listener.accept().unwrap();
                    let mut buf = [0; 1024];
                    let n = s.read(&mut buf).unwrap();
                    s.write_all(r).unwrap();
                    String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
                })
                .collect()
        });
        (addr, h)
    }

    #[tokio::test]
    async fn redirects_still_download_the_target_file() {
        let (addr, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /video\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        ]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("", 0), &mut rx, |_, _, _| {}).await.unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), b"hello");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn unfollowed_redirects_and_json_are_not_saved_as_media() {
        for (prefix, response) in [
            ("", &b"HTTP/1.1 300 Multiple Choices\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved"[..]),
            ("he", b"HTTP/1.1 302 Found\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved"),
            ("", &b"HTTP/1.1 200 OK\r\nContent-Type: Application/JSON; charset=utf-8\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"[..]),
            ("he", b"HTTP/1.1 200 OK\r\nContent-Type: application/problem+json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"),
            ("he", b"HTTP/1.1 206 Partial Content\r\nContent-Type: text/json\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{}\n"),
        ] {
            let (addr, server) = serve(vec![response]);
            let dir = tempfile::tempdir().unwrap();
            let dest = reserve(dir.path(), "a.mp4").unwrap();
            std::fs::write(part(&dest), prefix).unwrap();
            let (_tx, mut rx) = tokio::sync::oneshot::channel();
            let result = fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("v1", 5), &mut rx, |_, _, _| {}).await;
            server.join().unwrap();
            assert!(result.is_err() && !dest.exists());
            assert_eq!(std::fs::read(part(&dest)).unwrap(), prefix.as_bytes());
        }
    }

    #[tokio::test]
    async fn a_partial_response_cannot_finish_an_incomplete_file() {
        for (prefix, response) in [
            ("", &b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-1/5\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhe"[..]),
            ("he", &b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 2\r\nConnection: close\r\n\r\nll"[..]),
        ] {
            let (addr, server) = serve(vec![response]);
            let dir = tempfile::tempdir().unwrap();
            let dest = reserve(dir.path(), "a.mp4").unwrap();
            std::fs::write(part(&dest), prefix).unwrap();
            let (_tx, mut rx) = tokio::sync::oneshot::channel();
            let result = fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("v1", 5), &mut rx, |_, _, _| {}).await;
            server.join().unwrap();
            assert!(result.is_err() && !dest.exists(), "{prefix:?}");
            assert_eq!(std::fs::read(part(&dest)).unwrap(), prefix.as_bytes());
        }
    }

    #[tokio::test]
    async fn a_capped_range_falls_back_to_a_whole_file_request() {
        let (addr, server) = serve(vec![
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-3/5\r\nContent-Length: 2\r\nConnection: close\r\n\r\nll",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        ]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"he").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        let mut reported = Vec::new();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("v1", 5), &mut rx, |_, _, v| reported.push(v.to_owned())).await.unwrap();
        assert_eq!(reported.first().map(String::as_str), Some(""));
        assert_eq!(std::fs::read(dest).unwrap(), b"hello");
        let reqs = server.join().unwrap();
        assert!(reqs[0].contains("range: bytes=2-") && !reqs[1].contains("range:"));
    }

    #[tokio::test]
    async fn resume_compares_each_validator_with_its_own_header() {
        for validator in ["abc123", "Wed, 21 Oct 2015 07:28:00 GMT"] {
            let (addr, server) = serve(vec![b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\nETag: abc123\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nConnection: close\r\n\r\nllo"]);
            let dir = tempfile::tempdir().unwrap();
            let dest = reserve(dir.path(), "a.mp4").unwrap();
            std::fs::write(part(&dest), b"he").unwrap();
            let (_tx, mut rx) = tokio::sync::oneshot::channel();
            fetch(&format!("http://{addr}/a.mp4"), &[], &dest, (validator, 5), &mut rx, |_, _, _| {}).await.unwrap();
            server.join().unwrap();
            assert_eq!(std::fs::read(dest).unwrap(), b"hello");
        }
    }

    #[tokio::test]
    async fn fetch_resumes_with_a_range() {
        let (addr, server) = serve(vec![b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\nConnection: close\r\n\r\nllo"]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"he").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        let mut reported = Vec::new();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("\"v1\"", 5), &mut rx, |_, _, v| reported.push(v.to_owned())).await.unwrap();
        assert_eq!(reported.first().map(String::as_str), Some("\"v1\""));
        let req = &server.join().unwrap()[0];
        assert!(req.contains("range: bytes=2-") && req.contains("if-range: \"v1\""), "{req}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn a_range_covering_the_whole_file_is_usable() {
        let (addr, server) = serve(vec![b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("", 0), &mut rx, |_, _, _| {}).await.unwrap();
        server.join().unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn fetch_restarts_when_the_file_changed() {
        // The server ignores If-Range's mismatch by sending a 206 of a different total, then serves the whole new file.
        let (addr, server) = serve(vec![
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-8/9\r\nContent-Length: 7\r\nConnection: close\r\n\r\nrld-new",
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nETag: \"v2\"\r\nConnection: close\r\n\r\nworld-new",
        ]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"he").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        let seen = std::cell::RefCell::new(String::new());
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("\"v1\"", 5), &mut rx, |_, _, v| *seen.borrow_mut() = v.to_string()).await.unwrap();
        let reqs = server.join().unwrap();
        assert!(reqs[0].contains("range: bytes=2-") && !reqs[1].contains("range:"), "{reqs:?}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"world-new");
        assert_eq!(*seen.borrow(), "\"v2\"");
    }

    #[tokio::test]
    async fn fetch_restarts_when_a_same_size_file_changed() {
        let (addr, server) = serve(vec![
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\nETag: \"v2\"\r\nConnection: close\r\n\r\nrld",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nETag: \"v2\"\r\nConnection: close\r\n\r\nworld",
        ]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"he").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("\"v1\"", 5), &mut rx, |_, _, _| {}).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"world");
        assert!(!server.join().unwrap()[1].contains("range:"));
    }

    #[tokio::test]
    async fn fetch_without_a_validator_restarts() {
        let (addr, server) = serve(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"]);
        let dir = tempfile::tempdir().unwrap();
        let dest = reserve(dir.path(), "a.mp4").unwrap();
        std::fs::write(part(&dest), b"he").unwrap();
        let (_tx, mut rx) = tokio::sync::oneshot::channel();
        fetch(&format!("http://{addr}/a.mp4"), &[], &dest, ("", 5), &mut rx, |_, _, _| {}).await.unwrap();
        assert!(!server.join().unwrap()[0].contains("range:"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
    }
}
