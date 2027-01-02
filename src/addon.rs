//! Stremio addon protocol: types, validation/sanitization, and an HTTP client.
//! All addon output is untrusted: every response goes through `parse_*`, which
//! never panics, rejects structurally invalid data, and drops invalid entries.

use crate::i18n::mark;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

/// Upper bound on any addon response body.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_TEXT: usize = 300;
const MAX_LONG_TEXT: usize = 4000;
const MAX_ITEMS: usize = 500;
/// Long-running series have well over `MAX_ITEMS` episodes.
const MAX_VIDEOS: usize = 5000;
/// Cap on genres, cast, directors, links and trailers of a meta.
const MAX_TAGS: usize = 30;
/// Max options kept per catalog extra (e.g. genres).
const MAX_OPTIONS: usize = 200;
/// Cap on the extras of a catalog, and on the length of their names.
const MAX_EXTRAS: usize = 20;
const MAX_EXTRA_NAME: usize = 64;
/// Cap on a manifest's resources and types, and on those of a resource.
const MAX_LISTED: usize = 100;
/// Longest stream URL. Proxies put a whole second URL and its headers into one.
const MAX_URL: usize = 16 * 1024;
/// Trackers and peers kept per stream, and in one reply: they are read again for every row drawn.
const MAX_SOURCES: usize = 50;
const MAX_REPLY_SOURCES: usize = 2000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Resource {
    Name(String),
    Full {
        name: String,
        #[serde(default, deserialize_with = "lenient_vec")]
        types: Vec<String>,
        #[serde(default, rename = "idPrefixes")]
        id_prefixes: Option<Vec<String>>,
    },
}

impl Resource {
    pub fn name(&self) -> &str {
        match self {
            Resource::Name(n) | Resource::Full { name: n, .. } => n,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogDef {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    // Lists are lenient: addons that serialize an empty list as `null` work in Stremio.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub extra: Vec<ExtraDef>,
    /// Legacy form of `extra`.
    #[serde(default, rename = "extraSupported", deserialize_with = "lenient_vec")]
    pub extra_supported: Vec<String>,
    #[serde(default, rename = "extraRequired", deserialize_with = "lenient_vec")]
    pub extra_required: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtraDef {
    pub name: String,
    #[serde(default, rename = "isRequired")]
    pub is_required: bool,
    /// Allowed values (e.g. genres); non-string entries are dropped.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub options: Vec<String>,
}

impl CatalogDef {
    pub fn supports(&self, extra: &str) -> bool {
        self.extra.iter().any(|e| e.name == extra) || self.extra_supported.iter().chain(&self.extra_required).any(|e| e == extra)
    }

    /// Supports search and needs no other required extra (e.g. a required genre we can't supply).
    pub fn searchable(&self) -> bool {
        self.supports("search")
            && self.extra.iter().all(|e| !e.is_required || e.name == "search")
            && self.extra_required.iter().all(|e| e == "search")
    }

    /// True for catalogs that can't be browsed without an extra arg (e.g. search-only catalogs).
    pub fn requires_extra(&self) -> bool {
        self.extra.iter().any(|e| e.is_required) || !self.extra_required.is_empty()
    }

    /// Extras the user can pick a value for (`genre`, `year`, `sort`, ...): those declaring options,
    /// minus `skip`/`search` (handled elsewhere).
    pub fn pickers(&self) -> impl Iterator<Item = &ExtraDef> {
        self.extra.iter().filter(|e| !e.options.is_empty() && !matches!(e.name.as_str(), "skip" | "search"))
    }

    /// Required by the `extra` list or the legacy `extraRequired` field.
    pub fn is_required(&self, name: &str) -> bool {
        self.extra.iter().any(|e| e.name == name && e.is_required) || self.extra_required.iter().any(|n| n == name)
    }

    /// `current` kept where still a valid option, plus the first option of each required picker.
    pub fn valid_extras(&self, current: &[(String, String)]) -> Vec<(String, String)> {
        self.pickers()
            .filter_map(|e| {
                let kept = current.iter().find(|(n, v)| *n == e.name && e.options.contains(v));
                kept.cloned().or_else(|| self.is_required(&e.name).then(|| (e.name.clone(), e.options[0].clone())))
            })
            .collect()
    }

    /// Browsable on Discover: every required extra (either source) has a picker to fill it.
    pub fn discoverable(&self) -> bool {
        let required = self.extra.iter().filter(|e| e.is_required).map(|e| &e.name).chain(&self.extra_required);
        required.into_iter().all(|n| self.pickers().any(|p| p.name == *n))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default, deserialize_with = "lenient_text", skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub resources: Vec<Resource>,
    pub types: Vec<String>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub catalogs: Vec<CatalogDef>,
    /// Catalogs of other addons, served by the `addon_catalog` resource; malformed entries are dropped.
    #[serde(default, rename = "addonCatalogs", deserialize_with = "lenient_vec")]
    pub addon_catalogs: Vec<CatalogDef>,
    #[serde(default, rename = "idPrefixes")]
    pub id_prefixes: Option<Vec<String>>,
    #[serde(default, rename = "behaviorHints", deserialize_with = "lenient_hints")]
    pub behavior_hints: ManifestHints,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ManifestHints {
    #[serde(default)]
    pub configurable: bool,
    #[serde(default, rename = "configurationRequired")]
    pub configuration_required: bool,
    /// The addon declares adult content; a child-safe profile leaves it out.
    #[serde(default)]
    pub adult: bool,
}

/// Malformed hints (wrong type, non-bool flags) degrade to false instead of failing the manifest.
/// `adult` fails closed instead, since a child-safe profile relies on it: malformed hints or any value but `false`/`null` count as adult.
fn lenient_hints<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<ManifestHints, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let flag = |k: &str| v.get(k).and_then(|b| b.as_bool()).unwrap_or(false);
    let adult = !(v.is_object() || v.is_null()) || v.get("adult").is_some_and(|a| !matches!(a, serde_json::Value::Null | serde_json::Value::Bool(false)));
    Ok(ManifestHints { configurable: flag("configurable"), configuration_required: flag("configurationRequired"), adult })
}

/// `s` as semver, ignoring a leading `v` and padding a short core (`1.9` = `1.9.0`).
fn version(s: &str) -> Option<semver::Version> {
    let s = s.trim().trim_start_matches('v');
    let end = s.find(['-', '+']).unwrap_or(s.len());
    let pad = ".0".repeat(2usize.saturating_sub(s[..end].matches('.').count()));
    semver::Version::parse(&format!("{}{pad}{}", &s[..end], &s[end..])).ok()
}

/// Whether release tag `new` is strictly newer than `old` by semver order (pre-releases sort before their
/// release). A tag that isn't semver is never offered.
pub fn is_newer(new: &str, old: &str) -> bool {
    matches!((version(new), version(old)), (Some(a), Some(b)) if a > b)
}

/// [`is_newer`] for addon manifest versions, which are often not semver (`1.0.0.1`, `2024.01.15`): those fall
/// back to comparing the numeric dot parts of the core, with any `-`/`+` suffix ignored.
pub fn is_newer_addon(new: &str, old: &str) -> bool {
    if let (Some(a), Some(b)) = (version(new), version(old)) {
        return a > b;
    }
    let core = |v: &str| v.trim().trim_start_matches('v').split(['-', '+']).next()?.split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<Vec<_>>>();
    match (core(new), core(old)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

impl Manifest {
    pub fn has_resource(&self, name: &str) -> bool {
        self.resources.iter().any(|r| r.name() == name)
    }

    /// Whether the addon serves `res` for type `kind` and id `id`. A resource's own `types` / `idPrefixes`
    /// replace the manifest-wide ones; absent or empty, the manifest's apply.
    pub fn serves(&self, res: &str, kind: &str, id: &str) -> bool {
        self.resources.iter().filter(|r| r.name() == res).any(|r| {
            let (types, prefixes) = match r {
                Resource::Full { types, id_prefixes, .. } => (if types.is_empty() { &self.types } else { types }, id_prefixes.as_ref().filter(|p| !p.is_empty()).or(self.id_prefixes.as_ref())),
                Resource::Name(_) => (&self.types, self.id_prefixes.as_ref()),
            };
            types.iter().any(|t| t == kind) && prefixes.is_none_or(|ps| ps.iter().any(|p| id.starts_with(p.as_str())))
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MetaPreview {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    /// Wide backdrop image, used for the hero banner.
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Year or year range shown under the card, e.g. "2022–".
    #[serde(default, rename = "releaseInfo", deserialize_with = "lenient_text")]
    pub release_info: Option<String>,
    /// Duration from the catalog, available before the details are fetched.
    #[serde(default, deserialize_with = "lenient_text")]
    pub runtime: Option<String>,
    /// Shown as the card's rating badge.
    #[serde(default, rename = "imdbRating", deserialize_with = "lenient_text")]
    pub imdb_rating: Option<String>,
    /// Title artwork shown in place of the name on the Home banner.
    #[serde(default, deserialize_with = "lenient_text")]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default, deserialize_with = "lenient_text")]
    pub poster: Option<String>,
    /// Wide backdrop image shown behind the detail header.
    #[serde(default, deserialize_with = "lenient_text")]
    pub background: Option<String>,
    /// Title artwork shown in place of the name.
    #[serde(default, deserialize_with = "lenient_text")]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    pub description: Option<String>,
    #[serde(default, rename = "releaseInfo", deserialize_with = "lenient_text")]
    pub release_info: Option<String>,
    /// e.g. "118 min".
    #[serde(default, deserialize_with = "lenient_text")]
    pub runtime: Option<String>,
    #[serde(default, rename = "imdbRating", deserialize_with = "lenient_text")]
    pub imdb_rating: Option<String>,
    /// Also filled from the legacy `genre` field.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub genres: Vec<String>,
    #[serde(default, deserialize_with = "lenient_vec", skip_serializing)]
    genre: Vec<String>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub cast: Vec<String>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub director: Vec<String>,
    /// Only links with an http(s) URL are kept (Stremio's own `stremio://` links are dropped).
    #[serde(default, deserialize_with = "lenient_vec")]
    pub links: Vec<Link>,
    /// Episodes of a series; malformed entries are dropped.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub videos: Vec<Video>,
    /// YouTube trailers (`trailerStreams`, else legacy `trailers`); each has a valid `ytId` and nothing else to play.
    #[serde(default, rename = "trailerStreams", deserialize_with = "lenient_vec")]
    pub trailers: Vec<Stream>,
    #[serde(default, rename = "trailers", deserialize_with = "lenient_vec", skip_serializing)]
    legacy_trailers: Vec<LegacyTrailer>,
}

/// Legacy `trailers` entry: `{"source": "<ytId>", "type": "Trailer"}`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
struct LegacyTrailer {
    source: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Link {
    pub name: String,
    #[serde(default)]
    pub category: String,
    pub url: String,
}

/// One video of a meta, e.g. a series episode. Its `id` (often `tt…:S:E`) is what streams are requested for.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Video {
    pub id: String,
    #[serde(default, alias = "name")]
    pub title: Option<String>,
    #[serde(default)]
    pub season: Option<u32>,
    #[serde(default)]
    pub episode: Option<u32>,
    /// ISO 8601 release date.
    #[serde(default)]
    pub released: Option<String>,
    /// Episode still image URL.
    #[serde(default)]
    pub thumbnail: Option<String>,
}

fn lenient_vec<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let items = v.as_array().map(|a| a.as_slice()).unwrap_or_default();
    Ok(items.iter().take(MAX_VIDEOS).filter_map(|v| T::deserialize(v).ok()).collect())
}

/// A string (or number, e.g. `"imdbRating": 7.8`); anything else becomes `None` instead of failing the meta.
fn lenient_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Stream {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, rename = "infoHash")]
    pub info_hash: Option<String>,
    #[serde(default, rename = "fileIdx")]
    pub file_idx: Option<usize>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// e.g. "tracker:<url>", "dht:<hash>"; "peer:<host:port>" is a local extension.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub sources: Vec<String>,
    /// Page to open in the browser instead of playing; only http(s) is kept.
    #[serde(default, rename = "externalUrl")]
    pub external_url: Option<String>,
    /// YouTube video id, played through mpv's yt-dlp hook.
    #[serde(default, rename = "ytId")]
    pub yt_id: Option<String>,
    #[serde(default, rename = "behaviorHints", deserialize_with = "behavior_hints", skip_serializing)]
    pub hints: BehaviorHints,
    /// Name of the addon that served the stream (set by the client, not the addon).
    #[serde(skip)]
    pub addon: String,
}

/// The parts of a stream's `behaviorHints` this client uses.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BehaviorHints {
    /// `bingeGroup`: streams sharing one come from the same source/quality, so the next episode can autoplay it.
    pub binge_group: Option<String>,
    /// `proxyHeaders.request`: headers the stream URL needs (e.g. a debrid User-Agent), each passing [`valid_header`].
    pub request_headers: Vec<(String, String)>,
    /// `proxyHeaders.response` `Content-Type` naming a streaming manifest: the mpv demuxer to force (`hls`/`dash`).
    /// Other response headers are ignored: mpv sniffs content and has no use for them.
    pub demuxer: Option<&'static str>,
    /// `notWebReady`: Stremio-web needs the streaming server's proxy for it; mpv plays it directly.
    pub not_web_ready: bool,
    pub filename: Option<String>,
    /// `videoSize` in bytes.
    pub video_size: Option<u64>,
    /// `videoHash`: OpenSubtitles hash of the file (16 hex digits).
    pub video_hash: Option<String>,
    /// `skip`: local extension, validated by [`parse_skips`].
    pub skip: Vec<Skip>,
}

/// Which part of an episode a [`Skip`] covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SkipKind {
    Intro,
    Recap,
    Credits,
}

impl SkipKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Intro => mark("Skip intro"),
            Self::Recap => mark("Skip recap"),
            Self::Credits => mark("Skip credits"),
        }
    }
}

/// A span (seconds) the viewer can jump over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Skip {
    pub kind: SkipKind,
    pub start: f64,
    pub end: f64,
}

const MAX_SKIPS: usize = 10;
const MAX_SKIP_SECS: f64 = 15.0 * 60.0;

/// `[{type: "intro"|"recap"|"credits", start, end}]` in seconds. Invalid entries (unknown type, non-finite,
/// `start < 0`, `end <= start`, longer than 15 min) are dropped; at most 10 are kept.
pub fn parse_skips(v: &serde_json::Value) -> Vec<Skip> {
    let items = v.as_array().map(|a| a.as_slice()).unwrap_or_default();
    items
        .iter()
        .filter_map(|x| {
            let kind = match x.get("type")?.as_str()? {
                "intro" => SkipKind::Intro,
                "recap" => SkipKind::Recap,
                "credits" => SkipKind::Credits,
                _ => return None,
            };
            let (start, end) = (x.get("start")?.as_f64()?, x.get("end")?.as_f64()?);
            (start.is_finite() && end.is_finite() && start >= 0.0 && start < end && end - start <= MAX_SKIP_SECS).then_some(Skip { kind, start, end })
        })
        .take(MAX_SKIPS)
        .collect()
}

/// TheIntroDB query for a play key (`movie:tt1` or `series:tt1:<season>:<episode>`); only IMDb ids are looked up.
pub fn introdb_query(key: &str, dur: f64) -> Option<Vec<(&'static str, String)>> {
    let (kind, id) = crate::key::split(key)?;
    let (id, episode) = match (kind, &id.split(':').collect::<Vec<_>>()[..]) {
        ("movie", &[id]) => (id, None),
        ("series", &[id, s, e]) => (id, Some((s.parse::<u32>().ok()?, e.parse::<u32>().ok()?))),
        _ => return None,
    };
    let digits = id.strip_prefix("tt")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // The duration picks the matching release (theatrical, extended, ...).
    let mut query = vec![("imdb_id", id.to_string()), ("duration_ms", ((dur * 1000.0) as u64).to_string())];
    if let Some((s, e)) = episode {
        query.extend([("season", s.to_string()), ("episode", e.to_string())]);
    }
    Some(query)
}

/// Spans of a TheIntroDB `/media` body, checked like addon ones. A null start is the beginning, a null end the
/// end of the file; `end` is capped at `dur` so a timestamp from a longer release can't seek past the end.
pub fn parse_introdb(v: &serde_json::Value, dur: f64) -> Vec<Skip> {
    let spans = ["intro", "recap", "credits"].iter().flat_map(|kind| {
        let items = v.get(kind).and_then(|a| a.as_array()).map(|a| a.as_slice()).unwrap_or_default();
        items.iter().map(move |x| {
            let end = x.get("end_ms").and_then(|e| e.as_f64()).map_or(dur, |e| (e / 1000.0).min(dur));
            serde_json::json!({"type": kind, "start": x.get("start_ms").and_then(|s| s.as_f64()).unwrap_or(0.0) / 1000.0, "end": end})
        })
    });
    parse_skips(&serde_json::Value::Array(spans.collect()))
}

const MAX_HEADERS: usize = 32;

/// Addon request header check: the name is an RFC 7230 token, the value printable ASCII (so no CR/LF/NUL
/// header injection), both length-capped, and never a header that frames or routes the request.
pub fn valid_header(name: &str, value: &str) -> bool {
    const RESERVED: [&str; 10] = ["host", "content-length", "transfer-encoding", "connection", "te", "upgrade", "trailer", "keep-alive", "proxy-connection", "range"];
    let tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    (1..=128).contains(&name.len())
        && name.bytes().all(tchar)
        && !RESERVED.iter().any(|r| name.eq_ignore_ascii_case(r))
        && value.len() <= MAX_LONG_TEXT
        && value.bytes().all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
}

/// Typed fields of `behaviorHints`; anything malformed is ignored, never fatal.
fn behavior_hints<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BehaviorHints, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    let headers = v.pointer("/proxyHeaders/request").and_then(|h| h.as_object()).into_iter().flatten();
    let content_type = v
        .pointer("/proxyHeaders/response")
        .and_then(|h| h.as_object())
        .and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")))
        .and_then(|(k, x)| Some(x.as_str()?.trim().split(';').next()?.trim().to_ascii_lowercase()).filter(|t| valid_header(k, t)));
    Ok(BehaviorHints {
        demuxer: match content_type.as_deref() {
            Some("application/vnd.apple.mpegurl" | "application/x-mpegurl" | "audio/mpegurl" | "audio/x-mpegurl") => Some("hls"),
            Some("application/dash+xml") => Some("dash"),
            _ => None,
        },
        not_web_ready: v.get("notWebReady").and_then(|x| x.as_bool()).unwrap_or(false),
        binge_group: text("bingeGroup"),
        request_headers: headers
            .filter_map(|(k, x)| Some((k.clone(), x.as_str()?.trim().to_string())))
            .filter(|(k, x)| valid_header(k, x))
            .take(MAX_HEADERS)
            .collect(),
        filename: text("filename"),
        video_size: v.get("videoSize").and_then(|x| x.as_u64()),
        video_hash: text("videoHash").filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit())).map(|h| h.to_ascii_lowercase()),
        skip: v.get("skip").map(parse_skips).unwrap_or_default(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Subtitle {
    #[serde(default, deserialize_with = "lenient_text")]
    pub id: Option<String>,
    pub url: String,
    pub lang: String,
}

/// What the player should open for a stream.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayTarget {
    Http(Url),
    Magnet(String, Option<usize>),
}

impl Stream {
    /// Playable source string (http URL or magnet with BEP 53 file index).
    pub fn source(&self) -> Option<String> {
        Some(match self.target()? {
            PlayTarget::Http(u) => u.to_string(),
            PlayTarget::Magnet(m, Some(idx)) => magnet_with_file(&m, idx),
            PlayTarget::Magnet(m, None) => m,
        })
    }

    pub fn target(&self) -> Option<PlayTarget> {
        // An unplayable `url` falls back to `infoHash`, then `ytId`.
        if let Some(u) = &self.url {
            let t = if is_magnet(u) {
                parse_magnet_hash(u).map(|_| PlayTarget::Magnet(u.trim().into(), self.file_idx))
            } else {
                safe_http_url(u).map(PlayTarget::Http)
            };
            if t.is_some() {
                return t;
            }
        }
        let Some(hash) = self.info_hash.as_deref().filter(|h| is_info_hash(h)) else {
            return self.yt_id.as_deref().and_then(youtube_url).map(PlayTarget::Http);
        };
        let mut magnet = format!("magnet:?xt=urn:btih:{}", hash.to_ascii_lowercase());
        for s in &self.sources {
            if let Some(tr) = s.strip_prefix("tracker:").and_then(tracker_url) {
                magnet.push_str("&tr=");
                magnet.push_str(&url::form_urlencoded::byte_serialize(tr.as_str().as_bytes()).collect::<String>());
            } else if let Some(p) = s.strip_prefix("peer:").and_then(|p| p.parse::<std::net::SocketAddr>().ok()) {
                magnet.push_str(&format!("&x.pe={p}"));
            }
        }
        Some(PlayTarget::Magnet(magnet, self.file_idx))
    }
}

/// Flag emoji (regional-indicator pairs) as their two-letter country code, e.g. "🇮🇹" -> "IT".
/// egui has no flag glyphs, so addon language flags would otherwise render as boxes.
// shortcut: tag-sequence flags (England, Scotland) pass through unchanged; map them if addons use them.
pub fn flags_to_codes(s: &str) -> String {
    let ri = |c: char| (0x1F1E6..=0x1F1FF).contains(&(c as u32)).then(|| char::from(b'A' + (c as u32 - 0x1F1E6) as u8));
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match (ri(c), it.peek().copied().and_then(ri)) {
            (Some(a), Some(b)) => {
                it.next();
                out.extend([a, b]);
                if it.peek().copied().and_then(ri).is_some() {
                    out.push(' ');
                }
            }
            (Some(a), None) => out.push(a),
            _ => out.push(c),
        }
    }
    out
}

// ---------- sanitization ----------

/// Strip control characters (keeps newlines/tabs), trim, and cap length.
pub fn sanitize_text(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Only plain http/https URLs with a host are allowed (no file:, javascript:, data:, ...).
pub fn safe_http_url(s: &str) -> Option<Url> {
    let u = Url::parse(s.trim()).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())).then_some(u)
}

/// Announce URL of a `tracker:` source: http(s), or udp as most public trackers are.
fn tracker_url(s: &str) -> Option<Url> {
    let u = Url::parse(s.trim()).ok()?;
    (matches!(u.scheme(), "http" | "https" | "udp") && u.host_str().is_some_and(|h| !h.is_empty())).then_some(u)
}

/// Watch URL of a YouTube video id (11 chars of `[A-Za-z0-9_-]`); `None` for anything else.
pub fn youtube_url(id: &str) -> Option<Url> {
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then(|| Url::parse(&format!("https://www.youtube.com/watch?v={id}")).unwrap())
}

/// True only for the exact URL [`youtube_url`] builds, so yt-dlp never runs on arbitrary addon URLs.
pub fn is_youtube(source: &str) -> bool {
    source.strip_prefix("https://www.youtube.com/watch?v=").and_then(youtube_url).is_some_and(|u| u.as_str() == source)
}

pub fn is_info_hash(h: &str) -> bool {
    h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Recognize the scheme even on invalid magnets so they are never opened as file paths.
pub(crate) fn is_magnet(s: &str) -> bool {
    s.trim_start().get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
}

/// Info hash of a magnet: 40 hex digits (lowercased) or the 32-character base32 form (uppercase, as librqbit reads it).
pub fn parse_magnet_hash(m: &str) -> Option<String> {
    // Magnet::parse also takes a bare 40-hex hash, which isn't a magnet.
    let id = librqbit::Magnet::parse(m).ok().filter(|_| !is_info_hash(m))?.as_id20()?;
    // Same form as the btih Magnet::parse kept (the last one): 32 chars is base32.
    let u = Url::parse(m).ok()?;
    let (_, last) = u.query_pairs().filter(|(k, v)| k == "xt" && v.starts_with("urn:btih:")).last()?;
    Some(if last.len() == "urn:btih:".len() + 32 { data_encoding::BASE32.encode(&id.0) } else { id.as_string() })
}

/// Replace all file selections without re-encoding trackers or the display name.
pub fn magnet_with_file(magnet: &str, index: usize) -> String {
    let (head, fragment) = magnet.split_at(magnet.find('#').unwrap_or(magnet.len()));
    let (prefix, query) = head.split_at(head.find('?').map_or(head.len(), |i| i + 1));
    let mut out = String::from(prefix);
    for pair in query.split('&') {
        let key = pair.split_once('=').map_or(pair, |(key, _)| key);
        if !percent_encoding::percent_decode_str(key).eq(*b"so") {
            out.push_str(pair);
            out.push('&');
        }
    }
    out.push_str(&format!("so={index}{fragment}"));
    out
}

/// The display name (`dn`) of a magnet link, sanitized; `None` without one.
pub fn magnet_name(m: &str) -> Option<String> {
    let u = Url::parse(m.trim()).ok()?;
    let (_, name) = u.query_pairs().find(|(k, _)| k == "dn")?;
    // One line: it becomes the player's title.
    let name = sanitize_text(&name, MAX_TEXT).split_whitespace().collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some(name)
}

/// Peer hints (`x.pe=host:port`) embedded in a magnet link.
pub fn magnet_peers(m: &str) -> Vec<std::net::SocketAddr> {
    Url::parse(m)
        .map(|u| u.query_pairs().filter(|(k, _)| k == "x.pe").filter_map(|(_, v)| v.parse().ok()).collect())
        .unwrap_or_default()
}

fn opt_text(s: &mut Option<String>, max: usize) {
    *s = s.as_deref().map(|v| sanitize_text(v, max)).filter(|v| !v.is_empty());
}

fn opt_url(s: &mut Option<String>) {
    *s = s.as_deref().and_then(safe_http_url).map(String::from);
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_TEXT && !s.chars().any(|c| c.is_control() || c == '/')
}

/// Hosts for which local addon install links default to plain HTTP.
pub(crate) fn local_addon_host(u: &Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// A phone or TV resolves loopback on itself. Reject alternate spellings too,
/// without changing the transport used to install an addon on this computer.
pub(crate) fn device_url(source: &str) -> Option<Url> {
    let u = safe_http_url(source)?;
    let local = local_addon_host(&u) || match u.host()? {
        url::Host::Domain("localhost.") => true,
        url::Host::Ipv6(ip) => ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback()),
        _ => false,
    };
    (!local).then_some(u)
}

/// The `stremio://` install link for an https manifest URL (what a phone's Stremio opens).
/// `None` unless the link parses back to the same URL, and for loopback hosts a phone cannot reach.
pub fn install_link(manifest_url: &str) -> Option<String> {
    let u = device_url(manifest_url)?;
    let link = format!("stremio://{}", u.as_str().split_once("://")?.1);
    (parse_deep_link(&link) == Some(DeepLink::Addon(u))).then_some(link)
}

/// A `stremio://` link from the OS (browser, other apps).
#[derive(Debug, PartialEq)]
pub enum DeepLink {
    /// `stremio://<host>/…/manifest.json`: the addon's https manifest URL (http for loopback hosts).
    Addon(Url),
    /// `stremio:///detail/<type>/<id>[/<video id>]`, segments percent-decoded.
    Detail { kind: String, id: String, video: Option<String> },
}

/// Parse a `stremio://` link; `None` for anything else or invalid parts.
pub fn parse_deep_link(s: &str) -> Option<DeepLink> {
    let s = s.trim();
    // Schemes are case-insensitive.
    let rest = s.get(..10).filter(|p| p.eq_ignore_ascii_case("stremio://")).map(|_| &s[10..])?;
    if let Some(path) = rest.strip_prefix('/') {
        let seg = path.split(['?', '#']).next()?.split('/')
            .map(|p| percent_encoding::percent_decode_str(p).decode_utf8().map(|s| s.into_owned()))
            .collect::<Result<Vec<_>, _>>().ok()?;
        return match seg.as_slice() {
            [d, kind, id, video @ ..] if d == "detail" && video.len() <= 1 && [kind, id].into_iter().chain(video).all(|p| valid_id(p) && sanitize_text(p, MAX_TEXT) == *p) => {
                Some(DeepLink::Detail { kind: kind.clone(), id: id.clone(), video: video.first().cloned() })
            }
            _ => None,
        };
    }
    let u = safe_http_url(&format!("https://{rest}"))?;
    if !u.path().ends_with("/manifest.json") || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    // Local addons (the SDK's own landing page links) serve plain http.
    let scheme = if local_addon_host(&u) { "http" } else { "https" };
    safe_http_url(&format!("{scheme}://{rest}")).map(DeepLink::Addon)
}

fn from_json<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    ensure!(body.len() <= MAX_BODY, "response too large ({} bytes)", body.len());
    serde_json::from_slice(body).context("malformed addon response")
}

// ---------- parsers ----------

pub fn parse_manifest(body: &[u8]) -> Result<Manifest> {
    let mut m: Manifest = from_json(body)?;
    ensure!(valid_id(&m.id), "manifest: invalid id");
    m.name = sanitize_text(&m.name, MAX_TEXT);
    m.version = sanitize_text(&m.version, 64);
    ensure!(!m.name.is_empty(), "manifest: empty name");
    ensure!(!m.version.is_empty(), "manifest: empty version");
    ensure!(!m.resources.is_empty(), "manifest: no resources");
    ensure!(!m.types.is_empty(), "manifest: no types");
    let cap = |types: &mut Vec<String>| {
        types.retain(|t| t.len() <= MAX_TEXT);
        types.truncate(MAX_LISTED);
    };
    cap(&mut m.types);
    m.resources.truncate(MAX_LISTED);
    for r in &mut m.resources {
        if let Resource::Full { types, .. } = r {
            cap(types);
        }
    }
    opt_text(&mut m.description, MAX_LONG_TEXT);
    opt_url(&mut m.logo);
    m.catalogs.retain(|c| valid_id(&c.id) && valid_id(&c.kind));
    m.catalogs.truncate(100);
    m.addon_catalogs.retain(|c| valid_id(&c.id) && valid_id(&c.kind));
    m.addon_catalogs.truncate(100);
    for c in &mut m.addon_catalogs {
        opt_text(&mut c.name, MAX_TEXT);
    }
    for c in &mut m.catalogs {
        opt_text(&mut c.name, MAX_TEXT);
        // Dropped rather than cleaned: the name goes back to the addon in requests.
        c.extra.retain(|e| !e.name.is_empty() && e.name.len() <= MAX_EXTRA_NAME && sanitize_text(&e.name, MAX_EXTRA_NAME) == e.name);
        c.extra.truncate(MAX_EXTRAS);
        for e in &mut c.extra {
            e.options = e.options.iter().map(|o| sanitize_text(o, 64)).filter(|o| !o.is_empty()).take(MAX_OPTIONS).collect();
        }
    }
    Ok(m)
}

/// One installable addon listed by an `addon_catalog` resource.
#[derive(Debug, Clone, PartialEq)]
pub struct AddonEntry {
    pub transport_url: String,
    pub manifest: Manifest,
}

/// `{"addons": [{transportUrl, manifest}]}`; entries with a non-http(s) URL or an invalid manifest are dropped.
pub fn parse_addon_catalog(body: &[u8]) -> Result<Vec<AddonEntry>> {
    #[derive(Deserialize)]
    struct R {
        addons: Vec<serde_json::Value>,
    }
    let r: R = from_json(body)?;
    Ok(r.addons
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|v| {
            let url = v.get("transportUrl")?.as_str()?;
            addon_base(url).ok()?;
            let manifest = parse_manifest(&serde_json::to_vec(v.get("manifest")?).ok()?).ok()?;
            // Normalized form: the URL parser drops tabs and newlines, so they never reach the UI or the DB.
            Some(AddonEntry { transport_url: safe_http_url(url)?.into(), manifest })
        })
        .collect())
}

fn clean_preview(mut p: MetaPreview) -> Option<MetaPreview> {
    if !valid_id(&p.id) || !valid_id(&p.kind) {
        return None;
    }
    p.name = sanitize_text(&p.name, MAX_TEXT);
    opt_url(&mut p.poster);
    opt_url(&mut p.background);
    opt_text(&mut p.description, MAX_LONG_TEXT);
    opt_text(&mut p.release_info, 64);
    opt_text(&mut p.runtime, 64);
    opt_text(&mut p.imdb_rating, 16);
    opt_url(&mut p.logo);
    p.genres = p.genres.iter().map(|s| sanitize_text(s, MAX_TEXT)).filter(|s| !s.is_empty()).take(MAX_TAGS).collect();
    (!p.name.is_empty()).then_some(p)
}

pub fn parse_catalog(body: &[u8]) -> Result<Vec<MetaPreview>> {
    #[derive(Deserialize)]
    struct R {
        metas: Vec<serde_json::Value>,
    }
    let r: R = from_json(body)?;
    // Drop individual malformed entries instead of failing the whole catalog.
    Ok(r.metas
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|v| serde_json::from_value(v).ok())
        .filter_map(clean_preview)
        .collect())
}

pub fn parse_meta(body: &[u8]) -> Result<Meta> {
    #[derive(Deserialize)]
    struct R {
        meta: Meta,
    }
    let mut m = from_json::<R>(body)?.meta;
    ensure!(valid_id(&m.id) && valid_id(&m.kind), "meta: invalid id/type");
    m.name = sanitize_text(&m.name, MAX_TEXT);
    ensure!(!m.name.is_empty(), "meta: empty name");
    opt_url(&mut m.poster);
    opt_url(&mut m.background);
    opt_url(&mut m.logo);
    opt_text(&mut m.description, MAX_LONG_TEXT);
    opt_text(&mut m.release_info, 64);
    opt_text(&mut m.runtime, 64);
    opt_text(&mut m.imdb_rating, 16);
    if m.genres.is_empty() {
        m.genres = std::mem::take(&mut m.genre);
    }
    m.genre.clear();
    for list in [&mut m.genres, &mut m.cast, &mut m.director] {
        *list = list.iter().map(|s| sanitize_text(s, MAX_TEXT)).filter(|s| !s.is_empty()).take(MAX_TAGS).collect();
    }
    m.links = std::mem::take(&mut m.links)
        .into_iter()
        .filter_map(|mut l| {
            l.url = safe_http_url(&l.url)?.into();
            l.name = sanitize_text(&l.name, MAX_TEXT);
            l.category = sanitize_text(&l.category, 64);
            (!l.name.is_empty()).then_some(l)
        })
        .take(MAX_TAGS)
        .collect();
    // Playback advances from the first occurrence of an ID. A repeat can loop back to the same episode.
    let mut seen = std::collections::HashSet::new();
    m.videos.retain(|v| valid_id(&v.id) && seen.insert(v.id.clone()));
    for v in &mut m.videos {
        opt_text(&mut v.title, MAX_TEXT);
        opt_text(&mut v.released, 64);
        opt_url(&mut v.thumbnail);
    }
    // Only the YouTube id is kept, so a trailer can never play an arbitrary URL or torrent.
    let keep = |list: Vec<Stream>| -> Vec<Stream> {
        list.into_iter()
            .filter(|t| t.yt_id.as_deref().and_then(youtube_url).is_some())
            .map(|t| Stream { title: t.title.map(|x| sanitize_text(&x, MAX_TEXT)).filter(|x| !x.is_empty()), yt_id: t.yt_id, ..Default::default() })
            .take(MAX_TAGS)
            .collect()
    };
    m.trailers = keep(std::mem::take(&mut m.trailers));
    if m.trailers.is_empty() {
        m.trailers = keep(m.legacy_trailers.drain(..).map(|t| Stream { yt_id: Some(t.source), title: t.kind, ..Default::default() }).collect());
    }
    m.legacy_trailers.clear();
    Ok(m)
}

pub fn parse_streams(body: &[u8]) -> Result<Vec<Stream>> {
    #[derive(Deserialize)]
    struct R {
        streams: Vec<serde_json::Value>,
    }
    let r: R = from_json(body)?;
    let mut sources = MAX_REPLY_SOURCES;
    Ok(r.streams
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|v| serde_json::from_value::<Stream>(v).ok())
        .filter_map(|mut s| {
            opt_text(&mut s.name, MAX_TEXT);
            opt_text(&mut s.title, MAX_LONG_TEXT);
            opt_text(&mut s.description, MAX_LONG_TEXT);
            opt_text(&mut s.hints.binge_group, MAX_TEXT);
            // Shown on one line of the stream row.
            s.hints.filename = s.hints.filename.map(|f| f.replace(['\n', '\t'], " "));
            opt_text(&mut s.hints.filename, MAX_TEXT);
            opt_url(&mut s.external_url);
            s.url.take_if(|u| u.len() > MAX_URL);
            s.sources.truncate(MAX_SOURCES.min(sources));
            sources -= s.sources.len();
            (s.target().is_some() || s.external_url.is_some()).then_some(s)
        })
        .collect())
}

pub fn parse_subtitles(body: &[u8]) -> Result<Vec<Subtitle>> {
    #[derive(Deserialize)]
    struct R {
        subtitles: Vec<serde_json::Value>,
    }
    let r: R = from_json(body)?;
    Ok(r.subtitles
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|v| serde_json::from_value::<Subtitle>(v).ok())
        .filter_map(|mut s| {
            s.url = safe_http_url(&s.url)?.into();
            s.lang = sanitize_text(&s.lang, 16);
            opt_text(&mut s.id, MAX_TEXT);
            Some(s)
        })
        .collect())
}

/// Largest poster side accepted; GPU texture limits can be as low as 2048 and egui_glow asserts on them.
pub const MAX_POSTER_SIDE: u32 = 2048;

/// Reject posters that aren't a decodable image or whose dimensions (not byte size) are too big,
/// since a few-KB image can declare huge dimensions.
pub fn check_poster(body: &[u8]) -> Result<()> {
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(body)).with_guessed_format()?.into_dimensions()?;
    ensure!(w > 0 && h > 0 && w <= MAX_POSTER_SIDE && h <= MAX_POSTER_SIDE, "poster too large: {w}x{h}");
    Ok(())
}

const DEFAULT_UA: &str = "stremflix-rs";
pub const MAX_UA_LEN: usize = 200;
static USER_AGENT: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// Trimmed custom User-Agent if header-safe (printable ASCII, at most `MAX_UA_LEN`); empty means the default.
pub fn valid_user_agent(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() <= MAX_UA_LEN && s.bytes().all(|b| (0x20..0x7f).contains(&b))).then(|| s.to_string())
}

/// Use `ua` (already validated) for addon and download requests made from now on.
pub fn set_user_agent(ua: &str) {
    *USER_AGENT.write().unwrap_or_else(|e| e.into_inner()) = ua.to_string();
}

pub fn user_agent() -> String {
    let ua = USER_AGENT.read().unwrap_or_else(|e| e.into_inner());
    if ua.is_empty() { DEFAULT_UA.to_string() } else { ua.clone() }
}

#[cfg(test)]
mod user_agent_tests {
    use super::*;

    #[test]
    fn user_agent_validation() {
        assert_eq!(valid_user_agent("  Mozilla/5.0 (X11) ").as_deref(), Some("Mozilla/5.0 (X11)"));
        assert_eq!(valid_user_agent("").as_deref(), Some(""));
        assert!(valid_user_agent("a\r\nX-Evil: 1").is_none());
        assert!(valid_user_agent("caf\u{e9}").is_none());
        assert!(valid_user_agent(&"a".repeat(MAX_UA_LEN + 1)).is_none());
    }
}

/// Replaced only between profile runtimes. Never log it: it can hold credentials.
static PROXY: std::sync::RwLock<Option<Url>> = std::sync::RwLock::new(None);

pub fn set_proxy(url: Option<Url>) {
    *PROXY.write().unwrap() = url;
}

pub fn proxy() -> Option<Url> {
    PROXY.read().unwrap().clone()
}

/// Proxy URL for `kind` ("" = off, "http", "socks5") and `addr` (`host:port`), with credentials percent-encoded.
/// Errors never echo the input, which may hold a password.
pub fn proxy_url(kind: &str, addr: &str, user: &str, pass: &str) -> std::result::Result<Option<Url>, &'static str> {
    // socks5h: DNS goes through the proxy too, so lookups don't leak around a VPN.
    let scheme = match kind {
        "" => return Ok(None),
        "http" => "http",
        "socks5" => "socks5h",
        _ => return Err("unknown proxy type"),
    };
    let (host, port) = addr.trim().rsplit_once(':').ok_or("use host:port")?;
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control() || "/?#@\\".contains(c)) {
        return Err("invalid proxy host");
    }
    let port: u16 = port.parse().ok().filter(|&p| p != 0).ok_or("proxy port must be 1-65535")?;
    let mut url = Url::parse(&format!("{scheme}://{host}:{port}")).map_err(|_| "invalid proxy host")?;
    if !user.is_empty() || !pass.is_empty() {
        // Pre-encoded: `Url` leaves a literal `%` alone, so a password like `%41` would decode to `A`.
        // Only userinfo delimiters: librqbit/mpv take the raw string, so `- _ . ~` must not become `%2D` etc.
        const USERINFO: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS.add(b' ').add(b':').add(b'@').add(b'/').add(b'?').add(b'#').add(b'[').add(b']').add(b'\\').add(b'%').add(b'"').add(b'<').add(b'>').add(b'`').add(b'{').add(b'}').add(b'|').add(b'^');
        let enc = |s: &str| percent_encoding::utf8_percent_encode(s, USERINFO).to_string();
        url.set_username(&enc(user)).map_err(|_| "invalid proxy username")?;
        url.set_password((!pass.is_empty()).then(|| enc(pass)).as_deref()).map_err(|_| "invalid proxy password")?;
    }
    Ok(Some(url))
}

/// `b` routed through [`PROXY`], except loopback (the local torrent stream, local addons).
pub fn with_proxy(b: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
    let Some(url) = proxy() else { return Ok(b) };
    let p = reqwest::Proxy::all(url.as_str()).map_err(|_| anyhow::anyhow!("invalid proxy setting"))?;
    Ok(b.proxy(p.no_proxy(reqwest::NoProxy::from_string("localhost,127.0.0.1,::1"))))
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    #[test]
    fn builds_and_validates() {
        assert_eq!(proxy_url("", "junk", "", ""), Ok(None));
        let u = |k, a, us, p| proxy_url(k, a, us, p).unwrap().unwrap().to_string();
        assert_eq!(u("http", "proxy.lan:3128", "", ""), "http://proxy.lan:3128/");
        assert_eq!(u("socks5", " 10.0.0.1:1080 ", "", ""), "socks5h://10.0.0.1:1080");
        assert_eq!(u("socks5", "[::1]:1080", "", ""), "socks5h://[::1]:1080");
        let url = proxy_url("http", "p:8080", "us er@x", "p:@/#%41?é").unwrap().unwrap();
        assert_eq!(url.as_str(), "http://us%20er%40x:p%3A%40%2F%23%2541%3F%C3%A9@p:8080/");
        let dec = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8().unwrap().into_owned();
        assert_eq!((dec(url.username()), dec(url.password().unwrap())), ("us er@x".into(), "p:@/#%41?é".into()));
        assert_eq!(u("socks5", "h:1", "", "pw"), "socks5h://:pw@h:1");
        assert_eq!(u("socks5", "h:1", "my-user", "my-pass_.~!"), "socks5h://my-user:my-pass_.~!@h:1");
        for (k, a) in [("ftp", "h:1"), ("http", "h"), ("http", ":80"), ("http", "h:0"), ("http", "h:65536"), ("http", "h:x"), ("http", "a b:80"), ("http", "h\n:80"), ("http", "u@h:80"), ("http", "h/x:80"), ("http", "a:b:80")] {
            assert!(proxy_url(k, a, "", "").is_err(), "{k} {a}");
        }
    }
}

#[cfg(test)]
mod configure_tests {
    use super::*;

    #[test]
    fn install_link_roundtrips() {
        let l = install_link("https://a.example/x/manifest.json").unwrap();
        assert_eq!(l, "stremio://a.example/x/manifest.json");
        assert_eq!(parse_deep_link(&l), Some(DeepLink::Addon(Url::parse("https://a.example/x/manifest.json").unwrap())));
        assert_eq!(install_link("file:///x"), None);
    }

    #[test]
    fn install_link_only_when_it_roundtrips() {
        // Plain http would come back as https.
        assert_eq!(install_link("http://192.168.1.5/manifest.json"), None);
        // Query and fragment are rejected by parse_deep_link.
        assert_eq!(install_link("https://a/manifest.json?x=1"), None);
        assert_eq!(install_link("https://a/manifest.json#f"), None);
        // A phone cannot reach loopback.
        assert_eq!(install_link("http://127.0.0.1:7070/manifest.json"), None);
        assert_eq!(install_link("https://localhost/manifest.json"), None);
        assert_eq!(install_link("https://localhost./manifest.json"), None);
        assert_eq!(install_link("https://[::ffff:127.0.0.2]/manifest.json"), None);
        assert!(install_link("https://localhost.example/manifest.json").is_some());
    }

    #[test]
    fn introdb_query_needs_an_imdb_id() {
        let q = introdb_query("series:tt0903747:1:2", 3000.5).unwrap();
        assert_eq!(q, [("imdb_id", "tt0903747".into()), ("duration_ms", "3000500".into()), ("season", "1".into()), ("episode", "2".into())]);
        assert_eq!(introdb_query("movie:tt1", 60.0).unwrap().len(), 2);
        for bad in ["movie:kitsu1", "movie:tt", "movie:tt1x", "series:tt1", "series:tt1:a:1", "series:kitsu:1:2", "trailer:abc", "channel:tt1"] {
            assert_eq!(introdb_query(bad, 60.0), None, "{bad}");
        }
    }

    #[test]
    fn introdb_nulls_mean_file_edges() {
        let s = |j: &str| parse_introdb(&serde_json::from_str(j).unwrap(), 3000.0);
        let body = r#"{"tvdb_id":1,"type":"tv","intro":[{"start_ms":null,"end_ms":40000}],"recap":[{"start_ms":50000,"end_ms":60000}],"credits":[{"start_ms":2900000,"end_ms":null}],"preview":[{"start_ms":1,"end_ms":2}]}"#;
        assert_eq!(s(body), [Skip { kind: SkipKind::Intro, start: 0.0, end: 40.0 }, Skip { kind: SkipKind::Recap, start: 50.0, end: 60.0 }, Skip { kind: SkipKind::Credits, start: 2900.0, end: 3000.0 }]);
        assert_eq!(s(r#"{"credits":[{"start_ms":2990000,"end_ms":9000000}]}"#), [Skip { kind: SkipKind::Credits, start: 2990.0, end: 3000.0 }]);
        // Past the end of this file, or an open end too long to be credits: another release's timestamps.
        assert_eq!(s(r#"{"credits":[{"start_ms":3100000,"end_ms":null}]}"#), []);
        assert_eq!(s(r#"{"credits":[{"start_ms":1000000,"end_ms":null}]}"#), []);
        assert_eq!(s(r#"{"episodes":[]}"#), []);
    }

    #[test]
    fn skip_markers_are_validated() {
        let s = |j: &str| parse_skips(&serde_json::from_str(j).unwrap());
        let ok = s(r#"[{"type":"intro","start":5,"end":65.5},{"type":"recap","start":0,"end":900},{"type":"credits","start":1200,"end":1300}]"#);
        assert_eq!(ok, [Skip { kind: SkipKind::Intro, start: 5.0, end: 65.5 }, Skip { kind: SkipKind::Recap, start: 0.0, end: 900.0 }, Skip { kind: SkipKind::Credits, start: 1200.0, end: 1300.0 }]);
        for bad in [
            r#"[{"type":"intro","start":-1,"end":5}]"#,
            r#"[{"type":"intro","start":5,"end":5}]"#,
            r#"[{"type":"intro","start":9,"end":5}]"#,
            r#"[{"type":"intro","start":0,"end":901}]"#,
            r#"[{"type":"outro","start":0,"end":5}]"#,
            r#"[{"type":"intro","start":"0","end":5}]"#,
            r#"{"type":"intro","start":0,"end":5}"#,
            r#""junk""#,
        ] {
            assert!(s(bad).is_empty(), "{bad}");
        }
        let many = format!("[{}]", vec![r#"{"type":"intro","start":0,"end":5}"#; 25].join(","));
        assert_eq!(s(&many).len(), MAX_SKIPS);
        let st: Stream = serde_json::from_str(r#"{"url":"https://x.example/v","behaviorHints":{"skip":[{"type":"intro","start":1,"end":2},{"type":"bad"}]}}"#).unwrap();
        assert_eq!(st.hints.skip.len(), 1);
    }

    #[test]
    fn configure_url_derivation() {
        assert_eq!(configure_url("https://a.example/x/manifest.json").unwrap().as_str(), "https://a.example/x/configure");
        assert_eq!(configure_url("http://127.0.0.1:7070/manifest.json").unwrap().as_str(), "http://127.0.0.1:7070/configure");
        assert!(configure_url("stremio://a.example/manifest.json").is_err());
        assert!(configure_url("https://a.example/other.json").is_err());
    }

    #[test]
    fn pickers_exclude_skip_and_search() {
        let body = r#"{"id":"a","version":"1","name":"n","resources":["catalog"],"types":["movie"],"catalogs":[{"type":"movie","id":"c","extra":[
            {"name":"genre","options":["A"]},{"name":"skip","options":["0","100"]},{"name":"search","options":["x"]}]}]}"#;
        let m = parse_manifest(body.as_bytes()).unwrap();
        let names: Vec<_> = m.catalogs[0].pickers().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["genre"]);
    }

    #[test]
    fn required_extras_need_a_picker() {
        let cat = |c: &str| parse_manifest(format!(r#"{{"id":"a","version":"1","name":"n","resources":["catalog"],"types":["movie"],"catalogs":[{c}]}}"#).as_bytes()).unwrap().catalogs.remove(0);
        // Legacy `extraRequired` plus options in `extra`: browsable, defaulting to the first option.
        let c = cat(r#"{"type":"movie","id":"t","extra":[{"name":"genre","options":["Action","Drama"]}],"extraRequired":["genre"]}"#);
        assert!(c.discoverable());
        assert_eq!(c.valid_extras(&[]), [("genre".to_string(), "Action".to_string())]);
        // Required names without a picker (no options, or `skip`/`search`) stay hidden.
        assert!(!cat(r#"{"type":"movie","id":"t","extraRequired":["genre"]}"#).discoverable());
        assert!(!cat(r#"{"type":"movie","id":"t","extra":[{"name":"skip","isRequired":true,"options":["0"]}]}"#).discoverable());
    }

    #[test]
    fn behavior_hints_tolerant() {
        let m = |h: &str| {
            let body = format!(r#"{{"id":"a","version":"1","name":"n","resources":["catalog"],"types":["movie"]{h}}}"#);
            parse_manifest(body.as_bytes()).unwrap().behavior_hints
        };
        assert_eq!(m(""), ManifestHints::default());
        let h = m(r#","behaviorHints":{"configurable":true,"configurationRequired":true}"#);
        assert!(h.configurable && h.configuration_required && !h.adult);
        assert!(m(r#","behaviorHints":{"adult":true}"#).adult);
        assert_eq!(m(r#","behaviorHints":"junk""#), ManifestHints { adult: true, ..Default::default() });
        assert!(m(r#","behaviorHints":{"adult":"true"}"#).adult && m(r#","behaviorHints":{"adult":1}"#).adult);
        assert!(!m(r#","behaviorHints":{"adult":false}"#).adult && !m(r#","behaviorHints":null"#).adult);
        assert_eq!(m(r#","behaviorHints":{"configurable":"yes"}"#), ManifestHints::default());
    }
}

// ---------- client ----------

/// Base URL of an addon given its transport (manifest) URL.
pub fn addon_base(transport_url: &str) -> Result<Url> {
    let u = safe_http_url(transport_url).context("addon URL must be http(s)")?;
    let s = u.as_str();
    let Some(base) = s.strip_suffix("/manifest.json") else { bail!("addon URL must end with /manifest.json") };
    Ok(Url::parse(&format!("{base}/"))?)
}

/// `<base>/configure` page of a configurable addon (http(s) only).
pub fn configure_url(transport_url: &str) -> Result<Url> {
    Ok(addon_base(transport_url)?.join("configure")?)
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
}

/// Bytes the OpenSubtitles hash reads from each end of the file.
pub const HASH_CHUNK: usize = 64 * 1024;

/// OpenSubtitles hash: file size plus the little-endian u64 words of its first and last 64 KiB, wrapping.
/// For files under 128 KiB the two chunks overlap, as in the reference algorithm; files under 64 KiB get no hash.
pub fn opensubtitles_hash(size: u64, head: &[u8], tail: &[u8]) -> String {
    let sum = |b: &[u8]| b.as_chunks::<8>().0.iter().fold(0u64, |a, w| a.wrapping_add(u64::from_le_bytes(*w)));
    format!("{:016x}", size.wrapping_add(sum(head)).wrapping_add(sum(tail)))
}

/// Subtitles path with Stremio extras (`subtitles/<type>/<id>/videoHash=..&videoSize=...json`).
pub fn subtitles_path(kind: &str, id: &str, extra: &[(&str, String)]) -> String {
    let extra: Vec<String> = extra.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    match extra.is_empty() {
        true => format!("subtitles/{}/{}.json", enc(kind), enc(id)),
        false => format!("subtitles/{}/{}/{}.json", enc(kind), enc(id), extra.join("&")),
    }
}

/// Relative catalog URL; `skip > 0` adds the Stremio `skip` extra.
pub fn catalog_path(kind: &str, id: &str, skip: usize) -> String {
    match skip {
        0 => format!("catalog/{}/{}.json", enc(kind), enc(id)),
        n => format!("catalog/{}/{}/skip={n}.json", enc(kind), enc(id)),
    }
}

/// Relative catalog URL with extras (`catalog/<type>/<id>/<name>=<value>&....json`).
pub fn discover_path(kind: &str, id: &str, extras: &[(String, String)]) -> String {
    if extras.is_empty() {
        return format!("catalog/{}/{}.json", enc(kind), enc(id));
    }
    let extra: Vec<String> = extras.iter().map(|(n, v)| format!("{}={}", enc(n), enc(v))).collect();
    format!("catalog/{}/{}/{}.json", enc(kind), enc(id), extra.join("&"))
}

#[derive(Clone)]
pub struct AddonClient {
    /// Built on first request, off the UI thread: building it loads the system TLS roots (~4 ms at startup).
    http: LazyClient,
    /// Like `http`, for URLs that addons choose: reaches public addresses only.
    public: LazyClient,
    /// Whether what addons link to must be public, see [`set_public_only`](Self::set_public_only).
    public_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Hosts of installed addons, which get these requests anyway.
    addon_hosts: std::sync::Arc<std::sync::RwLock<std::collections::HashSet<String>>>,
}

type LazyClient = std::sync::Arc<std::sync::OnceLock<Result<reqwest::Client, String>>>;

/// Scheme and host of `url`, for messages: the rest of an addon's URL can hold account tokens.
fn shown(url: &str) -> String {
    safe_http_url(url).map_or_else(|| "invalid URL".into(), |u| u.origin().ascii_serialization())
}

impl Default for AddonClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Inclusive start, inclusive end and complete file size from a byte Content-Range.
pub(crate) fn byte_range(header: &str) -> Option<(u64, u64, u64)> {
    let (unit, value) = header.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

/// Read a whole resource, including servers that return 206 even without a Range request.
pub(crate) async fn complete_body(mut resp: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(resp.status().is_success(), "HTTP {}", resp.status());
    let expected = if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        let range = resp.headers().get("content-range").and_then(|v| byte_range(v.to_str().ok()?));
        let Some((0, last, total)) = range else { bail!("incomplete response") };
        ensure!(total > 0 && last == total - 1, "incomplete response");
        Some(total)
    } else {
        resp.content_length()
    };
    ensure!(expected.unwrap_or(0) <= limit as u64, "response too large");
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(chunk.len() <= limit - body.len(), "response too large");
        body.extend_from_slice(&chunk);
    }
    ensure!(expected.is_none_or(|n| n == body.len() as u64), "incomplete response");
    Ok(body)
}

impl AddonClient {
    pub fn new() -> Self {
        Self { http: Default::default(), public: Default::default(), public_only: Default::default(), addon_hosts: Default::default() }
    }

    /// Whether images, subtitles and videos that addons link to may only be on public hosts. An addon on this computer or
    /// network links to its own or a neighbor's files, so this is off while one of `addons` (their URLs) is. One with a name
    /// that only resolves to a local address (split DNS, a VPN) can still link to its own host.
    pub fn limit_links<'a>(&self, addons: impl Iterator<Item = &'a str>) {
        let urls: Vec<Url> = addons.filter_map(safe_http_url).collect();
        self.public_only.store(!urls.iter().any(crate::public_net::is_local_url), std::sync::atomic::Ordering::Relaxed);
        *self.addon_hosts.write().unwrap() = urls.iter().filter_map(|u| u.host_str().map(String::from)).collect();
    }

    /// The same client for a URL that is the app's own, such as its local torrent stream.
    pub fn for_own_urls(&self) -> Self {
        Self { public_only: Default::default(), ..self.clone() }
    }

    fn http(&self) -> Result<&reqwest::Client> {
        Self::built(&self.http, |b| b)
    }

    /// The client for `url`, which an addon chose.
    fn for_link(&self, url: &Url) -> Result<&reqwest::Client> {
        if !self.public_only.load(std::sync::atomic::Ordering::Relaxed) || url.host_str().is_some_and(|h| self.addon_hosts.read().unwrap().contains(h)) {
            return self.http();
        }
        ensure!(!crate::public_net::is_local_url(url), "an addon linked to a local address");
        // A proxy looks names up itself, and this would only keep the proxy's own host from resolving.
        Self::built(&self.public, |b| if proxy().is_some() { b } else { b.dns_resolver(crate::public_net::PublicDns::new()) })
    }

    fn built(client: &LazyClient, with: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder) -> Result<&reqwest::Client> {
        let http = client.get_or_init(|| {
            let b = with(reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).redirect(crate::public_net::redirects()));
            with_proxy(b).map_err(|e| format!("{e}"))?.build().map_err(|e| format!("HTTP client: {e}"))
        });
        http.as_ref().map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// GET `url`; its body, capped at `MAX_BODY`.
    pub async fn get(&self, url: Url) -> Result<Vec<u8>> {
        Self::get_with(self.http()?, url).await
    }

    /// [`get`](Self::get) for a URL from an addon's reply.
    async fn get_link(&self, url: Url) -> Result<Vec<u8>> {
        Self::get_with(self.for_link(&url)?, url).await
    }

    async fn get_with(http: &reqwest::Client, url: Url) -> Result<Vec<u8>> {
        // Per request, not on the shared client, so a changed User-Agent applies without a restart.
        // GitHub's API rejects requests without one.
        let req = http.get(url.clone()).header(reqwest::header::USER_AGENT, user_agent());
        let resp = req.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("GET {}", shown(url.as_str())))?;
        complete_body(resp, MAX_BODY).await
    }

    /// POST `body` as JSON to `url`; the status and the body, whatever the status, capped at `max_body` bytes.
    pub async fn post_json(&self, url: &str, body: &serde_json::Value, timeout: std::time::Duration, max_body: usize) -> Result<(reqwest::StatusCode, Vec<u8>)> {
        let req = self.http()?.post(url).header(reqwest::header::USER_AGENT, user_agent()).json(body).timeout(timeout);
        let mut resp = req.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("POST {}", shown(url)))?;
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            out.extend_from_slice(&chunk);
            ensure!(out.len() <= max_body, "response too large");
        }
        Ok((resp.status(), out))
    }

    /// Community intro/recap/credits spans for a play key; empty for ids TheIntroDB can't look up.
    pub async fn introdb_skips(&self, key: &str, dur: f64) -> Result<Vec<Skip>> {
        let Some(query) = introdb_query(key, dur) else { return Ok(vec![]) };
        let url = Url::parse_with_params("https://api.theintrodb.org/v4/media", query)?;
        Ok(parse_introdb(&serde_json::from_slice(&self.get(url).await?)?, dur))
    }

    pub async fn fetch_manifest(&self, transport_url: &str) -> Result<Manifest> {
        addon_base(transport_url)?;
        parse_manifest(&self.get(safe_http_url(transport_url).unwrap()).await?)
    }

    fn resource_url(transport_url: &str, resource: &str, kind: &str, id: &str) -> Result<Url> {
        Ok(addon_base(transport_url)?.join(&format!("{resource}/{}/{}.json", enc(kind), enc(id)))?)
    }

    /// One catalog page; `skip` is the number of items already fetched (0 = first page).
    pub async fn catalog(&self, transport_url: &str, kind: &str, id: &str, skip: usize) -> Result<Vec<MetaPreview>> {
        parse_catalog(&self.get(addon_base(transport_url)?.join(&catalog_path(kind, id, skip))?).await?)
    }

    /// First page of a catalog, with the given extras (genre, year, sort, ...).
    pub async fn discover(&self, transport_url: &str, kind: &str, id: &str, extras: &[(String, String)]) -> Result<Vec<MetaPreview>> {
        parse_catalog(&self.get(addon_base(transport_url)?.join(&discover_path(kind, id, extras))?).await?)
    }

    pub async fn search(&self, transport_url: &str, kind: &str, id: &str, query: &str) -> Result<Vec<MetaPreview>> {
        let path = format!("catalog/{}/{}/search={}.json", enc(kind), enc(id), enc(query));
        parse_catalog(&self.get(addon_base(transport_url)?.join(&path)?).await?)
    }

    /// Raw image bytes for a poster URL, capped at `MAX_BODY`.
    pub async fn poster(&self, url: &str) -> Result<Vec<u8>> {
        let body = self.get_link(safe_http_url(url).context("poster URL must be http(s)")?).await?;
        check_poster(&body)?;
        Ok(body)
    }

    pub async fn addon_catalog(&self, transport_url: &str, kind: &str, id: &str) -> Result<Vec<AddonEntry>> {
        parse_addon_catalog(&self.get(Self::resource_url(transport_url, "addon_catalog", kind, id)?).await?)
    }

    pub async fn meta(&self, transport_url: &str, kind: &str, id: &str) -> Result<Meta> {
        parse_meta(&self.get(Self::resource_url(transport_url, "meta", kind, id)?).await?)
    }

    /// Meta from the first of `addons` (in priority order) whose answer passes `accept`, else every addon's error.
    /// An addon that answers without what is needed (e.g. no episodes) doesn't end the search.
    pub async fn first_meta(&self, addons: &[String], kind: &str, id: &str, mut accept: impl FnMut(&Meta) -> bool) -> std::result::Result<Meta, Vec<String>> {
        let mut errors = Vec::new();
        for u in addons {
            match self.meta(u, kind, id).await {
                Ok(m) if accept(&m) => return Ok(m),
                Ok(_) => {}
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        Err(errors)
    }

    pub async fn streams(&self, transport_url: &str, kind: &str, id: &str) -> Result<Vec<Stream>> {
        parse_streams(&self.get(Self::resource_url(transport_url, "stream", kind, id)?).await?)
    }

    /// `extra`: Stremio subtitle extras such as `videoHash`, `videoSize` and `filename`.
    pub async fn subtitles(&self, transport_url: &str, kind: &str, id: &str, extra: &[(&str, String)]) -> Result<Vec<Subtitle>> {
        parse_subtitles(&self.get(addon_base(transport_url)?.join(&subtitles_path(kind, id, extra))?).await?)
    }

    /// Body of a subtitle file: an http(s) URL, capped at `MAX_BODY`.
    pub async fn subtitle_file(&self, url: &str) -> Result<Vec<u8>> {
        self.get_link(safe_http_url(url).context("not an http(s) URL")?).await
    }

    /// Up to `HASH_CHUNK` bytes of `url` from `start`, and the file size from `Content-Range` (or a 200's length).
    async fn chunk_at(&self, url: &Url, headers: &[(String, String)], start: u64) -> Result<(Vec<u8>, u64)> {
        let end = start + HASH_CHUNK as u64 - 1;
        let mut req = self.for_link(url)?.get(url.clone()).header("Range", format!("bytes={start}-{end}"));
        // Headers are appended, so a stream's own User-Agent replaces the default instead of adding a second one.
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
            req = req.header(reqwest::header::USER_AGENT, user_agent());
        }
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let mut resp = req.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(resp.status().is_success(), "HTTP {}", resp.status());
        let range = resp.headers().get("content-range").and_then(|v| byte_range(v.to_str().ok()?));
        let size = match (resp.status().as_u16(), range) {
            // Some servers send the entire remainder. Only the requested chunk is hashed.
            (206, Some((first, last, total))) if first == start && end <= last && last < total => total,
            // No range support: the head still reads, but the tail request then lands in `bail!` below.
            (200, _) if start == 0 => resp.content_length().context("no length")?,
            _ => bail!("no range support"),
        };
        let mut body = Vec::new();
        while body.len() < HASH_CHUNK
            && let Some(c) = resp.chunk().await?
        {
            body.extend_from_slice(&c[..c.len().min(HASH_CHUNK - body.len())]);
        }
        Ok((body, size))
    }

    /// OpenSubtitles hash and size of the video at `url`, read with two range requests.
    pub async fn video_hash(&self, url: &str, headers: &[(String, String)]) -> Result<(String, u64)> {
        let url = safe_http_url(url).context("not an http(s) URL")?;
        let (head, size) = self.chunk_at(&url, headers, 0).await?;
        ensure!(size >= HASH_CHUNK as u64 && head.len() == HASH_CHUNK, "file too small to hash");
        let (tail, tail_size) = self.chunk_at(&url, headers, size - HASH_CHUNK as u64).await?;
        ensure!(tail_size == size, "video size changed during subtitle lookup");
        ensure!(tail.len() == HASH_CHUNK, "short read");
        Ok((opensubtitles_hash(size, &head, &tail), size))
    }
}
