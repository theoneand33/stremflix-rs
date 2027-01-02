//! HLS playlists for the relay: every address in one is replaced by the relay's own, so the TV, and whoever asks it what
//! it plays, never sees the stream's (which can hold an account token).

use std::collections::HashMap;
use std::collections::VecDeque;
use url::Url;

/// Addresses remembered per item, the oldest forgotten first: a live stream adds new ones for as long as it runs.
const MAX_LINKS: usize = 50_000;

/// The addresses found in an item's playlists. One keeps its number, as players tell a live stream's segments apart by URL.
#[derive(Default)]
pub struct Links {
    urls: VecDeque<Url>,
    /// Number of the first of `urls`.
    first: usize,
    numbers: HashMap<Url, usize>,
}

impl Links {
    /// The relay's file name for `url`.
    pub fn name(&mut self, url: Url) -> String {
        let ext: String = url.path().rsplit_once('.').map(|(_, e)| e).filter(|e| (1..=5).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or("ts").to_ascii_lowercase();
        let n = match self.numbers.get(&url) {
            Some(n) => *n,
            None => {
                if self.urls.len() == MAX_LINKS && let Some(old) = self.urls.pop_front() {
                    self.numbers.remove(&old);
                    self.first += 1;
                }
                let n = self.first + self.urls.len();
                self.urls.push_back(url.clone());
                self.numbers.insert(url, n);
                n
            }
        };
        format!("hls-{n}.{ext}")
    }

    /// The address behind a [`name`](Self::name).
    pub fn url(&self, name: &str) -> Option<Url> {
        let n: usize = name.strip_prefix("hls-")?.split('.').next()?.parse().ok()?;
        self.urls.get(n.checked_sub(self.first)?).cloned()
    }
}

/// `playlist`, read from `base`, with each http(s) address in it replaced by what `link` gives for it. The results are
/// relative: playlists and segments share one folder on the relay.
pub fn rewrite(playlist: &str, base: &Url, mut link: impl FnMut(Url) -> String) -> String {
    let mut to = |address: &str| {
        let url = base.join(address).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
        // A `data:` address holds the thing itself.
        url.map_or_else(|| address.to_owned(), &mut link)
    };
    let mut out = String::with_capacity(playlist.len());
    for line in playlist.lines() {
        if line.starts_with('#') {
            let mut rest = line;
            // Keys, initialization segments, other renditions: `#EXT-X-KEY:METHOD=AES-128,URI="key"`.
            while let Some((before, (address, after))) = rest.split_once("URI=\"").and_then(|(b, r)| Some((b, r.split_once('"')?))) {
                out.extend([before, "URI=\"", &to(address), "\""]);
                rest = after;
            }
            out.push_str(rest);
        } else if line.trim().is_empty() {
            out.push_str(line);
        } else {
            out.push_str(&to(line.trim()));
        }
        out.push('\n');
    }
    out
}

/// Whether a response with this content type and address is a playlist.
pub fn is_playlist(content_type: &str, url: &Url) -> bool {
    content_type.to_ascii_lowercase().contains("mpegurl") || [".m3u8", ".m3u"].iter().any(|e| url.path().to_ascii_lowercase().ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_address_is_left() {
        let base = Url::parse("https://cdn.example/SECRET/live/index.m3u8?token=SECRET").unwrap();
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"../key.bin?t=SECRET\",IV=0x1\n#EXT-X-MEDIA:TYPE=AUDIO,URI=\"a.m3u8\",NAME=\"x\"\n#EXTINF:4,\nseg1.ts?t=SECRET\n\nhttps://other.example/SECRET/seg2.m4s\nseg1.ts?t=SECRET\n#EXT-X-KEY:METHOD=X,URI=\"data:text/plain,abc\"\n";
        let mut links = Links::default();
        let out = rewrite(text, &base, |u| links.name(u));
        assert_eq!(out, "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"hls-0.bin\",IV=0x1\n#EXT-X-MEDIA:TYPE=AUDIO,URI=\"hls-1.m3u8\",NAME=\"x\"\n#EXTINF:4,\nhls-2.ts\n\nhls-3.m4s\nhls-2.ts\n#EXT-X-KEY:METHOD=X,URI=\"data:text/plain,abc\"\n");
        assert_eq!(links.url("hls-0.bin").unwrap().as_str(), "https://cdn.example/SECRET/key.bin?t=SECRET");
        assert!(links.url("hls-4.ts").is_none() && links.url("video.ts").is_none());
    }

    #[test]
    fn a_long_live_stream_forgets_its_start() {
        let mut links = Links::default();
        let url = |n: usize| Url::parse(&format!("https://a.example/{n}.ts")).unwrap();
        for n in 0..=MAX_LINKS {
            links.name(url(n));
        }
        assert!(links.url("hls-0.ts").is_none());
        assert_eq!((links.url("hls-1.ts"), links.url(&format!("hls-{MAX_LINKS}.ts"))), (Some(url(1)), Some(url(MAX_LINKS))));
        assert_eq!(links.name(url(1)), "hls-1.ts");
    }
}
