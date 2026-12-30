//! Downloaded posters and backdrops on disk, so one dropped from memory (or shown at the last launch) comes back without the network.
//! Best effort: any I/O error reads as a miss.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// An image is fetched again after this long: some servers draw current ratings into their posters.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Default size limit of the folder.
pub const MAX_BYTES: u64 = 200 << 20;

#[derive(Clone)]
pub struct ImageCache {
    dir: PathBuf,
    /// Size the folder is brought back under by [`prune`](Self::prune).
    max: u64,
    /// Bytes stored since the last prune.
    written: Arc<AtomicU64>,
}

impl ImageCache {
    pub fn new(dir: PathBuf, max: u64) -> Self {
        Self { dir, max, written: Arc::default() }
    }

    fn path(&self, url: &str) -> PathBuf {
        let mut h = DefaultHasher::new();
        url.hash(&mut h);
        self.dir.join(format!("{:016x}", h.finish()))
    }

    /// The image last stored for `url`, unless it is too old. Blocking.
    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        let path = self.path(url);
        if !fresh(&path) {
            return None;
        }
        let mut file = std::fs::read(path).ok()?;
        // The URL comes first, so two that share a hash never show each other's image.
        let head = url.len() + 1;
        if file.get(..head)?.strip_suffix(b"\n")? != url.as_bytes() {
            return None;
        }
        file.drain(..head);
        Some(file)
    }

    /// Store `body` as `url`'s image, pruning after every eighth of the limit written. Blocking.
    pub fn put(&self, url: &str, body: &[u8]) {
        let path = self.path(url);
        // Renamed into place: a reader, or a crash, never sees half a file.
        let tmp = path.with_extension(format!("{:?}.part", std::thread::current().id()));
        let write = || {
            let mut dir = std::fs::DirBuilder::new();
            // Owner-only, like the database: it shows what was browsed.
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
            dir.recursive(true).create(&self.dir)?;
            {
                let mut file = std::fs::File::create(&tmp)?;
                writeln!(file, "{url}")?;
                file.write_all(body)?;
            }
            std::fs::rename(&tmp, &path)
        };
        let bytes = (url.len() + 1 + body.len()) as u64; // URL, newline and image
        if write().is_err() {
            let _ = std::fs::remove_file(&tmp);
        } else if self.written.fetch_add(bytes, Ordering::Relaxed) + bytes > self.max / 8 {
            self.prune();
        }
    }

    /// Delete expired images, then the oldest until the rest fit the limit. Blocking.
    pub fn prune(&self) {
        self.written.store(0, Ordering::Relaxed);
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok().filter(|m| m.is_file())?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        // A clock rollback makes future entries stale too. Evict them before any usable image.
        let now = SystemTime::now();
        files.sort_unstable_by_key(|(modified, _, _)| (*modified <= now, *modified));
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        for (_, len, path) in files {
            if total <= self.max && fresh(&path) {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

fn fresh(path: &Path) -> bool {
    // A time in the future (the clock was set back) counts as old.
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < MAX_AGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(max: u64) -> (tempfile::TempDir, ImageCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = ImageCache::new(dir.path().join("images"), max);
        (dir, cache)
    }

    fn age(c: &ImageCache, url: &str, by: Duration) {
        std::fs::File::options().write(true).open(c.path(url)).unwrap().set_modified(SystemTime::now() - by).unwrap();
    }

    #[test]
    fn returns_what_was_stored_until_it_expires() {
        let (_d, c) = cache(1000);
        assert_eq!(c.get("https://a.example/1"), None);
        c.put("https://a.example/1", b"one\ntwo");
        c.put("https://a.example/2", b"");
        assert_eq!(c.get("https://a.example/1").as_deref(), Some(&b"one\ntwo"[..]));
        assert_eq!(c.get("https://a.example/2").as_deref(), Some(&b""[..]));
        c.put("https://a.example/1", b"new");
        assert_eq!(c.get("https://a.example/1").as_deref(), Some(&b"new"[..]));
        age(&c, "https://a.example/1", MAX_AGE);
        assert_eq!(c.get("https://a.example/1"), None);
    }

    #[test]
    fn a_file_of_another_url_is_a_miss() {
        let (_d, c) = cache(1000);
        c.put("https://a.example/1", b"one");
        // As if both hashed alike.
        std::fs::rename(c.path("https://a.example/1"), c.path("https://a.example/2")).unwrap();
        assert_eq!(c.get("https://a.example/2"), None);
        std::fs::write(c.path("https://a.example/3"), b"").unwrap();
        assert_eq!(c.get("https://a.example/3"), None);
    }

    #[test]
    fn prune_drops_expired_then_oldest() {
        let (_d, c) = cache(1000);
        c.prune(); // no folder yet
        for (i, u) in ["u1", "u2", "u3", "u4"].into_iter().enumerate() {
            c.put(u, &[0; 97]); // 100 bytes with the URL line
            age(&c, u, Duration::from_secs(1000 - 100 * i as u64));
        }
        age(&c, "u1", MAX_AGE);
        c.prune();
        assert_eq!(["u1", "u2", "u3", "u4"].map(|u| c.path(u).exists()), [false, true, true, true]);
        ImageCache { max: 200, ..c.clone() }.prune();
        assert_eq!(["u2", "u3", "u4"].map(|u| c.path(u).exists()), [false, true, true]);
    }

    #[test]
    fn prune_discards_future_images_before_fresh_ones() {
        let (_dir, c) = cache(1000);
        c.put("now", b"one");
        c.put("later", b"two");
        std::fs::File::options().write(true).open(c.path("later")).unwrap().set_modified(SystemTime::now() + MAX_AGE).unwrap();
        ImageCache { max: 10, ..c.clone() }.prune();
        assert_eq!(c.get("now").as_deref(), Some(&b"one"[..]));
        assert!(!c.path("later").exists());
    }

    #[test]
    fn storing_keeps_the_folder_near_its_limit() {
        for url_len in [3, 98] {
            let (_d, c) = cache(1000);
            for i in 0..50 {
                let url = format!("{i:0url_len$}");
                c.put(&url, &vec![0; 99 - url_len]); // 100 bytes with the URL line
            }
            let left = std::fs::read_dir(&c.dir).unwrap().count();
            assert!((8..=12).contains(&left), "{left} of 50 files left with {url_len}-byte URLs");
        }
    }
}
