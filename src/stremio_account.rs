//! Two-way sync with a Stremio account (api.strem.io).
//!
//! [`Account::sync`] reads the account, uploads what is newer here, and returns the merged state for [`Synced::save`].
//! Library items carry a change time on both sides, so the newer one wins. Addons and watched episodes have no time of
//! their own on the account: they are compared with what it held at the last sync, so a removal on either side is
//! told from an addition on the other. Nothing here deletes a library item; Stremio only flags them removed.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::addon::{AddonClient, Manifest, MetaPreview, Video, sanitize_text, valid_id};
use crate::db::{Db, Mark, Marks, Progress, SavedTitle};
use crate::stremio_import::{Import, decode_ordered, decoded_episode_count, encode_ordered, ordered_videos, parse};
use crate::{key, settings};

pub const API_URL: &str = "https://api.strem.io/api/";
const MAX_API_BODY: usize = 64 * 1024 * 1024;

fn unix_ms(iso: &str) -> Option<i64> {
    iso.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// Stremio's date form, `2026-01-02T03:04:05.000Z`.
fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap_or_default().strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

// ---------- Account items ----------

fn item_key(it: &Value) -> Option<String> {
    Some(key::item(it["type"].as_str()?, it["_id"].as_str()?))
}

/// When a library item last changed on the account. Unknown counts as newest, so the account is left alone.
fn mtime(it: &Value) -> i64 {
    it["_mtime"].as_str().and_then(unix_ms).unwrap_or(i64::MAX)
}

fn last_watched(it: &Value) -> Option<i64> {
    it["state"]["lastWatched"].as_str().and_then(unix_ms)
}

/// Import dates a resume point without lastWatched by the item's modification time.
/// An unplayed library item has no position to protect.
fn progress_time(it: &Value) -> Option<i64> {
    if it["state"]["lastWatched"].is_null() && it["state"]["timeOffset"].as_f64().unwrap_or(0.0) > 0.0 {
        it["_mtime"].as_str().and_then(unix_ms)
    } else {
        last_watched(it)
    }
}

/// Match the importer's title-level resume point when no video ID was supplied.
fn progress_video(it: &Value) -> Option<&str> {
    let video = &it["state"]["video_id"];
    if video.is_null() { it["_id"].as_str() } else { video.as_str() }
}

/// Only watched, never added to the library.
fn history_only(it: &Value) -> bool {
    it["temp"] == true
}

fn in_library(it: &Value) -> bool {
    !history_only(it) && it["removed"] != true
}

const WATCH_COUNTERS: [&str; 2] = ["flaggedWatched", "timesWatched"];

/// As in the importer, absent counters default to zero. Malformed counters cannot confirm an unwatch.
fn readable_state(it: &Value) -> bool {
    let state = &it["state"];
    state.is_object()
        && (state["watched"].is_null() || state["watched"].is_string())
        && WATCH_COUNTERS.into_iter().all(|k| state.get(k).is_none_or(Value::is_u64))
}

/// The watched-episodes bitfield of a series.
fn episodes(it: &Value) -> Option<&str> {
    it["state"]["watched"].as_str().filter(|f| !f.is_empty())
}

fn watched_status(it: &Value) -> Option<bool> {
    if WATCH_COUNTERS.into_iter().any(|k| it["state"][k].as_u64().is_some_and(|n| n > 0)) {
        return Some(true);
    }
    episodes(it).map_or(Some(false), |f| decoded_episode_count(f).map(|n| n > 0))
}

/// A new history-only `libraryItem` in stremio-core's full shape, which its clients need to read it.
fn new_item(kind: &str, id: &str, name: &str, poster: &Option<String>, now: i64) -> Value {
    json!({
        "_id": id, "name": name, "type": kind, "poster": poster, "posterShape": "poster",
        "removed": true, "temp": true, "_ctime": iso(now), "_mtime": iso(now),
        "state": {"lastWatched": null, "timeWatched": 0, "timeOffset": 0, "overallTimeWatched": 0, "timesWatched": 0,
                  "flaggedWatched": 0, "duration": 0, "video_id": null, "watched": null, "noNotif": false},
        "behaviorHints": {"defaultVideoId": null, "featuredVideoId": null, "hasScheduledVideos": false},
    })
}

// ---------- Upload ----------

/// Watched episodes of a series that differ from the account's.
#[derive(Debug)]
pub struct EpisodeMarks {
    /// `<type>:<id>` of the series.
    pub series: String,
    pub field: String,
    /// The account's bitfield they were merged with; if it changed since, they must be merged again first.
    pub base: Option<String>,
}

/// Local state a sync compares with the account, read from the DB before the requests run. Times are unix ms.
#[derive(Debug, Default)]
pub struct Upload {
    /// Addons in local order, and when each was installed.
    pub addons: Vec<(String, Manifest, i64)>,
    pub removed_addons: Marks,
    /// Addon URLs the account held after the last sync.
    pub account_addons: HashSet<String>,
    pub addons_ordered: i64,
    /// Titles in the account's library after the last sync.
    pub account_saved: HashSet<String>,
    pub saved: Vec<(SavedTitle, i64)>,
    pub unsaved: Marks,
    pub progress: Vec<(Progress, i64)>,
    pub unprogress: Marks,
    /// Movies only; episodes are in `episodes`.
    pub watched: Marks,
    pub unwatched: Marks,
    pub episodes: Vec<EpisodeMarks>,
    /// Name and poster of titles with history here, by key.
    pub titles: HashMap<String, (String, Option<String>)>,
    /// Series id of an episode's progress key.
    pub series_of: HashMap<String, String>,
    /// Stands in for the time of a change that has none.
    pub now: i64,
}

impl Upload {
    pub fn read(db: &Db) -> Result<Self> {
        let (installed, saved) = (db.addon_times()?, db.saved_times()?);
        let movie_prefix = key::item("movie", "");
        let mut watched = db.marks_under(Mark::Watched, &movie_prefix)?;
        for (k, at) in db.watched_times()?.into_iter().filter(|(k, _)| key::id_of(k, "movie").is_some()) {
            let mark = watched.entry(k).or_insert(Some(at));
            *mark = mark.map(|m| m.max(at));
        }
        let mut episodes = Vec::new();
        for (series, field) in settings::EPISODES_UPLOAD.all(db)? {
            let base = settings::EPISODES_BASE.get_at(db, &series)?;
            episodes.extend(field.map(|field| EpisodeMarks { series, field, base }));
        }
        let at = |times: &HashMap<String, i64>, k: &str| times.get(k).copied().unwrap_or(0);
        Ok(Upload {
            addons: db.addons()?.into_iter().map(|(u, m)| { let t = at(&installed, &u); (u, m, t) }).collect(),
            removed_addons: db.marks(Mark::Unaddon)?,
            account_addons: settings::ACCOUNT_ADDONS.get(db)?.into_iter().collect(),
            addons_ordered: addons_ordered(db)?,
            account_saved: settings::ACCOUNT_SAVED.get(db)?.into_iter().collect(),
            saved: db.saved_titles()?.into_iter().map(|t| { let s = at(&saved, &t.key); (t, s) }).collect(),
            unsaved: db.marks(Mark::Unsaved)?,
            progress: db.progress_times()?.into_iter().filter_map(|(p, t)| Some((p, unix_ms(&t)?))).collect(),
            unprogress: db.marks(Mark::Unprogress)?,
            watched,
            unwatched: db.marks_under(Mark::Unwatched, &movie_prefix)?,
            episodes,
            titles: settings::HISTORY_TITLE.all(db)?.into_iter().filter_map(|(k, t)| Some((k, t?))).collect(),
            series_of: settings::EPISODE_SERIES.all(db)?.into_iter().filter_map(|(k, s)| Some((k, s?))).collect(),
            now: db.now_ms()?,
        })
    }

    /// The title progress `key` belongs to, if `known`: its remembered series, else the longest prefix cut at a `:`
    /// (an episode's key is usually `<series key>:<season>:<episode>`).
    fn title_of(&self, key: &str, known: impl Fn(&str) -> bool) -> Option<String> {
        let series = self.series_of.get(key).and_then(|id| Some(key::item(key::split(key)?.0, id)));
        let mut prefixes = key.match_indices(':').map(|(i, _)| &key[..i]).chain([key]);
        series.filter(|s| known(s)).or_else(|| prefixes.rfind(|k| known(k)).map(String::from))
    }
}

/// When the addon order last changed here (unix ms); before reorders were timed, when the last addon was installed.
fn addons_ordered(db: &Db) -> Result<i64> {
    Ok(match settings::ADDONS_REORDERED.get(db)? {
        0 => db.addon_times()?.into_values().max().unwrap_or(0),
        at => at,
    })
}

/// When the account's addon list last changed. Unknown counts as newest.
fn addons_changed(remote: &Value) -> i64 {
    remote["lastModified"].as_str().and_then(unix_ms).unwrap_or(i64::MAX)
}

fn urls(addons: &[Value]) -> Vec<&str> {
    addons.iter().filter_map(|a| a["transportUrl"].as_str()).collect()
}

/// The merged addon list, for `addonCollectionSet`: what was added on either side since the last sync, without what was
/// removed on either, in the order changed last. Addons the account has are kept as they are there: the local
/// manifest is lossy. Its protected ones are never removed.
pub fn addon_collection(up: &Upload, remote: &Value) -> Result<Vec<Value>> {
    let account = remote["addons"].as_array().context("Stremio API: unexpected addon response")?;
    let changed = addons_changed(remote);
    let synced = |u: &str| up.account_addons.contains(u);
    let removed_here = |u: &str| matches!(up.removed_addons.get(u), Some(Some(at)) if synced(u) || *at > changed);
    let kept: Vec<&Value> = account.iter().filter(|a| a["flags"]["protected"] == true || !a["transportUrl"].as_str().is_some_and(removed_here)).collect();
    let local_first = up.addons_ordered > changed;
    let mut by_url = HashMap::new();
    for &addon in &kept {
        if let Some(url) = addon["transportUrl"].as_str() {
            // Preserve the first account entry when a URL appears more than once.
            by_url.entry(url).or_insert(addon);
        }
    }
    let mut local = Vec::new();
    for (url, m, installed) in &up.addons {
        match by_url.get(url.as_str()).copied() {
            Some(a) if local_first => local.push(a.clone()),
            Some(_) => {} // Already in account order.
            // Removed on the account since the last sync, and not installed again here after that.
            None if synced(url) && *installed <= changed => {}
            None => local.push(json!({"transportUrl": url, "transportName": "", "manifest": m, "flags": {"official": false, "protected": false}})),
        }
    }
    if !local_first {
        return Ok(kept.into_iter().cloned().chain(local).collect());
    }
    let have: HashSet<_> = up.addons.iter().map(|(url, _, _)| url.as_str()).collect();
    local.extend(kept.into_iter().filter(|a| !a["transportUrl"].as_str().is_some_and(|u| have.contains(u))).cloned());
    Ok(local)
}

/// `changes` for `datastorePut` on `libraryItem`: only items where something newer happened here than on the account's
/// `remote` items. Each has `_mtime` set to when that happened, so a device that was offline doesn't beat a later change
/// by uploading it later. A local change without a known time only ever adds.
pub fn library_changes(up: &Upload, remote: &Value) -> Vec<Value> {
    // Keep unreadable keys reserved so a local edit cannot replace them with a new item.
    let mut unreadable = HashSet::new();
    let mut items = BTreeMap::new();
    for it in remote.as_array().into_iter().flatten() {
        let Some(k) = item_key(it) else { continue };
        if readable_state(it) {
            items.insert(k, it.clone());
        } else {
            unreadable.insert(k);
        }
    }
    let mtimes: HashMap<String, i64> = items.iter().map(|(k, it)| (k.clone(), mtime(it))).collect();
    let newer = |k: &str, at: i64| mtimes.get(k).is_none_or(|m| at > *m);
    // Changed items and when.
    let mut changed = BTreeMap::<String, i64>::new();
    let mut change = |k: String, at: i64| {
        let last = changed.entry(k).or_insert(at);
        *last = at.max(*last);
    };
    /// The account's item, or a new one from the name and poster known here.
    fn item_or_new<'a>(items: &'a mut BTreeMap<String, Value>, up: &Upload, k: &str) -> Option<&'a mut Value> {
        if !items.contains_key(k) {
            let ((kind, id), (name, poster)) = (key::addon_item(k)?, up.titles.get(k)?);
            items.insert(k.into(), new_item(kind, id, name, poster, up.now));
        }
        items.get_mut(k)
    }

    for (t, at) in &up.saved {
        let Some(id) = key::id_of(&t.key, &t.kind) else { continue };
        // Other devices import _ctime as the save time. Dating it at upload would make it newer than _mtime.
        let it = items.entry(t.key.clone()).or_insert_with(|| new_item(&t.kind, id, &t.title, &t.poster, *at));
        // A history-only item takes any local save, unless it was in the library at the last sync: Stremio turns a
        // removed title into history when it is played. One already in the library still takes the newer time, or an
        // older removal on another device would win over this save.
        if history_only(it) && !up.account_saved.contains(&t.key) || newer(&t.key, *at) {
            (it["removed"], it["temp"]) = (false.into(), false.into());
            change(t.key.clone(), *at);
        }
    }
    for (k, at) in &up.unsaved {
        if let (Some(it), Some(at)) = (items.get_mut(k), at)
            && in_library(it)
            && newer(k, *at)
            && !up.saved.iter().any(|(t, _)| t.key == *k)
        {
            it["removed"] = true.into();
            change(k.clone(), *at);
        }
    }
    // Before progress: an episode finished here gives way to the next one started here.
    for (k, at) in &up.unprogress {
        let Some((title, at)) = up.title_of(k, |t| items.contains_key(t)).zip(*at) else { continue };
        let it = items.get_mut(&title).expect("title_of only returns known items");
        let video = it["type"].as_str().and_then(|kind| key::id_of(k, kind));
        let played = progress_time(it);
        if video.is_some() && progress_video(it) == video && it["state"]["timeOffset"].as_f64().unwrap_or(0.0) > 0.0 && played.is_none_or(|l| at > l) {
            // Keep the resume point's original date when clearing the offset changes _mtime.
            if it["state"]["lastWatched"].is_null() && let Some(time) = played {
                it["state"]["lastWatched"] = iso(time).into();
            }
            it["state"]["timeOffset"] = 0.into();
            change(title, at);
        }
    }
    // An episode queued as the next one has no position yet.
    for (p, at) in up.progress.iter().filter(|(p, _)| p.position > 0.0) {
        let known = up.title_of(&p.key, |t| items.contains_key(t) || up.titles.contains_key(t));
        let Some(title) = known.or_else(|| {
            // An episode's progress title is the episode's, so only a movie can be added from it.
            let id = key::id_of(&p.key, "movie").filter(|id| valid_id(id))?;
            items.insert(p.key.clone(), new_item("movie", id, &p.title, &p.poster, up.now));
            Some(p.key.clone())
        }) else { continue };
        let Some(it) = item_or_new(&mut items, up, &title) else { continue };
        let Some(video) = it["type"].as_str().and_then(|kind| key::id_of(&p.key, kind)) else { continue };
        if progress_time(it).is_some_and(|l| l >= *at) {
            continue;
        }
        let s = &mut it["state"];
        s["timeOffset"] = ((p.position * 1000.0) as u64).into();
        s["duration"] = ((p.duration * 1000.0) as u64).into();
        s["lastWatched"] = iso(*at).into();
        s["video_id"] = video.into();
        // Played after it was removed from the library: Stremio only lists it as history.
        if it["removed"] == true && newer(&title, *at) && !matches!(up.unsaved.get(&title), Some(Some(removed)) if removed >= at) {
            it["temp"] = true.into();
        }
        change(title, *at);
    }
    for (k, at) in &up.watched {
        let Some(it) = item_or_new(&mut items, up, k) else { continue };
        if watched_status(it) != Some(false) || at.is_some_and(|at| !newer(k, at)) {
            continue;
        }
        (it["state"]["flaggedWatched"], it["state"]["timesWatched"]) = (1.into(), 1.into());
        if let Some(at) = at.filter(|at| last_watched(it).is_none_or(|l| *at > l)) {
            it["state"]["lastWatched"] = iso(at).into();
        }
        change(k.clone(), at.unwrap_or(up.now));
    }
    for (k, at) in &up.unwatched {
        if let (Some(it), Some(at)) = (items.get_mut(k), at)
            && watched_status(it) == Some(true)
            && newer(k, *at)
        {
            (it["state"]["flaggedWatched"], it["state"]["timesWatched"]) = (0.into(), 0.into());
            // Import also counts watched bits on movies. Episode history belongs to series.
            if it["type"] == "movie" && episodes(it).is_some() {
                it["state"]["watched"] = Value::Null;
            }
            change(k.clone(), *at);
        }
    }
    for e in &up.episodes {
        let Some(it) = item_or_new(&mut items, up, &e.series) else { continue };
        // Changed on the account since they were merged: merge again first (`merge_episodes`).
        if episodes(it) != e.base.as_deref() {
            continue;
        }
        it["state"]["watched"] = e.field.as_str().into();
        if it["state"]["lastWatched"].is_null() {
            it["state"]["lastWatched"] = iso(up.now).into();
        }
        change(e.series.clone(), up.now);
    }
    changed
        .into_iter()
        .filter_map(|(k, at)| {
            if unreadable.contains(&k) {
                return None;
            }
            let mut it = items.remove(&k)?;
            // Later than the account's, which is how Stremio's clients notice a change.
            let account = mtimes.get(&k).filter(|m| **m != i64::MAX);
            it["_mtime"] = iso(account.map_or(at, |m| at.max(m + 1))).into();
            Some(it)
        })
        .collect()
}

// ---------- Download ----------

/// Build an import from Stremio account API results: `addonCollectionGet` and `datastoreGet` of `libraryItem`.
/// Shaped like localStorage and parsed by [`parse`], so it gets the same validation.
pub fn from_account(addons: &Value, library: &Value) -> Result<Import> {
    // An unexpected shape must fail, not sync as empty.
    if !addons["addons"].is_array() || !library.is_array() {
        bail!("Stremio API: unexpected addon or library response");
    }
    let list = library.as_array().into_iter().flatten();
    let items: serde_json::Map<String, Value> = list.filter_map(|it| Some((it["_id"].as_str()?.to_string(), it.clone()))).collect();
    if items.is_empty() && library.as_array().is_some_and(|l| !l.is_empty()) {
        bail!("Stremio API: unexpected library item shape");
    }
    let kv = HashMap::from([
        ("profile".to_string(), json!({ "addons": addons["addons"] }).to_string()),
        ("library".to_string(), json!({ "items": items }).to_string()),
    ]);
    parse(&kv)
}

/// What the account holds after a sync.
#[derive(Debug)]
pub struct Synced {
    addons: Vec<Value>,
    /// When the account's addon list had last changed before this sync (unix ms).
    addons_changed: i64,
    library: Vec<Value>,
    /// Watched episodes that were uploaded, by series.
    episodes: HashMap<String, String>,
    /// Whether the addon list was uploaded, and how many library items.
    pub sent: (bool, usize),
}

impl Synced {
    /// Bring the DB up to the account. What changed here while the sync ran is newer, so it stays for the next one.
    pub fn save(&self, db: &Db) -> Result<()> {
        let mut imp = from_account(&json!({ "addons": self.addons }), &Value::from_iter(self.library.iter().cloned()))?;
        // Episode marks are merged with the local ones once the episode list is known.
        imp.bitfields.clear();
        db.transaction(|| {
            self.save_removed_addons(db)?;
            let account_order = addons_ordered(db)? <= self.addons_changed;
            self.save_items(db)?;
            let (installed, at) = (db.addon_times()?, self.addons_changed.min(db.now_ms()?));
            imp.save_rows(db)?;
            // As of the account's list, so a removal there right after it is newer.
            for (u, _) in imp.addons.iter().filter(|(u, _)| !installed.contains_key(u)) {
                db.set_addon_time(u, at)?;
            }
            let urls: Vec<String> = urls(&self.addons).into_iter().map(String::from).collect();
            if account_order {
                db.set_addon_positions(&urls)?;
                settings::ADDONS_REORDERED.set(db, &at)?;
            }
            settings::ACCOUNT_ADDONS.set(db, &urls)
        })
    }

    fn save_removed_addons(&self, db: &Db) -> Result<()> {
        let (before, now) = (settings::ACCOUNT_ADDONS.get(db)?, urls(&self.addons));
        for (u, at) in db.addon_times()? {
            if before.contains(&u) && !now.contains(&u.as_str()) && at <= self.addons_changed {
                db.drop_addon(&u)?;
            }
        }
        // Installed on another device after it was removed here.
        for (u, at) in db.marks(Mark::Unaddon)? {
            if at.is_some_and(|at| at <= self.addons_changed) && now.contains(&u.as_str()) && !before.contains(&u) {
                db.clear_mark(Mark::Unaddon, &u)?;
            }
        }
        Ok(())
    }

    /// Everything an import, which only adds, would leave behind or skip.
    fn save_items(&self, db: &Db) -> Result<()> {
        let (unsaved, watched, unwatched) = (db.marks(Mark::Unsaved)?, db.marks(Mark::Watched)?, db.marks(Mark::Unwatched)?);
        let account_saved: HashSet<_> = settings::ACCOUNT_SAVED.get(db)?.into_iter().collect();
        let mut saved = Vec::new();
        for it in &self.library {
            let Some(k) = item_key(it) else { continue };
            if !readable_state(it) {
                // Keep the previous membership until a readable item can confirm a change.
                if account_saved.contains(&k) {
                    saved.push(k);
                }
                continue;
            }
            if in_library(it) {
                saved.push(k.clone());
            }
            let changed = mtime(it);
            let older = |marks: &Marks| matches!(marks.get(&k), Some(Some(at)) if *at <= changed);
            if in_library(it) && older(&unsaved) {
                db.clear_mark(Mark::Unsaved, &k)?;
            } else if !in_library(it) && (!history_only(it) || account_saved.contains(&k)) {
                db.drop_saved_title(&k, changed)?;
            }
            match watched_status(it) {
                Some(false) => db.drop_watched(&k, changed)?,
                Some(true) if older(&unwatched) => db.clear_mark(Mark::Unwatched, &k)?,
                // Now on both sides, so it can be dated: a later unwatch on the account applies here.
                Some(true) if watched.get(&k) == Some(&None) => db.mark_at(Mark::Watched, &k, changed)?,
                _ => {}
            }
            let kind = it["type"].as_str().unwrap_or_default();
            if it["state"]["timeOffset"].as_f64() == Some(0.0)
                && let (Some(video), Some(at)) = (progress_video(it), last_watched(it))
            {
                db.drop_progress(&key::item(kind, video), at)?;
            }
            if kind != "movie" {
                let field = episodes(it).map(String::from);
                let same = settings::EPISODES_UPLOAD.get_at(db, &k)? == field;
                // What was sent is the merged state, even if the marks changed again meanwhile.
                if field.is_some() && (same || self.episodes.get(&k) == field.as_ref()) {
                    settings::EPISODES_BASE.set_at(db, &k, &field)?;
                }
                if field.is_some() && same {
                    settings::EPISODES_UPLOAD.clear_at(db, &k)?;
                }
                set_or_clear(db, &settings::ACCOUNT_EPISODES, &k, field)?;
            }
        }
        settings::ACCOUNT_SAVED.set(db, &saved)
    }
}

fn set_or_clear(db: &Db, setting: &settings::Setting<Option<String>>, key: &str, v: Option<String>) -> Result<()> {
    match v {
        Some(_) => setting.set_at(db, key, &v),
        None => setting.clear_at(db, key),
    }
}

/// Whether the regular episodes of `videos` are in the order of the season and episode in their ids (`<series>:<season>:<episode>`), where they have them.
fn in_id_order(videos: &[&Video]) -> bool {
    let of = |v: &&Video| -> Option<(u32, u32)> {
        let mut parts = v.id.rsplitn(3, ':');
        let (e, s) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        parts.next()?;
        Some((s, e)).filter(|(s, _)| *s > 0)
    };
    videos.iter().filter_map(of).is_sorted()
}

/// Merge the account's watched episodes of `series` with the marks here, now that its `videos` are known: an episode
/// changed on one side since the last merge takes that side. What the account lacks is kept for the next upload.
pub fn merge_episodes(db: &Db, series: &MetaPreview, videos: &[Video]) -> Result<()> {
    let k = key::item(&series.kind, &series.id);
    let (account, base) = (settings::ACCOUNT_EPISODES.get_at(db, &k)?, settings::EPISODES_BASE.get_at(db, &k)?);
    let ordered = ordered_videos(videos);
    let decode = |f: &str| decode_ordered(f, &ordered).map(|ids| ids.into_iter().collect::<HashSet<_>>());
    let Some(there) = account.as_deref().map_or(Some(HashSet::new()), decode) else { return Ok(()) };
    let before = base.as_deref().and_then(decode);
    // Some addons use opaque video IDs. Only narrow to one series when every ID uses its prefix.
    let episode_prefix = format!("{}:", series.id);
    let shared = videos.iter().all(|v| v.id.starts_with(&episode_prefix));
    let prefix = key::item(&series.kind, if shared { &episode_prefix } else { "" });
    let marks = db.marks_under(Mark::Watched, &prefix)?;
    let unmarked = db.marks_under(Mark::Unwatched, &prefix)?;
    let mut queued_upload = false;
    db.transaction(|| {
        let mut merged = HashSet::new();
        for v in &ordered {
            let ek = key::item(&series.kind, &v.id);
            let (here, there) = (marks.contains_key(&ek), there.contains(&v.id));
            let on = match &before {
                Some(b) if here == b.contains(&v.id) => there,
                Some(_) => here,
                None => here || there && !unmarked.contains_key(&ek),
            };
            if on {
                merged.insert(v.id.clone());
            }
            if on && !here {
                db.set_setting(&Mark::Watched.key(&ek), "1")?;
                db.clear_mark(Mark::Unwatched, &ek)?;
            } else if here && !on {
                db.clear_mark(Mark::Watched, &ek)?;
            }
        }
        set_or_clear(db, &settings::EPISODES_BASE, &k, account.clone())?;
        // A list that lacks episodes marked here, or has them in another order than their ids say, would be read as other
        // episodes by other devices.
        let listed: HashSet<&str> = videos.iter().map(|v| v.id.as_str()).collect();
        let missing = marks.keys().filter_map(|m| key::id_of(m, &series.kind))
            .any(|id| id.starts_with(&episode_prefix) && !listed.contains(id));
        if missing || !in_id_order(&ordered) {
            crate::elog!("watched episodes of {k} not uploaded: the addon's episode list doesn't match them");
            // One still waiting is from before the changes here since. The marks stay, and the next list that fits makes a new one.
            return settings::EPISODES_UPLOAD.clear_at(db, &k);
        }
        let upload = (merged != there).then(|| encode_ordered(&ordered, |v| merged.contains(&v.id))).flatten();
        if upload != settings::EPISODES_UPLOAD.get_at(db, &k)? {
            if upload.is_some() {
                settings::HISTORY_TITLE.set_at(db, &k, &Some((series.name.clone(), series.poster.clone())))?;
                queued_upload = true;
            }
            set_or_clear(db, &settings::EPISODES_UPLOAD, &k, upload)?;
        }
        Ok(())
    })?;
    if queued_upload {
        db.touch();
    }
    Ok(())
}

// ---------- API ----------

/// `result` of a Stremio API response body, or an error with its (sanitized) message.
pub fn api_result(body: &[u8]) -> Result<Value> {
    let mut v: Value = serde_json::from_slice(body).context("Stremio API: invalid response")?;
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        bail!("Stremio API: {}", sanitize_text(e["message"].as_str().unwrap_or("request failed"), 200));
    }
    v.get_mut("result").map(Value::take).filter(|r| !r.is_null()).context("Stremio API: no result")
}

/// POST `body` to method `method` of the API at `api`; its `result`, or its `error` message. Errors come back as JSON whatever the status.
async fn call(client: &AddonClient, api: &str, method: &str, body: Value) -> Result<Value> {
    // A whole library takes longer than the client's 15 s default.
    let (status, out) = client.post_json(&format!("{api}{method}"), &body, std::time::Duration::from_secs(120), MAX_API_BODY).await.context("Stremio API")?;
    api_result(&out).with_context(|| format!("HTTP {status}"))
}

/// A signed-in Stremio account.
#[derive(Clone)]
pub struct Account {
    pub client: AddonClient,
    /// Base URL of the API, [`API_URL`] outside tests.
    pub api: String,
    pub auth_key: String,
}

impl Account {
    /// Sign in; returns the account's auth key.
    pub async fn login(client: &AddonClient, api: &str, email: &str, password: &str) -> Result<String> {
        let r = call(client, api, "login", json!({"type": "Login", "email": email, "password": password, "facebook": false})).await?;
        r["authKey"].as_str().filter(|k| !k.is_empty()).map(String::from).context("Stremio API: no auth key")
    }

    async fn call(&self, method: &str, mut body: Value) -> Result<Value> {
        body["authKey"] = self.auth_key.as_str().into();
        call(&self.client, &self.api, method, body).await
    }

    pub async fn logout(&self) -> Result<()> {
        self.call("logout", json!({"type": "Logout"})).await.map(drop)
    }

    /// Upload what is newer in `up` than on the account; returns what the account holds then.
    pub async fn sync(&self, up: &Upload) -> Result<Synced> {
        let (remote, library) = tokio::try_join!(
            self.call("addonCollectionGet", json!({"type": "AddonCollectionGet", "update": true})),
            self.call("datastoreGet", json!({"collection": "libraryItem", "ids": [], "all": true})),
        )?;
        // Checks both shapes before anything is uploaded.
        from_account(&remote, &library)?;
        let addons = addon_collection(up, &remote)?;
        let changes = library_changes(up, &library);
        let sent = (urls(&addons) != urls(remote["addons"].as_array().map_or(&[], Vec::as_slice)), changes.len());
        if sent.0 {
            self.call("addonCollectionSet", json!({"type": "AddonCollectionSet", "addons": addons})).await?;
        }
        if !changes.is_empty() {
            self.call("datastorePut", json!({"collection": "libraryItem", "changes": changes})).await?;
        }
        let put: HashSet<String> = changes.iter().filter_map(item_key).collect();
        let rest = library.as_array().into_iter().flatten().filter(|it| !item_key(it).is_some_and(|k| put.contains(&k)));
        let library = rest.cloned().chain(changes).collect();
        let episodes = up.episodes.iter().filter(|e| put.contains(&e.series)).map(|e| (e.series.clone(), e.field.clone())).collect();
        Ok(Synced { addons, addons_changed: addons_changed(&remote), library, episodes, sent })
    }
}
