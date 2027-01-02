//! Streams and subtitles of a title: which one to autoplay, the headers it needs, and subtitles matched to the exact file.

use std::time::{Duration, Instant};
use stremflix_rs::addon::{AddonClient, PlayTarget, Stream, parse_magnet_hash};

/// Addon subtitles as (url, lang).
pub(crate) type Subs = Vec<(String, String)>;

/// Media file `(index, name, size)` of a torrent.
pub(crate) type MediaFile = (usize, String, u64);

/// A subtitle an addon offers for the playing item, listed in the player's search panel.
#[derive(Clone)]
pub(crate) struct SubFound {
    pub(crate) addon: String,
    pub(crate) lang: String,
    pub(crate) url: String,
}

/// State of the player's subtitle search panel.
#[derive(Default)]
pub(crate) struct SubSearch {
    pub(crate) open: bool,
    pub(crate) busy: bool,
    pub(crate) filter: String,
    pub(crate) results: Vec<SubFound>,
    pub(crate) status: String,
}

/// First 100 matches shown in the search panel. Filter before limiting so later tracks remain searchable.
pub(crate) fn filter_subs<'a>(found: &'a [SubFound], q: &str) -> Vec<&'a SubFound> {
    let q = q.trim().to_lowercase();
    found.iter()
        .filter(|f| q.is_empty() || f.lang.to_lowercase().contains(&q) || f.addon.to_lowercase().contains(&q))
        .take(100)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sleep {
    Timed(Instant, u64),
    End,
}

impl Sleep {
    pub(crate) fn due(self, ended: bool) -> bool {
        match self {
            Self::Timed(t, _) => Instant::now() >= t,
            Self::End => ended,
        }
    }
}

/// Keep addon order among ties and when the preferred resolution is absent.
pub(crate) fn prefer_quality(streams: &mut [Stream], quality: &str) {
    if let Some(wanted) = quality.strip_suffix('p').and_then(|q| q.parse::<u64>().ok()) {
        streams.sort_by_cached_key(|s| super::stream_picker::resolution(s) != Some(wanted));
    }
}

/// What to play when streams arrive: nothing, the only stream, or the top one; with a binge group, its stream first.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Autoplay {
    Off,
    Only,
    Top(Option<String>),
    /// The next episode once one ends: like `Only` with the group, and the sleep timer keeps running into it.
    Next(Option<String>, Option<Sleep>),
}

/// Playable source of the first stream in binge group `group` (same addon/quality as the previous episode).
pub(crate) fn binge_source(streams: &[Stream], group: &str) -> Option<String> {
    streams.iter().filter(|s| s.hints.binge_group.as_deref() == Some(group)).find_map(Stream::source)
}

/// A URL can be shared by several groups with different headers and demuxer hints.
pub(crate) fn playback_stream(streams: &[Stream], source: &str, binge: Option<&str>) -> Option<Stream> {
    preferred_match(streams.iter().filter(|s| s.source().as_deref() == Some(source)), binge).cloned()
}

/// Keep the first match when the saved group is absent or belongs to another source.
pub(crate) fn preferred_match<'a>(mut matches: impl Iterator<Item = &'a Stream>, binge: Option<&str>) -> Option<&'a Stream> {
    let first = matches.next()?;
    if binge.is_none() || first.hints.binge_group.as_deref() == binge {
        return Some(first);
    }
    Some(matches.find(|s| s.hints.binge_group.as_deref() == binge).unwrap_or(first))
}

/// Progress-key prefix of trailers, which are never saved to history; `/` keeps it off any `<kind>:<id>` key.
pub(crate) const TRAILER: &str = "trailer/";

/// The addon's `proxyHeaders` for playing `url`, only when it is that addon's own http(s) stream:
/// never for torrents (`url` is then the local torrent server, not `source`) or local files.
pub(crate) fn request_headers(streams: &[Stream], source: &str, url: &str) -> Vec<(String, String)> {
    own_stream(streams, source, url).map(|s| s.hints.request_headers.clone()).unwrap_or_default()
}

/// The stream whose own http(s) URL is `url`, when `url` is also the `source` being played.
pub(crate) fn own_stream<'a>(streams: &'a [Stream], source: &str, url: &str) -> Option<&'a Stream> {
    let own = |s: &&Stream| matches!(s.target(), Some(PlayTarget::Http(u)) if u.as_str() == url);
    (source == url).then(|| streams.iter().find(own)).flatten()
}

/// The playable source when there is exactly one; `None` when there's a choice (or nothing).
pub(crate) fn only_source(streams: &[Stream]) -> Option<String> {
    let mut it = streams.iter().filter_map(Stream::source);
    let first = it.next();
    if it.next().is_some() { None } else { first }
}

/// What the next episode plays by itself: the stream of the series' binge group, else the only one.
pub(crate) fn next_source(streams: &[Stream], binge: Option<&str>) -> Option<String> {
    binge.and_then(|g| binge_source(streams, g)).or_else(|| only_source(streams))
}

/// Whether two sources are the same stream: a torrent can have other trackers, or its file still to be picked.
pub(crate) fn same_source(a: &str, b: &str) -> bool {
    let file = |m: &str| url::Url::parse(m).ok()?.query_pairs().find(|(k, _)| k == "so").map(|(_, v)| v.into_owned());
    a == b || parse_magnet_hash(a).is_some_and(|h| parse_magnet_hash(b) == Some(h)) && file(a).zip(file(b)).is_none_or(|(a, b)| a == b)
}

/// The stream to try after those in `failed`: the next one down the list from the first of them, wrapping around,
/// with streams of binge group `group` before the others. `None` once every one failed.
pub(crate) fn untried_stream<'a>(streams: &'a [Stream], group: Option<&str>, failed: &[String]) -> Option<&'a Stream> {
    let is = |s: &Stream, f: &String| s.source().is_some_and(|s| same_source(&s, f));
    let from = failed.first().and_then(|f| streams.iter().position(|s| is(s, f))).unwrap_or(0);
    let (before, after) = streams.split_at(from);
    let untried = || after.iter().chain(before).filter(|s| s.source().is_some() && !failed.iter().any(|f| is(s, f)));
    group.and_then(|g| untried().find(|s| s.hints.binge_group.as_deref() == Some(g))).or_else(|| untried().next())
}

/// Source, request headers and file name hint (for the extension) to download `s` with; `None` for what is no file.
pub(crate) fn download_request(s: &Stream) -> Option<(String, Vec<(String, String)>, Option<String>)> {
    // YouTube needs yt-dlp, which only mpv runs; a playlist GET would save only the manifest.
    let source = s.source().filter(|src| !stremflix_rs::addon::is_youtube(src) && !is_playlist(src))?;
    let url = match s.target()? {
        // An extensionless HTTP endpoint can still advertise HLS or DASH via Content-Type.
        PlayTarget::Http(_) if s.hints.demuxer.is_some() => return None,
        PlayTarget::Http(u) => Some(u),
        PlayTarget::Magnet(..) => None,
    };
    let hint = s.hints.filename.as_deref()
        .filter(|name| stremflix_rs::library::is_media(name.as_ref()))
        .or_else(|| url.as_ref().map(|u| u.path()))
        .map(str::to_owned);
    let headers = if url.is_some() { s.hints.request_headers.clone() } else { vec![] };
    Some((source, headers, hint))
}

/// Subtitles of a title from `addons`, for a file played from disk. Playback waits on this, so not for long.
pub(crate) async fn file_subs(client: AddonClient, addons: Vec<String>, kind: String, id: String) -> Subs {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let ask = |u: String| {
        let (c, k, i) = (client.clone(), kind.clone(), id.clone());
        async move { tokio::time::timeout_at(deadline, c.subtitles(&u, &k, &i, &[])).await? }
    };
    addon_subs(concurrently(addons, ask).await)
}

/// Keep addon priority and distinct language labels. Failed addons contribute no tracks.
pub(crate) fn addon_subs(results: Vec<anyhow::Result<Vec<stremflix_rs::addon::Subtitle>>>) -> Subs {
    let mut seen = std::collections::HashSet::new();
    results.into_iter().flatten().flatten().map(|s| (s.url, s.lang)).filter(|track| seen.insert(track.clone())).collect()
}

/// Inputs of [`hashed_subs`].
pub(crate) struct SubLookup {
    pub(crate) addons: Vec<String>,
    pub(crate) kind: String,
    pub(crate) id: String,
    pub(crate) hints: stremflix_rs::addon::BehaviorHints,
    pub(crate) headers: Vec<(String, String)>,
}

/// HLS/DASH manifest URL: a list of segments, not the video file.
pub(crate) fn is_playlist(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| [".m3u8", ".mpd"].iter().any(|x| u.path().to_ascii_lowercase().ends_with(x)))
}

/// Re-ask subtitle addons with the stream's `videoHash`/`videoSize`/`filename` (the hash from the stream's hints,
/// else read from `url`), so OpenSubtitles can match the exact file. Matches come first, then the earlier `subs`;
/// on timeout or without a hash, `subs` unchanged.
pub(crate) async fn hashed_subs(client: AddonClient, l: SubLookup, url: &str, subs: Subs) -> Subs {
    // Playback waits on this; one shared deadline, so a slow hash or addon cannot hold it up for long
    // and a slow addon does not discard the fast ones' matches.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let ask = async {
        // Without a hash the addons would only repeat the earlier lookup.
        let (hash, size) = match l.hints.video_hash.clone() {
            Some(h) => (h, l.hints.video_size),
            // Playlists and YouTube pages are not the video file, so they have no hash.
            None if l.hints.demuxer.is_some() || is_playlist(url) || stremflix_rs::addon::is_youtube(url) => return Vec::new(),
            None => match tokio::time::timeout_at(deadline, client.video_hash(url, &l.headers)).await {
                Ok(Ok((h, n))) => (h, Some(n)),
                _ => return Vec::new(),
            },
        };
        let extra: Vec<(&str, String)> = [("videoHash", Some(hash)), ("videoSize", size.map(|n| n.to_string())), ("filename", l.hints.filename.clone())]
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect();
        let ask = |u: String| {
            let (c, k, i, e) = (client.clone(), l.kind.clone(), l.id.clone(), extra.clone());
            async move { tokio::time::timeout_at(deadline, c.subtitles(&u, &k, &i, &e)).await? }
        };
        addon_subs(concurrently(l.addons.clone(), ask).await)
    };
    let mut out = ask.await;
    if out.is_empty() {
        return subs;
    }
    // Only a hash match supersedes earlier labels for the same URL.
    let matched: std::collections::HashSet<_> = out.iter().map(|(url, _)| url.as_str()).collect();
    let mut earlier = subs;
    earlier.retain(|(url, _)| !matched.contains(url.as_str()));
    out.extend(earlier);
    out
}

/// Run `f` for every item at once; results come back in item order (e.g. addon priority).
pub(crate) async fn concurrently<I, T, F>(items: Vec<I>, f: impl Fn(I) -> F) -> Vec<anyhow::Result<T>>
where
    T: Send + 'static,
    F: Future<Output = anyhow::Result<T>> + Send + 'static,
{
    let tasks: Vec<_> = items.into_iter().map(|i| tokio::spawn(f(i))).collect();
    let mut out = Vec::with_capacity(tasks.len());
    for t in tasks {
        out.push(t.await.unwrap_or_else(|e| Err(e.into())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_is_optional_and_keeps_ties_in_addon_order() {
        let mut streams = ["720p", "Movie.4K", "2160P", "12160p"].map(|name| Stream { name: Some(name.into()), ..Default::default() });
        prefer_quality(&mut streams, "");
        assert_eq!(streams[0].name.as_deref(), Some("720p"));
        prefer_quality(&mut streams, "2160p");
        assert_eq!(streams.map(|s| s.name.unwrap()), ["Movie.4K", "2160P", "720p", "12160p"]);
    }

    #[test]
    fn binge_source_matches_group() {
        let s = |u: &str, g: Option<&str>| Stream { url: Some(u.into()), hints: stremflix_rs::addon::BehaviorHints { binge_group: g.map(String::from), ..Default::default() }, ..Default::default() };
        let streams = [s("https://a/1", None), s("javascript:x", Some("hd")), s("https://a/2", Some("sd")), s("https://a/3", Some("hd"))];
        assert_eq!(binge_source(&streams, "hd").as_deref(), Some("https://a/3"), "skips unplayable");
        assert_eq!(binge_source(&streams, "4k"), None);
    }

    #[test]
    fn untried_streams_come_from_the_group_then_down_the_list() {
        let s = |u: &str, g: Option<&str>| Stream { url: Some(u.into()), hints: stremflix_rs::addon::BehaviorHints { binge_group: g.map(String::from), ..Default::default() }, ..Default::default() };
        let streams = [s("https://a/1", None), s("https://a/2", Some("hd")), s("javascript:x", Some("hd")), s("https://a/3", None), s("https://a/4", Some("hd"))];
        let order = |first: &str, group| {
            let mut failed = vec![first.to_string()];
            while let Some(s) = untried_stream(&streams, group, &failed) {
                failed.push(s.source().unwrap());
            }
            failed[1..].iter().map(|s| s.trim_start_matches("https://a/").to_string()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(order("https://a/2", None), "3 4 1");
        assert_eq!(order("https://a/2", Some("hd")), "4 3 1", "the unplayable one is skipped");
        assert_eq!(order("https://a/expired", Some("hd")), "2 4 1 3", "a stream that is not listed");
        assert_eq!(order("https://a/1", Some("4k")), "2 3 4");
        assert!(untried_stream(&[], None, &[]).is_none());
    }

    #[test]
    fn a_torrent_is_the_same_stream_with_other_trackers_or_a_picked_file() {
        let m = |hash: &str, rest: &str| format!("magnet:?xt=urn:btih:{}{rest}", hash.repeat(40));
        assert!(same_source(&m("a", "&so=1"), &m("a", "&tr=udp%3A%2F%2Ft.example&so=1")));
        assert!(same_source(&m("a", ""), &m("a", "&so=1")));
        assert!(!same_source(&m("a", "&so=2"), &m("a", "&so=1")), "another file");
        assert!(!same_source(&m("a", ""), &m("b", "")));
        assert!(!same_source("https://a/1", "https://a/2"));
    }

    #[test]
    fn request_headers_only_for_own_http_stream() {
        let h = vec![("Referer".to_string(), "https://a.example/".to_string())];
        let s = |u: &str| Stream { url: Some(u.into()), hints: stremflix_rs::addon::BehaviorHints { request_headers: h.clone(), ..Default::default() }, ..Default::default() };
        let magnet = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        let streams = [s("https://a.example/v.mp4"), s(&magnet)];
        assert_eq!(request_headers(&streams, "https://a.example/v.mp4", "https://a.example/v.mp4"), h);
        assert!(request_headers(&streams, "https://b.example/v.mp4", "https://b.example/v.mp4").is_empty());
        assert!(request_headers(&streams, &magnet, "http://127.0.0.1:1234/stream").is_empty(), "torrent");
        assert!(request_headers(&streams, "/media/v.mkv", "/media/v.mkv").is_empty(), "local file");
    }

    #[test]
    fn filter_subs_matches_lang_or_addon() {
        let f = |addon: &str, lang: &str| SubFound { addon: addon.into(), lang: lang.into(), url: String::new() };
        let all = [f("OpenSubtitles", "eng"), f("Other", "por-BR"), f("Other", "fre")];
        assert_eq!(filter_subs(&all, " ENG ").len(), 1);
        assert_eq!(filter_subs(&all, "other").len(), 2);
        assert_eq!(filter_subs(&all, "").len(), 3);
        assert!(filter_subs(&all, "xx").is_empty());
    }

    #[test]
    fn subtitle_search_limits_matches_in_addon_order_after_filtering() {
        let all: Vec<_> = (0..210).map(|i| SubFound {
            addon: format!("Source {i}"),
            lang: if i % 2 == 0 { "eng" } else { "fra" }.into(),
            url: String::new(),
        }).collect();
        let hits = filter_subs(&all, " FRA ");
        assert_eq!(hits.len(), 100);
        assert_eq!(hits[0].addon, "Source 1");
        assert_eq!(hits[99].addon, "Source 199");
        assert_eq!(filter_subs(&all, "  ").len(), 100);
        assert_eq!(filter_subs(&all, "source 209")[0].lang, "fra");
    }

    #[test]
    fn addon_subs_keeps_priority_and_distinct_languages_across_failures() {
        let track = |url: &str, lang: &str| stremflix_rs::addon::Subtitle { id: None, url: url.into(), lang: lang.into() };
        let out = addon_subs(vec![
            Ok(vec![track("b", "fre")]),
            Err(anyhow::anyhow!("offline")),
            Ok(vec![track("a", "fre"), track("b", "fre"), track("b", "eng")]),
        ]);
        assert_eq!(out, [("b".into(), "fre".into()), ("a".into(), "fre".into()), ("b".into(), "eng".into())]);
    }

    #[tokio::test]
    async fn overlapping_addons_load_each_subtitle_once() {
        let base = test_addon::spawn(test_addon::Config { media_dir: None, torrent: None }).unwrap();
        let addons = vec![format!("{base}/manifest.json"); 2];
        let expected = [(format!("{base}/subs/test-en.vtt"), "eng".to_string())];
        let client = AddonClient::new();
        let hints = stremflix_rs::addon::BehaviorHints { video_hash: Some("8e245d9679d31e12".into()), ..Default::default() };
        let lookup = SubLookup { addons, kind: "movie".into(), id: test_addon::META_ID.into(), hints, headers: vec![] };
        assert_eq!(file_subs(client.clone(), lookup.addons.clone(), lookup.kind.clone(), lookup.id.clone()).await, expected);
        assert_eq!(hashed_subs(client, lookup, "/local/file.mkv", vec![]).await, expected);
    }

    #[test]
    fn downloads_use_the_url_extension_when_the_filename_has_no_media_type() {
        let mut stream = Stream { url: Some("https://x.example/movie.MP4?token=a.wav".into()), ..Default::default() };
        for (filename, expected) in [("Title", "Movie.mp4"), ("file.bin", "Movie.mp4"), ("film.WEBM", "Movie.webm")] {
            stream.hints.filename = Some(filename.into());
            let (_, _, hint) = download_request(&stream).unwrap();
            assert_eq!(stremflix_rs::download::file_name("Movie", hint.as_deref()), expected);
        }
    }

    #[test]
    fn downloads_skip_extensionless_manifests() {
        let streams = stremflix_rs::addon::parse_streams(br#"{"streams":[
            {"url":"https://x.example/live","behaviorHints":{"proxyHeaders":{"response":{"Content-Type":"application/vnd.apple.mpegurl"}}}},
            {"url":"https://x.example/dash","behaviorHints":{"proxyHeaders":{"response":{"Content-Type":"application/dash+xml"}}}},
            {"url":"https://x.example/file","behaviorHints":{"proxyHeaders":{"response":{"Content-Type":"video/mp4"}}}}
        ]}"#).unwrap();
        assert!(download_request(&streams[0]).is_none());
        assert!(download_request(&streams[1]).is_none());
        assert!(download_request(&streams[2]).is_some());
    }

    #[tokio::test]
    async fn hashed_subs_skips_extensionless_manifests() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}/stream", server.local_addr().unwrap());
        let old = vec![("https://x.example/a.srt".to_string(), "fre".to_string())];
        for demuxer in ["hls", "dash"] {
            let hints = stremflix_rs::addon::BehaviorHints { demuxer: Some(demuxer), ..Default::default() };
            let lookup = SubLookup { addons: vec![format!("{url}/manifest.json")], kind: "movie".into(), id: test_addon::META_ID.into(), hints, headers: vec![] };
            assert_eq!(hashed_subs(AddonClient::new(), lookup, &url, old.clone()).await, old);
            assert_eq!(server.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        }
    }

    #[tokio::test]
    async fn hashed_subs_put_matches_first() {
        let base = test_addon::spawn(test_addon::Config { media_dir: None, torrent: None }).unwrap();
        let hints = stremflix_rs::addon::BehaviorHints { video_hash: Some("8e245d9679d31e12".into()), ..Default::default() };
        let l = |hints| SubLookup { addons: vec![format!("{base}/manifest.json")], kind: "movie".into(), id: test_addon::META_ID.into(), hints, headers: vec![] };
        let test_en = (format!("{base}/subs/test-en.vtt"), "eng".to_string());
        let other = "https://x.example/a.srt".to_string();
        let old = vec![(other.clone(), "fre".into()), (other, "eng".into()), (test_en.0.clone(), "und".into()), test_en.clone()];
        let out = hashed_subs(AddonClient::new(), l(hints.clone()), "/local/file.mkv", old.clone()).await;
        assert_eq!(out, [test_en, old[0].clone(), old[1].clone()], "only matched URLs replace earlier labels");
        let out = hashed_subs(AddonClient::new(), l(Default::default()), "/local/file.mkv", old.clone()).await;
        assert_eq!(out, old, "no hash: unchanged");
        // An addon that never answers times out alone; the fast one's match is kept.
        let hang = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut slow = l(hints);
        slow.addons.insert(0, format!("http://{}/manifest.json", hang.local_addr().unwrap()));
        let out = hashed_subs(AddonClient::new(), slow, "/local/file.mkv", vec![]).await;
        assert_eq!(out, [(format!("{base}/subs/test-en.vtt"), "eng".to_string())]);
    }

    #[tokio::test]
    async fn concurrently_keeps_item_order() {
        let out = concurrently(vec![30u64, 0, 10], |ms| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            anyhow::Ok(ms)
        })
        .await;
        assert_eq!(out.into_iter().map(Result::unwrap).collect::<Vec<_>>(), [30, 0, 10]);
    }

    #[test]
    fn only_source_autoplays_only_without_a_choice() {
        let s = |u: &str| Stream { url: Some(u.into()), ..Default::default() };
        let bad = s("ftp://x.example/a"); // unplayable, doesn't count as a choice
        assert_eq!(only_source(&[]), None);
        assert_eq!(only_source(&[bad.clone(), s("https://x.example/a")]).as_deref(), Some("https://x.example/a"));
        assert_eq!(only_source(&[s("https://x.example/a"), s("https://x.example/b")]), None);
    }
}
