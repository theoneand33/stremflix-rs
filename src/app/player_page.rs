//! The player page: video, controls and menus, and the playback lifecycle around it.

use crate::*;
use stremflix_rs::play_queue::What;

impl Playing {
    fn add_sub(&mut self, source: &str, lang: &str) -> anyhow::Result<()> {
        self.player.add_sub(source, lang)?;
        self.choices.expect_subtitle(source);
        Ok(())
    }

    /// Spans the Skip button is for: from the addon, chapter names, then TheIntroDB.
    fn skip_spans(&self) -> impl Iterator<Item = Skip> {
        let st = &self.player.state;
        self.skips.iter().copied().chain(chapter_skips(&st.chapters, st.dur)).chain(self.db_skips.iter().flatten().copied())
    }

    /// Load the subtitle file dropped on this window, if any. A TV gets its subtitles only with the video.
    pub(crate) fn take_dropped_subtitle(&mut self, ctx: &egui::Context, casting: bool) -> anyhow::Result<()> {
        let file = ctx.input(|i| i.raw.dropped_files.iter().find(|f| player::is_subtitle(f.path())).map(|f| f.path().to_string_lossy().into_owned()));
        match file {
            Some(_) if casting => anyhow::bail!(tr("stop casting to add subtitles")),
            Some(f) => self.add_sub(&f, ""),
            None => Ok(()),
        }
    }
}

fn secondary_tracks(ui: &mut egui::Ui, tracks: &[&player::Track], mut cmd: impl FnMut(&[&str])) {
    menu_heading(ui, tr("Second subtitle track"));
    if menu_row(ui, tr("Off"), !tracks.iter().any(|t| t.secondary)).clicked() {
        cmd(&["set", "secondary-sid", "no"]);
    }
    for t in tracks.iter().filter(|t| !t.selected) {
        if menu_row(ui, &t.label, t.secondary).clicked() {
            cmd(&["set", "secondary-sid", &t.id.to_string()]);
        }
    }
}

const FRAME_BACK: &[&str] = &["frame-back-step"];
const FRAME_FORWARD: &[&str] = &["frame-step"];

/// Returns the absolute position to restore when Undo seek is pressed.
fn playback_actions(ui: &mut egui::Ui, title: &str, undo: Option<f64>, local: bool, mut command: impl FnMut(&[&str])) -> Option<f64> {
    let mut restore = None;
    ui.add_space(6.0);
    chip_row(ui, |ui| {
        if ui.add_enabled_ui(undo.is_some(), |ui| secondary_button(ui, tr("Undo seek"))).inner.clicked() {
            restore = undo;
        }
        if secondary_button(ui, tr("Copy title")).clicked() {
            ui.ctx().copy_text(title.to_owned());
        }
    });
    if local {
        ui.add_space(6.0);
        chip_row(ui, |ui| {
            for (label, step) in [(tr("Previous frame"), FRAME_BACK), (tr("Next frame"), FRAME_FORWARD)] {
                if secondary_button(ui, label).clicked() {
                    command(step);
                }
            }
        });
    }
    restore
}

/// A custom player button and whether to paint its hover highlight.
pub(super) fn player_button(ui: &egui::Ui, rect: egui::Rect, id: &str, label: &str) -> (egui::Response, bool) {
    // A click-only widget loses the press once egui's click timeout expires.
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let highlight = r.hovered() || r.is_pointer_button_down_on() || r.clicked();
    (r, highlight)
}

impl App {
    /// Leave the player like its Back button does, so what opens next isn't behind it.
    /// In a window of its own it is not in the way.
    pub(crate) fn leave_player(&mut self, ctx: &egui::Context) {
        if self.player.is_some() && !self.detached(ctx) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.stop_player();
        }
    }

    /// Leave the player and stop every torrent, so none keeps downloading and seeding.
    pub(crate) fn stop_player(&mut self) {
        self.end_playback();
        self.handover = None;
        self.stop_casting();
        self.release_torrents(None);
    }

    /// Leave the player, saving its progress; its torrent keeps running for whatever plays next.
    pub(crate) fn end_playback(&mut self) {
        self.sleep = None;
        self.timer_paused = None;
        self.preload = None;
        self.save_progress();
        if self.player.take().is_some() {
            self.trim_soon();
        }
    }

    /// A media key or OS overlay button; ignored when nothing plays.
    pub(crate) fn media_event(&mut self, ctx: &egui::Context, e: souvlaki::MediaControlEvent) {
        self.attendance.seen();
        let Some(p) = &mut self.player else { return };
        let res = match media_action(e) {
            Some(MediaAction::Cmd(args)) => p.command(self.cast.session.as_ref(), args),
            Some(MediaAction::Seek(to, relative)) => p.seek(self.cast.session.as_ref(), to, relative),
            Some(MediaAction::Next) => {
                if self.next_queued().is_some() || self.playing_episode().is_some() {
                    self.play_next(ctx);
                }
                return;
            }
            Some(MediaAction::Stop) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                return self.stop_player();
            }
            None => return,
        };
        if let Err(e) = res {
            report(&mut self.error, e);
        }
    }

    /// Publish the title, duration and play state to the OS media controls when they change.
    pub(crate) fn publish_media(&mut self) {
        let Some(mc) = &mut self.media else { return };
        let shown = self.player.as_ref().map(|p| (p.title.clone(), p.player.state.paused, p.player.state.dur as u64));
        if shown == self.media_shown {
            return;
        }
        // Errors are ignored: without a D-Bus session every call fails, and the failure was logged at startup.
        // shortcut: the position is sent only with these changes, so a seek leaves the OS's interpolated position stale until the next pause/play.
        let _ = match &shown {
            None => {
                let _ = mc.set_metadata(Default::default());
                mc.set_playback(souvlaki::MediaPlayback::Stopped)
            }
            Some((title, paused, dur)) => {
                let duration = (*dur > 0).then(|| Duration::from_secs(*dur));
                let _ = mc.set_metadata(souvlaki::MediaMetadata { title: Some(title), duration, ..Default::default() });
                let pos = self.player.as_ref().map_or(0.0, |p| p.player.state.pos);
                let progress = Duration::try_from_secs_f64(pos).ok().map(souvlaki::MediaPosition);
                mc.set_playback(if *paused { souvlaki::MediaPlayback::Paused { progress } } else { souvlaki::MediaPlayback::Playing { progress } })
            }
        };
        self.media_shown = shown;
    }

    pub(crate) fn poll_player(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.player else { return };
        if !p.player.poll() || p.player.state.error.is_some() {
            if let Some(e) = p.player.state.error.clone() {
                return self.player_failed(ctx, e);
            }
            self.stop_player();
            return;
        }
        if let Err(e) = p.choices.observe_subtitle(&self.db, &p.player.state.tracks, |t| p.player.sub_source(t)) {
            report(&mut self.error, format!("saving the subtitle choice: {e:#}"));
        }
        if p.choices.pending() && p.player.ready() {
            for (prop, id) in ["aid", "sid"].into_iter().zip(p.choices.take_tracks(&p.player.state.tracks)) {
                if let Some(id) = id
                    && let Err(e) = p.player.command(&["set", prop, &id.to_string()])
                {
                    report(&mut self.error, format!("restoring series tracks: {e:#}"));
                }
            }
        }
        // Only now: a stream that fails to open leaves its item queued.
        if p.from_queue && p.player.ready() {
            p.from_queue = false;
            let key = p.key.clone();
            self.change_queue(|q| q.remove(&key));
        }
        self.poll_tv();
        let Some(p) = &mut self.player else { return };
        let mut frame = false;
        for (asked, res) in std::mem::take(&mut p.player.done) {
            match (asked, res) {
                (Asked::Screenshot, Ok(())) => p.flash = Some((tr("Screenshot saved").into(), ctx.input(|i| i.time) + 2.0)),
                (Asked::Screenshot, Err(e)) => report(&mut self.error, format!("saving the screenshot: {e}")),
                (Asked::Subtitle, Ok(())) => {}
                // mpv's reason is only ever "error running command".
                (Asked::Subtitle, Err(_)) => report(&mut self.error, tr("couldn't load that subtitle")),
                (Asked::Copy, Ok(())) => frame = true,
                (Asked::Copy, Err(e)) => {
                    p.panel.copying = false;
                    report(&mut self.error, format!("copying the frame: {e}"));
                }
            }
        }
        if frame {
            let path = frame_file(&self.data_dir);
            self.spawn(ctx, async move { Ok(Msg::Frame(tokio::task::spawn_blocking(move || read_frame(&path)).await?.map_err(|e| format!("{e:#}")))) });
        }
        let Some(p) = &mut self.player else { return };
        let st = &p.player.state;
        p.watch_clock.observe(Instant::now(), st, self.switches.watch_stats && !p.key.starts_with(TRAILER), p.on_tv);
        let ended = at_end(st.pos, st.dur, st.paused, st.eof);
        if self.sleep.is_some_and(|s| s.due(ended)) {
            self.sleep = None;
            self.timer_paused = Some(false);
            // The sleep timer's pause is not ours: minimize neither resumes nor re-pauses it.
            p.auto_pause = AutoPause::Yielded;
            if let Err(e) = p.command(self.cast.session.as_ref(), &["set", "pause", "yes"]) {
                report(&mut self.error, e);
            }
            return;
        }
        self.timer_paused = timer_pause_step(self.timer_paused, st.paused);
        let went_back = st.dur > 0.0 && !watched_at(st.pos, st.dur);
        // The queue goes first, also with autoplay off: the user built it.
        let due = autoplay_due(true, self.timer_paused, p.auto_pause, ended) && !p.looping();
        let next_due = self.autoplay_next && due;
        // Once per end, or while the question is up: an item added to a video that ended earlier doesn't start by itself.
        let queue_due = due && (!p.ended || self.attendance.asking);
        p.ended = ended && (p.ended || due);
        if queue_due && self.next_queued().is_some() {
            if self.attendance.may_play_next(self.switches.still_watching) && self.play_next_queued(ctx) {
                return;
            }
        } else if next_due && let Some(o) = self.playing_episode() {
            // After the last episode there is nothing to ask about.
            let ask = self.switches.still_watching && o.next_episode().is_some();
            if self.attendance.may_play_next(ask) {
                return self.play_next(ctx);
            }
        } else if self.attendance.asking && went_back {
            // Gone back into the video. Only that: a click beside the question unpauses for a moment.
            self.attendance.reset();
        }
        let Some(p) = &mut self.player else { return };
        let st = &p.player.state;
        // Not in a loop, which would come back to it, nor before the position is known: a resumed video is not at 0.
        if self.switches.auto_skip && !(st.paused || st.buffering || st.seeking || p.looping())
            && let Some((pos, dur)) = p.player.position()
            && let Some(sk) = auto_skip(p.skip_spans(), pos, dur, &p.auto_skipped)
        {
            p.auto_skipped.push(sk);
            p.skip_done = Some(sk.end);
            p.flash = Some((if sk.kind == SkipKind::Recap { tr("Recap skipped") } else { tr("Intro skipped") }.into(), ctx.input(|i| i.time) + 2.0));
            if let Err(e) = p.seek(self.cast.session.as_ref(), sk.end, false) {
                report(&mut self.error, e);
            }
        }
        if self.last_poll.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_poll = Instant::now();
        let paused = p.player.state.paused;
        if paused {
            if p.awake.is_some() {
                release_awake(p.awake.take());
            }
        } else if p.awake.is_none() {
            // Not retried until the next pause/play, so a missing service never blocks the UI thread repeatedly.
            p.awake = Some(keep_awake());
        }
        if let Some((pos, dur)) = p.player.position() {
            (p.pos, p.dur) = (pos, dur);
            self.save_progress();
        }
        self.check_queue_files(ctx);
        self.preload_next(ctx);
        // Asked once the duration is known: it selects the release and closes open-ended credits.
        if self.introdb
            && let Some(p) = self.player.as_mut().filter(|p| p.db_skips.is_none() && p.dur > 0.0)
        {
            p.db_skips = Some(vec![]);
            let (key, dur, client) = (p.key.clone(), p.dur, self.client.clone());
            self.spawn(ctx, async move {
                // No entry (a 4xx) or no network just means no button, so it is not shown as an error.
                let skips = client.introdb_skips(&key, dur).await.unwrap_or_default();
                Ok(Msg::IntroDb(key, skips))
            });
        }
    }

    /// Before the player is left for what comes next: note how far it got, and quiet the TV.
    pub(crate) fn settle_for_next(&mut self) {
        let Some(p) = &mut self.player else { return };
        if let Some((pos, dur)) = p.player.position() {
            (p.pos, p.dur) = (pos, dur);
        }
        // The TV would play on while the next streams load.
        if p.on_tv
            && !p.player.state.paused
            && let Err(e) = p.command(self.cast.session.as_ref(), &["set", "pause", "yes"])
        {
            report(&mut self.error, e);
        }
    }

    /// Go on to the next queued item; without one, stop the playing episode and open the next one, autoplaying a stream
    /// from the same `bingeGroup` (else the only stream, else the picker). Without a next episode, just stop.
    pub(crate) fn play_next(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.player else { return };
        // Skipped while it was still opening, perhaps for good: it must not come back after the next one.
        let skipped = p.from_queue.then(|| p.key.clone());
        let queued = self.play_next_queued(ctx);
        if let Some(key) = skipped {
            self.change_queue(|q| q.remove(&key));
        }
        if queued {
            return;
        }
        self.settle_for_next();
        let on_page = self.play_key().is_some_and(|(k, _)| self.player.as_ref().is_some_and(|p| p.key == k));
        let next = self.playing_episode().and_then(|o| Some(Origin { episode: Some(o.next_episode()?.clone()), stream: None, found: None, ..o.clone() }));
        let binge = next.as_ref().and_then(|o| self.saved_binge(&o.meta));
        let sleep = self.sleep;
        let preload = self.preload.take();
        // The next episode may come from the same torrent (a season pack), so it keeps running until the next one plays.
        self.end_playback();
        let Some(o) = next else {
            self.handover = None;
            self.stop_casting();
            self.release_torrents(None);
            return;
        };
        let found = preload.filter(|(id, _)| o.episode.as_ref().is_some_and(|v| v.id == *id)).and_then(|(_, found)| found);
        let (key, title) = o.key();
        self.handover = Some(Handover { key: key.clone(), on_page: !self.detached(ctx), sleep, lookup: None });
        let local = self.local_file(&key);
        if self.detached(ctx) {
            if let Some(source) = local {
                return self.start_play(ctx, Request { key, title, source, subs: vec![], sleep, origin: Some(o), nav: None, attempt: Attempt::default() });
            }
            let fetch = self.fetch_streams(&o.meta.kind, o.episode.as_ref().map_or("", |v| &v.id));
            return self.spawn_or(ctx, |e| Msg::NextFailed(key, e), async move {
                let (streams, subs) = match found {
                    Some(f) => f,
                    None => fetch.await?,
                };
                Ok(Msg::NextStreams(Box::new(o), streams, subs, binge, sleep))
            });
        }
        // The player covers the main window, so its page moves on with it.
        if !on_page {
            self.open_series_of(&o);
            self.selected = Some((o.meta.clone(), vec![], vec![]));
            self.episode = o.episode.clone();
        }
        let autoplay = Autoplay::Next(binge, sleep);
        match found.filter(|_| local.is_none()) {
            Some((streams, subs)) => {
                let nav = self.begin_nav();
                self.handle(ctx, Msg::Streams(o.meta, o.episode, streams, subs, autoplay, nav));
            }
            None => self.open_streams(ctx, o.meta, o.episode, autoplay),
        }
    }

    /// Show the series of `o` in the main window, whatever it showed.
    pub(crate) fn open_series_of(&mut self, o: &Origin) {
        self.remember_title_before(&o.meta);
        self.tab = Tab::Home;
        self.season = o.episode.as_ref().and_then(|v| v.season);
        self.episodes = o.episodes.clone();
    }

    /// Streams of the episode the player goes on to while the user browses elsewhere: play one like `Autoplay::Next`
    /// does, or open the episode's page when the user must choose.
    pub(crate) fn play_next_from(&mut self, ctx: &egui::Context, mut o: Origin, mut streams: Vec<Stream>, subs: Subs, binge: Option<String>, sleep: Option<Sleep>) {
        let (key, title) = o.key();
        // Something else was played, or the player's window closed, meanwhile.
        if !self.awaits(&key) {
            return;
        }
        prefer_quality(&mut streams, &self.quality);
        if let Some(source) = next_source(&streams, binge.as_deref()) {
            o.stream = playback_stream(&streams, &source, binge.as_deref());
            o.found = Some(Arc::new((streams, subs.clone())));
            return self.start_play(ctx, Request { key, title, source, subs, sleep, origin: Some(o), nav: None, attempt: Attempt::default() });
        }
        let nav = self.begin_nav();
        self.handover = Some(Handover { key, on_page: true, sleep, lookup: None });
        self.open_series_of(&o);
        self.show_main_for_player(ctx);
        self.handle(ctx, Msg::Streams(o.meta, o.episode, streams, subs, Autoplay::Next(binge, sleep), nav));
    }

    /// Near the end, fetch the streams of the queued title or episode that comes next, so `play_next` needn't wait on addons.
    pub(crate) fn preload_next(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.player else { return };
        if self.preload.is_some() || p.looping() || !preload_due(p.pos, p.dur) {
            return;
        }
        let (kind, id) = match self.next_queued().map(|i| &i.what) {
            Some(What::File { .. }) => return,
            Some(What::Title { meta, episode }) => (&meta.kind, episode.as_ref().map_or(&meta.id, |v| &v.id)),
            None if !self.autoplay_next => return,
            None => match self.playing_episode().and_then(|o| Some((&o.meta.kind, &o.next_episode()?.id))) {
                // Downloaded: it plays from its file.
                Some((kind, id)) if self.local_file(&key::item(kind, id)).is_some() => return,
                Some(next) => next,
                None => return,
            },
        };
        let (fetch, id) = (self.fetch_streams(kind, id), id.clone());
        self.preload = Some((id.clone(), None));
        self.spawn(ctx, async move { Ok(Msg::Preloaded(id, fetch.await.ok())) });
    }

    /// The player over its whole window, Netflix-style: letterboxed video, controls that fade out after
    /// 3 s without input, red seek bar, ±10 s skips, volume, Audio / Subtitles / Playback / Cast panels.
    /// While casting it is the TV's remote: no video, and the controls stay.
    pub(crate) fn ui_player(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let mut next = false;
        // Up-next card: heading, series name, episode label, and its still (else the series background, else poster).
        // A queued item has its title for a label.
        let mut want = Vec::new();
        let still = |v: &Video, key: &str| v.thumbnail.clone().filter(|_| !self.switches.hide_spoilers || self.watched_keys.contains(key));
        let queued = self.next_queued().map(|i| {
            let art = match &i.what {
                What::Title { meta, episode } => [episode.as_ref().and_then(|v| still(v, &i.key)), meta.background.clone(), meta.poster.clone()],
                What::File { .. } => [None, None, None],
            };
            (tr("Next in queue"), String::new(), i.title.clone(), art)
        });
        let next_label = if queued.is_some() { tr("Next in queue") } else { tr("Next episode") };
        let up_next = queued
            .or_else(|| {
                let o = self.playing_episode()?;
                let v = o.next_episode()?;
                let m = &o.meta;
                let title = v.title.clone().unwrap_or_else(|| trf!("Episode {n}", n = v.episode.unwrap_or(0)));
                let label = match (v.season, v.episode) {
                    (Some(s), Some(e)) => format!("{title} (S{s}E{e})"),
                    _ => title,
                };
                Some((tr("Next on "), m.name.clone(), label, [still(v, &key::item(&m.kind, &v.id)), o.background.clone(), m.poster.clone()]))
            })
            .map(|(heading, series, label, art)| {
                // First source whose fetch hasn't failed.
                let failed = |u: &String| self.posters.get(u).is_some_and(|p| p.failed);
                let url = art.into_iter().flatten().find(|u| !failed(u));
                (heading, series, label, self.image(&url, &mut want))
            });
        for u in want {
            self.fetch_poster(&ctx, u);
        }
        let has_next = up_next.is_some();
        let queue_open = self.player.as_ref().is_some_and(|p| p.menu == Some(Menu::Queue));
        // Borrow just the queue so the player can handle input while its menu is open.
        let queue: Vec<_> = if queue_open { self.play_queue.items().iter().filter(|i| self.queue_allows(i)).collect() } else { vec![] };
        let queue_len = if queue_open { queue.len() } else { self.shown_queue().count() };
        let mut queue_act = None;
        let Some(p) = &mut self.player else { return };
        let tv = self.cast.session.as_ref();
        let now = ctx.input(|i| i.time);
        let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let mut cmds: Vec<Vec<String>> = Vec::new();
        let mut cmd = |a: &[&str]| cmds.push(a.iter().map(|s| s.to_string()).collect());
        let (mut back, mut toggle_fs, mut external, mut mini) = (false, false, false, false);
        let mut seek: Option<(f64, bool)> = None;
        let mut shot: Option<PathBuf> = None;
        // The device picked in the Cast panel; `Some(None)` stops casting.
        let mut cast: Option<Option<stremflix_rs::cast::Device>> = None;
        let mut find_tvs = false;
        let (mut search_req, mut sub_act): (bool, Option<(bool, SubFound)>) = (false, None);
        let mut style = self.sub_style;
        let mut delays = p.delays;
        let mut quick: Option<Quick> = None;
        let mut load_sub: Option<String> = None;
        if let Err(e) = p.take_dropped_subtitle(&ctx, tv.is_some()) {
            report(&mut self.error, e);
        }
        ui.painter().rect_filled(rect, 0, Color32::BLACK);

        let [vw, vh] = p.player.state.video;
        if let (None, Some(gl), Some(v)) = (tv, &self.gl, &mut self.video) {
            v.show(gl, ui, rect, &mut p.player, p.fill, p.panel.rotate);
        }
        let st = p.player.state.clone();
        if let Some(tv) = tv {
            let note = match () {
                _ if !p.on_tv => tr("Connecting…"),
                _ if st.buffering => tr("Loading…"),
                _ => p.tv_note.unwrap_or(""),
            };
            let text = |y: f32, text: &str, font: egui::FontId, color: Color32| {
                ui.painter().text(rect.center() + vec2(0.0, y), egui::Align2::CENTER_CENTER, text, font, color);
            };
            text(-48.0, icons::SCREENCAST, egui::FontId::new(72.0, phosphor()), Color32::WHITE);
            text(20.0, &trf!("Playing on {tv}", tv = tv.device.name), egui::FontId::new(22.0, bold()), Color32::WHITE);
            text(52.0, note, egui::FontId::proportional(15.0), Color32::from_gray(170));
        } else if st.buffering || vw == 0 {
            egui::Spinner::new().size(56.0).color(accent(ui.ctx())).paint_at(ui, egui::Rect::from_center_size(rect.center(), vec2(56.0, 56.0)));
        }

        // Click toggles pause, double-click fullscreen; registered first so controls on top win.
        let bg = ui.interact(rect, ui.scope_id().with("video"), Sense::CLICK);
        // Press and hold the video for 2x speed; the release halves it back and is not a click.
        let was_fast = p.fast;
        // Primary button only; losing focus or the pointer ends the hold in case the release went elsewhere.
        // Its key (Space) holds the same way; a focused popover control keeps the key for itself.
        let starts = |key, held| self.shortcuts.action(Scope::Player, key, held) == Some(Action::PauseHold);
        let released = ctx.input(|i| p.hold_key.update(&i.events, starts, |key| i.focused && i.key_down(key)));
        let key_held = ctx.memory(|m| m.focused()).is_none() && p.hold_key.is_down();
        let down = ctx.input(|i| i.pointer.primary_down() && i.focused && i.pointer.has_pointer()) || key_held;
        // Record the start on the press frame: egui drops the press from `bg` after 0.8 s or 6 px.
        let hold = p.hold.or_else(|| bg.is_pointer_button_down_on().then(|| ctx.input(|i| i.pointer.press_start_time())).flatten()).or(key_held.then_some(now));
        let long = tv.is_none() && hold.is_some_and(|t| now - t >= 0.5);
        p.hold = hold.filter(|_| down);
        p.fast = down && long;
        if p.fast != was_fast {
            // shortcut: multiply assumes nothing else changes speed mid-hold; a speed picked during a hold is halved on release.
            cmd(&["multiply", "speed", if p.fast { "2" } else { "0.5" }]);
        }
        if down {
            ctx.request_repaint_after(Duration::from_millis(100)); // reach the threshold and see the release even when paused
        }
        if p.fast {
            let r = egui::Rect::from_center_size(pos2(rect.center().x, rect.top() + 130.0), vec2(64.0, 32.0));
            ui.painter().rect_filled(r, 16, Color32::from_black_alpha(160));
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "2x", egui::FontId::new(17.0, bold()), Color32::WHITE);
        }
        if let Some((text, until)) = &p.flash {
            if now < *until {
                let g = ui.painter().layout_no_wrap(text.clone(), egui::FontId::new(17.0, bold()), Color32::WHITE);
                let r = egui::Rect::from_center_size(pos2(rect.center().x, rect.top() + 172.0), g.size() + vec2(32.0, 14.0));
                ui.painter().rect_filled(r, 16, Color32::from_black_alpha(160));
                ui.painter().galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
                ctx.request_repaint_after(Duration::from_secs_f64(until - now));
            } else {
                p.flash = None;
            }
        }
        if bg.clicked() && !long {
            if p.menu.is_some() { p.menu = None } else { cmd(&["cycle", "pause"]) }
        }
        toggle_fs |= bg.double_clicked() && !p.after_hold;
        if bg.clicked() {
            p.after_hold = long;
        }
        let focused = ctx.memory(|m| m.focused());
        let (seek_id, vol_id) = (ui.scope_id().with("seek"), ui.scope_id().with("volume"));
        let (on_seek, on_vol) = (focused == Some(seek_id), focused == Some(vol_id));
        // The player's own controls leave the arrow keys to seek and volume; in a popover they move the focus.
        let arrows = focused.is_none() || focused == p.control_focus;
        // Escape drops the focus first. egui already did, so tell it by the last frame's.
        let had_focus = p.control_focus.is_some();
        let typing = ctx.text_edit_focused(); // read outside ctx.input, like the ones below
        let line = ctx.options(|o| o.input_options.line_scroll_speed); // read outside ctx.input to avoid nested locking
        let over_vol = ctx.read_response(vol_id).is_some_and(|r| r.hovered()); // also outside ctx.input
        let (old_vol, mut vol_held) = (p.volume, false);
        ctx.input(|i| {
            use egui::Key::*;
            let pressed = self.shortcuts.pressed(Scope::Player, &i.events);
            // Not while typing: "k" or "," in a popover's text field must not pause or step.
            let free = |key| !typing && match key {
                // Activates a focused popover control, so it must not also run a shortcut.
                Space => focused.is_none() || on_seek || on_vol,
                // A focused slider takes them, below.
                ArrowLeft | ArrowRight | ArrowDown | ArrowUp => arrows && !on_seek && !on_vol,
                _ => true,
            };
            let hit = |action| pressed.iter().any(|p| p.action == action && free(p.key));
            // A short press of the hold key pauses on release; a hold is 2x speed, like the mouse.
            if (released.is_some_and(&free) && !long) || hit(Action::Pause) { cmd(&["cycle", "pause"]) }
            // Both pairs of arrows turn the focused slider, whatever the shortcuts are.
            for (key, dir) in [(ArrowLeft, -1.0), (ArrowRight, 1.0), (ArrowDown, -1.0), (ArrowUp, 1.0)] {
                if !arrows || !i.key_pressed(key) {
                    continue;
                }
                if on_seek { seek = Some((dir * self.seek_steps[shift_held(&i.events, key) as usize] as f64, true)) } else if on_vol { p.volume += dir * 5.0 }
            }
            for (action, dir, long) in SEEKS {
                if hit(action) { seek = Some((dir * self.seek_steps[long as usize] as f64, true)) }
            }
            for (action, dir) in [(Action::VolumeDown, -1.0), (Action::VolumeUp, 1.0)] {
                if hit(action) { p.volume += dir * 5.0 }
            }
            if hit(Action::Mute) { cmd(&["cycle", "mute"]) }
            if hit(Action::Screenshot) && focused.is_none() && tv.is_none() {
                let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let path = screenshot_path(&self.data_dir, &p.title, secs);
                let _ = path.parent().map(stremflix_rs::private::create_dir);
                shot = Some(path);
            }
            if hit(Action::Stats) && focused.is_none() { p.stats = !p.stats }
            quick = pressed.iter().filter(|p| free(p.key)).find_map(Quick::of);
            // mpv pauses on its own after a frame step.
            if hit(Action::FrameForward) { cmd(FRAME_FORWARD) }
            if hit(Action::FrameBack) { cmd(FRAME_BACK) }
            // Wheel over the bare video or the volume slider: `hovered` is false under a popover or another control.
            if (bg.hovered() || over_vol) && p.menu.is_none() {
                p.volume += f64::from(wheel_steps(&mut p.wheel, i.smooth_scroll_delta.y, line) * 5);
            } else {
                p.wheel = 0.0;
            }
            toggle_fs |= hit(Action::FullScreen);
            // egui drops the focus on Escape before this runs, so an open popover (the only place to type) closes first.
            if i.key_pressed(Escape) {
                if p.panel.help { p.panel.help = false } else if p.menu.is_some() { p.menu = None } else if had_focus {} else if fs { toggle_fs = true } else { back = true }
            }
            if i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_pressed() || !i.events.is_empty() {
                p.osd_until = now + CONTROLS_SECONDS;
            }
        });
        // Loading keeps the controls up, and they stay 3 s after it ends.
        if st.buffering || vw == 0 {
            p.osd_until = now + CONTROLS_SECONDS;
        }
        let show = tv.is_some() || st.paused || focused.is_some() || p.menu.is_some() || ctx.dragged_id().is_some() || now < p.osd_until;
        if now < p.osd_until {
            ctx.request_repaint_after(Duration::from_secs_f64(p.osd_until - now));
        }
        let a = ctx.animate_bool_with_time(ui.scope_id().with("osd"), show, 0.25);
        // Also while the controls are hidden: a preview may still be fetching.
        if let Some(th) = &p.thumbs {
            th.set_spare(can_spare(st.pos, st.dur, st.cached_to, st.buffering));
        }
        let early = self.switches.early_cursor && tv.is_none() && !st.paused && !st.buffering
            && focused.is_none() && p.menu.is_none() && ctx.dragged_id().is_none() && !p.panel.help;
        let cursor_until = cursor_deadline(p.osd_until, early);
        if early && now < cursor_until {
            ctx.request_repaint_after(Duration::from_secs_f64(cursor_until - now));
        }
        if !show || (early && now >= cursor_until) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        let held = Cell::new(None);
        // Every control goes through this: shows the keyboard focus and keeps the arrow keys for seek and volume.
        let control = |ui: &egui::Ui, r: &egui::Response, radius: u8| {
            focus_ring(ui, r, radius);
            if r.has_focus() {
                held.set(Some(r.id));
                ui.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
            }
        };
        if a > 0.01 {
            let paint = ui.painter().clone().with_layer_id(ui.layer_id());
            // Dim the overlay independently of the video and the active menu.
            let a = if self.switches.cinema { a * 0.55 } else { a };
            let white = Color32::WHITE.gamma_multiply(a);
            // Black fades behind the top bar and the bottom controls, so white controls stay readable on bright video.
            let fade = |top: f32, bottom: f32, alpha: [f32; 2]| {
                let r = egui::Rect::from_x_y_ranges(rect.x_range(), top..=bottom);
                let c = |al: f32| Color32::from_black_alpha((al * a) as u8);
                let mut m = egui::Mesh::default();
                for (v, al) in [(r.left_top(), alpha[0]), (r.right_top(), alpha[0]), (r.left_bottom(), alpha[1]), (r.right_bottom(), alpha[1])] {
                    m.colored_vertex(v, c(al));
                }
                m.add_triangle(0, 1, 2);
                m.add_triangle(1, 2, 3);
                paint.add(m);
            };
            fade(rect.top(), rect.top() + 120.0, [204.0, 0.0]);
            fade(rect.bottom() - 180.0, rect.bottom(), [0.0, 204.0]);
            // For light and shadow, which have no color to fade.
            let mut faded = paint.clone();
            faded.multiply_opacity(a);
            let knob = |at: egui::Pos2, size: f32, rim: Color32| {
                faded.add(Surface { fill: [Color32::WHITE; 2], rim, depth: Depth::raised(255), dark: true }.shape(&ctx, egui::Rect::from_center_size(at, vec2(size, size)), size / 2.0));
            };
            let groove = |track: egui::Rect| {
                faded.rect_filled(track, 2, Color32::from_white_alpha(89));
                faded.add(relief(&ctx, track, 2.0, Depth::Groove, true));
            };
            // Keep the open panel's button highlighted while the pointer is in the panel.
            // Its `id` stays while the label changes, or pressing it would lose the keyboard focus.
            let icon = |ui: &mut egui::Ui, id: &str, c: egui::Pos2, glyph: &str, label: &str, selected: bool| {
                let (r, highlight) = player_button(ui, egui::Rect::from_center_size(c, vec2(56.0, 56.0)), id, label);
                control(ui, &r, 8);
                if highlight || selected {
                    paint.rect_filled(r.rect, 8, Color32::from_white_alpha((26.0 * a) as u8));
                }
                paint.text(c, egui::Align2::CENTER_CENTER, glyph, icon_font(glyph, 26.0), white);
                r
            };
            // Top bar: back chevron + title on the left, full screen on the right.
            back |= icon(ui, "back", rect.min + vec2(44.0, 46.0), icons::CARET_LEFT, tr("Back to browse"), false).clicked();
            // Truncated with an ellipsis so a long title stops short of the buttons.
            let mut job = egui::text::LayoutJob::simple_singleline(p.title.clone(), egui::FontId::proportional(17.0), white);
            job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 82.0 - 288.0).max(0.0));
            let title = paint.layout_job(job);
            paint.galley(rect.min + vec2(82.0, 46.0 - title.size().y / 2.0), title, white);
            if icon(ui, "shortcuts", pos2(rect.right() - 180.0, rect.top() + 46.0), icons::QUESTION, tr("Keyboard shortcuts"), false).on_hover_text(tr("Keyboard shortcuts")).clicked() {
                quick = Some(Quick::Help);
            }
            // Without windows of its own (egui's tests) there is no mini player.
            mini = !ctx.embed_viewports() && icon(ui, "mini", pos2(rect.right() - 116.0, rect.top() + 46.0), icons::PICTURE_IN_PICTURE, tr("Mini player"), false).clicked();
            let queue_at = pos2(rect.right() - 244.0, rect.top() + 46.0);
            if icon(ui, "queue", queue_at, icons::QUEUE, tr("Queue"), queue_open).clicked() {
                p.menu = if queue_open { None } else { Some(Menu::Queue) };
            }
            count_badge(ui, queue_at + vec2(15.0, -13.0), queue_len, a);
            if queue_open {
                egui::Area::new(ui.scope_id().with("queue menu")).order(egui::Order::Foreground).pivot(egui::Align2::RIGHT_TOP).fixed_pos(pos2(rect.right() - 24.0, rect.top() + 84.0)).show(&ctx, |ui| {
                    dark_panel(ui, MENU_RADIUS, egui::Margin::symmetric(12, 14), |ui| {
                        ui.set_width((rect.width() - 72.0).min(400.0));
                        ui.label(RichText::new(tr("Queue")).size(17.0).family(bold()).color(Color32::WHITE));
                        ui.add_space(6.0);
                        // Clear of the seek bar, and of the up-next card in a tall window.
                        queue_act = queue_list(ui, &queue, &self.queue_files, (rect.height() - 330.0).clamp(80.0, 400.0));
                    });
                });
            }
            toggle_fs |= icon(ui, "full screen", pos2(rect.right() - 52.0, rect.top() + 46.0), if fs { icons::ARROWS_IN } else { icons::ARROWS_OUT }, if fs { tr("Exit full screen") } else { tr("Full screen") }, false).clicked();

            // Seek bar between elapsed and total time: thin track, purple progress and knob; drag or click to seek.
            let font = egui::FontId::proportional(15.0);
            let by = rect.bottom() - 84.0;
            let bar = egui::Rect::from_min_max(pos2(rect.left() + 100.0, by - 12.0), pos2(rect.right() - 100.0, by + 12.0));
            let r = ui.interact(bar, seek_id, Sense::click_and_drag());
            control(ui, &r, 6);
            match slider_node(ui, &r, tr("Seek"), st.pos, st.dur, trf!("{pos} of {total}", pos = fmt_time(st.pos), total = fmt_time(st.dur))) {
                Some(SliderMove::By(n)) => seek = Some((n * self.seek_steps[0] as f64, true)),
                Some(SliderMove::To(t)) => seek = Some((t, false)),
                None => {}
            }
            let at = |x: f32| (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) as f64) * st.dur;
            if (r.dragged() || r.drag_started()) && st.dur > 0.0 {
                p.scrub = r.interact_pointer_pos().map(|q| at(q.x));
            }
            if let Some(t) = (r.clicked() || r.drag_stopped()).then(|| r.interact_pointer_pos().map(|q| at(q.x)).or(p.scrub)).flatten() {
                seek = Some((t, false));
            }
            if !r.dragged() {
                p.scrub = None;
            }
            let pos = p.scrub.unwrap_or(st.pos);
            let frac = if st.dur > 0.0 { (pos / st.dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
            let hot = r.hovered() || r.dragged();
            let th = motion::ease_to(&ctx, r.id.with("h"), if hot { 6.0 } else { 4.0 }, if self.reduce_motion { 0.0 } else { 0.1 });
            let track = egui::Rect::from_center_size(bar.center(), vec2(bar.width(), th));
            groove(track);
            let buf = buffered_frac(pos, st.cached_to, st.dur);
            paint.rect_filled(egui::Rect::from_min_size(track.min, vec2(track.width() * buf, th)), 2, Color32::from_white_alpha(128).gamma_multiply(a));
            paint.rect_filled(egui::Rect::from_min_size(track.min, vec2(track.width() * frac, th)), 2, accent(ui.ctx()).gamma_multiply(a));
            if self.switches.chapter_marks {
                for (t, _) in st.chapters.iter().filter(|(t, _)| *t > 0.0 && *t < st.dur) {
                    let x = track.left() + track.width() * (t / st.dur) as f32;
                    paint.rect_filled(egui::Rect::from_center_size(pos2(x, track.center().y), vec2(2.0, th + 6.0)), 0, white);
                }
            }
            let playhead = pos2(track.left() + track.width() * frac, track.center().y);
            knob(playhead, if hot { 18.0 } else { 14.0 }, Color32::TRANSPARENT);
            faded.circle_stroke(playhead, if hot { 7.0 } else { 5.0 }, egui::Stroke::new(4.0, accent(ui.ctx())));
            if let Some(t) = p.thumbs.as_ref().and_then(|t| t.take()) {
                p.thumb_missing = matches!(t, player::Thumb::Missing);
                if let player::Thumb::Frame { size, rgba, .. } = t {
                    let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    match &mut p.thumb {
                        Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                        None => p.thumb = Some(ctx.load_texture("seek-preview", img, egui::TextureOptions::LINEAR)),
                    }
                }
            }
            if let Some(h) = r.hover_pos().or(p.scrub.and(r.interact_pointer_pos())).filter(|_| st.dur > 0.0) {
                let mut label_y = bar.top() - 6.0;
                if let (Some(th), [vw, vh]) = (&mut p.thumbs, st.video) && vw > 0 && vh > 0 {
                    // Fits a 192 px box, keeping the video's aspect (portrait too).
                    let side = |a: usize, b: usize| (192 * a / a.max(b)).max(2) & !1;
                    let size = [side(vw, vh), side(vh, vw)];
                    th.request(preview_time(at(h.x), st.dur), size);
                    if p.thumb_missing {
                        ctx.request_repaint_after(Duration::from_secs(1)); // `request` retries while the pointer rests, even when paused
                    }
                    if p.thumb.is_some() || p.thumb_missing {
                        // The previous preview stays up while the next one renders.
                        let s = vec2(size[0] as f32, size[1] as f32);
                        // min/max, not clamp: clamp panics once the window is narrower than the preview.
                        let x = h.x.min(rect.right() - 8.0 - s.x / 2.0).max(rect.left() + 8.0 + s.x / 2.0);
                        let img = egui::Rect::from_center_size(pos2(x, label_y - 28.0 - s.y / 2.0), s);
                        paint.rect_filled(img.expand(2.0), 6, Color32::from_black_alpha((220.0 * a) as u8));
                        match &p.thumb {
                            Some(tex) if !p.thumb_missing => {
                                paint.image(tex.id(), img, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(a));
                            }
                            _ => {
                                paint.text(img.center(), egui::Align2::CENTER_CENTER, tr("Not downloaded yet"), egui::FontId::proportional(13.0), Color32::from_gray(170).gamma_multiply(a));
                            }
                        }
                        label_y = img.bottom() + 24.0;
                    }
                }
                paint.text(pos2(h.x, label_y), egui::Align2::CENTER_BOTTOM, fmt_time(at(h.x)), font.clone(), white);
            } else if let Some(th) = &p.thumbs {
                th.leave();
            }
            paint.text(pos2(rect.left() + 24.0, by), egui::Align2::LEFT_CENTER, fmt_time(pos), font.clone(), white);
            let time_left = self.switches.time_left && st.dur > 0.0;
            let total = if time_left { format!("-{}", fmt_time(st.dur - pos)) } else { fmt_time(st.dur) };
            paint.text(pos2(rect.right() - 24.0, by), egui::Align2::RIGHT_CENTER, total, font, white);
            // Not beside the time under the pointer, which it would run into.
            if time_left && !hot {
                // A TV plays at normal speed, and the 2x of a held key ends with it.
                let speed = if tv.is_some() { 1.0 } else if p.fast { st.speed / 2.0 } else { st.speed };
                let ends = trf!("Ends at {time}", time = ends_at(&jiff::ZonedDateTime::now(), st.dur - pos, speed));
                paint.text(pos2(rect.right() - 24.0, by - 24.0), egui::Align2::RIGHT_CENTER, ends, egui::FontId::proportional(13.0), Color32::from_gray(200).gamma_multiply(a));
                // Paused, the clock moves on without the video.
                ctx.request_repaint_after(Duration::from_secs(5));
            }

            // Control row: play, next episode, volume on the left; audio, subtitles, playback on the right.
            let y = rect.bottom() - 38.0;
            let x = |i: f32| rect.left() + 48.0 + i * 64.0;
            if icon(ui, "pause", pos2(x(0.0), y), if st.paused { icons::PLAY } else { icons::PAUSE }, if st.paused { tr("Play") } else { tr("Pause") }, false).clicked() {
                cmd(&["cycle", "pause"]);
            }
            next = has_next && icon(ui, "next", pos2(x(1.0), y), icons::SKIP_FORWARD, next_label, false).clicked();
            let mut slot = if has_next { 2.0 } else { 1.0 };
            if !st.chapters.is_empty() && chapter_room(slot, rect.width()) {
                for (id, glyph, label, dir) in [("previous chapter", icons::CARET_LINE_LEFT, tr("Previous chapter"), -1), ("next chapter", icons::CARET_LINE_RIGHT, tr("Next chapter"), 1)] {
                    if icon(ui, id, pos2(x(slot), y), glyph, label, false).on_hover_text(label).clicked()
                        && let Some(t) = chapter_target(&st.chapters, st.pos, dir)
                    {
                        seek = Some((t, false));
                    }
                    slot += 1.0;
                }
            }
            let vx = x(slot);
            let vol = icon(ui, "mute", pos2(vx, y), if st.muted || p.volume <= 0.0 { icons::SPEAKER_X } else { icons::SPEAKER_HIGH }, tr("Mute"), false);
            if vol.clicked() {
                cmd(&["cycle", "mute"]);
            }
            let vmax = if p.on_tv { TV_VOLUME_MAX } else { VOLUME_MAX };
            // Volume slider next to the speaker.
            let vbar = egui::Rect::from_min_size(pos2(vx + 36.0, y - 12.0), vec2(volume_width(vx + 36.0, rect.right()), 24.0));
            let vr = ui.interact(vbar, vol_id, Sense::click_and_drag());
            control(ui, &vr, 6);
            match slider_node(ui, &vr, tr("Volume"), p.volume, vmax, if st.muted { tr("Muted").into() } else { format!("{:.0}%", p.volume) }) {
                Some(SliderMove::By(n)) => p.volume += n * 5.0,
                Some(SliderMove::To(v)) => p.volume = v,
                None => {}
            }
            // Not `dragged`: that waits for egui's click-or-drag decision, so a press did nothing until release or 6 px.
            vol_held = vr.is_pointer_button_down_on();
            // `clicked` too: a tap can press and release within one frame.
            // With a pointer: Space on the focused slider counts as a click too, but pauses.
            if let Some(q) = vr.interact_pointer_pos().filter(|_| vol_held || vr.clicked()) {
                p.osd_until = now + CONTROLS_SECONDS;
                p.volume = volume_at((q.x - vbar.left()) / vbar.width(), vmax);
                // The slider shows 0 while muted, so setting a volume also unmutes, even to the value it already had.
                if st.muted {
                    cmd(&["set", "mute", "no"]);
                }
            }
            let vt = egui::Rect::from_center_size(vbar.center(), vec2(vbar.width(), 4.0));
            let vf = if st.muted { 0.0 } else { (p.volume / vmax).clamp(0.0, 1.0) as f32 };
            groove(vt);
            paint.rect_filled(egui::Rect::from_min_size(vt.min, vec2(vt.width() * vf, 4.0)), 2, white);
            knob(pos2(vt.left() + vt.width() * vf, vt.center().y), 14.0, Color32::TRANSPARENT);
            // Audio, subtitles, playback and cast each open their own popover above the button; all but the last are mpv's.
            let menus = [(Menu::Audio, icons::WAVEFORM, tr("Audio")), (Menu::Subtitles, icons::SUBTITLES, tr("Subtitles")), (Menu::Playback, icons::GEAR, tr("Playback")), (Menu::Cast, icons::SCREENCAST, tr("Play on TV"))];
            let menus = &menus[if tv.is_some() { menus.len() - 1 } else { 0 }..];
            let button_x = |i: usize| rect.right() - 52.0 - (menus.len() - 1 - i) as f32 * 64.0;
            for (i, &(m, glyph, label)) in menus.iter().enumerate() {
                if icon(ui, label, pos2(button_x(i), y), glyph, label, p.menu == Some(m)).clicked() {
                    p.menu = if p.menu == Some(m) { None } else { Some(m) };
                    find_tvs = p.menu == Some(Menu::Cast) && self.cast.devices.is_empty();
                }
            }

            if let Some(&(m, _, title)) = menus.iter().find(|x| Some(x.0) == p.menu) {
                let right = rect.right() - 24.0;
                egui::Area::new(ui.scope_id().with(("menu", title))).order(egui::Order::Foreground).pivot(egui::Align2::RIGHT_BOTTOM).fixed_pos(pos2(right, y - 70.0)).show(&ctx, |ui| {
                    dark_panel(ui, MENU_RADIUS, egui::Margin::symmetric(12, 14), |ui| {
                        ui.set_width(300.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new(title).size(17.0).family(bold()).color(Color32::WHITE));
                        // Short windows: the body scrolls under the title instead of the popover running over the controls.
                        // Both bounds: the Area's first-frame size guess would otherwise cap it lower.
                        // 200: the popover's top stays under the top bar, clear of the full screen button.
                        let body = (y - rect.top() - 200.0).max(120.0);
                        egui::ScrollArea::vertical().id_salt("menu_body").max_height(body).min_scrolled_height(body).show(ui, |ui| {
                            if m == Menu::Cast {
                                ui.add_space(8.0);
                                let on = tv.map(|tv| &tv.device);
                                let searching = self.cast.searching;
                                // The panel grows upwards: room for a few TVs from the start keeps rows in place as more are found.
                                ui.scope(|ui| {
                                    ui.set_min_height(3.0 * 38.0);
                                    // The one in use stays listed when a new search misses it.
                                    for d in on.into_iter().chain(self.cast.devices.iter().filter(|d| on.is_none_or(|on| (&on.id, on.addr.ip()) != (&d.id, d.addr.ip())))) {
                                        let selected = on.is_some_and(|on| (&on.id, on.addr.ip()) == (&d.id, d.addr.ip()));
                                        if menu_row(ui, &self.cast.label(d), selected).clicked() && !selected {
                                            cast = Some(Some(d.clone()));
                                        }
                                    }
                                    if self.cast.devices.is_empty() && !searching {
                                        caption(ui, tr("No Chromecast or DLNA TV found. It must be on and on this network, and a firewall on this computer can hide it."));
                                    }
                                });
                                ui.add_space(8.0);
                                find_tvs |= ui.add_enabled_ui(!searching, |ui| Button::secondary(if searching { tr("Searching…") } else { tr("Search again") }).wide().show(ui)).inner.clicked();
                                if on.is_some() {
                                    ui.add_space(8.0);
                                    if Button::secondary(tr("Stop casting")).wide().show(ui).clicked() {
                                        cast = Some(None);
                                    }
                                }
                            } else if m != Menu::Playback {
                                let (kind, prop) = if m == Menu::Audio { ("audio", "aid") } else { ("sub", "sid") };
                                menu_heading(ui, tr("Track"));
                                let tracks: Vec<_> = st.tracks.iter().filter(|t| t.kind == kind).collect();
                                let off = !tracks.iter().any(|t| t.selected);
                                let entries: Vec<_> = (kind == "sub").then_some((None, tr("Off"), off)).into_iter().chain(tracks.iter().filter(|t| !t.secondary).map(|t| (Some(*t), t.label.as_str(), t.selected))).collect();
                                if entries.is_empty() {
                                    caption(ui, tr("No tracks"));
                                }
                                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                    for (track, label, sel) in entries {
                                        if menu_row(ui, label, sel).clicked() {
                                            let v = track.map_or("no".to_string(), |t| t.id.to_string());
                                            cmd(&["set", prop, &v]);
                                            if let Err(e) = p.choices.save_track(&self.db, &mut self.langs, kind, track) {
                                                report(&mut self.error, format!("saving the track choice: {e:#}"));
                                            }
                                        }
                                    }
                                });
                                if kind == "sub" && self.switches.dual_subs {
                                    secondary_tracks(ui, &tracks, &mut cmd);
                                }
                                if kind == "sub" && p.player.subs_hidden() {
                                    caption(ui, tr("Hidden: the audio is in this language. Pick the track again to show it."));
                                }
                                if kind == "audio" {
                                    delays.audio += stepper(ui, tr("Audio delay"), &format!("{:+.1}s", delays.audio)) as f64 * 0.1;
                                    if delays.audio != 0.0 && link_button(ui, tr("Reset delay")).clicked() {
                                        delays.audio = 0.0;
                                    }
                                    menu_heading(ui, tr("Volume"));
                                    let t = &mut self.tuning;
                                    let mut save = None;
                                    if switch_row(ui, tr("Even out loud and quiet scenes"), &mut t.normalize).changed() {
                                        save = Some(settings::NORMALIZE.entry(&t.normalize));
                                    }
                                    field_label(ui, tr("Boost"));
                                    chip_row(ui, |ui| {
                                        for (name, db) in BOOSTS {
                                            if chip(ui, tr(name), t.boost == db, egui::Role::RadioButton).clicked() {
                                                t.boost = db;
                                                save = Some(settings::BOOST.entry(&db));
                                            }
                                        }
                                    });
                                    if save.is_some() {
                                        cmd(&["set", "af", &t.audio_filters()]);
                                    }
                                    // One output is no choice.
                                    if st.audio_devices.len() > 2 {
                                        menu_heading(ui, tr("Output device"));
                                        for (name, label) in &st.audio_devices {
                                            let auto = name == AUTO_DEVICE;
                                            let name = if auto { "" } else { name };
                                            if menu_row(ui, if auto { tr("System default") } else { label }, t.audio_device == name).clicked() {
                                                t.audio_device = name.into();
                                                save = Some(settings::AUDIO_DEVICE.entry(&t.audio_device));
                                                if let Err(e) = p.player.set_audio_device(name) {
                                                    report(&mut self.error, e);
                                                }
                                            }
                                        }
                                    }
                                    if let Some((k, v)) = save
                                        && let Err(e) = self.db.set_setting(k, &v)
                                    {
                                        report(&mut self.error, format!("saving {k}: {e:#}"));
                                    }
                                }
                                if kind == "sub" {
                                    ui.add_space(8.0);
                                    if Button::secondary(tr("Load subtitle file")).wide().show(ui).on_hover_text(tr("Or drop the file on the player")).clicked() {
                                        p.panel.sub_open = !p.panel.sub_open;
                                    }
                                    if p.panel.sub_open {
                                        ui.add_space(4.0);
                                        let r = text_field(ui, egui::TextEdit::singleline(&mut p.panel.sub_path).hint_text("/path/to/subtitles.srt").desired_width(f32::INFINITY)).accessible_name(tr("Path of the subtitle file"));
                                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        caption(ui, tr("Or drop the file on the player"));
                                        if secondary_button(ui, tr("Load")).clicked() || enter {
                                            load_sub = Some(p.panel.sub_path.clone());
                                        }
                                    }
                                    menu_heading(ui, tr("Search"));
                                    let s = &mut p.search;
                                    if Button::secondary(if s.open { tr("Hide search") } else { tr("Search subtitles") }).wide().show(ui).clicked() {
                                        s.open = !s.open;
                                        search_req = s.open && s.results.is_empty() && !s.busy;
                                    }
                                    if s.open {
                                        text_field(ui, egui::TextEdit::singleline(&mut s.filter).hint_text(tr("Filter by language or addon")).desired_width(f32::INFINITY)).accessible_name(tr("Filter subtitles"));
                                        let hits = filter_subs(&s.results, &s.filter);
                                        let note = if s.busy { tr("Searching…") } else if hits.is_empty() { tr("No subtitles found") } else { "" };
                                        if !note.is_empty() {
                                            caption(ui, note);
                                        }
                                        egui::ScrollArea::vertical().id_salt("sub_search").max_height(200.0).show(ui, |ui| {
                                            for f in hits {
                                                ui.horizontal(|ui| {
                                                    if secondary_button(ui, tr("Save")).on_hover_text(tr("Save next to the video or in downloads")).clicked() {
                                                        sub_act = Some((true, f.clone()));
                                                    }
                                                    if menu_row(ui, &format!("{} · {}", f.lang, f.addon), false).clicked() {
                                                        sub_act = Some((false, f.clone()));
                                                    }
                                                });
                                            }
                                        });
                                        if !s.status.is_empty() {
                                            caption(ui, &s.status);
                                        }
                                    }
                                    menu_heading(ui, tr("Style"));
                                    style.scale = (style.scale * 10.0).round() / 10.0 + stepper(ui, tr("Size"), &format!("{:.1}x", style.scale)) as f64 * 0.1;
                                    let mut fonts: Vec<_> = SUB_FONTS.iter().map(|(name, font)| (tr(name), self.sub_font == *font)).collect();
                                    // One named in Settings.
                                    let own = self.sub_font.clone();
                                    if !fonts.iter().any(|f| f.1) {
                                        fonts.push((&own, true));
                                    }
                                    if let Some((_, font)) = labelled_chips(ui, tr("Font"), &fonts).and_then(|i| SUB_FONTS.get(i)) {
                                        (self.sub_font, self.font_entry) = ((*font).into(), (*font).into());
                                        if let Err(e) = p.player.set_sub_font(font).and_then(|()| settings::SUB_FONT.set(&self.db, &self.sub_font)) {
                                            report(&mut self.error, format!("setting the subtitle font: {e:#}"));
                                        }
                                    }
                                    swatch_row(ui, tr("Color"), &SUB_COLORS, &mut style.color);
                                    swatch_row(ui, tr("Outline"), &SUB_OUTLINES, &mut style.outline);
                                    style.pos += stepper(ui, tr("Position"), &format!("{}%", style.pos)) as f64 * 5.0;
                                    switch_row(ui, tr("Background box"), &mut style.background);
                                    delays.sub += stepper(ui, tr("Delay"), &format!("{:+.1}s", delays.sub)) as f64 * 0.1;
                                    if delays.sub != 0.0 && link_button(ui, tr("Reset delay")).clicked() {
                                        delays.sub = 0.0;
                                    }
                                }
                                let (i, lang) = if kind == "audio" { (0, &settings::ALANG) } else { (1, &settings::SLANG) };
                                menu_heading(ui, tr("Preferred languages"));
                                let valid = valid_langs(&self.langs[i]);
                                let r = text_field(ui, egui::TextEdit::singleline(&mut self.langs[i]).hint_text("en,eng").desired_width(f32::INFINITY));
                                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, if kind == "audio" { tr("Preferred audio languages") } else { tr("Preferred subtitle languages") }));
                                if let Some(v) = &valid
                                    && r.changed()
                                    && let Err(e) = lang.set(&self.db, v)
                                {
                                    report(&mut self.error, format!("saving {}: {e:#}", lang.key));
                                }
                                // Typing a subtitle language preference turns subtitles back on after a remembered "Off".
                                if kind == "sub"
                                    && r.changed()
                                    && valid_langs(&self.langs[1]).is_some_and(|v| !v.is_empty())
                                    && let Err(e) = settings::SUB_OFF.set(&self.db, &Some(false))
                                {
                                    report(&mut self.error, format!("saving sub_off: {e:#}"));
                                }
                                if valid.is_none() {
                                    error_caption(ui, tr("Use codes like en,eng,pt-BR (max 8)"));
                                }
                            } else {
                                menu_heading(ui, tr("Jump to a time"));
                                ui.horizontal(|ui| {
                                    ui.set_min_height(32.0);
                                    let width = ui.available_width() - 80.0;
                                    let r = text_field(ui, egui::TextEdit::singleline(&mut p.panel.jump).hint_text("1:23:45").desired_width(width)).accessible_name(tr("Jump to a time"));
                                    if std::mem::take(&mut p.panel.focus_jump) {
                                        r.request_focus();
                                        // The panel may still be scrolled down from before.
                                        r.scroll_to_me(Some(Align::Center));
                                    }
                                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    let to = parse_time(&p.panel.jump).filter(|t| *t <= st.dur);
                                    if (ui.add_enabled_ui(to.is_some(), |ui| secondary_button(ui, tr("Go"))).inner.clicked() || enter)
                                        && let Some(t) = to
                                    {
                                        seek = Some((t, false));
                                        p.panel.jump.clear();
                                    }
                                });
                                if !p.panel.jump.trim().is_empty() && parse_time(&p.panel.jump).is_none_or(|t| t > st.dur) {
                                    error_caption(ui, trf!("Type a time up to {total}, like 1:23:45", total = fmt_time(st.dur)));
                                }
                                if let Some(t) = playback_actions(ui, &p.title, p.undo_seek, tv.is_none(), &mut cmd) {
                                    seek = Some((t, false));
                                }
                                if self.switches.bookmarks {
                                    match p.panel.bookmarks.show(ui, &self.db, &p.key, st.pos) {
                                        Ok(Some(at)) => seek = Some((at, false)),
                                        Ok(None) => {}
                                        Err(e) => report(&mut self.error, e),
                                    }
                                }
                                menu_heading(ui, tr("Speed"));
                                chip_row(ui, |ui| {
                                    for sp in SPEEDS {
                                        if chip(ui, &format!("{sp}x"), (st.speed - sp).abs() < 0.01, egui::Role::RadioButton).clicked() {
                                            cmd(&["set", "speed", &sp.to_string()]);
                                            if let Err(e) = p.choices.save_speed(&self.db, &mut self.default_speed, sp) {
                                                report(&mut self.error, format!("saving playback speed: {e:#}"));
                                            }
                                        }
                                    }
                                });
                                menu_heading(ui, &match self.sleep {
                                    Some(Sleep::Timed(t, _)) => trf!("Sleep timer ({n} min left)", n = t.saturating_duration_since(Instant::now()).as_secs().div_ceil(60)),
                                    None | Some(Sleep::End) => tr("Sleep timer").into(),
                                });
                                chip_row(ui, |ui| {
                                    if chip(ui, tr("Off"), self.sleep.is_none(), egui::Role::RadioButton).clicked() {
                                        self.sleep = None;
                                    }
                                    for m in [15u64, 30, 60, 90] {
                                        if chip(ui, &trf!("{m} min", m), matches!(self.sleep, Some(Sleep::Timed(_, c)) if c == m), egui::Role::RadioButton).clicked() {
                                            self.sleep = Some(Sleep::Timed(Instant::now() + Duration::from_secs(m * 60), m));
                                        }
                                    }
                                    if chip(ui, tr("End of episode"), self.sleep == Some(Sleep::End), egui::Role::RadioButton).clicked() {
                                        self.sleep = Some(Sleep::End);
                                    }
                                });
                                menu_heading(ui, tr("Video"));
                                chip_row(ui, |ui| {
                                    for (i, (name, v)) in ASPECTS.iter().enumerate() {
                                        if chip(ui, tr(name), p.aspect == i, egui::Role::RadioButton).clicked() {
                                            p.aspect = i;
                                            cmd(&["set", "video-aspect-override", v]);
                                        }
                                    }
                                });
                                if switch_row(ui, tr("Fill screen (crop)"), &mut p.fill).changed() {
                                    cmd(&["set", "panscan", if p.fill { "1.0" } else { "0.0" }]);
                                }
                                let step = stepper(ui, tr("Zoom"), &if p.zoom == 0 { "0.0".into() } else { format!("{:+.1}", p.zoom as f64 / 10.0) });
                                if step != 0 {
                                    p.zoom = (p.zoom + step).clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
                                    cmd(&["set", "video-zoom", &zoom_value(p.zoom)]);
                                }
                                if p.zoom != 0 && link_button(ui, tr("Reset zoom")).clicked() {
                                    p.zoom = 0;
                                    cmd(&["set", "video-zoom", "0"]);
                                }
                                let turns = ROTATIONS.map(|deg| (format!("{deg}°"), p.panel.rotate == deg));
                                if let Some(i) = labelled_chips(ui, tr("Rotate"), &turns.each_ref().map(|(name, on)| (name.as_str(), *on))) {
                                    p.panel.rotate = ROTATIONS[i];
                                    cmd(&["set", "video-rotate", &ROTATIONS[i].to_string()]);
                                }
                                if switch_row(ui, tr("Deinterlace"), &mut p.panel.deinterlace).changed() {
                                    cmd(&["set", "deinterlace", if p.panel.deinterlace { "yes" } else { "no" }]);
                                }
                                for (label, reset, prop, setting, v) in [(tr("Brightness"), tr("Reset brightness"), "brightness", &settings::BRIGHTNESS, &mut self.tuning.brightness), (tr("Contrast"), tr("Reset contrast"), "contrast", &settings::CONTRAST, &mut self.tuning.contrast)] {
                                    let mut new = *v + 5 * stepper(ui, label, &if *v == 0 { "0".into() } else { format!("{v:+}") });
                                    if *v != 0 && link_button(ui, reset).clicked() {
                                        new = 0;
                                    }
                                    let new = new.clamp(*PICTURE_RANGE.start(), *PICTURE_RANGE.end());
                                    if new != *v {
                                        *v = new;
                                        cmd(&["set", prop, &new.to_string()]);
                                        if let Err(e) = setting.set(&self.db, &new) {
                                            report(&mut self.error, format!("saving {}: {e:#}", setting.key));
                                        }
                                    }
                                }
                                ui.add_space(8.0);
                                if Button::secondary(tr("Copy frame to clipboard")).wide().show(ui).clicked() {
                                    quick = Some(Quick::CopyFrame);
                                }
                                menu_heading(ui, tr("Loop"));
                                chip_row(ui, |ui| {
                                    // A chip, not a switch row: the panel must stay short enough to clear the seek bar at 700 px.
                                    if chip(ui, tr("Repeat"), p.repeat, egui::Role::CheckBox).clicked() {
                                        p.repeat = !p.repeat;
                                        cmd(&["set", "loop-file", if p.repeat { "inf" } else { "no" }]);
                                    }
                                    for (i, (name, prop)) in [("A", "ab-loop-a"), ("B", "ab-loop-b")].into_iter().enumerate() {
                                        let label = p.ab[i].map_or(trf!("Set {name}", name), |t| format!("{name} {t:.0}s"));
                                        if chip(ui, &label, p.ab[i].is_some(), egui::Role::Button).clicked() {
                                            cmd(&["set", prop, &st.pos.to_string()]);
                                            // Keep A before B so the labels match the loop mpv plays.
                                            if set_ab(&mut p.ab, i, st.pos) {
                                                cmd(&["set", "ab-loop-a", &p.ab[0].unwrap_or_default().to_string()]);
                                                cmd(&["set", "ab-loop-b", &p.ab[1].unwrap_or_default().to_string()]);
                                            }
                                        }
                                    }
                                    if secondary_button(ui, tr("Clear")).clicked() {
                                        p.ab = [None; 2];
                                        cmd(&["set", "ab-loop-a", "no"]);
                                        cmd(&["set", "ab-loop-b", "no"]);
                                    }
                                });
                                menu_heading(ui, tr("Advanced"));
                                if switch_row(ui, tr("Hardware decoding"), &mut self.hwdec).changed() {
                                    cmd(&["set", "hwdec", hwdec_value(self.hwdec)]);
                                    if let Err(e) = settings::HWDEC.set(&self.db, &self.hwdec) {
                                        report(&mut self.error, format!("saving hwdec: {e:#}"));
                                    }
                                }
                                let stats = self.shortcuts.key(Action::Stats).map_or(tr("Playback stats").into(), |c| trf!("Playback stats ({key})", key = c.label()));
                                switch_row(ui, &stats, &mut p.stats);
                                ui.add_space(8.0);
                                external = Button::secondary(tr("Open in external player")).wide().show(ui).on_hover_text(trf!("Pause here and open in: {player}", player = self.external_player)).clicked();
                                if stremflix_rs::addon::proxy().is_some() {
                                    caption(ui, tr("The external player doesn't use your proxy."));
                                }
                            }
                        });
                    });
                });
            }
        }
        // Stats overlay: mpv values arrive through observed properties; the torrent line is polled off the UI thread.
        if p.stats && tv.is_none() {
            if let (Some(id), Some(engine), true) = (p.torrent, self.torrent.get(), now >= p.net_next) {
                p.net_next = now + 1.0;
                let (engine, net, ctx, window) = (engine.clone(), p.net.clone(), ctx.clone(), ctx.viewport_id());
                self.rt.spawn(async move {
                    *net.lock().unwrap() = engine.net_stats(id);
                    ctx.request_repaint_of(window);
                });
            }
            ctx.request_repaint_after(Duration::from_secs(1));
            let net = *p.net.lock().unwrap();
            let mut rows = vec![
                (tr("Video"), format!("{} {}x{} @ {:.2} fps", if st.codec.is_empty() { "?" } else { &st.codec }, vw, vh, st.fps)),
                (tr("Hwdec"), if st.hwdec.is_empty() { "no".into() } else { st.hwdec.clone() }),
                (tr("Dropped"), trf!("{output} output, {decoder} decoder", output = st.dropped[0], decoder = st.dropped[1])),
                (tr("Buffer"), format!("{:.1} s", st.cache)),
            ];
            if p.torrent.is_some() {
                rows.push((tr("Peers"), net.map_or("-".into(), |n| n.peers.to_string())));
                rows.push((tr("Speed"), net.map_or("-".into(), |n| trf!("{down} down, {up} up", down = fmt_rate(n.down), up = fmt_rate(n.up)))));
            }
            egui::Area::new(ui.scope_id().with("stats")).order(egui::Order::Foreground).fixed_pos(pos2(rect.left() + 16.0, rect.top() + 72.0)).interactable(false).show(&ctx, |ui| {
                dark_panel(ui, 20.0, egui::Margin::symmetric(16, 12), |ui| {
                    for (k, v) in rows {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{k:<8}")).size(13.0).monospace().color(Color32::from_gray(150)));
                            ui.label(RichText::new(v).size(13.0).monospace().color(Color32::WHITE));
                        });
                    }
                });
            });
        }
        let mut card_shown = false;
        // Up next: in an episode's last 30 s, a card slides in from the right to play the next one.
        if let Some((heading, series, label, img)) = up_next {
            // Needs a duration over 60 s so a short or still-loading stream doesn't show the card at once.
            let open = !p.next_dismissed && !self.attendance.asking && !p.looping() && rect.width() >= 362.0 && st.dur > 60.0 && st.dur - st.pos <= 30.0;
            // It takes its time to come in, but leaves as soon as it is dismissed.
            let (to, time) = if open { (1.0, 0.4) } else { (0.0, 0.2) };
            let t = motion::ease_to(&ctx, ui.scope_id().with("up_next"), to, if self.reduce_motion { 0.1 } else { time });
            card_shown = t > 0.0;
            if t > 0.0 {
                let (slide, opacity) = if self.reduce_motion { (1.0, t) } else { (t, 1.0) };
                let before = ui.opacity();
                ui.multiply_opacity(opacity);
                let size = vec2(480.0f32.min(rect.width() - 64.0).max(330.0), 160.0);
                let card = egui::Rect::from_min_size(pos2(rect.right() - (size.x + 32.0) * slide, rect.bottom() - 130.0 - size.y), size);
                let paint = ui.painter().clone();
                // Swallows clicks on the card so they don't pause the video; the buttons, registered later, win.
                let _ = ui.interact(card, ui.scope_id().with("up_next_card"), Sense::CLICK);
                paint.add(floating(&ctx, card, MENU_RADIUS, true, ui.opacity()));
                // The buttons need 316 px; the still takes the rest (14 px at the narrowest).
                let thumb = egui::Rect::from_min_size(card.min, vec2((size.x - 316.0).clamp(0.0, size.y * 1.05), size.y));
                let left = egui::CornerRadius { nw: MENU_RADIUS as u8, sw: MENU_RADIUS as u8, ne: 0, se: 0 };
                paint.rect_filled(thumb, left, Color32::from_gray(40));
                if let (true, Some(t)) = (thumb.width() > 0.0, img) {
                    egui::Image::from_texture(t).corner_radius(left).uv(cover_uv(thumb, t.size)).paint_at(ui, thumb);
                }
                let x = thumb.right() + 28.0;
                let w = (card.right() - 20.0 - x).max(0.0);
                let line = |sections: &[(&str, egui::FontFamily, Color32)], size: f32, y: f32| {
                    let mut job = egui::text::LayoutJob::default();
                    for (s, family, color) in sections {
                        job.append(s, 0.0, egui::TextFormat::simple(egui::FontId::new(size, family.clone()), *color));
                    }
                    job.wrap = egui::text::TextWrapping::truncate_at_width(w);
                    paint.galley(pos2(x, y), paint.layout_job(job), Color32::WHITE);
                };
                line(&[(heading, bold(), Color32::WHITE), (&series, bold(), Color32::from_gray(170))], 17.0, card.top() + 24.0);
                line(&[(&label, egui::FontFamily::Proportional, Color32::from_gray(225))], 16.0, card.top() + 58.0);
                // Buttons: Dismiss (text) and Watch now (primary), bottom-right.
                let by = card.bottom() - 42.0;
                let watch = egui::Rect::from_center_size(pos2(card.right() - 20.0 - 80.0, by), vec2(160.0, LARGE));
                let dismiss = egui::Rect::from_center_size(pos2(watch.left() - 16.0 - 60.0, by), vec2(120.0, LARGE));
                for (r, glyph, family, text, id) in [(dismiss, icons::X, phosphor(), tr("Dismiss"), "up_next_dismiss"), (watch, icons::PLAY, fill(), tr("Watch now"), "up_next_watch")] {
                    let (resp, highlight) = player_button(ui, r, id, text);
                    let color = if id == "up_next_watch" || highlight { Color32::WHITE } else { Color32::from_gray(150) };
                    if id == "up_next_watch" {
                        paint.add(Tone::play(true).shape(&ctx, r, highlight));
                    } else if highlight {
                        paint.rect_filled(r, 25, Color32::from_white_alpha(20));
                    }
                    control(ui, &resp, 25);
                    let label = paint.layout_no_wrap(text.into(), egui::FontId::proportional(17.0), color);
                    let left = r.center().x - (label.size().x + 30.0) / 2.0;
                    paint.text(pos2(left + 9.0, by), egui::Align2::CENTER_CENTER, glyph, egui::FontId::new(18.0, family), color);
                    paint.galley(pos2(left + 30.0, by - label.size().y / 2.0), label, color);
                    if resp.clicked() {
                        if id == "up_next_watch" { next = true } else { p.next_dismissed = true }
                    }
                }
                ui.set_opacity(before);
            }
        }
        // Skip button while the playhead is in an addon-marked, chapter-named or TheIntroDB intro/recap/credits span.
        // Credits with something queued, or of an episode with a next one, get a button for that instead, hidden while the up-next card shows, after it's dismissed, or while looping.
        if p.skip_done.is_some_and(|e| st.pos >= e) {
            p.skip_done = None;
        }
        let skip = p.skip_spans().filter(|s| !(has_next && s.kind == SkipKind::Credits && (card_shown || p.next_dismissed || p.looping())) && p.skip_done != Some(s.end)).find(|s| s.start <= st.pos && st.pos < s.end);
        let skip = skip.filter(|_| rect.width() >= 250.0);
        // Fades in over the picture, and goes with its span.
        let (to, time) = if skip.is_some() { (1.0, 0.15) } else { (0.0, 0.0) };
        let skip_opacity = motion::ease_to(&ctx, ui.scope_id().with("skip opacity"), to, time);
        if let Some(sk) = skip {
            let to_next = has_next && sk.kind == SkipKind::Credits;
            let label = if to_next { next_label } else { tr(sk.kind.label()) };
            let r = egui::Rect::from_min_size(pos2(rect.right() - 32.0 - 200.0, rect.bottom() - 130.0 - LARGE), vec2(200.0, LARGE));
            let mut paint = ui.painter().clone();
            paint.multiply_opacity(skip_opacity);
            let (resp, highlight) = player_button(ui, r, "skip", label);
            paint.add(Tone::secondary(true).shape(&ctx, r, highlight));
            control(ui, &resp, 25);
            paint.text(r.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(17.0), Color32::WHITE);
            if resp.clicked() && to_next {
                next = true;
            } else if resp.clicked() {
                seek = Some((sk.end, false));
                p.skip_done = Some(sk.end);
            }
        }
        p.control_focus = held.get();
        let style = style.clamped();
        if style != self.sub_style {
            self.sub_style = style;
            if let Err(e) = settings::SUB_STYLE.set(&self.db, &style) {
                report(&mut self.error, e);
            }
            let _ = p.player.apply_sub_style(&style);
        }
        let delays = delays.clamped();
        if delays != p.delays {
            p.delays = delays;
            if let Err(e) = p.player.apply_delays(&delays).and_then(|()| save_delays(&self.db, &p.key, &delays)) {
                report(&mut self.error, e);
            }
        }
        if let Some(typed) = load_sub {
            match subtitle_path(&typed) {
                Ok(path) => match p.add_sub(&path, "") {
                    Ok(()) => (p.panel.sub_open, p.panel.sub_path) = (false, String::new()),
                    Err(e) => report(&mut self.error, e),
                },
                Err(e) => report(&mut self.error, e),
            }
        }
        if p.panel.help && ui_shortcuts(ui, rect, &self.shortcuts) {
            p.panel.help = false;
        }
        p.volume = p.volume.clamp(0.0, if p.on_tv { TV_VOLUME_MAX } else { VOLUME_MAX });
        if p.volume != old_vol {
            cmd(&["set", "volume", &p.volume.to_string()]);
            if st.muted {
                cmd(&["set", "mute", "no"]);
            }
        }
        // Saved on release: a write per step of a drag would stall the UI thread.
        if !vol_held && !p.on_tv && p.volume != self.volume {
            self.volume = p.volume;
            if let Err(e) = settings::VOLUME.set(&self.db, &p.volume) {
                report(&mut self.error, format!("saving volume: {e:#}"));
            }
        }
        if external {
            match open_external(&self.external_player, &p.url, &self.data_dir) {
                Ok(()) => cmds.push(vec!["set".into(), "pause".into(), "yes".into()]),
                Err(e) => report(&mut self.error, format!("{e:#}")),
            }
        }
        if let Some((to, relative)) = seek
            && let Err(e) = p.seek(tv, to, relative)
        {
            report(&mut self.error, e);
        }
        if let Some(path) = shot
            && let Err(e) = p.player.screenshot(&path.to_string_lossy())
        {
            report(&mut self.error, e);
        }
        for c in &cmds {
            let args: Vec<&str> = c.iter().map(String::as_str).collect();
            if let Err(e) = p.command(tv, &args) {
                report(&mut self.error, e);
            }
        }
        let (key, source, title, origin) = (p.key.clone(), p.source.clone(), p.title.clone(), p.origin.clone());
        if let Some((save, f)) = sub_act {
            if save {
                // Beside a local or downloaded video, else in the downloads folder.
                let dir = self.queue.dir().to_path_buf();
                let client = self.client.clone();
                p.search.status = tr("Saving…").into();
                self.spawn(&ctx, async move {
                    let res = async { download::save_for_video(std::path::Path::new(&source), &dir, &title, &f.lang, &client.subtitle_file(&f.url).await?).await }.await;
                    Ok(Msg::SubSaved(res.map_err(|e| format!("{e:#}"))))
                });
            } else if let Err(e) = p.add_sub(&f.url, &f.lang) {
                report(&mut self.error, e);
            }
        }
        if search_req {
            let lookup = origin.as_ref().and_then(|o| self.sub_lookup(o));
            let names: Vec<(String, String)> = lookup.iter().flat_map(|l| &l.addons).map(|u| (u.clone(), self.addons.iter().find(|(x, _)| x == u).map(|(_, m)| m.name.clone()).unwrap_or_default())).collect();
            if let Some(p) = &mut self.player {
                p.search.busy = lookup.is_some();
                p.search.status = if lookup.is_some() { String::new() } else { tr("No subtitle addons for this item").into() };
            }
            if let Some(l) = lookup {
                let client = self.client.clone();
                // Like `hashed_subs`: the stream's hash and file name let OpenSubtitles-style addons match the exact file.
                let extra: Vec<(&str, String)> = [("videoHash", l.hints.video_hash.clone()), ("videoSize", l.hints.video_size.map(|n| n.to_string())), ("filename", l.hints.filename.clone())]
                    .into_iter()
                    .filter_map(|(k, v)| Some((k, v?)))
                    .collect();
                self.spawn(&ctx, async move {
                    let ask = |(u, name): (String, String)| {
                        let (c, k, i, e) = (client.clone(), l.kind.clone(), l.id.clone(), extra.clone());
                        async move { Ok(c.subtitles(&u, &k, &i, &e).await?.into_iter().map(|s| SubFound { addon: name.clone(), lang: s.lang, url: s.url }).collect::<Vec<_>>()) }
                    };
                    let mut found: Vec<SubFound> = concurrently(names, ask).await.into_iter().flatten().flatten().collect();
                    let mut seen = std::collections::HashSet::new();
                    found.retain(|f| seen.insert(f.url.clone()));
                    Ok(Msg::SubSearch(key, found))
                });
            }
        }
        if find_tvs {
            self.find_tvs(&ctx);
        }
        if let Some(device) = cast {
            if let Some(p) = &mut self.player {
                p.menu = None;
            }
            match device {
                Some(d) => self.cast_to(&ctx, d),
                None => self.stop_casting(),
            }
        }
        if toggle_fs {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
        if mini {
            self.mini = true;
            if fs {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            ctx.request_repaint_of(egui::ViewportId::ROOT); // opens it
        }
        if back {
            if fs {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            self.stop_player();
        } else if next {
            self.play_next(&ctx);
        } else {
            if let Some(q) = quick {
                self.quick(&ctx, q);
            }
            if let Some(act) = queue_act {
                self.queue_act(&ctx, act);
            }
            self.ask_still_watching(ui, rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_subtitle_controls_only_change_the_secondary_track() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut tracks = player::parse_tracks(r#"[{"id":1,"type":"sub","title":"Primary","selected":true},{"id":2,"type":"sub","title":"French"},{"id":3,"type":"sub","title":"German"}]"#);
        let mut commands = Vec::new();
        for (label, current) in [("French", None), ("German", Some(2)), ("Off", Some(3))] {
            for t in &mut tracks {
                t.secondary = Some(t.id) == current;
            }
            let rows: Vec<_> = tracks.iter().collect();
            let mut frame = |events| crate::tests::page_frame(&ctx, events, |ui| secondary_tracks(ui, &rows, |args| commands.push(args.join(" "))));
            let seen = frame(vec![]);
            assert!(!seen.contains_key("Primary"));
            let pos = seen[label];
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
            }
        }
        assert_eq!(commands, ["set secondary-sid 2", "set secondary-sid 3", "set secondary-sid no"]);
    }

    #[test]
    fn playback_buttons_restore_the_seek_copy_the_episode_and_step_locally() {
        let ctx = egui::Context::default();
        let title = "Example S1E2 - Pilot";
        let mut commands = Vec::new();
        let mut restore = None;
        let mut copied = Vec::new();
        let mut frame = |events, local| {
            ctx.enable_accesskit();
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                let to = playback_actions(ui, title, Some(42.5), local, |args| commands.push(args.join(" ")));
                restore = to.or(restore);
            });
            out.textures_delta.clear();
            copied.extend(out.platform_output.commands.into_iter().filter_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s),
                _ => None,
            }));
            out.platform_output.accesskit_update.unwrap().nodes
        };
        for label in ["Undo seek", "Copy title", "Previous frame", "Next frame"] {
            let nodes = frame(vec![], true);
            let r = nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().1.bounds().unwrap();
            let pos = pos2(((r.x0 + r.x1) / 2.0) as f32, ((r.y0 + r.y1) / 2.0) as f32);
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }], true);
            }
        }
        assert!(!frame(vec![], false).iter().any(|(_, n)| n.label() == Some("Next frame")));
        assert_eq!(restore, Some(42.5));
        assert_eq!(copied, [title]);
        assert_eq!(commands, ["frame-back-step", "frame-step"]);
    }

    #[test]
    fn player_button_keeps_its_hover_highlight_through_a_long_press() {
        let ctx = egui::Context::default();
        let pos = pos2(50.0, 50.0);
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let frame = |time, events| {
            let mut state = None;
            ctx.run_ui(egui::RawInput { time: Some(time), events, ..Default::default() }, |ui| {
                let (r, highlight) = player_button(ui, egui::Rect::from_center_size(pos, vec2(56.0, 56.0)), "pause", "Pause");
                state = Some((highlight, r.clicked()));
            }).textures_delta.clear();
            state.unwrap()
        };
        assert_eq!(frame(0.0, vec![]), (false, false));
        assert_eq!(frame(0.1, vec![egui::Event::PointerMoved(pos)]), (true, false));
        assert_eq!(frame(0.2, vec![button(true)]), (true, false));
        assert_eq!(frame(4.0, vec![]), (true, false));
        assert!(!frame(4.1, vec![button(false)]).1);
        assert_eq!(frame(4.2, vec![egui::Event::PointerMoved(pos2(120.0, 50.0))]), (false, false));
        assert_eq!(frame(4.3, vec![egui::Event::PointerMoved(pos), button(true)]), (true, false));
        assert_eq!(frame(4.4, vec![button(false)]), (true, true));
    }
}
