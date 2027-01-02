use std::collections::HashMap;
use stremflix_rs::db::{Db, Progress, Watched};
use stremflix_rs::stremio_import::Import;
use stremflix_rs::addon::Video;
use stremflix_rs::stremio_import::{apply_watched, encode_bitfield, import, parse, read_storage, watched_episodes, watched_videos};

/// A Stremio 5 localStorage snapshot: 2 addons (1 invalid), a movie in progress, a watched series,
/// a watched movie, and an item with a `javascript:` poster.
fn storage() -> HashMap<String, String> {
    let manifest = r#"{"id":"a","version":"1","name":"Addon A","resources":["stream"],"types":["movie"]}"#;
    let profile = format!(
        r#"{{"addons":[{{"transportUrl":"https://a.example/manifest.json","manifest":{manifest}}},
                       {{"transportUrl":"file:///etc/manifest.json","manifest":{manifest}}}]}}"#
    );
    // 3 of 5 episodes watched: bits 0b10101 zlib-compressed, base64.
    let bits = {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[0b10101]).unwrap();
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, z.finish().unwrap())
    };
    let library = format!(
        r#"{{"items":{{
        "tt1":{{"_id":"tt1","name":"Movie One","type":"movie","poster":"https://p.example/1.jpg","_mtime":"2026-01-02T00:00:00.000Z",
               "state":{{"lastWatched":"2026-01-02T00:00:00.000Z","timeOffset":61500,"duration":120000,"timesWatched":0,"video_id":"tt1"}}}},
        "tt2":{{"_id":"tt2","name":"Show Two","type":"series","poster":"javascript:alert(1)","_mtime":"2026-01-03T00:00:00.000Z",
               "state":{{"lastWatched":"2026-01-03T00:00:00.000Z","timeOffset":30000,"duration":60000,"video_id":"tt2:1:3","watched":"tt2:1:1:5:{bits}"}}}},
        "tt3":{{"_id":"tt3","name":"Movie Three","type":"movie","_mtime":"2026-01-01T00:00:00.000Z",
               "state":{{"lastWatched":"2026-01-01T00:00:00.000Z","flaggedWatched":1}}}},
        "bad/id":{{"_id":"bad/id","name":"X","type":"movie","state":{{"flaggedWatched":1}}}}}}}}"#
    );
    let streams = r#"{"items":[[{"metaId":"tt1","videoId":"tt1"},{"stream":{"url":"https://s.example/1.mp4"}}],
                              [{"metaId":"tt2","videoId":"tt2:1:2"},{"stream":{"url":"https://s.example/wrong-episode.mp4"}}],
                              [{"metaId":"tt2","videoId":"tt2:1:3"},{"stream":{"infoHash":"0123456789abcdef0123456789abcdef01234567","fileIdx":2}}],
                              [{"metaId":"tt3","videoId":"tt3"},{"stream":{"url":"javascript:alert(1)"}}]]}"#;
    [("profile", profile), ("library_recent", library), ("streams", streams.to_string())]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

#[test]
fn duplicate_library_items_use_the_latest_instant() {
    let snapshot = |name: &str, at: &str| serde_json::json!({"items": {
        "tt1": {"_id": "tt1", "name": name, "type": "movie", "_mtime": at, "state": {}}
    }}).to_string();
    let base = "2026-01-01T00:00:00Z";
    for (original, recent, expected) in [
        (base, "2026-01-01T00:00:00.100Z", "Recent"),
        (base, "2026-01-01T01:00:00+02:00", "Original"),
        (base, "2025-12-31T19:00:00-05:00", "Recent"),
        (base, "invalid", "Original"),
        ("", base, "Recent"),
        ("", "", "Recent"),
    ] {
        let kv = HashMap::from([
            ("profile".into(), "{}".into()),
            ("library".into(), snapshot("Original", original)),
            ("library_recent".into(), snapshot("Recent", recent)),
        ]);
        assert_eq!(parse(&kv).unwrap().saved[0].0.title, expected, "{original} vs {recent}");
    }
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn bitfield_counts_watched_episodes() {
    assert_eq!(watched_episodes("tt0:not-base64"), 0);
    assert_eq!(watched_episodes("garbage"), 0);
    let s = storage();
    let lib = &s["library_recent"];
    let field = lib.split(r#""watched":""#).nth(1).unwrap().split('"').next().unwrap();
    assert_eq!(watched_episodes(field), 3);
}

#[test]
fn watched_count_stops_at_the_declared_bit_length() {
    let videos: Vec<Video> = (1..=17)
        .map(|i| serde_json::from_value(serde_json::json!({"id":format!("tt2:1:{i}")})).unwrap())
        .collect();
    let field = encode_bitfield(&videos, |v| v.id != "tt2:1:2").unwrap();
    let (_, payload) = field.rsplit_once(':').unwrap();
    for len in 0..=17 {
        let expected = len - u32::from(len >= 2);
        assert_eq!(watched_episodes(&format!("tt2:1:1:{len}:{payload}")), expected, "length {len}");
    }
}

#[test]
fn bitfield_maps_to_episode_ids() {
    let s = storage();
    let field = s["library_recent"].split(r#""watched":""#).nth(1).unwrap().split('"').next().unwrap().to_string();
    let ep = |id: &str, season, episode| Video { id: id.into(), title: None, season: Some(season), episode: Some(episode), released: None, thumbnail: None };
    let videos = [ep("tt2:1:3", 1, 3), ep("tt2:1:1", 1, 1), ep("tt2:1:2", 1, 2), ep("tt2:1:4", 1, 4), ep("tt2:1:5", 1, 5)];
    // Anchor `tt2:1:1` with length 5 puts it at bit 4, so the field is shifted by 4: only bit 4 (= 1x1) maps.
    assert_eq!(watched_videos(&field, &videos), ["tt2:1:1"]);
    // Anchored on the 5th video, the bits map one to one: 1x1, 1x3, 1x5.
    let field5 = field.replacen("tt2:1:1:", "tt2:1:5:", 1);
    assert_eq!(watched_videos(&field5, &videos), ["tt2:1:1", "tt2:1:3", "tt2:1:5"]);
    // Like stremio-core, a special (season 0) sorts after regular episodes, so it shifts nothing.
    let mut with_special = videos.to_vec();
    with_special.push(ep("tt2:0:1", 0, 1));
    assert_eq!(watched_videos(&field5, &with_special), ["tt2:1:1", "tt2:1:3", "tt2:1:5"]);
    // Anchored on the special as 6th video: no shift, so regular episodes keep their bits.
    let field_sp = field.replacen("tt2:1:1:5:", "tt2:0:1:6:", 1);
    assert_eq!(watched_videos(&field_sp, &with_special), ["tt2:1:1", "tt2:1:3", "tt2:1:5"]);
    assert!(watched_videos(&field.replacen("tt2:1:1:", "tt9:1:1:", 1), &videos).is_empty(), "unknown anchor");
    assert!(watched_videos("garbage", &videos).is_empty());
    // Written back: any set of episodes reads the same.
    for ids in [&["tt2:1:1", "tt2:1:3", "tt2:0:1"][..], &["tt2:1:2"], &[]] {
        let field = encode_bitfield(&with_special, |v| ids.contains(&v.id.as_str())).unwrap();
        assert_eq!((watched_videos(&field, &with_special), watched_episodes(&field)), (ids.iter().map(|i| i.to_string()).collect(), ids.len() as u32), "{field}");
    }
    assert_eq!(encode_bitfield(&videos, |v| v.id == "tt2:1:3").unwrap().rsplit_once(':').unwrap().0, "tt2:1:3:3", "anchored on the last watched");
}

#[test]
fn imports_keep_installed_addons_and_add_only_missing_urls() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    let mut imp = parse(&storage()).unwrap();
    let (url, manifest) = imp.addons[0].clone();
    db.add_addon(&url, &manifest).unwrap();
    imp.addons[0].1.name = "Replacement".into();
    let other = "https://other.example/manifest.json".to_string();
    imp.addons.push((other.clone(), manifest.clone()));
    imp.save(&db).unwrap();
    let installed = db.addons().unwrap();
    assert_eq!(installed.len(), 2);
    assert_eq!(installed[0].0, url);
    assert_eq!(installed[0].1.name, manifest.name);
    assert_eq!(installed[1].0, other);
}

#[test]
fn history_import_does_not_require_access_to_addons() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    // Make any accidental addon lookup fail.
    rusqlite::Connection::open(&path).unwrap().execute_batch("ALTER TABLE addons RENAME TO unavailable").unwrap();
    let mut imp = parse(&storage()).unwrap();
    imp.addons.clear();
    imp.save(&db).unwrap();
    assert_eq!(db.recent_progress(10).unwrap().len(), 2);
}

#[test]
fn repeated_watched_import_writes_only_changed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let observer = rusqlite::Connection::open(&path).unwrap();
    let version = || observer.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)).unwrap();
    let show = Watched { key: "series:tt2".into(), title: "Show".into(), poster: None, episodes: 2 };
    let mut imp = Import { watched: vec![(show, "2026-01-01T00:00:00Z".into())], ..Default::default() };
    imp.save(&db).unwrap();
    let initial = version();
    imp.save(&db).unwrap();
    assert_eq!(version(), initial);

    imp.watched[0].0.episodes = 3;
    imp.save(&db).unwrap();
    assert_eq!(db.watched(1).unwrap()[0].episodes, 3);
    imp.watched[0].0.poster = Some("https://example.org/poster.jpg".into());
    imp.save(&db).unwrap();
    assert_eq!(db.watched(1).unwrap()[0].poster, imp.watched[0].0.poster);
    imp.watched[0].0.poster = None;
    imp.save(&db).unwrap();
    assert!(db.watched(1).unwrap()[0].poster.is_none());
    imp.watched[0].0.title = "Renamed".into();
    imp.save(&db).unwrap();
    assert_eq!(db.watched(1).unwrap()[0].title, "Renamed");
    let before = db.watched_times().unwrap()["series:tt2"];
    imp.watched[0].1 = "2026-01-01T00:00:01Z".into();
    imp.save(&db).unwrap();
    assert_eq!(db.watched_times().unwrap()["series:tt2"], before + 1000);
}

#[test]
fn import_only_signals_sync_after_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let imp = parse(&storage()).unwrap();
    // Fail after the addon has been inserted.
    conn.execute_batch("CREATE TRIGGER reject_progress BEFORE INSERT ON progress
        BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
    assert!(imp.save(&db).is_err());
    assert!(db.addons().unwrap().is_empty());
    assert!(!db.take_changed());

    conn.execute_batch("DROP TRIGGER reject_progress").unwrap();
    imp.save(&db).unwrap();
    assert_eq!(db.addons().unwrap().len(), 1);
    assert!(db.take_changed());
}

#[test]
fn parses_and_saves_without_clobbering_newer_progress() {
    let mut imp = parse(&storage()).unwrap();
    assert_eq!(imp.addons.len(), 1, "file: transport URL is rejected");
    assert_eq!(imp.progress.len(), 2);
    imp.progress.sort_by(|a, b| a.0.key.cmp(&b.0.key));
    let ep = &imp.progress[1].0;
    assert_eq!((ep.key.as_str(), ep.source.as_str()), ("series:tt2:1:3", "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&so=2"));
    let p = &imp.progress[0].0;
    assert_eq!((p.key.as_str(), p.source.as_str(), p.position, p.duration), ("movie:tt1", "https://s.example/1.mp4", 61.5, 120.0));
    let mut w: Vec<_> = imp.watched.iter().map(|(w, _)| (w.key.as_str(), w.episodes, w.poster.is_some())).collect();
    w.sort();
    assert_eq!(w, [("movie:tt3", 0, false), ("series:tt2", 3, false)]);

    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    imp.save(&db).unwrap();
    imp.save(&db).unwrap(); // re-import is idempotent
    assert_eq!(db.addons().unwrap().len(), 1);
    let mut saved: Vec<_> = db.saved_titles().unwrap().into_iter().map(|t| t.key).collect();
    saved.sort();
    assert_eq!(saved, ["movie:tt1", "movie:tt3", "series:tt2"]);
    assert!(db.setting("bitfield:series:tt2").unwrap().is_some_and(|f| f.starts_with("tt2:1:1:5:")));
    assert_eq!(db.recent_progress(10).unwrap().len(), 2);
    // Newest watched first.
    assert_eq!(db.watched(10).unwrap().iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["series:tt2", "movie:tt3"]);
    // Local progress saved now is newer than the 2026-01-02 import and survives a re-import.
    db.save_progress(&stremflix_rs::db::Progress { position: 99.0, ..p.clone() }).unwrap();
    imp.save(&db).unwrap();
    assert_eq!(db.progress("movie:tt1").unwrap().unwrap().position, 99.0);
}

#[test]
fn imported_bitfield_becomes_local_marks_once_episodes_are_known() {
    let s = storage();
    let field = s["library_recent"].split(r#""watched":""#).nth(1).unwrap().split('"').next().unwrap().replacen("tt2:1:1:", "tt2:1:5:", 1);
    let ep = |id: &str, episode| Video { id: id.into(), title: None, season: Some(1), episode: Some(episode), released: None, thumbnail: None };
    let videos: Vec<Video> = (1..=5).map(|e| ep(&format!("tt2:1:{e}"), e)).collect();
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    let imp = Import { bitfields: vec![("series:tt2".into(), field)], ..Default::default() };
    imp.save(&db).unwrap();
    db.set_watched("series:tt2:1:3", false).unwrap();
    assert!(apply_watched(&db, "series", "tt2", &[ep("other", 1)]).unwrap().is_empty(), "unknown anchor keeps the field");
    assert_eq!(apply_watched(&db, "series", "tt2", &videos).unwrap(), ["series:tt2:1:1", "series:tt2:1:5"], "unwatched here stays unwatched");
    assert!(db.watched_keys().unwrap().contains("series:tt2:1:5"));
    assert!(apply_watched(&db, "series", "tt2", &videos).unwrap().is_empty(), "applied once");
}

#[test]
fn unwatched_episode_survives_bitfield() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    db.set_watched("series:tt2:1:1", false).unwrap();
    let keys = ["series:tt2:1:1".to_string(), "series:tt2:1:2".to_string()];
    assert_eq!(db.apply_watched_bitfield("series:tt2", &keys).unwrap(), ["series:tt2:1:2"]);
    assert!(!db.watched_keys().unwrap().contains("series:tt2:1:1"));

    // Unwatching an episode drops its imported series from Watch It Again, also across syncs.
    let imp = Import { watched: vec![(Watched { key: "series:tt2".into(), title: "Show".into(), poster: None, episodes: 2 }, "2026-01-01T00:00:00Z".into())], ..Default::default() };
    imp.save(&db).unwrap();
    db.set_watched("series:tt2:1:2", false).unwrap();
    assert!(db.watched(10).unwrap().is_empty());
    imp.save(&db).unwrap();
    assert!(db.watched(10).unwrap().is_empty(), "a sync doesn't bring back a series unwatched here");
    // Watching an episode again lets the next sync restore it; a similar-prefix series isn't affected.
    db.set_watched("series:tt22:1:1", true).unwrap();
    imp.save(&db).unwrap();
    assert!(db.watched(10).unwrap().is_empty());
    db.set_watched("series:tt2:1:2", true).unwrap();
    imp.save(&db).unwrap();
    assert_eq!(db.watched(10).unwrap().len(), 1);
}

#[test]
fn saved_title_import_skips_unchanged_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let (mut title, at) = parse(&storage()).unwrap().saved.remove(0);
    title.poster = None;
    db.import_saved_title(&title, &at).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_same BEFORE UPDATE ON saved_titles
        WHEN NEW.title = OLD.title AND NEW.poster IS OLD.poster BEGIN SELECT RAISE(FAIL, 'unchanged'); END;").unwrap();
    db.import_saved_title(&title, &at).unwrap();
    title.poster = Some("https://example.org/original.jpg".into());
    db.import_saved_title(&title, &at).unwrap();
    db.import_saved_title(&title, &at).unwrap();
    title.poster = None;
    db.import_saved_title(&title, &at).unwrap();
    title.title = "Renamed".into();
    db.import_saved_title(&title, &at).unwrap();
    let saved = db.saved_titles().unwrap();
    assert_eq!(saved[0].title, "Renamed");
    assert_eq!(saved[0].poster.as_deref(), Some("https://example.org/original.jpg"));
    title.poster = Some("https://example.org/new.jpg".into());
    db.import_saved_title(&title, &at).unwrap();
    assert_eq!(db.saved_titles().unwrap()[0].poster, title.poster);
}

#[test]
fn imported_saved_titles_keep_stremio_order() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    let t = |id: &str| stremflix_rs::db::SavedTitle { key: format!("movie:{id}"), title: id.into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None };
    let imp = Import { saved: vec![(t("old"), "2024-01-01T00:00:00Z".into()), (t("new"), "2025-01-01T00:00:00Z".into())], ..Default::default() };
    imp.save(&db).unwrap();
    assert_eq!(db.saved_titles().unwrap().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["new", "old"]);
}

#[test]
fn reads_webkit_sqlite_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("LocalStorage/localstorage.sqlite3");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL)").unwrap();
    for (k, v) in storage() {
        conn.execute("INSERT INTO ItemTable VALUES (?1, ?2)", rusqlite::params![k, utf16(&v)]).unwrap();
    }
    // Left open: uncheckpointed WAL data must be read too, like with a running Stremio.
    assert_eq!(read_storage(&path).unwrap(), storage());
    let (found, imp) = import(Some(dir.path())).unwrap();
    assert_eq!(found, path);
    assert_eq!(imp.progress.len(), 2);
    drop(conn);
}

#[test]
fn reads_chromium_leveldb_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Default/Local Storage/leveldb");
    {
        let mut db = rusty_leveldb::DB::open(&path, rusty_leveldb::Options::default()).unwrap();
        let key = |origin: &str, k: &str| [format!("_{origin}\0\x01{k}").into_bytes()].concat();
        db.put(&key("https://other.example", "profile"), b"\x01{}").unwrap(); // another origin is ignored
        db.put(b"VERSION", b"1").unwrap();
        for (k, v) in storage() {
            db.put(&key("https://web.stremio.com", &k), &[&[0u8][..], &utf16(&v)].concat()).unwrap();
        }
        db.flush().unwrap();
    }
    assert_eq!(read_storage(&path).unwrap(), storage());
    let (found, imp) = import(Some(dir.path())).unwrap();
    assert_eq!(found, path);
    assert_eq!(imp.watched.len(), 2);
}

#[test]
fn manual_path_named_like_a_cache_is_searched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("stremio-cache-backup");
    let path = root.join("localstorage.sqlite3");
    std::fs::create_dir_all(&root).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE ItemTable (key TEXT, value BLOB)").unwrap();
    for (k, v) in storage() {
        conn.execute("INSERT INTO ItemTable VALUES (?1, ?2)", rusqlite::params![k, utf16(&v)]).unwrap();
    }
    assert_eq!(import(Some(&root)).unwrap().0, path);
}

#[test]
fn missing_storage_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(import(Some(dir.path())).is_err());
}

#[test]
fn bogus_bitfield_length_is_rejected_not_looped() {
    let s = storage();
    let field = s["library_recent"].split(r#""watched":""#).nth(1).unwrap().split('"').next().unwrap().to_string();
    // Same bits, but a length no bit data could back: 10^14 loop iterations if it were trusted.
    let bogus = field.replacen(":5:", ":99999999999999:", 1);
    assert_ne!(bogus, field);
    assert_eq!(watched_episodes(&bogus), 0);
    assert!(watched_videos(&bogus, &[]).is_empty());
}

#[test]
fn removed_or_finished_progress_stays_gone_after_a_sync() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    let p = |key: &str| Progress { key: key.into(), title: "P".into(), source: "https://s.example/v".into(), position: 30.0, duration: 100.0, poster: None };
    let (old, new) = ("2020-01-01T00:00:00.000Z", "2999-01-01T00:00:00.000Z");
    db.import_progress(&p("movie:tt1"), old).unwrap();
    db.remove_progress("movie:tt1").unwrap();
    db.import_progress(&p("movie:tt1"), old).unwrap();
    assert!(db.progress("movie:tt1").unwrap().is_none(), "removed here: an older account copy doesn't return");
    db.import_progress(&p("movie:tt1"), new).unwrap();
    assert!(db.progress("movie:tt1").unwrap().is_some(), "watched on another device later: it returns");
    db.set_watched("movie:tt2", true).unwrap();
    db.import_progress(&p("movie:tt2"), old).unwrap();
    assert!(db.progress("movie:tt2").unwrap().is_none(), "finished here: an older account copy doesn't return");

    let removed = p("movie:tt3");
    db.mark_at(stremflix_rs::db::Mark::Unprogress, &removed.key, 1_577_836_800_123).unwrap();
    db.import_progress(&removed, "2020-01-01T00:00:00.123Z").unwrap();
    assert!(db.progress(&removed.key).unwrap().is_none(), "removal wins a timestamp tie");
    db.import_progress(&p("movie:tt4"), old).unwrap();
    assert!(db.progress("movie:tt4").unwrap().is_some(), "a different title has no removal");
    db.import_progress(&removed, "2020-01-01T00:00:00.124Z").unwrap();
    assert!(db.progress(&removed.key).unwrap().is_some());
}
