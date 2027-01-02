//! Local media library scanning.

use std::path::{Path, PathBuf};

pub const MEDIA_EXTS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "m4v", "ogv", "m2ts", "mpg", "mpeg", "vob",
    "mp3", "ogg", "flac", "wav", "m4a", "opus", "aac",
];

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryItem {
    pub path: PathBuf,
    pub title: String,
}

/// The canonical extension for a supported media type.
pub(crate) fn media_extension(ext: &str) -> Option<&'static str> {
    MEDIA_EXTS.iter().copied().find(|e| e.eq_ignore_ascii_case(ext))
}

/// Whether `path` has one of [`MEDIA_EXTS`], in any case.
pub fn is_media(path: &Path) -> bool {
    path.extension().and_then(|x| x.to_str()).and_then(media_extension).is_some()
}

#[derive(Debug, Default)]
pub struct LibraryScan {
    pub items: Vec<LibraryItem>,
    /// A failed path is unknown, so a rescan must preserve any earlier entries beneath it.
    pub skipped: std::collections::BTreeMap<PathBuf, String>,
}

/// Recursively find media files under `dir`, skipping hidden files/dirs. Sorted by path.
pub fn scan(dir: &Path) -> std::io::Result<LibraryScan> {
    if !dir.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("not a directory: {}", dir.display())));
    }
    let mut scan = LibraryScan::default();
    for entry in walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
    {
        let e = match entry {
            Ok(e) => e,
            Err(err) => {
                // Without a specific failed subtree there is no safe part of the index to replace.
                let Some(path) = err.path().filter(|p| *p != dir) else { return Err(err.into()) };
                // Match the text representation used for paths in SQLite.
                let path = path.to_string_lossy();
                let message = err.io_error().map_or_else(|| err.to_string(), |e| format!("{path}: {e}"));
                scan.skipped.insert(path.as_ref().into(), message);
                continue;
            }
        };
        if e.file_type().is_file() && is_media(e.path()) {
            scan.items.push(LibraryItem {
                title: e.path().file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                path: e.into_path(),
            });
        }
    }
    scan.items.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(scan)
}
