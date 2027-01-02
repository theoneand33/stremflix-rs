//! DLNA media renderers: SOAP calls to a device's UPnP AVTransport and RenderingControl services, whose state is polled.

use super::relay::{Media, Relay};
use super::{Command, Control, Inbox, Phase, Report};
use anyhow::{Context, Result, bail, ensure};
use std::fmt::Write;
use std::net::IpAddr;
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// Seeking by byte range, no transcoding, streaming transfer.
pub const FEATURES: &str = "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
/// Descriptions and SOAP replies are a few KB. Parsing takes memory and time that grow with the square of the size.
const MAX_BODY: usize = 64 * 1024;
const MAX_NODES: u32 = 10_000;
/// How long a device may take to start playing before the item counts as unplayable.
const START: Duration = Duration::from_secs(30);
/// Seconds before the end from which a stop counts as having finished: durations and positions are rough.
const END_SLACK: f64 = 5.0;
/// Failed polls in a row before the device counts as gone.
const MAX_MISSED: u32 = 5;
/// Tries at a seek: just after they start, many devices refuse it or accept and ignore it.
const SEEK_TRIES: u32 = 8;
/// How long a device may take to show the position of a seek it accepted.
const SEEK_LAND: Duration = Duration::from_secs(3);

/// A UPnP service: its type, version included, and where it takes calls.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    kind: String,
    url: Url,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Services {
    transport: Service,
    /// Volume; not every device has it.
    rendering: Option<Service>,
}

/// The client for devices on the LAN. Not through the proxy setting: the proxy couldn't reach them.
pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(8)).build()?)
}

pub async fn body(mut r: reqwest::Response) -> Result<String> {
    let mut b = Vec::new();
    while let Some(c) = r.chunk().await? {
        ensure!(b.len() + c.len() <= MAX_BODY, "reply too large");
        b.extend_from_slice(&c);
    }
    Ok(String::from_utf8_lossy(&b).into_owned())
}

fn child<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.children().find(|c| c.tag_name().name() == name)?.text().map(str::trim)
}

fn parse_xml(xml: &str) -> Option<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { nodes_limit: MAX_NODES, ..Default::default() }).ok()
}

/// Id, name and services in a renderer's description, read from `location`; `None` if it is not a renderer.
pub fn parse_description(xml: &str, location: &Url) -> Option<(String, String, Services)> {
    let doc = parse_xml(xml)?;
    let base = doc.descendants().find(|n| n.tag_name().name() == "URLBase").and_then(|n| Url::parse(n.text()?.trim()).ok()).unwrap_or_else(|| location.clone());
    let service = |name: &str| {
        doc.descendants().filter(|n| n.tag_name().name() == "service").find_map(|n| {
            let kind = child(n, "serviceType").filter(|k| k.contains(&format!(":service:{name}:")))?;
            let url = base.join(child(n, "controlURL")?).ok()?;
            // Calls go to the device itself, wherever its description points.
            (url.scheme() == "http" && url.host() == location.host()).then(|| (n, Service { kind: kind.into(), url }))
        })
    };
    let (node, transport) = service("AVTransport")?;
    // The renderer may sit inside another device, so its name is the one around the service.
    let device = node.ancestors().find(|n| n.tag_name().name() == "device")?;
    let name = child(device, "friendlyName").unwrap_or("DLNA device");
    let id = child(device, "UDN").unwrap_or(location.as_str());
    Some((id.into(), name.into(), Services { transport, rendering: service("RenderingControl").map(|(_, s)| s) }))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `H:MM:SS`.
fn fmt_clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Seconds of `H+:MM:SS[.F+]`; `None` for `NOT_IMPLEMENTED` and the like.
fn parse_clock(s: &str) -> Option<f64> {
    let p: Vec<f64> = s.trim().split(':').map(|p| p.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)).collect::<Option<_>>()?;
    let [h, m, s] = p[..] else { return None };
    Some(h * 3600.0 + m * 60.0 + s).filter(|t| t.is_finite())
}

/// DIDL-Lite metadata: many TVs refuse a bare URL.
fn metadata(m: &Media) -> String {
    let class = if m.mime.starts_with("audio/") { "object.item.audioItem.musicTrack" } else { "object.item.videoItem.movie" };
    let mut x = format!(
        r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:sec="http://www.sec.co.kr/"><item id="0" parentID="-1" restricted="1"><dc:title>{}</dc:title><upnp:class>{class}</upnp:class><res protocolInfo="http-get:*:{}:{FEATURES}">{}</res>"#,
        escape(&m.title),
        m.mime,
        escape(&m.url)
    );
    if let Some(s) = &m.subs {
        // The `sec` element is Samsung's; others read the second `res`.
        let url = escape(&s.srt);
        let _ = write!(x, r#"<sec:CaptionInfoEx sec:type="srt">{url}</sec:CaptionInfoEx><res protocolInfo="http-get:*:text/srt:*">{url}</res>"#);
    }
    x + "</item></DIDL-Lite>"
}

/// The text of element `name` in a SOAP reply.
fn field(xml: &str, name: &str) -> Option<String> {
    let doc = parse_xml(xml)?;
    doc.descendants().find(|n| n.tag_name().name() == name)?.text().map(String::from)
}

struct Driver {
    http: reqwest::Client,
    services: Services,
    relay: Relay,
    report: Report,
    /// When the current item was asked to play; `None` while nothing is loaded.
    since: Option<Instant>,
    /// It has played, so a stop from now on is its end.
    played: bool,
    /// Position at the last poll, and when that was.
    pos: f64,
    seen: Instant,
    dur: f64,
    /// Where to go, until the device is there.
    seek: Option<Seek>,
    /// Pause as soon as it plays: asked for while it was loading, when devices refuse it.
    pause: bool,
}

struct Seek {
    to: f64,
    tries: u32,
    /// Where the device was, and when, before it accepted.
    taken: Option<(f64, Instant)>,
}

/// Whether a device at `p` followed a seek to `to`, or just played on from `from` for the `secs` since. It may be off by a keyframe.
fn landed(p: f64, from: f64, to: f64, secs: f64) -> bool {
    let off = |start: f64| (start - p).max(p - start - secs).max(0.0);
    off(to) <= off(from)
}

enum Next {
    Go,
    /// Stopped on the device.
    Ended,
}

pub async fn run(services: Services, relay: Relay, mut inbox: Inbox, report: Report) -> Result<()> {
    let mut d = Driver { http: client()?, services, relay, report, since: None, played: false, pos: 0.0, seen: Instant::now(), dur: 0.0, seek: None, pause: false };
    let end = d.drive(&mut inbox).await;
    if !matches!(end, Ok(Next::Ended)) {
        let _ = d.transport("Stop", &[]).await;
    }
    end.map(|_| ())
}

impl Driver {
    async fn drive(&mut self, inbox: &mut Inbox) -> Result<Next> {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut missed, mut ticks) = (0, 0u32);
        loop {
            tokio::select! {
                cmd = inbox.next() => match cmd {
                    Some(Command::Load(n, item)) => {
                        self.report.load = n;
                        let (media, warning) = self.relay.host(item).await?;
                        if let Some(w) = warning {
                            self.report.warn(w);
                        }
                        self.load(&media).await?;
                    }
                    Some(Command::Control(c)) => if let Err(e) = self.control(c).await {
                        self.report.warn(format!("the TV refused: {e:#}"));
                    },
                    None => return Ok(Next::Go),
                },
                _ = tick.tick() => {
                    // Now and then, to keep up with the TV's own remote.
                    if ticks.is_multiple_of(5) {
                        self.read_sound().await;
                    }
                    ticks += 1;
                    if self.since.is_none() {
                        continue;
                    }
                    match self.poll().await {
                        Ok((state, status, pos, dur)) => {
                            missed = 0;
                            if let Next::Ended = self.state(&state, &status, pos, dur).await? {
                                return Ok(Next::Ended);
                            }
                        }
                        Err(e) => {
                            missed += 1;
                            if missed >= MAX_MISSED {
                                return Err(e.context("the connection was lost"));
                            }
                        }
                    }
                }
            }
        }
    }

    async fn call(&self, s: &Service, action: &str, args: &[(&str, &str)]) -> Result<String> {
        let args: String = args.iter().map(|(k, v)| format!("<{k}>{}</{k}>", escape(v))).collect();
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="{}"><InstanceID>0</InstanceID>{args}</u:{action}></s:Body></s:Envelope>"#,
            escape(&s.kind)
        );
        let r = self.http.post(s.url.clone()).header("Content-Type", r#"text/xml; charset="utf-8""#).header("SOAPACTION", format!("\"{}#{action}\"", s.kind)).body(envelope).send().await?;
        let status = r.status();
        let xml = body(r).await?;
        if !status.is_success() {
            let code = field(&xml, "errorCode").unwrap_or_else(|| status.as_u16().to_string());
            bail!("{} (error {})", crate::addon::sanitize_text(&field(&xml, "errorDescription").unwrap_or_else(|| action.into()), 100), crate::addon::sanitize_text(&code, 10));
        }
        Ok(xml)
    }

    async fn transport(&self, action: &str, args: &[(&str, &str)]) -> Result<String> {
        self.call(&self.services.transport, action, args).await
    }

    async fn read_sound(&self) {
        let Some(s) = &self.services.rendering else { return };
        let get = async |action, name| field(&self.call(s, action, &[("Channel", "Master")]).await.ok()?, name);
        let volume = get("GetVolume", "CurrentVolume").await.and_then(|v| v.parse::<f64>().ok()).map(|v| v / 100.0);
        let muted = get("GetMute", "CurrentMute").await.map(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        self.report.sound(volume, muted);
    }

    async fn load(&mut self, m: &Media) -> Result<()> {
        if self.since.take().is_some() {
            // Some devices only take a new item while stopped; the others don't mind.
            let _ = self.transport("Stop", &[]).await;
        }
        (self.played, self.pos, self.seen, self.dur, self.pause) = (false, 0.0, Instant::now(), m.dur, false);
        self.seek = (m.start > 0.0).then_some(Seek { to: m.start, tries: 0, taken: None });
        self.transport("SetAVTransportURI", &[("CurrentURI", &m.url), ("CurrentURIMetaData", &metadata(m))]).await.context("it can't play this file")?;
        // Devices refuse Play for a moment while they look at the file.
        let mut tries = 0;
        while let Err(e) = self.transport("Play", &[("Speed", "1")]).await {
            tries += 1;
            if tries == 4 {
                return Err(e.context("it can't play this file"));
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        self.since = Some(Instant::now());
        Ok(())
    }

    async fn control(&mut self, c: Control) -> Result<()> {
        let volume = |action: &'static str, name: &'static str, v: String| {
            let this = &*self;
            async move {
                let s = this.services.rendering.as_ref().context("no volume control")?;
                this.call(s, action, &[("Channel", "Master"), (name, &v)]).await
            }
        };
        match c {
            Control::Play | Control::Pause if !self.played => {
                self.pause = c == Control::Pause;
                return Ok(());
            }
            Control::Play => self.transport("Play", &[("Speed", "1")]).await?,
            Control::Pause => self.transport("Pause", &[]).await?,
            Control::Volume(v) => volume("SetVolume", "DesiredVolume", format!("{:.0}", v * 100.0)).await?,
            Control::Mute(on) => volume("SetMute", "DesiredMute", (on as u8).to_string()).await?,
            Control::Seek(t) => {
                self.seek = Some(Seek { to: t, tries: 0, taken: None });
                self.try_seek().await;
                return Ok(());
            }
        };
        Ok(())
    }

    /// Sends the wanted seek to the device, until it was tried enough.
    async fn try_seek(&mut self) {
        let Some(s) = &mut self.seek else { return };
        s.tries += 1;
        let (to, last) = (s.to, s.tries >= SEEK_TRIES);
        match self.transport("Seek", &[("Unit", "REL_TIME"), ("Target", &fmt_clock(to))]).await {
            Ok(_) => self.seek.as_mut().unwrap().taken = Some((self.pos, self.seen)),
            Err(e) if last => {
                self.report.warn(format!("the TV can't seek in this video: {e:#}"));
                self.seek = None;
            }
            Err(_) => {}
        }
    }

    /// Takes the position the device plays or is paused at, and has it seek again if it isn't going where it should.
    async fn moved(&mut self, playing: bool, pos: Option<f64>) {
        if let Some(s) = &self.seek {
            match (s.taken, pos) {
                (Some((from, at)), Some(p)) if !landed(p, from, s.to, at.elapsed().as_secs_f64()) => {
                    // Some only report the new position once they play again.
                    if playing && at.elapsed() >= SEEK_LAND {
                        if s.tries < SEEK_TRIES {
                            self.try_seek().await;
                        } else {
                            self.report.warn("the TV can't seek in this video".into());
                            self.seek = None;
                        }
                    }
                }
                (Some(_), _) => (self.pos, self.seek) = (s.to, None),
                (None, _) => self.try_seek().await,
            }
        }
        self.pos = pos.unwrap_or(self.pos);
        self.seen = Instant::now();
    }

    /// Not the device's position while it has yet to go to the wanted one: that would be saved as the resume point.
    fn at(&self) -> f64 {
        self.seek.as_ref().map_or(self.pos, |s| s.to)
    }

    /// Transport state and status, position and duration.
    async fn poll(&self) -> Result<(String, String, Option<f64>, Option<f64>)> {
        let info = self.transport("GetTransportInfo", &[]).await?;
        let at = self.transport("GetPositionInfo", &[]).await?;
        let clock = |name| field(&at, name).and_then(|s| parse_clock(&s));
        Ok((field(&info, "CurrentTransportState").unwrap_or_default(), field(&info, "CurrentTransportStatus").unwrap_or_default(), clock("RelTime"), clock("TrackDuration")))
    }

    async fn state(&mut self, state: &str, status: &str, pos: Option<f64>, dur: Option<f64>) -> Result<Next> {
        let phase = match state {
            "PLAYING" => Phase::Playing,
            "PAUSED_PLAYBACK" => Phase::Paused,
            "STOPPED" | "NO_MEDIA_PRESENT" => {
                ensure!(status != "ERROR_OCCURRED", "it can't play this file");
                if !self.played {
                    ensure!(self.since.is_none_or(|t| t.elapsed() < START), "it can't play this file");
                    return Ok(Next::Go);
                }
                // A stop is all it says at the end, too: tell that by where it must have got to since the last poll.
                if self.dur > 0.0 && self.at() + self.seen.elapsed().as_secs_f64() >= self.dur - END_SLACK {
                    self.since = None;
                    self.report.playback(Phase::Finished, self.dur, self.dur);
                    return Ok(Next::Go);
                }
                return Ok(Next::Ended);
            }
            _ => Phase::Buffering,
        };
        if matches!(phase, Phase::Playing | Phase::Paused) {
            self.played = true;
            self.moved(phase == Phase::Playing, pos).await;
            if std::mem::take(&mut self.pause)
                && let Err(e) = self.control(Control::Pause).await
            {
                self.report.warn(format!("the TV refused: {e:#}"));
            }
        }
        self.dur = dur.filter(|d| *d > 0.0).unwrap_or(self.dur);
        self.report.playback(phase, self.at(), self.dur);
        Ok(Next::Go)
    }
}

/// Whether the description a device points to is on that device: the reply is unauthenticated, so it must not send us elsewhere.
pub fn own_location(location: &str, from: IpAddr) -> Option<Url> {
    let url = Url::parse(location).ok().filter(|u| u.scheme() == "http")?;
    let host = match url.host()? {
        url::Host::Ipv4(ip) => IpAddr::V4(ip),
        url::Host::Ipv6(ip) => IpAddr::V6(ip),
        url::Host::Domain(_) => return None,
    };
    (host == from).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::relay::SubUrls;

    const TV: &str = r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>
        <deviceType>urn:schemas-upnp-org:device:Basic:1</deviceType><friendlyName>Box</friendlyName><UDN>uuid:box</UDN>
        <deviceList><device><friendlyName> Living &amp; Room </friendlyName><UDN>uuid:tv</UDN><serviceList>
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:AVTransport:2</serviceType><controlURL>av/ctl</controlURL></service>
        </serviceList></device></deviceList></device></root>"#;

    #[test]
    fn reads_a_nested_renderer() {
        let at = Url::parse("http://10.0.0.5:80/dmr/desc.xml").unwrap();
        let (id, name, s) = parse_description(TV, &at).unwrap();
        assert_eq!((id.as_str(), name.as_str()), ("uuid:tv", "Living & Room"));
        assert_eq!((s.transport.url.as_str(), s.transport.kind.as_str()), ("http://10.0.0.5/dmr/av/ctl", "urn:schemas-upnp-org:service:AVTransport:2"));
        assert_eq!(s.rendering.unwrap().url.as_str(), "http://10.0.0.5/rc");
    }

    #[test]
    fn refuses_descriptions_that_point_elsewhere() {
        let at = Url::parse("http://10.0.0.5/desc.xml").unwrap();
        for bad in ["", "<root/>", "<a", &TV.replace("av/ctl", "http://10.0.0.6/ctl"), &TV.replace("av/ctl", "file:///etc/passwd")] {
            assert!(parse_description(bad, &at).is_none(), "{bad}");
        }
        let from = "10.0.0.5".parse().unwrap();
        assert!(own_location("http://10.0.0.5:8080/d.xml", from).is_some());
        for bad in ["http://10.0.0.6/d.xml", "https://10.0.0.5/", "http://router.lan/", "junk"] {
            assert!(own_location(bad, from).is_none(), "{bad}");
        }
    }

    #[test]
    fn tells_a_seek_that_was_ignored() {
        // From 0 to 15, 3 s ago.
        for (p, ok) in [(15.0, true), (18.0, true), (10.0, true), (0.0, false), (3.0, false), (4.0, false)] {
            assert_eq!(landed(p, 0.0, 15.0, 3.0), ok, "{p}");
        }
        assert!(landed(110.0, 100.0, 110.0, 6.0), "it buffered at the new position");
        assert!(landed(31.0, 100.0, 30.0, 1.0) && !landed(101.0, 100.0, 30.0, 1.0), "backwards");
    }

    #[test]
    fn clocks() {
        assert_eq!(fmt_clock(3725.9), "1:02:05");
        assert_eq!(parse_clock("01:02:05.5"), Some(3725.5));
        for bad in ["NOT_IMPLEMENTED", "", "1:2", "0:-1:0", "0:0:inf"] {
            assert_eq!(parse_clock(bad), None, "{bad}");
        }
    }

    #[test]
    fn metadata_is_well_formed_whatever_the_title() {
        let subs = Some(SubUrls { vtt: "v".into(), srt: "http://h/s?a=1&b=2".into(), lang: "en".into() });
        let x = metadata(&Media { url: "http://h/v.mp4".into(), mime: "video/mp4", title: "<Tom> & \"Jerry\"".into(), start: 0.0, dur: 0.0, subs });
        assert_eq!(field(&x, "title").as_deref(), Some("<Tom> & \"Jerry\""));
        assert_eq!(field(&x, "CaptionInfoEx").as_deref(), Some("http://h/s?a=1&b=2"));
    }
}
