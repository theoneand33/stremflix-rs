//! The play queue: its buttons and list, and going on to the next item when a video ends.

use crate::*;
use stremflix_rs::play_queue::{Place, PlayQueue, QueueItem, What};

fn queue_feedback() -> super::motion::Transition {
    super::motion::Transition::single(egui::Id::unique("queue addition"))
}

fn add_clicked(r: &egui::Response, queue: &PlayQueue, key: &str) -> bool {
    if r.clicked_by(egui::PointerButton::Primary) && !queue.contains(key) {
        queue_feedback().start(&r.ctx);
    }
    r.clicked()
}

/// Longest wait for a series' episode list: the queued episode plays without it, only with no next one after it.
const EPISODES_WAIT: Duration = Duration::from_secs(5);

/// How often queued files are looked for.
const FILES_EVERY: Duration = Duration::from_secs(3);

/// Which queued files are missing (a drive can be unplugged). Looked up in the background: a dead network share blocks.
#[derive(Default)]
pub(crate) struct QueueFiles {
    missing: std::collections::HashSet<String>,
    busy: bool,
    checked: Option<Instant>,
}

impl QueueFiles {
    pub(crate) fn found(&mut self, missing: std::collections::HashSet<String>) {
        *self = Self { missing, busy: false, checked: Some(Instant::now()) };
    }
}

/// What a click in the queue's list asks for.
pub(crate) enum QueueAct {
    Play(QueueItem),
    /// Exchange two neighbors.
    Swap(String, String),
    Remove(String),
    Clear,
}

/// What a queue menu asks for.
pub(crate) enum QueueChange {
    Add(QueueItem, Place),
    Remove(String),
}

/// What was looked up for a queued title whose turn it is.
pub(crate) struct QueuedStreams {
    pub(crate) origin: Origin,
    /// A series' full meta, unless its episodes were known already.
    pub(crate) meta: Option<Meta>,
    pub(crate) streams: Vec<Stream>,
    pub(crate) subs: Subs,
    /// The stream it was last played from.
    pub(crate) saved: Option<String>,
    pub(crate) sleep: Option<Sleep>,
    /// As in [`Request`].
    pub(crate) nav: Option<u64>,
}

/// A movie, or episode `v` of the series `m`.
pub(crate) fn queued_title(m: &MetaPreview, v: Option<&Video>) -> QueueItem {
    let (key, title) = title_key(m, v);
    QueueItem { key, title, what: What::Title { meta: m.clone(), episode: v.cloned() } }
}

pub(crate) fn queued_file(key: String, title: &str, path: &std::path::Path) -> QueueItem {
    QueueItem { key, title: title.into(), what: What::File { path: path.to_string_lossy().into_owned() } }
}

/// Queue button with a menu that puts `item` in the queue, or takes it out. `large` beside a banner's Play.
pub(crate) fn queue_menu(ui: &mut egui::Ui, large: bool, queue: &PlayQueue, item: impl FnOnce() -> QueueItem) -> Option<QueueChange> {
    let button = Button::secondary(tr("Add to queue")).icon_only(icons::QUEUE);
    let button = if large { button.large() } else { button };
    let change = button.menu(ui, Default::default(), |ui| {
        ui.set_width(220.0);
        let item = item();
        for (icon, label, place) in [(icons::SKIP_FORWARD, tr("Play next"), Place::Next), (icons::QUEUE, tr("Add to queue"), Place::Last)] {
            let r = menu_item(ui, icon, label);
            if add_clicked(&r, queue, &item.key) {
                return Some(QueueChange::Add(item, place));
            }
        }
        (queue.contains(&item.key) && menu_item(ui, icons::X, tr("Remove from queue")).clicked()).then_some(QueueChange::Remove(item.key))
    });
    change.and_then(|c| c.inner)
}

/// The queue's items with their buttons, at most `height` tall.
pub(crate) fn queue_list(ui: &mut egui::Ui, items: &[QueueItem], files: &QueueFiles, height: f32) -> Option<QueueAct> {
    if items.is_empty() {
        caption(ui, tr("The queue is empty. Add movies, episodes or local files with their queue button."));
        return None;
    }
    let mut act = None;
    egui::ScrollArea::vertical().id_salt("queue").max_height(height).min_scrolled_height(height).show(ui, |ui| {
        for (i, item) in items.iter().enumerate() {
            ui.push_id(&item.key, |ui| {
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.0), Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let title = &item.title;
                    if icon_button(ui, icons::X, &trf!("Remove {title} from the queue", title), true).clicked() {
                        act = Some(QueueAct::Remove(item.key.clone()));
                    }
                    let down = items.get(i + 1);
                    if icon_button(ui, icons::CARET_DOWN, &trf!("Move {title} down", title), down.is_some()).clicked() {
                        act = down.map(|d| QueueAct::Swap(item.key.clone(), d.key.clone()));
                    }
                    let up = i.checked_sub(1).map(|i| &items[i]);
                    if icon_button(ui, icons::CARET_UP, &trf!("Move {title} up", title), up.is_some()).clicked() {
                        act = up.map(|u| QueueAct::Swap(item.key.clone(), u.key.clone()));
                    }
                    if icon_button(ui, icons::PLAY, &trf!("Play {title}", title), !files.missing.contains(&item.key)).clicked() {
                        act = Some(QueueAct::Play(item.clone()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // egui shows a cut-off label's full text on hover.
                        ui.add(egui::Label::new(RichText::new(format!("{}.  {title}", i + 1)).size(15.0)).truncate());
                    });
                });
            });
        }
    });
    ui.add_space(4.0);
    if confirm_button(ui, tr("Clear queue"), tr("Clear the queue?"), true, None) {
        act = Some(QueueAct::Clear);
    }
    act
}

impl App {
    /// Whether the profile may see `item`: a child-safe one doesn't when only addons hidden from it have streams for it.
    fn queue_allows(&self, item: &QueueItem) -> bool {
        match &item.what {
            What::Title { meta, episode } if self.locked() => !self.addons_for("stream", &meta.kind, episode.as_ref().map_or(&meta.id, |v| &v.id)).is_empty(),
            _ => true,
        }
    }

    /// The queue as shown.
    pub(crate) fn shown_queue(&self) -> impl Iterator<Item = &QueueItem> {
        self.play_queue.items().iter().filter(|i| self.queue_allows(i))
    }

    /// What follows the playing video, which is still queued itself until its file is open. A trailer is no part of what the user lined up, so nothing follows it.
    pub(crate) fn next_queued(&self) -> Option<&QueueItem> {
        if self.player.as_ref().is_some_and(|p| p.key.starts_with(TRAILER)) {
            return None;
        }
        let opening = self.player.as_ref().filter(|p| p.from_queue).map(|p| &p.key);
        self.shown_queue().find(|i| Some(&i.key) != opening && !self.queue_files.missing.contains(&i.key))
    }

    /// Look again which queued files are there, unless that was done just now.
    pub(crate) fn check_queue_files(&mut self, ctx: &egui::Context) {
        if self.queue_files.busy || self.queue_files.checked.is_some_and(|t| t.elapsed() < FILES_EVERY) {
            return;
        }
        let file = |i: &QueueItem| if let What::File { path } = &i.what { Some((i.key.clone(), path.clone())) } else { None };
        let files: Vec<_> = self.play_queue.items().iter().filter_map(file).collect();
        if files.is_empty() {
            return;
        }
        self.queue_files.busy = true;
        self.spawn(ctx, async move {
            let look = move || files.into_iter().filter(|(_, path)| !std::path::Path::new(path).is_file()).map(|(key, _)| key).collect();
            Ok(Msg::QueueFiles(tokio::task::spawn_blocking(look).await.unwrap_or_default()))
        });
    }

    pub(crate) fn change_queue(&mut self, change: impl FnOnce(&mut PlayQueue)) {
        change(&mut self.play_queue);
        if let Err(e) = settings::PLAY_QUEUE.set(&self.db, &self.play_queue) {
            report(&mut self.error, format!("saving the queue: {e:#}"));
        }
    }

    pub(crate) fn apply_queue_change(&mut self, change: QueueChange) {
        self.change_queue(|q| match change {
            QueueChange::Add(item, place) => q.add(item, place),
            QueueChange::Remove(key) => q.remove(&key),
        });
    }

    pub(crate) fn queue_act(&mut self, ctx: &egui::Context, act: QueueAct) {
        match act {
            QueueAct::Play(item) => self.play_queued(ctx, item),
            QueueAct::Swap(a, b) => self.change_queue(|q| q.swap(&a, &b)),
            QueueAct::Remove(key) => self.change_queue(|q| q.remove(&key)),
            QueueAct::Clear => {
                // Only what is shown: a child-safe profile keeps the items hidden from it.
                let keys: Vec<String> = self.shown_queue().map(|i| i.key.clone()).collect();
                self.change_queue(|q| keys.iter().for_each(|k| q.remove(k)));
            }
        }
    }

    /// The lookup asked at `nav` came to nothing: end its handover, not one to an item picked since, and stop the
    /// torrent that was kept for it.
    pub(crate) fn end_lookup(&mut self, nav: u64) {
        if self.handover.as_ref().is_some_and(|h| h.lookup == Some(nav)) {
            self.end_handover();
            self.release_unused();
        }
    }

    /// Go on to the next queued item; false if there is none.
    pub(crate) fn play_next_queued(&mut self, ctx: &egui::Context) -> bool {
        let Some(item) = self.next_queued().cloned() else { return false };
        self.play_queued(ctx, item);
        true
    }

    /// Leave what is playing, if anything, for `item`. Its window, the TV and the sleep timer go over to it.
    fn play_queued(&mut self, ctx: &egui::Context, item: QueueItem) {
        self.settle_for_next();
        // Also when picked while another next one is still being opened.
        let playing = self.player.is_some() || self.handover.is_some();
        let sleep = self.sleep.or(self.handover.as_ref().and_then(|h| h.sleep));
        let preload = self.preload.take();
        let same_series = |m: &MetaPreview| self.player.as_ref().and_then(|p| p.origin.as_ref()).filter(|o| (&o.meta.kind, &o.meta.id) == (&m.kind, &m.id)).map(|o| o.episodes.clone());
        let known = if let What::Title { meta, .. } = &item.what { same_series(meta) } else { None };
        // It may come from the same torrent, which keeps running until this plays.
        self.end_playback();
        let detached = playing && self.detached(ctx);
        let nav = (!detached).then(|| self.begin_nav());
        // Without a player there is no window and no TV to keep for it.
        self.handover = playing.then(|| Handover { key: item.key.clone(), on_page: !detached, sleep, lookup: nav });
        let QueueItem { key, title, what } = item;
        let item_key = key.clone();
        let (meta, episode) = match what {
            What::File { path } => {
                self.start_play(ctx, Request { key, title, source: path, subs: vec![], sleep, origin: None, nav, attempt: Attempt::default() });
                // It is only a message to the main window, which can be asleep.
                return wake_main(ctx);
            }
            What::Title { meta, episode } => (meta, episode),
        };
        self.rt.spawn_blocking(player::load_mpv);
        if let Some(nav) = nav {
            self.opening = Some((nav, title));
        }
        let id = episode.as_ref().map_or(&meta.id, |v| &v.id).clone();
        let found = preload.filter(|(want, _)| *want == id).and_then(|(_, found)| found);
        let fetch = self.fetch_streams(&meta.kind, &id);
        let saved = self.db.progress(&key).ok().flatten().map(|p| p.source).filter(|s| !s.is_empty());
        // The episode after it, for autoplay once the queue is empty.
        let list = (episode.is_some() && known.is_none()).then(|| self.addons_for("meta", &meta.kind, &meta.id));
        let client = self.client.clone();
        let failed = move |e| match nav {
            Some(nav) => Msg::OpenFailed(nav, e),
            None => Msg::NextFailed(key, e),
        };
        // A child-safe profile plays only what its addons offer, so it needs their answer.
        // A downloaded episode plays from its file, also offline.
        let unlocked = !self.locked();
        let downloaded = episode.is_some() && self.local_file(&item_key).is_some();
        self.spawn_or(ctx, failed, async move {
            let series = async {
                let lookup = client.first_meta(list.as_ref()?, &meta.kind, &meta.id, |m| !m.videos.is_empty());
                tokio::time::timeout(EPISODES_WAIT, lookup).await.ok()?.ok()
            };
            let streams = async {
                match found {
                    Some(f) => Ok(f),
                    None => fetch.await,
                }
            };
            let (mut full, streams) = tokio::join!(series, streams);
            // Saved progress can point to a local download instead of a stream.
            let saved = match saved {
                Some(ref path) if std::path::Path::new(path).is_absolute() && !tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file()) => None,
                other => other,
            };
            // The saved stream plays without the addons, like in Continue Watching.
            let optional = downloaded || (saved.is_some() && unlocked);
            let (streams, subs) = if optional { streams.unwrap_or_default() } else { streams? };
            let mut episodes = known.or_else(|| full.as_mut().map(|m| std::mem::take(&mut m.videos))).unwrap_or_default();
            sort_episodes(&mut episodes);
            let origin = Origin { background: meta.background.clone(), meta, episodes, episode, stream: None, found: None };
            Ok(Msg::QueuedStreams(Box::new(QueuedStreams { origin, meta: full, streams, subs, saved, sleep, nav })))
        });
    }

    /// Play the queued title from the stream it last played from, else like the next episode of a series: from the binge group or
    /// the only stream. Otherwise its page opens for the user to choose.
    pub(crate) fn play_queued_from(&mut self, ctx: &egui::Context, q: QueuedStreams) {
        let QueuedStreams { origin: mut o, meta, mut streams, subs, saved, sleep, nav } = q;
        prefer_quality(&mut streams, &self.quality);
        let (key, title) = o.key();
        match nav {
            Some(nav) if nav != self.nav => return self.end_lookup(nav),
            None if !self.awaits(&key) => return,
            Some(_) => self.opening = None,
            None => {}
        }
        let binge = self.saved_binge(&o.meta);
        let next = next_source(&streams, binge.as_deref());
        // A saved stream the addons no longer offer may have expired: it only saves the user from having to choose.
        let local = o.episode.as_ref().and_then(|_| self.local_file(&key));
        let source = local.or_else(|| match saved {
            Some(s) if streams.iter().any(|x| x.source().as_ref() == Some(&s)) => Some(s),
            saved => next.or(saved.filter(|_| !self.locked())),
        });
        if nav.is_some() || source.is_none() {
            self.open_series_of(&o);
            match meta {
                Some(m) => self.set_details(m),
                None => self.fetch_details(ctx, &o.meta),
            }
        }
        let Some(source) = source else {
            let nav = self.begin_nav();
            // The choice is made on the page, which ends the wait of the player's window and the TV.
            self.handover = None;
            self.show_main_for_player(ctx);
            self.handle(ctx, Msg::Streams(o.meta, o.episode, streams, subs, Autoplay::Next(binge, sleep), nav));
            return self.release_unused();
        };
        o.stream = playback_stream(&streams, &source, binge.as_deref());
        // Without a list, one is fetched if the stream fails.
        o.found = (!streams.is_empty()).then(|| Arc::new((streams.clone(), subs.clone())));
        let nav = nav.map(|_| {
            self.stream_picker = Default::default();
            (self.selected, self.episode) = (Some((o.meta.clone(), streams, subs.clone())), o.episode.clone());
            self.begin_nav()
        });
        self.start_play(ctx, Request { key, title, source, subs, sleep, origin: Some(o), nav, attempt: Attempt::default() });
        wake_main(ctx);
    }

    /// The header's queue button, at `rect`, and the list it opens.
    pub(crate) fn ui_queue_button(&mut self, ui: &mut egui::Ui, rect: egui::Rect, frost: Option<&Frost>) {
        let n = self.shown_queue().count();
        let r = ui.put(rect, |ui: &mut egui::Ui| island_button(ui, icons::QUEUE, tr("Queue"), frost));
        let (t, scale) = queue_feedback().icon(ui.ctx(), self.reduce_motion);
        let center = rect.right_top() + vec2(-7.0, 7.0);
        ui.with_visual_transform(egui::emath::TSTransform::new(center.to_vec2() * (1.0 - scale), scale), |ui| {
            count_badge(ui, center, n, 0.6 + 0.4 * t);
        });
        let popup = egui::Popup::menu(&r).align(egui::RectAlign::BOTTOM_END).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r)) {
            self.check_queue_files(ui.ctx());
        }
        let act = popup.show(|ui| {
            ui.set_width(360.0);
            menu_heading(ui, tr("Queue"));
            let items: Vec<QueueItem> = self.shown_queue().cloned().collect();
            let act = queue_list(ui, &items, &self.queue_files, (ui.ctx().content_rect().height() - 220.0).clamp(120.0, 480.0));
            if matches!(act, Some(QueueAct::Play(_))) {
                ui.close();
            }
            act
        });
        if let Some(act) = act.and_then(|r| r.inner) {
            self.queue_act(ui.ctx(), act);
        }
    }
}

#[test]
fn queue_feedback_requires_a_new_pointer_addition() {
    for (queued, keyboard) in [(false, false), (true, false), (false, true)] {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut queue = PlayQueue::default();
        let item = queued_title(&MetaPreview { kind: "movie".into(), id: "a".into(), ..Default::default() }, None);
        if queued {
            queue.add(item.clone(), Place::Last);
        }
        let mut clicked = false;
        let mut frame = |events| crate::tests::page_frame(&ctx, events, |ui| {
            let r = menu_item(ui, icons::QUEUE, "Add to queue");
            r.request_focus();
            clicked |= add_clicked(&r, &queue, &item.key);
        });
        let pos = frame(vec![])["Add to queue"];
        if keyboard {
            frame(vec![crate::tests::key(egui::Key::Enter)]);
        } else {
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
            }
        }
        assert!(clicked);
        assert_eq!(queue_feedback().progress(&ctx, 0.12).is_some(), !queued && !keyboard);
    }
}
