//! Automatic episode downloads: series the user turned on keep their next aired episodes on disk, and the watched ones
//! are deleted if Settings says so.
//!
//! A file is deleted only when all of this holds ([`App::deletable`]): this feature downloaded it, the episode was
//! finished or marked by itself in this app [`WAIT`] ago, it is still marked watched, and nothing plays it. Marks that
//! come in bulk (a season, a series, the Stremio account, an import) move the downloads on but never delete a file.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::*;
use stremflix_rs::play_queue::What;
use stremflix_rs::settings::AutoSeries;

/// How long a watched episode's file stays, in seconds: time to unmark it or to watch the end again.
const WAIT: i64 = 24 * 3600;
/// How often files are checked for deletion while one waits for it.
const TICK: Duration = Duration::from_secs(60);
/// Choices for the number of episodes kept ready.
const KEEP: [usize; 5] = [1, 2, 3, 5, 10];

/// What a stream lookup depends on: an episode is not looked up again before one of these changes or the next regular check.
#[derive(Clone, PartialEq)]
pub(crate) struct Ask {
    binge: Option<String>,
    addons: Vec<String>,
}

/// What to download for an episode.
#[derive(Debug, PartialEq)]
pub(crate) enum Found {
    Stream(Box<Stream>),
    /// Several streams and nothing that says which.
    Choose,
    Nothing,
}

/// The reply to a stream lookup.
pub(crate) struct Answer {
    /// Series key and the episode.
    series: String,
    video: Video,
    ask: Ask,
    found: Found,
}

pub(crate) struct AutoDownloads {
    /// Series turned on, by key.
    series: BTreeMap<String, AutoSeries>,
    /// Their episodes in watch order, once an addon listed them.
    episodes: HashMap<String, Vec<Video>>,
    /// Episodes looked up, by key, and whether the user has to choose their stream.
    asked: HashMap<String, (Ask, bool)>,
    /// Series the user was told to choose a stream for, until one is downloaded again.
    told: HashSet<String>,
    /// Files this feature downloads or downloaded, and when their episode was watched here (unix seconds).
    files: HashMap<PathBuf, Option<i64>>,
    pub(crate) delete_watched: bool,
    /// Something the wanted episodes or their streams depend on changed.
    pub(crate) changed: bool,
    /// Time to look everything up again and to retry failed downloads: at startup and with the new-episode check.
    pub(crate) recheck: bool,
    ticked: Option<Instant>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl AutoDownloads {
    pub(crate) fn load(db: &Db) -> anyhow::Result<Self> {
        Ok(Self {
            series: settings::AUTO_DOWNLOAD.all(db)?.into_iter().filter_map(|(k, s)| Some((k, s?))).collect(),
            episodes: HashMap::new(),
            asked: HashMap::new(),
            told: HashSet::new(),
            files: seen_files(db)?,
            delete_watched: settings::DELETE_WATCHED.get(db)?,
            changed: false,
            recheck: true,
            ticked: None,
            // Like the new-episode check: a long list doesn't flood the addons.
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
        })
    }

    /// The series turned on, to look their episodes up.
    pub(crate) fn series(&self) -> impl Iterator<Item = MetaPreview> {
        self.series.iter().filter_map(|(k, s)| preview(k, s))
    }
}

fn seen_files(db: &Db) -> anyhow::Result<HashMap<PathBuf, Option<i64>>> {
    Ok(db.auto_downloads()?.into_iter().map(|(path, a)| (path, a.watched_at)).collect())
}

fn preview(series: &str, s: &AutoSeries) -> Option<MetaPreview> {
    let (kind, id) = key::split(series)?;
    Some(MetaPreview { id: id.into(), kind: kind.into(), name: s.name.clone(), ..Default::default() })
}

fn series_key(d: &Download) -> String {
    key::item(&d.kind, &d.meta_id)
}

fn unix_secs() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// The stream to download without asking: of the series' binge group, else the only one there is. One that can only be
/// played still makes it a choice.
fn choose(streams: Vec<Stream>, binge: Option<&str>) -> Found {
    let only = only_source(&streams).is_some();
    let mut files = streams.into_iter().filter(|s| download_request(s).is_some()).peekable();
    if files.peek().is_none() {
        return Found::Nothing;
    }
    // Two groups can share a URL but require different request headers.
    files.find(|s| only || binge.is_some_and(|g| s.hints.binge_group.as_deref() == Some(g))).map_or(Found::Choose, |s| Found::Stream(Box::new(s)))
}

/// Whether playing the item `key` from `source` uses the file of `d`. The episode played from elsewhere counts too: the
/// viewer may still turn to the file.
fn plays(d: &Download, key: &str, source: &str) -> bool {
    d.key() == key || Path::new(source) == d.path
}

impl App {
    /// Keep the wanted episodes queued and delete the watched ones. Cheap when nothing changed.
    pub(crate) fn auto_downloads(&mut self, ctx: &egui::Context) {
        if self.auto.delete_watched && self.auto.files.values().any(Option::is_some) {
            if self.auto.ticked.is_none_or(|t| t.elapsed() >= TICK) {
                self.auto.ticked = Some(Instant::now());
                self.delete_due(unix_secs());
            }
            ctx.request_repaint_after(TICK);
        }
        if std::mem::take(&mut self.auto.recheck) {
            self.auto.asked.clear();
            self.auto.changed = true;
            let step = self.queue.start_auto(&self.db);
            self.apply_downloads(ctx, step);
        }
        if std::mem::take(&mut self.auto.changed) {
            for series in self.auto.series.keys().cloned().collect::<Vec<_>>() {
                self.fill_queue(ctx, &series);
            }
        }
    }

    /// The episodes of `series` to have on disk.
    fn wanted_episodes(&self, series: &str) -> Vec<Video> {
        let (Some(s), Some(videos), Some((kind, _))) = (self.auto.series.get(series), self.auto.episodes.get(series), key::split(series)) else { return vec![] };
        let watched = |v: &Video| self.watched_keys.contains(&key::item(kind, &v.id));
        episodes_ahead(videos, s.keep, &date_string(unix_days()), watched, |v| s.skip.contains(&v.id)).into_iter().cloned().collect()
    }

    /// Whether `episode` is downloaded or queued. One that failed and may be tried again needs its streams looked up.
    fn have(&self, episode: &str) -> bool {
        self.downloads.iter().chain(self.queue.jobs().iter().filter(|j| !j.can_retry()).map(|j| &j.d)).any(|d| d.key() == episode)
    }

    /// How many of the wanted episodes to get. Unwatched ones downloaded before whose ids the addon no longer lists count
    /// too, or new ids at every check would go on filling the disk.
    fn room(&self, series: &str) -> usize {
        let (Some(s), Some(videos)) = (self.auto.series.get(series), self.auto.episodes.get(series)) else { return 0 };
        let files = self.downloads.iter().filter(|d| self.auto.files.contains_key(&d.path));
        let kept = files.chain(self.queue.jobs().iter().filter(|j| j.is_auto() && j.state != State::Failed).map(|j| &j.d));
        let gone = kept.filter(|d| series_key(d) == series && !self.watched_keys.contains(&d.key()) && !videos.iter().any(|v| v.id == d.video_id)).count();
        s.keep.saturating_sub(gone)
    }

    fn ask(&self, series: &str, kind: &str, video: &str) -> Ask {
        Ask { binge: settings::BINGE_GROUP.get_at(&self.db, series).ok().flatten(), addons: self.addons_for("stream", kind, video) }
    }

    /// Look up streams for the wanted episodes that are missing, and drop unfinished ones no longer wanted.
    fn fill_queue(&mut self, ctx: &egui::Context, series: &str) {
        let Some((kind, _)) = key::split(series) else { return };
        let want = self.wanted_episodes(series);
        self.drop_auto_jobs(ctx, series, |j, videos| {
            // A full disk holds the queue until the user acts. Unknown IDs may belong to another addon.
            j.state != State::DiskFull
                && !want.iter().any(|v| v.id == j.d.video_id)
                && videos.iter().any(|v| v.id == j.d.video_id)
        });
        for v in want.into_iter().take(self.room(series)) {
            let episode = key::item(kind, &v.id);
            let ask = self.ask(series, kind, &v.id);
            if self.have(&episode) || self.auto.asked.get(&episode).is_some_and(|(a, _)| *a == ask) {
                continue;
            }
            self.auto.asked.insert(episode.clone(), (ask.clone(), false));
            let (fetch, engine, slots) = (self.fetch_streams(kind, &v.id), self.engine(), self.auto.slots.clone());
            let series = series.to_string();
            self.spawn(ctx, async move {
                let _slot = slots.acquire_owned().await?;
                let found = async {
                    let found = choose(fetch.await?.0, ask.binge.as_deref());
                    // A pack that doesn't say which file is the episode is a choice too.
                    if let Found::Stream(s) = &found
                        && let Some(src) = s.source().filter(|s| parse_magnet_hash(s).is_some() && !torrent::magnet_chooses_file(s))
                        && !engine.await?.media_choices(&src).await?.is_empty()
                    {
                        return Ok(Found::Choose);
                    }
                    anyhow::Ok(found)
                };
                // Looked up again at the next check; an addon that is down is no reason for an error on screen.
                let found = found.await.unwrap_or_else(|e| {
                    stremflix_rs::elog!("automatic download of {episode}: {e:#}");
                    Found::Nothing
                });
                Ok(Msg::AutoDownload(Box::new(Answer { series, video: v, ask, found })))
            });
        }
    }

    pub(crate) fn auto_answer(&mut self, ctx: &egui::Context, a: Answer) {
        let Some(meta) = self.auto.series.get(&a.series).and_then(|s| preview(&a.series, s)) else { return };
        let (episode, title) = title_key(&meta, Some(&a.video));
        if self.have(&episode) || !self.wanted_episodes(&a.series).iter().take(self.room(&a.series)).any(|v| v.id == a.video.id) {
            // Looked up again if it is wanted after all.
            self.auto.asked.remove(&episode);
            return;
        }
        // Another stream was picked, or the addons changed (a profile was locked), while this was looked up.
        if self.ask(&a.series, &meta.kind, &a.video.id) != a.ask {
            self.auto.changed = true;
            return;
        }
        match a.found {
            Found::Stream(s) => {
                let Some((source, headers, hint)) = download_request(&s) else { return };
                let failed = self.queue.jobs().iter().position(|j| j.can_retry() && j.d.key() == episode);
                let step = match failed {
                    Some(i) => self.queue.retry(&self.db, i, source, headers),
                    None => self.queue.add_auto(&self.db, download_of(&episode, title, Some(&meta)), source, headers, hint.as_deref()),
                };
                self.apply_downloads(ctx, step);
                self.reload_auto_files();
                self.auto.told.remove(&a.series);
            }
            Found::Choose => {
                self.auto.asked.insert(episode, (a.ask, true));
                if self.auto.told.insert(a.series) {
                    self.notice = Some(trf!("{series}: pick a stream to download the next episodes.", series = meta.name));
                }
            }
            Found::Nothing => {}
        }
    }

    /// Take over the episode list of a series that is turned on.
    pub(crate) fn auto_episodes(&mut self, meta: &MetaPreview, videos: &[Video]) {
        let series = key::item(&meta.kind, &meta.id);
        if self.auto.series.contains_key(&series) && !videos.is_empty() {
            self.auto.episodes.insert(series, videos.to_vec());
            self.auto.changed = true;
        }
    }

    /// Keep `keep` episodes of the open series ready, or none. Turning it off drops its unfinished downloads.
    pub(crate) fn set_auto(&mut self, ctx: &egui::Context, meta: &MetaPreview, keep: Option<usize>) {
        if self.locked() {
            return;
        }
        let series = key::item(&meta.kind, &meta.id);
        let skip = self.auto.series.get(&series).map(|s| s.skip.clone()).unwrap_or_default();
        let set = keep.map(|keep| AutoSeries { name: meta.name.clone(), keep, skip });
        if !self.save_auto(&series, set) {
            return;
        }
        self.auto.asked.clear();
        if keep.is_some() {
            self.auto_episodes(meta, &self.episodes.clone());
        } else {
            self.auto.episodes.remove(&series);
            self.drop_auto_jobs(ctx, &series, |_, _| true);
        }
    }

    fn save_auto(&mut self, series: &str, set: Option<AutoSeries>) -> bool {
        let saved = match &set {
            Some(_) => settings::AUTO_DOWNLOAD.set_at(&self.db, series, &set),
            None => settings::AUTO_DOWNLOAD.clear_at(&self.db, series),
        };
        if let Err(e) = saved {
            report(&mut self.error, format!("saving automatic downloads: {e:#}"));
            return false;
        }
        match set {
            Some(s) => _ = self.auto.series.insert(series.into(), s),
            None => _ = self.auto.series.remove(series),
        }
        true
    }

    /// The user removed the download `d`: it must not come back by itself.
    pub(crate) fn skip_episode(&mut self, d: &Download) {
        let series = series_key(d);
        if let Some(mut s) = self.auto.series.get(&series).cloned()
            && !s.skip.contains(&d.video_id)
        {
            s.skip.push(d.video_id.clone());
            self.save_auto(&series, Some(s));
            self.auto.changed = true;
        }
    }

    /// Drop unfinished automatic downloads selected against the series' current episode list.
    fn drop_auto_jobs(&mut self, ctx: &egui::Context, series: &str, which: impl Fn(&download::Job, &[Video]) -> bool) {
        while let Some(i) = self.queue.jobs().iter().position(|j| {
            j.is_auto() && series_key(&j.d) == series && which(j, self.auto.episodes.get(series).map_or(&[], Vec::as_slice))
        }) {
            // Looked up again if it is wanted once more.
            self.auto.asked.remove(&self.queue.jobs()[i].d.key());
            let step = self.queue.remove(&self.db, i);
            self.apply_downloads(ctx, step);
        }
    }

    /// The finished download of the item with progress key `key`, if its file is still there.
    pub(crate) fn local_file(&self, key: &str) -> Option<String> {
        self.downloads.iter().find(|d| d.key() == key && d.path.is_file()).map(|d| d.path.to_string_lossy().into_owned())
    }

    /// What resumes `p`: its download, else the stream it was played from, if any.
    pub(crate) fn resume_source(&self, p: &Progress) -> Option<String> {
        // Progress can name the very download that local_file just rejected.
        self.local_file(&p.key).or_else(|| {
            (!p.source.is_empty() && !self.downloads.iter().any(|d| d.path == Path::new(&p.source) && d.key() == p.key))
                .then(|| p.source.clone())
        })
    }

    // ---------- Deleting watched episodes ----------

    pub(crate) fn reload_auto_files(&mut self) {
        match seen_files(&self.db) {
            Ok(files) => self.auto.files = files,
            Err(e) => report(&mut self.error, format!("reading automatic downloads: {e:#}")),
        }
    }

    fn set_watched_at(&mut self, path: &Path, at: Option<i64>) {
        if let Err(e) = self.db.set_auto_watched(path, at) {
            report(&mut self.error, format!("saving automatic downloads: {e:#}"));
        }
        // Without a saved time the file stays, so a failure to save can only keep it.
        self.auto.files.insert(path.into(), at);
    }

    fn auto_paths(&self, which: impl Fn(&Download, Option<i64>) -> bool) -> Vec<PathBuf> {
        self.downloads.iter().filter(|d| self.auto.files.get(&d.path).is_some_and(|at| which(d, *at))).map(|d| d.path.clone()).collect()
    }

    /// The user finished the episode `key`, or marked it alone: the wait before its file is deleted starts, or starts
    /// again. Runs every second at the end of an episode, so the time is only saved once a minute.
    pub(crate) fn watched_here(&mut self, key: &str) {
        if !self.watched_keys.contains(key) {
            return;
        }
        let now = unix_secs();
        for path in self.auto_paths(|d, at| at.is_none_or(|at| now - at >= 60) && d.key() == key) {
            self.set_watched_at(&path, Some(now));
        }
    }

    /// Re-read the watched marks after they may have changed. An episode that lost its mark is no longer waiting to be
    /// deleted, even if a sync marks it again.
    pub(crate) fn reload_watched_keys(&mut self) {
        let keys = match self.db.watched_keys() {
            Ok(keys) if keys != self.watched_keys => keys,
            Ok(_) => return,
            Err(e) => return report(&mut self.error, format!("reading watched marks: {e:#}")),
        };
        self.watched_keys = keys;
        self.auto.changed = true;
        for path in self.auto_paths(|d, at| at.is_some() && !self.watched_keys.contains(&d.key())) {
            self.set_watched_at(&path, None);
        }
    }

    /// `source` is being opened: if it waits to be deleted, it stays until it is finished again. This also covers a
    /// file that is still on its way to the player.
    pub(crate) fn keep_file(&mut self, source: &str) {
        let path = Path::new(source);
        if self.auto.files.get(path).is_some_and(Option::is_some) {
            self.set_watched_at(path, None);
        }
    }

    /// Turn deleting on or off. Episodes watched before it was turned on wait again, so the switch deletes nothing at once.
    pub(crate) fn set_delete_watched(&mut self, on: bool) {
        let saved = self.db.transaction(|| {
            settings::DELETE_WATCHED.set(&self.db, &on)?;
            if on { self.db.restart_auto_watched(unix_secs()) } else { Ok(()) }
        });
        match saved {
            Ok(()) => self.auto.delete_watched = on,
            Err(e) => report(&mut self.error, format!("saving automatic downloads: {e:#}")),
        }
        self.reload_auto_files();
    }

    /// Whether the file of `d` may be deleted at `now` (unix seconds).
    fn deletable(&self, d: &Download, now: i64) -> bool {
        // Not in `files`: a manual download. No time: not watched here, only marked by a sync or with its season.
        let Some(Some(watched_at)) = self.auto.files.get(&d.path) else { return false };
        let k = d.key();
        // The player keeps its file while casting. The handover is the episode it goes on to.
        let playing = self.player.as_ref().map(|p| (p.key.as_str(), p.source.as_str()));
        let next = self.handover.as_ref().map(|h| (h.key.as_str(), ""));
        let queued = self.play_queue.items().iter().map(|i| (i.key.as_str(), if let What::File { path } = &i.what { path } else { "" }));
        let in_use = playing.into_iter().chain(next).chain(queued).any(|(key, source)| plays(d, key, source));
        // Started again, here or on another device. An unreadable position counts as one.
        let resumes = || self.db.progress(&k).map_or(true, |p| p.is_some_and(|p| p.position > 0.0));
        now - watched_at >= WAIT && self.watched_keys.contains(&k) && !in_use && !resumes() && self.is_own_file(&d.path)
    }

    /// A file in the downloads folder itself, not a link put there, and not in a folder the user added to the library.
    fn is_own_file(&self, path: &Path) -> bool {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.into());
        path.parent() == Some(self.queue.dir()) && !path.is_symlink() && !self.library_folders.iter().any(|f| real(path).starts_with(real(Path::new(f))))
    }

    fn delete_due(&mut self, now: i64) {
        self.reload_auto_files();
        for d in self.downloads.iter().filter(|d| self.deletable(d, now)).cloned().collect::<Vec<_>>() {
            // Not tried again: the error would come back every minute.
            if !self.delete_download(&d) {
                self.set_watched_at(&d.path, None);
            }
        }
    }

    /// Delete a finished download's file and row; `false` (with the error shown) when that failed.
    pub(crate) fn delete_download(&mut self, d: &Download) -> bool {
        let gone = std::fs::remove_file(&d.path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
        match gone.map_err(anyhow::Error::from).and_then(|()| self.db.remove_download(d)) {
            Ok(()) => {
                self.downloads.retain(|x| x.path != d.path);
                self.auto.files.remove(&d.path);
                self.auto.asked.remove(&d.key());
                self.reload_history();
                true
            }
            Err(e) => {
                report(&mut self.error, format!("delete {}: {e:#}", d.path.display()));
                false
            }
        }
    }

    /// When the file of `d` will be deleted, for its row in the Library.
    pub(crate) fn deletion_note(&self, d: &Download) -> Option<String> {
        let at = (*self.auto.files.get(&d.path)?)?;
        let hours = ((at + WAIT - unix_secs()).max(0) + 3599) / 3600;
        self.auto.delete_watched.then(|| trf!("Watched, deleted in {n} h", n = hours))
    }

    // ---------- Page ----------

    /// The control on a series' page. `Some(keep)` when the user changed it, for [`App::set_auto`].
    pub(crate) fn ui_auto(&self, ui: &mut egui::Ui, meta: &MetaPreview) -> Option<Option<usize>> {
        // Like the settings, which a child-safe profile hides.
        if self.locked() {
            return None;
        }
        let series = key::item(&meta.kind, &meta.id);
        let set = self.auto.series.get(&series);
        let mut change = None;
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            let r = chip(ui, tr("Download next episodes"), set.is_some(), egui::Role::CheckBox).on_hover_text(tr("Downloads the next aired episodes of this series and goes on as you watch"));
            if r.clicked() {
                change = Some(if set.is_some() { None } else { Some(KEEP[2]) });
            }
            let Some(s) = set else { return };
            field_label(ui, tr("Episodes to keep ready"));
            let mut keep = s.keep;
            dropdown(ui, "auto_keep", tr("Episodes to keep ready"), keep.to_string(), |ui| {
                for n in KEEP {
                    option_value(ui, &mut keep, n, &n.to_string());
                }
            });
            if keep != s.keep {
                change = Some(Some(keep));
            }
        });
        if set.is_some() {
            let must_pick = |k: String| !self.have(&k) && self.auto.asked.get(&k).is_some_and(|a| a.1);
            let pick = self.wanted_episodes(&series).into_iter().find(|v| must_pick(key::item(&meta.kind, &v.id)));
            if let Some(v) = pick {
                let episode = format!("S{}E{}", v.season.unwrap_or(0), v.episode.unwrap_or(0));
                caption(ui, trf!("{episode} has several streams. Open it and play or download one; the next episodes use the same source if the addon marks it.", episode));
            }
            if self.queue.jobs().iter().any(|j| j.is_auto() && matches!(j.state, State::Failed | State::DiskFull) && series_key(&j.d) == series) {
                caption(ui, tr("A download failed. See Downloads in the Library."));
            }
        }
        change
    }

    /// A stream of the open episode was picked to download: the series' automatic downloads follow its source.
    pub(crate) fn follow_download(&mut self, d: &Download, group: Option<String>) {
        let series = series_key(d);
        if group.is_some() && self.auto.series.contains_key(&series) {
            if let Err(e) = settings::BINGE_GROUP.set_at(&self.db, &series, &group) {
                report(&mut self.error, format!("saving automatic downloads: {e:#}"));
            }
            self.auto.changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_addon::SERIES_ID;

    const DAY: i64 = 24 * 3600;

    fn app() -> (tempfile::TempDir, App, egui::Context) {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(dir.path().into(), vec![]).unwrap();
        (dir, app, egui::Context::default())
    }

    fn show() -> MetaPreview {
        MetaPreview { id: SERIES_ID.into(), kind: "series".into(), name: "Test Show".into(), ..Default::default() }
    }

    fn ep(n: &str) -> String {
        format!("series:{SERIES_ID}:{n}")
    }

    /// The test addon installed, serving a small video, and its series open.
    fn with_addon() -> (tempfile::TempDir, App, egui::Context) {
        let (dir, mut app, ctx) = app();
        let media = dir.path().join("media");
        std::fs::create_dir(&media).unwrap();
        std::fs::write(media.join(test_addon::VIDEO_FILE), b"not really a video").unwrap();
        let base = test_addon::spawn(test_addon::Config { media_dir: Some(media), torrent: None }).unwrap();
        let url = format!("{base}/manifest.json");
        let (manifest, meta) = app.rt.block_on(async { (app.client.fetch_manifest(&url).await.unwrap(), app.client.meta(&url, "series", SERIES_ID).await.unwrap()) });
        app.handle(&ctx, Msg::Installed(url, manifest, None));
        app.handle(&ctx, Msg::Episodes(show(), meta, app.nav));
        (dir, app, ctx)
    }

    /// Run the app until `done`.
    fn run(app: &mut App, ctx: &egui::Context, what: &str, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(app) {
            assert!(Instant::now() < end, "{what}: {:?}, jobs {:?}, error {:?}", have(app), app.queue.jobs().iter().map(|j| &j.d.video_id).collect::<Vec<_>>(), app.error);
            app.auto_downloads(ctx);
            if let Ok(m) = app.rx.recv_timeout(Duration::from_millis(20)) {
                app.handle(ctx, m);
            }
        }
    }

    /// Run the app until no reply came for a while.
    fn settle(app: &mut App, ctx: &egui::Context) {
        app.auto_downloads(ctx);
        while let Ok(m) = app.rx.recv_timeout(Duration::from_millis(400)) {
            app.handle(ctx, m);
            app.auto_downloads(ctx);
        }
    }

    /// Finished downloads as `<season>:<episode>`, sorted.
    fn have(app: &App) -> Vec<String> {
        let mut ids: Vec<String> = app.downloads.iter().map(|d| d.video_id.trim_start_matches(SERIES_ID).trim_start_matches(':').to_string()).collect();
        ids.sort();
        ids
    }

    fn pick(app: &mut App, group: &str) {
        app.follow_download(&download_of(&ep("1:1"), "t".into(), Some(&show())), Some(group.into()));
    }

    #[test]
    fn the_next_episodes_are_downloaded_as_others_are_watched() {
        let (_dir, mut app, ctx) = with_addon();
        settle(&mut app, &ctx);
        assert!(app.downloads.is_empty() && app.queue.jobs().is_empty(), "nothing for a series that is not turned on");

        app.set_auto(&ctx, &show(), Some(2));
        run(&mut app, &ctx, "asks to choose", |a| a.notice.is_some());
        settle(&mut app, &ctx);
        assert!(app.downloads.is_empty() && app.queue.jobs().is_empty(), "two streams and no group: no guess");

        pick(&mut app, "test-hd");
        run(&mut app, &ctx, "the first two", |a| have(a) == ["1:1", "1:2"]);
        settle(&mut app, &ctx);
        assert_eq!(have(&app), ["1:1", "1:2"], "each once, and no more than asked for");

        app.set_watched(&ep("1:1"), true);
        run(&mut app, &ctx, "one more", |a| have(a) == ["1:1", "1:2", "1:3"]);
        // A whole season marked: on to the next one, up to the last aired episode.
        app.set_watched_many(&["1:1", "1:2", "1:3"].map(ep), true);
        run(&mut app, &ctx, "season 2", |a| have(a) == ["1:1", "1:2", "1:3", "2:1", "2:2"]);
        app.set_watched(&ep("2:1"), true);
        settle(&mut app, &ctx);
        assert_eq!(have(&app).len(), 5, "2:3 airs in 2999");
    }

    #[test]
    fn queue_cleanup_keeps_wanted_and_unknown_episode_ids() {
        let (_dir, mut app, ctx) = app();
        let video = |n| Video { id: format!("{SERIES_ID}:1:{n}"), season: Some(1), episode: Some(n), title: None, released: None, thumbnail: None };
        app.episodes = vec![video(1), video(2)];
        app.set_auto(&ctx, &show(), Some(1));
        for id in ["1:1", "1:3", "1:2"] {
            let d = download_of(&ep(id), id.into(), Some(&show()));
            _ = app.queue.add_auto(&app.db, d, "http://127.0.0.1:9/a.mkv".into(), vec![], None);
        }
        assert_eq!(app.queue.jobs().len(), 3);
        app.fill_queue(&ctx, &key::item("series", SERIES_ID));
        assert_eq!(app.queue.jobs().iter().map(|j| j.d.title.as_str()).collect::<Vec<_>>(), ["1:1", "1:3"]);
    }

    #[test]
    fn a_failed_download_is_retried_from_a_new_link() {
        let (_dir, mut app, ctx) = with_addon();
        settings::BINGE_GROUP.set_at(&app.db, &key::item("series", SERIES_ID), &Some("test-hd".into())).unwrap();
        let step = app.queue.add_auto(&app.db, download_of(&ep("1:1"), "t".into(), Some(&show())), "http://127.0.0.1:9/expired.mp4".into(), vec![], None);
        app.apply_downloads(&ctx, step);
        app.set_auto(&ctx, &show(), Some(1));
        run(&mut app, &ctx, "fails", |a| a.queue.jobs().first().is_none_or(|j| j.state == State::Failed));
        app.auto.recheck = true;
        run(&mut app, &ctx, "the new link", |a| have(a) == ["1:1"]);
        assert!(app.queue.jobs().is_empty(), "the same download, not a second one");
    }

    #[test]
    fn finishing_an_episode_again_restarts_the_wait() {
        let (_dir, mut app, _) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        app.set_watched_at(&d.path, Some(unix_secs() - DAY + 60));
        app.record_progress(Progress { key: d.key(), title: "t".into(), source: "https://x.example/b".into(), position: 95.0, duration: 100.0, poster: None }, None);
        app.delete_due(unix_secs() + DAY - 60);
        assert!(d.path.exists());
    }

    #[test]
    fn turning_it_off_or_removing_an_episode_stays_that_way() {
        let (dir, mut app, ctx) = with_addon();
        pick(&mut app, "x"); // not turned on: no effect
        assert_eq!(app.saved_binge(&show()), None);
        settings::BINGE_GROUP.set_at(&app.db, &key::item("series", SERIES_ID), &Some("test-sd".into())).unwrap();
        app.set_auto(&ctx, &show(), Some(1));
        run(&mut app, &ctx, "the first", |a| have(a) == ["1:1"]);
        let first = app.downloads[0].clone();
        assert!(app.delete_download(&first));
        app.skip_episode(&first);
        run(&mut app, &ctx, "the next instead", |a| have(a) == ["1:2"]);
        // The choice outlives a restart.
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(app.auto.series.values().map(|s| (s.keep, s.skip.len())).collect::<Vec<_>>(), [(1, 1)]);
        app.set_auto(&ctx, &show(), None);
        app.set_watched(&ep("1:2"), true);
        settle(&mut app, &ctx);
        assert_eq!(have(&app), ["1:2"], "off: nothing new, and what is there stays");
    }

    #[test]
    fn a_locked_profile_changes_nothing_and_drops_what_an_adult_addon_may_have_queued() {
        let (_dir, mut app, ctx) = app();
        let d = |id: &str| download_of(&ep(id), id.into(), Some(&show()));
        _ = app.queue.add_auto(&app.db, d("1:1"), "http://127.0.0.1:9/a.mkv".into(), vec![], None);
        _ = app.queue.add(&app.db, d("1:2"), "http://127.0.0.1:9/b.mkv".into(), vec![], None);
        app.set_child_pin(&ctx, "1234".into());
        assert_eq!(app.queue.jobs().iter().map(|j| j.d.title.as_str()).collect::<Vec<_>>(), ["1:2"], "the one the user asked for stays");
        app.set_auto(&ctx, &show(), Some(3));
        assert!(app.auto.series.is_empty());
        // Streams looked up before the addons changed are not used.
        app.child_pin.clear();
        app.episodes = serde_json::from_value(serde_json::json!([{"id": format!("{SERIES_ID}:1:1"), "season": 1, "episode": 1}])).unwrap();
        app.set_auto(&ctx, &show(), Some(3));
        let stream = Stream { url: Some("https://x.example/a.mkv".into()), ..Default::default() };
        let answer = |addons| Answer { series: key::item("series", SERIES_ID), video: app.episodes[0].clone(), ask: Ask { binge: None, addons }, found: Found::Stream(Box::new(stream.clone())) };
        let (old, now) = (answer(vec!["https://adult.example/manifest.json".into()]), answer(vec![]));
        app.auto_answer(&ctx, old);
        assert_eq!(app.queue.jobs().len(), 1);
        app.auto_answer(&ctx, now);
        assert_eq!(app.queue.jobs().len(), 2);
    }

    #[test]
    fn automatic_downloads_keep_the_selected_groups_headers() {
        let mut first = Stream { url: Some("https://x.example/episode.mkv".into()), ..Default::default() };
        first.hints.binge_group = Some("sd".into());
        let mut selected = first.clone();
        selected.hints.binge_group = Some("hd".into());
        selected.hints.request_headers = vec![("Referer".into(), "https://hd.example/".into())];
        assert_eq!(choose(vec![first, selected.clone()], Some("hd")), Found::Stream(Box::new(selected)));
    }

    #[test]
    fn the_stream_is_the_groups_or_the_only_one() {
        let s = |u: &str, g: Option<&str>| Stream { url: Some(u.into()), hints: stremflix_rs::addon::BehaviorHints { binge_group: g.map(String::from), ..Default::default() }, ..Default::default() };
        let (a, b) = (s("https://x.example/a.mkv", Some("hd")), s("https://x.example/b.mkv", Some("sd")));
        let stream = |s: &Stream| Found::Stream(Box::new(s.clone()));
        assert_eq!(choose(vec![a.clone(), b.clone()], Some("sd")), stream(&b));
        assert_eq!(choose(vec![a.clone()], None), stream(&a), "the only one");
        assert_eq!(choose(vec![a.clone()], Some("4k")), stream(&a), "the only one, of another group");
        assert_eq!(choose(vec![a.clone(), b.clone()], None), Found::Choose);
        assert_eq!(choose(vec![a.clone(), b], Some("4k")), Found::Choose, "the group is gone: no guess");
        let live = s("https://x.example/live.m3u8", Some("4k"));
        assert_eq!(choose(vec![live.clone(), a.clone()], Some("hd")), stream(&a));
        assert_eq!(choose(vec![live.clone(), a.clone()], Some("4k")), Found::Choose, "a playlist is no file, but still a choice");
        assert_eq!(choose(vec![live], None), Found::Nothing);
    }

    /// A finished download of episode `id`, as automatic downloads or the user make it.
    fn put(app: &mut App, id: &str, auto: bool) -> Download {
        let d = Download { path: app.queue.dir().join(format!("{}-{auto}.mkv", id.replace(':', "-"))), ..download_of(&ep(id), id.into(), Some(&show())) };
        std::fs::create_dir_all(app.queue.dir()).unwrap();
        std::fs::write(&d.path, b"video").unwrap();
        app.db.queue_download(&d, "https://x.example/a.mkv", &[], "active").unwrap();
        if auto {
            app.db.mark_auto(&d).unwrap();
        }
        app.db.add_download(&d).unwrap();
        app.downloads.insert(0, d.clone());
        app.reload_auto_files();
        d
    }

    /// Whether the file of `d` is left after a check two days from now.
    fn stays(app: &mut App, d: &Download) -> bool {
        app.delete_due(unix_secs() + 2 * DAY);
        assert_eq!(d.path.exists(), app.downloads.contains(d), "file and row go together");
        d.path.exists()
    }

    #[test]
    fn a_watched_episode_is_deleted_after_a_day() {
        let (_dir, mut app, _) = app();
        let (marked, played, manual) = (put(&mut app, "1:1", true), put(&mut app, "1:2", true), put(&mut app, "1:2", false));
        app.delete_due(unix_secs() + 2 * DAY);
        assert_eq!(app.downloads.len(), 3, "unwatched");
        app.set_watched(&marked.key(), true);
        // Also when it was streamed instead, and on a rewatch, which marks nothing new.
        app.set_watched_many(&[played.key()], true);
        app.record_progress(Progress { key: played.key(), title: "t".into(), source: "https://x.example/b".into(), position: 95.0, duration: 100.0, poster: None }, None);
        app.delete_due(unix_secs() + DAY - 60);
        assert_eq!(app.downloads.len(), 3, "not before");
        app.delete_due(unix_secs() + DAY);
        assert_eq!(app.downloads, [manual.clone()], "the user's own download of the same episode stays");
        assert!(manual.path.exists() && !marked.path.exists() && !played.path.exists());
        assert!(app.db.auto_downloads().unwrap().is_empty() && app.error.is_none());
    }

    #[test]
    fn marks_that_come_in_bulk_delete_nothing() {
        let (_dir, mut app, _) = app();
        let (season, synced, again) = (put(&mut app, "1:1", true), put(&mut app, "1:2", true), put(&mut app, "1:3", true));
        app.set_watched_many(&[season.key(), ep("1:9")], true);
        app.set_watched_many(&[season.key()], true);
        // What a sync or an import writes.
        app.db.apply_watched_bitfield("series:x", &[synced.key()]).unwrap();
        app.reload_history();
        // Marked alone, unmarked, then marked by a sync: the old mark no longer counts.
        app.set_watched(&again.key(), true);
        app.set_watched(&again.key(), false);
        app.db.set_setting(&stremflix_rs::db::Mark::Watched.key(&again.key()), "1").unwrap();
        app.reload_history();
        for d in [&season, &synced, &again] {
            assert!(app.watched_keys.contains(&d.key()));
            assert!(stays(&mut app, d), "{}", d.title);
        }
    }

    #[test]
    fn an_unmarked_or_reopened_episode_stays() {
        let (_dir, mut app, ctx) = app();
        let (unmarked, opened, resumed) = (put(&mut app, "1:1", true), put(&mut app, "1:2", true), put(&mut app, "1:3", true));
        for d in [&unmarked, &opened, &resumed] {
            app.set_watched(&d.key(), true);
        }
        app.set_watched(&unmarked.key(), false);
        app.play(&ctx, opened.key(), "t".into(), opened.path.to_string_lossy().into(), vec![]);
        app.db.save_progress(&Progress { key: resumed.key(), title: "t".into(), source: "https://x.example/b".into(), position: 5.0, duration: 100.0, poster: None }).unwrap();
        for d in [&unmarked, &opened, &resumed] {
            assert!(stays(&mut app, d), "{}", d.title);
        }
        app.set_watched(&opened.key(), true);
        assert!(!stays(&mut app, &opened), "finished again");
    }

    #[test]
    fn a_file_in_use_stays() {
        let (_dir, mut app, _) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        app.handover = Some(Handover { key: d.key(), on_page: false, sleep: None, lookup: None });
        assert!(stays(&mut app, &d), "the player goes on to it");
        app.handover = None;
        // Lined up to watch, as an episode or as a file added under another key.
        for item in [queued_title(&show(), Some(&serde_json::from_value(serde_json::json!({"id": d.video_id})).unwrap())), queued_file(key::file("x"), "t", &d.path)] {
            app.change_queue(|q| q.add(item.clone(), stremflix_rs::play_queue::Place::Last));
            assert!(stays(&mut app, &d), "queued");
            app.change_queue(|q| q.remove(&item.key));
        }
        // The player itself needs mpv and a GL context, so its rule is checked on its own.
        assert!(plays(&d, &key::file("x"), &d.path.to_string_lossy()), "opened as a plain file");
        assert!(plays(&d, &d.key(), "https://x.example/a"));
        assert!(!plays(&d, &ep("1:2"), "https://x.example/a"));
        assert!(!stays(&mut app, &d));
    }

    #[test]
    fn files_of_the_library_and_links_stay() {
        let (dir, mut app, _) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        app.library_folders = vec![dir.path().to_string_lossy().into()];
        assert!(stays(&mut app, &d), "in a folder of the library");
        app.library_folders.clear();
        let elsewhere = Download { path: dir.path().join("mine.mkv"), ..d.clone() };
        assert!(!app.is_own_file(&elsewhere.path));
        #[cfg(unix)]
        {
            std::fs::rename(&d.path, &elsewhere.path).unwrap();
            std::os::unix::fs::symlink(&elsewhere.path, &d.path).unwrap();
            assert!(stays(&mut app, &d), "a link");
        }
    }

    #[test]
    fn deleting_is_off_until_turned_on_and_then_waits() {
        let (dir, mut app, ctx) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        app.db.set_auto_watched(&d.path, Some(unix_secs() - 9 * DAY)).unwrap();
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(!app.auto.delete_watched);
        app.auto_downloads(&ctx);
        assert!(d.path.exists() && app.deletion_note(&d).is_none(), "off by default");
        app.set_delete_watched(true);
        app.auto_downloads(&ctx);
        assert!(d.path.exists(), "watched long ago, but the switch deletes nothing at once");
        assert_eq!(app.deletion_note(&d).as_deref(), Some("Watched, deleted in 24 h"));
        // The time is kept over a restart.
        app.db.set_auto_watched(&d.path, Some(unix_secs() - DAY)).unwrap();
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        app.auto_downloads(&ctx);
        assert!(!d.path.exists() && app.downloads.is_empty());
    }

    #[test]
    fn a_failed_deletion_is_reported_once() {
        let (_dir, mut app, _) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        std::fs::remove_file(&d.path).unwrap();
        std::fs::create_dir(&d.path).unwrap(); // can't be removed like a file
        assert!(stays(&mut app, &d) && app.error.take().is_some());
        assert!(stays(&mut app, &d) && app.error.is_none());
    }

    #[test]
    fn a_manual_download_never_inherits_an_automatic_ones_mark() {
        let (_dir, mut app, _) = app();
        let d = put(&mut app, "1:1", true);
        app.set_watched(&d.key(), true);
        assert!(!stays(&mut app, &d));
        app.db.mark_auto(&d).unwrap(); // left over, as after a crash
        app.db.set_auto_watched(&d.path, Some(1)).unwrap();
        let same_path = put(&mut app, "1:1", false);
        let auto_name = Download { path: d.path.clone(), ..same_path };
        app.db.queue_download(&auto_name, "https://x.example/a.mkv", &[], "active").unwrap();
        assert!(app.db.auto_downloads().unwrap().is_empty());
    }

    #[test]
    fn a_downloaded_episode_plays_from_its_file() {
        let (_dir, mut app, ctx) = app();
        let d = put(&mut app, "1:1", false);
        let path = d.path.to_string_lossy().into_owned();
        let video: Video = serde_json::from_value(serde_json::json!({"id": d.video_id, "season": 1, "episode": 1})).unwrap();
        let played = |app: &mut App| app.rx.try_iter().find_map(|m| if let Msg::Play(r, url, _) = m { Some((r.source, url, r.origin.is_some())) } else { None });
        app.episodes = vec![video.clone()];
        app.open_streams(&ctx, show(), Some(video.clone()), Autoplay::Only);
        assert_eq!(played(&mut app), Some((path.clone(), path.clone(), true)), "a click on the episode, offline too");
        let p = Progress { key: d.key(), title: "t".into(), source: "https://x.example/a".into(), position: 5.0, duration: 100.0, poster: None };
        let local = Progress { source: path.clone(), ..p.clone() };
        assert_eq!(app.resume_source(&local), Some(path.clone()));
        assert_eq!(app.resume_source(&p), Some(path), "resuming what was streamed before");
        app.open_streams(&ctx, show(), Some(video.clone()), Autoplay::Off);
        assert!(app.loading().is_some(), "the streams can still be shown");
        // From the play queue, though no addon has a stream.
        let item = queued_title(&show(), Some(&video));
        app.change_queue(|q| q.add(item, stremflix_rs::play_queue::Place::Last));
        assert!(app.play_next_queued(&ctx));
        run(&mut app, &ctx, "the queued episode's lookup", |a| a.play_key().is_some_and(|(k, _)| k == d.key()) && a.loading().is_none());
        assert_eq!(played(&mut app).map(|p| p.0), Some(d.path.to_string_lossy().into_owned()));
        std::fs::remove_file(&d.path).unwrap();
        assert_eq!(app.resume_source(&p), Some(p.source.clone()), "a missing file is not played");
        assert_eq!(app.resume_source(&local), None);
        std::fs::create_dir(&d.path).unwrap();
        assert_eq!(app.resume_source(&p), Some(p.source.clone()), "a directory cannot replace a download");
        assert_eq!(app.resume_source(&local), None);
        app.open_streams(&ctx, show(), Some(video), Autoplay::Only);
        assert!(app.loading().is_some());
    }
}
