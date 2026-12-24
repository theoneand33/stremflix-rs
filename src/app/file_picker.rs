//! Choosing files of a multi-file torrent (a season pack): one to play, or any number to download.

use std::collections::BTreeSet;

use crate::*;

/// A multi-file torrent waiting for the user to pick from its files.
pub(crate) struct FilePick {
    /// Magnet that chooses no file yet.
    source: String,
    /// By name, so a season pack lists its episodes in order.
    files: Vec<MediaFile>,
    picked: BTreeSet<usize>,
    /// What the torrent was offered as; a single downloaded file is saved as this.
    title: Download,
    /// Played with the picked file; `None` when opened to download.
    play: Option<Request>,
}

enum Picked {
    Play(usize),
    Download,
}

impl FilePick {
    /// `files` come largest first; the largest starts picked.
    pub(crate) fn new(title: Download, source: String, mut files: Vec<MediaFile>, play: Option<Request>) -> Self {
        let picked = files.first().map(|f| f.0).into_iter().collect();
        files.sort_by_cached_key(|f| f.1.to_lowercase());
        Self { source, files, picked, title, play }
    }

    /// The download, source and file name of every picked file. Several files each get their own title and progress:
    /// the torrent's title belongs to at most one of them.
    fn downloads(&self) -> Vec<(Download, String, String)> {
        let hash = parse_magnet_hash(&self.source).unwrap_or_default();
        let files = self.files.iter().filter(|f| self.picked.contains(&f.0));
        let one = |(i, name, _): &MediaFile| {
            let path = std::path::Path::new(name);
            let d = match self.picked.len() {
                1 => self.title.clone(),
                _ => {
                    let id = format!("{hash}/{i}");
                    let title = path.file_stem().map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
                    Download { path: PathBuf::new(), kind: key::MAGNET.into(), meta_id: id.clone(), video_id: id, title: sanitize_text(&title, 200) }
                }
            };
            (d, format!("{}&so={i}", self.source), name.clone())
        };
        files.map(one).collect()
    }

    /// Opened to play one of the files, not only to download.
    pub(crate) fn plays(&self) -> bool {
        self.play.is_some()
    }

    fn ui(&mut self, ui: &mut egui::Ui) -> Option<Picked> {
        let mut out = None;
        // Scrolls: a season pack's file list would run past the window and take the buttons with it.
        egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 200.0).max(80.0)).show(ui, |ui| {
            for (i, name, len) in &self.files {
                let mut on = self.picked.contains(i);
                if ui.checkbox(&mut on, format!("{}  ({})", sanitize_text(name, 120), fmt_size(*len))).changed() {
                    if on { self.picked.insert(*i) } else { self.picked.remove(i) };
                }
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if self.plays() {
                let one = if self.picked.len() == 1 { self.picked.first().copied() } else { None };
                let r = ui.add_enabled_ui(one.is_some(), |ui| primary_button(ui, tr("Play"))).inner.on_disabled_hover_text(tr("Pick one file to play"));
                if r.clicked() {
                    out = one.map(Picked::Play);
                }
            }
            if ui.add_enabled_ui(!self.picked.is_empty(), |ui| small_button(ui, tr("Download"))).inner.clicked() {
                out = Some(Picked::Download);
            }
            let all = self.picked.len() == self.files.len();
            if small_button(ui, if all { tr("Select none") } else { tr("Select all") }).clicked() {
                self.picked = if all { BTreeSet::new() } else { self.files.iter().map(|f| f.0).collect() };
            }
        });
        out
    }
}

/// What a download of the item with progress key `key` is saved as; `meta` is the title it was opened from.
pub(crate) fn download_of(key: &str, title: String, meta: Option<&MetaPreview>) -> Download {
    let (kind, video_id) = key::split(key).unwrap_or((key::MAGNET, key));
    let meta_id = meta.map_or(video_id, |m| &m.id);
    Download { path: PathBuf::new(), kind: kind.into(), meta_id: meta_id.into(), video_id: video_id.into(), title }
}

impl App {
    /// Download the stream `source`, first asking which files when it is a torrent with several and none chosen.
    pub(crate) fn download_stream(&mut self, ctx: &egui::Context, d: Download, source: String, headers: Vec<(String, String)>, hint: Option<String>) {
        if parse_magnet_hash(&source).is_none() || torrent::magnet_chooses_file(&source) {
            return self.download(ctx, d, source, headers, hint);
        }
        if self.listing.contains(&source) {
            return;
        }
        self.listing.push(source.clone());
        // Without this the click seems to do nothing while peers are looked for.
        self.notice = Some(tr("Getting the torrent's file list. The download starts after that.").into());
        let engine = self.engine();
        self.spawn(ctx, async move {
            // Without its file list (no peers now) it is queued as it is, to fail there with a Resume button.
            let files = async { engine.await?.media_choices(&source).await }.await.unwrap_or_default();
            Ok(Msg::PickDownloads(d, source, files, hint))
        });
    }

    pub(crate) fn ui_file_pick(&mut self, ctx: &egui::Context) {
        if self.file_pick.is_none() {
            self.file_pick = self.more_picks.pop_front();
        }
        let Some(pick) = &mut self.file_pick else { return };
        let mut open = true;
        let title = trf!("Choose files: {title}", title = sanitize_text(&pick.title.title, 80));
        let picked = egui::Window::new(title).open(&mut open).collapsible(false).show(ctx, |ui| pick.ui(ui)).and_then(|r| r.inner.flatten());
        if !open {
            return self.clear_file_pick();
        }
        // Taken, not cleared: clearing would stop the torrent about to be used.
        match picked.and_then(|p| Some((p, self.file_pick.take()?))) {
            Some((Picked::Play(i), FilePick { source, play: Some(r), .. })) => {
                let nav = Some(self.begin_nav());
                self.start_play(ctx, Request { source: format!("{source}&so={i}"), nav, ..r });
            }
            Some((_, pick)) => {
                for (d, source, name) in pick.downloads() {
                    self.download(ctx, d, source, vec![], Some(name));
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick() -> FilePick {
        let title = Download { path: PathBuf::new(), kind: "series".into(), meta_id: "tt1".into(), video_id: "tt1:1:1".into(), title: "Show S1E1".into() };
        let files = vec![(4, "Pack/Show S01E02.mkv".into(), 9), (2, "Pack/Show S01E01.mp4".into(), 5)];
        FilePick::new(title, format!("magnet:?xt=urn:btih:{}", "a".repeat(40)), files, None)
    }

    #[test]
    fn a_download_is_saved_under_the_title_it_came_from() {
        let series = MetaPreview { id: "tt1".into(), ..Default::default() };
        let d = download_of("series:tt1:1:2", "Show".into(), Some(&series));
        assert_eq!((d.kind.as_str(), d.meta_id.as_str(), d.video_id.as_str()), ("series", "tt1", "tt1:1:2"));
        let alone = download_of("series:tt1:1:2", "Show".into(), None);
        assert_eq!(alone.meta_id, "tt1:1:2");
    }

    #[test]
    fn one_file_keeps_the_title_and_several_each_get_their_own() {
        let mut p = pick();
        assert_eq!(p.files.iter().map(|f| f.0).collect::<Vec<_>>(), [2, 4], "listed by name");
        let one = p.downloads();
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].0.key().as_str(), one[0].0.title.as_str()), ("series:tt1:1:1", "Show S1E1"));
        assert!(one[0].1.ends_with("&so=4"), "the largest starts picked: {}", one[0].1);
        p.picked = [2, 4].into();
        let both = p.downloads();
        assert_eq!(both.iter().map(|d| d.0.title.as_str()).collect::<Vec<_>>(), ["Show S01E01", "Show S01E02"]);
        assert_ne!(both[0].0.key(), both[1].0.key(), "own progress each");
        assert_eq!(both[0].2, "Pack/Show S01E01.mp4", "its name gives the extension");
        p.picked.clear();
        assert!(p.downloads().is_empty());
    }
}
