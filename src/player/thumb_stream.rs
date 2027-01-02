//! Feeds the seek-preview mpv from a [`ByteSource`] whose bytes may still be missing (a downloading torrent),
//! and decides when a missing part is worth fetching: only for the preview the pointer rests on, only while
//! playback has buffer to spare, and only for a few seconds.

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A media file that may be only partly there.
pub trait ByteSource: Send + Sync {
    /// Size of the whole file.
    fn size(&self) -> u64;
    /// Copies bytes from `pos` (inside the file) into `buf`; `None` when the byte at `pos` is missing.
    fn read(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<Option<usize>>;
    /// Blocks until the byte at `pos` is there (true); gives up once `keep` turns false.
    fn fetch(&self, pos: u64, keep: &dyn Fn() -> bool) -> bool;
}

/// Minimum time for mpv to finish a frame when it reads ahead into a missing part.
const GRACE: Duration = Duration::from_millis(50);

/// How long the pointer rests on a missing part before it is fetched, so a sweep over the bar fetches nothing.
const REST: Duration = Duration::from_millis(200);

/// Longest time one preview may fetch.
const FETCH_LIMIT: Duration = Duration::from_secs(10);

/// Wait before a preview that gave up is tried again under a resting pointer.
const RETRY: Duration = Duration::from_secs(2);

/// Most bytes handed to mpv at once: for an mp4 it asks for megabytes, of which a frame needs few.
const CHUNK: usize = 64 * 1024;

/// What the GUI, the thumbnail thread and mpv's reads share about the preview in progress.
#[derive(Default)]
pub(super) struct Gate {
    /// Number of the preview the pointer is on; 0 when it left the bar.
    wanted: AtomicU64,
    /// The last preview begun.
    job: Mutex<Job>,
    /// Playback has buffer to spare.
    spare: AtomicBool,
    /// Set when the previews are dropped.
    stop: AtomicBool,
}

#[derive(Default)]
struct Job {
    id: u64,
    /// When it began, while it is being rendered.
    since: Option<Instant>,
    /// When one of its reads gave up on missing bytes.
    missed: Option<Instant>,
}

impl Gate {
    pub(super) fn want(&self, id: u64) {
        self.wanted.store(id, Ordering::Relaxed);
    }

    pub(super) fn set_spare(&self, spare: bool) {
        self.spare.store(spare, Ordering::Relaxed);
    }

    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub(super) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub(super) fn begin(&self, id: u64) {
        *self.job.lock().unwrap() = Job { id, since: Some(Instant::now()), missed: None };
    }

    /// The preview is rendered (or timed out): reads still waiting for it give up, and that is no miss.
    pub(super) fn end(&self) {
        self.job.lock().unwrap().since = None;
    }

    pub(super) fn missed(&self) -> bool {
        self.job.lock().unwrap().missed.is_some()
    }

    pub(super) fn retry_due(&self) -> bool {
        self.job.lock().unwrap().missed.is_some_and(|t| t.elapsed() >= RETRY)
    }

    /// How long the pointer has waited for preview `id`; `None` once it moved on or the preview ended.
    fn waited(&self, id: u64) -> Option<Duration> {
        self.waited_for(&self.job.lock().unwrap(), id)
    }

    fn waited_for(&self, job: &Job, id: u64) -> Option<Duration> {
        let since = job.since.filter(|_| job.id == id && !self.stopped() && self.wanted.load(Ordering::Relaxed) == id)?;
        Some(since.elapsed())
    }

    fn may_fetch(&self, id: u64) -> bool {
        self.spare.load(Ordering::Relaxed) && self.waited(id).is_some_and(|t| t < FETCH_LIMIT)
    }

    /// Sleeps for `time`, or until the pointer no longer waits for preview `id`.
    fn pause(&self, id: u64, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end && self.waited(id).is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `Ok(0)` at the end of the file; `Err` when the bytes are missing and not worth fetching now.
    fn read(&self, src: &dyn ByteSource, pos: u64, buf: &mut [u8], on_missing: &dyn Fn()) -> Result<usize, ()> {
        if pos >= src.size() || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(CHUNK);
        let buf = &mut buf[..n];
        // A read belongs to the preview it started under, however long it waits. Between previews mpv may still read
        // ahead: that never fetches, and the next seek recovers from the error.
        let id = {
            let job = self.job.lock().unwrap();
            if job.missed.is_some() {
                return Err(());
            }
            job.since.map(|_| job.id)
        };
        // Under the lock, so the placeholder can't cover the frame of a preview that just ended.
        let placeholder = |id| {
            let job = self.job.lock().unwrap();
            if self.waited_for(&job, id).is_some() {
                on_missing();
            }
        };
        let give_up = || {
            let mut job = self.job.lock().unwrap();
            if job.since.is_some() && Some(job.id) == id {
                job.missed = Some(Instant::now());
            }
            Err(())
        };
        loop {
            match (src.read(pos, buf), id) {
                (Ok(Some(n)), _) => return Ok(n),
                (Ok(None), Some(id)) => {
                    // Give an available frame the entire rest period to arrive before reporting a miss.
                    let rest = REST.saturating_sub(self.waited(id).unwrap_or_default());
                    self.pause(id, GRACE.max(rest));
                    placeholder(id);
                    if !self.may_fetch(id) || !src.fetch(pos, &|| self.may_fetch(id)) {
                        return give_up();
                    }
                }
                (Err(e), Some(id)) => {
                    crate::elog!("seek previews: {e}");
                    placeholder(id);
                    return give_up();
                }
                (_, None) => return Err(()),
            }
        }
    }
}

/// What mpv opens to read through [`register`]'s callbacks.
pub(super) const URL: &str = "stremflix-preview://";

/// Everything a stream needs; must outlive the mpv handle it is registered on.
pub(super) struct Feed {
    pub src: Arc<dyn ByteSource>,
    pub gate: Arc<Gate>,
    pub on_missing: Box<dyn Fn() + Send + Sync>,
}

struct Cursor {
    feed: *const Feed,
    pos: u64,
}

#[repr(C)]
pub(super) struct StreamInfo {
    cookie: *mut c_void,
    read: extern "C" fn(*mut c_void, *mut c_char, u64) -> i64,
    seek: Option<extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<extern "C" fn(*mut c_void) -> i64>,
    close: extern "C" fn(*mut c_void),
    cancel: Option<extern "C" fn(*mut c_void)>,
}

pub(super) type OpenFn = extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;

/// Makes `mpv` read [`URL`] from `feed`.
///
/// # Safety
/// `mpv` is a live handle, and `feed` stays valid and in place until it is destroyed.
pub(super) unsafe fn register(mpv: *mut c_void, feed: *const Feed) -> c_int {
    unsafe { super::mpv_stream_cb_add_ro(mpv, c"stremflix-preview".as_ptr(), feed as *mut c_void, open) }
}

extern "C" fn open(feed: *mut c_void, _uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    let cookie = Box::into_raw(Box::new(Cursor { feed: feed as *const Feed, pos: 0 })) as *mut c_void;
    // SAFETY: mpv passes a valid struct to fill in.
    unsafe { info.write(StreamInfo { cookie, read, seek: Some(seek), size: Some(size), close, cancel: None }) };
    0
}

// SAFETY (all callbacks): `c` is the cookie made in `open`, used by one thread at a time, and its feed outlives mpv.

extern "C" fn read(c: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    let (c, buf) = unsafe { (&mut *(c as *mut Cursor), std::slice::from_raw_parts_mut(buf as *mut u8, n as usize)) };
    let feed = unsafe { &*c.feed };
    match feed.gate.read(&*feed.src, c.pos, buf, &*feed.on_missing) {
        Ok(n) => {
            c.pos += n as u64;
            n as i64
        }
        Err(()) => -1,
    }
}

extern "C" fn seek(c: *mut c_void, pos: i64) -> i64 {
    let c = unsafe { &mut *(c as *mut Cursor) };
    c.pos = pos.max(0) as u64;
    c.pos as i64
}

extern "C" fn size(c: *mut c_void) -> i64 {
    let c = unsafe { &*(c as *mut Cursor) };
    unsafe { &*c.feed }.src.size() as i64
}

extern "C" fn close(c: *mut c_void) {
    drop(unsafe { Box::from_raw(c as *mut Cursor) });
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A file with its bytes in `hole` missing until fetched; `refuse` makes a fetch run until told to stop.
    pub struct Holey {
        pub data: Vec<u8>,
        pub hole: Mutex<std::ops::Range<u64>>,
        pub refuse: bool,
        pub fetches: AtomicUsize,
    }

    impl Holey {
        pub fn new(data: Vec<u8>, hole: std::ops::Range<u64>) -> Self {
            Self { data, hole: hole.into(), refuse: false, fetches: AtomicUsize::new(0) }
        }
    }

    impl ByteSource for Holey {
        fn size(&self) -> u64 {
            self.data.len() as u64
        }

        fn read(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
            let hole = self.hole.lock().unwrap();
            if hole.contains(&pos) {
                return Ok(None);
            }
            let end = if pos < hole.start { hole.start } else { self.size() };
            let n = buf.len().min((end - pos) as usize);
            buf[..n].copy_from_slice(&self.data[pos as usize..][..n]);
            Ok(Some(n))
        }

        fn fetch(&self, _pos: u64, keep: &dyn Fn() -> bool) -> bool {
            self.fetches.fetch_add(1, Ordering::Relaxed);
            while self.refuse && keep() {
                std::thread::sleep(Duration::from_millis(5));
            }
            if !self.refuse {
                *self.hole.lock().unwrap() = 0..0;
            }
            !self.refuse
        }
    }

    /// Reads 4 bytes at `pos`: the result, how often the placeholder was shown, and how often a fetch ran.
    fn read(gate: &Gate, src: &Holey, pos: u64) -> (Result<usize, ()>, usize, usize) {
        let shown = AtomicUsize::new(0);
        let r = gate.read(src, pos, &mut [0; 4], &|| { shown.fetch_add(1, Ordering::Relaxed); });
        (r, shown.into_inner(), src.fetches.load(Ordering::Relaxed))
    }

    fn resting_on(id: u64, spare: bool) -> Gate {
        let gate = Gate::default();
        gate.set_spare(spare);
        gate.want(id);
        gate.begin(id);
        gate
    }

    #[test]
    fn bytes_on_hand_never_fetch() {
        let src = Holey::new(vec![7; 100], 50..60);
        let gate = resting_on(1, true);
        assert_eq!(read(&gate, &src, 0), (Ok(4), 0, 0));
        assert_eq!(read(&gate, &src, 48), (Ok(2), 0, 0), "a short read stops at the hole");
        assert_eq!(read(&gate, &src, 100), (Ok(0), 0, 0), "end of file");
        assert!(!gate.missed());
    }

    #[test]
    fn missing_bytes_show_the_placeholder_then_arrive() {
        let src = Holey::new(vec![7; 100], 50..60);
        let began = Instant::now();
        let gate = resting_on(1, true);
        let shown = AtomicUsize::new(0);
        let result = gate.read(&src, 50, &mut [0; 4], &|| {
            assert!(began.elapsed() >= REST, "read-ahead must not show a placeholder while the frame can still arrive");
            assert_eq!(src.fetches.load(Ordering::Relaxed), 0);
            shown.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!((result, shown.into_inner(), src.fetches.load(Ordering::Relaxed)), (Ok(4), 1, 1));
    }

    #[test]
    fn no_fetch_while_playback_needs_the_bandwidth() {
        let src = Holey::new(vec![7; 100], 50..60);
        let gate = resting_on(1, false);
        assert_eq!(read(&gate, &src, 50), (Err(()), 1, 0));
        assert!(gate.missed() && !gate.retry_due(), "retried later, not at once");
        gate.begin(2);
        assert!(!gate.missed(), "a new preview starts clean");
    }

    #[test]
    fn a_fetch_ends_when_playback_runs_low_or_the_pointer_moves_on() {
        type Stop = fn(&Gate);
        let stops: [(&str, Stop); 4] = [("low buffer", |g| g.set_spare(false)), ("moved on", |g| g.want(2)), ("left the bar", |g| g.want(0)), ("dropped", |g| g.stop())];
        for (why, stop) in stops {
            let src = Holey { refuse: true, ..Holey::new(vec![7; 100], 50..60) };
            let gate = resting_on(1, true);
            std::thread::scope(|s| {
                let r = s.spawn(|| read(&gate, &src, 50));
                while src.fetches.load(Ordering::Relaxed) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
                stop(&gate);
                assert_eq!(r.join().unwrap(), (Err(()), 1, 1), "{why}");
            });
        }
    }

    #[test]
    fn a_sweep_over_the_bar_fetches_nothing() {
        let src = Holey::new(vec![7; 100], 50..60);
        let gate = resting_on(1, true);
        gate.want(2);
        assert_eq!(read(&gate, &src, 50), (Err(()), 0, 0));
    }

    #[test]
    fn reads_between_previews_neither_fetch_nor_count_as_missed() {
        let src = Holey::new(vec![7; 100], 50..60);
        let gate = resting_on(1, true);
        gate.end();
        assert_eq!(read(&gate, &src, 50), (Err(()), 0, 0));
        assert!(!gate.missed());
        assert_eq!(read(&gate, &src, 0), (Ok(4), 0, 0));
    }

    #[test]
    fn a_read_never_acts_for_the_next_preview() {
        let src = Holey { refuse: true, ..Holey::new(vec![7; 100], 50..60) };
        let gate = resting_on(1, true);
        std::thread::scope(|s| {
            let r = s.spawn(|| read(&gate, &src, 50));
            while src.fetches.load(Ordering::Relaxed) == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            gate.end();
            gate.want(2);
            gate.begin(2);
            assert_eq!(r.join().unwrap(), (Err(()), 1, 1), "stops fetching for preview 1");
            assert!(!gate.missed(), "preview 2 missed nothing");
        });
    }

    #[test]
    fn a_failing_read_shows_the_placeholder_and_is_retried_later() {
        struct Broken;
        impl ByteSource for Broken {
            fn size(&self) -> u64 {
                100
            }
            fn read(&self, _: u64, _: &mut [u8]) -> std::io::Result<Option<usize>> {
                Err(std::io::ErrorKind::PermissionDenied.into())
            }
            fn fetch(&self, _: u64, _: &dyn Fn() -> bool) -> bool {
                panic!("nothing to fetch")
            }
        }
        let gate = resting_on(1, true);
        let shown = AtomicUsize::new(0);
        assert_eq!(gate.read(&Broken, 0, &mut [0; 4], &|| { shown.fetch_add(1, Ordering::Relaxed); }), Err(()));
        assert_eq!((shown.into_inner(), gate.missed()), (1, true));
    }

    #[test]
    fn one_preview_fetches_for_a_limited_time() {
        let gate = resting_on(1, true);
        assert!(gate.may_fetch(1));
        let Some(then) = Instant::now().checked_sub(FETCH_LIMIT) else { return };
        gate.job.lock().unwrap().since = Some(then);
        assert!(!gate.may_fetch(1));
    }
}
