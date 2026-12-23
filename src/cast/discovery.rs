//! Finds devices on the local network: Chromecasts announce themselves over mDNS, DLNA renderers answer an SSDP search.

use super::{Device, Kind, dlna};
use crate::addon::sanitize_text;
use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use url::Url;

/// How long one search listens; sleepy TVs take a few seconds.
const LISTEN: Duration = Duration::from_secs(6);
const SSDP: (Ipv4Addr, u16) = (Ipv4Addr::new(239, 255, 255, 250), 1900);
/// Devices looked at per search, so a chatty or hostile network can't make it unbounded.
const MAX_DEVICES: usize = 64;

type Found = Arc<dyn Fn(Device) + Send + Sync>;

/// Searches for a few seconds and calls `found` for each device, perhaps more than once.
pub async fn discover(found: impl Fn(Device) + Send + Sync + 'static) {
    let found: Found = Arc::new(found);
    let (a, b) = tokio::join!(chromecasts(found.clone()), renderers(found));
    for (what, r) in [("Chromecast", a), ("DLNA", b)] {
        if let Err(e) = r {
            crate::elog!("{what} search: {e:#}");
        }
    }
}

async fn chromecasts(found: Found) -> Result<()> {
    let mdns = ServiceDaemon::new()?;
    let events = mdns.browse("_googlecast._tcp.local.")?;
    let listen = async {
        let mut left = MAX_DEVICES;
        while let Ok(e) = events.recv_async().await {
            let ServiceEvent::ServiceResolved(s) = e else { continue };
            // Speakers and speaker groups lack the video-out bit.
            let video = s.get_property_val_str("ca").and_then(|v| v.parse::<u32>().ok()).is_none_or(|ca| ca & 1 != 0);
            let Some(ip) = s.get_addresses_v4().into_iter().next().filter(|_| video) else { continue };
            let name = s.get_property_val_str("fn").unwrap_or("Chromecast");
            let id = s.get_property_val_str("id").unwrap_or(s.get_fullname());
            found(Device { id: format!("cast:{}", sanitize_text(id, 100)), name: sanitize_text(name, 60), addr: SocketAddr::new(IpAddr::V4(ip), s.get_port()), kind: Kind::Chromecast });
            left -= 1;
            if left == 0 {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(LISTEN, listen).await;
    let _ = mdns.shutdown();
    Ok(())
}

async fn renderers(found: Found) -> Result<()> {
    let http = dlna::client()?;
    let mut tasks = JoinSet::new();
    // One socket per network: a multicast goes out on a single interface.
    for ip in if_addrs::get_if_addrs()?.into_iter().filter(|i| !i.is_loopback()).filter_map(|i| if let IpAddr::V4(ip) = i.ip() { Some(ip) } else { None }) {
        let (found, http) = (found.clone(), http.clone());
        tasks.spawn(async move {
            // An interface that is down or can't multicast has no TVs.
            let _ = tokio::time::timeout(LISTEN, search(ip, found, http)).await;
        });
    }
    tasks.join_all().await;
    Ok(())
}

async fn search(ip: Ipv4Addr, found: Found, http: reqwest::Client) -> Result<()> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None)?;
    s.bind(&SocketAddr::from((ip, 0)).into())?;
    s.set_multicast_if_v4(&ip)?;
    s.set_multicast_ttl_v4(2)?;
    s.set_nonblocking(true)?;
    let s = UdpSocket::from_std(s.into())?;
    let ask = format!("M-SEARCH * HTTP/1.1\r\nHOST: {}:{}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:service:AVTransport:1\r\n\r\n", SSDP.0, SSDP.1);
    // Twice: it's UDP.
    for _ in 0..2 {
        s.send_to(ask.as_bytes(), SSDP).await?;
    }
    let (mut seen, mut looks, mut buf) = (HashSet::new(), JoinSet::new(), [0; 4096]);
    while seen.len() < MAX_DEVICES {
        let (n, from) = s.recv_from(&mut buf).await?;
        let Some(url) = location(&String::from_utf8_lossy(&buf[..n])).and_then(|l| dlna::own_location(l, from.ip())) else { continue };
        if !seen.insert(url.clone()) {
            continue;
        }
        let (found, http) = (found.clone(), http.clone());
        looks.spawn(async move {
            if let Ok(d) = renderer_at(&http, url).await {
                found(d);
            }
        });
    }
    looks.join_all().await;
    Ok(())
}

/// The DLNA renderer described at `location`.
async fn renderer_at(http: &reqwest::Client, location: Url) -> Result<Device> {
    let ip = location.host_str().and_then(|h| h.parse::<Ipv4Addr>().ok()).context("not an IPv4 address")?;
    let xml = dlna::body(http.get(location.clone()).send().await?).await?;
    let (id, name, services) = dlna::parse_description(&xml, &location).context("not a DLNA renderer")?;
    let addr = SocketAddr::new(IpAddr::V4(ip), location.port_or_known_default().unwrap_or(80));
    Ok(Device { id: format!("dlna:{}", sanitize_text(&id, 100)), name: sanitize_text(&name, 60), addr, kind: Kind::Dlna(services) })
}

/// The DLNA renderer described at `location`, without searching for it.
pub async fn renderer(location: Url) -> Result<Device> {
    renderer_at(&dlna::client()?, location).await
}

/// The `LOCATION` header of an SSDP reply.
fn location(reply: &str) -> Option<&str> {
    reply.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("location")).map(|(_, v)| v.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_of_a_reply() {
        assert_eq!(location("HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: http://10.0.0.5:80/d.xml\r\nST: x\r\n\r\n"), Some("http://10.0.0.5:80/d.xml"));
        assert_eq!(location("HTTP/1.1 200 OK\r\nST: x\r\n\r\n"), None);
        assert_eq!(location(""), None);
    }
}
