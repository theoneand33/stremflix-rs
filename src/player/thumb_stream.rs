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
    /// The preview being rendered and when it began.
    serving: Mutex<Option<(u64, Instant)>>,
    /// Playback has buffer to spare.
    spare: AtomicBool,
    /// When a read of the last served preview gave up on missing bytes.
    missed: Mutex<Option<Instant>>,
    /// Set when the previews are dropped.
    stop: AtomicBool,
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
        *self.missed.lock().unwrap() = None;
        *self.serving.lock().unwrap() = Some((id, Instant::now()));
    }

    pub(super) fn end(&self) {
        *self.serving.lock().unwrap() = None;
    }

    pub(super) fn missed(&self) -> bool {
        self.missed.lock().unwrap().is_some()
    }

    pub(super) fn retry_due(&self) -> bool {
        self.missed.lock().unwrap().is_some_and(|t| t.elapsed() >= RETRY)
    }

    /// How long the pointer has waited for the preview being rendered; `None` once it moved on.
    fn waited(&self) -> Option<Duration> {
        let (id, since) = (*self.serving.lock().unwrap())?;
        (!self.stopped() && self.wanted.load(Ordering::Relaxed) == id).then(|| since.elapsed())
    }

    fn may_fetch(&self) -> bool {
        self.spare.load(Ordering::Relaxed) && self.waited().is_some_and(|t| t < FETCH_LIMIT)
    }

    /// `Ok(0)` at the end of the file; `Err` when the bytes are missing and not worth fetching now.
    fn read(&self, src: &dyn ByteSource, pos: u64, buf: &mut [u8], on_missing: &dyn Fn()) -> Result<usize, ()> {
        if pos >= src.size() || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(CHUNK);
        let buf = &mut buf[..n];
        // Between previews mpv may still read ahead: that never fetches, and the next seek recovers from the error.
        let serving = self.serving.lock().unwrap().is_some();
        let give_up = || {
            if serving {
                *self.missed.lock().unwrap() = Some(Instant::now());
            }
            Err(())
        };
        if self.missed() {
            return Err(());
        }
        loop {
            match src.read(pos, buf) {
                Ok(Some(n)) => return Ok(n),
                Ok(None) if self.waited().is_some() => on_missing(),
                _ => return give_up(),
            }
            while self.may_fetch() && self.waited().is_some_and(|t| t < REST) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !self.may_fetch() || !src.fetch(pos, &|| self.may_fetch()) {
                return give_up();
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
        assert_eq!(read(&resting_on(1, true), &src, 50), (Ok(4), 1, 1));
        assert!(began.elapsed() >= REST, "only fetched once the pointer rested");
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
    fn one_preview_fetches_for_a_limited_time() {
        let gate = resting_on(1, true);
        assert!(gate.may_fetch());
        let Some(then) = Instant::now().checked_sub(FETCH_LIMIT) else { return };
        *gate.serving.lock().unwrap() = Some((1, then));
        assert!(!gate.may_fetch());
    }
}
