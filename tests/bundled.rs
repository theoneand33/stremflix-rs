//! Addons a new profile comes with.

use stremflix_rs::bundled::{ADDONS, install};
use stremflix_rs::db::Db;

#[test]
fn cinemeta_installs_offline_and_is_not_an_account_change() {
    let db = Db::open(":memory:".as_ref()).unwrap();
    assert!(!std::path::Path::new(":memory:").exists(), "SQLite's name for a database without a file");
    install(&db, ADDONS).unwrap();
    let addons = db.addons().unwrap();
    assert_eq!(addons.len(), 1);
    let (url, m) = &addons[0];
    assert_eq!((url.as_str(), m.name.as_str()), ("https://v3-cinemeta.strem.io/manifest.json", "Cinemeta"));
    assert!(m.has_resource("catalog") && m.has_resource("meta") && m.catalogs.iter().any(|c| c.searchable()));
    assert!(db.unrated_addons().unwrap().is_empty(), "shown in a child-safe profile");
    assert!(!db.take_changed(), "not a change to upload to an account");
    assert_eq!(db.addon_times().unwrap()[url], 0, "an account's addon order is newer");
}
