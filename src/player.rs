//! Playback backend: libmpv embedded in-process. mpv renders through its OpenGL render
//! API into a framebuffer the GUI owns (GPU scaling, hardware decoding via `hwdec`),
//! so the video is a texture under the GUI's own controls.
//! `STREMFLIX_RS_MPV_ARGS` adds mpv options (e.g. `--ao=null` for headless CI).
//! mpv's JSON IPC server stays on at [`ipc_socket_path`] so tools can query player state.

use crate::addon::{Skip, SkipKind};
use crate::i18n::mark;
use crate::{lang, trf};
use anyhow::{Result, bail};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod remote_subs;
mod thumb_stream;
pub mod trust;
mod tuning;
pub use remote_subs::RemoteSubs;
pub use tuning::{BOOSTS, BUFFER_SIZES, PASSTHROUGHS, PICTURE_RANGE, READ_AHEADS, Tuning, shader_path};
pub use thumb_stream::ByteSource;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventLogMessage {
    prefix: *const c_char,
    _level: *const c_char,
    text: *const c_char,
}

#[repr(C)]
struct GlInitParams {
    get_proc_address: extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ctx: *mut c_void,
}

#[repr(C)]
struct GlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

/// Resolves GL function names in the GUI's current GL context.
pub type GlProc = std::sync::Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

// libmpv is loaded at runtime, not linked: its ~340 shared libraries took ~150 ms to load before `main`.
// Each entry becomes a field holding the symbol and a same-named wrapper, so call sites stay plain calls.
macro_rules! mpv_api {
    ($(fn $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Mpv {
            $($name: unsafe extern "C" fn($($t),*) $(-> $r)?,)*
            _lib: libloading::Library,
        }
        impl Mpv {
            unsafe fn load(lib: libloading::Library) -> Result<Self, libloading::Error> {
                Ok(Self { $($name: unsafe { *lib.get(concat!(stringify!($name), "\0").as_bytes())? },)* _lib: lib })
            }
        }
        $(unsafe fn $name($($a: $t),*) $(-> $r)? { unsafe { (api().$name)($($a),*) } })*
    };
}

mpv_api! {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(h: *mut c_void) -> c_int;
    fn mpv_set_option_string(h: *mut c_void, name: *const c_char, data: *const c_char) -> c_int;
    fn mpv_command_async(h: *mut c_void, reply: u64, args: *const *const c_char) -> c_int;
    fn mpv_observe_property(h: *mut c_void, reply: u64, name: *const c_char, format: c_int) -> c_int;
    fn mpv_set_wakeup_callback(h: *mut c_void, cb: Option<extern "C" fn(*mut c_void)>, data: *mut c_void);
    fn mpv_wait_event(h: *mut c_void, timeout: f64) -> *mut MpvEvent;
    fn mpv_request_log_messages(h: *mut c_void, min_level: *const c_char) -> c_int;
    fn mpv_error_string(err: c_int) -> *const c_char;
    fn mpv_terminate_destroy(h: *mut c_void);
    fn mpv_render_context_create(ctx: *mut *mut c_void, h: *mut c_void, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_set_update_callback(ctx: *mut c_void, cb: Option<extern "C" fn(*mut c_void)>, data: *mut c_void);
    fn mpv_render_context_update(ctx: *mut c_void) -> u64;
    fn mpv_render_context_render(ctx: *mut c_void, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_free(ctx: *mut c_void);
    fn mpv_stream_cb_add_ro(h: *mut c_void, protocol: *const c_char, user_data: *mut c_void, open: thumb_stream::OpenFn) -> c_int;
}

/// File names tried in order; the platform loader searches its usual paths (the exe's folder first on Windows).
const MPV_LIBS: &[&str] = if cfg!(windows) {
    &["libmpv-2.dll", "mpv-2.dll"]
} else if cfg!(target_os = "macos") {
    // Homebrew's `opt/mpv` path is what the linked binary used; the `lib` symlinks can be missing (e.g. cached Cellar).
    &["libmpv.2.dylib", "/opt/homebrew/opt/mpv/lib/libmpv.2.dylib", "/usr/local/opt/mpv/lib/libmpv.2.dylib", "/opt/homebrew/lib/libmpv.2.dylib", "/usr/local/lib/libmpv.2.dylib", "/opt/local/lib/libmpv.2.dylib"]
} else {
    &["libmpv.so.2", "libmpv.so"]
};

static MPV: std::sync::OnceLock<Result<Mpv, String>> = std::sync::OnceLock::new();

/// Whether [`load_mpv`] has run, so that calling it now does not wait.
pub fn mpv_loaded() -> bool {
    MPV.get().is_some()
}

/// Loads libmpv once; later calls return the same result (a missing libmpv needs an app restart once installed).
/// The first one takes ~150 ms and ~25 MB, so call it off the UI thread, and only once something is likely to play.
pub fn load_mpv() -> Result<(), String> {
    MPV.get_or_init(|| {
        let mut errs = Vec::new();
        for name in MPV_LIBS {
            // SAFETY: libmpv's initializers are safe to run on any thread.
            match unsafe { libloading::Library::new(*name) } {
                Ok(lib) => match unsafe { Mpv::load(lib) } {
                    Ok(api) => return Ok(api),
                    Err(e) => errs.push(format!("{name}: {e}")),
                },
                Err(e) => errs.push(e.to_string()),
            }
        }
        Err(format!("libmpv not found: {}", errs.join("; ")))
    })
    .as_ref()
    .map(|_| ())
    .map_err(Clone::clone)
}

/// Only reached through a `Player`, which `launch` creates after `load_mpv` succeeded.
fn api() -> &'static Mpv {
    MPV.get().and_then(|r| r.as_ref().ok()).expect("libmpv loaded before use")
}

const EVENT_SHUTDOWN: c_int = 1;
const EVENT_LOG_MESSAGE: c_int = 2;
const EVENT_COMMAND_REPLY: c_int = 5;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const END_FILE_REASON_ERROR: c_int = 4;
const FORMAT_STRING: c_int = 1;
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;

/// Observed properties, in `reply_userdata` order.
const PROPS: [(&str, c_int); 22] = [
    ("time-pos", FORMAT_DOUBLE),
    ("duration", FORMAT_DOUBLE),
    ("pause", FORMAT_FLAG),
    ("volume", FORMAT_DOUBLE),
    ("mute", FORMAT_FLAG),
    ("paused-for-cache", FORMAT_FLAG),
    ("dwidth", FORMAT_INT64),
    ("dheight", FORMAT_INT64),
    ("track-list", FORMAT_STRING),
    ("speed", FORMAT_DOUBLE),
    ("seeking", FORMAT_FLAG),
    ("demuxer-cache-time", FORMAT_DOUBLE),
    ("video-codec", FORMAT_STRING),
    ("container-fps", FORMAT_DOUBLE),
    ("hwdec-current", FORMAT_STRING),
    ("frame-drop-count", FORMAT_INT64),
    ("decoder-frame-drop-count", FORMAT_INT64),
    ("demuxer-cache-duration", FORMAT_DOUBLE),
    ("chapter-list", FORMAT_STRING),
    ("eof-reached", FORMAT_FLAG),
    ("file-format", FORMAT_STRING),
    ("audio-device-list", FORMAT_STRING),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: i64,
    /// "audio", "video" or "sub".
    pub kind: String,
    pub label: String,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub selected: bool,
    pub secondary: bool,
    /// Only translates what the audio leaves foreign (signs, other languages).
    pub forced: bool,
    /// URL or path of its own file, when it isn't part of the video's.
    pub external: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub pos: f64,
    pub dur: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub buffering: bool,
    pub seeking: bool,
    /// mpv reached the end of the file (`keep-open` then holds the last frame).
    pub eof: bool,
    /// Absolute time in seconds the demuxer cache reaches; 0 until known.
    pub cached_to: f64,
    /// Container, by mpv's name for it (`mov,mp4,m4a,…`, `mkv`, `hls`).
    pub format: String,
    /// Display size of the video in pixels; 0 until known.
    pub video: [usize; 2],
    pub tracks: Vec<Track>,
    /// Playback speed multiplier; 0 until mpv reports it.
    pub speed: f64,
    /// Chapters of the file as (start seconds, title).
    pub chapters: Vec<(f64, String)>,
    /// Stats overlay: video codec, container fps, active hwdec ("no" in software), output / decoder dropped frames, seconds buffered ahead.
    pub codec: String,
    pub fps: f64,
    pub hwdec: String,
    pub dropped: [usize; 2],
    pub cache: f64,
    /// Sound outputs as (mpv's name, description); the first is mpv's automatic choice.
    pub audio_devices: Vec<(String, String)>,
    /// Set when the file failed to open/play.
    pub error: Option<String>,
}

/// Longest duration to believe, in seconds: about 30 years.
const MAX_DURATION: f64 = 1e9;

/// A command whose outcome the viewer is told; mpv's replies to the others are ignored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Asked {
    Screenshot = 1,
    Subtitle = 2,
    /// A frame written to a file for the clipboard.
    Copy = 4,
}

/// `reply_userdata` of the `sub-add` for a subtitle the file is opened with; apart from every [`Asked`].
const SUB_OPENED: u64 = 3;

/// Online subtitles opened with a file, besides the picked one.
const MAX_SUBS: usize = 100;

/// How long a file that opened waits for online subtitles to be ready. Later ones are still added.
const SUBS_WAIT: Duration = Duration::from_secs(10);

/// How to add a subtitle that is still being fetched.
#[derive(Clone, Copy, PartialEq)]
enum Adding {
    /// With the file, shown or not.
    Opened { select: bool },
    /// The viewer's pick.
    Asked,
}

/// Subtitle appearance chosen in the player menu; persisted as one setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubStyle {
    pub scale: f64,
    /// Index into [`SUB_COLORS`].
    pub color: usize,
    pub background: bool,
    /// Index into [`SUB_OUTLINES`].
    pub outline: usize,
    /// Percent from the top (mpv `sub-pos`); 100 is the bottom edge.
    pub pos: f64,
}

/// Shifts against the picture in seconds, positive later; they fit one file, so they are kept per video.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Delays {
    /// mpv `sub-delay`.
    pub sub: f64,
    /// mpv `audio-delay`.
    pub audio: f64,
}

impl Delays {
    /// Within a minute, in tenths; anything but a number is 0.
    pub fn clamped(self) -> Self {
        let t = |v: f64| if v.is_finite() { (v.clamp(-60.0, 60.0) * 10.0).round() / 10.0 } else { 0.0 };
        Self { sub: t(self.sub), audio: t(self.audio) }
    }

    /// mpv properties to `set`.
    pub fn props(&self) -> [(&'static str, String); 2] {
        let d = self.clamped();
        [("sub-delay", format!("{:.1}", d.sub)), ("audio-delay", format!("{:.1}", d.audio))]
    }

    pub fn encode(&self) -> String {
        format!("{},{}", self.sub, self.audio)
    }

    pub fn decode(s: &str) -> Option<Self> {
        let (sub, audio) = s.split_once(',')?;
        Some(Self { sub: sub.parse().ok()?, audio: audio.parse().ok()? }.clamped())
    }
}

/// Subtitle fonts offered in the player: label and mpv `sub-font` value. libass maps the generic names on every system.
pub const SUB_FONTS: [(&str, &str); 3] = [(mark("Sans"), ""), (mark("Serif"), "serif"), (mark("Mono"), "monospace")];

/// A subtitle font name as typed or stored, if it is one line of a sane length; empty is mpv's default.
pub fn valid_font(s: &str) -> Option<String> {
    let s = s.trim();
    (s.chars().count() <= 100 && !s.chars().any(char::is_control)).then(|| s.into())
}

/// Clockwise turns of the picture in degrees (mpv `video-rotate`).
pub const ROTATIONS: [u32; 4] = [0, 90, 180, 270];

/// Extensions of subtitle files.
const SUB_EXTS: [&str; 5] = ["srt", "ass", "ssa", "vtt", "sub"];

/// Whether `path` is named like a subtitle file, in any case.
pub fn is_subtitle(path: &Path) -> bool {
    path.extension().and_then(|x| x.to_str()).is_some_and(|x| SUB_EXTS.contains(&x.to_ascii_lowercase().as_str()))
}

/// mpv's default `volume-max`.
pub const VOLUME_MAX: f64 = 130.0;

/// Playback speeds offered in the player menu.
pub const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// Aspect-ratio overrides: label and mpv `video-aspect-override` value (`no` keeps the file's own).
pub const ASPECTS: [(&str, &str); 5] = [(mark("Auto"), "no"), ("16:9", "16:9"), ("4:3", "4:3"), ("21:9", "21:9"), ("1:1", "1:1")];

/// Zoom range in tenths of mpv's log2 `video-zoom` (-1 halves, +1 doubles the picture).
pub const ZOOM_RANGE: std::ops::RangeInclusive<i32> = -10..=10;

/// mpv `video-zoom` value for a zoom in tenths.
pub fn zoom_value(tenths: i32) -> String {
    (tenths.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) as f64 / 10.0).to_string()
}

/// mpv `hwdec` value: GPU decoders with zero-copy OpenGL interop only, or software decoding.
/// Copy-back decoders (e.g. vulkan-copy) corrupted frames in testing.
pub fn hwdec_value(on: bool) -> &'static str {
    if on { "nvdec,vaapi,videotoolbox,d3d11va" } else { "no" }
}

/// Preset text colors: label and mpv `sub-color` value.
pub const SUB_COLORS: [(&str, &str); 4] = [(mark("White"), "#FFFFFF"), (mark("Yellow"), "#FFFF00"), (mark("Green"), "#00FF00"), (mark("Cyan"), "#00FFFF")];

/// Preset outline colors: label and mpv `sub-border-color` value.
pub const SUB_OUTLINES: [(&str, &str); 4] = [(mark("Black"), "#000000"), (mark("White"), "#FFFFFF"), (mark("Blue"), "#0000FF"), (mark("Red"), "#FF0000")];

impl Default for SubStyle {
    fn default() -> Self {
        Self { scale: 1.0, color: 0, background: false, outline: 0, pos: 100.0 }
    }
}

impl SubStyle {
    /// Forces every field into its valid range (also guards NaN and stale stored values).
    pub fn clamped(self) -> Self {
        let n = |v: f64, lo: f64, hi: f64, d: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Self { scale: n(self.scale, 0.5, 3.0, 1.0), color: self.color.min(SUB_COLORS.len() - 1), background: self.background, outline: self.outline.min(SUB_OUTLINES.len() - 1), pos: n(self.pos, 0.0, 100.0, 100.0).round() }
    }

    /// mpv properties to `set`. Older mpv builds use the background alpha alone to enable the box.
    pub fn props(&self) -> [(&'static str, String); 6] {
        let s = self.clamped();
        [
            ("sub-scale", format!("{:.2}", s.scale)),
            ("sub-color", SUB_COLORS[s.color].1.into()),
            ("sub-border-style", if s.background { "background-box" } else { "outline-and-shadow" }.into()),
            ("sub-back-color", if s.background { "#99000000" } else { "#00000000" }.into()),
            ("sub-border-color", SUB_OUTLINES[s.outline].1.into()),
            ("sub-pos", format!("{}", s.pos)),
        ]
    }

    /// The two zeros stand where both delays were kept before they became per video ([`Delays`]).
    pub fn encode(&self) -> String {
        format!("{},{},{},0,0,{},{}", self.scale, self.color, self.background as u8, self.outline, self.pos)
    }

    /// Parses [`encode`](Self::encode) output; any malformed value falls back to the default.
    pub fn decode(s: &str) -> Self {
        let p: Vec<&str> = s.split(',').collect();
        let (Some(Ok(scale)), Some(Ok(color)), Some(bg)) = (p.first().map(|v| v.parse()), p.get(1).map(|v| v.parse()), p.get(2)) else { return Self::default() };
        // Values stored before outline/position existed have fewer fields.
        let d = Self::default();
        let outline = p.get(5).and_then(|v| v.parse().ok()).unwrap_or(d.outline);
        let pos = p.get(6).and_then(|v| v.parse().ok()).unwrap_or(d.pos);
        Self { scale, color, background: *bg == "1", outline, pos }.clamped()
    }
}

/// Hides the selected subtitles while the selected audio is in their language, unless picked by hand.
/// Hiding (mpv `sub-visibility`) keeps the track selected, so another audio track brings them back.
#[derive(Default)]
struct SmartSubs {
    on: bool,
    /// Audio languages subtitles were picked by hand with: they stay shown with these.
    shown_with: RefCell<Vec<String>>,
    /// Picked by hand, audio language not recorded yet: no tracks are known while the file opens.
    pick_pending: Cell<bool>,
    hidden: Cell<bool>,
}

impl SmartSubs {
    fn new(on: bool) -> Self {
        Self { on, ..Default::default() }
    }

    /// The user picked subtitles: the next [`update`](Self::update) with an audio track keeps them shown with it.
    fn picked(&self) {
        self.pick_pending.set(true);
    }

    /// Whether to hide the subtitles now, if that changed.
    fn update(&self, tracks: &[Track]) -> Option<bool> {
        let audio = selected(tracks, "audio");
        if audio.is_some() && self.pick_pending.take() {
            self.shown_with.borrow_mut().extend(audio.and_then(|t| t.lang.clone()));
        }
        let hide = self.on
            && audio.and_then(|t| t.lang.as_deref()).is_some_and(|audio| {
                // Forced subtitles are needed whatever the audio is.
                let sub = selected(tracks, "sub").filter(|t| !t.forced).and_then(|t| t.lang.as_deref());
                sub.is_some_and(|sub| lang::same(audio, sub)) && !self.shown_with.borrow().iter().any(|l| lang::same(audio, l))
            });
        (self.hidden.replace(hide) != hide).then_some(hide)
    }
}

fn selected<'a>(tracks: &'a [Track], kind: &str) -> Option<&'a Track> {
    tracks.iter().find(|t| t.kind == kind && t.selected)
}

pub struct Player {
    mpv: *mut c_void,
    render: *mut c_void,
    /// Repaint callback handed to mpv; freed after the render context.
    wake: *mut Box<dyn Fn() + Send + Sync>,
    /// Handed to mpv as the `get_proc_address` context; boxed so its address is stable.
    gl_proc: Box<GlProc>,
    /// Addon subtitles as (url, lang).
    subs: Vec<(String, String)>,
    slang: String,
    source: String,
    /// The file is open (FILE_LOADED seen since the last `loadfile`).
    loaded: bool,
    /// Fetches the online ones of `subs`.
    remote: RemoteSubs,
    /// Those on their way, as (url, lang).
    fetching: Vec<(String, String, Adding)>,
    /// A subtitle track, or none, was chosen since the file opened.
    sid_set: Cell<bool>,
    /// When the file opened.
    opened: Option<Instant>,
    /// `subs` still being opened, and those that opened.
    subs_opening: usize,
    subs_opened: usize,
    /// The state [`suspend`](Self::suspend) left off at.
    suspended: Option<State>,
    /// For the next load: the subtitle track that was selected before, `Some(None)` for off.
    reselect: Option<Option<Track>>,
    /// Subtitles off (last choice was "Off").
    subs_off: Cell<bool>,
    smart: SmartSubs,
    /// Output device asked for; empty for the default.
    audio_device: String,
    alive: bool,
    /// Why yt-dlp failed, from mpv's `ytdl_hook` log; mpv itself then reports only "unrecognized file format".
    ytdl_error: Option<String>,
    /// Finished [`Asked`] commands, oldest first; the error says why one failed.
    pub done: Vec<(Asked, Result<(), String>)>,
    pub state: State,
}

/// mpv's name for whichever output the system prefers.
pub const AUTO_DEVICE: &str = "auto";

/// Documented socket path so external tools can query player state. A custom `STREMFLIX_RS_DATA` gets its own
/// (`<data>/mpv.sock`, pipe `stremflix-rs-mpv-<data path>`), so two instances never delete each other's socket.
/// shortcut: a data path over ~100 bytes overflows the Unix socket limit; set `STREMFLIX_RS_IPC` then.
pub fn ipc_socket_path() -> PathBuf {
    ipc_path(std::env::var_os("STREMFLIX_RS_IPC"), std::env::var_os("STREMFLIX_RS_DATA"))
}

fn ipc_path(ipc: Option<std::ffi::OsString>, data: Option<std::ffi::OsString>) -> PathBuf {
    if let Some(p) = ipc {
        return p.into();
    }
    match (cfg!(windows), data.map(PathBuf::from)) {
        (true, Some(d)) => format!(r"\\.\pipe\stremflix-rs-mpv-{}", d.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_string() } else { format!("_{:x}_", c as u32) }).collect::<String>()).into(),
        (true, None) => PathBuf::from(r"\\.\pipe\stremflix-rs-mpv"),
        (false, Some(d)) => d.join("mpv.sock"),
        (false, None) => std::env::temp_dir().join("stremflix-rs-mpv.sock"),
    }
}

fn cstr(s: &str) -> CString {
    // Interior NULs can't be passed to C; addon text is sanitized but stay safe anyway.
    CString::new(s.replace('\0', "")).unwrap()
}

/// The reason in an error line of mpv's `ytdl_hook`, or `None` for its other lines.
/// The text comes from yt-dlp and the site, so it is cut to one short line of printable characters.
fn ytdl_error(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with("youtube-dl failed: not found") {
        return Some("yt-dlp not found; install it to play YouTube videos and trailers".into());
    }
    // `ERROR: [youtube] <id>: <reason>`
    let rest = line.strip_prefix("ERROR:")?.trim_start();
    let reason = rest.strip_prefix('[').and_then(|r| r.split_once(']')).and_then(|(_, r)| r.split_once(": ")).map_or(rest, |(_, r)| r);
    let clean: String = reason.chars().filter(|c| !c.is_control()).take(200).collect();
    Some(format!("yt-dlp: {}", clean.trim()))
}

fn err_text(code: c_int) -> String {
    unsafe { CStr::from_ptr(mpv_error_string(code)) }.to_string_lossy().into_owned()
}

/// The current GL context's `GL_RENDERER` string, if the driver reports one.
fn gl_renderer(gl_proc: &GlProc) -> Option<String> {
    const GL_RENDERER: u32 = 0x1F01;
    let f = gl_proc(c"glGetString");
    if f.is_null() {
        return None;
    }
    // SAFETY: glGetString has this signature, and the caller holds the GL context current.
    let get: extern "system" fn(u32) -> *const c_char = unsafe { std::mem::transmute(f) };
    let s = get(GL_RENDERER);
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned())
}

/// A CPU rasterizer (Mesa llvmpipe/softpipe/swrast, SwiftShader, Windows' GDI fallback). mpv's default
/// render path draws a black picture into the app's framebuffer on these; `gpu-dumb-mode` draws it right.
fn is_software_renderer(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software rasterizer", "swiftshader", "gdi generic"].iter().any(|n| r.contains(n))
}

extern "C" fn gl_proc_address(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let f = unsafe { &*(ctx as *const GlProc) };
    f(unsafe { CStr::from_ptr(name) }) as *mut c_void
}

extern "C" fn on_update(data: *mut c_void) {
    let wake = unsafe { &*(data as *const Box<dyn Fn() + Send + Sync>) };
    wake();
}

/// Splits a command line into words, POSIX-shell style (quotes group, backslash escapes).
/// An unclosed quote (`--title=Bob's`) falls back to plain whitespace splitting rather than dropping every word.
#[cfg(not(windows))]
pub fn command_words(s: &str) -> Vec<String> {
    shlex::split(s).unwrap_or_else(|| s.split_whitespace().map(String::from).collect())
}

/// Splits a command line on whitespace; double quotes group words with spaces.
/// Not shlex here: it reads `\` as an escape, so unquoted `C:\mpv\mpv.exe` and UNC `\\host\x` paths would lose backslashes.
#[cfg(windows)]
pub fn command_words(s: &str) -> Vec<String> {
    let (mut words, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => (cur.push(c), any = true).1,
        }
    }
    if any {
        words.push(cur);
    }
    words
}

/// `--key=value` / `--flag` / `--no-flag` command-line style args to (option, value) pairs.
/// Split by [`command_words`], so `--sub-font="Noto Sans"` stays one value.
pub fn parse_args(s: &str) -> Vec<(String, String)> {
    command_words(s)
        .into_iter()
        .filter_map(|a| a.strip_prefix("--").map(str::to_owned))
        .map(|a| match a.split_once('=') {
            Some((k, v)) => (k.into(), v.into()),
            None => match a.strip_prefix("no-") {
                Some(k) => (k.into(), "no".into()),
                None => (a.into(), "yes".into()),
            },
        })
        .collect()
}

/// Not a remote URL: a file path, or the loopback torrent stream (never proxied).
fn is_local(source: &str) -> bool {
    url::Url::parse(source).ok().and_then(|u| u.host_str().map(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"))).unwrap_or(true)
}

/// Default User-Agent first; an addon's own User-Agent comes later in `header_options` and wins.
fn ua_and_headers(default_ua: String, headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut o = vec![("user-agent".to_string(), default_ua)];
    o.extend(header_options(headers));
    o
}

/// HTTP request headers as mpv options: User-Agent as the plain-string `user-agent`, the rest as the
/// comma-separated `http-header-fields` list. mpv reads `\,` as a literal comma, but a value's own
/// backslash would make that ambiguous, so such headers are dropped.
pub fn header_options(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut opts = Vec::new();
    let mut fields = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("user-agent") {
            opts.push(("user-agent".to_string(), v.clone()));
        } else if !v.contains('\\') {
            fields.push(format!("{k}: {}", v.replace(',', "\\,")));
        }
    }
    if !fields.is_empty() {
        opts.push(("http-header-fields".to_string(), fields.join(",")));
    }
    opts
}

/// mpv's `track-list` JSON to tracks; unknown shapes yield an empty list.
pub fn parse_tracks(json: &str) -> Vec<Track> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(json) else { return Vec::new() };
    list.iter()
        .filter_map(|t| {
            let id = t["id"].as_i64()?;
            let kind = t["type"].as_str()?.to_owned();
            let (title, lang) = (t["title"].as_str(), t["lang"].as_str());
            let label = match (title, lang) {
                (Some(t), Some(l)) => format!("{t} ({l})"),
                (Some(x), None) | (None, Some(x)) => x.to_owned(),
                (None, None) => trf!("Track {id}", id),
            };
            Some(Track { id, kind, label, title: title.map(str::to_owned), lang: lang.map(str::to_owned), selected: t["selected"].as_bool().unwrap_or(false) && t["main-selection"] != 1, secondary: t["main-selection"] == 1, forced: t["forced"].as_bool().unwrap_or(false), external: t["external-filename"].as_str().map(str::to_owned) })
        })
        .collect()
}

const MAX_CHAPTERS: usize = 500;

/// mpv's `chapter-list` JSON as (start, title); unknown shapes yield an empty list.
pub fn parse_chapters(json: &str) -> Vec<(f64, String)> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(json) else { return Vec::new() };
    // Capped: the skip spans are made from them for every frame drawn.
    list.iter().take(MAX_CHAPTERS).filter_map(|c| Some((c["time"].as_f64().filter(|t| t.is_finite())?, c["title"].as_str().unwrap_or_default().chars().take(200).collect()))).collect()
}

/// Whether the chosen `device` is not among those mpv lists; an empty list only means mpv has not looked yet.
fn device_gone(device: &str, listed: &[(String, String)]) -> bool {
    !device.is_empty() && !listed.is_empty() && !listed.iter().any(|(n, _)| n == device)
}

/// mpv's `audio-device-list` JSON as (name, description); unknown shapes yield an empty list.
fn parse_audio_devices(json: &str) -> Vec<(String, String)> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(json) else { return Vec::new() };
    list.iter()
        .filter_map(|d| {
            let name = d["name"].as_str()?;
            Some((name.to_owned(), d["description"].as_str().filter(|s| !s.is_empty()).unwrap_or(name).to_owned()))
        })
        .collect()
}

/// Skip kind a chapter title names: whole words (a trailing number is ignored), so "OP1" and "Opening" are
/// intros but "Hope" is not.
pub fn chapter_kind(title: &str) -> Option<SkipKind> {
    let words: Vec<String> = title.split(|c: char| !c.is_alphanumeric()).map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_lowercase()).collect();
    let has = |names: &[&str]| words.iter().any(|w| names.contains(&w.as_str()));
    if has(&["recap", "previously"]) {
        Some(SkipKind::Recap)
    } else if has(&["intro", "introduction", "opening", "op"]) {
        Some(SkipKind::Intro)
    } else if has(&["credits", "ending", "outro", "ed"]) {
        Some(SkipKind::Credits)
    } else {
        None
    }
}

/// Skip spans from chapters: each matching chapter runs to the next chapter (the last, to `dur`).
pub fn chapter_skips(chapters: &[(f64, String)], dur: f64) -> Vec<Skip> {
    (0..chapters.len())
        .filter_map(|i| {
            let (start, end) = (chapters[i].0, chapters.get(i + 1).map_or(dur, |c| c.0));
            (end > start).then_some(Skip { kind: chapter_kind(&chapters[i].1)?, start, end })
        })
        .collect()
}

fn language_code(s: &str) -> bool {
    (2..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn valid_language_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    language_code(parts.next().unwrap_or_default()) && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Validates a language preference for mpv's `alang`/`slang`: up to 8 comma-separated
/// tokens like `en`, `eng`, `pt-BR`. Returns the normalized list (empty clears the preference).
pub fn valid_langs(s: &str) -> Option<String> {
    let tokens: Vec<&str> = s.split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
    (tokens.len() <= 8 && tokens.iter().all(|t| valid_language_tag(t))).then(|| tokens.join(","))
}

/// `slang` with `lang` moved to the front (case-insensitive dedupe, max 8); None if the result isn't a valid preference.
pub fn prefer_lang(slang: &str, lang: &str) -> Option<String> {
    let lang = lang.trim().replace('_', "-");
    if !valid_language_tag(&lang) {
        return None;
    }
    let rest = valid_langs(slang).unwrap_or_default();
    let list: Vec<&str> = std::iter::once(lang.as_str()).chain(rest.split(',').filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case(&lang))).take(8).collect();
    Some(list.join(","))
}

/// Within each preference, favor the requested variant, then the original language code over aliases.
fn pick_sub(subs: &[(String, String)], slang: &str) -> Option<usize> {
    fn primary(tag: &str) -> &str {
        tag.split(['-', '_']).next().unwrap_or_default()
    }
    slang.split(',').find_map(|want| {
        let variant = lang::variant(want);
        let wanted_code = primary(want);
        let mut best = None;
        for (i, (_, tag)) in subs.iter().enumerate() {
            let code = primary(tag).eq_ignore_ascii_case(wanted_code);
            if !code && !lang::same(want, tag) {
                continue;
            }
            let exact = variant.is_none() || lang::variant(tag) == variant;
            if exact && code {
                return Some(i);
            }
            let rank = (!exact, !code, i);
            if best.is_none_or(|b| rank < b) {
                best = Some(rank);
            }
        }
        best.map(|(_, _, i)| i)
    })
}

fn region_code(s: &str) -> bool {
    (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Subtitle files beside a local video as `(path, lang)`: `<stem>.<ext>` or `<stem>.<lang>.<ext>`, case-insensitive.
/// Reads one directory listing, no recursion. Recognizes language codes with an optional region (`pt-BR`, `es_419`).
/// Returns nothing for URLs and paths that are not existing files.
pub fn sidecar_subs(video: &Path) -> Vec<(String, String)> {
    if video.to_string_lossy().contains("://") || !video.is_file() {
        return vec![];
    }
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().and_then(|s| s.to_str())) else { return vec![] };
    let stem = stem.to_lowercase();
    let mut out: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?.to_lowercase();
        let (base, ext) = name.rsplit_once('.')?;
        if !SUB_EXTS.contains(&ext) {
            return None;
        }
        let tag = if base == stem { "" } else { base.strip_prefix(&stem)?.strip_prefix('.')? };
        let path = e.path();
        let kind = e.file_type().ok()?;
        if !kind.is_file() && !(kind.is_symlink() && path.is_file()) {
            return None;
        }
        // Group copies under the original path, with the highest number first for pick_sub ties.
        let path = path.to_string_lossy().into_owned();
        let (tag, copy) = tag.strip_suffix(')').and_then(|s| s.rsplit_once(" ("))
            .and_then(|(lang, n)| Some((lang, n.parse::<u16>().ok()?)))
            .filter(|(_, n)| (2..1000).contains(n))
            .unwrap_or((tag, 1));
        let original = if copy > 1 {
            let (base, ext) = path.rsplit_once('.')?;
            format!("{}.{ext}", base.rsplit_once(" (")?.0)
        } else {
            path.clone()
        };
        // Keep descriptive suffixes such as "en-forced" out of mpv's language field.
        let lang = match tag.split_once(['-', '_']) {
            Some((code, region)) if language_code(code) && region_code(region) => format!("{code}-{region}"),
            _ if language_code(tag) => tag.to_owned(),
            _ => String::new(),
        };
        Some((original, std::cmp::Reverse(copy), path, lang))
    }).collect();
    out.sort();
    out.into_iter().map(|(_, _, path, lang)| (path, lang)).collect()
}

/// Request headers, proxy, certificate and demuxer options for opening `source`.
fn net_options(source: &str, headers: &[(String, String)], demuxer: Option<&str>) -> Vec<(String, String)> {
    let mut opts = ua_and_headers(crate::addon::user_agent(), headers);
    // ffmpeg has no SOCKS support, so only an HTTP proxy reaches mpv; the local torrent stream stays direct.
    if let Some(p) = crate::addon::proxy().filter(|p| p.scheme() == "http" && !is_local(source)) {
        opts.push(("http-proxy".into(), p.to_string()));
    }
    opts.extend(trust::options(source));
    opts.extend(demuxer.map(|f| ("demuxer-lavf-format".to_string(), f.to_string())));
    opts
}

/// mpv's built-in scripts, each a thread with its own Lua state. They serve key bindings and on-screen menus the app doesn't use.
const BUILTIN_SCRIPTS: [&str; 8] = ["load-stats-overlay", "load-console", "load-osd-console", "load-commands", "load-auto-profiles", "load-select", "load-positioning", "load-context-menu"];

/// Sets `opts` on a fresh handle and initializes it.
fn init_mpv(mpv: *mut c_void, opts: &[(String, String)]) -> Result<()> {
    for k in BUILTIN_SCRIPTS {
        // Which ones exist depends on the mpv version, so an unknown option is fine.
        let _ = unsafe { mpv_set_option_string(mpv, cstr(k).as_ptr(), c"no".as_ptr()) };
    }
    for (k, v) in opts {
        let rc = unsafe { mpv_set_option_string(mpv, cstr(k).as_ptr(), cstr(v).as_ptr()) };
        if rc < 0 {
            bail!("mpv option {k}={}: {}", if k == "http-proxy" { "<proxy>" } else { v }, err_text(rc));
        }
    }
    let rc = unsafe { mpv_initialize(mpv) };
    if rc < 0 {
        bail!("mpv init: {}", err_text(rc));
    }
    Ok(())
}

/// `reply` comes back as the `reply_userdata` of the command's `EVENT_COMMAND_REPLY`.
fn command_on(mpv: *mut c_void, reply: u64, args: &[&str]) -> Result<()> {
    let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
    let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let rc = unsafe { mpv_command_async(mpv, reply, ptrs.as_ptr()) };
    if rc < 0 {
        bail!("mpv {}: {}", args[0], err_text(rc));
    }
    Ok(())
}

const EVENT_PLAYBACK_RESTART: c_int = 21;

/// A seek-bar preview.
pub enum Thumb {
    /// The frame for the requested `time`: `size` pixels, RGBA rows.
    Frame { time: f64, size: [usize; 2], rgba: Vec<u8> },
    /// The wanted part of the file is not there yet; a `Frame` follows if it arrives.
    Missing,
}

struct ThumbJob {
    id: u64,
    time: f64,
    size: [usize; 2],
}

/// Seek-bar previews from a second, paused, silent mpv that renders keyframes in software on its own thread,
/// so neither the GUI's GL context nor the playing instance is touched. The file opens on the first request;
/// a newer request replaces any still queued. Dropping this ends the thread.
pub struct Thumbs {
    req: std::sync::mpsc::Sender<ThumbJob>,
    out: Arc<Mutex<Option<Thumb>>>,
    last: Option<(f64, [usize; 2])>,
    id: u64,
    /// Its stop flag, set on drop, ends a wait in progress (file open, seek, fetch) at once.
    gate: Arc<thumb_stream::Gate>,
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.gate.stop();
    }
}

struct Handle(*mut c_void);
// SAFETY: an mpv handle may be used from any thread; this one is used only by the thumbnail thread.
unsafe impl Send for Handle {}

impl Thumbs {
    /// Previews of a URL or path: `source`, `headers` and `demuxer` as for [`Player::launch`]; `wake` runs when a preview is ready.
    pub fn new(source: &str, headers: &[(String, String)], demuxer: Option<&str>, wake: Box<dyn Fn() + Send + Sync>) -> Self {
        Self::spawn(source, net_options(source, headers, demuxer), None, wake)
    }

    /// Previews of a file that may be only partly there. Missing parts are fetched only while [`set_spare`](Self::set_spare) is on.
    pub fn from_bytes(src: Arc<dyn ByteSource>, wake: Box<dyn Fn() + Send + Sync>) -> Self {
        Self::spawn(thumb_stream::URL, Vec::new(), Some(src), wake)
    }

    fn spawn(source: &str, extra: Vec<(String, String)>, bytes: Option<Arc<dyn ByteSource>>, wake: Box<dyn Fn() + Send + Sync>) -> Self {
        let (req, rx) = std::sync::mpsc::channel();
        let out = Arc::<Mutex<Option<Thumb>>>::default();
        let gate = Arc::<thumb_stream::Gate>::default();
        let mut opts: Vec<(String, String)> = [
            ("vo", "libmpv"),
            ("aid", "no"),
            ("sid", "no"),
            ("pause", "yes"),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("hwdec", "no"),
            ("hr-seek", "no"),
            ("cache", "no"),
            ("ytdl", "no"),
            ("terminal", "no"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("input-default-bindings", "no"),
            ("sub-auto", "no"),
            // Reads and decodes little beyond the keyframe: no packets ahead, and no frame threads, which each want one more.
            ("demuxer-readahead-secs", "0"),
            ("vd-lavc-threads", "1"),
            ("vd-lavc-skiploopfilter", "all"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        opts.extend(extra);
        let show: Arc<dyn Fn(Thumb) + Send + Sync> = {
            let out = out.clone();
            Arc::new(move |t| {
                *out.lock().unwrap() = Some(t);
                wake();
            })
        };
        let feed = bytes.map(|src| {
            let show = show.clone();
            Box::new(thumb_stream::Feed { src, gate: gate.clone(), on_missing: Box::new(move || show(Thumb::Missing)) })
        });
        let (source, shared) = (source.to_string(), gate.clone());
        std::thread::spawn(move || {
            // Open only once a preview is wanted: most plays never hover the seek bar.
            // A failure (e.g. a dropped connection, or missing bytes) reopens with a fresh mpv on the next hover.
            while let Ok(first) = rx.recv() {
                match thumb_loop(&source, &opts, feed.as_deref(), first, &rx, &shared, &*show) {
                    Ok(()) => return,
                    Err(_) if shared.stopped() => return,
                    // The demuxer keeps what it read wrong (an mkv's index), so only a fresh one can try again.
                    Err(_) if shared.missed() => {}
                    Err(e) => crate::elog!("seek previews: {e:#}"),
                }
            }
        });
        Self { req, out, last: None, id: 0, gate }
    }

    /// Asks for the frame at `time` seconds, `size` pixels; repeats of the last request are ignored, except now and then after it found bytes missing.
    pub fn request(&mut self, time: f64, size: [usize; 2]) {
        if self.last != Some((time, size)) || self.gate.retry_due() {
            self.last = Some((time, size));
            self.id += 1;
            self.gate.want(self.id);
            let _ = self.req.send(ThumbJob { id: self.id, time, size });
        }
    }

    /// The pointer left the bar: stops fetching missing bytes.
    pub fn leave(&self) {
        self.gate.want(0);
    }

    /// Whether playback has enough buffered for a preview to fetch missing bytes; off at first.
    pub fn set_spare(&self, spare: bool) {
        self.gate.set_spare(spare);
    }

    /// The newest finished preview, once.
    pub fn take(&self) -> Option<Thumb> {
        self.out.lock().ok()?.take()
    }
}

fn thumb_loop(source: &str, opts: &[(String, String)], feed: Option<&thumb_stream::Feed>, first: ThumbJob, rx: &std::sync::mpsc::Receiver<ThumbJob>, gate: &thumb_stream::Gate, show: &dyn Fn(Thumb)) -> Result<()> {
    load_mpv().map_err(anyhow::Error::msg)?;
    let newest = |job: ThumbJob| rx.try_iter().last().unwrap_or(job);
    let mut job = newest(first);
    gate.begin(job.id);
    let mpv = Handle(unsafe { mpv_create() });
    if mpv.0.is_null() {
        bail!("failed to create mpv instance");
    }
    let mut render = std::ptr::null_mut();
    let r = (|| {
        // Opens at the first preview's time, so a file with only that part there works.
        let start = [("start".to_string(), format!("{:.1}", job.time))];
        init_mpv(mpv.0, &[opts, &start].concat())?;
        // SAFETY: the caller keeps `feed` past this function, which destroys the handle.
        if let Some(f) = feed && let rc = unsafe { thumb_stream::register(mpv.0, f) } && rc < 0 {
            bail!("mpv preview stream: {}", err_text(rc));
        }
        let mut params = [RenderParam { kind: 1, data: c"sw".as_ptr() as *mut c_void }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
        let rc = unsafe { mpv_render_context_create(&mut render, mpv.0, params.as_mut_ptr()) };
        if rc < 0 {
            bail!("mpv render context: {}", err_text(rc));
        }
        command_on(mpv.0, 0, &["loadfile", source])?;
        // Waits up to `secs` for event `want`, or just drains queued ones (`secs` 0). mpv holds a new frame back until it is
        // rendered and drops it after 200 ms, so each lands in `shot` as soon as it shows up; `NEW_FRAME` waits for one.
        // Ok(false) on timeout; Err ends this mpv: dropped, bytes missing, mpv shut down, or the file failed.
        const NEW_FRAME: c_int = -1;
        let wait = |want: c_int, secs: f64, size: [usize; 2], shot: &mut Option<Vec<u8>>| -> Result<bool> {
            let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
            loop {
                if gate.stopped() {
                    bail!("stopped");
                }
                if gate.missed() {
                    bail!("bytes missing");
                }
                if unsafe { mpv_render_context_update(render) } & 1 != 0 && let Some(px) = render_thumb(render, size) {
                    *shot = Some(px);
                }
                if want == NEW_FRAME && shot.is_some() {
                    return Ok(true);
                }
                let left = end.saturating_duration_since(std::time::Instant::now()).as_secs_f64();
                let ev = unsafe { &*mpv_wait_event(mpv.0, left.min(0.01)) };
                match ev.event_id {
                    0 if left <= 0.0 => return Ok(false),
                    EVENT_SHUTDOWN => bail!("mpv shut down"),
                    EVENT_END_FILE if unsafe { (*(ev.data as *const [c_int; 2]))[0] } == END_FILE_REASON_ERROR => bail!("file failed to play"),
                    id if id == want => return Ok(true),
                    _ => {}
                }
            }
        };
        if !wait(EVENT_FILE_LOADED, 60.0, job.size, &mut None)? {
            bail!("file did not open");
        }
        loop {
            // The first time round this is the opening's own seek and frame. An earlier frame redrawn meanwhile
            // comes first, so the last one before the restart is the wanted one.
            let mut shot = None;
            let done = wait(EVENT_PLAYBACK_RESTART, 20.0, job.size, &mut shot)? && wait(NEW_FRAME, 2.0, job.size, &mut shot)?;
            gate.end();
            if let Some(rgba) = shot.filter(|_| done) {
                show(Thumb::Frame { time: job.time, size: job.size, rgba });
            }
            let Ok(next) = rx.recv() else { return Ok(()) };
            job = newest(next);
            gate.begin(job.id);
            // A restart left over from a timed-out seek must not stand in for this one.
            wait(0, 0.0, job.size, &mut None)?;
            command_on(mpv.0, 0, &["seek", &format!("{:.1}", job.time), "absolute+keyframes"])?;
        }
    })();
    unsafe {
        if !render.is_null() {
            mpv_render_context_free(render);
        }
        mpv_terminate_destroy(mpv.0);
    }
    r
}

/// The current frame of a software render context, scaled to `w` x `h` RGBA; `None` if mpv can't render it.
fn render_thumb(render: *mut c_void, [w, h]: [usize; 2]) -> Option<Vec<u8>> {
    // u32 pixels keep the buffer 4-byte aligned, as the rgb0 format needs.
    let mut px = vec![0u32; w * h];
    let (mut size, mut stride) = ([w as c_int, h as c_int], w * 4);
    let mut params = [
        RenderParam { kind: 17, data: size.as_mut_ptr() as *mut c_void },
        RenderParam { kind: 18, data: c"rgb0".as_ptr() as *mut c_void },
        RenderParam { kind: 19, data: &mut stride as *mut usize as *mut c_void },
        RenderParam { kind: 20, data: px.as_mut_ptr() as *mut c_void },
        RenderParam { kind: 0, data: std::ptr::null_mut() },
    ];
    if unsafe { mpv_render_context_render(render, params.as_mut_ptr()) } < 0 {
        return None;
    }
    // In-memory bytes are r, g, b, garbage: make the last opaque.
    Some(px.iter().flat_map(|p| { let [r, g, b, _] = p.to_ne_bytes(); [r, g, b, 255] }).collect())
}

/// How a video starts, besides its source.
pub struct Launch<'a> {
    pub title: &'a str,
    /// Seconds to resume at.
    pub start: f64,
    /// Addon subtitles as (url, lang).
    pub subtitles: &'a [(String, String)],
    /// Preferred audio and subtitle languages (mpv `alang`, `slang`).
    pub langs: [&'a str; 2],
    pub subs_off: bool,
    /// Hide subtitles while the audio is in their language.
    pub smart_subs: bool,
    pub headers: &'a [(String, String)],
    pub demuxer: Option<&'a str>,
    pub hwdec: bool,
    pub speed: f64,
    pub volume: f64,
    pub sub_style: SubStyle,
    /// mpv `sub-font`; empty leaves it alone.
    pub sub_font: &'a str,
    pub delays: Delays,
    pub tuning: &'a Tuning,
}

impl Player {
    /// `source` is a URL or local path, passed to `loadfile` as a plain argument (never parsed as options).
    /// `wake` is called from mpv's thread whenever a new frame is ready.
    /// `headers` (validated addon request headers) go to this instance only; each launch is a fresh mpv,
    /// so they never leak to the next stream, and online subtitles come through `remote`, so not to their hosts either.
    /// yt-dlp runs only for the exact YouTube URL built from a validated `ytId`; `hwdec` toggles hardware decoding.
    /// Must be called, rendered and dropped with the GUI's GL context current.
    pub fn launch(source: &str, o: &Launch, remote: RemoteSubs, gl_proc: GlProc, wake: Box<dyn Fn() + Send + Sync>) -> Result<Self> {
        let [alang, slang] = o.langs;
        load_mpv().map_err(anyhow::Error::msg)?;
        let mpv = unsafe { mpv_create() };
        if mpv.is_null() {
            bail!("failed to create mpv instance");
        }
        let mut p = Self { mpv, render: std::ptr::null_mut(), wake: Box::into_raw(Box::new(wake)), gl_proc: Box::new(gl_proc), subs: o.subtitles.to_vec(), slang: slang.to_string(), subs_off: Cell::new(o.subs_off), smart: SmartSubs::new(o.smart_subs), audio_device: o.tuning.audio_device.clone(), source: source.to_string(), loaded: false, remote, fetching: vec![], opened: None, sid_set: Cell::new(false), subs_opening: 0, subs_opened: 0, suspended: None, reselect: None, alive: true, ytdl_error: None, done: vec![], state: State::default() };
        let socket = ipc_socket_path();
        let _ = std::fs::remove_file(&socket);
        let mut opts: Vec<(String, String)> = [
            ("vo", "libmpv"),
            ("input-ipc-server", &*socket.to_string_lossy()),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("ytdl", if crate::addon::is_youtube(source) { "yes" } else { "no" }),
            ("terminal", "no"),
            ("input-default-bindings", "no"),
            ("hwdec", hwdec_value(o.hwdec)),
            ("force-media-title", o.title),
            ("start", &format!("{:.1}", o.start)),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        for (k, v) in [("alang", alang), ("slang", slang)] {
            if !v.is_empty() {
                opts.push((k.into(), v.into()));
            }
        }
        if o.subs_off {
            opts.push(("sid".into(), "no".into()));
        }
        opts.extend(net_options(source, o.headers, o.demuxer));
        opts.extend(o.tuning.options());
        // Before the user's args, so `--gpu-dumb-mode=no` there still wins.
        if gl_renderer(&p.gl_proc).is_some_and(|r| is_software_renderer(&r)) {
            opts.push(("gpu-dumb-mode".into(), "yes".into()));
        }
        opts.extend(parse_args(&std::env::var("STREMFLIX_RS_MPV_ARGS").unwrap_or_default()));
        init_mpv(mpv, &opts)?;
        let mut init = GlInitParams { get_proc_address: gl_proc_address, ctx: &*p.gl_proc as *const GlProc as *mut c_void };
        let mut params = [
            RenderParam { kind: 1, data: c"opengl".as_ptr() as *mut c_void },
            RenderParam { kind: 2, data: &mut init as *mut GlInitParams as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        let rc = unsafe { mpv_render_context_create(&mut p.render, mpv, params.as_mut_ptr()) };
        if rc < 0 {
            bail!("mpv render context: {}", err_text(rc));
        }
        unsafe { mpv_render_context_set_update_callback(p.render, Some(on_update), p.wake as *mut c_void) };
        // Also wake on events (pause, volume, tracks), not only on new frames, so a paused UI updates at once.
        unsafe { mpv_set_wakeup_callback(mpv, Some(on_update), p.wake as *mut c_void) };
        for (i, (name, fmt)) in PROPS.iter().enumerate() {
            unsafe { mpv_observe_property(mpv, i as u64, cstr(name).as_ptr(), *fmt) };
        }
        // Preferences, not requirements: an mpv that rejects one (an older build, a bad stored value) still plays the video.
        for (k, v) in [("speed", o.speed.to_string()), ("volume", o.volume.to_string())].into_iter().chain(o.sub_style.props()).chain(o.delays.props()).chain((!o.sub_font.is_empty()).then(|| ("sub-font", o.sub_font.into()))) {
            if let Err(e) = p.command(&["set", k, &v]) {
                crate::elog!("mpv {k}={v}: {e:#}");
            }
        }
        // `change-list`, not `glsl-shaders`: that splits its value at `:` or `;`, which a path may hold.
        for f in &o.tuning.shaders {
            // mpv itself takes a file that has since been moved or deleted, without a word.
            if let Err(e) = shader_path(f).map_err(anyhow::Error::msg).and_then(|f| p.command(&["change-list", "glsl-shaders", "append", &f])) {
                crate::elog!("mpv shader {f}: {e:#}");
            }
        }
        if crate::addon::is_youtube(source) {
            unsafe { mpv_request_log_messages(mpv, c"error".as_ptr()) };
        }
        p.command(&["loadfile", source])?;
        Ok(p)
    }

    /// Runs an mpv command without blocking the UI thread. Picking subtitles (`set sid`) is remembered, so a reload honors it.
    pub fn command(&self, args: &[&str]) -> Result<()> {
        if let ["set", "sid", v] = args {
            self.sid_set.set(true);
            self.subs_off.set(*v == "no");
            if *v != "no" {
                self.smart.picked();
            }
        }
        command_on(self.mpv, 0, args)
    }

    /// Plays through output `name` (from [`State::audio_devices`]); empty is the system's default.
    pub fn set_audio_device(&mut self, name: &str) -> Result<()> {
        self.audio_device = name.into();
        self.command(&["set", "audio-device", if name.is_empty() { AUTO_DEVICE } else { name }])
    }

    /// An unplugged device would leave the video silent: play through the default one until it is picked again.
    fn check_audio_device(&mut self) -> Result<()> {
        if device_gone(&self.audio_device, &self.state.audio_devices) { self.set_audio_device("") } else { Ok(()) }
    }

    /// The selected subtitles are hidden because the audio is in their language.
    pub fn subs_hidden(&self) -> bool {
        self.smart.hidden.get()
    }

    fn apply_smart_subs(&self) -> Result<()> {
        match self.smart.update(&self.state.tracks) {
            Some(hide) => command_on(self.mpv, 0, &["set", "sub-visibility", if hide { "no" } else { "yes" }]),
            None => Ok(()),
        }
    }

    /// Seeks to `to` seconds, or by `to` if `relative`. mpv runs a seek only after the stream read in
    /// flight returns, and a torrent read waits for its piece, so while the file is still opening,
    /// buffering or seeking, this reopens it at the target instead: that cancels the stalled read.
    pub fn seek(&mut self, to: f64, relative: bool) -> Result<()> {
        if self.loaded && !self.state.buffering && !self.state.seeking {
            return self.command(&["seek", &format!("{to:.1}"), if relative { "relative+exact" } else { "absolute" }]);
        }
        let mut t = if relative { self.state.pos + to } else { to }.max(0.0);
        if self.state.dur > 0.0 {
            t = t.min(self.state.dur);
        }
        self.reopen(t)
    }

    fn reopen(&mut self, t: f64) -> Result<()> {
        // `start` then `loadfile`, not loadfile's per-file options: their position changed across mpv versions.
        self.command(&["set", "start", &format!("{t:.1}")])?;
        self.command(&["loadfile", &self.source, "replace"])?;
        self.loaded = false;
        // Shown at once, and the base for further skips before the reopened file reports its position.
        self.state.pos = t;
        Ok(())
    }

    fn waited(&self) -> bool {
        self.opened.is_some_and(|t| t.elapsed() >= SUBS_WAIT)
    }

    /// The file is open and its format and tracks, the added subtitles included unless they take long, are known.
    pub fn ready(&self) -> bool {
        self.loaded && !self.state.format.is_empty() && self.subs_opening == 0 && (self.fetching.is_empty() || self.waited()) && self.state.tracks.iter().filter(|t| t.kind == "sub" && t.external.is_some()).count() >= self.subs_opened
    }

    /// Closes the file while something else plays it: a host may allow one connection, and a torrent's bandwidth goes where it is read.
    /// Until [`resume`](Self::resume), [`state`](Self::state) stays as it is for whoever plays the file to update.
    pub fn suspend(&mut self) -> Result<()> {
        self.command(&["set", "pause", "yes"])?;
        self.command(&["stop"])?;
        self.loaded = false;
        (self.state.buffering, self.state.seeking, self.state.cached_to) = (false, false, 0.0);
        self.suspended = Some(self.state.clone());
        Ok(())
    }

    /// Opens the file again at `t` seconds, paused.
    pub fn resume(&mut self, t: f64) -> Result<()> {
        if let Some(s) = self.suspended.take() {
            self.reselect = Some(s.tracks.iter().find(|t| t.kind == "sub" && t.selected).cloned());
            self.state = State { paused: true, eof: false, ..s };
        }
        self.reopen(t)
    }

    /// Saves the current frame, without subtitles, to `path`; the outcome lands in [`done`](Self::done).
    pub fn screenshot(&self, path: &str) -> Result<()> {
        command_on(self.mpv, Asked::Screenshot as u64, &["screenshot-to-file", path, "video"])
    }

    /// Writes the current frame, without subtitles, to `path` for the clipboard; the outcome lands in [`done`](Self::done).
    pub fn copy_frame(&self, path: &Path) -> Result<()> {
        command_on(self.mpv, Asked::Copy as u64, &["screenshot-to-file", &path.to_string_lossy(), "video"])
    }

    /// Adds a subtitle from `url` (or a path) and selects it; kept so a reload re-adds it. The outcome lands in [`done`](Self::done).
    pub fn add_sub(&mut self, url: &str, lang: &str) -> Result<()> {
        self.sid_set.set(true);
        self.remote.retry(url);
        self.open_sub(url, lang, Adding::Asked)?;
        self.subs.push((url.into(), lang.into()));
        self.subs_off.set(false);
        self.smart.picked();
        Ok(())
    }

    /// Gives mpv the subtitle at `url` (or a path): at once if it is a file, else when it was fetched.
    fn open_sub(&mut self, url: &str, lang: &str, how: Adding) -> Result<()> {
        if crate::addon::safe_http_url(url).is_none() {
            return self.sub_add(url, "", lang, how);
        }
        // Starts the request. `add_fetched` takes it from there, also when the file is here already: that keeps the order.
        let _ = self.remote.get(url);
        // `ready` waits for it.
        self.fetching.push((url.into(), lang.into(), how));
        Ok(())
    }

    fn sub_add(&mut self, path: &str, title: &str, lang: &str, how: Adding) -> Result<()> {
        let (reply, flag) = match how {
            Adding::Asked => (Asked::Subtitle as u64, "select"),
            Adding::Opened { select } => (SUB_OPENED, if select { "select" } else { "auto" }),
        };
        command_on(self.mpv, reply, &["sub-add", path, flag, title, lang])?;
        self.subs_opening += usize::from(how != Adding::Asked);
        Ok(())
    }

    /// Hand mpv the subtitles that were fetched, in the addons' order: a series' remembered choice is the first that fits, and
    /// must not depend on which came first. Only what is to be shown doesn't wait for those before it.
    fn add_fetched(&mut self) {
        self.remote.receive();
        let mut held = false;
        for (url, lang, how) in std::mem::take(&mut self.fetching) {
            let shown = !matches!(how, Adding::Opened { select: false });
            let res = match self.remote.get(&url) {
                // One at a time: mpv opens several at once, and lists them as they get done.
                Some(res) if shown || !held && self.subs_opening == 0 => res,
                _ => {
                    held = true;
                    self.fetching.push((url, lang, how));
                    continue;
                }
            };
            let how = match how {
                // The viewer chose another track, or none, while it was on its way.
                Adding::Opened { select } => Adding::Opened { select: select && !self.sid_set.get() },
                Adding::Asked => how,
            };
            let added = match res {
                Ok(path) => self.sub_add(&path.to_string_lossy(), &remote_subs::title(&url), &lang, how),
                Err(e) => Err(anyhow::anyhow!("{e}")),
            };
            match added {
                Ok(()) => {}
                Err(e) if how == Adding::Asked => self.done.push((Asked::Subtitle, Err(format!("{e:#}")))),
                Err(e) => crate::elog!("subtitle {url}: {e:#}"),
            }
        }
    }

    /// Where the subtitle track `t` came from: a URL or path it was added with, or a file beside the video.
    pub fn sub_source<'a>(&'a self, t: &'a Track) -> Option<&'a str> {
        let path = t.external.as_deref()?;
        Some(self.remote.url_of(path).unwrap_or(path))
    }

    /// Sets the subtitle style properties (async, like every other command).
    pub fn apply_sub_style(&self, st: &SubStyle) -> Result<()> {
        for (k, v) in st.props() {
            self.command(&["set", k, &v])?;
        }
        Ok(())
    }

    pub fn apply_delays(&self, d: &Delays) -> Result<()> {
        d.props().iter().try_for_each(|(k, v)| self.command(&["set", k, v]))
    }

    /// Uses font `name` for subtitles without one of their own; empty is mpv's default.
    pub fn set_sub_font(&self, name: &str) -> Result<()> {
        self.command(&["set", "sub-font", if name.is_empty() { "sans-serif" } else { name }])
    }

    /// Drains mpv events into [`State`]. Returns false once mpv has shut down.
    pub fn poll(&mut self) -> bool {
        while self.alive {
            let ev = unsafe { &*mpv_wait_event(self.mpv, 0.0) };
            match ev.event_id {
                0 => break,
                EVENT_SHUTDOWN => self.alive = false,
                EVENT_LOG_MESSAGE if self.ytdl_error.is_none() => {
                    let m = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                    if unsafe { CStr::from_ptr(m.prefix) }.to_bytes() == b"ytdl_hook" {
                        self.ytdl_error = ytdl_error(&unsafe { CStr::from_ptr(m.text) }.to_string_lossy());
                    }
                }
                EVENT_FILE_LOADED => {
                    // Addon subtitles: none if off, else the one matching `slang`; without a preference, the first (like `--sub-file`).
                    // Kept, not taken: a reload from `seek` opens the file again.
                    self.loaded = true;
                    // A yt-dlp error before a successful load did not stop it, so a later failure is not its fault.
                    self.ytdl_error = None;
                    let pick = if let Some(before) = self.reselect.take() {
                        let source = before.as_ref().and_then(|t| self.sub_source(t));
                        let added = self.subs.iter().position(|(url, _)| Some(url.as_str()) == source);
                        // One of the file's own, or none: else mpv chooses by itself.
                        if added.is_none() {
                            let _ = command_on(self.mpv, 0, &["set", "sid", &before.map_or("no".into(), |t| t.id.to_string())]);
                        }
                        added
                    } else if self.subs_off.get() {
                        None
                    } else if self.slang.is_empty() {
                        Some(0)
                    } else {
                        pick_sub(&self.subs, &self.slang)
                    };
                    (self.subs_opening, self.subs_opened) = (0, 0);
                    self.sid_set.set(false);
                    // All are in `subs`, so they are asked for again here. Of the viewer's pick, the outcome is still awaited.
                    let asked: Vec<String> = std::mem::take(&mut self.fetching).into_iter().filter(|(.., how)| *how == Adding::Asked).map(|(url, ..)| url).collect();
                    self.opened = Some(Instant::now());
                    // The one to be shown is asked for first.
                    if let Some((url, _)) = pick.and_then(|i| self.subs.get(i)).filter(|(u, _)| crate::addon::safe_http_url(u).is_some()) {
                        let _ = self.remote.get(url);
                    }
                    self.remote.wake_in(SUBS_WAIT);
                    for (i, (url, lang)) in self.subs.clone().iter().enumerate().filter(|(i, (url, _))| *i < MAX_SUBS || Some(*i) == pick || asked.contains(url)) {
                        let how = if asked.contains(url) { Adding::Asked } else { Adding::Opened { select: Some(i) == pick && asked.is_empty() } };
                        if let Err(e) = self.open_sub(url, lang, how) {
                            crate::elog!("subtitle {url}: {e:#}");
                        }
                    }
                }
                EVENT_COMMAND_REPLY if ev.reply_userdata == SUB_OPENED => {
                    self.subs_opening = self.subs_opening.saturating_sub(1);
                    self.subs_opened += (ev.error >= 0) as usize;
                }
                EVENT_COMMAND_REPLY => {
                    if let Some(asked) = [Asked::Screenshot, Asked::Subtitle, Asked::Copy].into_iter().find(|a| *a as u64 == ev.reply_userdata) {
                        self.done.push((asked, if ev.error < 0 { Err(err_text(ev.error)) } else { Ok(()) }));
                    }
                }
                EVENT_END_FILE => {
                    let end = unsafe { &*(ev.data as *const [c_int; 2]) };
                    if end[0] == END_FILE_REASON_ERROR {
                        let why = self.ytdl_error.take().unwrap_or_else(|| err_text(end[1]));
                        self.state.error = Some(format!("playback failed: {why}"));
                    }
                }
                EVENT_PROPERTY_CHANGE if self.suspended.is_some() => {}
                EVENT_PROPERTY_CHANGE => self.on_property(ev.reply_userdata as usize, unsafe { &*(ev.data as *const MpvEventProperty) }),
                _ => {}
            }
        }
        // Only into an open file. Until then they wait, and opening it asks for them.
        if self.loaded {
            self.add_fetched();
        }
        if self.alive
            && let Err(e) = self.apply_smart_subs()
        {
            crate::elog!("mpv sub-visibility: {e:#}");
        }
        self.alive
    }

    fn on_property(&mut self, idx: usize, p: &MpvEventProperty) {
        let s = &mut self.state;
        if p.data.is_null() {
            // Property unavailable (e.g. no file yet): keep numbers, clear what is file-specific.
            match idx {
                8 => s.tracks.clear(),
                11 => s.cached_to = 0.0,
                18 => s.chapters.clear(),
                19 => s.eof = false,
                20 => s.format.clear(),
                _ => {}
            }
            return;
        }
        unsafe {
            let f = || *(p.data as *const f64);
            let flag = || *(p.data as *const c_int) != 0;
            let int = || (*(p.data as *const i64)).max(0) as usize;
            match idx {
                0 => s.pos = f(),
                // A crafted file can claim any length; what shows it can't take one that is negative or no number.
                1 => s.dur = Some(f()).filter(|d| (0.0..=MAX_DURATION).contains(d)).unwrap_or(0.0),
                2 => s.paused = flag(),
                3 => s.volume = f(),
                4 => s.muted = flag(),
                5 => s.buffering = flag(),
                6 => s.video[0] = int(),
                7 => s.video[1] = int(),
                8 => s.tracks = parse_tracks(&CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy()),
                9 => s.speed = f(),
                10 => s.seeking = flag(),
                11 => s.cached_to = f(),
                12 => s.codec = CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy().into_owned(),
                13 => s.fps = f(),
                14 => s.hwdec = CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy().into_owned(),
                15 => s.dropped[0] = int(),
                16 => s.dropped[1] = int(),
                17 => s.cache = f(),
                18 => s.chapters = parse_chapters(&CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy()),
                19 => s.eof = flag(),
                20 => s.format = CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy().into_owned(),
                21 => {
                    s.audio_devices = parse_audio_devices(&CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy());
                    if let Err(e) = self.check_audio_device() {
                        crate::elog!("mpv audio-device: {e:#}");
                    }
                }
                _ => {}
            }
        }
    }

    /// Position and duration in seconds; `None` until mpv reports a position past 0.
    pub fn position(&self) -> Option<(f64, f64)> {
        (self.state.pos > 0.0).then_some((self.state.pos, self.state.dur))
    }

    /// Renders the current frame into GL framebuffer `fbo` (`size` pixels) when mpv has a new
    /// one, or always when `force` is set (e.g. after a resize). Returns whether it rendered.
    pub fn render(&mut self, fbo: u32, size: [usize; 2], force: bool) -> bool {
        let fresh = unsafe { mpv_render_context_update(self.render) } & 1 != 0;
        if !(fresh || force) || size[0] == 0 || size[1] == 0 {
            return false;
        }
        let mut target = GlFbo { fbo: fbo as c_int, w: size[0] as c_int, h: size[1] as c_int, internal_format: 0 };
        // No flip: mpv's unflipped output already has the top row where egui samples v = 0.
        let mut flip: c_int = 0;
        let mut params = [
            RenderParam { kind: 3, data: &mut target as *mut GlFbo as *mut c_void },
            RenderParam { kind: 4, data: &mut flip as *mut c_int as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        unsafe { mpv_render_context_render(self.render, params.as_mut_ptr()) >= 0 }
    }

    pub fn stop(&mut self) {
        if self.mpv.is_null() {
            return;
        }
        unsafe {
            if !self.render.is_null() {
                mpv_render_context_free(self.render);
            }
            mpv_terminate_destroy(self.mpv);
            drop(Box::from_raw(self.wake));
        }
        self.mpv = std::ptr::null_mut();
        let _ = std::fs::remove_file(ipc_socket_path());
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ytdl_error_keeps_the_reason() {
        use super::ytdl_error;
        assert_eq!(ytdl_error("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable\n").as_deref(), Some("yt-dlp: This video is unavailable"));
        assert_eq!(ytdl_error("ERROR: Unable to download: HTTP 403").as_deref(), Some("yt-dlp: Unable to download: HTTP 403"));
        assert_eq!(ytdl_error("youtube-dl failed: not found or not enough permissions").as_deref(), Some("yt-dlp not found; install it to play YouTube videos and trailers"));
        assert_eq!(ytdl_error("ERROR: [youtube] x: a\u{1b}[31mb").as_deref(), Some("yt-dlp: a[31mb"));
        assert_eq!(ytdl_error(&format!("ERROR: {}", "x".repeat(500))).map(|e| e.len()), Some(208));
        for other in ["Subprocess failed: init", "youtube-dl failed: unexpected error occurred", ""] {
            assert_eq!(ytdl_error(other), None, "{other}");
        }
    }

    use super::*;

    #[test]
    fn command_words_respect_quotes() {
        assert_eq!(command_words(r#""C:\Program Files\VLC\vlc.exe" --fs"#), [r"C:\Program Files\VLC\vlc.exe", "--fs"]);
        assert_eq!(command_words("  mpv   --fs "), ["mpv", "--fs"]);
        assert_eq!(command_words(r#"a "" b"#), ["a", "", "b"]);
        assert!(command_words("   ").is_empty());
        #[cfg(not(windows))]
        assert_eq!(command_words(r#"mpv '--title=a b' x\ y "#), ["mpv", "--title=a b", "x y"]);
        #[cfg(windows)]
        assert_eq!(command_words(r"C:\mpv\mpv.exe --fs"), [r"C:\mpv\mpv.exe", "--fs"]);
    }

    #[test]
    fn local_sources_skip_the_proxy() {
        for s in ["/home/a.mkv", "C:\\a.mkv", "http://127.0.0.1:4000/torrents/0/stream/1", "http://localhost/x", "http://[::1]:9/x"] {
            assert!(is_local(s), "{s}");
        }
        assert!(!is_local("https://cdn.example/a.mp4"));
    }

    #[test]
    fn chapter_titles_classify_by_word() {
        for (t, k) in [("Intro", SkipKind::Intro), ("Opening", SkipKind::Intro), ("OP1", SkipKind::Intro), ("Anime op", SkipKind::Intro), ("Recap", SkipKind::Recap), ("Previously on...", SkipKind::Recap), ("End Credits", SkipKind::Credits), ("ENDING", SkipKind::Credits), ("ED 2", SkipKind::Credits)] {
            assert_eq!(chapter_kind(t), Some(k), "{t}");
        }
        for t in ["", "Chapter 1", "Hope", "Operation", "Opera", "Edward", "Introspection"] {
            assert_eq!(chapter_kind(t), None, "{t}");
        }
    }

    #[test]
    fn chapters_become_skip_spans() {
        let ch = parse_chapters(r#"[{"title":"Recap","time":0.0},{"title":"Opening","time":30.5},{"title":"Part A","time":120.0},{"title":"Credits","time":1300.0}]"#);
        let sk = chapter_skips(&ch, 1400.0);
        assert_eq!(sk, [Skip { kind: SkipKind::Recap, start: 0.0, end: 30.5 }, Skip { kind: SkipKind::Intro, start: 30.5, end: 120.0 }, Skip { kind: SkipKind::Credits, start: 1300.0, end: 1400.0 }]);
        assert!(chapter_skips(&ch, 0.0).len() == 2, "last chapter needs a duration");
        assert!(parse_chapters("junk").is_empty());
    }

    #[test]
    fn audio_devices_parse_with_a_name_to_show() {
        let got = parse_audio_devices(r#"[{"name":"auto","description":"Autoselect device"},{"name":"alsa/hdmi"},{"description":"no name"},{"name":"x","description":""}]"#);
        assert_eq!(got, [("auto", "Autoselect device"), ("alsa/hdmi", "alsa/hdmi"), ("x", "x")].map(|(a, b)| (a.to_string(), b.to_string())));
        assert!(parse_audio_devices("junk").is_empty());
        assert!(device_gone("alsa/usb", &got));
        assert!(!device_gone("alsa/hdmi", &got) && !device_gone("", &got) && !device_gone("alsa/usb", &[]));
    }

    #[test]
    fn secondary_subtitles_do_not_replace_the_primary_selection() {
        let tracks = parse_tracks(r#"[{"id":1,"type":"sub","selected":true,"main-selection":1},{"id":2,"type":"sub","selected":true,"main-selection":0}]"#);
        assert!(tracks[0].secondary);
        assert_eq!(selected(&tracks, "sub").unwrap().id, 2);
    }

    #[test]
    fn subtitle_directories_do_not_displace_files() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.mkv");
        let sub = dir.path().join("Movie.en.srt");
        std::fs::write(&video, "").unwrap();
        std::fs::write(&sub, "").unwrap();
        std::fs::create_dir(dir.path().join("Movie.en.ass")).unwrap();
        assert_eq!(sidecar_subs(&video), [(sub.to_string_lossy().into_owned(), "en".into())]);
    }

    #[cfg(unix)]
    #[test]
    fn subtitle_links_must_point_to_files() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.mkv");
        let link = dir.path().join("Movie.en.srt");
        std::fs::write(&video, "").unwrap();
        std::os::unix::fs::symlink("translation.srt", &link).unwrap();
        std::os::unix::fs::symlink(".", dir.path().join("Movie.folder.srt")).unwrap();
        assert!(sidecar_subs(&video).is_empty());
        std::fs::write(dir.path().join("translation.srt"), "").unwrap();
        assert_eq!(sidecar_subs(&video), [(link.to_string_lossy().into_owned(), "en".into())]);
    }

    #[test]
    fn sidecar_language_ties_prefer_the_highest_copy_number() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.mkv");
        std::fs::write(&video, "").unwrap();
        for suffix in ["", " (2)", " (3)", " (10)", " (12)"] {
            let file = dir.path().join(format!("Movie.en{suffix}.srt"));
            std::fs::write(&file, "").unwrap();
            let tracks = sidecar_subs(&video);
            assert_eq!(Path::new(&tracks[pick_sub(&tracks, "en").unwrap()].0), file);
        }
    }

    #[test]
    fn sidecar_matching() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["Movie.mkv", "movie.SRT", "Movie.en.ass", "Movie.pt-BR.vtt", "Movie.es_419.srt", "Movie.en-forced.srt", "Movie2.srt", "Other.srt", "Movie.txt"] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        let got: Vec<_> = sidecar_subs(&dir.path().join("Movie.mkv")).into_iter().map(|(p, l)| (Path::new(&p).file_name().unwrap().to_string_lossy().into_owned(), l)).collect();
        let expected = [("Movie.en-forced.srt", ""), ("Movie.en.ass", "en"), ("Movie.es_419.srt", "es-419"), ("Movie.pt-BR.vtt", "pt-br"), ("movie.SRT", "")];
        assert_eq!(got, expected.map(|(p, l)| (p.to_string(), l.to_string())));
        assert_eq!(pick_sub(&got, "pt"), Some(3));
        assert_eq!(pick_sub(&got, "es"), Some(2));
        assert!(sidecar_subs(Path::new("https://x/Movie.mkv")).is_empty());
        assert!(sidecar_subs(&dir.path().join("Missing.mkv")).is_empty());
    }

    #[test]
    fn video_scaling_values() {
        assert_eq!(zoom_value(0), "0");
        assert_eq!(zoom_value(3), "0.3");
        assert_eq!(zoom_value(-99), "-1");
        assert_eq!(zoom_value(99), "1");
    }

    #[test]
    fn software_renderers_are_recognized() {
        for r in ["llvmpipe (LLVM 19.1.7, 256 bits)", "softpipe", "Mesa Offscreen swrast", "Software Rasterizer", "Google SwiftShader", "GDI Generic"] {
            assert!(is_software_renderer(r), "{r}");
        }
        for r in ["NVIDIA GeForce RTX 3080/PCIe/SSE2", "AMD Radeon RX 6800 (radeonsi, navi21, LLVM 19.1.7)", "Mesa Intel(R) UHD Graphics 620 (KBL GT2)", "Apple M2", ""] {
            assert!(!is_software_renderer(r), "{r}");
        }
    }

    #[test]
    fn libmpv_loads_with_every_symbol() {
        load_mpv().unwrap();
        assert!(!unsafe { CStr::from_ptr(mpv_error_string(0)) }.to_bytes().is_empty());
    }

    /// 20 s of raw 2 fps video, black for the first 10 s and white after: a preview one seek behind shows the wrong shade.
    /// Y4M needs no encoder (lavfi sources can't seek); 4:2:0 gray, so chroma stays at 128.
    /// 86 KB frames: mpv reads through a gap shorter than its 128 KB buffer instead of seeking over it.
    fn shades() -> Vec<u8> {
        let mut y4m = b"YUV4MPEG2 W320 H180 F2:1 Ip A1:1 C420jpeg\n".to_vec();
        for i in 0..40 {
            y4m.extend(b"FRAME\n");
            y4m.extend(std::iter::repeat_n(if i < 20 { 16 } else { 235 }, 320 * 180));
            y4m.extend(std::iter::repeat_n(128, 2 * 160 * 90));
        }
        y4m
    }

    /// The next preview for `time`, asked for again and again as the GUI does: the first pixel's shade, or `None` for the placeholder.
    fn preview(t: &mut Thumbs, time: f64) -> Option<u8> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            t.request(time, [64, 36]);
            match t.take() {
                Some(Thumb::Frame { time: of, size, rgba }) => {
                    assert_eq!((of, size, rgba.len()), (time, [64, 36], 64 * 36 * 4));
                    return Some(rgba[0]);
                }
                Some(Thumb::Missing) => return None,
                None => {}
            }
            assert!(std::time::Instant::now() < end, "no preview at {time}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn thumbs_render_the_requested_frame_without_gl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shades.y4m");
        std::fs::write(&path, shades()).unwrap();
        let mut t = Thumbs::new(&path.to_string_lossy(), &[], None, Box::new(|| {}));
        assert!(preview(&mut t, 15.0) > Some(200), "frame at 15 s is white");
        // Many in a row: a frame mpv drew before its restart event used to get lost now and then.
        for _ in 0..10 {
            assert!(preview(&mut t, 2.0).is_some_and(|s| s < 50), "frame at 2 s is black");
            assert!(preview(&mut t, 12.0) > Some(200), "frame at 12 s is white");
        }
    }

    #[test]
    fn thumbs_show_the_last_frame_before_a_missing_part() {
        use thumb_stream::tests::Holey;
        let data = shades();
        // The frame at 12 s is there, the next one is not, and playback has nothing to spare.
        let frame = (data.len() / 40) as u64;
        let src = Arc::new(Holey::new(data, frame * 25 + 100..frame * 36));
        let mut t = Thumbs::from_bytes(src, Box::new(|| {}));
        for _ in 0..5 {
            assert!(preview(&mut t, 2.0).is_some_and(|s| s < 50));
            assert!(preview(&mut t, 12.0) > Some(200), "no placeholder over a frame that is there");
        }
    }

    #[test]
    fn thumbs_of_a_partial_file_show_a_placeholder_until_the_part_arrives() {
        use thumb_stream::tests::Holey;
        let data = shades();
        // Everything from 7.5 s to 17.5 s is missing.
        let at = |s: f64| (data.len() as f64 * s / 20.0) as u64;
        let src = Arc::new(Holey::new(data.clone(), at(7.5)..at(17.5)));
        let mut t = Thumbs::from_bytes(src.clone(), Box::new(|| {}));
        assert!(preview(&mut t, 2.0).is_some_and(|s| s < 50), "this part is there");
        assert_eq!(preview(&mut t, 12.0), None, "placeholder");
        assert!(preview(&mut t, 19.0) > Some(200), "previews go on after a missing one");
        assert_eq!(preview(&mut t, 12.0), None);
        assert_eq!(src.fetches.load(std::sync::atomic::Ordering::Relaxed), 0, "playback had nothing to spare");
        // The pointer stays, playback buffers up: the retry fetches the part, after another placeholder.
        t.set_spare(true);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while preview(&mut t, 12.0) <= Some(200) {
            assert!(std::time::Instant::now() < end, "the missing part never showed");
        }
        assert_eq!(src.fetches.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn language_validation() {
        assert_eq!(valid_langs(" en, eng ,pt-BR"), Some("en,eng,pt-BR".into()));
        assert_eq!(valid_langs(""), Some(String::new()));
        for bad in ["e", "english", "en;fr", "en-", "en-x", "1a", "en,,e1", "a,b,c,d,e,f,g,h,i"] {
            assert_eq!(valid_langs(bad), None, "{bad}");
        }
        assert!(valid_langs("en,fr,de,es,it,pt,ja,ko").is_some());
        assert!(valid_langs("en,fr,de,es,it,pt,ja,ko,ru").is_none());
    }

    #[test]
    fn prefer_lang_moves_choice_first() {
        assert_eq!(prefer_lang("fr,pt-BR,en", "pt_BR").as_deref(), Some("pt-BR,fr,en"));
        assert_eq!(prefer_lang("fr", " es_419 ").as_deref(), Some("es-419,fr"));
        assert_eq!(prefer_lang("fr", "en,de"), None);
        assert_eq!(prefer_lang("fr,EN,de", "en").as_deref(), Some("en,fr,de"));
        assert_eq!(prefer_lang("", "pt-BR").as_deref(), Some("pt-BR"));
        assert_eq!(prefer_lang("bad!", "en").as_deref(), Some("en"));
        assert_eq!(prefer_lang("fr,de,es,it,pt,ja,ko,ru", "en").as_deref(), Some("en,fr,de,es,it,pt,ja,ko"));
        assert_eq!(prefer_lang("en", "English"), None);
        assert_eq!(prefer_lang("en", " "), None);
    }

    #[test]
    fn subtitle_aliases_keep_variant_and_language_priority() {
        let subs = ["pt-PT", "pob", "eng", "fre", "pt_BR"].map(|l| (String::new(), l.to_owned()));
        assert_eq!(pick_sub(&subs, "pt-BR"), Some(4));
        assert_eq!(pick_sub(&subs[..4], "pt-BR"), Some(1));
        assert_eq!(pick_sub(&subs, "pob"), Some(1));
        assert_eq!(pick_sub(&subs, "en,fre"), Some(2));
        assert_eq!(pick_sub(&subs, "fra"), Some(3));
        assert_eq!(pick_sub(&[("file".into(), "por".into())], "pt-BR"), Some(0));
        let mixed = ["pt-PT", "por-BR", "eng", "en"].map(|l| (String::new(), l.to_owned()));
        assert_eq!(pick_sub(&mixed, "pt-BR"), Some(1));
        assert_eq!(pick_sub(&mixed, "en"), Some(3));
    }

    #[test]
    fn subtitle_variants_respect_language_priority() {
        let subs = ["pt-PT", "pt_br", "pt-BR", "en-US"].map(|l| (String::new(), l.to_owned()));
        assert_eq!(pick_sub(&subs, "pt-BR"), Some(1));
        assert_eq!(pick_sub(&subs, "pt"), Some(0));
        assert_eq!(pick_sub(&subs, "pt-AO,en-US"), Some(0));
        assert_eq!(pick_sub(&subs, "en-US,pt-BR"), Some(3));
    }

    #[test]
    fn slang_picks_by_preference_order() {
        let s = |l: &str| (String::new(), l.to_string());
        let subs = [s("fre"), s("ENG"), s("pt-BR")];
        assert_eq!(pick_sub(&subs, "pt,eng"), Some(2));
        assert_eq!(pick_sub(&subs, "en,eng"), Some(1));
        assert_eq!(pick_sub(&subs, "de"), None);
    }

    #[test]
    fn ipc_path_per_platform_and_data_dir() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(ipc_path(os("/x/custom"), os("/d")), PathBuf::from("/x/custom"));
        if cfg!(windows) {
            assert_eq!(ipc_path(None, None), PathBuf::from(r"\\.\pipe\stremflix-rs-mpv"));
            assert_eq!(ipc_path(None, os(r"C:\a")), PathBuf::from(r"\\.\pipe\stremflix-rs-mpv-C_3a__5c_a"));
            for (a, b) in [(r"C:\a\data", r"D:\b\data"), (r"C:\a\data", r"C:\a_data"), (r"C:\my-app", r"C:\my_app")] {
                assert_ne!(ipc_path(None, os(a)), ipc_path(None, os(b)), "{a} vs {b}");
            }
        } else {
            assert_eq!(ipc_path(None, None), std::env::temp_dir().join("stremflix-rs-mpv.sock"));
            assert_eq!(ipc_path(None, os("/d/a")), PathBuf::from("/d/a/mpv.sock"));
        }
    }

    #[test]
    fn parses_cli_style_args() {
        let a = parse_args("--ao=null --no-audio-display --fs junk");
        assert_eq!(a, [("ao".into(), "null".into()), ("audio-display".into(), "no".into()), ("fs".into(), "yes".into())]);
        assert_eq!(parse_args(r#"--sub-font="Noto Sans" --title="a b""#), [("sub-font".into(), "Noto Sans".into()), ("title".into(), "a b".into())]);
        #[cfg(not(windows))]
        assert_eq!(parse_args("--title=Bob's --fs").len(), 2, "an unclosed quote keeps the other args");
        #[cfg(windows)]
        assert_eq!(parse_args(r"--log-file=C:\tmp\x.log"), [("log-file".into(), r"C:\tmp\x.log".into())]);
    }

    #[test]
    fn sub_style_clamps_and_roundtrips() {
        let s = SubStyle { scale: 9.0, color: 99, background: true, outline: 99, pos: -5.0 }.clamped();
        assert_eq!((s.scale, s.color, s.outline, s.pos), (3.0, SUB_COLORS.len() - 1, SUB_OUTLINES.len() - 1, 0.0));
        assert_eq!(SubStyle::decode("1,0,0,0.5,0.2").outline, 0);
        assert_eq!(SubStyle::decode("1,0,0,0.5,0.2").pos, 100.0);
        assert_eq!(SubStyle::decode(&s.encode()), s);
        assert_eq!(SubStyle::decode("1.5,1,0,0.5"), SubStyle { scale: 1.5, color: 1, ..Default::default() });
        // Stored before delays were kept per video: the look is read, the delays are not.
        let old = SubStyle::decode("1.2,2,1,-3.5,0.4,1,90");
        assert_eq!(old, SubStyle { scale: 1.2, color: 2, background: true, outline: 1, pos: 90.0 });
        assert!(old.props().iter().all(|(k, _)| !k.contains("delay")));
        assert_eq!(old.encode(), "1.2,2,1,0,0,1,90", "older versions read it too");
        let p = SubStyle { outline: 2, pos: 90.0, ..Default::default() }.props();
        assert_eq!((p[4].1.as_str(), p[5].1.as_str()), ("#0000FF", "90"));
        assert_eq!(SubStyle::decode("junk"), SubStyle::default());
        assert_eq!(SubStyle::decode("NaN,0,0,0").scale, 1.0);
    }

    #[test]
    fn subtitle_box_switches_both_border_style_and_background_alpha() {
        for (background, border, color) in [(true, "background-box", "#99000000"), (false, "outline-and-shadow", "#00000000")] {
            let props = SubStyle { background, ..Default::default() }.props();
            assert!(props.contains(&("sub-border-style", border.into())));
            assert!(props.contains(&("sub-back-color", color.into())));
        }
    }

    #[test]
    fn delays_clamp_and_roundtrip() {
        let d = Delays { sub: -500.0, audio: 0.30000000000000004 }.clamped();
        assert_eq!(d, Delays { sub: -60.0, audio: 0.3 });
        assert_eq!(d.props(), [("sub-delay", "-60.0".into()), ("audio-delay", "0.3".into())]);
        assert_eq!(Delays::decode(&d.encode()), Some(d));
        assert_eq!(Delays::decode("NaN,inf"), Some(Delays::default()));
        assert_eq!(Delays::decode("junk"), None);
    }

    #[test]
    fn subtitle_files_and_fonts_are_checked() {
        assert!(is_subtitle(Path::new("/a/Movie.EN.SRT")) && is_subtitle(Path::new("b.ass")));
        assert!(!is_subtitle(Path::new("/a/movie.mkv")) && !is_subtitle(Path::new("srt")));
        assert_eq!(valid_font("  Noto Sans ").as_deref(), Some("Noto Sans"));
        assert_eq!(valid_font("").as_deref(), Some(""));
        assert_eq!(valid_font("a\nb"), None);
        assert_eq!(valid_font(&"x".repeat(101)), None);
    }

    #[test]
    fn headers_to_mpv_options() {
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        let o = header_options(&[h("User-Agent", "Moz (KHTML, like Gecko)"), h("Referer", "https://a.example/"), h("Accept", "a, b"), h("X-Bad", r"c\")]);
        assert_eq!(o, [h("user-agent", "Moz (KHTML, like Gecko)"), h("http-header-fields", r"Referer: https://a.example/,Accept: a\, b")]);
        assert!(header_options(&[]).is_empty());
    }

    #[test]
    fn addon_user_agent_comes_after_default() {
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        let o = ua_and_headers("def".into(), &[h("User-Agent", "addon")]);
        assert_eq!(o, [h("user-agent", "def"), h("user-agent", "addon")]);
    }

    #[test]
    fn smart_subs_hide_while_the_audio_matches() {
        // Selected audio and subtitle languages, and whether the subtitles are forced ones.
        let t = |audio: &str, sub: &str, forced: bool| {
            parse_tracks(&format!(r#"[{{"id":1,"type":"audio","lang":"{audio}","selected":true}},{{"id":2,"type":"audio","lang":"en"}},{{"id":1,"type":"sub","lang":"{sub}","selected":true,"forced":{forced}}}]"#))
        };
        let s = SmartSubs::new(true);
        assert_eq!(s.update(&t("jpn", "en", false)), None, "only an unselected audio track matches");
        assert_eq!(s.update(&t("eng", "en", false)), Some(true));
        assert_eq!(s.update(&t("eng", "en", false)), None, "already hidden");
        assert_eq!(s.update(&t("jpn", "en", false)), Some(false), "back with the other audio");
        assert_eq!(s.update(&t("eng", "en", true)), None, "forced subtitles stay");
        assert_eq!(s.update(&t("eng", "en", false)), Some(true));
        s.picked();
        assert_eq!(s.update(&t("jpn", "en", false)), Some(false));
        assert_eq!(s.update(&t("eng", "en", false)), Some(true), "a pick with one audio language does not cover another");
        assert_eq!(s.update(&[]), Some(false), "no tracks");
        assert_eq!(s.update(&t("eng", "en", false)), Some(true));
        s.picked();
        assert_eq!(s.update(&t("eng", "en", false)), Some(false), "picked by hand");
        s.picked();
        assert_eq!(s.update(&t("jpn", "en", false)), None);
        assert_eq!(s.update(&t("eng", "en", false)), None, "later picks keep earlier ones");
        let opening = SmartSubs::new(true);
        opening.picked();
        assert_eq!(opening.update(&[]), None);
        assert_eq!(opening.update(&t("eng", "en", false)), None, "picked before the tracks are known");
        let mut forced_audio = t("eng", "en", false);
        forced_audio[0].forced = true;
        assert_eq!(SmartSubs::new(true).update(&forced_audio), Some(true), "only subtitles are exempt when forced");
        assert_eq!(SmartSubs::new(false).update(&t("eng", "en", false)), None, "setting off");
    }

    #[test]
    fn parses_track_list() {
        let t = parse_tracks(r#"[{"id":1,"type":"sub","title":"English","lang":"en","selected":true},{"id":2,"type":"audio"},{"type":"sub"}]"#);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].label.as_str(), t[0].lang.as_deref(), t[0].selected), ("English (en)", Some("en"), true));
        assert_eq!(t[1].label, "Track 2");
        assert!(parse_tracks("not json").is_empty());
    }
}
