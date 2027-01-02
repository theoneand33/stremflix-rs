//! Keeps addon-chosen addresses off this computer and its network. An addon names the images, subtitles and videos the app
//! fetches by itself, so without this a remote one could make it call a router's or another program's web page.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use url::{Host, Url};

/// Loopback, private, link-local and shared (RFC 6598, also Tailscale) addresses.
pub fn is_local_ip(ip: IpAddr) -> bool {
    let v4 = |ip: Ipv4Addr| {
        let [a, b, ..] = ip.octets();
        a == 0 || a == 100 && (64..128).contains(&b) || ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_broadcast()
    };
    match ip {
        IpAddr::V4(ip) => v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => v4(ip),
            None => ip.is_loopback() || ip.is_unspecified() || ip.is_unique_local() || ip.is_unicast_link_local(),
        },
    }
}

/// Whether `url` names this computer or network by itself: a local address, or a name only a local network resolves.
pub fn is_local_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => is_local_ip(ip.into()),
        Some(Host::Ipv6(ip)) => is_local_ip(ip.into()),
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.');
            !d.contains('.') || [".localhost", ".local", ".lan", ".home.arpa", ".internal"].iter().any(|s| d.ends_with(s))
        }
        None => true,
    }
}

/// Follows a few redirects, but none from a public host to a local one.
pub fn redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|a| {
        if a.previous().len() > 3 {
            return a.error("too many redirects");
        }
        if is_local_url(a.url()) && a.previous().first().is_some_and(|first| !is_local_url(first)) {
            return a.error("redirect to a local address");
        }
        a.follow()
    })
}

/// Resolves names as the system does, without their local addresses.
pub struct PublicDns {
    /// Hosts of the proxies set in the environment, which reqwest uses by itself and looks up here too. They are often local.
    proxies: Vec<String>,
}

impl PublicDns {
    pub fn new() -> Self {
        let set = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"].into_iter().flat_map(|k| [k.to_string(), k.to_ascii_lowercase()]).filter_map(|k| std::env::var(k).ok());
        Self { proxies: set.filter_map(|v| proxy_host(&v)).collect() }
    }
}

impl Default for PublicDns {
    fn default() -> Self {
        Self::new()
    }
}

/// The host in a proxy variable, which may lack the scheme.
fn proxy_host(v: &str) -> Option<String> {
    let v = v.trim();
    let url = if v.contains("://") { Url::parse(v) } else { Url::parse(&format!("http://{v}")) };
    Some(url.ok()?.host_str()?.to_ascii_lowercase())
}

impl reqwest::dns::Resolve for PublicDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let proxy = self.proxies.iter().any(|p| p.eq_ignore_ascii_case(name.as_str()));
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| proxy || !is_local_ip(a.ip())).collect();
            if found.is_empty() {
                return Err("the host has no public address".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_local_hosts_from_public_ones() {
        for u in ["http://127.0.0.1:80/", "http://2130706433/", "http://localhost/", "http://a.localhost./", "http://router/", "http://nas.local/", "http://10.1.2.3/", "http://192.168.1.1/", "http://169.254.169.254/", "http://100.100.1.1/", "http://0.0.0.0/", "http://[::1]/", "http://[::ffff:192.168.0.1]/", "http://[fd00::1]/", "http://[fe80::1]/"] {
            assert!(is_local_url(&Url::parse(u).unwrap()), "{u}");
        }
        for u in ["https://a.example/", "http://8.8.8.8/", "http://100.128.0.1/", "http://[2606:4700::1111]/", "https://localhost.example/"] {
            assert!(!is_local_url(&Url::parse(u).unwrap()), "{u}");
        }
    }

    #[tokio::test]
    async fn names_of_this_computer_do_not_resolve() {
        use reqwest::dns::Resolve;
        let resolve = |proxies: Vec<String>| async move { PublicDns { proxies }.resolve("localhost".parse().unwrap()).await.is_ok() };
        assert!(!resolve(vec![]).await);
        assert!(resolve(proxy_host("localhost:3128").into_iter().collect()).await, "the proxy's own host");
    }

    #[test]
    fn proxy_variables_with_and_without_a_scheme() {
        for v in ["http://user:pw@Proxy.corp.lan:3128", "proxy.corp.lan:3128", " socks5h://proxy.corp.lan "] {
            assert_eq!(proxy_host(v).as_deref(), Some("proxy.corp.lan"), "{v}");
        }
        assert_eq!(proxy_host(""), None);
    }
}
