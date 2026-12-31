//! Where the open title can play from: the list of its streams, shown on its page and in the pop-up that Play opens
//! when it can't start by itself, because there is a choice to make or nothing to play.

use super::motion::ease_out;
use crate::*;

/// What was clicked in the list of streams.
pub(crate) enum StreamAct {
    /// Index in the original list, before the picker filtered it.
    Pick(usize),
    File(String, String, String, Subs),
    /// The download, its source, headers, file hint and binge group.
    Download(Download, String, Vec<(String, String)>, Option<String>, Option<String>),
    /// Ask the addons: an episode played from its file or saved stream has no list yet.
    Find,
}

enum Act {
    Close,
    Addons,
    Retry,
    Stream(StreamAct),
}

/// Room at the right of the list for its scrollbar.
const SCROLLBAR: i8 = 16;

fn dialog_id() -> egui::Id {
    egui::Id::unique("source_dialog")
}

impl App {
    /// The open title's downloaded file and its streams, each playable and most downloadable.
    pub(crate) fn ui_streams(&mut self, ui: &mut egui::Ui) -> Option<StreamAct> {
        let key = self.play_key()?;
        let file = self.episode.as_ref().and_then(|_| self.local_file(&key.0));
        let (meta, streams, subs) = self.selected.as_ref()?;
        let mut act = None;
        if let Some(path) = &file
            && list_row(ui, 1, tr("Downloaded file").into(), path.clone(), 0.0).clicked()
        {
            act = Some(StreamAct::File(key.0.clone(), key.1.clone(), path.clone(), subs.clone()));
        }
        if streams.is_empty() {
            if self.no_streams.as_ref() == Some(&key.0) {
                muted(ui, tr("No streams found."));
            } else if secondary_button(ui, tr("Show streams")).clicked() {
                act = Some(StreamAct::Find);
            }
        }
        let mut previous = None;
        for (i, index) in self.stream_picker.show(ui, streams).into_iter().enumerate() {
            let s = &streams[index];
            if previous.replace(&s.addon) != Some(&s.addon) && !s.addon.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(&s.addon).size(17.0).family(bold()).color(ui.visuals().weak_text_color()));
            }
            // Under the addon's name, or between two streams.
            ui.add_space(9.0);
            let request = download_request(s);
            let r = stream_row(ui, i + 1, s, if request.is_some() { EPISODE_BUTTON.x + 12.0 } else { 0.0 });
            if let Some((src, headers, hint)) = request {
                // Overlaid like the episode rows' "Mark watched".
                let b = egui::Rect::from_min_size(pos2(r.rect.right() - ROW_END - EPISODE_BUTTON.x, r.rect.center().y - EPISODE_BUTTON.y / 2.0), EPISODE_BUTTON);
                let dl = ui.scope_builder(UiBuilder::new().max_rect(b).layout(Layout::centered_and_justified(egui::Direction::LeftToRight)), |ui| secondary_button(ui, tr("Download"))).inner;
                ui.advance_cursor_after_rect(r.rect);
                if dl.clicked() {
                    let d = download_of(&key.0, key.1.clone(), Some(meta));
                    act = Some(StreamAct::Download(d, src, headers, hint, s.hints.binge_group.clone()));
                    continue;
                }
            }
            if r.clicked() {
                match (s.source(), &s.external_url) {
                    (Some(_), _) => act = Some(StreamAct::Pick(index)),
                    // `external_url` is http(s) only (checked in `parse_streams`).
                    (None, Some(u)) => ui.ctx().open_url(egui::OpenUrl::new_tab(u)),
                    (None, None) => {}
                }
            }
        }
        act
    }

    pub(crate) fn stream_act(&mut self, ctx: &egui::Context, act: StreamAct) {
        match act {
            StreamAct::Pick(index) => {
                let Some((key, title)) = self.play_key() else { return };
                let Some(origin) = self.origin_for(&key, |streams| streams.get(index).cloned()) else { return };
                let Some(source) = origin.stream.as_ref().and_then(Stream::source) else { return };
                let subs = origin.found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
                let nav = Some(self.begin_nav());
                self.start_play(ctx, Request { key, title, source, subs, sleep: None, origin: Some(origin), nav, attempt: Attempt::default() });
            }
            StreamAct::File(key, title, source, subs) => self.play(ctx, key, title, source, subs),
            StreamAct::Download(d, source, headers, hint, group) => {
                self.follow_download(&d, group);
                self.download_stream(ctx, d, source, headers, hint);
            }
            StreamAct::Find => self.look_up(ctx, Autoplay::Off),
        }
    }

    /// Ask the addons again for the streams of the open title or episode.
    fn look_up(&mut self, ctx: &egui::Context, autoplay: Autoplay) {
        if let Some((meta, ..)) = &self.selected {
            self.open_streams(ctx, meta.clone(), self.episode.clone(), autoplay);
        }
    }

    /// Play on the open title's page, or with `choose` the arrow beside it: starts what there is no choice about,
    /// else opens the pop-up. A series plays its next episode.
    pub(crate) fn press_play(&mut self, ctx: &egui::Context, choose: bool) {
        if self.episode.is_none() && !self.episodes.is_empty() {
            return self.play_series(ctx, None, if choose { Start::Choose } else { Start::Ask });
        }
        let (Some((key, title)), Some((_, streams, subs))) = (self.play_key(), &self.selected) else { return };
        let file = self.episode.as_ref().and_then(|_| self.local_file(&key));
        // An episode in progress goes on with its saved stream, like from the series' page.
        let saved = || self.episode.as_ref().and_then(|_| self.resume_source(&self.db.progress(&key).ok()??));
        let has_file = file.is_some();
        if !choose && let Some(source) = file.or_else(saved).or_else(|| only_source(streams)) {
            let subs = subs.clone();
            self.play(ctx, key, title, source, subs);
        } else if !streams.is_empty() || has_file {
            self.choosing = true;
        } else {
            // An episode resumed from its saved stream has no list yet: only a fresh answer can say there is nothing.
            self.look_up(ctx, if choose { Autoplay::Off } else { Autoplay::Only });
            self.choosing = choose;
        }
    }

    /// Whether the pop-up is up. It waits for a title that is still loading, and for the search palette to close.
    pub(crate) fn source_dialog_open(&self) -> bool {
        self.choosing && self.tab == Tab::Home && self.selected.is_some() && self.loading().is_none() && !self.search_open
    }

    /// Ends the pop-up's way out where it is not drawn, or it would go on once the player is left.
    pub(crate) fn skip_source_dialog(ctx: &egui::Context) {
        ctx.animate_bool_with_time(dialog_id(), false, 0.0);
    }

    /// The pop-up over the title's page.
    pub(crate) fn ui_source_dialog(&mut self, ctx: &egui::Context) {
        let open = self.source_dialog_open();
        let id = dialog_id();
        // Runs from where it is when reversed midway.
        let t = ctx.animate_bool_with_time_and_easing(id, open, if open { 0.2 } else { 0.15 }, ease_out);
        if !open && t == 0.0 {
            return;
        }
        let area = egui::Modal::default_area(id).fade_in(false);
        let backdrop = DIM.gamma_multiply(t);
        let act = if open {
            let card = egui::Modal::new(id).area(area).frame(egui::Frame::NONE).backdrop_color(backdrop).show(ctx, |ui| self.source_card(ui, t));
            // The mouse's Back button too: the page leaves it to the pop-up.
            let back = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1));
            let close = (card.should_close() || back).then_some(Act::Close);
            card.inner.or(close)
        } else {
            // On its way out it is only a picture: the page under it takes clicks at once.
            area.interactable(false).show(ctx, |ui| {
                ui.painter().rect_filled(ctx.content_rect(), 0, backdrop);
                ui.disable();
                self.source_card(ui, t)
            });
            None
        };
        let Some(act) = act else { return };
        self.choosing = false;
        ctx.request_repaint();
        match act {
            Act::Close => {}
            Act::Addons => {
                self.store.open = true;
                self.go_tab(Tab::Addons);
            }
            Act::Retry => self.look_up(ctx, Autoplay::Only),
            Act::Stream(act) => {
                let find = matches!(act, StreamAct::Find);
                self.stream_act(ctx, act);
                self.choosing = find;
            }
        }
    }

    /// The card, `t` of the way in: it fades and grows slightly from the center, or only fades with reduced motion.
    fn source_card(&mut self, ui: &mut egui::Ui, t: f32) -> Option<Act> {
        let screen = ui.ctx().content_rect();
        let scale = if self.reduce_motion { 1.0 } else { 0.96 + 0.04 * t };
        let grow = egui::emath::TSTransform::new(screen.center().to_vec2() * (1.0 - scale), scale);
        ui.with_visual_transform(grow, |ui| {
            ui.set_opacity(t);
            dialog(ui, |ui| self.source_choices(ui, screen.size()))
        }).inner
    }

    fn source_choices(&mut self, ui: &mut egui::Ui, screen: egui::Vec2) -> Option<Act> {
        let (key, title) = self.play_key()?;
        let (meta, streams, _) = self.selected.as_ref()?;
        let count = streams.len();
        let nothing = count == 0 && self.episode.as_ref().and_then(|_| self.local_file(&key)).is_none();
        let asked = self.has_stream_addon(meta, self.episode.as_ref());
        ui.set_width((screen.x - 72.0).min(if nothing { 434.0 } else { 712.0 }));
        dialog_height(ui, screen.y);
        let mut act = None;
        if dialog_head(ui, if nothing { tr("Nothing to play yet") } else { tr("Choose a source") }) {
            act = Some(Act::Close);
        }
        ui.add(egui::Label::new(RichText::new(title).size(13.0).color(ui.visuals().weak_text_color())).truncate());
        ui.add_space(12.0);
        if nothing {
            ui.label(if asked {
                tr("Your addons found no streams for this title. Try again later, or add another addon that provides streams.")
            } else {
                tr("None of your addons provides streams for this title. Some addons only list movies and shows; to watch, you also need one that provides streams.")
            });
            ui.add_space(16.0);
            ui.horizontal_wrapped(|ui| {
                if asked && primary_button(ui, tr("Retry")).clicked() {
                    act = Some(Act::Retry);
                }
                // A child-safe profile can't add any.
                if !self.locked() && if asked { secondary_button(ui, tr("Get addons")) } else { primary_button(ui, tr("Get addons")) }.clicked() {
                    act = Some(Act::Addons);
                }
            });
            return act;
        }
        let max = (screen.y * 0.85 - 130.0).max(160.0);
        // Own offset per title and episode.
        let list = egui::ScrollArea::vertical().id_salt(&key).max_height(max).auto_shrink([false, true]).content_margin(egui::Margin { right: SCROLLBAR, ..Default::default() });
        // Reaches into the dialog's margin, so its scrollbar stands beside the play buttons, not over them.
        egui::Frame::NONE.outer_margin(egui::Margin { right: -SCROLLBAR, ..Default::default() }).show(ui, |ui| list.show(ui, |ui| {
            // As tall as the whole list, so filtering it doesn't move the filters from under the pointer.
            ui.set_min_height((80.0 + 76.0 * count as f32).min(max));
            self.ui_streams(ui)
        }).inner).inner.map(Act::Stream).or(act)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::page_frame;

    fn test_app(kind: &str) -> (tempfile::TempDir, App, egui::Context) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        let meta = MetaPreview { id: "a".into(), kind: kind.into(), name: "Title".into(), ..Default::default() };
        app.selected = Some((meta, vec![], vec![]));
        let ctx = egui::Context::default();
        settled(&mut app, &ctx);
        (dir, app, ctx)
    }

    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> HashMap<String, egui::Pos2> {
        page_frame(ctx, events, |ui| {
            app.ui_home(ui);
            app.ui_source_dialog(&ui.ctx().clone());
        })
    }

    /// The controls once the pop-up has finished opening or closing.
    fn settled(app: &mut App, ctx: &egui::Context) -> HashMap<String, egui::Pos2> {
        for _ in 0..30 {
            frame(app, ctx, vec![]);
        }
        frame(app, ctx, vec![])
    }

    fn click(app: &mut App, ctx: &egui::Context, label: &str) {
        let seen = settled(app, ctx);
        let pos = *seen.get(label).unwrap_or_else(|| panic!("no {label:?} in {seen:?}"));
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(app, ctx, vec![button(false)]);
    }

    /// Handles the reply to the lookup that is running.
    fn answer(app: &mut App, ctx: &egui::Context) {
        loop {
            let m = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if matches!(m, Msg::Streams(..)) {
                return app.handle(ctx, m);
            }
        }
    }

    fn stream(name: &str) -> Stream {
        Stream { name: Some(name.into()), url: Some(format!("https://x.example/{name}")), ..Default::default() }
    }

    #[test]
    fn play_asks_when_there_is_a_choice_and_plays_the_pick() {
        let (_dir, mut app, ctx) = test_app("movie");
        app.selected.as_mut().unwrap().1 = vec![stream("one"), stream("two")];
        click(&mut app, &ctx, "Play");
        assert!(settled(&mut app, &ctx).contains_key("Choose a source"));
        assert!(!app.show_streams, "the page stays where it is");
        click(&mut app, &ctx, "Close");
        assert!(!settled(&mut app, &ctx).contains_key("Choose a source"));
        click(&mut app, &ctx, "Play");
        settled(&mut app, &ctx);
        frame(&mut app, &ctx, vec![egui::Event::PointerButton { pos: pos2(1.0, 1.0), button: egui::PointerButton::Extra1, pressed: true, modifiers: egui::Modifiers::NONE }]);
        assert!(!app.choosing, "the mouse's Back button closes it");
        frame(&mut app, &ctx, vec![egui::Event::PointerButton { pos: pos2(1.0, 1.0), button: egui::PointerButton::Extra1, pressed: false, modifiers: egui::Modifiers::NONE }]);
        click(&mut app, &ctx, "Choose source");
        // The covered page lists the same streams, so look only at the pop-up.
        let pop_up = |app: &mut App, events| page_frame(&ctx, events, |ui| app.ui_source_dialog(&ui.ctx().clone()));
        settled(&mut app, &ctx);
        let pos = pop_up(&mut app, vec![])["Play two"];
        for pressed in [true, false] {
            pop_up(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        assert!(!app.choosing);
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.source == "https://x.example/two")));
    }

    #[test]
    fn the_pop_up_grows_with_its_list() {
        let (_dir, mut app, ctx) = test_app("movie");
        let mut height = |count: usize| {
            app.selected.as_mut().unwrap().1 = (0..count).map(|i| stream(&i.to_string())).collect();
            app.choosing = true;
            settled(&mut app, &ctx);
            ctx.memory(|m| m.area_rect(dialog_id())).unwrap().height()
        };
        // The second is taller than the first left the area.
        assert!(height(6) > 550.0);
        assert!(height(12) > 1000.0);
    }

    #[test]
    fn the_scrollbar_leaves_the_play_buttons_free() {
        let (_dir, mut app, ctx) = test_app("movie");
        // More than fit, so the list scrolls.
        app.selected.as_mut().unwrap().1 = (0..80).map(|i| stream(&i.to_string())).collect();
        app.choosing = true;
        settled(&mut app, &ctx);
        let pop_up = |app: &mut App, events| page_frame(&ctx, events, |ui| app.ui_source_dialog(&ui.ctx().clone()));
        let row = pop_up(&mut app, vec![])["Play 3"];
        // The right edge of the row's play button, inside the dialog's margin of 24.
        let pos = pos2(ctx.memory(|m| m.area_rect(dialog_id())).unwrap().right() - 24.0 - 2.0, row.y);
        for pressed in [true, false] {
            pop_up(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.source == "https://x.example/3")));
    }

    #[test]
    fn play_starts_the_only_stream_without_asking() {
        let (_dir, mut app, ctx) = test_app("movie");
        app.selected.as_mut().unwrap().1 = vec![stream("one")];
        click(&mut app, &ctx, "Play");
        assert!(!app.choosing);
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.source == "https://x.example/one")));
    }

    #[test]
    fn with_nothing_to_play_it_says_so_and_leads_to_the_addons() {
        let (_dir, mut app, ctx) = test_app("movie");
        click(&mut app, &ctx, "Play");
        assert!(!settled(&mut app, &ctx).contains_key("Nothing to play yet"), "not before the addons have answered");
        answer(&mut app, &ctx);
        let seen = settled(&mut app, &ctx);
        assert!(seen.contains_key("Nothing to play yet") && !seen.contains_key("Retry"), "no addon to ask again: {seen:?}");
        click(&mut app, &ctx, "Get addons");
        assert!(app.tab == Tab::Addons && app.store.open && !app.choosing);
    }

    #[test]
    fn play_on_a_series_names_and_starts_the_next_episode() {
        let (_dir, mut app, ctx) = test_app("series");
        app.episodes = [1, 2].map(|e| serde_json::from_value(serde_json::json!({"id": format!("a:1:{e}"), "season": 1, "episode": e})).unwrap()).into();
        app.watched_keys.insert("series:a:1:1".into());
        click(&mut app, &ctx, "Play S1E2");
        answer(&mut app, &ctx);
        assert_eq!(app.episode.as_ref().map(|v| v.id.as_str()), Some("a:1:2"));
        assert!(app.choosing, "it has no stream to start");
    }

    #[test]
    fn an_episode_in_progress_goes_on_with_its_stream_also_once_selected() {
        let (_dir, mut app, ctx) = test_app("series");
        app.episodes = vec![serde_json::from_value(serde_json::json!({"id": "a:1:1", "season": 1, "episode": 1})).unwrap()];
        app.db.save_progress(&Progress { key: "series:a:1:1".into(), title: "E1".into(), source: "https://x.example/saved".into(), position: 5.0, duration: 60.0, poster: None }).unwrap();
        app.reload_history();
        for selected in [false, true] {
            assert_eq!(app.episode.is_some(), selected);
            app.press_play(&ctx, false);
            assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.source == "https://x.example/saved")), "selected: {selected}");
        }
        app.handle(&ctx, Msg::OpenFailed(app.nav, String::new())); // the player is left
        let seen = settled(&mut app, &ctx);
        assert!(seen.contains_key("Show streams") && !seen.contains_key("No streams found."), "no addon was asked: {seen:?}");
        app.press_play(&ctx, true);
        answer(&mut app, &ctx);
        assert!(app.source_dialog_open(), "the arrow asks all the same");
        assert!(settled(&mut app, &ctx).contains_key("No streams found."));
    }

    #[test]
    fn back_still_cancels_a_title_that_is_loading() {
        let (_dir, mut app, ctx) = test_app("movie");
        app.press_play(&ctx, true);
        assert!(app.choosing && !app.source_dialog_open(), "nothing is up to take Escape");
        app.go_back();
        assert!(!app.choosing && app.loading().is_none());
    }

    #[test]
    fn a_failed_lookup_leaves_no_pop_up_behind() {
        let (_dir, mut app, ctx) = test_app("movie");
        app.press_play(&ctx, true);
        app.handle(&ctx, Msg::OpenFailed(app.nav, "no streams: HTTP 500".into()));
        assert!(!app.choosing && app.error.is_some());
    }
}
