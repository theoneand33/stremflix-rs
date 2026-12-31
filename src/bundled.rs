//! Addons the app comes with. A new profile starts with them; from then on they are ordinary addons.

use crate::addon::parse_manifest;
use crate::db::Db;
use anyhow::Result;

pub struct Bundled {
    pub url: &'static str,
    /// The addon's manifest as served, so it is there before the first network request.
    pub manifest: &'static str,
}

pub const ADDONS: &[Bundled] = &[Bundled { url: "https://v3-cinemeta.strem.io/manifest.json", manifest: include_str!("bundled/cinemeta.json") }];

/// Install `addons` in the database of a profile just created. Never in an older one: its addons are the user's choice.
pub fn install(db: &Db, addons: &[Bundled]) -> Result<()> {
    db.transaction(|| {
        for a in addons {
            db.import_addon(a.url, &parse_manifest(a.manifest.as_bytes())?)?;
            // Not the user's choice: signing in to an account must take the account's addon order, not this one.
            db.set_addon_time(a.url, 0)?;
        }
        Ok(())
    })
}
