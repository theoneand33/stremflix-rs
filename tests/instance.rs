use std::sync::mpsc::channel;
use std::time::Duration;
use stremflix_rs::instance::{forward, listen};

#[test]
fn later_launch_hands_link_to_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!forward(dir.path(), "stremio:///detail/movie/tt1"), "no instance running yet");
    let (tx, rx) = channel();
    listen(dir.path(), move |l| tx.send(l).unwrap()).unwrap();
    assert!(forward(dir.path(), "stremio:///detail/movie/tt1"));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "stremio:///detail/movie/tt1");

    assert!(forward(dir.path(), ""), "a plain launch is forwarded too");
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "");

    let magnet = format!("magnet:?xt=urn:btih:{}{}&so=7", "a".repeat(40), "&tr=https%3A%2F%2Ftracker.example%2Fannounce".repeat(500));
    assert!(forward(dir.path(), &magnet));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), magnet);

    // A wrong token is refused, and a link can't smuggle in a second line.
    let file = dir.path().join("instance");
    let good = std::fs::read_to_string(&file).unwrap();
    let port = good.split_once(' ').unwrap().0;
    std::fs::write(&file, format!("{port} wrong")).unwrap();
    assert!(!forward(dir.path(), "stremio:///detail/movie/tt2"));
    std::fs::write(&file, &good).unwrap();
    assert!(forward(dir.path(), "a\nb"));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "ab");
    assert!(rx.try_recv().is_err());
}

#[test]
fn interrupted_launch_does_not_open_a_partial_link() {
    use std::io::Write;
    use std::net::{Shutdown, TcpStream};

    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = channel();
    listen(dir.path(), move |l| tx.send(l).unwrap()).unwrap();
    let info = std::fs::read_to_string(dir.path().join("instance")).unwrap();
    let (port, token) = info.split_once(' ').unwrap();
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    write!(stream, "{token} stremio:///detail/movie/tt1").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    assert!(!forward(dir.path(), &"x".repeat(512 * 1024)), "over the listener's size limit");
    // The listener handles launches in order, so a complete message also serves as a barrier.
    assert!(forward(dir.path(), "stremio:///detail/movie/tt2"));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "stremio:///detail/movie/tt2");
}
