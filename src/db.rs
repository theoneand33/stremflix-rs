//! SQLite persistence: addons, library folders/items, saved titles and lists, settings, watch progress.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::addon::{Manifest, MetaPreview, addon_base, parse_magnet_hash, parse_manifest, safe_http_url, sanitize_text, valid_id};
use crate::library::{LibraryItem, LibraryScan};
use crate::key;
use serde_json::{Value, json};

/// An unfinished download: where it comes from and what a resume needs.
#[derive(Debug, PartialEq)]
pub struct QueuedDownload {
    pub d: Download,
    /// http URL or magnet.
    pub source: String,
    pub headers: Vec<(String, String)>,
    /// Queue status, as stored by `download::State`.
    pub status: String,
    /// ETag or Last-Modified of the file when it started; empty if unknown.
    pub validator: String,
    pub total: u64,
}

const EXPORT_FORMAT: &str = "stremflix-rs-export";
pub const MAX_IMPORT_BYTES: u64 = 16 << 20;

/// Keep web URLs, magnets and addon titles without a stream yet, never local paths.
fn resumable_source(key: &str, source: &str) -> bool {
    if source.is_empty() {
        return key::addon_item(key).is_some_and(|(_, id)| valid_id(id));
    }
    key::split(key).is_none_or(|(k, _)| k != key::FILE) && (safe_http_url(source).is_some() || parse_magnet_hash(source).is_some())
}

/// What the user did last to a title or addon, remembered in the settings table at `<mark>:<key>` with the unix
/// time it happened. `1` means the time is unknown: marks from before times were kept, or from before signing in.
#[derive(Clone, Copy)]
pub enum Mark {
    /// Addon removed, by transport URL.
    Unaddon,
    /// Title removed from the library.
    Unsaved,
    /// Resume point removed or finished.
    Unprogress,
    /// Movie or episode marked watched.
    Watched,
    Unwatched,
}

impl Mark {
    fn family(self) -> &'static str {
        match self {
            Mark::Unaddon => "unaddon",
            Mark::Unsaved => "unsaved",
            Mark::Unprogress => "unprogress",
            Mark::Watched => "watched",
            Mark::Unwatched => "unwatched",
        }
    }

    pub fn key(self, key: &str) -> String {
        format!("{}:{key}", self.family())
    }
}

/// Marked keys and when (unix ms); `None` when the time is unknown.
pub type Marks = HashMap<String, Option<i64>>;

pub struct Db {
    conn: Connection,
    /// Exists while a session is live; see [`Db::begin_session`].
    running: PathBuf,
    /// See [`Db::take_changed`].
    changed: Cell<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub key: String,
    pub title: String,
    /// What to reopen: http URL, magnet, or local file path. Empty until a stream is picked here
    /// (the next episode, or a resume point from the Stremio account).
    pub source: String,
    pub position: f64,
    pub duration: f64,
    /// Poster URL for the Continue Watching card, if known.
    pub poster: Option<String>,
}

/// A title marked watched in Stremio (Watch It Again row).
#[derive(Debug, Clone, PartialEq)]
pub struct Watched {
    /// `<type>:<id>`, like addon progress keys.
    pub key: String,
    pub title: String,
    pub poster: Option<String>,
    /// Watched episode count for series; 0 for movies.
    pub episodes: u32,
}

/// A title saved with "Add to library".
#[derive(Debug, Clone, PartialEq)]
pub struct SavedTitle {
    /// `<type>:<id>`, like addon progress keys.
    pub key: String,
    pub title: String,
    pub kind: String,
    pub poster: Option<String>,
    /// Release year and IMDb rating, when known (older rows and imports: `None` until the detail page loads).
    pub year: Option<i32>,
    pub rating: Option<f64>,
    /// Unix time of the latest progress or watched mark on the title or any of its episodes; read-only, set by `saved_titles`.
    pub last_watched: Option<i64>,
}

/// A saved-title folder. Groups also collapse their members in the parent view.
#[derive(Debug, Clone, PartialEq)]
pub struct List {
    pub parent: Option<i64>,
    pub grouped: bool,
    pub id: i64,
    pub name: String,
    /// Saved-title keys in the list.
    pub keys: std::collections::HashSet<String>,
}

/// Trimmed folder name, or an error unless it is 1–60 characters.
fn list_name(name: &str) -> Result<&str> {
    let n = name.trim();
    anyhow::ensure!((1..=60).contains(&n.chars().count()), "folder names are 1–60 characters");
    Ok(n)
}

/// A stream saved for offline playback.
#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub path: PathBuf,
    pub kind: String,
    pub meta_id: String,
    /// Episode id for series; the meta id for movies.
    pub video_id: String,
    pub title: String,
}

/// What automatic downloads keep about a file of theirs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AutoDownload {
    /// Transfers that failed so far.
    pub failures: u32,
    /// When the user finished the episode or marked it by itself (unix seconds).
    pub watched_at: Option<i64>,
}

impl Download {
    /// Progress key, the same as when streaming, so the title resumes either way.
    pub fn key(&self) -> String {
        key::item(&self.kind, &self.video_id)
    }
}

impl SavedTitle {
    /// Detail-page view of the saved title; `None` if the key has no `<type>:<id>` shape.
    pub fn preview(&self) -> Option<MetaPreview> {
        let (kind, id) = key::split(&self.key)?;
        Some(MetaPreview { id: id.into(), kind: kind.into(), name: self.title.clone(), poster: self.poster.clone(), release_info: self.year.map(|y| y.to_string()), imdb_rating: self.rating.map(|r| format!("{r:.1}")), ..Default::default() })
    }
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            crate::private::create_dir(parent)?;
        }
        // Owner-only from the start: SQLite would create it readable by others, until the modes are set below.
        // `:memory:` is SQLite's name for a database without a file.
        if path != Path::new(":memory:") && !path.exists() {
            crate::private::create_file(path)?;
        }
        let conn = Connection::open(path)?;
        // Owner-only: it holds the Stremio account's auth key. New `-wal`/`-shm` files get the DB's mode;
        // ones left by an older version are fixed here.
        #[cfg(unix)]
        for ext in ["", "-wal", "-shm"] {
            let mut f = path.as_os_str().to_os_string();
            f.push(ext);
            // Some filesystems (FAT, network shares) have no Unix modes: not a reason to refuse to start.
            if let Err(e) = std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o600))
                && e.kind() != std::io::ErrorKind::NotFound
            {
                crate::elog!("making {} owner-only: {e}", PathBuf::from(f).display());
            }
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL; -- safe with WAL; a crash loses at most the last commit, and progress saves every second
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS addons (transport_url TEXT PRIMARY KEY, manifest TEXT NOT NULL, installed_at INTEGER NOT NULL DEFAULT (unixepoch()));
             CREATE TABLE IF NOT EXISTS library_folders (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS library_items (path TEXT PRIMARY KEY, folder TEXT NOT NULL, title TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS progress (key TEXT PRIMARY KEY, title TEXT NOT NULL, source TEXT NOT NULL,
                 position REAL NOT NULL, duration REAL NOT NULL, updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
             CREATE TABLE IF NOT EXISTS watched (key TEXT PRIMARY KEY, title TEXT NOT NULL, poster TEXT,
                 episodes INTEGER NOT NULL, watched_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS saved_titles (key TEXT PRIMARY KEY, title TEXT NOT NULL, kind TEXT NOT NULL,
                 poster TEXT, saved_at INTEGER NOT NULL DEFAULT (unixepoch()));
             CREATE TABLE IF NOT EXISTS downloads (path TEXT PRIMARY KEY, kind TEXT NOT NULL, meta_id TEXT NOT NULL,
                 video_id TEXT NOT NULL, title TEXT NOT NULL, added_at INTEGER NOT NULL DEFAULT (unixepoch()));
             -- Rows of `downloads` that automatic downloads made. Apart from them, so replacing a row there can't lose or set this.
             CREATE TABLE IF NOT EXISTS auto_downloads (path TEXT PRIMARY KEY, failures INTEGER NOT NULL DEFAULT 0, watched_at INTEGER);",
        )?;
        // The old table's global UNIQUE constraint prevents same-named folders in different branches.
        // Rebuild both tables together so foreign keys never cascade through the migrated memberships.
        let tx = conn.unchecked_transaction()?;
        let legacy: bool = tx.query_row("SELECT count(*) > 0 FROM pragma_table_info('lists')
            WHERE name = 'id' AND NOT EXISTS (SELECT 1 FROM pragma_table_info('lists') WHERE name = 'parent')", [], |r| r.get(0))?;
        if legacy {
            tx.execute_batch("ALTER TABLE lists RENAME TO old_lists; ALTER TABLE list_items RENAME TO old_items;")?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS lists (id INTEGER PRIMARY KEY, parent INTEGER REFERENCES lists(id) CHECK(parent != id),
                 name TEXT NOT NULL COLLATE NOCASE, grouped INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL DEFAULT (unixepoch()));
             CREATE INDEX IF NOT EXISTS list_children ON lists(parent);
             CREATE TABLE IF NOT EXISTS list_items (list_id INTEGER NOT NULL REFERENCES lists(id) ON DELETE CASCADE,
                 title_key TEXT NOT NULL, added INTEGER NOT NULL DEFAULT (unixepoch()), PRIMARY KEY (list_id, title_key));",
        )?;
        if legacy {
            tx.execute_batch("INSERT INTO lists(id, name, created) SELECT id, name, created FROM old_lists;
                INSERT INTO list_items SELECT list_id, title_key, added FROM old_items;
                DROP TABLE old_items; DROP TABLE old_lists;")?;
        }
        tx.commit()?;
        // Columns added after a table first shipped; older rows take the default.
        let added: [(&str, &str); 10] = [
            ("progress", "poster TEXT"),
            // When it came up as the next episode. Apart from `updated_at`, which would make an old position look newer than the account's.
            ("progress", "shown_at REAL NOT NULL DEFAULT 0"),
            // Library sorts by year and rating; older rows stay NULL and sort last.
            ("saved_titles", "year INTEGER"),
            ("saved_titles", "rating REAL"),
            // Addon priority (streams and catalogs follow it); older rows share 0 and keep install order.
            ("addons", "position INTEGER NOT NULL DEFAULT 0"),
            // Download queue: finished rows keep the default 'done'; queued, active, paused and failed ones carry what a resume needs.
            ("downloads", "status TEXT NOT NULL DEFAULT 'done'"),
            ("downloads", "source TEXT NOT NULL DEFAULT ''"),
            ("downloads", "headers TEXT NOT NULL DEFAULT '[]'"),
            ("downloads", "validator TEXT NOT NULL DEFAULT ''"),
            ("downloads", "total INTEGER NOT NULL DEFAULT 0"),
        ];
        for (table, col) in added {
            let name = col.split(' ').next().unwrap_or(col);
            let has: bool = conn.query_row("SELECT count(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2", [table, name], |r| r.get(0))?;
            if !has {
                conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col}"), [])?;
            }
        }
        // Create after migrating shown_at so Continue Watching can read in display order without sorting.
        conn.execute("CREATE INDEX IF NOT EXISTS progress_recent ON progress(max(updated_at, shown_at) DESC, key)", [])?;
        Ok(Self { conn, running: path.with_file_name("running"), changed: Cell::new(false) })
    }

    /// Whether the user changed anything a Stremio account holds (addons, library, progress, watched) since the last call.
    pub fn take_changed(&self) -> bool {
        self.changed.take()
    }

    /// Note a change for [`Db::take_changed`].
    pub(crate) fn touch(&self) {
        self.changed.set(true);
    }

    /// Run `f` in one transaction: all of it is saved, or none (and one fsync instead of many).
    pub fn transaction(&self, f: impl FnOnce() -> Result<()>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        f()?;
        tx.commit()?;
        Ok(())
    }

    /// Only committed local edits should trigger account sync.
    pub(crate) fn synced_edit(&self, edit: impl FnOnce() -> Result<()>) -> Result<()> {
        self.transaction(edit)?;
        self.touch();
        Ok(())
    }

    /// Also lets Stremio imports add it again (see [`Db::remove_addon`]).
    pub fn add_addon(&self, transport_url: &str, manifest: &Manifest) -> Result<()> {
        self.synced_edit(|| self.save_addon(transport_url, manifest))
    }

    fn save_addon(&self, transport_url: &str, manifest: &Manifest) -> Result<()> {
        self.clear_mark(Mark::Unaddon, transport_url)?;
        self.import_addon(transport_url, manifest)
    }

    /// Commit an installation, any replaced URL and the resulting priority together.
    pub fn install_addon(&self, url: &str, manifest: &Manifest, replaces: Option<&str>, order: &[String]) -> Result<()> {
        self.synced_edit(|| {
            self.save_addon(url, manifest)?;
            if let Some(old) = replaces.filter(|old| *old != url) {
                self.uninstall_addon(old)?;
            }
            self.save_addon_order(order)
        })
    }

    /// An addon from an import: not a change made here.
    pub fn import_addon(&self, transport_url: &str, manifest: &Manifest) -> Result<()> {
        self.conn.execute(
            // A reinstall keeps its priority; a new addon goes last.
            "INSERT INTO addons (transport_url, manifest, position) VALUES (?1, ?2, (SELECT coalesce(max(position), 0) + 1 FROM addons))
             ON CONFLICT(transport_url) DO UPDATE SET manifest = excluded.manifest",
            params![transport_url, serde_json::to_string(manifest)?],
        )?;
        Ok(())
    }

    /// Remembered ([`Mark::Unaddon`]), so an import doesn't reinstall it and an account sync removes it there.
    pub fn remove_addon(&self, transport_url: &str) -> Result<()> {
        self.synced_edit(|| self.uninstall_addon(transport_url))
    }

    fn uninstall_addon(&self, transport_url: &str) -> Result<()> {
        self.drop_addon(transport_url)?;
        self.mark(Mark::Unaddon, transport_url)
    }

    /// Uninstall without remembering it, for an addon removed on the account.
    pub fn drop_addon(&self, transport_url: &str) -> Result<()> {
        self.conn.execute("DELETE FROM addons WHERE transport_url = ?1", [transport_url])?;
        Ok(())
    }

    /// Store `urls` (installed addon transport URLs) as the addon priority order, first = highest.
    pub fn reorder_addons(&self, urls: &[String]) -> Result<()> {
        self.synced_edit(|| self.save_addon_order(urls))
    }

    fn save_addon_order(&self, urls: &[String]) -> Result<()> {
        self.set_addon_positions(urls)?;
        crate::settings::ADDONS_REORDERED.set(self, &self.now_ms()?)
    }

    /// [`Db::reorder_addons`] for an order that comes from the account: not a change made here.
    pub fn set_addon_positions(&self, urls: &[String]) -> Result<()> {
        let mut update = self.conn.prepare("UPDATE addons SET position = ?2 WHERE transport_url = ?1 AND position <> ?2")?;
        for (i, u) in urls.iter().enumerate() {
            update.execute(params![u, i as i64])?;
        }
        Ok(())
    }

    /// Set when an addon was installed (unix ms).
    pub fn set_addon_time(&self, url: &str, at: i64) -> Result<()> {
        self.conn.execute("UPDATE addons SET installed_at = ?2 WHERE transport_url = ?1", params![url, at as f64 / 1000.0])?;
        Ok(())
    }

    /// When each addon was installed (unix ms).
    pub fn addon_times(&self) -> Result<HashMap<String, i64>> {
        self.times("SELECT transport_url, installed_at FROM addons")
    }

    /// When each title was saved (unix ms).
    pub fn saved_times(&self) -> Result<HashMap<String, i64>> {
        self.times("SELECT key, saved_at FROM saved_titles")
    }

    /// When each title of the Watch It Again row was last watched (unix ms).
    pub fn watched_times(&self) -> Result<HashMap<String, i64>> {
        self.times("SELECT key, watched_at FROM watched")
    }

    /// Keys and unix ms of `sql`'s rows (key, unix seconds).
    fn times(&self, sql: &str) -> Result<HashMap<String, i64>> {
        let mut st = self.conn.prepare(sql)?;
        Ok(st.query_map([], |r| Ok((r.get(0)?, ms(r.get(1)?))))?.filter_map(logged).collect())
    }

    /// All marks of one kind.
    pub fn marks(&self, mark: Mark) -> Result<Marks> {
        self.marks_under(mark, "")
    }

    /// Restrict the lookup to a key prefix while keeping the full item keys in the result.
    pub(crate) fn marks_under(&self, mark: Mark, prefix: &str) -> Result<Marks> {
        let at = |v: String| v.parse::<f64>().ok().filter(|at| *at > 1.0).map(ms);
        Ok(self.settings_under(&mark.key(prefix))?.into_iter().map(|(mut k, v)| {
            k.insert_str(0, prefix);
            (k, at(v))
        }).collect())
    }

    /// Mark `key` now.
    fn mark(&self, mark: Mark, key: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, CAST(unixepoch('subsec') AS TEXT))", [mark.key(key)])?;
        Ok(())
    }

    /// Mark `key` as of unix ms `at`.
    pub fn mark_at(&self, mark: Mark, key: &str, at: i64) -> Result<()> {
        self.set_setting(&mark.key(key), &(at as f64 / 1000.0).to_string())
    }

    pub fn clear_mark(&self, mark: Mark, key: &str) -> Result<()> {
        self.remove_setting(&mark.key(key))
    }

    /// Forget when things were removed or marked and what the last account held, so signing in merges both sides
    /// and deletes nothing on the account.
    pub fn start_account(&self) -> Result<()> {
        for m in [Mark::Unaddon, Mark::Unsaved, Mark::Watched, Mark::Unwatched] {
            let prefix = m.key("");
            self.conn.execute("UPDATE settings SET value = '1' WHERE substr(key, 1, length(?1)) = ?1", [prefix])?;
        }
        use crate::settings::{ACCOUNT_ADDONS, ACCOUNT_EPISODES, ACCOUNT_SAVED, EPISODES_BASE};
        ACCOUNT_ADDONS.clear(self)?;
        ACCOUNT_SAVED.clear(self)?;
        for f in [&ACCOUNT_EPISODES, &EPISODES_BASE] {
            let prefix = f.key_at("");
            self.conn.execute("DELETE FROM settings WHERE substr(key, 1, length(?1)) = ?1", [prefix])?;
        }
        Ok(())
    }

    /// Installed addons in priority order; stored manifests are re-validated and corrupt rows skipped.
    pub fn addons(&self) -> Result<Vec<(String, Manifest)>> {
        let mut st = self.conn.prepare("SELECT transport_url, manifest FROM addons ORDER BY position, installed_at, transport_url")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.filter_map(logged).filter_map(|(u, m)| Some((u, parse_manifest(m.as_bytes()).ok()?))).collect())
    }

    /// URLs of addons stored before the manifest's `adult` flag was kept, so the row says nothing about it.
    pub fn unrated_addons(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT transport_url FROM addons WHERE json_extract(manifest, '$.behaviorHints.adult') IS NULL")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.filter_map(logged).collect())
    }

    pub fn add_library_folder(&self, folder: &Path, scan: &LibraryScan) -> Result<()> {
        let f = folder.to_string_lossy();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("INSERT OR IGNORE INTO library_folders (path) VALUES (?1)", [&f])?;
        // By path, not by the `folder` column: an item under nested folders is owned by whichever was scanned last, regardless of which folder is being rescanned.
        let stale: Vec<String> = {
            let mut st = tx.prepare("SELECT path FROM library_items")?;
            st.query_map([], |r| r.get::<_, String>(0))?.filter_map(logged).filter(|p| {
                let path = Path::new(p);
                path.starts_with(folder) && !path.ancestors().any(|a| scan.skipped.contains_key(a))
            }).collect()
        };
        for p in &stale {
            tx.execute("DELETE FROM library_items WHERE path = ?1", [p])?;
        }
        for it in &scan.items {
            tx.execute(
                "INSERT OR REPLACE INTO library_items (path, folder, title) VALUES (?1, ?2, ?3)",
                params![it.path.to_string_lossy(), f, it.title],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn library_folders(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT path FROM library_folders ORDER BY path")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.filter_map(logged).collect())
    }

    /// Forget a folder and the items under it that no other listed folder still covers. Files on disk and their saved progress are untouched.
    /// By path, not by the `folder` column: an item under nested folders is owned by whichever was scanned last.
    pub fn remove_library_folder(&self, folder: &str) -> Result<()> {
        self.transaction(|| {
            self.conn.execute("DELETE FROM library_folders WHERE path = ?1", [folder])?;
            let keep = self.library_folders()?;
            let mut st = self.conn.prepare("SELECT path FROM library_items")?;
            let paths: Vec<String> = st.query_map([], |r| r.get(0))?.filter_map(logged).collect();
            for p in paths.iter().filter(|p| Path::new(p).starts_with(folder) && !keep.iter().any(|k| Path::new(p).starts_with(k))) {
                self.conn.execute("DELETE FROM library_items WHERE path = ?1", [p])?;
            }
            Ok(())
        })
    }

    pub fn library_items(&self) -> Result<Vec<LibraryItem>> {
        let mut st = self.conn.prepare("SELECT path, title FROM library_items ORDER BY path")?;
        let rows = st.query_map([], |r| {
            Ok(LibraryItem { path: PathBuf::from(r.get::<_, String>(0)?), title: r.get(1)? })
        })?;
        Ok(rows.filter_map(logged).collect())
    }

    /// Re-adding a saved title keeps its original `saved_at`, so the library order is stable.
    /// It also lets Stremio imports add it again (see [`Db::remove_saved_title`]).
    pub fn add_saved_title(&self, t: &SavedTitle) -> Result<()> {
        self.synced_edit(|| self.write_saved_title(t))
    }

    fn write_saved_title(&self, t: &SavedTitle) -> Result<()> {
        self.clear_mark(Mark::Unsaved, &t.key)?;
        self.conn.execute(
            "INSERT INTO saved_titles (key, title, kind, poster, year, rating, saved_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, unixepoch('subsec'))
             ON CONFLICT(key) DO UPDATE SET title = excluded.title, poster = coalesce(excluded.poster, poster),
                 year = coalesce(excluded.year, year), rating = coalesce(excluded.rating, rating)",
            params![t.key, t.title, t.kind, t.poster, t.year, t.rating],
        )?;
        Ok(())
    }

    /// Fill the year and rating of a saved title (a no-op if it isn't saved); keeps stored values when `None`.
    pub fn set_saved_facts(&self, key: &str, year: Option<i32>, rating: Option<f64>) -> Result<()> {
        self.conn.execute(
            "UPDATE saved_titles SET year = coalesce(?2, year), rating = coalesce(?3, rating) WHERE key = ?1",
            params![key, year, rating],
        )?;
        Ok(())
    }

    /// A title from a Stremio import, dated when it was added there (ISO 8601 `at`) so the "Added" order follows Stremio.
    pub fn import_saved_title(&self, t: &SavedTitle, at: &str) -> Result<()> {
        let mut save = self.conn.prepare_cached(
            "INSERT INTO saved_titles (key, title, kind, poster, saved_at) VALUES (?1, ?2, ?3, ?4, coalesce(unixepoch(?5), unixepoch()))
             ON CONFLICT(key) DO UPDATE SET title = excluded.title, poster = coalesce(excluded.poster, poster)
             WHERE title <> excluded.title OR (excluded.poster IS NOT NULL AND poster IS NOT excluded.poster)",
        )?;
        save.execute(params![t.key, t.title, t.kind, t.poster, at])?;
        Ok(())
    }

    /// Remembered ([`Mark::Unsaved`]), so an import doesn't bring it back and an account sync removes it there.
    pub fn remove_saved_title(&self, key: &str) -> Result<()> {
        self.remove_saved_titles(&[key.to_string()])
    }

    /// [`Db::remove_saved_title`] for many keys, in one transaction.
    pub fn remove_saved_titles(&self, keys: &[String]) -> Result<()> {
        self.synced_edit(|| {
            keys.iter().try_for_each(|key| {
                self.drop_saved_title(key, i64::MAX)?;
                self.mark(Mark::Unsaved, key)
            })
        })
    }

    /// Remove a title saved at or before unix ms `until`, without remembering it: for one removed on the account.
    pub fn drop_saved_title(&self, key: &str, until: i64) -> Result<()> {
        if self.conn.execute("DELETE FROM saved_titles WHERE key = ?1 AND round(saved_at * 1000) <= ?2", params![key, until])? > 0 {
            self.conn.execute("DELETE FROM list_items WHERE title_key = ?1", [key])?;
        }
        Ok(())
    }

    /// Saved titles, newest first; rows with a malformed key or type are skipped.
    pub fn saved_titles(&self) -> Result<Vec<SavedTitle>> {
        // rowid, not key, breaks same-second ties so the order matches insertion order.
        // In SQLite's binary ordering, ';' immediately follows ':'. This range matches the
        // exact episode prefix while letting SQLite use the progress key index.
        let mut st = self.conn.prepare(
            "SELECT key, title, kind, poster, year, rating,
                 max(coalesce((SELECT CAST(max(updated_at) AS INTEGER) FROM progress
                               WHERE key = s.key OR (key >= s.key || ':' AND key < s.key || ';')), 0),
                     coalesce((SELECT max(watched_at) FROM watched WHERE key = s.key), 0))
             FROM saved_titles s ORDER BY saved_at DESC, rowid DESC",
        )?;
        let rows = st.query_map([], |r| {
            let at: i64 = r.get(6)?;
            Ok(SavedTitle {
                key: r.get(0)?,
                title: r.get(1)?,
                kind: r.get(2)?,
                poster: r.get(3)?,
                year: r.get(4)?,
                rating: r.get(5)?,
                last_watched: (at > 0).then_some(at),
            })
        })?;
        Ok(rows
            .filter_map(logged)
            .filter(|t| valid_id(&t.key) && valid_id(&t.kind) && !t.title.trim().is_empty())
            .collect())
    }

    pub fn create_list(&self, name: &str) -> Result<i64> {
        self.create_folder(None, name, &[], false)
    }

    /// Create and populate a folder atomically.
    pub fn create_folder(&self, parent: Option<i64>, name: &str, titles: &[SavedTitle], grouped: bool) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        let name = self.check_folder_name(parent, None, name)?;
        self.conn.execute("INSERT INTO lists (parent, name, grouped) VALUES (?1, ?2, ?3)", params![parent, name, grouped])?;
        let id = self.conn.last_insert_rowid();
        self.write_members(id, titles, true)?;
        tx.commit()?;
        if !titles.is_empty() {
            self.touch();
        }
        Ok(id)
    }

    /// Reparent the whole subtree without rewriting its descendants or memberships.
    pub fn move_folder(&self, id: i64, parent: Option<i64>) -> Result<()> {
        self.transaction(|| {
            let name: String = self.conn.query_row("SELECT name FROM lists WHERE id = ?1", [id], |r| r.get(0))?;
            let cycle: bool = self.conn.query_row(
                "WITH RECURSIVE ancestors(id) AS (
                    SELECT ?1 UNION ALL SELECT lists.parent FROM lists JOIN ancestors ON lists.id = ancestors.id
                 ) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?2)",
                params![parent, id], |r| r.get(0),
            )?;
            anyhow::ensure!(!cycle, "cannot move a folder into itself or a subfolder");
            self.check_folder_name(parent, Some(id), &name)?;
            self.conn.execute("UPDATE lists SET parent = ?1 WHERE id = ?2", params![parent, id])?;
            Ok(())
        })
    }

    pub fn rename_list(&self, id: i64, name: &str) -> Result<()> {
        self.transaction(|| {
            let parent = self.conn.query_row("SELECT parent FROM lists WHERE id = ?1", [id], |r| r.get(0))?;
            let name = self.check_folder_name(parent, Some(id), name)?;
            self.conn.execute("UPDATE lists SET name = ?2 WHERE id = ?1", params![id, name])?;
            Ok(())
        })
    }

    fn check_folder_name<'a>(&self, parent: Option<i64>, id: Option<i64>, name: &'a str) -> Result<&'a str> {
        let name = list_name(name)?;
        // SQLite NOCASE only folds ASCII. Check siblings and write in the same transaction.
        let mut st = self.conn.prepare("SELECT name FROM lists WHERE parent IS ?1 AND id IS NOT ?2")?;
        for other in st.query_map(params![parent, id], |r| r.get::<_, String>(0))? {
            anyhow::ensure!(!unicase::eq(name, other?.as_str()), "a folder with that name already exists here");
        }
        Ok(name)
    }

    /// Delete the subtree in one statement to avoid SQLite's cascading trigger depth limit.
    pub fn delete_list(&self, id: i64) -> Result<()> {
        self.conn.execute("WITH RECURSIVE subtree(id) AS (SELECT ?1 UNION ALL SELECT lists.id FROM lists JOIN subtree ON lists.parent = subtree.id)
            DELETE FROM lists WHERE id IN subtree", [id])?;
        Ok(())
    }

    /// Add `t` to list `id` (saving it too if needed), or take it out of the list.
    pub fn set_in_list(&self, id: i64, t: &SavedTitle, on: bool) -> Result<()> {
        self.set_many_in_list(id, std::slice::from_ref(t), on)
    }

    /// [`Db::set_in_list`] for many titles, in one transaction.
    pub fn set_many_in_list(&self, id: i64, titles: &[SavedTitle], on: bool) -> Result<()> {
        self.transaction(|| self.write_members(id, titles, on))?;
        // List membership is local. Adding members also saves titles to the account.
        if on && !titles.is_empty() {
            self.touch();
        }
        Ok(())
    }

    fn write_members(&self, id: i64, titles: &[SavedTitle], on: bool) -> Result<()> {
        for t in titles {
            if on {
                self.write_saved_title(t)?;
                self.conn.execute("INSERT OR IGNORE INTO list_items (list_id, title_key) VALUES (?1, ?2)", params![id, t.key])?;
            } else {
                self.conn.execute("DELETE FROM list_items WHERE list_id = ?1 AND title_key = ?2", params![id, t.key])?;
            }
        }
        Ok(())
    }

    /// Lists by name (case-insensitive), with their title keys.
    pub fn lists(&self) -> Result<Vec<List>> {
        let mut st = self.conn.prepare("SELECT id, name, parent, grouped FROM lists ORDER BY name")?;
        let mut lists: Vec<List> =
            st.query_map([], |r| Ok(List { id: r.get(0)?, name: r.get(1)?, parent: r.get(2)?, grouped: r.get(3)?, keys: Default::default() }))?.collect::<rusqlite::Result<_>>()?;
        let mut st = self.conn.prepare("SELECT list_id, title_key FROM list_items")?;
        for r in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (id, key) = r?;
            if let Some(l) = lists.iter_mut().find(|l| l.id == id) {
                l.keys.insert(key);
            }
        }
        Ok(lists)
    }

    pub fn add_download(&self, d: &Download) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO downloads (path, kind, meta_id, video_id, title) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![d.path.to_string_lossy(), d.kind, d.meta_id, d.video_id, d.title],
        )?;
        Ok(())
    }

    /// A download waiting, running or stopped: `source` (URL or magnet) and request `headers` let it resume after a restart.
    pub fn queue_download(&self, d: &Download, source: &str, headers: &[(String, String)], status: &str) -> Result<()> {
        // The path is free again, so what is left about an earlier file there must not make this one automatic.
        self.conn.execute("DELETE FROM auto_downloads WHERE path = ?1", [d.path.to_string_lossy()])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO downloads (path, kind, meta_id, video_id, title, status, source, headers) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![d.path.to_string_lossy(), d.kind, d.meta_id, d.video_id, d.title, status, source, serde_json::to_string(headers)?],
        )?;
        Ok(())
    }

    /// Mark a queued download as made by automatic downloads.
    pub fn mark_auto(&self, d: &Download) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO auto_downloads (path) VALUES (?1)", [d.path.to_string_lossy()])?;
        Ok(())
    }

    /// The files automatic downloads made or are making.
    pub fn auto_downloads(&self) -> Result<HashMap<PathBuf, AutoDownload>> {
        let mut st = self.conn.prepare("SELECT path, failures, watched_at FROM auto_downloads")?;
        let rows = st.query_map([], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), AutoDownload { failures: r.get(1)?, watched_at: r.get(2)? })))?;
        Ok(rows.filter_map(logged).collect())
    }

    /// Refresh request headers without losing the validator used by If-Range.
    pub fn set_download_headers(&self, d: &Download, headers: &[(String, String)]) -> Result<()> {
        self.conn.execute("UPDATE downloads SET headers = ?1 WHERE path = ?2", params![serde_json::to_string(headers)?, d.path.to_string_lossy()])?;
        Ok(())
    }

    /// Give a failed download another source, so what was fetched from the old one is no longer continued.
    pub fn set_download_source(&self, d: &Download, source: &str, headers: &[(String, String)]) -> Result<()> {
        self.conn.execute("UPDATE downloads SET source = ?1, headers = ?2, validator = '', total = 0 WHERE path = ?3", params![source, serde_json::to_string(headers)?, d.path.to_string_lossy()])?;
        Ok(())
    }

    pub fn set_auto_failures(&self, d: &Download, failures: u32) -> Result<()> {
        self.conn.execute("UPDATE auto_downloads SET failures = ?1 WHERE path = ?2", params![failures, d.path.to_string_lossy()])?;
        Ok(())
    }

    pub fn set_auto_watched(&self, path: &Path, at: Option<i64>) -> Result<()> {
        self.conn.execute("UPDATE auto_downloads SET watched_at = ?1 WHERE path = ?2", params![at, path.to_string_lossy()])?;
        Ok(())
    }

    /// Count every watched file as watched at `at`.
    pub fn restart_auto_watched(&self, at: i64) -> Result<()> {
        self.conn.execute("UPDATE auto_downloads SET watched_at = ?1 WHERE watched_at IS NOT NULL", [at])?;
        Ok(())
    }

    pub fn set_download_state(&self, d: &Download, status: &str) -> Result<()> {
        self.conn.execute("UPDATE downloads SET status = ?1 WHERE path = ?2", params![status, d.path.to_string_lossy()])?;
        Ok(())
    }

    /// The file's validator and size seen when a transfer started; a resume is only safe if they still match.
    pub fn set_download_meta(&self, d: &Download, validator: &str, total: u64) -> Result<()> {
        self.conn.execute("UPDATE downloads SET validator = ?1, total = ?2 WHERE path = ?3", params![validator, total as i64, d.path.to_string_lossy()])?;
        Ok(())
    }

    /// Unfinished downloads, oldest first.
    pub fn download_queue(&self) -> Result<Vec<QueuedDownload>> {
        let mut st = self.conn.prepare("SELECT path, kind, meta_id, video_id, title, source, headers, status, validator, total FROM downloads WHERE status != 'done' ORDER BY added_at, rowid")?;
        let rows = st.query_map([], |r| {
            let d = Download { path: PathBuf::from(r.get::<_, String>(0)?), kind: r.get(1)?, meta_id: r.get(2)?, video_id: r.get(3)?, title: r.get(4)? };
            let headers = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default();
            Ok(QueuedDownload { d, source: r.get(5)?, headers, status: r.get(7)?, validator: r.get(8)?, total: r.get::<_, i64>(9)? as u64 })
        })?;
        Ok(rows.filter_map(logged).collect())
    }

    /// Also drops its resume point if that plays the file, so Continue Watching doesn't open a missing file.
    pub fn remove_download(&self, d: &Download) -> Result<()> {
        let path = d.path.to_string_lossy();
        self.transaction(|| {
            self.conn.execute("DELETE FROM downloads WHERE path = ?1", [&path])?;
            self.conn.execute("DELETE FROM auto_downloads WHERE path = ?1", [&path])?;
            self.conn.execute("DELETE FROM progress WHERE key = ?1 AND source = ?2", [d.key().as_str(), &path])?;
            Ok(())
        })
    }

    /// Downloads, newest first.
    pub fn downloads(&self) -> Result<Vec<Download>> {
        let mut st = self.conn.prepare("SELECT path, kind, meta_id, video_id, title FROM downloads WHERE status = 'done' ORDER BY added_at DESC, rowid DESC")?;
        let rows = st.query_map([], |r| {
            Ok(Download { path: PathBuf::from(r.get::<_, String>(0)?), kind: r.get(1)?, meta_id: r.get(2)?, video_id: r.get(3)?, title: r.get(4)? })
        })?;
        Ok(rows.filter_map(logged).collect())
    }

    /// All user data as one versioned JSON document: addons (in priority order), saved titles, progress,
    /// watched marks and settings. No account key, no download or other local file paths.
    pub fn export_json(&self) -> Result<String> {
        let rows = |sql: &str, f: fn(&rusqlite::Row) -> rusqlite::Result<Value>| -> Result<Vec<Value>> {
            Ok(self.conn.prepare(sql)?.query_map([], f)?.collect::<rusqlite::Result<_>>()?)
        };
        let addons: Vec<Value> = self.addons()?.into_iter().map(|(url, m)| json!({"url": url, "manifest": m})).collect();
        let saved = rows("SELECT key, title, kind, poster, CAST(saved_at AS INTEGER) FROM saved_titles ORDER BY saved_at, rowid", |r| {
            Ok(json!({"key": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "poster": r.get::<_, Option<String>>(3)?, "saved_at": r.get::<_, i64>(4)?}))
        })?;
        // Same rule as import: local-file rows (download resume points, `file:` keys) are left out.
        // Keep version 1's integer seconds for older readers. SQLite accepts fractional seconds in the same column.
        let mut progress = rows("SELECT key, title, source, position, duration, poster, updated_at FROM progress WHERE source NOT IN (SELECT path FROM downloads) ORDER BY updated_at", |r| {
            let at: f64 = r.get(6)?;
            Ok(json!({"key": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "source": r.get::<_, String>(2)?, "position": r.get::<_, f64>(3)?,
                "duration": r.get::<_, f64>(4)?, "poster": r.get::<_, Option<String>>(5)?, "updated_at": at as i64,
                "updated_ms": (at.fract() * 1000.0).round() as i64}))
        })?;
        progress.retain(|p| resumable_source(p["key"].as_str().unwrap_or_default(), p["source"].as_str().unwrap_or_default()));
        let watched = rows("SELECT key, title, poster, episodes, watched_at FROM watched ORDER BY watched_at", |r| {
            Ok(json!({"key": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "poster": r.get::<_, Option<String>>(2)?, "episodes": r.get::<_, u32>(3)?, "watched_at": r.get::<_, i64>(4)?}))
        })?;
        let mut marks = rows("SELECT substr(key, 9) FROM settings WHERE key LIKE 'watched:%' ORDER BY key", |r| Ok(Value::String(r.get(0)?)))?;
        marks.retain(|k| key::id_of(k.as_str().unwrap_or_default(), key::FILE).is_none());
        let mut settings = serde_json::Map::new();
        for k in crate::settings::exported() {
            if let Some(v) = self.setting(&k)? {
                settings.insert(k, v.into());
            }
        }
        Ok(serde_json::to_string_pretty(&json!({"format": EXPORT_FORMAT, "version": 1, "addons": addons, "saved": saved, "progress": progress,
            "watched": watched, "watched_marks": marks, "settings": settings}))?)
    }

    /// Merge an export into this database in one transaction; nothing is deleted and older progress never
    /// replaces newer. The file is untrusted: invalid entries are dropped. Returns a summary of what was merged.
    pub fn import_json(&self, text: &str) -> Result<String> {
        anyhow::ensure!(text.len() as u64 <= MAX_IMPORT_BYTES, "file is over 16 MiB");
        let doc: Value = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("not valid JSON: {e}"))?;
        anyhow::ensure!(doc["format"] == EXPORT_FORMAT, "not a stremflix-rs export");
        anyhow::ensure!(doc["version"] == 1, "unsupported export version {}", doc["version"]);
        let list = |k: &str| doc[k].as_array().map(Vec::as_slice).unwrap_or_default();
        let text = |v: &Value, k: &str| v[k].as_str().map(str::to_owned);
        // Titles are shown as is, so they get the same cleaning and cap as addon text.
        let title = |v: &Value| text(v, "title").map(|t| sanitize_text(&t, 300));
        let poster = |v: &Value| text(v, "poster").filter(|p| p.len() <= 2048 && safe_http_url(p).is_some());
        let int = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0).max(0);
        let (mut addons, mut saved, mut progress, mut watched, mut settings) = (0, 0, 0, 0, 0);
        let total = list("addons").len() + list("saved").len() + list("progress").len() + list("watched").len() + list("watched_marks").len();
        self.transaction(|| {
            for a in list("addons") {
                let (Some(url), Ok(m)) = (text(a, "url"), parse_manifest(&serde_json::to_vec(&a["manifest"])?)) else { continue };
                if addon_base(&url).is_ok() {
                    self.save_addon(&url, &m)?;
                    addons += 1;
                }
            }
            // With an account, a restored title counts as saved now, or its removal there would undo the restore.
            let restored = crate::settings::STREMIO_AUTH.get(self)?.map(|_| self.now_ms()).transpose()?.map(|ms| ms as f64 / 1000.0);
            for t in list("saved") {
                let (Some(key), Some(title), Some(kind)) = (text(t, "key"), title(t), text(t, "kind")) else { continue };
                if valid_id(&key) && valid_id(&kind) && !title.trim().is_empty() {
                    self.conn.execute(
                        "INSERT INTO saved_titles (key, title, kind, poster, saved_at) VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(key) DO UPDATE SET title = excluded.title, poster = coalesce(excluded.poster, poster)",
                        params![key, title, kind, poster(t), restored.unwrap_or(int(t, "saved_at") as f64)],
                    )?;
                    self.clear_mark(Mark::Unsaved, &key)?;
                    saved += 1;
                }
            }
            for p in list("progress") {
                let (Some(key), Some(title), Some(source)) = (text(p, "key"), title(p), text(p, "source")) else { continue };
                let (pos, dur) = (p["position"].as_f64().unwrap_or(-1.0), p["duration"].as_f64().unwrap_or(-1.0));
                if valid_id(&key) && resumable_source(&key, &source) && pos.is_finite() && dur.is_finite() && pos >= 0.0 && dur >= 0.0 {
                    let at = int(p, "updated_at") as f64 + int(p, "updated_ms").min(999) as f64 / 1000.0;
                    self.merge_progress(&Progress { key, title, source, position: pos, duration: dur, poster: poster(p) }, at)?;
                    progress += 1;
                }
            }
            for w in list("watched") {
                let (Some(key), Some(title)) = (text(w, "key"), title(w)) else { continue };
                if valid_id(&key) && !title.trim().is_empty() {
                    self.conn.execute(
                        "INSERT INTO watched (key, title, poster, episodes, watched_at) VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(key) DO UPDATE SET title = excluded.title, poster = coalesce(excluded.poster, poster),
                             episodes = excluded.episodes, watched_at = excluded.watched_at WHERE excluded.watched_at > watched.watched_at",
                        params![key, title, poster(w), int(w, "episodes").min(u32::MAX as i64), int(w, "watched_at")],
                    )?;
                    watched += 1;
                }
            }
            for k in list("watched_marks").iter().filter_map(Value::as_str).filter(|k| valid_id(k)) {
                self.set_setting(&format!("watched:{k}"), "1")?;
                watched += 1;
            }
            for k in crate::settings::exported() {
                if let Some(v) = doc["settings"][&k].as_str().filter(|v| v.len() <= 256) {
                    self.set_setting(&k, v)?;
                    settings += 1;
                }
            }
            Ok(())
        })?;
        self.touch();
        let merged = addons + saved + progress + watched;
        Ok(format!("Imported {addons} addons, {saved} saved titles, {progress} progress, {watched} watched, {settings} settings; skipped {} invalid", total - merged.min(total)))
    }

    /// Write [`Db::export_json`] to `dir/stremflix-rs-<unix time>.json` and return the path.
    pub fn export_file(&self, dir: &Path) -> Result<PathBuf> {
        crate::private::create_dir(dir)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
        let path = dir.join(format!("stremflix-rs-{now}.json"));
        // Addon URLs and stream links in it can hold account tokens.
        std::io::Write::write_all(&mut crate::private::create_file(&path)?, self.export_json()?.as_bytes())?;
        Ok(path)
    }

    /// Read an export file (at most 16 MiB) and merge it with [`Db::import_json`].
    pub fn import_file(&self, path: &Path) -> Result<String> {
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(path)?.take(MAX_IMPORT_BYTES + 1).read_to_string(&mut text)?;
        self.import_json(&text)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        // Episode refreshes can save the same large notification history once per series.
        self.conn.prepare_cached(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value WHERE settings.value <> excluded.value",
        )?.execute([key, value])?;
        Ok(())
    }

    /// Mark this run as live; true if the previous run never cleared the mark (crash, kill, power loss).
    /// The mark is a file next to the database: a row would be the first write after a start, which waits for the disk (7-25 ms on an SSD).
    pub fn begin_session(&self) -> Result<bool> {
        let crashed = self.running.try_exists()?;
        std::fs::write(&self.running, "")?;
        Ok(crashed)
    }

    pub fn end_session(&self) -> Result<()> {
        Ok(std::fs::remove_file(&self.running)?)
    }

    /// `PRAGMA quick_check`: None when the database is intact, else the first problem it reports.
    pub fn quick_check(&self) -> Result<Option<String>> {
        let r: String = self.conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        Ok((r != "ok").then_some(r))
    }

    pub fn remove_setting(&self, key: &str) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM settings WHERE key = ?1")?.execute([key])?;
        Ok(())
    }

    /// Settings whose key starts with `prefix`: the rest of the key, and the value.
    pub fn settings_under(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        // Matching keys are contiguous in the key index. Stop before reading the next family's values.
        let mut st = self.conn.prepare_cached("SELECT key, value FROM settings WHERE key >= ?1 ORDER BY key")?;
        let rows = st.query_map([prefix], |r| {
            let mut key: String = r.get(0)?;
            if !key.starts_with(prefix) {
                return Ok(None);
            }
            key.drain(..prefix.len());
            Ok(Some((key, r.get(1)?)))
        })?;
        Ok(rows.filter_map(logged).map_while(|row| row).collect())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare_cached("SELECT value FROM settings WHERE key = ?1")?;
        Ok(stmt.query_row([key], |r| r.get(0)).optional()?)
    }

    pub fn save_progress(&self, p: &Progress) -> Result<()> {
        self.write_progress(p)?;
        self.touch();
        Ok(())
    }

    fn write_progress(&self, p: &Progress) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO progress (key, title, source, position, duration, poster, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, unixepoch('subsec'))",
            params![p.key, p.title, p.source, p.position, p.duration, p.poster],
        )?;
        Ok(())
    }

    /// Set the poster without bumping `updated_at`, so Continue Watching order is kept.
    pub fn set_progress_poster(&self, key: &str, poster: &str) -> Result<()> {
        self.conn.execute("UPDATE progress SET poster = ?2 WHERE key = ?1", [key, poster])?;
        Ok(())
    }

    /// Drop the resume points of the title `key` belongs to (every episode of a series) without marking them watched:
    /// removes it from Continue Watching. Returns them, latest first, for [`Db::restore_progress`].
    /// Remembered ([`Mark::Unprogress`]), so an account sync doesn't bring back a resume point that is not newer.
    pub fn remove_progress(&self, key: &str) -> Result<Vec<Progress>> {
        let title = self.title_key(key)?;
        let gone = self.matching_progress(usize::MAX, |t| t == title)?;
        if gone.is_empty() {
            return Ok(gone);
        }
        self.synced_edit(|| {
            for p in &gone {
                self.conn.execute("DELETE FROM progress WHERE key = ?1", [&p.key])?;
                self.mark(Mark::Unprogress, &p.key)?;
            }
            Ok(())
        })?;
        Ok(gone)
    }

    /// Put back what [`Db::remove_progress`] returned, except what was played again since. Saved as of now, so it is newer
    /// than its removal, which may already be on the Stremio account; a millisecond apart, to keep the order.
    pub fn restore_progress(&self, gone: &[Progress]) -> Result<()> {
        let now = self.now_ms()?;
        let mut restored = 0;
        self.transaction(|| {
            for (p, at) in gone.iter().zip((0..=now).rev()) {
                restored += self.conn.execute(
                    "INSERT OR IGNORE INTO progress (key, title, source, position, duration, poster, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7 / 1000.0)",
                    params![p.key, p.title, p.source, p.position, p.duration, p.poster, at],
                )?;
            }
            Ok(())
        })?;
        if restored > 0 {
            self.touch();
        }
        Ok(())
    }

    /// [`crate::key::title`] of a progress key, with the series remembered for it.
    pub fn title_key(&self, key: &str) -> Result<String> {
        Ok(crate::key::title(key, crate::settings::EPISODE_SERIES.get_at(self, key)?.as_deref()))
    }

    /// Drop a started resume point saved at or before unix ms `until`: it was finished or removed on another device.
    pub fn drop_progress(&self, key: &str, until: i64) -> Result<()> {
        self.conn.execute("DELETE FROM progress WHERE key = ?1 AND position > 0 AND round(updated_at * 1000) <= ?2", params![key, until])?;
        Ok(())
    }

    pub fn progress(&self, key: &str) -> Result<Option<Progress>> {
        Ok(self
            .conn
            .query_row("SELECT key, title, source, position, duration, poster FROM progress WHERE key = ?1", [key], row_progress)
            .optional()?)
    }

    /// Imported progress keeps its original time (ISO 8601 `at`) and never overwrites newer local progress.
    pub fn import_progress(&self, p: &Progress, at: &str) -> Result<()> {
        // Removed or finished here at or after `at`: stays gone.
        // shortcut: compares this machine's clock with the account's `_mtime`, so clock skew can revive or hide a copy; upgrade if the API ever gives a server time.
        let mut times = self.conn.prepare_cached(
            "SELECT coalesce(unixepoch(?1, 'subsec'), 0), (SELECT CAST(value AS REAL) FROM settings WHERE key = ?2)",
        )?;
        let (when, gone): (f64, Option<f64>) = times.query_row(params![at, Mark::Unprogress.key(&p.key)], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if gone.is_some_and(|g| when <= g) {
            return Ok(());
        }
        self.merge_progress(p, when)
    }

    fn merge_progress(&self, p: &Progress, when: f64) -> Result<()> {
        let mut merge = self.conn.prepare_cached(
            "INSERT INTO progress (key, title, source, position, duration, poster, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             -- Without a stream it comes from the account, which knows neither the stream nor the episode's title: keep ours.
             ON CONFLICT(key) DO UPDATE SET title = CASE excluded.source WHEN '' THEN title ELSE excluded.title END,
                 source = CASE excluded.source WHEN '' THEN source ELSE excluded.source END, position = excluded.position,
                 duration = excluded.duration, poster = coalesce(excluded.poster, poster), updated_at = excluded.updated_at
             WHERE excluded.updated_at > progress.updated_at",
        )?;
        merge.execute(params![p.key, p.title, p.source, p.position, p.duration, p.poster, when])?;
        Ok(())
    }

    /// `at` is when it was last watched (ISO 8601), used for ordering.
    pub fn save_watched(&self, w: &Watched, at: &str) -> Result<()> {
        let mut save = self.conn.prepare_cached(
            "INSERT INTO watched (key, title, poster, episodes, watched_at) VALUES (?1, ?2, ?3, ?4, coalesce(unixepoch(?5), 0))
             ON CONFLICT(key) DO UPDATE SET title = excluded.title, poster = excluded.poster,
                 episodes = excluded.episodes, watched_at = excluded.watched_at
             WHERE (title, poster, episodes, watched_at) IS NOT (excluded.title, excluded.poster, excluded.episodes, excluded.watched_at)",
        )?;
        save.execute(params![w.key, w.title, w.poster, w.episodes, at])?;
        Ok(())
    }

    pub fn watched(&self, limit: usize) -> Result<Vec<Watched>> {
        let mut st = self.conn.prepare("SELECT key, title, poster, episodes FROM watched ORDER BY watched_at DESC, key LIMIT ?1")?;
        let rows = st.query_map([limit as i64], |r| Ok(Watched { key: r.get(0)?, title: r.get(1)?, poster: r.get(2)?, episodes: r.get(3)? }))?;
        Ok(rows.filter_map(logged).collect())
    }

    /// Replace finished playback with the next episode without resetting an existing resume point,
    /// and bring it to the front of Continue Watching.
    pub fn finish_episode(&self, key: &str, next: &Progress, series: &str) -> Result<()> {
        self.synced_edit(|| {
            self.set_watched_one(key, true)?;
            crate::settings::EPISODE_SERIES.set_at(self, &next.key, &Some(series.to_owned()))?;
            if self.progress(&next.key)?.is_none() {
                return self.write_progress(next);
            }
            self.conn.execute("UPDATE progress SET shown_at = unixepoch('subsec') WHERE key = ?1", [&next.key])?;
            Ok(())
        })
    }

    /// Mark a movie or episode (`<type>:<id>`) watched or not. Watching also drops its resume point,
    /// so it leaves Continue Watching. Kept in `settings` so the Watch It Again row stays Stremio-only.
    /// Unwatching is remembered ([`Mark::Unwatched`]), so an import doesn't undo it.
    /// Unwatching an episode also drops its imported series (`<series key>:...`) from Watch It Again,
    /// as its imported count no longer holds; watching one of its episodes lets a sync bring it back.
    pub fn set_watched(&self, key: &str, on: bool) -> Result<()> {
        self.set_watched_many(&[key.to_string()], on)
    }

    /// [`Db::set_watched`] for many keys (a season or series of episodes), in one transaction.
    pub fn set_watched_many(&self, keys: &[String], on: bool) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.synced_edit(|| keys.iter().try_for_each(|k| self.set_watched_one(k, on)))
    }

    fn set_watched_one(&self, key: &str, on: bool) -> Result<()> {
        if on {
            self.mark(Mark::Watched, key)?;
            self.conn.execute("DELETE FROM progress WHERE key = ?1", [key])?;
            self.mark(Mark::Unprogress, key)?;
            for candidate in std::iter::once(key).chain(key::parent_keys(key)) {
                self.clear_mark(Mark::Unwatched, candidate)?;
            }
        } else {
            self.clear_mark(Mark::Watched, key)?;
            self.mark(Mark::Unwatched, key)?;
            let mut remove = self.conn.prepare_cached("DELETE FROM watched WHERE key = ?1")?;
            remove.execute([key])?;
            for parent in key::parent_keys(key) {
                // Only suppress a series on re-import if it was in Watch It Again.
                if remove.execute([parent])? > 0 {
                    self.mark(Mark::Unwatched, parent)?;
                }
            }
        }
        Ok(())
    }

    /// Forget that a title was watched at or before unix ms `until`, for one unwatched on the account.
    /// Only movies' marks are uploaded, so only theirs are dropped.
    pub fn drop_watched(&self, key: &str, until: i64) -> Result<()> {
        self.conn.execute("DELETE FROM watched WHERE key = ?1 AND round(watched_at * 1000) <= ?2", params![key, until])?;
        if key::id_of(key, "movie").is_some() {
            self.conn.execute("DELETE FROM settings WHERE key = ?1 AND round(CAST(value AS REAL) * 1000) <= ?2", params![Mark::Watched.key(key), until])?;
        }
        Ok(())
    }

    /// Mark episodes `keys` watched, except ones unwatched here, and drop the imported bitfield setting
    /// they came from, in one transaction. Returns the keys marked.
    pub fn apply_watched_bitfield(&self, series: &str, keys: &[String]) -> Result<Vec<String>> {
        let mut marked = Vec::new();
        self.transaction(|| {
            for k in keys {
                if self.setting(&format!("unwatched:{k}"))?.is_none() {
                    self.set_setting(&format!("watched:{k}"), "1")?;
                    marked.push(k.clone());
                }
            }
            self.conn.execute("DELETE FROM settings WHERE key = ?1", [crate::settings::WATCHED_BITFIELD.key_at(series)])?;
            Ok(())
        })?;
        Ok(marked)
    }

    /// Keys marked watched here or imported from Stremio (a movie imported as watched counts).
    pub fn watched_keys(&self) -> Result<std::collections::HashSet<String>> {
        // The HashSet already deduplicates titles marked both locally and on Stremio.
        let mut st = self.conn.prepare(
            "SELECT substr(key, 9) FROM settings WHERE key LIKE 'watched:%' UNION ALL SELECT key FROM watched",
        )?;
        Ok(st.query_map([], |r| r.get::<_, String>(0))?.filter_map(logged).collect())
    }

    /// Continue Watching: the latest resume point of each title, so a series shows once. Latest first.
    pub fn recent_progress(&self, limit: usize) -> Result<Vec<Progress>> {
        let mut seen = std::collections::HashSet::new();
        self.matching_progress(limit, |title| seen.insert(title))
    }

    /// Latest first. Apply the limit after matching titles so repeated episodes don't consume slots.
    fn matching_progress(&self, limit: usize, mut include: impl FnMut(String) -> bool) -> Result<Vec<Progress>> {
        let mut st = self.conn.prepare(
            "SELECT p.key, p.title, p.source, p.position, p.duration, p.poster, s.value
             FROM progress p LEFT JOIN settings s ON s.key = ?1 || p.key ORDER BY max(p.updated_at, p.shown_at) DESC, p.key",
        )?;
        let rows = st.query_map([crate::settings::EPISODE_SERIES.key_at("")], |r| Ok((row_progress(r)?, r.get::<_, Option<String>>(6)?)))?;
        Ok(rows.filter_map(logged)
            .filter(|(p, series)| include(crate::key::title(&p.key, series.as_deref())))
            .map(|(p, _)| p)
            .take(limit)
            .collect())
    }

    /// All resume points and when each was saved, in Stremio's ISO 8601 form (`2026-01-02T03:04:05.000Z`).
    pub fn progress_times(&self) -> Result<Vec<(Progress, String)>> {
        let mut st = self.conn.prepare(
            "SELECT key, title, source, position, duration, poster, strftime('%Y-%m-%dT%H:%M:%fZ', updated_at, 'unixepoch') FROM progress",
        )?;
        Ok(st.query_map([], |r| Ok((row_progress(r)?, r.get(6)?)))?.filter_map(logged).collect())
    }

    /// The current time (unix ms), from the same clock as every saved time.
    pub fn now_ms(&self) -> Result<i64> {
        Ok(ms(self.conn.query_row("SELECT unixepoch('subsec')", [], |r| r.get(0))?))
    }
}

/// Unix ms of SQLite's unix seconds.
fn ms(secs: f64) -> i64 {
    (secs * 1000.0).round() as i64
}

/// A row, or `None` (logged) when it can't be read, so one bad row doesn't hide the rest of a list.
fn logged<T>(r: rusqlite::Result<T>) -> Option<T> {
    r.inspect_err(|e| crate::elog!("db: skipped a row: {e}")).ok()
}

fn row_progress(r: &rusqlite::Row) -> rusqlite::Result<Progress> {
    Ok(Progress { key: r.get(0)?, title: r.get(1)?, source: r.get(2)?, position: r.get(3)?, duration: r.get(4)?, poster: r.get(5)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclean_exit_detected_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let db = Db::open(&path).unwrap();
        assert!(!db.begin_session().unwrap());
        assert_eq!(db.quick_check().unwrap(), None);
        drop(db); // no end_session: simulates a crash
        let db = Db::open(&path).unwrap();
        assert!(db.begin_session().unwrap());
        db.end_session().unwrap();
        assert!(!db.begin_session().unwrap());
    }
}
