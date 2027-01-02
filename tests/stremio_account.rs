use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use stremflix_rs::addon::{AddonClient, MetaPreview, Video};
use stremflix_rs::db::{Db, Mark, Progress, SavedTitle};
use stremflix_rs::stremio_account::{Account, Upload, addon_collection, api_result, from_account, library_changes, merge_episodes};

fn ms(iso: &str) -> i64 {
    iso.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

#[test]
fn account_sync_imports_addons_library_and_saved_titles() {
    let addons = json!({"addons": [
        {"transportUrl": "https://a.example/manifest.json", "manifest": {"id": "a", "version": "1", "name": "A", "resources": ["stream"], "types": ["movie"]}},
        {"transportUrl": "file:///etc/manifest.json", "manifest": {"id": "b", "version": "1", "name": "B", "resources": [], "types": []}}]});
    let item = |id: &str, extra: serde_json::Value| {
        let mut v = json!({"_id": id, "name": format!("Title {id}"), "type": "movie", "_mtime": "2026-01-01T00:00:00.000Z", "state": {}});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    let library = json!([
        item("tt1", json!({})),
        item("tt2", json!({"removed": true, "state": {"flaggedWatched": 1}})),
        item("tt3", json!({"temp": true})),
        item("tt4", json!({"type": "other", "state": {"flaggedWatched": 1}})),
        item("bad/id", json!({}))]);
    let imp = from_account(&addons, &library).unwrap();
    assert_eq!(imp.addons.len(), 1, "file: transport URL is rejected");
    assert_eq!(imp.saved.iter().map(|(t, _)| t.key.as_str()).collect::<Vec<_>>(), ["movie:tt1"], "removed, temp, other and invalid items aren't saved");
    assert_eq!(imp.watched.iter().map(|(w, _)| w.key.as_str()).collect::<Vec<_>>(), ["movie:tt2"], "removed items keep their history");
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    imp.save(&db).unwrap();
    imp.save(&db).unwrap(); // a re-sync is idempotent
    assert_eq!(db.saved_titles().unwrap().len(), 1);
    assert_eq!(db.addons().unwrap().len(), 1);
    db.remove_saved_title("movie:tt1").unwrap();
    db.set_watched("movie:tt2", false).unwrap();
    imp.save(&db).unwrap();
    assert!(db.saved_titles().unwrap().is_empty(), "a title removed here stays removed after a re-sync");
    assert!(db.watched(10).unwrap().is_empty(), "a title unwatched here stays unwatched after a re-sync");
    // Added back here: later syncs update it again.
    db.add_saved_title(&imp.saved[0].0).unwrap();
    db.set_watched("movie:tt2", true).unwrap();
    imp.save(&db).unwrap();
    assert_eq!(db.saved_titles().unwrap().len(), 1);
    assert_eq!(db.watched(10).unwrap().len(), 1);
    // An addon removed here isn't reinstalled.
    db.remove_addon("https://a.example/manifest.json").unwrap();
    imp.save(&db).unwrap();
    assert!(db.addons().unwrap().is_empty());
    assert!(from_account(&json!({}), &library).is_err(), "unexpected addon shape");
    assert!(from_account(&addons, &json!({"items": []})).is_err(), "unexpected library shape");
    assert!(from_account(&addons, &json!([{"id": "tt1"}])).is_err(), "unexpected library item shape");
    assert!(from_account(&addons, &json!([])).is_ok(), "an empty library is fine");
}

#[test]
fn upload_reads_only_movie_marks_and_keeps_full_ids() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    let at = ms("2026-01-01T00:00:00.123Z");
    db.mark_at(Mark::Watched, "movie:provider:1", at).unwrap();
    db.mark_at(Mark::Unwatched, "movie:provider:2", at + 1).unwrap();
    db.mark_at(Mark::Watched, "series:tt1:1:1", at).unwrap();
    db.mark_at(Mark::Unwatched, "movies:other", at).unwrap();
    let up = Upload::read(&db).unwrap();
    assert_eq!(up.watched, [("movie:provider:1".into(), Some(at))].into());
    assert_eq!(up.unwatched, [("movie:provider:2".into(), Some(at + 1))].into());
}

#[test]
fn upload_builds_addon_collection_and_library_changes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("a.db")).unwrap();
    let m = |id: &str| stremflix_rs::addon::parse_manifest(format!(r#"{{"id":"{id}","version":"2","name":"N{id}","resources":["stream"],"types":["movie"]}}"#).as_bytes()).unwrap();
    db.add_addon("https://b.example/manifest.json", &m("b")).unwrap();
    db.add_addon("https://a.example/manifest.json", &m("a")).unwrap();
    let saved = |key: &str, kind: &str| SavedTitle { key: key.into(), title: format!("T {key}"), kind: kind.into(), poster: None, year: None, rating: None, last_watched: None };
    db.add_saved_title(&saved("movie:tt1", "movie")).unwrap();
    db.add_saved_title(&saved("series:tt2", "series")).unwrap();
    let prog = |key: &str| Progress { key: key.into(), title: "P".into(), source: "https://s.example/v".into(), position: 12.5, duration: 100.0, poster: None };
    for k in ["series:tt2:1:3", "movie:tt5", "series:tt9:1:1", "movie:tt6", "file:/x.mkv"] {
        db.save_progress(&prog(k)).unwrap();
    }
    db.set_watched("movie:tt1", true).unwrap();
    let up = Upload::read(&db).unwrap();

    let remote = json!({"lastModified": "2026-01-01T00:00:00.123456789Z", "addons": [
        {"transportUrl": "https://a.example/manifest.json", "transportName": "", "flags": {"official": true, "protected": true},
         "manifest": {"id": "a", "version": "1", "name": "A", "resources": ["stream"], "types": ["movie"], "logo": "https://l.example/a.png",
                      "description": "Official A", "catalogs": [{"type": "movie", "id": "top", "extra": [{"name": "genre", "options": ["x ", "y"]}]}], "behaviorHints": {"adult": true}}},
        {"transportUrl": "https://r.example/manifest.json", "manifest": {"id": "r"}, "flags": {"official": false, "protected": false}}]});
    let addons = addon_collection(&up, &remote).unwrap();
    let urls: Vec<_> = addons.iter().map(|a| a["transportUrl"].as_str().unwrap()).collect();
    assert_eq!(urls, ["https://b.example/manifest.json", "https://a.example/manifest.json", "https://r.example/manifest.json"], "local order, account-only addons kept last");
    assert_eq!(addons[0]["flags"], json!({"official": false, "protected": false}));
    assert_eq!(addons[0]["transportName"], "");
    assert_eq!((addons[1]["flags"]["protected"].as_bool(), addons[1]["manifest"]["version"].as_str()), (Some(true), Some("1")), "account flags and manifest kept");
    let am = &remote["addons"][0]["manifest"];
    assert_eq!((&addons[1]["manifest"]["catalogs"], &addons[1]["manifest"]["behaviorHints"]["adult"], &addons[1]["manifest"]["description"]), (&am["catalogs"], &am["behaviorHints"]["adult"], &am["description"]), "account manifest wins");
    assert_eq!((addons[1]["manifest"]["version"].as_str(), addons[0]["manifest"]["version"].as_str()), (Some("1"), Some("2")), "account version kept, local fills new addons");
    assert_eq!(addons[1]["manifest"]["logo"], "https://l.example/a.png", "fields not stored here are kept");
    assert_eq!(addons[2], remote["addons"][1]);
    assert!(addon_collection(&up, &json!({})).is_err());

    let item = |id: &str, kind: &str, extra: serde_json::Value| {
        let mut v = json!({"_id": id, "name": format!("R {id}"), "type": kind, "removed": false, "temp": false,
            "_mtime": "2026-01-01T00:00:00.000Z", "state": {"lastWatched": "2026-01-01T00:00:00.000Z", "timesWatched": 0, "flaggedWatched": 0}});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    let library = json!([
        item("tt2", "series", json!({"removed": true})),
        item("tt6", "movie", json!({"state": {"lastWatched": "2999-01-01T00:00:00.000Z"}})),
        item("tt7", "movie", json!({}))]);
    let changes = library_changes(&up, &library);
    let by_id = |id: &str| changes.iter().find(|c| c["_id"] == id).cloned();
    let ids: Vec<_> = changes.iter().map(|c| c["_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["tt1", "tt5", "tt2"], "changed items only: no account-only (tt7), older-than-account (tt6) or unknown series (tt9) items");
    let stamp = changes[0]["_mtime"].as_str().unwrap();
    assert!(stamp.ends_with('Z') && stamp.len() == 24, "{stamp}");
    assert!(changes.iter().all(|c| ms(c["_mtime"].as_str().unwrap()) > ms("2026-01-01T00:00:00Z")), "newer than the account's");
    let tt1 = by_id("tt1").unwrap();
    assert_eq!((tt1["removed"].as_bool(), tt1["state"]["flaggedWatched"].as_u64(), tt1["posterShape"].as_str()), (Some(false), Some(1), Some("poster")));
    let tt2 = by_id("tt2").unwrap();
    assert_eq!((tt2["removed"].as_bool(), tt2["name"].as_str()), (Some(false), Some("R tt2")), "saved here after the account removed it: back in the library, its fields kept");
    assert_eq!((tt2["state"]["video_id"].as_str(), tt2["state"]["timeOffset"].as_u64(), tt2["state"]["duration"].as_u64()), (Some("tt2:1:3"), Some(12500), Some(100000)));
    let tt5 = by_id("tt5").unwrap();
    assert_eq!((tt5["temp"].as_bool(), tt5["removed"].as_bool()), (Some(true), Some(true)), "progress-only movie is history, not library");

    // The account reads what was sent like any other library.
    let imp = from_account(&json!({"addons": addons}), &serde_json::Value::Array(changes)).unwrap();
    let mut keys: Vec<_> = imp.saved.iter().map(|(t, _)| t.key.as_str()).collect();
    keys.sort();
    assert_eq!(keys, ["movie:tt1", "series:tt2"]);
    assert_eq!(imp.addons.len(), 2, "manifest-less account addon is skipped on pull");
}

#[test]
fn api_errors_are_reported() {
    assert_eq!(api_result(br#"{"result":{"authKey":"k"}}"#).unwrap()["authKey"], "k");
    let e = api_result(br#"{"error":{"message":"Wrong passphrase","code":2}}"#).unwrap_err().to_string();
    assert!(e.contains("Wrong passphrase"), "{e}");
    assert!(api_result(br#"{"result":null}"#).is_err());
    assert!(api_result(b"<html>").is_err());
}

#[test]
fn duplicate_addon_urls_keep_the_winning_order_and_account_metadata() {
    let url = "https://both.example/manifest.json";
    let manifest = stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    let remote = json!({"lastModified":"2026-01-01T00:00:00Z","addons":[
        {"transportUrl":url,"transportName":"first"},
        {"transportUrl":"https://remote.example/manifest.json"},
        {"transportUrl":url,"transportName":"second"}
    ]});
    let mut up = Upload { addons: vec![(url.into(), manifest, 0)], ..Default::default() };
    let account_order = addon_collection(&up, &remote).unwrap();
    assert_eq!(json!(account_order), remote["addons"]);
    up.addons_ordered = i64::MAX;
    let local_order = addon_collection(&up, &remote).unwrap();
    assert_eq!(local_order, [remote["addons"][0].clone(), remote["addons"][1].clone()]);
}

/// On a first sync nothing tells a removal from a missing title, so nothing is deleted; older progress and saves lose.
#[test]
fn account_push_never_deletes_or_regresses() {
    let manifest: stremflix_rs::addon::Manifest =
        stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
    let remote_addons = json!({"lastModified": "2026-01-01T00:00:00Z", "addons": [
        {"transportUrl": "https://only-remote.example/manifest.json", "manifest": {"id": "r"}, "flags": {"official": true}},
        {"transportUrl": "https://both.example/manifest.json", "manifest": {"id": "kept"}, "flags": {"protected": true}}]});
    let addons = vec![("https://new.example/manifest.json".to_string(), manifest.clone(), 0), ("https://both.example/manifest.json".to_string(), manifest, 0)];
    let out = addon_collection(&Upload { addons, addons_ordered: i64::MAX, ..Default::default() }, &remote_addons).unwrap();
    let urls: Vec<_> = out.iter().map(|a| a["transportUrl"].as_str().unwrap()).collect();
    assert_eq!(urls, ["https://new.example/manifest.json", "https://both.example/manifest.json", "https://only-remote.example/manifest.json"], "local order, then account-only last");
    assert_eq!(out[1]["manifest"]["id"], "kept", "the account's manifest wins");
    assert_eq!(out[1]["flags"], json!({"protected": true}));

    let item = |id: &str, removed: bool, last: &str| {
        json!({"_id": id, "type": "movie", "name": id, "removed": removed, "temp": false, "_mtime": "2026-02-01T00:00:00.000Z",
               "state": {"lastWatched": last, "timeOffset": 1000, "duration": 9000, "flaggedWatched": 0, "timesWatched": 0}})
    };
    let remote = json!([item("tt1", false, "2026-02-01T00:00:00.000Z"), item("tt2", true, "2026-01-01T00:00:00.000Z"), item("tt9", false, "")]);
    let saved = |id: &str| SavedTitle { key: format!("movie:{id}"), title: id.into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None };
    let prog = |id: &str, pos: f64| Progress { key: format!("movie:{id}"), title: id.into(), source: "https://s.example/v.mp4".into(), position: pos, duration: 100.0, poster: None };
    let up = Upload {
        saved: vec![(saved("tt2"), ms("2026-01-15T00:00:00Z")), (saved("tt3"), ms("2026-01-15T00:00:00Z"))],
        // tt1: older than the account's lastWatched; tt3: new here and newer.
        progress: vec![(prog("tt1", 50.0), ms("2026-01-15T00:00:00Z")), (prog("tt3", 20.0), ms("2026-03-01T00:00:00Z"))],
        now: ms("2026-04-01T00:00:00Z"),
        ..Default::default()
    };
    let changes = library_changes(&up, &remote);
    let ids: Vec<_> = changes.iter().map(|c| c["_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["tt3"], "tt1 older progress, tt2 removed on the account, tt9 account-only: none sent");
    assert_eq!(changes[0]["state"]["timeOffset"], 20000);
    assert_eq!(changes[0]["_mtime"], "2026-03-01T00:00:00.000Z", "when it changed, not when it is sent");
}

/// What the fake account holds: its `addonCollectionGet` result, its library, and how many uploads it got.
struct Server {
    addons: Value,
    library: Vec<Value>,
    uploads: usize,
}

impl Server {
    fn item(&self, id: &str) -> &Value {
        self.library.iter().find(|it| it["_id"] == id).unwrap()
    }

    fn answer(&mut self, method: &str, mut body: Value) -> Value {
        assert_eq!(body["authKey"], "k");
        match method {
            "addonCollectionGet" => return self.addons.clone(),
            "datastoreGet" => return Value::from(self.library.clone()),
            "addonCollectionSet" => self.addons = json!({"addons": body["addons"].take(), "lastModified": jiff::Timestamp::now().to_string()}),
            "datastorePut" => {
                for it in body["changes"].as_array().unwrap() {
                    self.library.retain(|old| old["_id"] != it["_id"]);
                    self.library.push(it.clone());
                }
            }
            m => panic!("unexpected {m}"),
        }
        self.uploads += 1;
        json!({"success": true})
    }
}

/// An account served over loopback HTTP, starting with `addons`.
fn serve(addons: Value) -> (Account, Arc<Mutex<Server>>) {
    let state = Arc::new(Mutex::new(Server { addons: json!({"addons": addons, "lastModified": "2026-01-01T00:00:00Z"}), library: vec![], uploads: 0 }));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}/api/", listener.local_addr().unwrap());
    let shared = state.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut r = BufReader::new(conn.try_clone().unwrap());
            let (mut head, mut len) = (String::new(), 0);
            r.read_line(&mut head).unwrap();
            let method = head.split_whitespace().nth(1).unwrap().rsplit('/').next().unwrap().to_string();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let out = json!({"result": shared.lock().unwrap().answer(&method, serde_json::from_slice(&body).unwrap())}).to_string();
            write!(conn, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len()).unwrap();
        }
    });
    (Account { client: AddonClient::new(), api, auth_key: "k".into() }, state)
}

/// A client signed in to the account.
struct Device {
    db: Db,
    account: Account,
}

impl Device {
    fn new(account: &Account) -> Self {
        Device { db: Db::open(":memory:".as_ref()).unwrap(), account: account.clone() }
    }

    /// Sync, and whether the addon list and how many library items went up. Changes before and after differ in time.
    fn sync(&self) -> (bool, usize) {
        tick();
        let up = Upload::read(&self.db).unwrap();
        let synced = tokio::runtime::Runtime::new().unwrap().block_on(self.account.sync(&up)).unwrap();
        tick();
        synced.save(&self.db).unwrap();
        synced.sent
    }

    fn saved(&self) -> Vec<String> {
        self.db.saved_titles().unwrap().into_iter().map(|t| t.key).collect()
    }

    fn addons(&self) -> Vec<String> {
        self.db.addons().unwrap().into_iter().map(|(u, _)| u.split(['/', '.']).nth(2).unwrap().to_string()).collect()
    }

    fn watched(&self, key: &str) -> bool {
        self.db.watched_keys().unwrap().contains(key)
    }
}

/// Times are in ms, and equal ones aren't newer.
fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(3));
}

fn title(id: &str) -> SavedTitle {
    SavedTitle { key: format!("movie:{id}"), title: format!("T {id}"), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None }
}

fn progress(key: &str, source: &str, position: f64) -> Progress {
    Progress { key: key.into(), title: "P".into(), source: source.into(), position, duration: 1000.0, poster: None }
}

#[test]
fn importing_a_delayed_save_does_not_upload_it_again() {
    let saved = "2026-01-01T00:00:00.999Z";
    let up = Upload {
        saved: vec![(title("tt1"), ms(saved))],
        now: ms("2026-01-01T00:00:01.002Z"),
        ..Default::default()
    };
    let library = json!(library_changes(&up, &json!([])));
    let db = Db::open(":memory:".as_ref()).unwrap();
    from_account(&json!({"addons": []}), &library).unwrap().save(&db).unwrap();
    assert_eq!(db.saved_titles().unwrap()[0].key, "movie:tt1");
    assert!(library_changes(&Upload::read(&db).unwrap(), &library).is_empty());
    assert_eq!(library[0]["_ctime"], saved);
}

#[test]
fn library_titles_follow_the_newer_change_on_every_device() {
    let (account, server) = serve(json!([]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    a.db.add_saved_title(&title("tt1")).unwrap();
    assert!(a.db.take_changed(), "a change here asks for an upload");
    assert_eq!(a.sync(), (false, 1));
    b.sync();
    assert_eq!(b.saved(), ["movie:tt1"]);
    assert!(!a.db.take_changed() && !b.db.take_changed(), "what a sync brings doesn't");
    assert_eq!((a.sync(), b.sync()), ((false, 0), (false, 0)), "in sync: nothing goes up");

    b.db.remove_saved_title("movie:tt1").unwrap();
    assert_eq!(b.sync(), (false, 1));
    assert_eq!(server.lock().unwrap().item("tt1")["removed"], true, "flagged, not deleted");
    a.sync();
    assert!(a.saved().is_empty(), "removed on the other device");

    a.db.add_saved_title(&title("tt1")).unwrap();
    a.sync();
    b.sync();
    assert_eq!(b.saved(), ["movie:tt1"], "added again later than the removal");

    // Both changed it before syncing: the later change wins, whichever device syncs first.
    for first in [0, 1] {
        a.db.remove_saved_title("movie:tt1").unwrap();
        tick();
        b.db.remove_saved_title("movie:tt1").unwrap();
        b.db.add_saved_title(&title("tt1")).unwrap();
        for d in [[&a, &b, &a], [&b, &a, &b]][first] {
            d.sync();
        }
        assert_eq!((a.saved(), b.saved()), (vec!["movie:tt1".to_string()], vec!["movie:tt1".to_string()]), "device {first} first");
    }
}

#[test]
fn resume_points_and_watched_movies_follow_the_newer_change() {
    let (account, server) = serve(json!([]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    a.db.save_progress(&progress("movie:tt1", "https://s.example/a", 100.0)).unwrap();
    a.sync();
    b.sync();
    assert!(b.saved().is_empty(), "watching a title doesn't add it to the library");
    let p = b.db.progress("movie:tt1").unwrap().unwrap();
    assert_eq!((p.position, p.source.as_str()), (100.0, ""), "the account doesn't hold the stream");
    b.db.save_progress(&progress("movie:tt1", "https://s.example/b", 200.0)).unwrap();
    b.sync();
    a.sync();
    let p = a.db.progress("movie:tt1").unwrap().unwrap();
    assert_eq!((p.position, p.source.as_str()), (200.0, "https://s.example/a"), "newer position, this device's stream");

    // An older position never replaces a newer one, even when it syncs later.
    a.db.save_progress(&progress("movie:tt1", "https://s.example/a", 300.0)).unwrap();
    tick();
    b.db.save_progress(&progress("movie:tt1", "https://s.example/b", 250.0)).unwrap();
    b.sync();
    a.sync();
    assert_eq!(a.db.progress("movie:tt1").unwrap().unwrap().position, 250.0);

    b.db.set_watched("movie:tt1", true).unwrap();
    b.sync();
    a.sync();
    assert!(a.watched("movie:tt1") && a.db.progress("movie:tt1").unwrap().is_none(), "finished on the other device");
    a.db.set_watched("movie:tt1", false).unwrap();
    a.sync();
    b.sync();
    assert!(!b.watched("movie:tt1") && b.db.watched(10).unwrap().is_empty(), "unwatched on the other device");
    b.db.set_watched("movie:tt1", true).unwrap();
    b.sync();
    a.sync();
    assert!(a.watched("movie:tt1"), "watched again");

    // Removed from Continue Watching, not watched.
    a.db.save_progress(&progress("movie:tt2", "https://s.example/a", 10.0)).unwrap();
    a.sync();
    b.sync();
    b.db.remove_progress("movie:tt2").unwrap();
    b.sync();
    a.sync();
    assert!(a.db.progress("movie:tt2").unwrap().is_none() && !a.watched("movie:tt2"));
    assert_eq!(server.lock().unwrap().item("tt2")["state"]["timeOffset"], 0);
    assert_eq!((a.sync(), b.sync()), ((false, 0), (false, 0)));
}

#[test]
fn unwatching_a_movie_clears_its_watched_bits_on_other_devices() {
    let (account, server) = serve(json!([]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    let video: Video = serde_json::from_value(json!({"id":"tt1"})).unwrap();
    let field = stremflix_rs::stremio_import::encode_bitfield(&[video], |_| true).unwrap();
    server.lock().unwrap().library = vec![json!({
        "_id":"tt1", "type":"movie", "name":"Film", "_mtime":"2025-01-01T00:00:00Z",
        "state":{"watched":field,"lastWatched":"2025-01-01T00:00:00Z"}
    })];
    let key = stremflix_rs::key::item("movie", "tt1");
    a.sync();
    b.sync();
    assert!(a.watched(&key) && b.watched(&key));
    a.db.set_watched(&key, false).unwrap();
    a.sync();
    b.sync();
    assert!(!a.watched(&key) && !b.watched(&key));
    assert_eq!(a.sync(), (false, 0));
}

#[test]
fn undated_resume_points_use_the_import_time_for_conflicts() {
    let key = stremflix_rs::key::item("movie", "tt1");
    let date = "2025-01-01T00:00:00.000Z";
    let mut remote = json!([{"_id":"tt1","type":"movie","name":"Film","_mtime":date,"state":{"timeOffset":12000}}]);
    let play = |at| Upload { progress: vec![(progress(&key, "", 5.0), at)], ..Default::default() };
    let remove = |at| Upload { unprogress: [(key.clone(), Some(at))].into(), ..Default::default() };
    for at in [ms(date) - 1, ms(date)] {
        assert!(library_changes(&play(at), &remote).is_empty());
        assert!(library_changes(&remove(at), &remote).is_empty());
    }
    assert_eq!(library_changes(&play(ms(date) + 1), &remote)[0]["state"]["timeOffset"], 5000);
    let cleared = library_changes(&remove(ms(date) + 1), &remote);
    assert_eq!(cleared[0]["state"]["timeOffset"], 0);
    assert_eq!(cleared[0]["state"]["lastWatched"], date);
    remote[0]["state"]["timeOffset"] = 0.into();
    assert_eq!(library_changes(&play(ms(date) - 1), &remote).len(), 1);
}

#[test]
fn resume_removal_syncs_without_a_video_id() {
    let (account, server) = serve(json!([]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    let item = |id| json!({"_id":id,"type":"movie","name":"Film","_mtime":"2025-01-01T00:00:00Z",
        "state":{"lastWatched":"2025-01-01T00:00:00Z","timeOffset":12000,"duration":100000}});
    let mut second = item("tt2");
    second["state"]["video_id"] = Value::Null;
    server.lock().unwrap().library = vec![item("tt1"), second];
    a.sync();
    b.sync();
    for id in ["tt1", "tt2"] {
        let key = stremflix_rs::key::item("movie", id);
        assert!(b.db.progress(&key).unwrap().is_some());
        assert_eq!(a.db.remove_progress(&key).unwrap().len(), 1);
    }
    a.sync();
    b.sync();
    for id in ["tt1", "tt2"] {
        assert_eq!(server.lock().unwrap().item(id)["state"]["timeOffset"], 0);
        assert!(b.db.progress(&stremflix_rs::key::item("movie", id)).unwrap().is_none());
    }
}

#[test]
fn addons_are_added_removed_and_ordered_on_every_device() {
    let addon = |id: &str, protected: bool| {
        json!({"transportUrl": format!("https://{id}.example/manifest.json"), "transportName": "",
               "manifest": {"id": id, "version": "1", "name": id, "resources": ["stream"], "types": ["movie"], "extra": "kept"}, "flags": {"official": protected, "protected": protected}})
    };
    let url = |id: &str| format!("https://{id}.example/manifest.json");
    let (account, server) = serve(json!([addon("core", true), addon("x", false)]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    let manifest = |id: &str| stremflix_rs::addon::parse_manifest(addon(id, false)["manifest"].to_string().as_bytes()).unwrap();
    a.db.add_addon(&url("y"), &manifest("y")).unwrap();
    assert_eq!(a.sync(), (true, 0));
    b.sync();
    assert_eq!(b.addons(), a.addons());
    assert_eq!(b.addons().len(), 3);
    assert_eq!(server.lock().unwrap().addons["addons"].as_array().unwrap().iter().filter(|a| a["manifest"]["extra"] == "kept").count(), 2, "manifests stay as the account has them");

    b.db.reorder_addons(&[url("y"), url("x"), url("core")]).unwrap();
    b.sync();
    a.sync();
    assert_eq!(a.addons(), ["y", "x", "core"], "the newer order wins");

    // A removes one while B adds another: both apply, and neither comes back.
    a.db.remove_addon(&url("x")).unwrap();
    a.db.remove_addon(&url("core")).unwrap();
    b.db.add_addon(&url("z"), &manifest("z")).unwrap();
    b.sync();
    a.sync();
    b.sync();
    assert_eq!((a.addons(), b.addons()), (vec!["y".to_string(), "z".into()], vec!["y".to_string(), "core".into(), "z".into()]));
    assert_eq!(server.lock().unwrap().addons["addons"].as_array().unwrap().len(), 3, "the protected addon stays on the account, and hidden on A");
    assert_eq!((a.sync(), b.sync()), ((false, 0), (false, 0)));

    // Installed again elsewhere after the removal.
    b.db.add_addon(&url("x"), &manifest("x")).unwrap();
    b.sync();
    a.sync();
    assert!(a.addons().contains(&"x".to_string()));
}

#[test]
fn local_saves_do_not_replace_unreadable_account_items() {
    let at = ms("2026-01-01T00:00:00Z");
    let up = Upload { saved: ["tt1", "tt2", "tt3", "tt4"].map(|id| (title(id), at)).into(), ..Default::default() };
    let remote = json!([
        {"_id":"tt1","type":"movie","state":null},
        {"_id":"tt2","type":"movie","state":{"watched":false},"_mtime":"2025-01-01T00:00:00Z"},
        {"_id":"tt4","type":"movie","temp":true,"state":{"timesWatched":"1"},"_mtime":"2025-01-01T00:00:00Z"}
    ]);
    let changes = library_changes(&up, &remote);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["_id"], "tt3");
}

#[test]
fn unreadable_watched_bits_do_not_confirm_a_movie_unwatch() {
    use stremflix_rs::{key, stremio_import::encode_bitfield};
    let (account, server) = serve(json!([]));
    let device = Device::new(&account);
    let key = key::item("movie", "tt1");
    device.db.set_watched(&key, true).unwrap();
    let videos: Vec<Video> = serde_json::from_value(json!([{"id":"tt1"}])).unwrap();
    let empty = encode_bitfield(&videos, |_| false).unwrap();
    // Check the newer local mark before syncing also adds the movie to the local library.
    let up = Upload::read(&device.db).unwrap();
    let remote = |field: &str| json!([{"_id":"tt1","type":"movie","_mtime":"2020-01-01T00:00:00Z","state":{"watched":field}}]);
    assert!(library_changes(&up, &remote("bad")).is_empty());
    assert_eq!(library_changes(&up, &remote(&empty))[0]["state"]["flaggedWatched"], 1);

    let sync = |field: &str| {
        server.lock().unwrap().library = vec![json!({
            "_id":"tt1", "type":"movie", "name":"Film", "_mtime":"2999-01-01T00:00:00Z", "state":{"watched":field}
        })];
        assert_eq!(device.sync(), (false, 0));
    };
    for field in ["bad", "tt1:1:bad!", &empty.replace(":1:", ":0:"), empty.strip_prefix("tt1").unwrap()] {
        sync(field);
        assert!(device.watched(&key));
    }
    sync(&empty);
    assert!(!device.watched(&key));
}

#[test]
fn malformed_watch_counts_cannot_clear_a_local_movie_mark() {
    let (account, server) = serve(json!([]));
    let device = Device::new(&account);
    let key = stremflix_rs::key::item("movie", "tt1");
    device.db.set_watched(&key, true).unwrap();
    let sync = |state: Value| {
        server.lock().unwrap().library = vec![json!({
            "_id":"tt1", "type":"movie", "name":"Film", "_mtime":"2999-01-01T00:00:00Z", "state":state
        })];
        assert_eq!(device.sync(), (false, 0));
    };
    for state in [json!({"timesWatched":"1"}), json!({"flaggedWatched":"1"}), json!({"timesWatched":-1}), json!({"flaggedWatched":null})] {
        sync(state);
        assert!(device.watched(&key));
    }
    sync(json!({"timesWatched":0}));
    assert!(!device.watched(&key));
}

#[test]
fn unreadable_history_keeps_the_last_confirmed_library_membership() {
    let (account, server) = serve(json!([]));
    let device = Device::new(&account);
    let sync = |temp: bool, state: Value| {
        server.lock().unwrap().library = vec![json!({
            "_id":"tt1", "type":"movie", "name":"Film", "_mtime":"2025-01-01T00:00:00Z",
            "temp":temp, "state":state
        })];
        assert_eq!(device.sync(), (false, 0));
    };
    sync(false, json!({}));
    assert_eq!(device.saved().len(), 1);
    sync(true, Value::Null);
    assert_eq!(device.saved().len(), 1);
    sync(true, json!({}));
    assert!(device.saved().is_empty());
}

#[test]
fn malformed_account_state_does_not_clear_or_replace_episode_history() {
    use stremflix_rs::{key, settings, stremio_import::encode_bitfield};
    let (account, server) = serve(json!([]));
    let device = Device::new(&account);
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), name: "Show".into(), ..Default::default() };
    let videos: Vec<Video> = serde_json::from_value(json!([{"id":"tt2:1:1"}])).unwrap();
    let series = key::item(&show.kind, &show.id);
    let episode = key::item(&show.kind, &videos[0].id);
    let field = encode_bitfield(&videos, |_| true).unwrap();
    let sync = |state: Value| {
        server.lock().unwrap().library = vec![json!({
            "_id":"tt2", "type":"series", "name":"Show", "_mtime":"2025-01-01T00:00:00Z", "state":state
        })];
        assert_eq!(device.sync(), (false, 0));
        merge_episodes(&device.db, &show, &videos).unwrap();
    };
    sync(json!({"watched":field}));
    for state in [Value::Null, json!({"watched":42}), json!({"watched":[]})] {
        sync(state);
        assert!(device.watched(&episode));
        assert_eq!(settings::ACCOUNT_EPISODES.get_at(&device.db, &series).unwrap().as_ref(), Some(&field));
    }
    sync(json!({"watched":null}));
    assert!(!device.watched(&episode));
}

#[test]
fn unreadable_episode_fields_do_not_clear_watched_history() {
    use stremflix_rs::{key, settings, stremio_import::encode_bitfield};
    let db = Db::open(":memory:".as_ref()).unwrap();
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), ..Default::default() };
    let videos: Vec<Video> = serde_json::from_value(json!([{"id":"tt2:1:1"}])).unwrap();
    let series = key::item(&show.kind, &show.id);
    let episode = key::item(&show.kind, &videos[0].id);
    let merge = |field: String| {
        settings::ACCOUNT_EPISODES.set_at(&db, &series, &Some(field)).unwrap();
        merge_episodes(&db, &show, &videos).unwrap();
    };
    let full = encode_bitfield(&videos, |_| true).unwrap();
    let empty = encode_bitfield(&videos, |_| false).unwrap();
    merge(full.clone());
    let payload = empty.rsplit_once(':').unwrap().1;
    // The anchor maps to the second bit, but only the first (missing) episode is marked.
    let shifted = format!("tt2:1:1:2:{}", full.rsplit_once(':').unwrap().1);
    for bad in ["bad".into(), format!("unknown:1:{payload}"), format!("tt2:1:1:0:{payload}"), shifted] {
        merge(bad);
        assert!(db.watched_keys().unwrap().contains(&episode));
        assert_eq!(settings::EPISODES_BASE.get_at(&db, &series).unwrap().as_ref(), Some(&full));
    }
    merge(empty);
    assert!(!db.watched_keys().unwrap().contains(&episode));
}

#[test]
fn episode_merge_keeps_local_marks_for_mixed_video_ids() {
    use stremflix_rs::{key, settings, stremio_import::{encode_bitfield, watched_videos}};
    let db = Db::open(":memory:".as_ref()).unwrap();
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), ..Default::default() };
    let videos: Vec<Video> = serde_json::from_value(json!([
        {"id":"tt2:1:1","season":1,"episode":1},
        {"id":"opaque-a","season":1,"episode":2},
        {"id":"opaque-b","season":1,"episode":3}
    ])).unwrap();
    let series = key::item(&show.kind, &show.id);
    db.set_watched(&key::item(&show.kind, "opaque-a"), true).unwrap();
    db.set_watched(&key::item(&show.kind, "opaque-b"), false).unwrap();
    let remote = encode_bitfield(&videos, |v| v.id != "opaque-a");
    settings::ACCOUNT_EPISODES.set_at(&db, &series, &remote).unwrap();
    merge_episodes(&db, &show, &videos).unwrap();
    let upload = settings::EPISODES_UPLOAD.get_at(&db, &series).unwrap().unwrap();
    assert_eq!(watched_videos(&upload, &videos), ["tt2:1:1", "opaque-a"]);
}

#[test]
fn episode_merge_only_signals_a_committed_new_upload() {
    use stremflix_rs::{key, settings};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let db = Db::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), name: "Show".into(), ..Default::default() };
    let videos: Vec<Video> = serde_json::from_value(json!([{"id":"tt2:1:1"}])).unwrap();
    let series = key::item(&show.kind, &show.id);
    db.set_watched(&key::item(&show.kind, &videos[0].id), true).unwrap();
    assert!(db.take_changed());

    let upload_key = settings::EPISODES_UPLOAD.key_at(&series);
    conn.execute_batch(&format!("CREATE TRIGGER reject_upload BEFORE INSERT ON settings
        WHEN NEW.key = '{upload_key}' BEGIN SELECT RAISE(FAIL, 'full'); END;")).unwrap();
    let merge = || merge_episodes(&db, &show, &videos);
    assert!(merge().is_err());
    assert!(settings::HISTORY_TITLE.get_at(&db, &series).unwrap().is_none());
    assert!(!db.take_changed());

    conn.execute_batch("DROP TRIGGER reject_upload").unwrap();
    merge().unwrap();
    assert!(settings::EPISODES_UPLOAD.get_at(&db, &series).unwrap().is_some());
    assert!(db.take_changed());
    merge().unwrap();
    assert!(!db.take_changed());
}

#[test]
fn watched_episodes_merge_both_ways() {
    let (account, server) = serve(json!([]));
    let (a, b) = (Device::new(&account), Device::new(&account));
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), name: "Show".into(), ..Default::default() };
    let videos: Vec<Video> = (1..=9).map(|e| Video { id: format!("tt2:1:{e}"), title: None, season: Some(1), episode: Some(e), released: None, thumbnail: None }).collect();
    let ep = |e: u32| format!("series:tt2:1:{e}");
    let seen = |d: &Device| (1..=9).filter(|e| d.watched(&ep(*e))).collect::<Vec<u32>>();
    // The second device's addon lists the same episodes newest first.
    let reversed: Vec<_> = videos.iter().rev().cloned().collect();
    // Like the app: merged when the episode list is known and after each change or sync.
    let sync = |d: &Device, list: &[Video]| {
        merge_episodes(&d.db, &show, list).unwrap();
        d.sync();
        merge_episodes(&d.db, &show, list).unwrap();
    };
    a.db.set_watched_many(&[ep(1), ep(2)], true).unwrap();
    sync(&a, &videos);
    assert_eq!(server.lock().unwrap().item("tt2")["name"], "Show", "a series not in the library is added as history");
    sync(&b, &reversed);
    assert_eq!(seen(&b), [1, 2]);
    assert!(b.saved().is_empty());

    // Changed on both before either syncs: every change is kept. The second to sync merges first, then uploads.
    a.db.set_watched(&ep(1), false).unwrap();
    b.db.set_watched(&ep(9), true).unwrap();
    for (d, list) in [(&a, &videos), (&b, &reversed), (&b, &reversed), (&a, &videos)] {
        sync(d, list);
    }
    assert_eq!((seen(&a), seen(&b)), (vec![2, 9], vec![2, 9]));
    let uploads = server.lock().unwrap().uploads;
    sync(&a, &videos);
    sync(&b, &reversed);
    assert_eq!(server.lock().unwrap().uploads, uploads, "in sync: nothing goes up");

    // An episode list that doesn't have the account's anchor changes nothing.
    merge_episodes(&a.db, &show, &videos[..1]).unwrap();
    assert_eq!(seen(&a), [2, 9]);

    // Nor does one in another order reach the account: other devices would read its marks as other episodes.
    let mut swapped = videos.clone();
    (swapped[1].episode, swapped[6].episode) = (swapped[6].episode, swapped[1].episode);
    let before = server.lock().unwrap().item("tt2").clone();
    merge_episodes(&a.db, &show, &swapped).unwrap();
    a.sync();
    assert_eq!((server.lock().unwrap().item("tt2"), seen(&a)), (&before, vec![2, 9]));

    // Nor does one without an episode that is marked here.
    a.db.set_watched(&ep(3), true).unwrap();
    // Also not one that was already waiting to be sent.
    merge_episodes(&a.db, &show, &videos).unwrap();
    merge_episodes(&a.db, &show, &videos[3..]).unwrap();
    a.sync();
    assert_eq!((server.lock().unwrap().item("tt2"), a.watched(&ep(3))), (&before, true));
    a.db.set_watched(&ep(3), false).unwrap();

    // Its progress belongs to the same item, and shows the series' name elsewhere.
    a.db.save_progress(&progress(&ep(3), "https://s.example/3", 60.0)).unwrap();
    sync(&a, &videos);
    sync(&b, &reversed);
    assert_eq!(b.db.progress(&ep(3)).unwrap().unwrap().title, "Show S1E3");
    assert_eq!(server.lock().unwrap().library.len(), 1);
}

#[test]
fn signing_in_deletes_nothing_on_the_account() {
    let (account, server) = serve(json!([{"transportUrl": "https://x.example/manifest.json", "flags": {},
        "manifest": {"id": "x", "version": "1", "name": "x", "resources": ["stream"], "types": ["movie"]}}]));
    let a = Device::new(&account);
    a.db.add_saved_title(&title("tt1")).unwrap();
    a.sync();
    // Signed out, changed, and signed in again.
    a.db.remove_saved_title("movie:tt1").unwrap();
    a.db.remove_addon("https://x.example/manifest.json").unwrap();
    a.db.start_account().unwrap();
    assert_eq!(a.db.marks(Mark::Unsaved).unwrap().get("movie:tt1"), Some(&None));
    for _ in 0..2 {
        assert_eq!(a.sync(), (false, 0));
        assert!(a.saved().is_empty() && a.addons().is_empty(), "still removed here");
    }
    let server = server.lock().unwrap();
    assert_eq!((server.item("tt1")["removed"].as_bool(), server.addons["addons"].as_array().unwrap().len()), (Some(false), 1));
}

#[test]
fn a_change_made_while_a_sync_runs_is_kept_and_goes_up_next() {
    let (account, server) = serve(json!([]));
    let a = Device::new(&account);
    a.db.add_saved_title(&title("tt1")).unwrap();
    let up = Upload::read(&a.db).unwrap();
    let synced = tokio::runtime::Runtime::new().unwrap().block_on(account.sync(&up)).unwrap();
    tick();
    a.db.remove_saved_title("movie:tt1").unwrap();
    a.db.save_progress(&progress("movie:tt3", "https://s.example/3", 5.0)).unwrap();
    synced.save(&a.db).unwrap();
    assert!(a.saved().is_empty() && a.db.progress("movie:tt3").unwrap().is_some());
    assert_eq!(a.sync(), (false, 2));
    assert_eq!(server.lock().unwrap().item("tt1")["removed"], true);
}

/// What Stremio does on another device: change one item and stamp it.
fn elsewhere(server: &Mutex<Server>, id: &str, f: impl Fn(&mut Value)) {
    tick();
    let mut s = server.lock().unwrap();
    let it = s.library.iter_mut().find(|it| it["_id"] == id).unwrap();
    f(it);
    it["_mtime"] = jiff::Timestamp::now().to_string().into();
}

#[test]
fn a_title_removed_elsewhere_and_played_again_stays_removed() {
    let (account, server) = serve(json!([]));
    let a = Device::new(&account);
    a.db.add_saved_title(&title("tt1")).unwrap();
    a.sync();
    let play = |it: &mut Value, temp: bool| {
        (it["removed"], it["temp"]) = (true.into(), temp.into());
        (it["state"]["timeOffset"], it["state"]["duration"], it["state"]["video_id"]) = (50_000.into(), 100_000.into(), "tt1".into());
        it["state"]["lastWatched"] = jiff::Timestamp::now().to_string().into();
    };
    elsewhere(&server, "tt1", |it| play(it, false));
    let b = Device::new(&account);
    b.sync();
    assert!(b.db.progress("movie:tt1").unwrap().is_none(), "removed titles aren't in Continue Watching");
    elsewhere(&server, "tt1", |it| play(it, true));
    assert_eq!(a.sync(), (false, 0));
    assert!(a.saved().is_empty());
    assert_eq!(a.db.progress("movie:tt1").unwrap().unwrap().position, 50.0, "played since");

    // Removed, then played here: Stremio lists it as history.
    elsewhere(&server, "tt1", |it| it["temp"] = false.into());
    tick();
    a.db.save_progress(&progress("movie:tt1", "https://s.example/a", 60.0)).unwrap();
    a.sync();
    let s = server.lock().unwrap();
    assert_eq!((&s.item("tt1")["removed"], &s.item("tt1")["temp"]), (&json!(true), &json!(true)));
}

#[test]
fn marks_the_account_never_gets_are_kept() {
    let (account, server) = serve(json!([]));
    let a = Device::new(&account);
    a.db.add_saved_title(&SavedTitle { key: "anime:k1".into(), kind: "anime".into(), ..title("k1") }).unwrap();
    a.db.set_watched("anime:k1", true).unwrap();
    a.sync();
    elsewhere(&server, "k1", |_| {});
    a.sync();
    assert!(a.watched("anime:k1"));
}

#[test]
fn an_item_without_a_valid_time_is_uploaded_with_a_real_one() {
    let (account, server) = serve(json!([]));
    let a = Device::new(&account);
    a.db.add_saved_title(&title("tt1")).unwrap();
    a.sync();
    server.lock().unwrap().library[0]["_mtime"] = Value::Null;
    a.db.save_progress(&progress("movie:tt1", "https://s.example/a", 60.0)).unwrap();
    a.sync();
    assert!(ms(server.lock().unwrap().item("tt1")["_mtime"].as_str().unwrap()) > ms("2026-01-01T00:00:00Z"));
}

#[test]
fn an_episode_unmarked_while_its_upload_runs_stays_unmarked() {
    let (account, server) = serve(json!([]));
    let a = Device::new(&account);
    let show = MetaPreview { id: "tt2".into(), kind: "series".into(), name: "Show".into(), ..Default::default() };
    let videos: Vec<Video> = (1..=3).map(|e| Video { id: format!("tt2:1:{e}"), title: None, season: Some(1), episode: Some(e), released: None, thumbnail: None }).collect();
    let mark = |e: u32, on| {
        a.db.set_watched(&format!("series:tt2:1:{e}"), on).unwrap();
        merge_episodes(&a.db, &show, &videos).unwrap();
    };
    mark(1, true);
    a.sync();
    mark(2, true);
    let up = Upload::read(&a.db).unwrap();
    let synced = tokio::runtime::Runtime::new().unwrap().block_on(account.sync(&up)).unwrap();
    mark(2, false);
    synced.save(&a.db).unwrap();
    merge_episodes(&a.db, &show, &videos).unwrap();
    assert!(a.watched("series:tt2:1:1") && !a.watched("series:tt2:1:2"));
    a.sync();
    let b = Device::new(&account);
    b.sync();
    merge_episodes(&b.db, &show, &videos).unwrap();
    assert!(b.watched("series:tt2:1:1") && !b.watched("series:tt2:1:2"));
    assert_eq!(server.lock().unwrap().library.len(), 1);
}

#[test]
fn a_restored_backup_is_not_undone_by_the_account() {
    let (account, _server) = serve(json!([]));
    let a = Device::new(&account);
    stremflix_rs::settings::STREMIO_AUTH.set(&a.db, &Some("k".into())).unwrap();
    a.db.add_saved_title(&title("tt1")).unwrap();
    let backup = a.db.export_json().unwrap();
    a.sync();
    a.db.remove_saved_title("movie:tt1").unwrap();
    a.sync();
    a.db.import_json(&backup).unwrap();
    a.sync();
    a.sync();
    assert_eq!(a.saved(), ["movie:tt1"]);
}

#[test]
fn syncing_twice_keeps_the_account_order_of_an_addon_hidden_here() {
    let addon = |id: &str| json!({"transportUrl": format!("https://{id}.example/manifest.json"), "flags": {},
        "manifest": {"id": id, "version": "1", "name": id, "resources": ["stream"], "types": ["movie"]}});
    let (account, server) = serve(json!([addon("x"), addon("y"), addon("z")]));
    let a = Device::new(&account);
    a.db.remove_addon("https://x.example/manifest.json").unwrap();
    a.db.start_account().unwrap();
    assert_eq!((a.sync(), a.sync()), ((false, 0), (false, 0)));
    assert_eq!(a.addons(), ["y", "z"]);

    // Removed elsewhere right after this device's download: newer than the install here.
    let up = Upload::read(&a.db).unwrap();
    let b = Device::new(&account);
    let synced = tokio::runtime::Runtime::new().unwrap().block_on(account.sync(&up)).unwrap();
    let first = tokio::runtime::Runtime::new().unwrap().block_on(account.sync(&Upload::read(&b.db).unwrap())).unwrap();
    server.lock().unwrap().addons = json!({"addons": [addon("x"), addon("y")], "lastModified": jiff::Timestamp::now().to_string()});
    tick();
    synced.save(&a.db).unwrap();
    first.save(&b.db).unwrap();
    a.sync();
    b.sync();
    assert_eq!((a.addons(), b.addons()), (vec!["y".to_string()], vec!["x".to_string(), "y".into()]));
}
