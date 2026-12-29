//! Casting against fake devices on loopback, and those fakes on the real network for trying the app by hand.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;
use stremflix_rs::cast::{self, Control, Device, Item, Kind, Phase, Session, Status, Subtitle};

mod fakes;
use fakes::{Shared, tv};

const LOCAL: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

async fn chromecast(tv: &Shared) -> Device {
    Device { id: "c".into(), name: "Fake".into(), addr: fakes::chromecast(LOCAL, tv.clone()).await, kind: Kind::Chromecast }
}

async fn renderer(tv: &Shared) -> Device {
    let at = fakes::renderer(LOCAL, "Fake", tv.clone()).await;
    cast::renderer(at.parse().unwrap()).await.unwrap()
}

/// A video and SRT subtitles on disk.
fn files() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (video, subs) = (dir.path().join("a b.mp4"), dir.path().join("a b.srt"));
    std::fs::write(&video, b"0123456789").unwrap();
    std::fs::write(&subs, "1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap();
    (dir, video, subs)
}

fn item(video: &std::path::Path) -> Item {
    Item::new(video.to_str().unwrap(), "mov,mp4", vec![], "Tom & Jerry <1>").unwrap()
}

/// Waits for the session to report what `ok` looks for.
async fn until(s: &Session, what: &str, ok: impl Fn(&Status) -> bool) -> Status {
    for _ in 0..400 {
        let st = s.status();
        if ok(&st) {
            return st;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never {what}: {:?}", s.status());
}

async fn wait(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..400 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never {what}");
}

fn start(d: Device) -> Session {
    Session::start(d, Box::new(|| {}))
}

async fn plays_and_obeys(device: Device, tv: Shared) {
    let (_dir, video, subs) = files();
    let s = start(device);
    let mut first = item(&video);
    first.start = 30.0;
    first.subtitle = Some(Subtitle { source: subs.to_string_lossy().into(), lang: "en".into(), delay: 0.0 });
    s.load(first);
    assert_eq!(s.status().pos, 30.0, "the resume point holds until the device plays");
    let st = until(&s, "playing", |st| st.phase == Phase::Playing && st.dur > 0.0).await;
    assert!(st.pos >= 30.0 && st.pos < 35.0 && st.dur == 120.0, "{st:?}");
    assert_eq!(st.volume, Some(0.4), "the device's own volume");
    {
        let t = tv.lock().unwrap();
        assert_eq!(t.mime, "video/mp4");
        assert_eq!(t.fetched, Some((206, b"0123".to_vec())), "the relay serves ranges of a local file");
        assert!(t.subs_text.contains("Hi"), "{:?}", t.subs_text);
    }
    s.send(Control::Pause);
    assert_eq!(s.status().phase, Phase::Paused, "shown at once");
    wait("paused", || tv.lock().unwrap().state == "PAUSED").await;
    s.send(Control::Seek(60.0));
    wait("sought", || tv.lock().unwrap().pos() == 60.0).await;
    s.send(Control::Volume(0.75));
    s.send(Control::Mute(true));
    wait("volume set", || { let t = tv.lock().unwrap(); (t.volume - 0.75).abs() < 0.001 && t.muted }).await;
    s.send(Control::Play);
    let st = until(&s, "playing on", |st| st.phase == Phase::Playing && st.pos > 60.0).await;
    assert!(st.pos < 70.0 && st.muted, "{st:?}");
    // The next item replaces it, on the same session.
    let next = video.with_file_name("next.mp4");
    std::fs::write(&next, b"next").unwrap();
    s.load(item(&next));
    wait("the next item", || tv.lock().unwrap().fetched == Some((206, b"next".to_vec()))).await;
    let st = until(&s, "playing the next", |st| st.phase == Phase::Playing).await;
    assert!(st.pos < 5.0, "from its start: {st:?}");
    let url = tv.lock().unwrap().url.clone();
    s.stop().await;
    wait("stopped on the device", || tv.lock().unwrap().closed).await;
    assert!(reqwest::get(url).await.is_err(), "nothing is served any more");
}

async fn finishes_and_replays(device: impl AsyncFn(&Shared) -> Device) {
    let (_dir, video, _) = files();
    let tv = tv(2.0);
    let s = start(device(&tv).await);
    s.load(item(&video));
    let st = until(&s, "finished", |st| st.phase == Phase::Finished).await;
    assert_eq!(st.pos, 2.0, "{st:?}");
    s.send(Control::Play);
    until(&s, "playing again", |st| st.phase == Phase::Playing).await;
}

async fn ends_from_the_device(device: Device, tv: Shared) {
    let (_dir, video, _) = files();
    let s = start(device);
    s.load(item(&video));
    until(&s, "playing", |st| st.phase == Phase::Playing).await;
    tv.lock().unwrap().leave = true;
    until(&s, "closed", |st| st.phase == Phase::Closed(None)).await;
}

async fn reports_what_it_cannot_play(device: Device) {
    let s = start(device);
    s.load(item(std::path::Path::new("/nope/a.mp4")));
    let st = until(&s, "closed", |st| matches!(st.phase, Phase::Closed(_))).await;
    assert!(matches!(&st.phase, Phase::Closed(Some(why)) if why.starts_with("Fake: it can't play this file")), "{st:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn chromecast_plays_and_obeys() {
    let tv = tv(120.0);
    plays_and_obeys(chromecast(&tv).await, tv).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dlna_plays_and_obeys() {
    let tv = tv(120.0);
    plays_and_obeys(renderer(&tv).await, tv).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dlna_repeats_a_seek_the_device_ignored() {
    let (_dir, video, _) = files();
    let tv = tv(120.0);
    tv.lock().unwrap().deaf_seeks = 1;
    let s = start(renderer(&tv).await);
    let mut m = item(&video);
    m.start = 42.0;
    s.load(m);
    let st = until(&s, "playing", |st| st.phase == Phase::Playing).await;
    assert!(st.pos >= 42.0, "the wanted position until it's there, as it's saved to resume from: {st:?}");
    wait("at the start position", || tv.lock().unwrap().pos() >= 42.0).await;
}

async fn obeys_while_loading(device: Device, tv: Shared) {
    let (_dir, video, _) = files();
    let s = start(device);
    s.load(item(&video));
    s.send(Control::Seek(60.0));
    // Shown and undone at once, though the device can't do it yet.
    for (c, paused) in [(Control::Pause, true), (Control::Play, false), (Control::Pause, true)] {
        s.send(c);
        let st = s.status();
        assert!(st.phase == Phase::Buffering && st.paused == paused, "{c:?}: {st:?}");
    }
    let st = until(&s, "paused", |st| st.phase == Phase::Paused).await;
    assert!((60.0..65.0).contains(&st.pos), "{st:?}");
    let t = tv.lock().unwrap();
    assert!(t.state == "PAUSED" && (60.0..65.0).contains(&t.pos()), "{} at {}", t.state, t.pos());
}

#[tokio::test(flavor = "multi_thread")]
async fn both_obey_while_loading() {
    let (a, b) = (tv(120.0), tv(120.0));
    tokio::join!(obeys_while_loading(chromecast(&a).await, a.clone()), obeys_while_loading(renderer(&b).await, b.clone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chromecast_stopped_while_it_starts_is_closed() {
    let tv = tv(120.0);
    start(chromecast(&tv).await).stop().await;
    wait("closed", || tv.lock().unwrap().closed).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dlna_finishes_without_a_duration_from_the_device() {
    let (_dir, video, _) = files();
    let tv = tv(2.0);
    tv.lock().unwrap().no_dur = true;
    let s = start(renderer(&tv).await);
    let mut m = item(&video);
    m.dur = 2.0;
    s.load(m);
    until(&s, "finished", |st| st.phase == Phase::Finished).await;
}

async fn ignores_an_absurd_duration(device: Device) {
    let (_dir, video, _) = files();
    let s = start(device);
    s.load(item(&video));
    let st = until(&s, "playing", |st| st.phase == Phase::Playing).await;
    assert_eq!(st.dur, 0.0, "{st:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_ignore_an_absurd_duration() {
    let (a, b) = (tv(1e300), tv(1e300));
    tokio::join!(ignores_an_absurd_duration(chromecast(&a).await), ignores_an_absurd_duration(renderer(&b).await));
}

/// Even for a device that keeps its connection but stops reading, as a paused TV does.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_ends_a_running_transfer() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    /// How many endless responses the source is sending.
    static OPEN: AtomicUsize = AtomicUsize::new(0);
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            OPEN.fetch_sub(1, SeqCst);
        }
    }
    let web = axum::Router::new().route("/v", axum::routing::get(|h: axum::http::HeaderMap| async move {
        // The fake TV's own request; only the one below is endless.
        if h.contains_key("range") {
            return axum::body::Body::from("webb");
        }
        OPEN.fetch_add(1, SeqCst);
        let open = Open;
        axum::body::Body::from_stream(futures_util::stream::repeat_with(move || {
            let _ = &open;
            Ok::<_, std::io::Error>(vec![0u8; 64 * 1024])
        }))
    }));
    let l = tokio::net::TcpListener::bind((LOCAL, 0)).await.unwrap();
    let url = format!("http://{}/v", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, web).await.unwrap() });
    let tv = tv(120.0);
    let s = start(chromecast(&tv).await);
    s.load(Item::new(&url, "mkv", vec![], "Web").unwrap());
    until(&s, "playing", |st| st.phase == Phase::Playing).await;
    let media = tv.lock().unwrap().url.clone();
    let mut transfer = reqwest::get(media).await.unwrap();
    assert!(transfer.chunk().await.unwrap().is_some());
    assert_eq!(OPEN.load(SeqCst), 1);
    s.stop().await;
    wait("the source let go", || OPEN.load(SeqCst) == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_finish_and_replay() {
    tokio::join!(finishes_and_replays(chromecast), finishes_and_replays(renderer));
}

#[tokio::test(flavor = "multi_thread")]
async fn both_end_from_the_device() {
    let (a, b) = (tv(120.0), tv(120.0));
    tokio::join!(ends_from_the_device(chromecast(&a).await, a.clone()), ends_from_the_device(renderer(&b).await, b.clone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn both_report_what_they_cannot_play() {
    let (a, b) = (tv(120.0), tv(120.0));
    tokio::join!(reports_what_it_cannot_play(chromecast(&a).await), reports_what_it_cannot_play(renderer(&b).await));
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_device_is_an_error() {
    let port = std::net::TcpListener::bind((LOCAL, 0)).unwrap().local_addr().unwrap();
    let s = start(Device { id: "x".into(), name: "Gone".into(), addr: port, kind: Kind::Chromecast });
    until(&s, "closed", |st| matches!(&st.phase, Phase::Closed(Some(why)) if why.starts_with("Gone: "))).await;
}

/// The relay fetches a web stream itself, with the headers it needs, and answers only for its own token.
#[tokio::test(flavor = "multi_thread")]
async fn relays_web_streams_with_their_headers() {
    let web = axum::Router::new().route("/v", axum::routing::get(|h: axum::http::HeaderMap| async move {
        let ok = h.get("referer").is_some_and(|r| r == "https://a.example/") && h.get("range").is_some_and(|r| r == "bytes=0-3");
        (axum::http::StatusCode::from_u16(if ok { 206 } else { 403 }).unwrap(), [("content-type", "application/octet-stream"), ("content-range", "bytes 0-3/9")], "webb")
    }));
    let l = tokio::net::TcpListener::bind((LOCAL, 0)).await.unwrap();
    let url = format!("http://{}/v", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, web).await.unwrap() });
    let tv = tv(120.0);
    let s = start(chromecast(&tv).await);
    s.load(Item::new(&url, "mkv", vec![("Referer".into(), "https://a.example/".into())], "Web").unwrap());
    until(&s, "playing", |st| st.phase == Phase::Playing).await;
    assert_eq!(tv.lock().unwrap().fetched, Some((206, b"webb".to_vec())));
    let media = tv.lock().unwrap().url.clone();
    let get = |u: String| async move { reqwest::Client::new().get(u).header("Range", "bytes=0-3").header("Origin", "https://tv.example").send().await.unwrap() };
    let r = get(media.clone()).await;
    let h = |k: &str| r.headers()[k].to_str().unwrap().to_string();
    assert_eq!((h("content-type"), h("content-range"), h("access-control-allow-origin")), ("video/x-matroska".into(), "bytes 0-3/9".into(), "https://tv.example".into()));
    let (base, rest) = media.split_at(media.rfind("/video").unwrap());
    assert_eq!(get(format!("{}0{rest}", &base[..base.len() - 1])).await.status(), if base.ends_with('0') { 206 } else { 404 }, "another token");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_deleted_while_cast_is_not_found() {
    let (_dir, video, _) = files();
    let tv = tv(120.0);
    let s = start(chromecast(&tv).await);
    s.load(item(&video));
    until(&s, "playing", |st| st.phase == Phase::Playing).await;
    let url = tv.lock().unwrap().url.clone();
    std::fs::remove_file(&video).unwrap();
    assert_eq!(reqwest::get(url).await.unwrap().status(), 404);
}

/// Puts both fakes on this machine's network until stopped, to try the app by hand:
/// `cargo test --test cast -- --ignored --nocapture serve_fakes`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs until stopped"]
async fn serve_fakes() {
    let ip = { let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap(); s.connect("239.255.255.250:1900").unwrap(); s.local_addr().unwrap().ip() };
    let dur = std::env::var("FAKE_TV_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120.0);
    let (a, b) = (tv(dur), tv(dur));
    let addr = fakes::chromecast(ip, a.clone()).await;
    let desc = fakes::renderer(ip, "Fake DLNA TV", b.clone()).await;
    let mdns = mdns_sd::ServiceDaemon::new().unwrap();
    let txt = [("id", "fake1"), ("fn", "Fake Living Room"), ("md", "Chromecast"), ("ca", "4101")];
    mdns.register(mdns_sd::ServiceInfo::new("_googlecast._tcp.local.", "fake1", "fake1.local.", ip, addr.port(), &txt[..]).unwrap()).unwrap();
    let speaker = [("id", "fake2"), ("fn", "Fake Speaker"), ("ca", "4100")];
    mdns.register(mdns_sd::ServiceInfo::new("_googlecast._tcp.local.", "fake2", "fake2.local.", ip, addr.port(), &speaker[..]).unwrap()).unwrap();
    println!("Chromecast at {addr}, DLNA at {desc}");
    let ssdp = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
    ssdp.set_reuse_address(true).unwrap();
    ssdp.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], 1900)).into()).unwrap();
    let IpAddr::V4(ip4) = ip else { panic!("no IPv4 network") };
    ssdp.join_multicast_v4(&"239.255.255.250".parse().unwrap(), &ip4).unwrap();
    ssdp.set_nonblocking(true).unwrap();
    let ssdp = tokio::net::UdpSocket::from_std(ssdp.into()).unwrap();
    let mut buf = [0; 2048];
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut shown = [String::new(), String::new()];
    loop {
        tokio::select! {
            r = ssdp.recv_from(&mut buf) => {
                let (n, from) = r.unwrap();
                if String::from_utf8_lossy(&buf[..n]).contains("AVTransport:1") {
                    let _ = ssdp.send_to(format!("HTTP/1.1 200 OK\r\nLOCATION: {desc}\r\nST: urn:schemas-upnp-org:service:AVTransport:1\r\n\r\n").as_bytes(), from).await;
                }
            }
            _ = tick.tick() => for (i, (name, tv)) in [("chromecast", &a), ("dlna", &b)].into_iter().enumerate() {
                let t = tv.lock().unwrap();
                let now = format!("{name}: {} {} subs={} volume={:.2} muted={}", t.state, t.url, t.subs.is_some(), t.volume, t.muted);
                if now != shown[i] {
                    println!("{now} pos={:.1}", t.pos());
                    shown[i] = now;
                }
            }
        }
    }
}
