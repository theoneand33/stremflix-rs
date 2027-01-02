//! Import addons, library titles, watch progress and watched titles from a local Stremio installation
//! or (via [`crate::stremio_account`]) a Stremio account.
//!
//! Stremio 5 (stremio-web + stremio-core) keeps its state as JSON in the webview's localStorage
//! under the keys `profile` (addons), `library`/`library_recent` (titles + progress) and `streams`
//! (last stream per video). WebKit (Linux, macOS) stores localStorage as a SQLite `ItemTable`;
//! Chromium (Windows WebView2, Stremio 4's QtWebEngine) as a LevelDB. Both are read from a copy,
//! so a running Stremio is never locked or modified.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::Deserialize;
use crate::{key, settings};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

use crate::addon::{Manifest, Stream, Video, addon_base, local_addon_host, parse_manifest, safe_http_url, sanitize_text, valid_id};
use crate::db::{Db, Mark, Progress, SavedTitle, Watched};

#[derive(Debug, Default)]
pub struct Import {
    pub addons: Vec<(String, Manifest)>,
    /// Progress and when it was last watched (ISO 8601).
    pub progress: Vec<(Progress, String)>,
    /// Progress key of an episode and its series id.
    pub series: Vec<(String, String)>,
    pub watched: Vec<(Watched, String)>,
    /// Series key (`<type>:<id>`) and its raw watched-episodes bitfield, mapped to episodes once their list loads.
    pub bitfields: Vec<(String, String)>,
    /// Library titles (not removed, not history-only), saved with "Add to library", and when they were added (ISO 8601).
    pub saved: Vec<(SavedTitle, String)>,
}

impl Import {
    /// Save into the app DB. Already installed addons are kept as they are.
    pub fn save(&self, db: &Db) -> Result<()> {
        db.synced_edit(|| self.save_rows(db))
    }

    /// [`Import::save`] inside the caller's transaction.
    pub(crate) fn save_rows(&self, db: &Db) -> Result<()> {
        // Reading installed addons revalidates every manifest, even for a history-only import.
        if !self.addons.is_empty() {
            let have: HashSet<String> = db.addons()?.into_iter().map(|(u, _)| u).collect();
            for (u, m) in self.addons.iter().filter(|(u, _)| !have.contains(u)) {
                if db.setting(&Mark::Unaddon.key(u))?.is_none() {
                    db.import_addon(u, m)?;
                }
            }
        }
        for (p, at) in &self.progress {
            db.import_progress(p, at)?;
        }
        for (key, series) in &self.series {
            settings::EPISODE_SERIES.set_at(db, key, &Some(series.clone()))?;
        }
        // Titles unwatched or removed here stay that way.
        let kept = |mark: Mark, key: &str| db.setting(&mark.key(key)).map(|v| v.is_none());
        for (w, at) in &self.watched {
            if kept(Mark::Unwatched, &w.key)? {
                db.save_watched(w, at)?;
            }
        }
        // Episodes unwatched here are skipped when the bitfield is applied (`Db::apply_watched_bitfield`).
        for (key, field) in &self.bitfields {
            settings::WATCHED_BITFIELD.set_at(db, key, &Some(field.clone()))?;
        }
        for (t, at) in &self.saved {
            if kept(Mark::Unsaved, &t.key)? {
                db.import_saved_title(t, at)?;
            }
        }
        Ok(())
    }
}

/// Find and read Stremio's storage. `path` overrides auto-detection: a storage file, a
/// LevelDB folder, or any folder to search.
pub fn import(path: Option<&Path>) -> Result<(PathBuf, Import)> {
    let found = match path {
        Some(p) => candidates(&[p.to_path_buf()], false),
        None => candidates(&default_roots(), true),
    };
    if found.is_empty() {
        bail!("no Stremio data found{}", path.map(|p| format!(" in {}", p.display())).unwrap_or_default());
    }
    let mut last_err = anyhow!("no Stremio profile found");
    for c in found {
        match read_storage(&c).and_then(|kv| parse(&kv)) {
            Ok(imp) => return Ok((c, imp)),
            Err(e) => last_err = e.context(c.display().to_string()),
        }
    }
    Err(last_err)
}

/// Folders where Stremio (any version) keeps app data on Linux, macOS and Windows.
fn default_roots() -> Vec<PathBuf> {
    let env = |k| std::env::var_os(k).map(PathBuf::from);
    let mut roots = Vec::new();
    if let Some(h) = env("HOME") {
        roots.extend(["Library/WebKit", "Library/Application Support", ".var/app", ".local/share"].map(|d| h.join(d)));
    }
    roots.extend(env("XDG_DATA_HOME"));
    for k in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(d) = env(k) {
            roots.push(d.join("Programs"));
            roots.push(d);
        }
    }
    roots
}

/// localStorage files/folders under `roots`, newest first. With `stremio_only`, only children
/// of a root that look like Stremio's are searched.
fn candidates(roots: &[PathBuf], stremio_only: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in roots {
        if is_storage(root) {
            found.push(root.clone());
            continue;
        }
        let walk = WalkDir::new(root).max_depth(8).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if e.depth() == 1 && stremio_only {
                return name.contains("stremio") && !name.contains("stremflix-rs") || name.contains("smart code");
            }
            // Skip video caches and downloads: large and never hold localStorage. Never skip the root itself.
            e.depth() == 0 || !(e.file_type().is_dir() && (name.contains("cache") || name.contains("server") || name == "downloads"))
        });
        found.extend(walk.filter_map(|e| e.ok()).map(|e| e.into_path()).filter(|p| is_storage(p)));
    }
    // XDG_DATA_HOME is usually ~/.local/share, already a root.
    found.sort();
    found.dedup();
    let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    found.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    found
}

fn is_storage(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    if name == "localstorage.sqlite3" || name.ends_with(".localstorage") {
        return p.is_file();
    }
    name == "leveldb" && p.parent().and_then(|q| q.file_name()).is_some_and(|n| n == "Local Storage") && p.is_dir()
}

/// Copy `src` (a file plus its SQLite `-wal`/`-shm`, or a LevelDB folder without its LOCK) into `dir`.
fn copy_to(src: &Path, dir: &Path) -> Result<PathBuf> {
    if src.is_dir() {
        for e in std::fs::read_dir(src)? {
            let e = e?;
            if e.file_type()?.is_file() && e.file_name() != "LOCK" {
                std::fs::copy(e.path(), dir.join(e.file_name()))?;
            }
        }
        return Ok(dir.to_path_buf());
    }
    let name = src.file_name().context("no file name")?.to_string_lossy().into_owned();
    std::fs::copy(src, dir.join(&name))?;
    for ext in ["-wal", "-shm"] {
        let side = src.with_file_name(format!("{name}{ext}"));
        if side.exists() {
            std::fs::copy(&side, dir.join(format!("{name}{ext}")))?;
        }
    }
    Ok(dir.join(name))
}

/// localStorage key/values of the origin that holds a Stremio `profile`.
pub fn read_storage(src: &Path) -> Result<HashMap<String, String>> {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
    // A counter, since macOS clocks are coarse and parallel reads in one process can share a timestamp.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("stremflix-rs-import-{}-{nanos}-{seq}", std::process::id()));
    // Owner-only and must not exist yet: the copy holds Stremio's auth key.
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)?;
    let res = copy_to(src, &dir).and_then(|copy| if src.is_dir() { read_leveldb(&copy) } else { read_sqlite(&copy) });
    let _ = std::fs::remove_dir_all(&dir);
    res
}

fn utf16le(b: &[u8]) -> String {
    String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect::<Vec<_>>())
}

fn read_sqlite(path: &Path) -> Result<HashMap<String, String>> {
    use rusqlite::types::ValueRef;
    let conn = rusqlite::Connection::open(path)?;
    let mut st = conn.prepare("SELECT key, value FROM ItemTable")?;
    let mut rows = st.query([])?;
    let mut kv = HashMap::new();
    while let Some(r) = rows.next()? {
        let v = match r.get_ref(1)? {
            ValueRef::Blob(b) => utf16le(b), // WebKit stores values as UTF-16LE blobs
            ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
            _ => continue,
        };
        kv.insert(r.get::<_, String>(0)?, v);
    }
    if !kv.contains_key("profile") {
        bail!("no Stremio profile in this storage");
    }
    Ok(kv)
}

/// Chromium string encoding: a 0 prefix means UTF-16LE, 1 means Latin-1.
fn chromium_str(b: &[u8]) -> Option<String> {
    match b.split_first()? {
        (0, rest) => Some(utf16le(rest)),
        (1, rest) => Some(rest.iter().map(|&c| c as char).collect()),
        _ => None,
    }
}

fn read_leveldb(dir: &Path) -> Result<HashMap<String, String>> {
    use rusty_leveldb::LdbIterator;
    let opts = rusty_leveldb::Options { create_if_missing: false, ..Default::default() };
    let mut db = rusty_leveldb::DB::open(dir, opts).map_err(|e| anyhow!("LevelDB: {e}"))?;
    let mut it = db.new_iter().map_err(|e| anyhow!("LevelDB: {e}"))?;
    // Keys are `_<origin>\0<encoded key>`; group by origin.
    let mut origins: HashMap<String, HashMap<String, String>> = HashMap::new();
    while let Some((k, v)) = it.next() {
        let Some(rest) = k.strip_prefix(b"_") else { continue };
        let Some(nul) = rest.iter().position(|&b| b == 0) else { continue };
        let (Some(key), Some(val)) = (chromium_str(&rest[nul + 1..]), chromium_str(&v)) else { continue };
        origins.entry(String::from_utf8_lossy(&rest[..nul]).into_owned()).or_default().insert(key, val);
    }
    // Other origins (e.g. embedded YouTube) may reuse key names; the app origin has the most keys.
    origins.into_values().filter(|kv| kv.contains_key("profile")).max_by_key(|kv| kv.len()).context("no Stremio profile in this storage")
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "_id")]
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    poster: Option<String>,
    #[serde(rename = "_mtime", default)]
    mtime: String,
    /// When it was added to the library.
    #[serde(rename = "_ctime")]
    ctime: Option<String>,
    state: ItemState,
    #[serde(default)]
    removed: bool,
    /// Only watched, never added to the library.
    #[serde(default)]
    temp: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ItemState {
    last_watched: Option<String>,
    /// Milliseconds.
    time_offset: u64,
    duration: u64,
    times_watched: u64,
    flagged_watched: u64,
    #[serde(rename = "video_id")] // snake_case in Stremio, unlike the rest
    video_id: Option<String>,
    /// Watched-episodes bitfield: `<anchor video id>:<length>:<base64 zlib bits>`.
    watched: Option<String>,
}

/// Anchor video id, anchor length and bits (LSB first) of a stremio-core bitfield string.
fn decode_bitfield(field: &str) -> Option<(&str, usize, Vec<u8>)> {
    let mut parts = field.rsplitn(3, ':');
    let (b64, len, anchor) = (parts.next()?, parts.next()?.parse::<usize>().ok()?, parts.next()?);
    if len == 0 || anchor.is_empty() {
        return None;
    }
    let z = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let mut bits = Vec::new();
    // Cap: the bitfield is one bit per episode, so even huge shows stay tiny.
    flate2::read::ZlibDecoder::new(&z[..]).take(1 << 20).read_to_end(&mut bits).ok()?;
    // A length beyond the bits is bogus; unchecked it would make callers loop `len` times.
    (len <= bits.len() * 8).then_some((anchor, len, bits))
}

fn bit(bits: &[u8], i: usize) -> bool {
    bits.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1)
}

/// Number of watched episodes in a stremio-core bitfield string.
pub fn watched_episodes(field: &str) -> u32 {
    decoded_episode_count(field).unwrap_or(0)
}

/// Sync needs to distinguish unreadable history from a valid field with no watched bits.
pub(crate) fn decoded_episode_count(field: &str) -> Option<u32> {
    let (_, len, bits) = decode_bitfield(field)?;
    let full = len / 8;
    let count: u32 = bits[..full].iter().map(|byte| byte.count_ones()).sum();
    // Only the low bits of the final partial byte belong to the declared length.
    Some(count + (full * 8..len).filter(|&i| bit(&bits, i)).count() as u32)
}

/// Marks the episodes of series `kind`/`id` that were imported as watched from Stremio, now that its `videos` are known.
/// They become local marks, so they can be unmarked. Returns the keys marked; an anchor missing from `videos`
/// marks nothing and keeps the field for another source.
pub fn apply_watched(db: &Db, kind: &str, id: &str, videos: &[Video]) -> Result<Vec<String>> {
    let series = key::item(kind, id);
    let Some(field) = settings::WATCHED_BITFIELD.get_at(db, &series)? else { return Ok(Vec::new()) };
    let keys: Vec<String> = watched_videos(&field, videos).into_iter().map(|v| key::item(kind, &v)).collect();
    if keys.is_empty() {
        return Ok(keys);
    }
    db.apply_watched_bitfield(&series, &keys)
}

/// `videos` in the order of a bitfield's bits. Like stremio-core: by (season, episode) with specials (season 0) last,
/// then unnumbered videos by release date.
pub(crate) fn ordered_videos(videos: &[Video]) -> Vec<&Video> {
    let mut ids: Vec<&Video> = videos.iter().collect();
    ids.sort_by_key(|v| (v.season.zip(v.episode).map(|(s, e)| (s == 0, s, e)).ok_or(()), v.released.is_none(), v.released.as_deref()));
    ids.dedup_by(|a, b| a.id == b.id);
    ids
}

/// The stremio-core bitfield string of the `videos` that are `watched`, anchored on the last of them; `None` without videos.
pub fn encode_bitfield(videos: &[Video], watched: impl Fn(&Video) -> bool) -> Option<String> {
    encode_ordered(&ordered_videos(videos), watched)
}

pub(crate) fn encode_ordered(ids: &[&Video], watched: impl Fn(&Video) -> bool) -> Option<String> {
    use std::io::Write;
    let mut bits = vec![0u8; ids.len().div_ceil(8)];
    let mut last = 0;
    for (i, _) in ids.iter().enumerate().filter(|(_, v)| watched(v)) {
        bits[i / 8] |= 1 << (i % 8);
        last = i;
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&bits).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(z.finish().ok()?);
    Some(format!("{}:{}:{b64}", ids.get(last)?.id, last + 1))
}

/// Ids of `videos` marked watched in a stremio-core bitfield, re-aligned on its anchor; an unknown anchor marks nothing.
pub fn watched_videos(field: &str, videos: &[Video]) -> Vec<String> {
    decode_ordered(field, &ordered_videos(videos)).unwrap_or_default()
}

/// Sync must distinguish an explicit empty selection from a field it cannot map.
pub(crate) fn decode_ordered(field: &str, ids: &[&Video]) -> Option<Vec<String>> {
    let (anchor, len, bits) = decode_bitfield(field)?;
    let at = ids.iter().position(|v| v.id == anchor)?;
    // Bit `i + offset` of the stored field is video `i` now (episodes may have been added since).
    let offset = len as isize - at as isize - 1;
    let watched: Vec<_> = ids.iter()
        .enumerate()
        .filter(|&(i, _)| usize::try_from(i as isize + offset).is_ok_and(|j| j < len && bit(&bits, j)))
        .map(|(_, v)| v.id.clone())
        .collect();
    // All marked bits may have shifted outside this addon's episode list.
    if watched.is_empty() && (0..len).any(|i| bit(&bits, i)) {
        return None;
    }
    Some(watched)
}

/// Build an import from Stremio's localStorage values. Addon and stream data came from addons,
/// so it goes through the same validation as live addon responses.
pub fn parse(kv: &HashMap<String, String>) -> Result<Import> {
    let json = |k: &str| kv.get(k).and_then(|v| serde_json::from_str::<Value>(v).ok());
    let profile = json("profile").context("no Stremio profile")?;
    let mut imp = Import::default();
    for a in profile["addons"].as_array().into_iter().flatten() {
        let (Some(url), Ok(m)) = (a["transportUrl"].as_str(), parse_manifest(a["manifest"].to_string().as_bytes())) else { continue };
        // An address on this computer names whatever listens there now, which may not be the addon, or not this user's.
        // Stremio lists its own local server this way. Such an addon can be added by hand.
        if addon_base(url).is_ok_and(|u| !local_addon_host(&u)) {
            imp.addons.push((url.to_string(), m));
        }
    }
    // Last stream per (meta id, video id): what Continue Watching resumes.
    let mut streams = HashMap::new();
    for pair in json("streams").as_ref().and_then(|s| s["items"].as_array()).into_iter().flatten() {
        let (ids, v) = (&pair[0], &pair[1]["stream"]);
        let (Some(meta), Some(video)) = (ids["metaId"].as_str(), ids["videoId"].as_str()) else { continue };
        if let Some(src) = serde_json::from_value::<Stream>(v.clone()).ok().and_then(|s| s.source()) {
            streams.insert((meta.to_string(), video.to_string()), src);
        }
    }
    // Compare instants across offsets and fractional precision. A valid date beats an
    // unknown one, and library_recent wins ties.
    let modified = |item: &Item| item.mtime.parse::<jiff::Timestamp>().ok();
    let mut items: HashMap<String, Item> = HashMap::new();
    for k in ["library", "library_recent"] {
        for v in json(k).as_ref().and_then(|l| l["items"].as_object()).into_iter().flat_map(|o| o.values()) {
            if let Ok(it) = serde_json::from_value::<Item>(v.clone())
                && valid_id(&it.id)
                && valid_id(&it.kind)
                // Like stremio-core's library and Continue Watching: `other` items are skipped.
                && it.kind != "other"
                && items.get(&it.id).is_none_or(|old| modified(old) <= modified(&it))
            {
                items.insert(it.id.clone(), it);
            }
        }
    }
    for it in items.into_values() {
        let (key, title) = (key::item(&it.kind, &it.id), sanitize_text(&it.name, 300));
        let poster = it.poster.as_deref().and_then(safe_http_url).map(String::from);
        let s = &it.state;
        let at = s.last_watched.clone().unwrap_or(it.mtime.clone());
        if title.is_empty() {
            continue;
        }
        if !it.removed && !it.temp {
            let added = it.ctime.clone().unwrap_or(it.mtime.clone());
            imp.saved.push((SavedTitle { key: key.clone(), title: title.clone(), kind: it.kind.clone(), poster: poster.clone(), year: None, rating: None, last_watched: None }, added));
        }
        let video = s.video_id.clone().unwrap_or(it.id.clone());
        // Like stremio-core's Continue Watching: not of a title removed from the library, unless played since.
        if s.time_offset > 0 && (!it.removed || it.temp) && valid_id(&video) {
            // `<type>:<video id>` like local progress, so a series' episode resumes on its own.
            let progress_key = key::item(&it.kind, &video);
            if video != it.id {
                imp.series.push((progress_key.clone(), it.id.clone()));
            }
            // `<series id>:<season>:<episode>`, for the title of an episode.
            let numbers = video.strip_prefix(&it.id).and_then(|v| v.strip_prefix(':')).and_then(|v| v.split_once(':'));
            let p = Progress {
                key: progress_key,
                title: numbers.map_or(title.clone(), |(s, e)| format!("{title} S{s}E{e}")),
                // Without its stream (an account never has it) it still resumes, once a stream is picked.
                source: streams.get(&(it.id.clone(), video)).cloned().unwrap_or_default(),
                position: s.time_offset as f64 / 1000.0,
                duration: s.duration as f64 / 1000.0,
                poster: poster.clone(),
            };
            imp.progress.push((p, at.clone()));
        }
        let episodes = s.watched.as_deref().map(watched_episodes).unwrap_or(0);
        if episodes > 0 || s.flagged_watched > 0 || s.times_watched > 0 {
            let episodes = if it.kind == "movie" { 0 } else { episodes };
            if episodes > 0 {
                imp.bitfields.push((key.clone(), s.watched.clone().unwrap_or_default()));
            }
            imp.watched.push((Watched { key, title, poster, episodes }, at));
        }
    }
    Ok(imp)
}
