//! Asks the router to forward a TCP port with NAT-PMP (RFC 6886). librqbit itself only speaks UPnP.

use anyhow::{Context, Result, bail, ensure};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Port routers answer NAT-PMP on.
const SERVER_PORT: u16 = 5351;
/// Seconds a mapping lasts unless renewed: short enough that a crash leaves no open port for long.
const LIFETIME: u32 = 3600;
/// Wait before asking a router again that did not answer: it may be another network by then.
const RETRY: Duration = Duration::from_secs(300);
const MAP_TCP: u8 = 2;

/// Keeps a port forwarded until dropped, which takes the mapping back: another program could get the port next.
pub(super) struct Forward {
    port: u16,
    /// The router that granted it.
    router: Arc<Mutex<Option<SocketAddr>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Forward {
    pub(super) fn start(port: u16) -> Self {
        let router = Arc::<Mutex<Option<SocketAddr>>>::default();
        Self { port, task: tokio::spawn(keep_forwarded(port, router.clone())), router }
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
        let Some(router) = self.router.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        // Best effort and without waiting: the mapping also ends by itself.
        if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
            let _ = s.send_to(&request(self.port, 0, 0), router);
        }
    }
}

/// Renews the mapping at half its lifetime.
async fn keep_forwarded(port: u16, router: Arc<Mutex<Option<SocketAddr>>>) {
    let mut last_error = String::new();
    loop {
        let res = match gateway().await {
            Ok(g) => map_tcp(g, port).await.inspect(|_| *router.lock().unwrap_or_else(|e| e.into_inner()) = Some(g)),
            Err(e) => Err(e),
        };
        let wait = match res {
            Ok(secs) => {
                last_error.clear();
                Duration::from_secs(u64::from(secs / 2).max(60))
            }
            Err(e) => {
                // Many routers only speak UPnP: say so once, not every few minutes.
                let e = format!("{e:#}");
                if e != last_error {
                    crate::elog!("NAT-PMP: {e}");
                    last_error = e;
                }
                RETRY
            }
        };
        tokio::time::sleep(wait).await;
    }
}

async fn gateway() -> Result<SocketAddr> {
    let g = tokio::task::spawn_blocking(netdev::get_default_gateway).await?.map_err(anyhow::Error::msg).context("find the router")?;
    let ip = *g.ipv4.first().context("the router has no IPv4 address")?;
    Ok((ip, SERVER_PORT).into())
}

/// Asks `router` to forward TCP `port` to this computer; the seconds it granted.
async fn map_tcp(router: SocketAddr, port: u16) -> Result<u32> {
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    // Connected: only the router's own replies are received.
    sock.connect(router).await?;
    let ask = request(port, port, LIFETIME);
    let mut buf = [0u8; 16];
    // The RFC doubles the wait from 250 ms; a router on the LAN answers well within 4 s.
    for wait in [250, 500, 1000, 2000] {
        sock.send(&ask).await?;
        if let Ok(n) = tokio::time::timeout(Duration::from_millis(wait), sock.recv(&mut buf)).await {
            let (external, secs) = parse_reply(&buf[..n?], port)?;
            // Peers are told the port that was asked for, so another one is of no use: take it back.
            if external != port {
                sock.send(&request(port, 0, 0)).await?;
                bail!("the router gave port {external} instead of {port}");
            }
            return Ok(secs);
        }
    }
    bail!("the router did not answer")
}

/// No external port and no lifetime delete the mapping.
fn request(internal: u16, external: u16, lifetime: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[1] = MAP_TCP;
    b[4..6].copy_from_slice(&internal.to_be_bytes());
    b[6..8].copy_from_slice(&external.to_be_bytes());
    b[8..].copy_from_slice(&lifetime.to_be_bytes());
    b
}

/// The external port and the seconds the router granted for `port`.
fn parse_reply(b: &[u8], port: u16) -> Result<(u16, u32)> {
    ensure!(b.len() >= 4 && b[0] == 0 && b[1] == 128 + MAP_TCP, "unexpected reply");
    let u16_at = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
    let code = u16_at(2);
    ensure!(code == 0, "the router refused (code {code})");
    ensure!(b.len() == 16 && u16_at(8) == port, "unexpected reply");
    Ok((u16_at(10), u32::from_be_bytes([b[12], b[13], b[14], b[15]])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(code: u16, internal: u16, external: u16, secs: u32) -> Vec<u8> {
        [&[0, 130][..], &code.to_be_bytes(), &[0; 4], &internal.to_be_bytes(), &external.to_be_bytes(), &secs.to_be_bytes()].concat()
    }

    #[tokio::test]
    async fn asks_again_until_the_router_answers() {
        let router = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = router.local_addr().unwrap();
        let serve = tokio::spawn(async move {
            let mut buf = [0; 64];
            router.recv_from(&mut buf).await.unwrap(); // the first request gets lost
            let (n, from) = router.recv_from(&mut buf).await.unwrap();
            router.send_to(&reply(0, 6881, 6881, 1200), from).await.unwrap();
            buf[..n].to_vec()
        });
        assert_eq!(map_tcp(addr, 6881).await.unwrap(), 1200);
        // Version 0, map TCP, reserved, internal and external port, one hour.
        assert_eq!(serve.await.unwrap(), [0, 2, 0, 0, 0x1a, 0xe1, 0x1a, 0xe1, 0, 0, 0x0e, 0x10]);
    }

    #[tokio::test]
    async fn gives_back_a_mapping_of_another_port() {
        let router = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = router.local_addr().unwrap();
        let serve = tokio::spawn(async move {
            let mut buf = [0; 64];
            let (_, from) = router.recv_from(&mut buf).await.unwrap();
            router.send_to(&reply(0, 6881, 7000, 1200), from).await.unwrap();
            let n = router.recv(&mut buf).await.unwrap();
            buf[..n].to_vec()
        });
        assert!(map_tcp(addr, 6881).await.is_err());
        assert_eq!(serve.await.unwrap(), [0, 2, 0, 0, 0x1a, 0xe1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn only_a_reply_about_the_same_port_counts() {
        assert_eq!(parse_reply(&reply(0, 6881, 6881, 60), 6881).unwrap(), (6881, 60));
        for bad in [reply(2, 6881, 6881, 60), reply(0, 1, 6881, 60), vec![], vec![0, 130, 0], reply(0, 6881, 6881, 60)[..12].to_vec()] {
            assert!(parse_reply(&bad, 6881).is_err(), "{bad:?}");
        }
    }
}
