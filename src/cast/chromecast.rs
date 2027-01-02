//! Google Cast v2: JSON messages in length-prefixed protobuf envelopes over TLS, driving the Default Media Receiver.
//! <https://developers.google.com/cast/docs/media/messages>

use super::relay::{Media, Relay};
use super::{Command, Control, Inbox, Phase, Report};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_rustls::rustls;

/// Google's Default Media Receiver, on every Cast device.
const APP: &str = "CC1AD845";
const SENDER: &str = "sender-0";
/// The device itself, as opposed to the app running on it.
const PLATFORM: &str = "receiver-0";
const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA: &str = "urn:x-cast:com.google.cast.media";
/// The protocol's own limit on a message.
const MAX_MESSAGE: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the receiver app may take to start, and the device to say anything at all.
const SILENCE: Duration = Duration::from_secs(20);
/// How long to wait for a starting receiver app in order to close it.
const APP_LATE: Duration = Duration::from_secs(5);

/// The text fields of a `CastMessage`; a binary payload (device authentication) is not used.
#[derive(Debug, Default, PartialEq)]
struct Message {
    source: String,
    destination: String,
    namespace: String,
    payload: String,
}

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn take_varint(b: &mut &[u8]) -> Result<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let (&x, rest) = b.split_first().context("truncated message")?;
        *b = rest;
        n |= u64::from(x & 0x7f) << shift;
        if x & 0x80 == 0 {
            return Ok(n);
        }
    }
    bail!("bad varint")
}

fn take<'a>(b: &mut &'a [u8], n: u64) -> Result<&'a [u8]> {
    let (head, rest) = usize::try_from(n).ok().and_then(|n| b.split_at_checked(n)).context("truncated message")?;
    *b = rest;
    Ok(head)
}

impl Message {
    /// Protobuf: protocol_version = 1 (CASTV2_1_0 is 0), source_id = 2, destination_id = 3, namespace = 4, payload_type = 5 (STRING is 0), payload_utf8 = 6.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![1 << 3, 0];
        let mut text = |field: u8, s: &str| {
            out.push(field << 3 | 2);
            put_varint(&mut out, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        };
        text(2, &self.source);
        text(3, &self.destination);
        text(4, &self.namespace);
        text(6, &self.payload);
        // payload_type, out of order as protobuf allows.
        out.extend_from_slice(&[5 << 3, 0]);
        out
    }

    fn decode(mut b: &[u8]) -> Result<Self> {
        let mut m = Self::default();
        while !b.is_empty() {
            let key = take_varint(&mut b)?;
            let data = match key & 7 {
                0 => { take_varint(&mut b)?; continue }
                1 => { take(&mut b, 8)?; continue }
                2 => { let n = take_varint(&mut b)?; take(&mut b, n)? }
                5 => { take(&mut b, 4)?; continue }
                _ => bail!("bad wire type"),
            };
            let text = || String::from_utf8_lossy(data).into_owned();
            match key >> 3 {
                2 => m.source = text(),
                3 => m.destination = text(),
                4 => m.namespace = text(),
                6 => m.payload = text(),
                _ => {}
            }
        }
        Ok(m)
    }

    async fn read(r: &mut (impl AsyncRead + Unpin)) -> Result<Self> {
        let n = r.read_u32().await? as usize;
        ensure!(n <= MAX_MESSAGE, "message too large");
        let mut b = vec![0; n];
        r.read_exact(&mut b).await?;
        Self::decode(&b)
    }
}

/// Cast devices present self-signed certificates, so there is nothing to check them against.
// shortcut: no Cast device authentication (Google's own challenge), so a device can pose as another. The picker keeps one at a
// new address apart from the one it knows, and the relay's links work for the picked device alone.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer, _: &[rustls::pki_types::CertificateDer], _: &rustls::pki_types::ServerName, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

async fn connect(addr: SocketAddr) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(addr).await?;
    let _ = tcp.set_nodelay(true);
    Ok(tokio_rustls::TlsConnector::from(Arc::new(config)).connect(addr.ip().into(), tcp).await?)
}

/// The receiver app started for this session.
struct App {
    session: String,
    /// Where its messages go.
    transport: String,
}

struct Driver<W> {
    out: W,
    relay: Relay,
    report: Report,
    request: u64,
    app: Option<App>,
    /// What is or will be playing; `None` before the first load.
    media: Option<Media>,
    /// Request id of the running LOAD; `None` until it was sent.
    load: Option<u64>,
    /// The device's id for `media` once it took it.
    playing: Option<i64>,
    /// `media` got to play. Until then the device can't take controls for it, so they are held.
    begun: bool,
    held: Vec<Control>,
}

/// What a message from the device means for the session.
enum Next {
    Go,
    /// Someone ended it: on the TV, or from another phone.
    Ended,
}

pub async fn run(addr: SocketAddr, relay: Relay, mut inbox: Inbox, report: Report) -> Result<()> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, connect(addr)).await.context("it doesn't answer")?.context("can't connect")?;
    let (mut read, out) = tokio::io::split(stream);
    let (tx, mut messages) = tokio::sync::mpsc::channel(16);
    // Its own task: reading a message in parts can't be cancelled by the `select!` below. Ends with this function.
    let mut reader = JoinSet::new();
    reader.spawn(async move {
        while let Ok(m) = Message::read(&mut read).await {
            if tx.send(m).await.is_err() {
                return;
            }
        }
    });
    let mut d = Driver { out, relay, report, request: 0, app: None, media: None, load: None, playing: None, begun: false, held: vec![] };
    let end = d.drive(&mut inbox, &mut messages).await;
    // Stopped while the app was starting: it can only be closed once it's known.
    if d.app.is_none() && matches!(end, Ok(Next::Go)) {
        d.media = None;
        let _ = tokio::time::timeout(APP_LATE, async {
            while d.app.is_none()
                && let Some(m) = messages.recv().await
            {
                d.message(m).await?;
            }
            anyhow::Ok(())
        })
        .await;
    }
    // Unless it was ended on the device, close the receiver app: a session the user stopped, or an item that won't play.
    if !matches!(end, Ok(Next::Ended))
        && let Some(app) = d.app.take()
    {
        let _ = d.request(PLATFORM, RECEIVER, json!({ "type": "STOP", "sessionId": app.session })).await;
        let _ = tokio::time::timeout(SEND_TIMEOUT, d.out.shutdown()).await;
    }
    end.map(|_| ())
}

impl<W: AsyncWrite + Unpin> Driver<W> {
    async fn send(&mut self, to: &str, namespace: &str, payload: Value) -> Result<()> {
        let m = Message { source: SENDER.into(), destination: to.into(), namespace: namespace.into(), payload: payload.to_string() }.encode();
        let mut frame = (m.len() as u32).to_be_bytes().to_vec();
        frame.extend(m);
        let write = async {
            self.out.write_all(&frame).await?;
            self.out.flush().await
        };
        // A device that stopped reading would hold the session, and with it the relay, also after casting was stopped.
        Ok(tokio::time::timeout(SEND_TIMEOUT, write).await.context("it stopped reading")??)
    }

    /// Sends `payload` with a new request id, and returns that.
    async fn request(&mut self, to: &str, namespace: &str, mut payload: Value) -> Result<u64> {
        self.request += 1;
        payload["requestId"] = self.request.into();
        self.send(to, namespace, payload).await?;
        Ok(self.request)
    }

    async fn drive(&mut self, inbox: &mut Inbox, messages: &mut tokio::sync::mpsc::Receiver<Message>) -> Result<Next> {
        self.send(PLATFORM, CONNECTION, json!({ "type": "CONNECT" })).await?;
        self.request(PLATFORM, RECEIVER, json!({ "type": "LAUNCH", "appId": APP })).await?;
        let started = Instant::now();
        let mut heard = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut ticks = 0u32;
        loop {
            tokio::select! {
                cmd = inbox.next() => match cmd {
                    Some(c) => self.command(c).await?,
                    None => return Ok(Next::Go),
                },
                m = messages.recv() => {
                    heard = Instant::now();
                    if let Next::Ended = self.message(m.context("the connection was lost")?).await? {
                        return Ok(Next::Ended);
                    }
                }
                _ = tick.tick() => {
                    ensure!(heard.elapsed() < SILENCE, "it stopped answering");
                    ensure!(self.app.is_some() || started.elapsed() < SILENCE, "its media player didn't start");
                    ticks += 1;
                    if ticks.is_multiple_of(5) {
                        self.send(PLATFORM, HEARTBEAT, json!({ "type": "PING" })).await?;
                        // Keeps up with the TV's own remote; only once the app runs, or it could be an earlier one's.
                        if self.app.is_some() {
                            self.request(PLATFORM, RECEIVER, json!({ "type": "GET_STATUS" })).await?;
                        }
                    }
                    if self.playing.is_some() {
                        self.media_request(json!({ "type": "GET_STATUS" })).await?;
                    }
                }
            }
        }
    }

    async fn command(&mut self, c: Command) -> Result<()> {
        match c {
            Command::Load(n, item) => {
                (self.report.load, self.load, self.playing, self.begun, self.held) = (n, None, None, false, vec![]);
                let (media, warning) = self.relay.host(item).await?;
                self.media = Some(media);
                if let Some(w) = warning {
                    self.report.warn(w);
                }
                self.load().await
            }
            Command::Control(c) => self.control(c).await,
        }
    }

    async fn control(&mut self, c: Control) -> Result<()> {
        if !self.begun && matches!(c, Control::Play | Control::Pause | Control::Seek(_)) {
            // The position to load it from, or to show until it is there.
            if let (Control::Seek(t), Some(m)) = (c, &mut self.media) {
                m.start = t;
            }
            if self.load.is_some() || !matches!(c, Control::Seek(_)) {
                self.held.push(c);
            }
            return Ok(());
        }
        match c {
            Control::Play => self.media_request(json!({ "type": "PLAY" })).await,
            Control::Pause => self.media_request(json!({ "type": "PAUSE" })).await,
            Control::Seek(t) => self.media_request(json!({ "type": "SEEK", "currentTime": t })).await,
            Control::Volume(v) => self.request(PLATFORM, RECEIVER, json!({ "type": "SET_VOLUME", "volume": { "level": v } })).await.map(|_| ()),
            Control::Mute(on) => self.request(PLATFORM, RECEIVER, json!({ "type": "SET_VOLUME", "volume": { "muted": on } })).await.map(|_| ()),
        }
    }

    /// Sends a message about the playing item; nothing while there is none.
    async fn media_request(&mut self, mut payload: Value) -> Result<()> {
        let (Some(app), Some(id)) = (&self.app, self.playing) else { return Ok(()) };
        let to = app.transport.clone();
        payload["mediaSessionId"] = id.into();
        self.request(&to, MEDIA, payload).await.map(|_| ())
    }

    /// Loads `media` once both it and the receiver app are there.
    async fn load(&mut self) -> Result<()> {
        let (Some(app), Some(m)) = (&self.app, &self.media) else { return Ok(()) };
        let to = app.transport.clone();
        let mut msg = json!({
            "type": "LOAD",
            "sessionId": app.session,
            "media": { "contentId": m.url, "contentType": m.mime, "streamType": "BUFFERED", "metadata": { "metadataType": 0, "title": m.title } },
            "autoplay": true,
            "currentTime": m.start,
        });
        if let Some(s) = &m.subs {
            let lang = if s.lang.is_empty() { "und" } else { &s.lang };
            msg["media"]["tracks"] = json!([{ "trackId": 1, "type": "TEXT", "subtype": "SUBTITLES", "trackContentId": s.vtt, "trackContentType": "text/vtt", "name": "Subtitles", "language": lang }]);
            msg["media"]["textTrackStyle"] = json!({ "backgroundColor": "#00000000", "foregroundColor": "#FFFFFFFF", "edgeType": "OUTLINE", "edgeColor": "#000000FF" });
            msg["activeTrackIds"] = json!([1]);
        }
        self.load = Some(self.request(&to, MEDIA, msg).await?);
        Ok(())
    }

    async fn message(&mut self, m: Message) -> Result<Next> {
        // Devices send other namespaces too, some with payloads that aren't JSON.
        let Ok(v) = serde_json::from_str::<Value>(&m.payload) else { return Ok(Next::Go) };
        let kind = v["type"].as_str().unwrap_or("");
        match (m.namespace.as_str(), kind) {
            (HEARTBEAT, "PING") => self.send(&m.source, HEARTBEAT, json!({ "type": "PONG" })).await?,
            (CONNECTION, "CLOSE") if m.source == PLATFORM || self.app.as_ref().is_some_and(|a| a.transport == m.source) => return Ok(Next::Ended),
            (RECEIVER, "RECEIVER_STATUS") => return self.receiver_status(&v["status"]).await,
            (RECEIVER, "LAUNCH_ERROR") => bail!("its media player didn't start ({})", crate::addon::sanitize_text(v["reason"].as_str().unwrap_or("no reason given"), 100)),
            (MEDIA, "MEDIA_STATUS") => {
                for s in v["status"].as_array().into_iter().flatten() {
                    if let Next::Ended = self.media_status(s, v["requestId"].as_u64())? {
                        return Ok(Next::Ended);
                    }
                }
                if self.begun {
                    for c in std::mem::take(&mut self.held) {
                        self.control(c).await?;
                    }
                }
            }
            (MEDIA, "LOAD_FAILED" | "INVALID_REQUEST" | "INVALID_PLAYER_STATE") if self.load.is_some() && v["requestId"].as_u64() == self.load => bail!(CANT_PLAY),
            _ => {}
        }
        Ok(Next::Go)
    }

    async fn receiver_status(&mut self, s: &Value) -> Result<Next> {
        self.report.sound(s["volume"]["level"].as_f64(), s["volume"]["muted"].as_bool());
        let apps = s["applications"].as_array().map_or(&[][..], |a| a);
        if let Some(app) = &self.app {
            // Another app, or the home screen, took over.
            return Ok(if apps.iter().any(|a| a["sessionId"] == app.session.as_str()) { Next::Go } else { Next::Ended });
        }
        let Some(a) = apps.iter().find(|a| a["appId"] == APP) else { return Ok(Next::Go) };
        let (Some(session), Some(transport)) = (a["sessionId"].as_str(), a["transportId"].as_str()) else { return Ok(Next::Go) };
        self.app = Some(App { session: session.into(), transport: transport.into() });
        self.send(transport, CONNECTION, json!({ "type": "CONNECT" })).await?;
        self.load().await?;
        Ok(Next::Go)
    }

    fn media_status(&mut self, s: &Value, request: Option<u64>) -> Result<Next> {
        let id = s["mediaSessionId"].as_i64();
        let (Some(media), Some(load)) = (&mut self.media, self.load) else { return Ok(Next::Go) };
        // The answer to a LOAD can start with the item it replaces, as interrupted.
        let replaced = s["idleReason"] == "INTERRUPTED";
        if self.playing.is_none() && !replaced && (request == Some(load) || s["media"]["contentId"] == media.url.as_str()) {
            self.playing = id;
        }
        // About the item before this one, or one from another sender.
        if id.is_none() || self.playing != id {
            return Ok(Next::Go);
        }
        let phase = match (s["playerState"].as_str(), s["idleReason"].as_str()) {
            (Some("PLAYING"), _) => Phase::Playing,
            (Some("PAUSED"), _) => Phase::Paused,
            (Some("IDLE"), Some("FINISHED")) => Phase::Finished,
            (Some("IDLE"), Some("ERROR")) => bail!(CANT_PLAY),
            (Some("IDLE"), Some(_)) => return Ok(Next::Ended),
            _ => Phase::Buffering,
        };
        let dur = s["media"]["duration"].as_f64().filter(|d| d.is_finite()).unwrap_or(0.0);
        let pos = s["currentTime"].as_f64().unwrap_or(0.0);
        // Until it plays the device reports 0, not where it will start.
        let pos = if phase == Phase::Buffering {
            pos.max(media.start)
        } else {
            media.start = 0.0;
            self.begun = true;
            pos
        };
        self.report.playback(phase, pos, dur);
        Ok(Next::Go)
    }
}

const CANT_PLAY: &str = "it can't play this file (its format, or this machine's firewall blocks the TV)";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_wire_format() {
        let m = Message { source: "s".into(), destination: "d".into(), namespace: "n".into(), payload: "{}".into() };
        // Tag bytes by hand from cast_channel.proto.
        assert_eq!(m.encode(), b"\x08\x00\x12\x01s\x1a\x01d\x22\x01n\x32\x02{}\x28\x00");
        assert_eq!(Message::decode(&m.encode()).unwrap(), m);
        let long = Message { payload: "x".repeat(300), ..Default::default() };
        assert_eq!(Message::decode(&long.encode()).unwrap(), long);
    }

    #[test]
    fn malformed_messages_are_errors() {
        for bad in [&b"\x12"[..], b"\x12\x05ab", b"\x12\xff\xff\xff\xff\xff\xff\xff\xff\xff\x7f", b"\x13", b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff"] {
            assert!(Message::decode(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Message::decode(b"\x3a\x02ab\x41\0\0\0\0\0\0\0\0").unwrap(), Message::default(), "unknown fields are skipped");
    }
}
