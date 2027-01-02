use stremflix_rs::shortcuts::{Action, Chord, Shortcuts};
use stremflix_rs::addon::parse_manifest;
use stremflix_rs::db::{Db, Download, QueuedDownload, Progress, SavedTitle, Watched};
use stremflix_rs::library::{LibraryItem, LibraryScan};

fn complete(items: Vec<LibraryItem>) -> LibraryScan {
    LibraryScan { items, ..Default::default() }
}

#[test]
fn saving_an_unchanged_setting_skips_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let observer = rusqlite::Connection::open(&path).unwrap();
    // data_version changes when another connection commits a write.
    let version = || observer.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)).unwrap();

    db.set_setting("theme", "dark").unwrap();
    let initial = version();
    db.set_setting("theme", "dark").unwrap();
    assert_eq!(version(), initial);
    db.set_setting("theme", "light").unwrap();
    assert_ne!(version(), initial);
    assert_eq!(db.setting("theme").unwrap().as_deref(), Some("light"));
}

#[test]
fn settings_prefix_is_literal_and_returns_only_suffixes() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    for key in ["a", "é_%:", "é_%:東京", "é_%:a:b", "é_%;", "éxyz:", "É_%:other"] {
        db.set_setting(key, key).unwrap();
    }
    let mut matches = db.settings_under("é_%:").unwrap();
    matches.sort();
    assert_eq!(matches, [("".into(), "é_%:".into()), ("a:b".into(), "é_%:a:b".into()), ("東京".into(), "é_%:東京".into())]);
    assert!(db.settings_under("missing:").unwrap().is_empty());
    assert_eq!(db.settings_under("").unwrap().len(), 7);
}

#[test]
fn repeated_setting_operations_keep_keys_independent() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    db.set_setting("first", "one").unwrap();
    db.set_setting("second", "two").unwrap();
    assert_eq!(db.setting("first").unwrap().as_deref(), Some("one"));
    db.remove_setting("first").unwrap();
    assert_eq!(db.setting("first").unwrap(), None);
    assert_eq!(db.setting("second").unwrap().as_deref(), Some("two"));
    db.remove_setting("second").unwrap();
    assert_eq!(db.setting("second").unwrap(), None);
}

#[test]
fn data_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/app.db");
    let manifest = parse_manifest(
        br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#,
    )
    .unwrap();
    let item = LibraryItem { path: "/videos/a.mp4".into(), title: "a".into() };
    let prog = Progress { key: "movie:tt1".into(), title: "One".into(), source: "https://x.example/v.mp4".into(), position: 42.5, duration: 120.0, poster: Some("https://x.example/p.jpg".into()) };
    {
        let db = Db::open(&path).unwrap();
        db.add_addon("https://x.example/manifest.json", &manifest).unwrap();
        db.add_library_folder("/videos".as_ref(), &complete(vec![item.clone()])).unwrap();
        db.set_setting("theme", "dark").unwrap();
        db.save_progress(&prog).unwrap();
        db.save_progress(&Progress { position: 50.0, ..prog.clone() }).unwrap(); // upsert
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(db.addons().unwrap(), vec![("https://x.example/manifest.json".to_string(), manifest)]);
    assert_eq!(db.library_items().unwrap(), vec![item]);
    assert_eq!(db.setting("theme").unwrap().as_deref(), Some("dark"));
    assert_eq!(db.setting("missing").unwrap(), None);
    assert_eq!(db.progress("movie:tt1").unwrap().unwrap(), Progress { position: 50.0, ..prog });
    assert_eq!(db.recent_progress(10).unwrap().len(), 1);
    db.save_progress(&Progress { key: "movie:tt2".into(), title: "Two".into(), source: "s".into(), position: 1.0, duration: 0.0, poster: None }).unwrap();
    db.remove_progress("movie:tt1").unwrap();
    db.remove_progress("movie:missing").unwrap(); // no-op
    assert_eq!(db.recent_progress(10).unwrap().iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["movie:tt2"]);
    assert!(db.watched_keys().unwrap().is_empty()); // removing is not marking watched

    db.remove_addon("https://x.example/manifest.json").unwrap();
    drop(db);
    assert!(Db::open(&path).unwrap().addons().unwrap().is_empty());
}

#[test]
fn removing_a_library_folder_drops_only_its_items() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("app.db")).unwrap();
    let item = |p: &str| LibraryItem { path: p.into(), title: "t".into() };
    db.add_library_folder("/a".as_ref(), &complete(vec![item("/a/1.mp4")])).unwrap();
    db.add_library_folder("/b".as_ref(), &complete(vec![item("/b/2.mp4")])).unwrap();
    assert_eq!(db.library_folders().unwrap(), ["/a", "/b"]);
    db.remove_library_folder("/a").unwrap();
    assert_eq!(db.library_folders().unwrap(), ["/b"]);
    assert_eq!(db.library_items().unwrap(), vec![item("/b/2.mp4")]);
}

#[test]
fn rescanning_a_nested_library_folder_drops_files_that_are_gone() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("app.db")).unwrap();
    let item = |p: &str| LibraryItem { path: p.into(), title: "t".into() };
    db.add_library_folder("/a/sub".as_ref(), &complete(vec![item("/a/sub/2.mp4")])).unwrap();
    db.add_library_folder("/a".as_ref(), &complete(vec![item("/a/1.mp4"), item("/a/sub/2.mp4")])).unwrap(); // now owned by /a
    db.add_library_folder("/a/sub".as_ref(), &complete(vec![])).unwrap(); // 2.mp4 deleted from disk
    assert_eq!(db.library_items().unwrap(), vec![item("/a/1.mp4")]);
}

#[test]
fn partial_scans_only_replace_readable_parts_of_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("app.db")).unwrap();
    let item = |p: &str| LibraryItem { path: p.into(), title: "t".into() };
    let root = "/a".as_ref();
    let old = item("/a/locked/season/1.mp4");
    let new = item("/a/new.mp4");
    db.add_library_folder(root, &complete(vec![old.clone(), item("/a/locked-other/gone.mp4")])).unwrap();
    let partial = LibraryScan {
        items: vec![new.clone()],
        skipped: [("/a/locked".into(), "permission denied".into())].into(),
    };
    db.add_library_folder(root, &partial).unwrap();
    assert_eq!(db.library_items().unwrap(), [old, new.clone()]);
    db.add_library_folder(root, &complete(vec![new.clone()])).unwrap();
    assert_eq!(db.library_items().unwrap(), [new]);
}

#[test]
fn removing_a_nested_library_folder_follows_what_is_still_listed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("app.db")).unwrap();
    let item = |p: &str| LibraryItem { path: p.into(), title: "t".into() };
    let paths = |db: &Db| db.library_items().unwrap().into_iter().map(|i| i.path.to_string_lossy().into_owned()).collect::<Vec<_>>();
    // Parent scanned first: the nested file ends up owned by /a/sub.
    db.add_library_folder("/a".as_ref(), &complete(vec![item("/a/1.mp4"), item("/a/sub/2.mp4")])).unwrap();
    db.add_library_folder("/a/sub".as_ref(), &complete(vec![item("/a/sub/2.mp4")])).unwrap();
    db.remove_library_folder("/a").unwrap();
    assert_eq!(paths(&db), ["/a/sub/2.mp4"], "still covered by /a/sub");
    // Child scanned first: the nested file ends up owned by /a.
    db.add_library_folder("/a".as_ref(), &complete(vec![item("/a/1.mp4"), item("/a/sub/2.mp4")])).unwrap();
    db.remove_library_folder("/a/sub").unwrap();
    assert_eq!(paths(&db), ["/a/1.mp4", "/a/sub/2.mp4"], "still covered by /a");
    db.remove_library_folder("/a").unwrap();
    assert!(paths(&db).is_empty());
}

#[test]
fn saved_titles_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let movie = SavedTitle { key: "movie:tt1".into(), title: "One".into(), kind: "movie".into(), poster: Some("https://x.example/p.jpg".into()), year: Some(2020), rating: Some(7.5), last_watched: None };
    let show = SavedTitle { key: "series:tt2".into(), title: "Two".into(), kind: "series".into(), poster: None, year: None, rating: None, last_watched: None };
    {
        let db = Db::open(&path).unwrap();
        db.add_saved_title(&movie).unwrap();
        db.add_saved_title(&show).unwrap();
        // Re-adding keeps one row and does not push it below newer entries.
        db.add_saved_title(&SavedTitle { title: "One (2020)".into(), ..movie.clone() }).unwrap();
    }
    let db = Db::open(&path).unwrap();
    let saved = db.saved_titles().unwrap();
    assert_eq!(saved, vec![show.clone(), SavedTitle { title: "One (2020)".into(), ..movie.clone() }]);
    // Episode progress counts as the series being watched; an unwatched title stays None.
    let progress = |key: &str| Progress { key: key.into(), title: "T".into(), source: "s".into(), position: 1.0, duration: 2.0, poster: None };
    db.import_progress(&progress("series:tt2:1:1"), "2020-01-01T00:00:00Z").unwrap();
    db.import_progress(&progress("series:tt20:1:1"), "2021-01-01T00:00:00Z").unwrap();
    db.import_progress(&progress("series:tt2;other"), "2022-01-01T00:00:00Z").unwrap();
    let saved = db.saved_titles().unwrap();
    assert_eq!(saved[0].last_watched, Some(1_577_836_800));
    assert!(saved[1].last_watched.is_none());
    db.import_progress(&progress("movie:tt1"), "2020-01-01T00:00:01Z").unwrap();
    assert_eq!(db.saved_titles().unwrap()[1].last_watched, Some(1_577_836_801));
    db.set_saved_facts("series:tt2", Some(2001), Some(9.1)).unwrap();
    assert_eq!((db.saved_titles().unwrap()[0].year, db.saved_titles().unwrap()[0].rating), (Some(2001), Some(9.1)));
    // A malformed key or type is skipped instead of breaking the list.
    db.add_saved_title(&SavedTitle { key: "bad/key".into(), title: "Bad".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None }).unwrap();
    assert_eq!(db.saved_titles().unwrap().len(), 2);
    assert_eq!(show.preview().map(|m| (m.kind, m.id, m.name)), Some(("series".to_string(), "tt2".to_string(), "Two".to_string())));
    let card = movie.preview().unwrap();
    assert_eq!((card.release_info.as_deref(), card.imdb_rating.as_deref()), (Some("2020"), Some("7.5")), "year and rating show on the library card");
    assert_eq!((show.preview().unwrap().release_info, show.preview().unwrap().imdb_rating), (None, None));
    assert_eq!(SavedTitle { key: "nocolon".into(), ..show.clone() }.preview(), None);
    db.remove_saved_title("movie:tt1").unwrap();
    assert_eq!(db.saved_titles().unwrap().into_iter().map(|t| t.key).collect::<Vec<_>>(), ["series:tt2"]);
}

#[test]
fn failed_library_edits_preserve_the_removal_record_and_sync_state() {
    use stremflix_rs::db::Mark;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let movie = SavedTitle { key: stremflix_rs::key::item("movie", "tt1"), title: "One".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None };
    db.remove_saved_title(&movie.key).unwrap();
    assert!(db.take_changed());
    conn.execute_batch("CREATE TRIGGER reject_save BEFORE INSERT ON saved_titles BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(db.add_saved_title(&movie).is_err());
    assert!(!db.take_changed());
    assert!(db.marks(Mark::Unsaved).unwrap().contains_key(&movie.key));
    conn.execute_batch("DROP TRIGGER reject_save").unwrap();
    assert!(db.set_in_list(-1, &movie, true).is_err());
    assert!(!db.take_changed());
    assert!(db.marks(Mark::Unsaved).unwrap().contains_key(&movie.key));
    let id = db.create_folder(None, "Films", std::slice::from_ref(&movie), false).unwrap();
    assert!(db.take_changed());
    assert!(!db.marks(Mark::Unsaved).unwrap().contains_key(&movie.key));
    db.set_in_list(id, &movie, false).unwrap();
    assert!(!db.take_changed());
    db.set_in_list(id, &movie, true).unwrap();
    assert!(db.take_changed());
    conn.execute_batch("CREATE TRIGGER reject_remove BEFORE DELETE ON saved_titles BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(db.remove_saved_title(&movie.key).is_err());
    assert!(!db.take_changed());
    assert_eq!(db.saved_titles().unwrap(), [movie]);
}

#[test]
fn failed_folder_population_rolls_back_all_titles_and_preserves_pending_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let titles = ["tt1", "tt2"].map(|id| SavedTitle {
        key: stremflix_rs::key::item("movie", id), title: id.into(), kind: "movie".into(),
        poster: None, year: None, rating: None, last_watched: None,
    });
    conn.execute_batch("CREATE TRIGGER reject_second BEFORE INSERT ON list_items
        WHEN EXISTS (SELECT 1 FROM list_items) BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    for pending in [false, true] {
        if pending {
            db.remove_saved_title(&titles[0].key).unwrap();
        }
        assert!(db.create_folder(None, "Films", &titles, false).is_err());
        assert!(db.lists().unwrap().is_empty());
        assert!(db.saved_titles().unwrap().is_empty());
        assert_eq!(db.take_changed(), pending);
    }
}

#[test]
fn custom_lists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let movie = SavedTitle { key: "movie:tt1".into(), title: "One".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None };
    let show = SavedTitle { key: "series:tt2".into(), title: "Two".into(), kind: "series".into(), poster: None, year: None, rating: None, last_watched: None };
    drop(Db::open(&path).unwrap()); // the migration runs again below without error
    let db = Db::open(&path).unwrap();
    let a = db.create_list("  Faves ").unwrap();
    let b = db.create_list("Later").unwrap();
    assert!(db.create_list("faves").is_err(), "unique ignoring case");
    assert!(db.create_list("   ").is_err());
    assert!(db.create_list(&"x".repeat(61)).is_err());
    let accented = db.create_list(&"é".repeat(60)).unwrap();
    assert!(db.create_list(&"É".repeat(60)).is_err());
    assert!(db.rename_list(b, &"É".repeat(60)).is_err());
    db.rename_list(accented, &"É".repeat(60)).unwrap();
    db.rename_list(accented, &"é".repeat(60)).unwrap();
    db.rename_list(b, "Weekend").unwrap();
    assert!(db.rename_list(b, "FAVES").is_err());
    // Adding to a list saves the title too.
    db.set_in_list(a, &movie, true).unwrap();
    db.set_in_list(a, &movie, true).unwrap(); // idempotent
    db.set_in_list(a, &show, true).unwrap();
    db.set_in_list(b, &movie, true).unwrap();
    assert_eq!(db.saved_titles().unwrap().len(), 2);
    let lists = db.lists().unwrap();
    assert_eq!(lists.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Faves", "Weekend", &"é".repeat(60)]);
    assert_eq!(lists[0].keys.len(), 2);
    db.set_in_list(a, &show, false).unwrap();
    assert_eq!(db.saved_titles().unwrap().len(), 2, "leaving a list keeps the title saved");
    // Many titles at once: join, leave, and unsave.
    db.set_many_in_list(b, &[movie.clone(), show.clone()], true).unwrap();
    assert_eq!(db.lists().unwrap()[1].keys.len(), 2);
    db.set_many_in_list(b, &[movie.clone(), show.clone()], false).unwrap();
    assert!(db.lists().unwrap()[1].keys.is_empty());
    db.set_many_in_list(b, &[movie.clone(), show.clone()], true).unwrap();
    db.remove_saved_titles(&[movie.key.clone(), show.key.clone()]).unwrap();
    assert!(db.saved_titles().unwrap().is_empty() && db.lists().unwrap()[1].keys.is_empty());
    assert!(db.setting("unsaved:series:tt2").unwrap().is_some(), "an import must not bring it back");
    // Unsaving removes the title from every list.
    db.set_in_list(a, &movie, true).unwrap();
    db.remove_saved_title("movie:tt1").unwrap();
    assert!(db.lists().unwrap().iter().all(|l| l.keys.is_empty()));
    // Deleting a list cascades to its items but keeps saved titles.
    db.set_in_list(a, &show, true).unwrap();
    db.delete_list(a).unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    assert_eq!(db.lists().unwrap().len(), 2);
    assert_eq!(db.saved_titles().unwrap(), vec![show]);
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM list_items", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn migrates_progress_without_poster() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE progress (key TEXT PRIMARY KEY, title TEXT NOT NULL, source TEXT NOT NULL,
                 position REAL NOT NULL, duration REAL NOT NULL, updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
             INSERT INTO progress (key, title, source, position, duration, updated_at) VALUES
                 ('k', 'T', 's', 1.0, 2.0, 10), ('a', 'A', 's', 1.0, 2.0, 10), ('z', 'Z', 's', 1.0, 2.0, 20);",
        )
        .unwrap();
    let db = Db::open(&path).unwrap();
    assert_eq!(db.progress("k").unwrap().unwrap().poster, None);
    db.set_progress_poster("k", "https://x.example/p.jpg").unwrap();
    assert_eq!(db.progress("k").unwrap().unwrap().poster.as_deref(), Some("https://x.example/p.jpg"));
    let reopened = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let indexed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_index_list('progress') WHERE name = 'progress_recent')",
        [], |r| r.get(0),
    ).unwrap();
    assert!(indexed, "older databases receive the Continue Watching index");
    let recent = reopened.recent_progress(2).unwrap();
    assert_eq!(recent.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["z", "a"]);
}

#[test]
fn continue_watching_shows_each_series_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let prog = |key: &str| Progress { key: key.into(), title: key.into(), source: "s".into(), position: 10.0, duration: 100.0, poster: None };
    let keys = |limit| db.recent_progress(limit).unwrap().into_iter().map(|p| p.key).collect::<Vec<_>>();
    // Ids that don't name their series: it is remembered when they play.
    for k in ["series:ep-a", "series:ep-b"] {
        stremflix_rs::settings::EPISODE_SERIES.set_at(&db, k, &Some("show".into())).unwrap();
    }
    for (i, k) in ["movie:tt9", "series:ep-a", "series:tt1:1:1", "series:tt2:1:1", "series:ep-b", "series:tt1:1:2"].iter().enumerate() {
        db.import_progress(&prog(k), &format!("2026-01-01T00:00:0{i}Z")).unwrap();
    }
    assert_eq!(keys(10), ["series:tt1:1:2", "series:ep-b", "series:tt2:1:1", "movie:tt9"]);
    assert!(keys(0).is_empty());
    assert_eq!(keys(3), ["series:tt1:1:2", "series:ep-b", "series:tt2:1:1"]);
    assert_eq!(keys(4), ["series:tt1:1:2", "series:ep-b", "series:tt2:1:1", "movie:tt9"], "older episodes don't use up the limit");
    assert!(db.progress("series:tt1:1:1").unwrap().is_some(), "an older episode still resumes from its page");

    // The next episode takes the finished one's place, also when its old position is behind another episode's.
    let saved = |key: &str| db.progress_times().unwrap().into_iter().find(|(p, _)| p.key == key).unwrap();
    db.import_progress(&prog("series:tt1:1:3"), "2025-01-01T00:00:00Z").unwrap();
    let before = saved("series:tt1:1:3");
    db.finish_episode("series:tt1:1:2", &Progress { position: 0.0, ..prog("series:tt1:1:3") }, "tt1").unwrap();
    assert_eq!(keys(1), ["series:tt1:1:3"]);
    assert_eq!(saved("series:tt1:1:3"), before, "its position isn't newer than one on the account");

    let removed = db.remove_progress("series:ep-b").unwrap();
    assert_eq!(removed.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["series:ep-b", "series:ep-a"]);
    assert_eq!(keys(10), ["series:tt1:1:3", "series:tt2:1:1", "movie:tt9"]);
}

#[test]
fn watched_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("w.db")).unwrap();
    let key = "series:tt1:1:2";
    let prog = Progress { key: key.into(), title: "T".into(), source: "s".into(), position: 10.0, duration: 100.0, poster: None };
    db.save_progress(&prog).unwrap();
    assert!(db.watched_keys().unwrap().is_empty());

    db.set_watched(key, true).unwrap();
    assert!(db.watched_keys().unwrap().contains(key));
    assert!(db.progress(key).unwrap().is_none()); // left Continue Watching
    assert!(db.watched(10).unwrap().is_empty()); // not a Watch It Again title

    db.set_watched(key, false).unwrap();
    assert!(db.watched_keys().unwrap().is_empty());

    // An imported movie counts as watched, and can be unmarked.
    let w = Watched { key: "movie:tt9".into(), title: "M".into(), poster: None, episodes: 0 };
    db.save_watched(&w, "2024-01-01T00:00:00Z").unwrap();
    assert!(db.watched_keys().unwrap().contains("movie:tt9"));
    db.set_watched("movie:tt9", false).unwrap();
    assert!(db.watched_keys().unwrap().is_empty());

    // A local mark and an imported record for the same movie count once.
    db.save_watched(&w, "2024-01-01T00:00:00Z").unwrap();
    db.set_watched(&w.key, true).unwrap();
    assert_eq!(db.watched_keys().unwrap(), [w.key.clone()].into());
    db.set_watched("movie:tt9", false).unwrap();
    assert!(db.watched_keys().unwrap().is_empty());
}

#[test]
fn empty_playback_edits_leave_sync_idle() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    let missing = stremflix_rs::key::item("movie", "missing");
    let gone = db.remove_progress(&missing).unwrap();
    assert!(gone.is_empty());
    db.restore_progress(&gone).unwrap();
    db.set_watched_many(&[], true).unwrap();
    assert!(!db.take_changed());
}

#[test]
fn playback_sync_follows_committed_progress_and_watched_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let episode = |n| Progress {
        key: stremflix_rs::key::item("series", &format!("tt1:1:{n}")), title: "Episode".into(),
        source: "s".into(), position: 10.0, duration: 90.0, poster: None,
    };
    let (first, next) = (episode(1), episode(2));
    db.save_progress(&first).unwrap();
    assert!(db.take_changed());
    conn.execute_batch("CREATE TRIGGER reject_save BEFORE INSERT ON progress BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(db.save_progress(&next).is_err());
    assert!(db.finish_episode(&first.key, &next, "tt1").is_err());
    assert!(!db.take_changed());
    assert_eq!(db.progress(&first.key).unwrap(), Some(first.clone()));
    assert!(db.watched_keys().unwrap().is_empty());

    conn.execute_batch("CREATE TRIGGER reject_remove BEFORE DELETE ON progress BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(db.set_watched_many(&[next.key.clone(), first.key.clone()], true).is_err());
    assert!(db.remove_progress(&first.key).is_err());
    assert!(db.watched_keys().unwrap().is_empty());
    assert!(!db.take_changed());
    conn.execute_batch("DROP TRIGGER reject_remove").unwrap();
    let gone = db.remove_progress(&first.key).unwrap();
    assert!(db.take_changed());
    assert!(db.restore_progress(&gone).is_err());
    assert!(!db.take_changed());
    conn.execute_batch("DROP TRIGGER reject_save").unwrap();
    db.restore_progress(&gone).unwrap();
    assert!(db.take_changed());
    db.restore_progress(&gone).unwrap();
    assert!(!db.take_changed(), "the resume point already exists");
    db.finish_episode(&first.key, &next, "tt1").unwrap();
    assert!(db.take_changed());
    assert!(db.watched_keys().unwrap().contains(&first.key));
}

#[test]
fn episode_marks_only_affect_imported_parents_at_id_boundaries() {
    use stremflix_rs::db::Mark;
    let db = Db::open(":memory:".as_ref()).unwrap();
    for key in ["series:kitsu:1", "series:kitsu:12", "series:kitsu:123"] {
        let show = Watched { key: key.into(), title: "Show".into(), poster: None, episodes: 1 };
        db.save_watched(&show, "2026-01-01T00:00:00Z").unwrap();
    }
    let episode = "series:kitsu:12:1:3";
    db.set_watched(episode, false).unwrap();
    let removed = db.marks(Mark::Unwatched).unwrap();
    assert_eq!(removed.len(), 2);
    assert!(removed.contains_key(episode) && removed.contains_key("series:kitsu:12"));
    assert_eq!(db.watched_keys().unwrap(), ["series:kitsu:1".into(), "series:kitsu:123".into()].into());
    db.set_watched(episode, true).unwrap();
    assert!(db.marks(Mark::Unwatched).unwrap().is_empty());
}

#[test]
fn set_watched_many_marks_all_and_clears_progress() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("m.db")).unwrap();
    let keys: Vec<String> = (1..=3).map(|n| format!("series:tt1:1:{n}")).collect();
    let prog = Progress { key: keys[1].clone(), title: "T".into(), source: "s".into(), position: 10.0, duration: 100.0, poster: None };
    db.save_progress(&prog).unwrap();

    db.set_watched_many(&keys, true).unwrap();
    assert!(keys.iter().all(|k| db.watched_keys().unwrap().contains(k)));
    assert!(db.progress(&keys[1]).unwrap().is_none()); // left Continue Watching

    db.set_watched_many(&keys, false).unwrap();
    assert!(db.watched_keys().unwrap().is_empty());
}

#[test]
fn failed_addon_edits_preserve_sync_state() {
    use stremflix_rs::db::Mark;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let url = "https://a.example/manifest.json";
    let m = parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    db.add_addon(url, &m).unwrap();
    assert!(db.take_changed());
    conn.execute_batch("
        CREATE TRIGGER reject_move BEFORE UPDATE OF position ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;
        CREATE TRIGGER reject_remove BEFORE DELETE ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;
        CREATE TRIGGER reject_add BEFORE INSERT ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;
    ").unwrap();
    assert!(db.reorder_addons(&[url.into()]).is_err());
    assert!(db.remove_addon(url).is_err());
    assert!(!db.take_changed());
    conn.execute_batch("DROP TRIGGER reject_remove").unwrap();
    db.remove_addon(url).unwrap();
    assert!(db.take_changed());
    assert!(db.add_addon(url, &m).is_err());
    assert!(db.marks(Mark::Unaddon).unwrap().contains_key(url));
    assert!(!db.take_changed());
    conn.execute_batch("DROP TRIGGER reject_add").unwrap();
    db.add_addon(url, &m).unwrap();
    assert!(!db.marks(Mark::Unaddon).unwrap().contains_key(url));
    assert!(db.take_changed());
}

#[test]
fn failed_backup_import_does_not_publish_earlier_addons() {
    let source = Db::open(":memory:".as_ref()).unwrap();
    let m = parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    source.add_addon("https://a.example/manifest.json", &m).unwrap();
    source.add_addon("https://b.example/manifest.json", &m).unwrap();
    let backup = source.export_json().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_second BEFORE INSERT ON addons
        WHEN EXISTS (SELECT 1 FROM addons) BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(db.import_json(&backup).is_err());
    assert!(db.addons().unwrap().is_empty());
    assert!(!db.take_changed());
    conn.execute_batch("DROP TRIGGER reject_second").unwrap();
    db.import_json(&backup).unwrap();
    assert_eq!(db.addons().unwrap().len(), 2);
    assert!(db.take_changed());
}

#[test]
fn account_order_only_updates_moved_addons() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let m = parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    let mut urls = ["a", "b", "c"].map(|n| format!("https://{n}.example/manifest.json"));
    for url in &urls {
        db.import_addon(url, &m).unwrap();
    }
    db.set_addon_positions(&urls).unwrap();
    let observer = rusqlite::Connection::open(&path).unwrap();
    observer.execute_batch("CREATE TRIGGER reject_unchanged BEFORE UPDATE OF position ON addons
        WHEN OLD.position = NEW.position BEGIN SELECT RAISE(FAIL, 'unchanged position'); END;").unwrap();
    db.set_addon_positions(&urls).unwrap();
    urls.swap(0, 2);
    db.set_addon_positions(&urls).unwrap();
    assert_eq!(db.addons().unwrap().into_iter().map(|(url, _)| url).collect::<Vec<_>>(), urls);
    assert!(!db.take_changed());
}

#[test]
fn addon_order_persists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let m = parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    let urls = |db: &Db| db.addons().unwrap().into_iter().map(|(u, _)| u).collect::<Vec<_>>();
    let u = |n: &str| format!("https://{n}.example/manifest.json");
    {
        let db = Db::open(&path).unwrap();
        for n in ["a", "b", "c"] {
            db.add_addon(&u(n), &m).unwrap();
        }
        assert_eq!(urls(&db), [u("a"), u("b"), u("c")], "install order");
        db.reorder_addons(&[u("c"), u("a"), u("b")]).unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(urls(&db), [u("c"), u("a"), u("b")]);
    db.add_addon(&u("d"), &m).unwrap();
    assert_eq!(urls(&db).last(), Some(&u("d")), "new addons go last");
    db.add_addon(&u("c"), &m).unwrap();
    assert_eq!(urls(&db)[0], u("c"), "reinstall keeps its place");
    drop(db);
    // A database from before the position column: rows keep install order and new ones go last.
    let old = dir.path().join("old.db");
    let conn = rusqlite::Connection::open(&old).unwrap();
    conn.execute_batch("CREATE TABLE addons (transport_url TEXT PRIMARY KEY, manifest TEXT NOT NULL, installed_at INTEGER NOT NULL DEFAULT (unixepoch()));").unwrap();
    let json = serde_json::to_string(&m).unwrap();
    for (n, at) in [("b", 2), ("a", 1)] {
        conn.execute("INSERT INTO addons VALUES (?1, ?2, ?3)", rusqlite::params![u(n), json, at]).unwrap();
    }
    drop(conn);
    let db = Db::open(&old).unwrap();
    db.add_addon(&u("c"), &m).unwrap();
    assert_eq!(urls(&db), [u("a"), u("b"), u("c")]);
}

#[test]
fn downloads_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let ep = Download { path: "/d/Show S1E2.mkv".into(), kind: "series".into(), meta_id: "tt2".into(), video_id: "tt2:1:2".into(), title: "Show S1E2".into() };
    let movie = Download { path: "/d/One.mp4".into(), kind: "movie".into(), meta_id: "tt1".into(), video_id: "tt1".into(), title: "One".into() };
    {
        let db = Db::open(&path).unwrap();
        db.add_download(&ep).unwrap();
        db.add_download(&movie).unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(db.downloads().unwrap(), [movie.clone(), ep.clone()], "newest first");
    assert_eq!((ep.key(), movie.key()), ("series:tt2:1:2".to_string(), "movie:tt1".to_string()));
    let prog = |key: String, source: &str| Progress { key, title: "t".into(), source: source.into(), position: 1.0, duration: 2.0, poster: None };
    db.save_progress(&prog(movie.key(), "/d/One.mp4")).unwrap();
    db.save_progress(&prog(ep.key(), "https://x/ep.mkv")).unwrap();
    let q = Download { path: "/d/Q.mkv".into(), ..movie.clone() };
    let h = vec![("Cookie".to_string(), "a=b".to_string())];
    db.queue_download(&q, "https://x/q.mkv", &h, "active").unwrap();
    assert_eq!(db.downloads().unwrap().len(), 2, "the queue is not in finished downloads");
    let want = QueuedDownload { d: q.clone(), source: "https://x/q.mkv".into(), headers: h, status: "active".into(), validator: "\"v1\"".into(), total: 99 };
    db.set_download_meta(&q, &want.validator, want.total).unwrap();
    assert_eq!(db.download_queue().unwrap(), [want], "with its validator");
    db.set_download_state(&q, "failed").unwrap();
    assert_eq!(db.download_queue().unwrap()[0].status, "failed");
    db.remove_download(&q).unwrap();
    assert!(db.download_queue().unwrap().is_empty());
    db.remove_download(&movie).unwrap();
    db.remove_download(&ep).unwrap();
    assert_eq!(db.downloads().unwrap(), []);
    assert_eq!(db.progress(&movie.key()).unwrap(), None, "resume point on the deleted file is dropped");
    assert!(db.progress(&ep.key()).unwrap().is_some(), "a streamed resume point is kept");
}

#[cfg(unix)]
#[test]
fn db_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.db");
    drop(Db::open(&path).unwrap());
    // A journal left world-readable by an older version is fixed on open.
    let wal = dir.path().join("a.db-wal");
    std::fs::write(&wal, b"").unwrap();
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o644)).unwrap();
    let _db = Db::open(&path).unwrap(); // kept open: SQLite deletes the WAL on the last close
    for f in [&path, &wal] {
        assert_eq!(std::fs::metadata(f).unwrap().permissions().mode() & 0o777, 0o600, "{}", f.display());
    }
}

#[test]
fn progress_keeps_milliseconds_across_import_and_backup() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    let mut p = Progress { key: stremflix_rs::key::item("movie", "tt1"), title: "One".into(),
        source: "https://x.example/v.mp4".into(), position: 10.0, duration: 90.0, poster: None };
    let early = "2025-01-01T00:00:00.100Z";
    let late = "2025-01-01T00:00:00.900Z";
    db.import_progress(&p, early).unwrap();
    let older = db.export_json().unwrap();
    p.position = 50.0;
    db.import_progress(&p, late).unwrap();
    assert_eq!(db.progress(&p.key).unwrap().as_ref(), Some(&p));

    let restored = Db::open(":memory:".as_ref()).unwrap();
    restored.import_json(&db.export_json().unwrap()).unwrap();
    restored.import_json(&older).unwrap();
    restored.import_progress(&Progress { position: 10.0, ..p.clone() }, early).unwrap();
    assert_eq!(restored.progress_times().unwrap(), [(p, late.to_string())]);
}

#[test]
fn export_import_round_trip_and_rejects() {
    let dir = tempfile::tempdir().unwrap();
    let a = Db::open(&dir.path().join("a.db")).unwrap();
    let manifest = parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    a.add_addon("https://x.example/manifest.json", &manifest).unwrap();
    a.add_saved_title(&SavedTitle { key: "movie:tt1".into(), title: "One".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None }).unwrap();
    a.save_progress(&Progress { key: "movie:tt1".into(), title: "One".into(), source: "https://x.example/v.mp4".into(), position: 5.0, duration: 9.0, poster: None }).unwrap();
    // Download resume points, the auth key and the external player command stay out of the file.
    a.add_download(&Download { path: "/d/two.mp4".into(), kind: "movie".into(), meta_id: "tt2".into(), video_id: "tt2".into(), title: "Two".into() }).unwrap();
    a.save_progress(&Progress { key: "movie:tt2".into(), title: "Two".into(), source: "/d/two.mp4".into(), position: 1.0, duration: 9.0, poster: None }).unwrap();
    a.save_progress(&Progress { key: "file:/d/three.mp4".into(), title: "Three".into(), source: "/d/three.mp4".into(), position: 1.0, duration: 9.0, poster: None }).unwrap();
    a.save_watched(&Watched { key: "movie:tt3".into(), title: "Three".into(), poster: None, episodes: 0 }, "2024-01-01T00:00:00Z").unwrap();
    a.set_watched("movie:tt4", true).unwrap();
    let local = stremflix_rs::key::file("/d/finished.mp4");
    a.set_watched(&local, true).unwrap();
    a.set_setting("hwdec", "0").unwrap();
    a.set_setting("stremio_auth", "SECRET").unwrap();
    a.set_setting("external_player", "rm -rf").unwrap();
    let json = a.export_json().unwrap();
    assert!(!json.contains("/d/finished.mp4"));
    assert!(a.watched_keys().unwrap().contains(&local));
    assert!(!json.contains("SECRET") && !json.contains("/d/two.mp4") && !json.contains("/d/three.mp4") && !json.contains("rm -rf"));

    let b = Db::open(&dir.path().join("b.db")).unwrap();
    b.import_json(&json).unwrap();
    assert_eq!(b.addons().unwrap(), a.addons().unwrap());
    assert_eq!(b.saved_titles().unwrap(), a.saved_titles().unwrap());
    assert_eq!(b.progress("movie:tt1").unwrap(), a.progress("movie:tt1").unwrap());
    assert_eq!(b.progress("movie:tt2").unwrap(), None);
    assert_eq!(b.watched(10).unwrap(), a.watched(10).unwrap());
    assert!(b.watched_keys().unwrap().contains("movie:tt4"));
    assert_eq!(b.setting("hwdec").unwrap().as_deref(), Some("0"));
    assert_eq!(b.setting("stremio_auth").unwrap(), None);
    // Newer local progress survives a re-import; existing data is kept.
    b.save_progress(&Progress { key: "movie:tt1".into(), title: "One".into(), source: "https://x.example/v.mp4".into(), position: 7.0, duration: 9.0, poster: None }).unwrap();
    b.import_json(&json).unwrap();
    assert_eq!(b.progress("movie:tt1").unwrap().unwrap().position, 7.0);

    let bad = |s: String| Db::open(&dir.path().join("c.db")).unwrap().import_json(&s).unwrap_err().to_string();
    assert!(bad(r#"{"format":"other","version":1}"#.into()).contains("not a stremflix-rs export"));
    assert!(bad(r#"{"format":"stremflix-rs-export","version":2}"#.into()).contains("version"));
    assert!(bad("x".repeat(17 << 20)).contains("16 MiB"));
    // A bad addon URL is dropped, not imported.
    let c = Db::open(&dir.path().join("d.db")).unwrap();
    let doc = json.replace("https://x.example/manifest.json", "file:///etc/manifest.json");
    c.import_json(&doc).unwrap();
    assert!(c.addons().unwrap().is_empty());
    // The size cap applies to files too.
    let big = dir.path().join("big.json");
    std::fs::write(&big, vec![b' '; (16 << 20) + 1]).unwrap();
    assert!(c.import_file(&big).unwrap_err().to_string().contains("16 MiB"));
}

#[test]
fn import_rejects_local_and_bad_magnet_progress() {
    let dir = tempfile::tempdir().unwrap();
    let row = |key: &str, source: &str| format!(r#"{{"key":"{key}","title":"T","source":"{source}","position":1,"duration":9,"updated_at":1}}"#);
    let hash = "a".repeat(40);
    let doc = format!(
        r#"{{"format":"stremflix-rs-export","version":1,"progress":[{},{},{},{}]}}"#,
        row("file:/etc/passwd", "/etc/passwd"),
        row("movie:tt5", "magnet:?xt=urn:btih:nothex"),
        row("movie:tt6", &format!("magnet:?xt=urn:btih:{hash}")),
        row("movie:tt7", "https://x.example/v.mp4"),
    );
    let db = Db::open(&dir.path().join("e.db")).unwrap();
    db.import_json(&doc).unwrap();
    assert_eq!(db.progress("file:/etc/passwd").unwrap(), None);
    assert_eq!(db.progress("movie:tt5").unwrap(), None);
    assert!(db.progress("movie:tt6").unwrap().is_some());
    assert!(db.progress("movie:tt7").unwrap().is_some());
}

#[test]
fn changed_and_cleared_shortcuts_are_exported() {
    let dir = tempfile::tempdir().unwrap();
    let a = Db::open(&dir.path().join("a.db")).unwrap();
    let ctrl_j = Some(Chord::new(egui::Key::J, egui::Modifiers::COMMAND));
    Shortcuts::default().change(&a, &[(Action::Mute, ctrl_j), (Action::Stats, None)]).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&a.export_json().unwrap()).unwrap();
    doc["settings"]["shortcut:no_such_action"] = "K".into();
    let b = Db::open(&dir.path().join("b.db")).unwrap();
    b.import_json(&doc.to_string()).unwrap();
    let keys = Shortcuts::load(&b).unwrap();
    assert_eq!((keys.key(Action::Mute), keys.key(Action::Stats)), (ctrl_j, None));
    assert!(!keys.is_custom(Action::Pause));
    assert_eq!(b.setting("shortcut:no_such_action").unwrap(), None);
}

#[test]
fn import_cleans_and_caps_titles() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("t.db")).unwrap();
    let long = "x".repeat(100_000);
    let doc = serde_json::json!({"format": "stremflix-rs-export", "version": 1,
        "saved": [{"key": "movie:tt1", "title": format!("a\u{202e}b\n{long}"), "kind": "movie", "poster": format!("https://p.example/{long}")}]});
    db.import_json(&doc.to_string()).unwrap();
    let t = &db.saved_titles().unwrap()[0];
    assert!(t.title.chars().count() <= 300 && !t.title.contains('\u{202e}'));
    assert_eq!(t.poster, None, "oversized poster URL is dropped");
}

#[test]
fn addons_stored_before_the_adult_flag_are_unrated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let old = r#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"],"catalogs":[],"behaviorHints":{"configurable":false,"configurationRequired":false}}"#;
    let m = stremflix_rs::addon::parse_manifest(old.as_bytes()).unwrap();
    db.add_addon("https://new.example/manifest.json", &m).unwrap();
    assert!(db.unrated_addons().unwrap().is_empty(), "a manifest saved now records the flag");
    drop(db);
    let conn = rusqlite::Connection::open(&path).unwrap();
    for (url, json) in [("https://old.example/manifest.json", old.to_string()), ("https://bare.example/manifest.json", old.replace(r#","behaviorHints":{"configurable":false,"configurationRequired":false}"#, ""))] {
        conn.execute("INSERT INTO addons (transport_url, manifest) VALUES (?1, ?2)", rusqlite::params![url, json]).unwrap();
    }
    drop(conn);
    let db = Db::open(&path).unwrap();
    let mut unrated = db.unrated_addons().unwrap();
    unrated.sort();
    assert_eq!(unrated, ["https://bare.example/manifest.json", "https://old.example/manifest.json"]);
    // Fetched again and saved, it is rated.
    db.add_addon("https://old.example/manifest.json", &m).unwrap();
    assert_eq!(db.unrated_addons().unwrap(), ["https://bare.example/manifest.json"]);
}

#[test]
fn moving_a_folder_preserves_its_subtree_and_rejects_cycles_and_name_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    let db = Db::open(&path).unwrap();
    let root = db.create_list("Root").unwrap();
    let branch = db.create_list("Weekend").unwrap();
    let movie = SavedTitle { key: "movie:tt1".into(), title: "One".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None };
    let child = db.create_folder(Some(branch), "Night", &[movie], true).unwrap();
    let conflict = db.create_folder(Some(root), "WEEKEND", &[], false).unwrap();
    assert!(db.move_folder(branch, Some(root)).is_err());
    db.delete_list(conflict).unwrap();
    db.move_folder(branch, Some(root)).unwrap();
    assert!(db.move_folder(root, Some(child)).is_err());
    assert!(db.move_folder(branch, Some(branch)).is_err());
    drop(db);
    let db = Db::open(&path).unwrap();
    let folders = db.lists().unwrap();
    assert!(folders.iter().any(|f| f.id == root && f.parent.is_none()));
    assert!(folders.iter().any(|f| f.id == branch && f.parent == Some(root)));
    assert!(folders.iter().any(|f| f.id == child && f.parent == Some(branch) && f.grouped && f.keys.contains("movie:tt1")));
    db.move_folder(branch, None).unwrap();
    assert!(db.lists().unwrap().iter().any(|f| f.id == branch && f.parent.is_none()));
}

#[test]
fn old_lists_become_root_folders_and_deletion_only_removes_the_subtree() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch("CREATE TABLE lists(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, created INTEGER);
        CREATE TABLE list_items(list_id INTEGER REFERENCES lists(id) ON DELETE CASCADE, title_key TEXT, added INTEGER);
        CREATE TABLE saved_titles(key TEXT PRIMARY KEY, title TEXT, kind TEXT, poster TEXT, saved_at INTEGER);
        INSERT INTO saved_titles VALUES ('movie:tt1','One','movie',NULL,1);
        INSERT INTO lists VALUES (42,'Weekend',1);
        INSERT INTO list_items VALUES (42,'movie:tt1',2);").unwrap();
    drop(old);
    let db = Db::open(&path).unwrap();
    let root = &db.lists().unwrap()[0];
    assert_eq!((root.id, root.parent, root.name.as_str()), (42, None, "Weekend"));
    assert!(root.keys.contains("movie:tt1"));
    let titles = db.saved_titles().unwrap();
    let child = db.create_folder(Some(42), "Weekend", &titles, false).unwrap();
    assert!(db.create_folder(Some(42), "WEEKEND", &[], false).is_err());
    let group = db.create_folder(Some(child), "Night", &titles, true).unwrap();
    db.rename_list(child, "Friday").unwrap();
    db.create_folder(Some(42), "Été", &[], false).unwrap();
    assert!(db.rename_list(child, "ÉTÉ").is_err());
    db.create_folder(Some(child), "Été", &[], false).unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    let folders = db.lists().unwrap();
    let nested = folders.iter().find(|f| f.id == group).unwrap();
    assert!(nested.grouped && nested.parent == Some(child) && nested.keys == root.keys);
    db.delete_list(child).unwrap();
    let remaining = db.lists().unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.contains(root) && remaining.iter().any(|f| f.name == "Été" && f.parent == Some(42)));
    assert_eq!(db.saved_titles().unwrap(), titles);
}
