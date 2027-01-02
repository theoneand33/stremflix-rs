//! Every app setting: its key in the settings table, its default, and how it is stored.
//! A missing or invalid stored value reads as the default.

use crate::db::Db;
use crate::i18n::LANGUAGES;
use crate::play_queue::PlayQueue;
use crate::shortcuts::{Action, Chord};
use crate::player::{BOOSTS, BUFFER_SIZES, PASSTHROUGHS, Delays, PICTURE_RANGE, READ_AHEADS, SPEEDS, SubStyle, Tuning, VOLUME_MAX, valid_font};
use crate::torrent::Profile;
use anyhow::Result;
use std::collections::HashMap;

/// One setting, or with `get_at`/`set_at` a family of them keyed `<key>:<suffix>`.
pub struct Setting<T> {
    pub key: &'static str,
    default: fn() -> T,
    decode: fn(&str) -> Option<T>,
    encode: fn(&T) -> String,
}

impl<T> Setting<T> {
    pub const fn new(key: &'static str, default: fn() -> T, decode: fn(&str) -> Option<T>, encode: fn(&T) -> String) -> Self {
        Self { key, default, decode, encode }
    }

    pub fn get(&self, db: &Db) -> Result<T> {
        self.read(db, self.key)
    }

    pub fn set(&self, db: &Db, v: &T) -> Result<()> {
        db.set_setting(self.key, &(self.encode)(v))
    }

    pub fn clear(&self, db: &Db) -> Result<()> {
        db.remove_setting(self.key)
    }

    pub fn get_at(&self, db: &Db, suffix: &str) -> Result<T> {
        self.read(db, &self.key_at(suffix))
    }

    pub fn set_at(&self, db: &Db, suffix: &str, v: &T) -> Result<()> {
        db.set_setting(&self.key_at(suffix), &(self.encode)(v))
    }

    pub fn clear_at(&self, db: &Db, suffix: &str) -> Result<()> {
        db.remove_setting(&self.key_at(suffix))
    }

    /// Every valid member of the family: suffix and value.
    pub fn all(&self, db: &Db) -> Result<Vec<(String, T)>> {
        Ok(db.settings_under(&self.key_at(""))?.into_iter().filter_map(|(k, v)| Some((k, (self.decode)(&v)?))).collect())
    }

    /// The settings-table key of family member `suffix`.
    pub fn key_at(&self, suffix: &str) -> String {
        format!("{}:{suffix}", self.key)
    }

    /// Key and stored text of `v`, for writing several settings after a UI pass.
    pub fn entry(&self, v: &T) -> (&'static str, String) {
        (self.key, (self.encode)(v))
    }

    fn read(&self, db: &Db, key: &str) -> Result<T> {
        Ok(db.setting(key)?.as_deref().and_then(self.decode).unwrap_or_else(self.default))
    }
}

const fn flag(key: &'static str, default: fn() -> bool) -> Setting<bool> {
    let decode: fn(&str) -> Option<bool> = |s| match s {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    };
    Setting::new(key, default, decode, |b| if *b { "1" } else { "0" }.into())
}

const fn text(key: &'static str) -> Setting<String> {
    Setting::new(key, String::new, |s| Some(s.into()), String::clone)
}

/// mpv refuses to start with a language list it can't read, and an import can hold anything.
const fn langs(key: &'static str) -> Setting<String> {
    Setting::new(key, String::new, crate::player::valid_langs, String::clone)
}

/// Keys hold `|` and URLs, so a list is a JSON array.
const fn keys(key: &'static str) -> Setting<Vec<String>> {
    Setting::new(key, Vec::new, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default())
}

/// A number, or the default when it does not parse.
macro_rules! number {
    ($key:expr, $t:ty, $default:expr) => {
        Setting::<$t>::new($key, || $default, |s| s.parse().ok(), |v| v.to_string())
    };
}

pub const POSTER_MENU: Setting<bool> = flag("poster_menu", || false);
pub const LIBRARY_PROGRESS: Setting<bool> = flag("library_progress", || false);
pub const BOOKMARKS: Setting<bool> = flag("bookmarks", || false);
pub const DUAL_SUBS: Setting<bool> = flag("dual_subs", || false);
pub const STORAGE: Setting<bool> = flag("storage", || false);
pub const WATCH_STATS: Setting<bool> = flag("watch_stats", || false);
pub const WATCH_MS: Setting<u64> = number!("watch_ms", u64, 0);
pub const COUNTED_TITLE: Setting<bool> = flag("counted_title", || false);
pub const DISCORD: Setting<bool> = flag("discord", || false);
pub const QUALITY: Setting<String> = text("preferred_quality");
pub const DISCORD_ID: Setting<String> = text("discord_id");
pub const MARKS: Setting<Vec<(u64, String)>> = Setting::new("bookmarks_at", Vec::new, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default());

pub const THEME_LIGHT: Setting<bool> = Setting::new("theme", || false, |s| Some(s == "light"), |l| if *l { "light" } else { "dark" }.into());
/// Accent color by name; the widgets decide what an unknown one shows.
pub const ACCENT: Setting<String> = text("accent");
pub const REDUCE_MOTION: Setting<bool> = flag("reduce_motion", || false);
pub const UI_SCALE: Setting<f32> = Setting::new("ui_scale", || 1.0, |s| s.parse().ok().map(clamp_scale), |v| v.to_string());
pub const SUB_STYLE: Setting<SubStyle> = Setting::new("sub_style", SubStyle::default, |s| Some(SubStyle::decode(s)), SubStyle::encode);
/// Font of subtitles without one of their own; empty is mpv's default.
pub const SUB_FONT: Setting<String> = Setting::new("sub_font", String::new, valid_font, String::clone);
/// At `delays:<progress key>`: subtitle and audio delay of one video.
pub const DELAYS: Setting<Delays> = Setting::new("delays", Delays::default, Delays::decode, Delays::encode);
/// Videos start with subtitles off: `None` until chosen once (see [`subs_off`]).
pub const SUB_OFF: Setting<Option<bool>> = Setting::new("sub_off", || None, |s| Some(Some(!matches!(s, "0" | ""))), |v| if *v == Some(true) { "1" } else { "0" }.into());
/// Hide subtitles while the audio is in their language.
pub const SUB_SMART: Setting<bool> = flag("sub_smart", || false);
/// Preferred audio / subtitle languages (mpv `alang` / `slang`), already validated.
pub const ALANG: Setting<String> = langs("alang");
pub const SLANG: Setting<String> = langs("slang");
/// Only explicit choices, keyed by the parent title in this profile's database.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct SeriesPlayback {
    pub audio: Option<TrackChoice>,
    pub subtitles: Option<SubtitleChoice>,
    pub speed: Option<f64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum SubtitleChoice {
    Off,
    Track(TrackChoice),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct TrackChoice {
    pub lang: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
}

pub const SERIES_PLAYBACK: Setting<SeriesPlayback> = Setting::new("series_playback", SeriesPlayback::default, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default());
pub const DEFAULT_SPEED: Setting<f64> = Setting::new("default_speed", || 1.0, |s| s.parse().ok().filter(|v| SPEEDS.contains(v)), |v| v.to_string());
pub const VOLUME: Setting<f64> = Setting::new("volume", || 100.0, |s| s.parse().ok().filter(|v| (0.0..=VOLUME_MAX).contains(v)), |v| v.to_string());
pub const SEEK_STEP_RANGE: std::ops::RangeInclusive<u32> = 1..=600;
/// Short and long seek in seconds (by default the arrow keys, plain and with Shift).
pub const SEEK_STEP: Setting<u32> = Setting::new("seek_step", || 10, |s| s.parse().ok().filter(|v| SEEK_STEP_RANGE.contains(v)), |v| v.to_string());
pub const SEEK_STEP_SHIFT: Setting<u32> = Setting::new("seek_step_shift", || 30, |s| s.parse().ok().filter(|v| SEEK_STEP_RANGE.contains(v)), |v| v.to_string());
pub const HWDEC: Setting<bool> = flag("hwdec", || true);
pub const BRIGHTNESS: Setting<i32> = Setting::new("brightness", || 0, decode_picture, |v| v.to_string());
pub const CONTRAST: Setting<i32> = Setting::new("contrast", || 0, decode_picture, |v| v.to_string());
/// Bytes read ahead of playback (0 is mpv's default) and seconds (0 is until those bytes are full; unset is up to [`Tuning::read_ahead`]).
pub const BUFFER: Setting<u64> = Setting::new("buffer", || 0, |s| s.parse().ok().filter(|v| BUFFER_SIZES.iter().any(|c| c.1 == *v)), |v| v.to_string());
pub const READ_AHEAD: Setting<Option<u64>> = Setting::new("read_ahead", || None, |s| s.parse().ok().filter(|v| READ_AHEADS.iter().any(|c| c.1 == *v)).map(Some), |v| v.map(|v| v.to_string()).unwrap_or_default());
/// Audio formats sent to the output undecoded.
pub const PASSTHROUGH: Setting<String> = Setting::new("audio_passthrough", String::new, |s| PASSTHROUGHS.iter().any(|c| c.1 == s).then(|| s.into()), String::clone);
/// Output device by mpv's name for it; empty is the system's default.
pub const AUDIO_DEVICE: Setting<String> = text("audio_device");
/// Even out quiet and loud scenes.
pub const NORMALIZE: Setting<bool> = flag("audio_normalize", || false);
/// Decibels added to the volume.
pub const BOOST: Setting<u32> = Setting::new("audio_boost", || 0, |s| s.parse().ok().filter(|v| BOOSTS.iter().any(|c| c.1 == *v)), |v| v.to_string());
/// Paths of the user's GLSL shaders, in the order they run.
pub const SHADERS: Setting<Vec<String>> = keys("shaders");
pub const AUTOPLAY_NEXT: Setting<bool> = flag("autoplay_next", || true);
/// Opt-in switches, read together as [`Switches`].
pub const REMEMBER_SERIES: Setting<bool> = flag("remember_series", || false);
pub const AUTO_SKIP: Setting<bool> = flag("auto_skip", || false);
pub const STILL_WATCHING: Setting<bool> = flag("still_watching", || false);
pub const TIME_LEFT: Setting<bool> = flag("time_left", || false);
pub const CHAPTER_MARKS: Setting<bool> = flag("chapter_marks", || false);
pub const REWIND_RESUME: Setting<bool> = flag("rewind_resume", || false);
pub const EARLY_CURSOR: Setting<bool> = flag("early_cursor", || false);
pub const CINEMA: Setting<bool> = flag("cinema", || false);
pub const HIDE_WATCHED: Setting<bool> = flag("hide_watched", || false);
pub const VIEWED: Setting<bool> = flag("viewed", || false);
pub const PINS: Setting<Vec<crate::addon::MetaPreview>> = previews("pins");
pub const VIEWED_TITLES: Setting<Vec<crate::addon::MetaPreview>> = previews("viewed_titles");
pub const SERIES_KEYS: Setting<Vec<String>> = keys("series_keys");

const fn previews(key: &'static str) -> Setting<Vec<crate::addon::MetaPreview>> {
    Setting::new(key, Vec::new, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default())
}

pub const HIDE_SPOILERS: Setting<bool> = flag("hide_spoilers", || false);
/// Go on to the title's next stream when one fails.
pub const AUTO_NEXT_STREAM: Setting<bool> = flag("auto_next_stream", || false);
/// Not in [`EXPORTED`]: it can hold local paths.
pub const PLAY_QUEUE: Setting<PlayQueue> = Setting::new("play_queue", PlayQueue::default, PlayQueue::decode, PlayQueue::encode);
pub const INTRODB: Setting<bool> = flag("introdb", || true);
pub const NOTIFY_EPS: Setting<bool> = flag("notify_eps", || true);
pub const TRAY_ON_CLOSE: Setting<bool> = flag("tray_on_close", || false);
pub const PAUSE_ON_MINIMIZE: Setting<bool> = flag("pause_on_minimize", || false);
/// Play videos in a window of their own.
pub const PLAYER_WINDOW: Setting<bool> = flag("player_in_window", || false);
/// Code of the UI's language, one of [`LANGUAGES`]; empty follows the system.
pub const LANGUAGE: Setting<String> = Setting::new("language", String::new, |s| LANGUAGES.iter().any(|l| l.code == s).then(|| s.into()), String::clone);
/// Sections the user can hide. Home and Settings always show, so a hidden one can be brought back.
pub const SHOW_DISCOVER: Setting<bool> = flag("show_discover", || true);
pub const SHOW_LIBRARY: Setting<bool> = flag("show_library", || true);
/// The Calendar section of the Library page.
pub const SHOW_CALENDAR: Setting<bool> = flag("show_calendar", || true);
/// At `shortcut:<action id>`: the key the user gave an action, `None` for none (see [`crate::shortcuts`]).
pub const SHORTCUT: Setting<Option<Chord>> = Setting::new("shortcut", || None, |s| if s.is_empty() { Some(None) } else { Chord::parse(s).map(Some) }, |c| c.map(|c| c.to_string()).unwrap_or_default());
/// External player command, e.g. `vlc` or `mpv --fs`.
pub const EXTERNAL_PLAYER: Setting<String> = Setting::new("external_player", || "vlc".into(), |s| Some(s.into()), String::clone);
pub const USER_AGENT: Setting<String> = text("user_agent");
/// Torrent download folder; empty is inside the data folder.
pub const TORRENT_DIR: Setting<String> = text("torrent_dir");
/// Bytes of stopped torrents kept (0 = delete a torrent when its playback stops).
pub const TORRENT_CACHE: Setting<u64> = number!("torrent_cache", u64, 0);
pub const TORRENT_PROFILE: Setting<Profile> = Setting::new("torrent_profile", || Profile::Default, |s| Some(Profile::from_label(s)), |p| p.label().into());
/// Bytes/s; 0 is unlimited.
pub const TORRENT_DOWN_LIMIT: Setting<u32> = number!("torrent_down_limit", u32, 0);
pub const TORRENT_UP_LIMIT: Setting<u32> = number!("torrent_up_limit", u32, 0);
/// Port peers can connect to; 0 is off.
pub const TORRENT_PORT: Setting<u16> = Setting::new("torrent_port", || 0, |s| parse_port(s), |v| v.to_string());
/// Ask the router to forward that port.
pub const TORRENT_FORWARD: Setting<bool> = flag("torrent_forward", || false);
/// 0 is no limit of that kind.
pub const SEED_RATIO: Setting<f64> = number!("seed_ratio", f64, 0.0);
pub const SEED_SECS: Setting<u64> = number!("seed_secs", u64, 0);
/// Proxy type ("", "http", "socks5"), host:port, username, password; applied at startup.
pub const PROXY: [Setting<String>; 4] = [text("proxy_kind"), text("proxy_addr"), text("proxy_user"), text("proxy_pass")];
/// Custom Home row order and hidden rows (row keys).
pub const HOME_ORDER: Setting<Vec<String>> = keys("home_order");
pub const HOME_HIDDEN: Setting<Vec<String>> = keys("home_hidden");
/// Home rows renamed by the user: row key to title.
pub const HOME_TITLES: Setting<HashMap<String, String>> = Setting::new("home_titles", HashMap::new, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default());
/// Addon priority per content type, at `addon_order:<type>`: addon URLs, first = highest.
pub const ADDON_ORDER: Setting<Vec<String>> = keys("addon_order");
/// `<series id>:<episode id>` keys already notified, plus a `<series id>:` marker per series.
pub const NOTIFIED_EPS: Setting<Vec<String>> = keys("notified_eps");
pub const SEARCH_HISTORY: Setting<Vec<String>> = Setting::new("search_history", Vec::new, |s| Some(decode_history(s)), |h| h.join("\n"));
pub const LAST_FOLDER: Setting<String> = text("last_folder");
/// PIN of a child-safe profile; empty when it is not locked.
// shortcut: kept as typed in the profile's database, which anyone who can read it can also edit; hash it if the lock must resist that.
pub const CHILD_PIN: Setting<String> = text("child_pin");
/// Stremio account auth key; `None` when signed out.
pub const STREMIO_AUTH: Setting<Option<String>> = Setting::new("stremio_auth", || None, |s| Some(Some(s.to_owned()).filter(|k| !k.is_empty())), |k| k.clone().unwrap_or_default());
pub const STREMIO_EMAIL: Setting<String> = text("stremio_email");
/// At `series:<episode progress key>`: the series id, for history whose key holds only the video id.
pub const EPISODE_SERIES: Setting<Option<String>> = Setting::new("series", || None, |s| Some(Some(s.into())), |v| v.clone().unwrap_or_default());
/// At `binge:<series key>`: the binge group the series last played from; `None` if none.
pub const BINGE_GROUP: Setting<Option<String>> = Setting::new("binge", || None, |s| Some(Some(s.to_owned()).filter(|g| !g.is_empty())), |v| v.clone().unwrap_or_default());
/// Addon URLs the Stremio account held after the last sync: one missing there now was removed there.
pub const ACCOUNT_ADDONS: Setting<Vec<String>> = keys("account_addons");
/// Titles in the Stremio account's library after the last sync: one only in its history now was removed there and then played.
pub const ACCOUNT_SAVED: Setting<Vec<String>> = keys("account_saved");
/// When the addon order was last changed, here or on the account at the last sync (unix ms).
pub const ADDONS_REORDERED: Setting<i64> = number!("addons_reordered", i64, 0);
/// At `account_episodes:<series key>`: the watched-episodes bitfield the account held at the last sync.
pub const ACCOUNT_EPISODES: Setting<Option<String>> = Setting::new("account_episodes", || None, |s| Some(Some(s.into())), |v| v.clone().unwrap_or_default());
/// At `episodes_base:<series key>`: the account's bitfield the local episode marks were last merged with.
pub const EPISODES_BASE: Setting<Option<String>> = Setting::new("episodes_base", || None, |s| Some(Some(s.into())), |v| v.clone().unwrap_or_default());
/// At `episodes_upload:<series key>`: the bitfield to send, when the local marks differ from the account's.
pub const EPISODES_UPLOAD: Setting<Option<String>> = Setting::new("episodes_upload", || None, |s| Some(Some(s.into())), |v| v.clone().unwrap_or_default());
/// At `title:<key>`: name and poster of a title with history here, to add it to the account.
pub const HISTORY_TITLE: Setting<Option<(String, Option<String>)>> = Setting::new("title", || None, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default());
/// At `bitfield:<series key>`: episodes imported as watched from a local Stremio, until applied as local marks.
pub const WATCHED_BITFIELD: Setting<Option<String>> = Setting::new("bitfield", || None, |s| Some(Some(s.into())), |v| v.clone().unwrap_or_default());

/// At `auto_download:<series key>`: a series whose next episodes are downloaded; `None` when it is not turned on.
pub const AUTO_DOWNLOAD: Setting<Option<AutoSeries>> = Setting::new("auto_download", || None, |s| serde_json::from_str(s).ok(), |v| serde_json::to_string(v).unwrap_or_default());
/// Delete the files automatic downloads made once their episode was watched.
pub const DELETE_WATCHED: Setting<bool> = flag("delete_watched_downloads", || false);

/// How a series is downloaded automatically.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutoSeries {
    pub name: String,
    /// Unwatched episodes to keep on disk.
    pub keep: usize,
    /// Ids of episodes whose download the user removed.
    #[serde(default)]
    pub skip: Vec<String>,
}

/// Settings an export carries, besides the shortcuts. Not secrets (`stremio_auth`), local paths, or `external_player` (a command to run).
const EXPORTED: [&str; 11] = [AUTOPLAY_NEXT.key, HWDEC.key, SUB_STYLE.key, SUB_FONT.key, SUB_OFF.key, SUB_SMART.key, TORRENT_CACHE.key, TORRENT_PROFILE.key, DEFAULT_SPEED.key, ALANG.key, SLANG.key];

/// The keys of every setting an export carries.
pub fn exported() -> impl Iterator<Item = String> {
    EXPORTED.into_iter().map(String::from).chain(Action::ALL.iter().map(|a| SHORTCUT.key_at(a.id())))
}

/// Whether videos start with subtitles off: as last chosen, else off on a fresh install and on with a legacy `slang`.
pub fn subs_off(db: &Db) -> Result<bool> {
    Ok(match SUB_OFF.get(db)? {
        Some(off) => off,
        None => SLANG.get(db)?.is_empty(),
    })
}

/// Playback and browsing options that start off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Switches {
    pub remember_series: bool,
    /// Skip intros and recaps without the button.
    pub auto_skip: bool,
    /// Ask after several episodes played by themselves.
    pub still_watching: bool,
    /// Show the time left and when the video ends.
    pub time_left: bool,
    /// Mark the chapters on the seek bar.
    pub chapter_marks: bool,
    /// Keep pictures of unwatched episodes off the screen.
    pub hide_spoilers: bool,
    pub rewind_resume: bool,
    pub early_cursor: bool,
    pub cinema: bool,
    pub hide_watched: bool,
    pub viewed: bool,
    pub poster_menu: bool,
    pub library_progress: bool,
    pub bookmarks: bool,
    pub dual_subs: bool,
    pub storage: bool,
    pub watch_stats: bool,
    pub discord: bool,
}

pub fn switches(db: &Db) -> Result<Switches> {
    Ok(Switches {
        remember_series: REMEMBER_SERIES.get(db)?,
        auto_skip: AUTO_SKIP.get(db)?,
        still_watching: STILL_WATCHING.get(db)?,
        time_left: TIME_LEFT.get(db)?,
        chapter_marks: CHAPTER_MARKS.get(db)?,
        hide_spoilers: HIDE_SPOILERS.get(db)?,
        rewind_resume: REWIND_RESUME.get(db)?,
        early_cursor: EARLY_CURSOR.get(db)?,
        cinema: CINEMA.get(db)?,
        hide_watched: HIDE_WATCHED.get(db)?,
        viewed: VIEWED.get(db)?,
        poster_menu: POSTER_MENU.get(db)?,
        library_progress: LIBRARY_PROGRESS.get(db)?,
        bookmarks: BOOKMARKS.get(db)?,
        dual_subs: DUAL_SUBS.get(db)?,
        storage: STORAGE.get(db)?,
        watch_stats: WATCH_STATS.get(db)?,
        discord: DISCORD.get(db)?,
    })
}

/// What a video starts with besides its source and subtitles.
pub fn tuning(db: &Db) -> Result<Tuning> {
    Ok(Tuning {
        brightness: BRIGHTNESS.get(db)?,
        contrast: CONTRAST.get(db)?,
        buffer: BUFFER.get(db)?,
        read_ahead: READ_AHEAD.get(db)?,
        passthrough: PASSTHROUGH.get(db)?,
        audio_device: AUDIO_DEVICE.get(db)?,
        normalize: NORMALIZE.get(db)?,
        boost: BOOST.get(db)?,
        shaders: SHADERS.get(db)?,
    })
}

fn decode_picture(s: &str) -> Option<i32> {
    s.parse().ok().filter(|v| PICTURE_RANGE.contains(v))
}

/// A listen port as typed: empty or 0 is off. Lower ones than 1024 need administrator rights.
pub fn parse_port(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.is_empty() { Some(0) } else { s.parse().ok().filter(|p| *p == 0 || *p >= 1024) }
}

/// Bounds a UI zoom factor to 0.75-2.0 in 0.05 steps; non-finite falls back to 1.0.
pub fn clamp_scale(z: f32) -> f32 {
    if z.is_finite() { ((z * 20.0).round() / 20.0).clamp(0.75, 2.0) } else { 1.0 }
}

const HISTORY_MAX: usize = 10;
const HISTORY_QUERY_MAX: usize = 100;

/// Puts `q` first in `h`: trimmed, capped in length, deduped case-insensitively, list capped.
pub fn push_history(h: &mut Vec<String>, q: &str) {
    let q: String = q.trim().chars().take(HISTORY_QUERY_MAX).collect();
    if q.is_empty() {
        return;
    }
    h.retain(|x| x.to_lowercase() != q.to_lowercase());
    h.insert(0, q);
    h.truncate(HISTORY_MAX);
}

fn decode_history(s: &str) -> Vec<String> {
    let mut h = Vec::new();
    for l in s.lines().rev() {
        push_history(&mut h, l);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn missing_or_invalid_values_read_as_the_default() {
        let (_d, db) = db();
        assert!(HWDEC.get(&db).unwrap() && !TRAY_ON_CLOSE.get(&db).unwrap());
        assert_eq!(SEEK_STEP.get(&db).unwrap(), 10);
        for bad in ["0", "601", "x", ""] {
            db.set_setting(SEEK_STEP.key, bad).unwrap();
            assert_eq!(SEEK_STEP.get(&db).unwrap(), 10, "{bad}");
        }
        db.set_setting(VOLUME.key, "500").unwrap();
        assert_eq!(VOLUME.get(&db).unwrap(), 100.0);
        db.set_setting(UI_SCALE.key, "9").unwrap();
        assert_eq!(UI_SCALE.get(&db).unwrap(), 2.0);
        db.set_setting(STREMIO_AUTH.key, "").unwrap();
        assert_eq!(STREMIO_AUTH.get(&db).unwrap(), None);
    }

    #[test]
    fn tuning_reads_what_was_saved_and_drops_values_not_offered() {
        let (_d, db) = db();
        assert_eq!(tuning(&db).unwrap(), Tuning::default());
        let t = Tuning { brightness: -15, contrast: 20, buffer: BUFFER_SIZES[2].1, read_ahead: Some(READ_AHEADS[2].1), passthrough: PASSTHROUGHS[1].1.into(), audio_device: "pulse/tv".into(), normalize: true, boost: BOOSTS[2].1, shaders: vec!["/s/a:b.glsl".into(), "/s/crt.glsl".into()] };
        for (k, v) in [BRIGHTNESS.entry(&t.brightness), CONTRAST.entry(&t.contrast), BUFFER.entry(&t.buffer), READ_AHEAD.entry(&t.read_ahead), PASSTHROUGH.entry(&t.passthrough), AUDIO_DEVICE.entry(&t.audio_device), NORMALIZE.entry(&t.normalize), BOOST.entry(&t.boost), SHADERS.entry(&t.shaders)] {
            db.set_setting(k, &v).unwrap();
        }
        assert_eq!(tuning(&db).unwrap(), t);
        for (k, bad) in [(BRIGHTNESS.key, "101"), (CONTRAST.key, "NaN"), (BUFFER.key, "7"), (READ_AHEAD.key, "-1"), (PASSTHROUGH.key, "ac3,x"), (AUDIO_DEVICE.key, ""), (NORMALIZE.key, "x"), (BOOST.key, "99"), (SHADERS.key, "/s/a.glsl")] {
            db.set_setting(k, bad).unwrap();
        }
        assert_eq!(tuning(&db).unwrap(), Tuning::default());
    }

    #[test]
    fn values_round_trip_and_families_are_keyed_by_suffix() {
        let (_d, db) = db();
        SEEK_STEP.set(&db, &15).unwrap();
        assert_eq!(SEEK_STEP.get(&db).unwrap(), 15);
        THEME_LIGHT.set(&db, &true).unwrap();
        assert_eq!(db.setting("theme").unwrap().as_deref(), Some("light"));
        let order = vec!["https://a.example/m.json|movie|top \"x\"".to_string(), "a\"b:c|d".into()];
        ADDON_ORDER.set_at(&db, "movie", &order).unwrap();
        assert_eq!(ADDON_ORDER.get_at(&db, "movie").unwrap(), order);
        assert!(ADDON_ORDER.get_at(&db, "series").unwrap().is_empty());
        db.set_setting(HOME_ORDER.key, "garbage").unwrap();
        assert!(HOME_ORDER.get(&db).unwrap().is_empty());
        BINGE_GROUP.set_at(&db, "series:tt1", &Some("hd".into())).unwrap();
        assert_eq!(BINGE_GROUP.get_at(&db, "series:tt1").unwrap().as_deref(), Some("hd"));
        BINGE_GROUP.set_at(&db, "series:tt1", &None).unwrap();
        assert_eq!(BINGE_GROUP.get_at(&db, "series:tt1").unwrap(), None, "no group clears it");
        SEARCH_HISTORY.set(&db, &vec!["b".into(), "a".into()]).unwrap();
        assert_eq!(SEARCH_HISTORY.get(&db).unwrap(), ["b", "a"]);
    }

    #[test]
    fn delays_belong_to_one_video() {
        let (_d, db) = db();
        db.set_setting(SUB_STYLE.key, "1,0,0,2.5,-1,0,100").unwrap();
        DELAYS.set_at(&db, "movie:tt1", &Delays { sub: 0.5, audio: -0.2 }).unwrap();
        assert_eq!(DELAYS.get_at(&db, "movie:tt1").unwrap(), Delays { sub: 0.5, audio: -0.2 });
        assert_eq!(DELAYS.get_at(&db, "movie:tt2").unwrap(), Delays::default(), "not the old global delay either");
    }

    #[test]
    fn switches_are_off_until_turned_on() {
        let (_d, db) = db();
        assert_eq!(switches(&db).unwrap(), Switches::default());
        for s in [&REMEMBER_SERIES, &AUTO_SKIP, &STILL_WATCHING, &TIME_LEFT, &CHAPTER_MARKS, &HIDE_SPOILERS, &REWIND_RESUME, &EARLY_CURSOR, &CINEMA, &HIDE_WATCHED, &VIEWED, &POSTER_MENU, &LIBRARY_PROGRESS, &BOOKMARKS, &DUAL_SUBS, &STORAGE, &WATCH_STATS, &DISCORD] {
            s.set(&db, &true).unwrap();
        }
        assert_eq!(switches(&db).unwrap(), Switches { remember_series: true, auto_skip: true, still_watching: true, time_left: true, chapter_marks: true, hide_spoilers: true, rewind_resume: true, early_cursor: true, cinema: true, hide_watched: true, viewed: true, poster_menu: true, library_progress: true, bookmarks: true, dual_subs: true, storage: true, watch_stats: true, discord: true });
    }

    #[test]
    fn subtitles_start_off_on_a_fresh_install_and_follow_the_last_choice() {
        let (_d, db) = db();
        assert!(subs_off(&db).unwrap());
        SLANG.set(&db, &"en".into()).unwrap();
        assert!(!subs_off(&db).unwrap(), "legacy slang without a choice");
        SUB_OFF.set(&db, &Some(true)).unwrap();
        assert!(subs_off(&db).unwrap());
        db.set_setting(SUB_OFF.key, "").unwrap();
        assert!(!subs_off(&db).unwrap(), "legacy empty value is on");
    }

    #[test]
    fn history_push_dedupe_cap_roundtrip() {
        let mut h = Vec::new();
        push_history(&mut h, "  Matrix ");
        push_history(&mut h, "   ");
        push_history(&mut h, "dune");
        push_history(&mut h, "MATRIX");
        assert_eq!(h, ["MATRIX", "dune"]);
        for i in 0..20 {
            push_history(&mut h, &format!("q{i}"));
        }
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0], "q19");
        push_history(&mut h, &"x".repeat(500));
        assert_eq!(h[0].len(), HISTORY_QUERY_MAX);
        assert!(decode_history("").is_empty());
    }

    #[test]
    fn listen_ports_are_off_or_unprivileged() {
        assert_eq!((parse_port(""), parse_port("0"), parse_port(" 6881 ")), (Some(0), Some(0), Some(6881)));
        for bad in ["80", "65536", "-1", "x"] {
            assert_eq!(parse_port(bad), None, "{bad}");
        }
    }

    #[test]
    fn clamp_scale_bounds_and_rounds() {
        assert_eq!(clamp_scale(0.1), 0.75);
        assert_eq!(clamp_scale(9.0), 2.0);
        assert_eq!(clamp_scale(1.1000001), 1.1);
        assert_eq!(clamp_scale(f32::NAN), 1.0);
    }
}
