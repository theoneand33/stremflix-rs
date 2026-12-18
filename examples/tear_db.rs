//! Line-oriented driver for tests/tear. Each trial gets a fresh SQLite connection.
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead};
use std::path::Path;
use stremflix_rs::{
    db::{Db, Progress},
    key,
};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Action {
    Watch,
    Unwatch,
    FinishFile(String),
    Export,
    Create(String),
    Import { at: String, position: f64 },
}

fn main() -> Result<()> {
    let db = Db::open(Path::new(":memory:"))?;
    let movie = key::item("movie", "tt1");
    for line in io::stdin().lock().lines() {
        let action: Action = serde_json::from_str(&line?)?;
        let reply = match action {
            Action::Watch | Action::Unwatch => {
                db.set_watched(&movie, matches!(action, Action::Watch))?;
                json!(db.watched_keys()?.contains(&movie))
            }
            Action::FinishFile(path) => {
                db.set_watched(&key::file(&path), true)?;
                Value::Null
            }
            Action::Export => serde_json::from_str(&db.export_json()?)?,
            Action::Create(name) => {
                let result = db.create_list(&name);
                let names: Vec<_> = db.lists()?.into_iter().map(|l| l.name).collect();
                // A duplicate can be rejected. Surface errors for a genuinely new name.
                if !names.iter().any(|other| unicase::eq(other, &name)) {
                    result?;
                }
                json!(names)
            }
            Action::Import { at, position } => {
                let progress = Progress {
                    key: movie.clone(),
                    title: "One".into(),
                    source: "https://x.example/movie".into(),
                    position,
                    duration: 120.0,
                    poster: None,
                };
                db.import_progress(&progress, &at)?;
                json!(db.progress(&movie)?.map(|p| p.position))
            }
        };
        println!("{reply}");
    }
    Ok(())
}
