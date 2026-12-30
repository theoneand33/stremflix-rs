//! Casting to a TV: finds Chromecast and DLNA devices on the local network and plays one item at a time on one of them.
//! The device downloads the media itself, from this app's LAN [`relay`]; nothing is transcoded.

use anyhow::{Context, Result};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use url::Url;

mod chromecast;
mod discovery;
mod dlna;
mod relay;
mod subs;

pub use discovery::{discover, renderer};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Chromecast,
    Dlna(dlna::Services),
}

/// A TV or streaming stick found on the local network.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Stable per device and protocol.
    pub id: String,
    pub name: String,
    pub addr: SocketAddr,
    pub kind: Kind,
}

impl Device {
    /// Name and protocol: one TV often answers to both.
    pub fn label(&self) -> String {
        format!("{} · {}", self.name, match self.kind { Kind::Chromecast => "Chromecast", Kind::Dlna(_) => "DLNA" })
    }
}

/// Containers as (part of mpv's `file-format`, MIME type, file extension).
const FORMATS: [(&str, &str, &str); 12] = [
    ("mp4", "video/mp4", "mp4"),
    ("webm", "video/webm", "webm"),
    ("mkv", "video/x-matroska", "mkv"),
    ("matroska", "video/x-matroska", "mkv"),
    ("mpegts", "video/mp2t", "ts"),
    ("avi", "video/x-msvideo", "avi"),
    ("mp3", "audio/mpeg", "mp3"),
    ("aac", "audio/aac", "aac"),
    ("flac", "audio/flac", "flac"),
    ("ogg", "application/ogg", "ogg"),
    ("wav", "audio/wav", "wav"),
    ("hls", "application/vnd.apple.mpegurl", "m3u8"),
];

/// An external subtitle file for an [`Item`]: a URL or path to SRT or WebVTT.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitle {
    pub source: String,
    pub lang: String,
    /// Seconds; positive shows subtitles later.
    pub delay: f64,
}

/// Something to play on a device.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// http(s) URL (loopback too) or local path.
    source: String,
    headers: Vec<(String, String)>,
    mime: &'static str,
    ext: &'static str,
    title: String,
    pub start: f64,
    /// Seconds, 0 if unknown; for devices that don't tell.
    pub dur: f64,
    pub subtitle: Option<Subtitle>,
}

impl Item {
    /// `format` is mpv's `file-format` for `source`; `headers` are what `source` needs to be fetched.
    /// The error tells the viewer why this can't be cast.
    pub fn new(source: &str, format: &str, headers: Vec<(String, String)>, title: &str) -> Result<Self, &'static str> {
        if crate::addon::is_youtube(source) {
            return Err("YouTube videos can't be cast from here");
        }
        if format.contains("dash") {
            return Err("DASH streams can't be cast");
        }
        // An unknown container is offered as MP4: the device looks at the bytes, or refuses it.
        let &(_, mime, ext) = FORMATS.iter().find(|(f, ..)| format.contains(f)).unwrap_or(&FORMATS[0]);
        let item = Self { source: source.into(), headers, mime, ext, title: title.into(), start: 0.0, dur: 0.0, subtitle: None };
        if item.is_playlist() && (crate::addon::safe_http_url(source).is_none() || is_loopback(source)) {
            return Err("This HLS playlist can't be cast: the TV can't open it from this computer");
        }
        // The device opens a playlist's segments by itself, so nothing here can add headers or a proxy to them.
        if item.is_playlist() && (!item.headers.is_empty() || crate::addon::proxy().is_some()) {
            return Err("This HLS stream can't be cast: the TV would have to open it without your proxy or the headers it needs");
        }
        Ok(item)
    }

    fn is_playlist(&self) -> bool {
        self.ext == "m3u8"
    }
}

fn is_loopback(source: &str) -> bool {
    Url::parse(source).is_ok_and(|u| match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Play,
    Pause,
    /// Seconds from the start.
    Seek(f64),
    /// 0 to 1.
    Volume(f64),
    Mute(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Connecting, loading or waiting for data.
    Buffering,
    Playing,
    Paused,
    /// Played to the end.
    Finished,
    /// The session is over: with the reason it failed, or `None` when it was ended on the device.
    Closed(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// Not to play on by itself; while buffering, what it will do after that.
    pub paused: bool,
    /// Seconds; `dur` is 0 until known.
    pub pos: f64,
    pub dur: f64,
    /// 0 to 1; `None` until the device tells.
    pub volume: Option<f64>,
    pub muted: bool,
}

/// Longest position or duration to believe a device, in seconds.
const MAX_TIME: f64 = 1e6;
/// How long after a control the device's reports about what it changed are ignored: they may be from before it.
const SETTLE: Duration = Duration::from_secs(1);

struct State {
    status: Status,
    /// When `status.pos` was true.
    at: Instant,
    /// Number of loads asked for, so late news about an earlier item is not taken for the current one.
    load: u64,
    item: Option<Item>,
    /// When playback (pause, seek) and sound (volume, mute) were last changed from here.
    playback_sent: Option<Instant>,
    sound_sent: Option<Instant>,
    warning: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    wake: Box<dyn Fn() + Send + Sync>,
}

enum Command {
    Load(u64, Item),
    Control(Control),
}

/// Plays items on one device until dropped or [`stop`](Self::stop)ped, which also stops the device.
pub struct Session {
    pub device: Device,
    tx: UnboundedSender<Command>,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Session {
    /// Call inside a tokio runtime. `wake` runs whenever [`status`](Self::status) has news.
    pub fn start(device: Device, wake: Box<dyn Fn() + Send + Sync>) -> Self {
        let status = Status { phase: Phase::Buffering, paused: false, pos: 0.0, dur: 0.0, volume: None, muted: false };
        let shared = Arc::new(Shared { state: Mutex::new(State { status, at: Instant::now(), load: 0, item: None, playback_sent: None, sound_sent: None, warning: None }), wake });
        let (tx, rx) = unbounded_channel();
        let task = tokio::spawn(run(device.clone(), Inbox { rx, held: None }, Report { shared: shared.clone(), load: 0 }));
        Self { device, tx, shared, task }
    }

    /// Play `item`, replacing the current one.
    pub fn load(&self, item: Item) {
        let mut s = self.shared.state.lock().unwrap();
        s.load += 1;
        s.at = Instant::now();
        s.playback_sent = None;
        (s.status.pos, s.status.dur, s.status.paused) = (item.start, item.dur, false);
        if !matches!(s.status.phase, Phase::Closed(_)) {
            s.status.phase = Phase::Buffering;
        }
        s.item = Some(item.clone());
        let _ = self.tx.send(Command::Load(s.load, item));
    }

    /// The new state shows in [`status`](Self::status) at once, before the device confirms it.
    pub fn send(&self, c: Control) {
        let mut s = self.shared.state.lock().unwrap();
        // The device forgets an item once it ends, so playing on means loading it again.
        if s.status.phase == Phase::Finished
            && let Some(start) = match c { Control::Play => Some(0.0), Control::Seek(t) => Some(t), _ => None }
            && let Some(item) = s.item.clone()
        {
            drop(s);
            return self.load(Item { start, ..item });
        }
        s.status.pos = s.pos();
        s.at = Instant::now();
        *(if matches!(c, Control::Volume(_) | Control::Mute(_)) { &mut s.sound_sent } else { &mut s.playback_sent }) = Some(Instant::now());
        match c {
            Control::Play | Control::Pause => {
                s.status.paused = c == Control::Pause;
                if matches!(s.status.phase, Phase::Playing | Phase::Paused) {
                    s.status.phase = if s.status.paused { Phase::Paused } else { Phase::Playing };
                }
            }
            Control::Seek(t) => s.status.pos = t,
            Control::Volume(v) => s.status.volume = Some(v),
            Control::Mute(on) => s.status.muted = on,
        }
        let _ = self.tx.send(Command::Control(c));
    }

    pub fn status(&self) -> Status {
        let s = self.shared.state.lock().unwrap();
        Status { pos: s.pos(), ..s.status.clone() }
    }

    /// Something that went wrong without ending the session, once.
    pub fn take_warning(&self) -> Option<String> {
        self.shared.state.lock().unwrap().warning.take()
    }

    /// Stops playback on the device and waits until it was told so.
    pub async fn stop(self) {
        drop(self.tx);
        let _ = self.task.await;
    }
}

fn settling(sent: Option<Instant>) -> bool {
    sent.is_some_and(|t| t.elapsed() < SETTLE)
}

impl State {
    /// Devices report the position now and then; it runs on in between.
    fn pos(&self) -> f64 {
        let s = &self.status;
        let ahead = if s.phase == Phase::Playing { self.at.elapsed().as_secs_f64() } else { 0.0 };
        if s.dur > 0.0 { (s.pos + ahead).min(s.dur) } else { s.pos + ahead }
    }
}

/// Commands for a driver.
struct Inbox {
    rx: UnboundedReceiver<Command>,
    held: Option<Command>,
}

impl Inbox {
    /// The next command; `None` once the session was dropped. A drag sends many volumes and seeks: only the last of a run counts.
    /// Cancel safe.
    async fn next(&mut self) -> Option<Command> {
        use Command::Control as C;
        let mut cmd = match self.held.take() {
            Some(c) => c,
            None => self.rx.recv().await?,
        };
        while let Ok(next) = self.rx.try_recv() {
            match (&cmd, &next) {
                (C(Control::Volume(_)), C(Control::Volume(_))) | (C(Control::Seek(_)), C(Control::Seek(_))) => cmd = next,
                _ => {
                    self.held = Some(next);
                    break;
                }
            }
        }
        Some(cmd)
    }
}

/// How a driver tells the session what the device does.
struct Report {
    shared: Arc<Shared>,
    /// The load this driver is working on.
    load: u64,
}

impl Report {
    /// Playback news; dropped when it is about an item that was replaced meanwhile. `dur` 0 keeps the known one.
    fn playback(&self, phase: Phase, pos: f64, dur: f64) {
        let sane = |t: f64| if (0.0..=MAX_TIME).contains(&t) { t } else { 0.0 };
        let (pos, dur) = (sane(pos), sane(dur));
        let mut s = self.shared.state.lock().unwrap();
        if s.load != self.load {
            return;
        }
        if dur > 0.0 {
            s.status.dur = dur;
        }
        if phase != Phase::Finished && settling(s.playback_sent) {
            return;
        }
        s.at = Instant::now();
        // Devices tend to report 0 once they are done.
        s.status.pos = if phase == Phase::Finished { s.status.dur } else { pos };
        match phase {
            Phase::Paused | Phase::Finished => s.status.paused = true,
            Phase::Playing => s.status.paused = false,
            Phase::Buffering | Phase::Closed(_) => {}
        }
        s.status.phase = phase;
        drop(s);
        (self.shared.wake)();
    }

    fn sound(&self, volume: Option<f64>, muted: Option<bool>) {
        let mut s = self.shared.state.lock().unwrap();
        if settling(s.sound_sent) {
            return;
        }
        if let Some(v) = volume.filter(|v| v.is_finite()) {
            s.status.volume = Some(v.clamp(0.0, 1.0));
        }
        s.status.muted = muted.unwrap_or(s.status.muted);
        drop(s);
        (self.shared.wake)();
    }

    fn warn(&self, why: String) {
        self.shared.state.lock().unwrap().warning = Some(why);
        (self.shared.wake)();
    }

    fn closed(&self, why: Option<String>) {
        let mut s = self.shared.state.lock().unwrap();
        s.status.pos = s.pos();
        s.status.phase = Phase::Closed(why);
        drop(s);
        (self.shared.wake)();
    }
}

async fn run(device: Device, inbox: Inbox, report: Report) {
    let shared = report.shared.clone();
    let end = async {
        let relay = relay::Relay::start(local_ip(device.addr)?).await?;
        match device.kind {
            Kind::Chromecast => chromecast::run(device.addr, relay, inbox, report).await,
            Kind::Dlna(services) => dlna::run(services, relay, inbox, report).await,
        }
    };
    let why = end.await.err().map(|e| format!("{}: {e:#}", device.name));
    Report { shared, load: 0 }.closed(why);
}

/// This machine's address on the way to `device`, which is where the device can reach back to.
fn local_ip(device: SocketAddr) -> Result<IpAddr> {
    let any: SocketAddr = if device.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
    // Connecting a UDP socket sends nothing; it only picks the route.
    let s = std::net::UdpSocket::bind(any)?;
    s.connect(device).context("no route to the device")?;
    Ok(s.local_addr()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(source: &str, format: &str) -> Result<Item, &'static str> {
        Item::new(source, format, vec![], "T")
    }

    #[test]
    fn containers_from_mpv_formats() {
        let mime = |f| item("/v/a", f).unwrap().mime;
        assert_eq!(mime("mov,mp4,m4a,3gp,3g2,mj2"), "video/mp4");
        assert_eq!(mime("mkv"), "video/x-matroska");
        assert_eq!(mime("matroska,webm"), "video/webm", "ffmpeg's name for both");
        let aac = item("/music/recording.aac", "aac").unwrap();
        assert_eq!((aac.mime, aac.ext), ("audio/aac", "aac"));
        assert_eq!(mime("something new"), "video/mp4");
    }

    #[test]
    fn refuses_what_a_tv_cannot_open() {
        assert!(item("https://www.youtube.com/watch?v=dQw4w9WgXcQ", "mp4").is_err());
        assert!(item("https://a.example/v.mpd", "dash").is_err());
        assert!(item("https://a.example/v.m3u8", "hls").is_ok());
        assert!(item("http://127.0.0.1:7070/v.m3u8", "hls").is_err(), "segments on this machine's loopback");
        assert!(item("/v/a.m3u8", "hls").is_err(), "a path on this machine");
        let headers = vec![("Referer".to_string(), "https://a.example".to_string())];
        assert!(Item::new("https://a.example/v.m3u8", "hls", headers.clone(), "T").is_err());
        assert!(Item::new("https://a.example/v.mp4", "mp4", headers, "T").is_ok(), "the relay sends them");
    }

    #[tokio::test]
    async fn inbox_keeps_the_last_of_a_run() {
        let (tx, rx) = unbounded_channel();
        let mut inbox = Inbox { rx, held: None };
        for c in [Control::Volume(0.1), Control::Volume(0.2), Control::Pause, Control::Seek(1.0), Control::Seek(2.0)] {
            let _ = tx.send(Command::Control(c));
        }
        drop(tx);
        let mut got = vec![];
        while let Some(Command::Control(c)) = inbox.next().await {
            got.push(c);
        }
        assert_eq!(got, [Control::Volume(0.2), Control::Pause, Control::Seek(2.0)]);
    }
}
