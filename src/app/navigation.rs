//! Opening titles, episodes and links, fetching their streams, and starting playback.

use crate::*;

/// Browsing rows stay on their tab. Only pages replaced on Home need saving.
pub(crate) enum PreviousPage {
    Title(Box<TitlePage>),
    Search(SearchPage),
}

pub(crate) struct TitlePage {
    selected: (MetaPreview, Vec<Stream>, Subs),
    details: Option<Meta>,
    episodes: Vec<Video>,
    episode: Option<Video>,
    season: Option<u32>,
}

impl App {
    /// Commit a step only once the new title actually opens.
    pub(crate) fn remember_title_before(&mut self, next: &MetaPreview) {
        if self.selected.as_ref().is_none_or(|(m, ..)| m.kind != next.kind || m.id != next.id) {
            self.remember_page();
        }
    }

    fn remember_page(&mut self) {
        if let Some(selected) = self.selected.take() {
            self.previous_pages.push(PreviousPage::Title(Box::new(TitlePage {
                selected,
                details: self.details.take(),
                episodes: std::mem::take(&mut self.episodes),
                episode: self.episode.take(),
                season: self.season.take(),
            })));
        } else if let Some(page) = self.search_page.take() {
            self.previous_pages.push(PreviousPage::Search(page));
        }
    }

    pub(crate) fn enter_search(&mut self, page: SearchPage) {
        self.enter_title();
        self.begin_nav();
        self.details_want = None;
        // Retrying the same search replaces its results in place.
        if self.search_page.as_ref().is_none_or(|old| old.query != page.query) {
            self.remember_page();
        }
        self.search_page = Some(page);
        self.scroll_top = true;
    }

    pub(crate) fn search_results_mut(&mut self, query: &str) -> Option<&mut SearchPage> {
        self.search_page.iter_mut().chain(self.previous_pages.iter_mut().rev().filter_map(|p| match p {
            PreviousPage::Search(page) => Some(page),
            PreviousPage::Title(_) => None,
        })).find(|page| page.query == query)
    }

    /// A movie's metadata can arrive after another page has taken over its lookup.
    pub(crate) fn finish_saved_details(&mut self, meta: Meta) {
        let matches = |m: &MetaPreview| m.kind == meta.kind && m.id == meta.id;
        if let Some((m, ..)) = &mut self.selected && matches(m) && self.details.is_none() {
            fill_deep_linked(m, &meta);
            self.details = Some(meta);
            return;
        }
        for page in self.previous_pages.iter_mut().rev() {
            if let PreviousPage::Title(page) = page && matches(&page.selected.0) && page.details.is_none() {
                fill_deep_linked(&mut page.selected.0, &meta);
                page.details = Some(meta);
                return;
            }
        }
    }

    pub(crate) fn back_one_page(&mut self) {
        self.begin_nav();
        self.scroll_top = false;
        self.show_streams = false;
        if !self.episodes.is_empty() && self.episode.take().is_some() {
            if let Some((_, streams, subs)) = &mut self.selected {
                streams.clear();
                subs.clear();
            }
            self.show_streams = true;
            return;
        }
        self.clear_page();
        match self.previous_pages.pop() {
            Some(PreviousPage::Title(page)) => {
                self.stream_picker = Default::default();
                self.selected = Some(page.selected);
                self.details = page.details;
                self.episodes = page.episodes;
                self.episode = page.episode;
                self.season = page.season;
            }
            Some(PreviousPage::Search(page)) => self.search_page = Some(page),
            None => self.tab = self.browse_origin.take().unwrap_or(Tab::Home),
        }
    }

    /// Resolve `source` (http URL, magnet, or local path) and start playback.
    pub(crate) fn play(&mut self, ctx: &egui::Context, key: String, title: String, source: String, subs: Subs) {
        let origin = self.origin(&key, &source, None);
        let nav = Some(self.begin_nav());
        self.start_play(ctx, Request { key, title, source, subs, sleep: None, origin, nav, attempt: Attempt::default() });
    }

    /// Resolve what `r` asks for and start playback.
    pub(crate) fn start_play(&mut self, ctx: &egui::Context, mut r: Request) {
        let lookup = r.origin.as_ref().and_then(|o| self.sub_lookup(o));
        self.keep_file(&r.source);
        let torrent = is_torrent_source(&r.source);
        // A file has no stream whose addons gave subtitles along with it.
        let subs = r.origin.as_ref().filter(|_| r.subs.is_empty() && std::path::Path::new(&r.source).is_file()).and_then(|o| {
            let id = o.episode.as_ref().map_or(&o.meta.id, |v| &v.id).clone();
            let addons = self.addons_for("subtitles", &o.meta.kind, &id);
            (!addons.is_empty()).then(|| file_subs(self.client.clone(), addons, o.meta.kind.clone(), id))
        });
        if !torrent {
            r.subs.extend(player::sidecar_subs(std::path::Path::new(&r.source))); // empty for URLs and missing paths
        }
        if !torrent && lookup.is_none() && subs.is_none() {
            let url = r.source.clone();
            let _ = self.tx.send(Msg::Play(r, url, None));
            return;
        }
        // A slow torrent or subtitle lookup is still part of opening this title.
        if let Some(nav) = r.nav {
            self.opening = Some((nav, r.title.clone()));
        }
        let (start, client) = (self.engine(), self.client.clone());
        let asked = r.clone();
        self.spawn_or(ctx, |e| Msg::PlayFailed(asked, e), async move {
            let (url, id) = match torrent {
                true => {
                    let engine = start.await?;
                    if parse_magnet_hash(&r.source).is_some() {
                        let files = engine.media_choices(&r.source).await?;
                        if !files.is_empty() {
                            return Ok(Msg::PickFile(r, files));
                        }
                    }
                    let (url, id) = engine.stream_url(&r.source, false).await?;
                    (url, Some(id))
                }
                false => (r.source.clone(), None),
            };
            if let Some(subs) = subs {
                r.subs.extend(subs.await);
            }
            if let Some(l) = lookup {
                // The torrent stream is the app's own, on this computer. Anything else is the addon's link.
                let client = if torrent { client.for_own_urls() } else { client };
                r.subs = hashed_subs(client, l, &url, r.subs).await;
            }
            Ok(Msg::Play(r, url, id))
        });
    }

    /// The torrent engine, started on first use.
    pub(crate) fn engine(&self) -> impl Future<Output = anyhow::Result<Arc<TorrentEngine>>> + Send + 'static {
        // A chosen folder gets its own subfolder: the engine clears its folder at start.
        let dir = match settings::TORRENT_DIR.get(&self.db).ok().filter(|d| !d.is_empty()) {
            Some(d) => PathBuf::from(d).join("stremflix-rs-torrents"),
            None => self.data_dir.join("torrents"),
        };
        let cell = self.torrent.clone();
        let dht = std::env::var_os("STREMFLIX_RS_NO_DHT").is_none();
        let opts = torrent::Options { dht, cache: self.torrent_cache, profile: self.torrent_profile, limits: self.torrent_limits, seed: self.torrent_seed, listen: self.torrent_listen };
        async move { cell.get_or_try_init(|| async move { TorrentEngine::start(dir, opts).await }).await.cloned() }
    }

    /// The open title, when `key` is played from its page as `source`; `None` for anything else (a file, a trailer).
    pub(crate) fn origin(&self, key: &str, source: &str, binge: Option<&str>) -> Option<Origin> {
        self.origin_for(key, |streams| playback_stream(streams, source, binge))
    }

    pub(crate) fn origin_for(&self, key: &str, select: impl FnOnce(&[Stream]) -> Option<Stream>) -> Option<Origin> {
        let (m, streams, subs) = self.selected.as_ref().filter(|_| self.play_key().is_some_and(|(k, _)| k == key))?;
        Some(Origin {
            meta: m.clone(),
            background: m.background.clone().or_else(|| self.selected_details()?.background.clone()),
            episodes: self.episodes.clone(),
            episode: self.episode.clone(),
            stream: select(streams),
            found: (!streams.is_empty()).then(|| Arc::new((streams.clone(), subs.clone()))),
        })
    }

    /// What a hash-matched subtitle query needs for the stream played from `o`; `None` without subtitle addons or a stream.
    pub(crate) fn sub_lookup(&self, o: &Origin) -> Option<SubLookup> {
        let s = o.stream.as_ref()?;
        let source = s.source()?;
        let id = o.episode.as_ref().map_or(&o.meta.id, |v| &v.id).clone();
        let addons = self.addons_for("subtitles", &o.meta.kind, &id);
        (!addons.is_empty()).then(|| SubLookup { addons, kind: o.meta.kind.clone(), id, hints: s.hints.clone(), headers: request_headers(o.streams(), &source, &source) })
    }

    /// Play a magnet link or a local `.torrent` file (typed, pasted or dropped).
    pub(crate) fn play_torrent(&mut self, ctx: &egui::Context, input: &str) {
        let input = input.trim();
        if is_torrent_file(input) {
            let name = std::path::Path::new(input).file_stem().map_or("Torrent".into(), |n| n.to_string_lossy().into_owned());
            return self.play(ctx, key::file(input), name, input.into(), vec![]);
        }
        match parse_magnet_hash(input) {
            Some(h) => self.play(ctx, key::magnet(&h), stremflix_rs::addon::magnet_name(input).unwrap_or_else(|| format!("Torrent {}", &h[..8])), input.into(), vec![]),
            None => report(&mut self.error, "not a magnet link or .torrent file"),
        }
    }

    /// Stop every torrent but `keep`, so none keeps downloading and seeding; the engine runs it before any later stream.
    pub(crate) fn release_torrents(&self, keep: Option<usize>) {
        if let Some(engine) = self.torrent.get() {
            self.rt.spawn(engine.release_except(keep));
        }
    }

    /// Stop every torrent but the playing one. Not on the way to the next episode, whose torrent may already run:
    /// the rest stops when it plays or fails.
    pub(crate) fn release_unused(&self) {
        if self.handover.is_none() {
            self.release_torrents(self.player.as_ref().and_then(|p| p.torrent));
        }
    }

    /// Drop a pending file picker and stop its torrent, which nothing else will play.
    pub(crate) fn clear_file_pick(&mut self) {
        if self.file_pick.take().is_some() {
            self.release_unused();
        }
    }

    /// Title being opened, while its request is the current navigation and unanswered.
    pub(crate) fn loading(&self) -> Option<&str> {
        self.opening.as_ref().filter(|(nav, _)| *nav == self.nav).map(|(_, t)| t.as_str())
    }

    /// Leaving a loading title must not let its streams take over the new page.
    pub(crate) fn cancel_opening(&mut self) -> bool {
        if self.loading().is_none() {
            return false;
        }
        self.details_want = None;
        self.begin_nav();
        self.drop_page_handover();
        true
    }

    /// Leave the open title's page, dropping replies still on their way to it.
    pub(crate) fn close_details(&mut self) {
        self.previous_pages.clear();
        self.browse_origin = None;
        self.clear_page();
        self.scroll_top = true;
        self.begin_nav();
    }

    fn clear_page(&mut self) {
        self.search_page = None;
        self.details_want = None;
        (self.selected, self.details) = (None, None);
        (self.episodes, self.episode) = (Vec::new(), None);
        self.show_streams = false;
    }

    /// Start a navigation (open a title or episode, play, Back): replies for earlier ones are dropped, and so is a file
    /// pick to play. One for a download stays: it doesn't depend on the page.
    pub(crate) fn begin_nav(&mut self) -> u64 {
        if self.file_pick.as_ref().is_some_and(FilePick::plays) {
            self.clear_file_pick();
        }
        self.incoming_details = None;
        self.failed = None;
        self.choosing = false;
        self.pending = None;
        self.opening = None;
        self.nav += 1;
        self.nav
    }

    pub(crate) fn has_stream_addon(&self, meta: &MetaPreview, episode: Option<&Video>) -> bool {
        let id = episode.map_or(&meta.id, |v| &v.id);
        self.addons.iter().any(|(_, m)| m.serves("stream", &meta.kind, id))
    }

    /// URLs of installed addons serving `res` for this type and id.
    pub(crate) fn addons_for(&self, res: &str, kind: &str, id: &str) -> Vec<String> {
        let urls: Vec<String> = self.addons.iter().filter(|(_, m)| m.serves(res, kind, id)).map(|(u, _)| u.clone()).collect();
        order_urls(urls, self.addon_orders.get(kind).map_or(&[][..], |o| o))
    }

    /// Fetch a movie's full meta for the detail page from the first addon that serves it.
    pub(crate) fn fetch_details(&mut self, ctx: &egui::Context, meta: &MetaPreview) {
        let addons = self.addons_for("meta", &meta.kind, &meta.id);
        let (client, tx, ctx) = (self.client.clone(), self.tx.clone(), ctx.clone());
        let (kind, id) = (meta.kind.clone(), meta.id.clone());
        self.details_want = Some((kind.clone(), id.clone()));
        // Not `spawn`: the page works without details, so a failure is not worth an error.
        self.rt.spawn(async move {
            if let Ok(m) = client.first_meta(&addons, &kind, &id, |_| true).await {
                let _ = tx.send(Msg::Details(m));
                wake_main(&ctx);
            }
        });
    }

    /// Series and queued episodes can bring their own details before a previous movie replies.
    pub(crate) fn set_details(&mut self, meta: Meta) {
        self.details_want = None;
        self.details = Some(meta);
    }

    /// Full meta of the selected title, once loaded.
    pub(crate) fn selected_details(&self) -> Option<&Meta> {
        let (m, ..) = self.selected.as_ref()?;
        self.details.as_ref().filter(|d| d.id == m.id && d.kind == m.kind)
    }

    /// Progress key and player title of the selected movie or episode.
    pub(crate) fn play_key(&self) -> Option<(String, String)> {
        self.selected.as_ref().map(|(m, ..)| title_key(m, self.episode.as_ref()))
    }

    /// The series episode the player shows, opened from its series (not e.g. a trailer or a file).
    pub(crate) fn playing_episode(&self) -> Option<&Origin> {
        self.player.as_ref()?.origin.as_ref().filter(|o| o.episode.is_some())
    }

    /// Remember the episode's series (its key holds only the video id) and the stream's binge group
    /// (empty if none), so the series' play button and Continue Watching can find them later.
    pub(crate) fn remember_episode_stream(&self, o: &Origin) {
        if o.episode.is_none() {
            return;
        }
        let m = &o.meta;
        let _ = settings::EPISODE_SERIES.set_at(&self.db, &o.key().0, &Some(m.id.clone()));
        let _ = settings::HISTORY_TITLE.set_at(&self.db, &key::item(&m.kind, &m.id), &Some((m.name.clone(), m.poster.clone())));
        // A resume has no stream list; it must not erase the group it is still playing from.
        if let Some(s) = &o.stream {
            let _ = settings::BINGE_GROUP.set_at(&self.db, &key::item(&m.kind, &m.id), &s.hints.binge_group);
        }
    }

    /// The binge group this series last played from.
    pub(crate) fn saved_binge(&self, m: &MetaPreview) -> Option<String> {
        settings::BINGE_GROUP.get_at(&self.db, &key::item(&m.kind, &m.id)).ok().flatten()
    }

    pub(crate) fn enter_title(&mut self) {
        if self.tab != Tab::Home {
            self.close_details();
            self.browse_origin = Some(self.tab);
        }
        self.tab = Tab::Home;
    }

    /// Series load their episode list; anything else loads streams for its own id. `autoplay`: Play was pressed.
    pub(crate) fn open_meta(&mut self, ctx: &egui::Context, meta: MetaPreview, autoplay: bool) {
        // Something will likely play next: have libmpv ready by then.
        self.rt.spawn_blocking(player::load_mpv);
        if meta.kind != "series" {
            self.fetch_details(ctx, &meta);
            return self.open_streams(ctx, meta, None, if autoplay { Autoplay::Only } else { Autoplay::Off });
        }
        let client = self.client.clone();
        let addons = self.addons_for("meta", &meta.kind, &meta.id);
        let nav = self.begin_nav();
        self.opening = Some((nav, meta.name.clone()));
        if autoplay {
            self.pending = Some((meta.id.clone(), OnEpisodes::Next(Start::Ask)));
        }
        self.spawn(ctx, async move {
            match client.first_meta(&addons, &meta.kind, &meta.id, |m| !m.videos.is_empty()).await {
                Ok(m) => Ok(Msg::Episodes(meta, m, nav)),
                Err(errors) => {
                    let why = if errors.is_empty() { "no addon lists them".to_string() } else { errors.join("; ") };
                    Ok(Msg::NoEpisodes(meta.id, format!("no episodes for {}: {why}", meta.name), nav))
                }
            }
        });
    }

    fn episode_for_progress(&self, kind: &str, progress: &Progress) -> Option<&Video> {
        let id = key::id_of(&progress.key, kind)?;
        self.episodes.iter().find(|v| v.id == id)
    }

    /// The episode Play starts on the open series, with its progress: the one in progress, else the next unwatched.
    pub(crate) fn next_up(&self) -> Option<(&Video, Option<&Progress>)> {
        let (meta, ..) = self.selected.as_ref()?;
        let key = |v: &Video| key::item(&meta.kind, &v.id);
        let started = self.recent.iter().find_map(|p| Some((self.episode_for_progress(&meta.kind, p)?, Some(p))));
        started.or_else(|| Some((start_episode(&self.episodes, |v| self.watched_keys.contains(&key(v)))?, None)))
    }

    /// Play the open series: `resume`, else what is next up. One in progress goes on with its saved stream.
    pub(crate) fn play_series(&mut self, ctx: &egui::Context, resume: Option<Progress>, start: Start) {
        let Some(meta) = self.selected.as_ref().map(|(m, ..)| m.clone()) else { return };
        let (episode, progress) = match resume {
            Some(p) => (self.episode_for_progress(&meta.kind, &p).cloned(), Some(p)),
            None => self.next_up().map_or((None, None), |(v, p)| (Some(v.clone()), p.cloned())),
        };
        if start != Start::Choose
            && let Some(p) = progress
            && let Some(source) = self.resume_source(&p)
        {
            self.season = episode.as_ref().and_then(|v| v.season);
            self.episode = episode;
            return self.play(ctx, p.key, p.title, source, vec![]);
        }
        // An unstarted episode needs its own stream.
        let Some(v) = episode else { return };
        self.season = v.season;
        let autoplay = match start {
            Start::Top => Autoplay::Top(self.saved_binge(&meta)),
            Start::Ask => Autoplay::Next(self.saved_binge(&meta), None),
            Start::Choose => Autoplay::Off,
        };
        self.open_streams(ctx, meta, Some(v), autoplay);
        self.choosing = start == Start::Choose;
    }

    /// Card play button: resume the title (or a series' episode in progress) with its last stream,
    /// else play the top stream of the movie or of the series' next episode (its last binge group first).
    pub(crate) fn quick_play(&mut self, ctx: &egui::Context, meta: MetaPreview) {
        let key = key::item(&meta.kind, &meta.id);
        // One from the account has no stream to resume yet: it starts like any title, at its saved position.
        // Not from `recent`, which has only the latest episode of a series.
        if let Some(p) = self.db.progress(&key).ok().flatten().filter(|p| !(p.source.is_empty() && meta.kind != "series")) {
            return self.resume(ctx, p);
        }
        self.enter_title();
        if meta.kind == "series" {
            let id = meta.id.clone();
            self.open_meta(ctx, meta, false);
            self.pending = Some((id, OnEpisodes::Next(Start::Top)));
            return;
        }
        self.play_movie_stream(ctx, meta);
    }

    /// Look up a fresh stream without consulting the same saved progress again.
    pub(crate) fn play_movie_stream(&mut self, ctx: &egui::Context, meta: MetaPreview) {
        self.fetch_details(ctx, &meta);
        self.open_streams(ctx, meta, None, Autoplay::Top(None));
    }

    /// `stremio://` link: prefill an addon for the user to confirm with Install, or open a title's page.
    pub(crate) fn open_link(&mut self, ctx: &egui::Context, link: DeepLink) {
        match link {
            DeepLink::Addon(url) => {
                // Invalidate in-flight play/streams/episodes replies so they can't act over the Addons tab.
                self.begin_nav();
                self.store.open = false;
                (self.tab, self.addon_url) = (Tab::Addons, url.into());
            }
            DeepLink::Detail { kind, id, video } => {
                self.enter_title();
                let meta = MetaPreview { name: id.clone(), id, kind, ..Default::default() };
                // Only an episode link opens a stream picker; `(id, None)` would autoplay the next episode.
                let pending = video.filter(|_| meta.kind == "series").map(|v| (meta.id.clone(), OnEpisodes::Pick(v)));
                self.open_meta(ctx, meta, false);
                self.pending = pending;
            }
        }
    }

    /// Continue Watching card: the title's page with its stream picker (for a series, the episode's).
    /// Torrents and local files have no page, so they resume.
    pub(crate) fn open_progress(&mut self, ctx: &egui::Context, p: Progress) {
        let Some(meta) = self.progress_meta(&p) else {
            return self.play(ctx, p.key, p.title, p.source, vec![]);
        };
        let video = key::addon_item(&p.key).map(|(_, id)| id.to_owned());
        let pending = video.filter(|_| meta.kind == "series").map(|v| (meta.id.clone(), OnEpisodes::Pick(v)));
        self.open_meta(ctx, meta, false);
        self.pending = pending;
    }

    /// Resume a Continue Watching entry with its saved stream. A series episode loads its series first,
    /// so the player knows the next episode for autoplay and the up-next card.
    pub(crate) fn resume(&mut self, ctx: &egui::Context, p: Progress) {
        match self.progress_meta(&p) {
            Some(meta) if meta.kind == "series" => {
                self.enter_title();
                let id = meta.id.clone();
                self.open_meta(ctx, meta, false);
                self.pending = Some((id, OnEpisodes::Resume(p)));
            }
            Some(meta) if std::path::Path::new(&p.source).is_absolute() => {
                let nav = self.begin_nav();
                self.opening = Some((nav, p.title.clone()));
                self.spawn(ctx, async move {
                    let available = tokio::fs::metadata(&p.source).await.is_ok_and(|m| m.is_file());
                    Ok(Msg::MovieFile(nav, meta, p, available))
                });
            }
            Some(meta) if p.source.is_empty() => self.quick_play(ctx, meta),
            _ => self.play(ctx, p.key, p.title, p.source, vec![]),
        }
    }

    /// Play a Continue Watching entry with its saved stream, from the beginning.
    pub(crate) fn start_over(&mut self, ctx: &egui::Context, p: Progress) {
        // Already playing in a window of its own, which would save its position over the new one.
        if let Some(playing) = self.player.as_mut().filter(|x| x.key == p.key) {
            if let Err(e) = playing.seek(self.cast.session.as_ref(), 0.0, false) {
                report(&mut self.error, e);
            }
            return;
        }
        let p = Progress { position: 0.0, ..p };
        // The saved position is where any way of playing it starts, so that is what moves.
        match self.db.save_progress(&p) {
            Ok(()) => self.reload_history(),
            Err(e) => return report(&mut self.error, format!("starting over: {e:#}")),
        }
        self.resume(ctx, p);
    }

    /// The title a Continue Watching entry belongs to (the series, for an episode); `None` for torrents and local files.
    pub(crate) fn progress_meta(&self, p: &Progress) -> Option<MetaPreview> {
        let (kind, id) = key::addon_item(&p.key)?;
        let mut meta = MetaPreview { id: id.into(), kind: kind.into(), name: p.title.clone(), poster: p.poster.clone(), ..Default::default() };
        if kind == "series" {
            let title = self.db.title_key(&p.key).unwrap_or_else(|_| key::title(&p.key, None));
            meta.id = key::id_of(&title, kind)?.into();
        }
        Some(meta)
    }

    /// Fetch streams and subtitles for a movie, or for `episode` of a series. An episode that would play by itself
    /// plays from its download, if it has one, without asking the addons.
    pub(crate) fn open_streams(&mut self, ctx: &egui::Context, meta: MetaPreview, episode: Option<Video>, autoplay: Autoplay) {
        if autoplay != Autoplay::Off
            && let Some((key, title)) = episode.as_ref().map(|v| title_key(&meta, Some(v)))
            && let Some(source) = self.local_file(&key)
        {
            let sleep = if let Autoplay::Next(_, sleep) = autoplay { sleep } else { None };
            (self.selected, self.episode) = (Some((meta, vec![], vec![])), episode);
            let origin = self.origin(&key, &source, None);
            let nav = Some(self.begin_nav());
            return self.start_play(ctx, Request { key, title, source, subs: vec![], sleep, origin, nav, attempt: Attempt::default() });
        }
        let id = episode.as_ref().map_or(meta.id.clone(), |v| v.id.clone());
        let fetch = self.fetch_streams(&meta.kind, &id);
        let nav = self.begin_nav();
        self.opening = Some((nav, episode.as_ref().and_then(|v| v.title.clone()).unwrap_or_else(|| meta.name.clone())));
        self.spawn_or(ctx, move |e| Msg::OpenFailed(nav, e), async move {
            let (streams, subs) = fetch.await?;
            Ok(Msg::Streams(meta, episode, streams, subs, autoplay, nav))
        });
    }

    /// Streams (in addon priority order, tagged with the addon's name) and subtitles of `kind`/`id` from every addon serving them.
    pub(crate) fn fetch_streams(&self, kind: &str, id: &str) -> impl Future<Output = anyhow::Result<(Vec<Stream>, Subs)>> + Send + 'static {
        let client = self.client.clone();
        let stream_addons = self.addons_for("stream", kind, id);
        let names: Vec<String> = stream_addons.iter().map(|u| self.addons.iter().find(|(x, _)| x == u).map(|(_, m)| m.name.clone()).unwrap_or_default()).collect();
        let sub_addons = self.addons_for("subtitles", kind, id);
        let (kind, vid) = (kind.to_owned(), id.to_owned());
        async move {
            let (mut streams, mut errors) = (Vec::new(), Vec::new());
            let ask_streams = |u: String| {
                let (c, k, i) = (client.clone(), kind.clone(), vid.clone());
                async move { c.streams(&u, &k, &i).await }
            };
            let ask_subs = |u: String| {
                let (c, k, i) = (client.clone(), kind.clone(), vid.clone());
                async move { c.subtitles(&u, &k, &i, &[]).await }
            };
            let (stream_res, sub_res) = tokio::join!(concurrently(stream_addons, ask_streams), concurrently(sub_addons, ask_subs));
            // Addon priority order, so the picker groups streams by addon.
            for (res, name) in stream_res.into_iter().zip(names) {
                match res {
                    Ok(s) => streams.extend(s.into_iter().map(|s| Stream { addon: name.clone(), ..s })),
                    Err(e) => errors.push(format!("{e:#}")),
                }
            }
            if streams.is_empty() && !errors.is_empty() {
                anyhow::bail!("no streams: {}", errors.join("; "));
            }
            Ok((streams, addon_subs(sub_res)))
        }
    }
}
