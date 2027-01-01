//! Home: catalog rows, search results, the banner and an open title's page.

use crate::*;
use crate::widgets::motion::{Transition, ease_out};

// Reset when navigating, so cached art is visible on the very first frame.
// Separate tracks let the poster finish fading in underneath a late backdrop.
fn hero_opacity(ctx: &egui::Context, title: egui::Id, backdrop: bool, poster: bool, reduced: bool) -> (f32, f32) {
    let id = egui::Id::unique("hero_art");
    let frame = ctx.cumulative_frame_nr();
    let continuous = ctx.data_mut(|data| {
        let last = data.get_temp::<(egui::Id, u64)>(id);
        data.insert_temp(id, (title, frame));
        last.is_some_and(|(prev, n)| prev == title && frame <= n + 1)
    });
    let opacity = |id, loaded: bool| {
        let duration = if !continuous || !loaded { 0.0 } else if reduced { 0.1 } else { 0.2 };
        ease_out(ctx.animate_value_with_time(id, if loaded { 1.0 } else { 0.0 }, duration))
    };
    (opacity(id.with("background"), backdrop), opacity(id.with("poster"), poster))
}

/// Title of a row of cards, on their left edge: a card stands in from its slot by half of what it grows on hover.
fn poster_heading(ui: &mut egui::Ui, title: &str) {
    let inset = card_inset(CARD.x) as i8;
    egui::Frame::NONE.inner_margin(egui::Margin { left: inset, ..Default::default() }).show(ui, |ui| row_title(ui, title));
}

impl App {
    pub(crate) fn remember_view(&mut self, meta: &MetaPreview) {
        if !self.switches.viewed {
            return;
        }
        self.viewed_titles.retain(|m| m.kind != meta.kind || m.id != meta.id);
        self.viewed_titles.insert(0, meta.clone());
        self.viewed_titles.truncate(20);
        if let Err(e) = settings::VIEWED_TITLES.set(&self.db, &self.viewed_titles) {
            report(&mut self.error, e);
        }
    }

    fn toggle_pin(&mut self, meta: &MetaPreview) {
        if let Some(i) = self.pins.iter().position(|m| m.kind == meta.kind && m.id == meta.id) {
            self.pins.remove(i);
        } else {
            self.pins.insert(0, meta.clone());
        }
        if let Err(e) = settings::PINS.set(&self.db, &self.pins) {
            report(&mut self.error, e);
        }
    }

    // Episode IDs can be opaque. Only hide a series when all its known episodes are marked.
    pub(crate) fn remember_episodes(&mut self, meta: &MetaPreview, videos: &[Video]) {
        if videos.is_empty() {
            return;
        }
        let key = key::item(&meta.kind, &meta.id);
        let keys: Vec<_> = videos.iter().map(|v| key::item(&meta.kind, &v.id)).collect();
        // Store membership with watch history, even before the filter is enabled.
        // Merely visiting a series must not create history.
        if self.series_keys.get(&key) == Some(&keys)
            || (!self.switches.library_progress && !self.switches.poster_menu && !self.series_keys.contains_key(&key) && !keys.iter().any(|k| self.watched_keys.contains(k)))
        {
            return;
        }
        if let Err(e) = settings::SERIES_KEYS.set_at(&self.db, &key, &keys) {
            report(&mut self.error, e);
        }
        self.series_keys.insert(key, keys);
    }

    pub(crate) fn visible_title(&self, m: &MetaPreview) -> bool {
        !self.switches.hide_watched || self.unwatched(m)
    }

    fn personal_rows(&self) -> impl Iterator<Item = (&'static str, &'static str, &[MetaPreview])> {
        std::iter::once(("pins", tr("Pinned"), self.pins.as_slice()))
            .chain(self.switches.viewed.then_some(("viewed", tr("Recently viewed"), self.viewed_titles.as_slice())))
    }

    fn library_button(&mut self, ui: &mut egui::Ui, meta: &MetaPreview, saved: bool, detail: bool) {
        let check = Transition::new(ui.scope_id().with("save_check"), egui::Id::unique((&meta.kind, &meta.id)));
        let (opacity, scale) = check.icon(ui.ctx(), self.reduce_motion);
        let (icon, label) = match (saved, detail) {
            (true, true) => (icons::CHECK, tr("In library")),
            (true, false) => (icons::CHECK, tr("Remove from library")),
            (false, _) => (icons::PLUS, tr("Add to library")),
        };
        let button = Button::secondary(label).large();
        let button = if detail { button.icon(icon) } else { button.icon_only(icon) };
        let button = if saved { button.icon_look(opacity, scale) } else { button };
        let r = button.show(ui);
        if r.clicked() && self.toggle_saved(meta) && !saved && r.clicked_by(egui::PointerButton::Primary) {
            check.start(ui.ctx());
        }
    }

    /// Prefer the open title, then a visible catalog item, then a personal shelf.
    pub(crate) fn featured(&self) -> Option<MetaPreview> {
        match &self.selected {
            Some((m, ..)) => Some(m.clone()),
            None => self.rows.iter().filter_map(|r| r.page.items.as_ref()).flatten()
                .chain(self.personal_rows().flat_map(|(_, _, items)| items)).find(|m| self.visible_title(m)).cloned(),
        }
    }

    /// Rebuild home rows from installed catalogs: generic Trending/Popular rows first, then the rest.
    pub(crate) fn build_rows(&mut self, ctx: &egui::Context) {
        // A rebuild may also replace the searchable addons and their in-flight replies.
        self.suggestions = None;
        self.new_episodes.clear();
        self.upcoming.clear();
        let cats: Vec<(&String, &String, &CatalogDef)> = self
            .addons
            .iter()
            .filter(|(_, m)| m.has_resource("catalog"))
            .flat_map(|(u, m)| m.catalogs.iter().filter(|c| !c.requires_extra()).map(move |c| (u, &m.name, c)))
            .collect();
        let text = |c: &CatalogDef| format!("{} {}", c.id, c.name.as_deref().unwrap_or("")).to_lowercase();
        // Cinemeta names its popular catalog "top".
        let matches = |c: &CatalogDef, word: &str| text(c).contains(word) || (word == "popular" && c.id == "top");
        let generic = [
            (tr("Trending Movies"), "movie", "trending"),
            (tr("Trending Series"), "series", "trending"),
            (tr("Popular Movies"), "movie", "popular"),
            (tr("Popular Series"), "series", "popular"),
        ];
        let (mut rows, mut used) = (Vec::new(), Vec::new());
        for (title, kind, word) in generic {
            if let Some(i) = (0..cats.len()).find(|&i| !used.contains(&i) && cats[i].2.kind == kind && matches(cats[i].2, word)) {
                used.push(i);
                rows.push((title.to_string(), i));
            }
        }
        for i in (0..cats.len()).filter(|i| !used.contains(i)) {
            let (_, addon, c) = cats[i];
            rows.push((catalog_title(addon, c), i));
        }
        let rows: Vec<Row> = rows
            .into_iter()
            .map(|(title, i)| {
                let (u, _, c) = cats[i];
                Row { title, src: (u.clone(), c.kind.clone(), c.id.clone()), page: Paged::new(c.supports("skip")), error: None }
            })
            .collect();
        let keys: Vec<String> = rows.iter().map(|r| row_key(&r.src)).collect();
        let mut rows: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
        let ordered: Vec<Row> = arrange_rows(&keys, &self.home_order).into_iter().filter_map(|i| rows[i].take()).collect();
        self.home_all = ordered.iter().map(|r| (row_key(&r.src), r.title.clone())).collect();
        self.rows = ordered.into_iter().filter(|r| !self.home_hidden.contains(&row_key(&r.src))).collect();
        self.name_rows();
        for src in self.rows.iter().map(|r| r.src.clone()).collect::<Vec<_>>() {
            self.fetch_row(ctx, src);
        }
        self.fetch_new_episodes(ctx);
        // The addons may have changed.
        self.auto.changed = true;
    }

    /// Title the loaded Home rows: the user's names over the default ones.
    pub(crate) fn name_rows(&mut self) {
        for row in &mut self.rows {
            let key = row_key(&row.src);
            if let Some((_, default)) = self.home_all.iter().find(|(k, _)| *k == key) {
                row.title = row_title_of(&self.home_titles, &key, default);
            }
        }
    }

    /// Ask for the first page of a Home row.
    pub(crate) fn fetch_row(&self, ctx: &egui::Context, src: (String, String, String)) {
        let client = self.client.clone();
        self.spawn(ctx, async move {
            let res = client.catalog(&src.0, &src.1, &src.2, 0).await.map_err(|e| format!("{e:#}"));
            Ok(Msg::Row(src, res))
        });
    }

    /// Ask a meta addon for the episodes of each saved series and keep those released recently. Automatic downloads use the
    /// same lists, so their series are asked for too.
    pub(crate) fn fetch_new_episodes(&mut self, ctx: &egui::Context) {
        // At most 4 meta requests in flight, so a long library doesn't flood the addons.
        let slots = Arc::new(tokio::sync::Semaphore::new(4));
        let mut series: Vec<MetaPreview> = self.saved.iter().filter(|t| t.kind == "series").filter_map(SavedTitle::preview).collect();
        let unsaved: Vec<MetaPreview> = self.auto.series().filter(|m| !series.iter().any(|s| s.id == m.id)).collect();
        series.extend(unsaved);
        self.new_eps_gen += 1;
        self.calendar_pending = series.len();
        self.calendar_failed = false;
        for meta in series {
            let addons = self.addons_for("meta", &meta.kind, &meta.id);
            let (client, tx, ctx, epoch, slots) = (self.client.clone(), self.tx.clone(), ctx.clone(), self.new_eps_gen, slots.clone());
            // Not `spawn`: a series whose meta fails to load just has no row entry.
            self.rt.spawn(async move {
                let Ok(_permit) = slots.acquire_owned().await else { return };
                // Prefer the first populated list, but distinguish a valid empty one from a failed request.
                let mut received = false;
                let result = client.first_meta(&addons, &meta.kind, &meta.id, |m| {
                    received = true;
                    !m.videos.is_empty()
                }).await;
                let videos = received.then(|| result.map(|m| m.videos).unwrap_or_default());
                let _ = tx.send(Msg::NewEpisodes(epoch, meta, videos));
                wake_main(&ctx);
            });
        }
    }

    pub(crate) fn remember_search(&mut self, query: &str) {
        settings::push_history(&mut self.search_history, query);
        self.save_search_history();
    }

    pub(crate) fn save_search_history(&mut self) {
        let r = settings::SEARCH_HISTORY.set(&self.db, &self.search_history);
        if let Err(e) = r {
            report(&mut self.error, e);
        }
    }

    pub(crate) fn search(&mut self, ctx: &egui::Context) {
        let query = self.search.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.remember_search(&query);
        let rows: Vec<Row> = self
            .search_catalogs()
            .into_iter()
            .map(|(title, src)| Row { title, src, page: Paged::default(), error: None })
            .collect();
        if rows.is_empty() {
            report(&mut self.error, tr("no installed addon supports search"));
            return;
        }
        for src in rows.iter().map(|r| r.src.clone()) {
            let (client, query) = (self.client.clone(), query.clone());
            self.spawn(ctx, async move {
                let res = client.search(&src.0, &src.1, &src.2, &query).await.map_err(|e| format!("{e:#}"));
                Ok(Msg::Search(query, src, res))
            });
        }
        self.enter_search(SearchPage { query, rows, failed: Vec::new() });
    }

    /// Searchable catalogs of installed addons: row title and source (addon URL, type, catalog id).
    pub(crate) fn search_catalogs(&self) -> Vec<(String, (String, String, String))> {
        self.addons
            .iter()
            .filter(|(_, m)| m.has_resource("catalog"))
            .flat_map(|(u, m)| m.catalogs.iter().filter(|c| c.searchable()).map(move |c| (catalog_title(&m.name, c), (u.clone(), c.kind.clone(), c.id.clone()))))
            .collect()
    }

    /// Search results: one row per searched catalog, filled in as replies arrive.
    pub(crate) fn ui_search(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let (mut want, mut open, mut quick) = (Vec::new(), None, None);
        let scroll = std::mem::take(&mut self.scroll_top);
        let Some(page) = &self.search_page else { return };
        let heading = browse_heading(ui, trf!("Results for \"{query}\"", query = page.query));
        if scroll {
            scroll_below_header(ui, heading.rect);
        }
        for row in &page.rows {
            match &row.page.items {
                Some(items) if items.is_empty() => continue,
                Some(items) => {
                    poster_heading(ui, &row.title);
                    self.ui_cards(ui, &row.title, &items.iter().collect::<Vec<_>>(), &mut want, &mut open, &mut quick);
                }
                None => {
                    poster_heading(ui, &row.title);
                    ui.spinner();
                }
            }
        }
        if !page.failed.is_empty() && page.rows.iter().all(|r| r.page.items.is_some()) {
            ui.add_space(22.0);
            if retry_row(ui, tr("Search incomplete. Some catalogs could not be reached.")) {
                self.search = page.query.clone();
                self.search(&ctx);
            }
        } else if page.rows.iter().all(|r| r.page.items.as_ref().is_some_and(Vec::is_empty)) {
            ui.add_space(22.0);
            muted(ui, tr("No results."));
        }
        want.sort();
        want.dedup();
        for u in want {
            self.fetch_poster(&ctx, u);
        }
        if let Some((m, autoplay)) = open {
            self.open_meta(&ctx, m, autoplay);
        }
        if let Some(m) = quick {
            self.quick_play(&ctx, m);
        }
    }

    pub(crate) fn ui_home(&mut self, ui: &mut egui::Ui) {
        if self.selected.is_none() && self.search_page.is_some() {
            return self.ui_search(ui);
        }
        let ctx = ui.ctx().clone();
        let (mut want, mut open, mut quick, mut resume) = (Vec::new(), None, None, None);
        let mut remove: Option<String> = None;
        let mut cont = None;
        let mut over = None;
        let mut trailer = None;
        match self.featured() {
            Some(meta) => self.ui_hero(ui, &meta, &mut want, &mut open, &mut over, &mut trailer),
            // History can fill Home even without a catalog.
            None if self.rows.is_empty() && (!self.recent.is_empty() || (!self.switches.hide_watched && !self.watched.is_empty()) || !self.new_episodes.is_empty()) => {}
            None if self.rows.is_empty() => {
                ui.add_space(((ctx.content_rect().height() - 390.0) * 0.35).clamp(0.0, 180.0));
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new((logo(ui.ctx()).id(), vec2(48.0, 48.0))).alt_text("Stremflix"));
                    ui.add_space(14.0);
                    section_heading(ui, "Stremflix");
                    ui.add_space(8.0);
                    muted(ui, if self.locked() { tr("Drop a video here to play it.") } else { tr("Addons provide movies and shows to browse. You can also import from Stremio.") });
                    if !self.locked() {
                        ui.add_space(18.0);
                        if primary_button(ui, tr("Get addons")).clicked() {
                            // Not the Store: it is empty until an addon that lists others is installed.
                            self.store.open = false;
                            self.go_tab(Tab::Addons);
                        }
                    }
                });
                ui.add_space(16.0);
                if centered_form(ui, tr("Video path"), &mut self.video_path, tr("Paste a local video path"), tr("Open video")) {
                    self.open_video_path(&ctx);
                }
                if !self.locked() {
                    ui.vertical_centered(|ui| muted(ui, tr("Or drop a video anywhere to play it.")));
                }
            }
            None if self.rows.iter().all(|row| row.page.items.is_some()) => {
                ui.add_space(40.0);
                muted(ui, tr("No titles available in your Home catalogs."));
                ui.horizontal(|ui| {
                    if secondary_button(ui, tr("Retry")).clicked() {
                        self.build_rows(&ctx);
                    }
                    if !self.locked() && secondary_button(ui, tr("Manage addons")).clicked() {
                        self.go_tab(Tab::Addons);
                    }
                });
            }
            None => {
                ui.add_space(40.0);
                ui.spinner();
            }
        }
        let mut person = None;
        if let Some(d) = self.selected_details()
            && let Some(t) = trailer
            && let Some(src) = t.source()
        {
            // Not `play`: its `nav` bump would drop the title's still-loading streams and episodes.
            let key = format!("{TRAILER}{}", t.yt_id.clone().unwrap_or_default());
            let title = format!("{} - {}", d.name, t.title.as_deref().unwrap_or(tr("Trailer")));
            let _ = self.tx.send(Msg::Play(Request { key, title, source: src.clone(), subs: vec![], sleep: None, origin: None, nav: Some(self.nav), attempt: Attempt::default() }, src, None));
        }
        // The open title's page reads in a centered column, like its banner.
        let col_w = ui.available_width().min(1024.0);
        let mut col = ui.new_child(UiBuilder::new().max_rect(egui::Rect::from_min_size(pos2(ui.cursor().left() + (ui.available_width() - col_w) / 2.0, ui.cursor().top()), vec2(col_w, f32::INFINITY))));
        let ui_outer = &mut *ui;
        let ui = &mut col;
        if let Some((meta, ..)) = &self.selected {
            let pinned = self.pins.iter().any(|m| m.kind == meta.kind && m.id == meta.id);
            // Clear of the banner's edge.
            ui.add_space(12.0);
            let pin = ui.horizontal_wrapped(|ui| {
                let pin = secondary_button(ui, if pinned { tr("Unpin from Home") } else { tr("Pin to Home") }).clicked();
                if secondary_button(ui, tr("Copy title")).clicked() {
                    ctx.copy_text(title_key(meta, self.episode.as_ref()).1);
                }
                pin
            }).inner;
            if pin {
                self.toggle_pin(&meta.clone());
            }
        }
        if let Some(d) = self.selected_details() {
            Self::ui_details(ui, d, &mut person);
        }
        let mut episode = None;
        let mut fresh_click: Option<(MetaPreview, String)> = None;
        let mut toggle: Option<(String, bool)> = None;
        let mut bulk: Option<(Vec<String>, bool)> = None;
        let (mut stream, mut auto) = (None, None);
        let mut queue = None;
        // Movies show their streams; a series shows them once an episode is picked.
        if let Some((.., subs)) = &self.selected
            && let Some(key) = self.play_key()
            && (self.episodes.is_empty() || self.episode.is_some())
        {
            ui.add_space(36.0);
            ui.horizontal(|ui| {
                let r = page_heading(ui, tr("Streams"));
                if std::mem::take(&mut self.show_streams) {
                    scroll_below_header(ui, r.rect);
                }
                let seen = self.watched_keys.contains(&key.0);
                if secondary_button(ui, if seen { tr("Mark unwatched") } else { tr("Mark watched") }).clicked() {
                    toggle = Some((key.0.clone(), !seen));
                }
                // Last and truncated: a long title would push the button out of the window.
                ui.add(egui::Label::new(RichText::new(format!("{}  ·  {}", key.1, if subs.len() == 1 { tr("1 subtitle track").into() } else { trf!("{n} subtitle tracks", n = subs.len()) })).size(13.0).color(ui.visuals().weak_text_color())).truncate());
            });
            ui.add_space(8.0);
            stream = self.ui_streams(ui);
        }
        if let Some((meta, ..)) = &self.selected
            && !self.episodes.is_empty()
        {
            ui.add_space(36.0);
            ui.horizontal(|ui| {
                let r = page_heading(ui, tr("Episodes"));
                if self.episode.is_none() && std::mem::take(&mut self.show_streams) {
                    scroll_below_header(ui, r.rect);
                }
                let mut seasons: Vec<Option<u32>> = self.episodes.iter().map(|v| v.season).collect();
                seasons.dedup();
                dropdown(ui, "season", tr("Season"), season_label(self.season), |ui| {
                    for s in seasons {
                        option_value(ui, &mut self.season, s, &season_label(s));
                    }
                });
                for (season, mark, unmark) in [(Some(self.season), tr("Mark season watched"), tr("Mark season unwatched")), (None, tr("Mark series watched"), tr("Mark series unwatched"))] {
                    let keys: Vec<String> = self.episodes.iter().filter(|v| season.is_none_or(|s| v.season == s)).map(|v| key::item(&meta.kind, &v.id)).collect();
                    let all = keys.iter().all(|k| self.watched_keys.contains(k));
                    if secondary_button(ui, if all { unmark } else { mark }).clicked() {
                        bulk = Some((keys, !all));
                    }
                }
            });
            auto = self.ui_auto(ui, meta).map(|keep| (meta.clone(), keep));
            ui.add_space(8.0);
            let today = date_string(unix_days());
            for v in self.episodes.iter().filter(|v| v.season == self.season) {
                let k = key::item(&meta.kind, &v.id);
                let seen = self.watched_keys.contains(&k);
                let r = episode_row(ui, v, seen, &today, EPISODE_BUTTON.x + SMALL_ICON + 24.0);
                if self.episode.as_ref() == Some(v) {
                    // Same inset and radius as the row's hover fill.
                    ui.painter().rect_stroke(r.rect.shrink(4.0), 8, (2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
                }
                // Overlaid left of the play circle; the topmost widget wins the click.
                let b = egui::Rect::from_min_size(pos2(r.rect.right() - ROW_END - EPISODE_BUTTON.x, r.rect.center().y - EPISODE_BUTTON.y / 2.0), EPISODE_BUTTON);
                let label = if seen { tr("Mark unwatched") } else { tr("Mark watched") };
                let mark = ui.scope_builder(UiBuilder::new().max_rect(b).layout(Layout::centered_and_justified(egui::Direction::LeftToRight)), |ui| secondary_button(ui, label)).inner;
                let q = egui::Rect::from_min_size(b.min - vec2(SMALL_ICON + 8.0, 0.0), vec2(SMALL_ICON, b.height()));
                queue = ui.scope_builder(UiBuilder::new().max_rect(q), |ui| queue_menu(ui, false, &self.play_queue, || queued_title(meta, Some(v)))).inner.or(queue);
                // The overlay moved the cursor to the button's bottom; put it back under the row.
                ui.advance_cursor_after_rect(r.rect);
                if mark.clicked() {
                    toggle = Some((k, !seen));
                } else if r.clicked() {
                    episode = Some((meta.clone(), v.clone()));
                }
            }
        }
        let used = col.min_rect();
        let ui = ui_outer;
        if self.selected.is_some() {
            ui.advance_cursor_after_rect(used);
        }
        if self.selected.is_none() {
            for (salt, title, items) in self.personal_rows() {
                let cards: Vec<_> = items.iter().filter(|m| self.visible_title(m)).collect();
                if !cards.is_empty() {
                    poster_heading(ui, title);
                    self.ui_cards(ui, salt, &cards, &mut want, &mut open, &mut quick);
                }
            }
        }
        if !self.recent.is_empty() {
            poster_heading(ui, tr("Continue Watching"));
            card_strip(ui, "recent", self.recent.len(), |ui, i| {
                let p = &self.recent[i];
                let (r, rect) = card(ui, CARD, &p.title);
                self.paint_poster(ui, &r, rect, &p.poster, &p.title, &mut want);
                if let Some(meta) = self.progress_meta(p) {
                    self.poster_menu(ui, &r, rect, &meta);
                }
                // Unknown duration: no total and no progress bar.
                let at = if p.duration > 0.0 { format!("{} / {}", fmt_time(p.position), fmt_time(p.duration)) } else { fmt_time(p.position) };
                card_caption(ui, &r, &p.title, &at);
                let r = r.on_hover_text(format!("{} ({at})", p.title));
                if p.duration > 0.0 {
                    let frac = (p.position / p.duration).clamp(0.0, 1.0) as f32;
                    let bar = egui::Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 10.0), pos2(rect.right() - 10.0, rect.bottom() - 6.0));
                    ui.painter().rect_filled(bar, 2, Color32::from_gray(90));
                    ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, vec2(bar.width() * frac, bar.height())), 2, accent(ui.ctx()));
                }
                // Corner X, shown like the play button; registered after the card so it takes the click.
                let x = egui::Rect::from_center_size(rect.right_top() + vec2(-18.0, 18.0), vec2(28.0, 28.0));
                let xr = ui.interact(x, r.id.with("remove"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Remove from Continue Watching"));
                xr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Remove {title} from Continue Watching", title = p.title)));
                if r.contains_pointer() || xr.has_focus() {
                    ui.painter().circle_filled(x.center(), 14.0, Color32::from_black_alpha(if xr.hovered() { 210 } else { 140 }));
                    ui.painter().text(x.center(), egui::Align2::CENTER_CENTER, icons::X, egui::FontId::new(16.0, phosphor()), Color32::WHITE);
                }
                // Beside it, for one that has a position to give up.
                let over_at = x.center() - vec2(34.0, 0.0);
                if p.position > 0.0 {
                    let or = ui.interact(egui::Rect::from_center_size(over_at, vec2(28.0, 28.0)), r.id.with("start over"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Start over"));
                    or.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Start {title} over", title = p.title)));
                    if r.contains_pointer() || or.has_focus() {
                        ui.painter().circle_filled(over_at, 14.0, Color32::from_black_alpha(if or.hovered() { 210 } else { 140 }));
                        ui.painter().text(over_at, egui::Align2::CENTER_CENTER, icons::ARROW_COUNTER_CLOCKWISE, egui::FontId::new(16.0, phosphor()), Color32::WHITE);
                    }
                    if or.clicked() {
                        over = Some(p.clone());
                    }
                }
                if xr.clicked() {
                    remove = Some(p.key.clone());
                } else if card_play(ui, &r, rect, &p.title) {
                    cont = Some(p.clone());
                } else if r.clicked() {
                    resume = Some(p.clone());
                }
                r
            });
        }
        let mut fresh: Vec<(&MetaPreview, &Video)> = saved_episode_rows(&self.new_episodes, self.saved.iter().map(|t| t.key.as_str()))
            .filter_map(|(m, vs)| vs.iter().filter(|v| !self.watched_keys.contains(&key::item(&m.kind, &v.id))).max_by_key(|v| (v.released.as_deref().and_then(|d| d.get(..10)), v.season, v.episode)).map(|v| (m, v)))
            .collect();
        fresh.sort_by(|a, b| b.1.released.cmp(&a.1.released));
        if !fresh.is_empty() {
            poster_heading(ui, tr("New Episodes"));
            card_strip(ui, "new_episodes", fresh.len(), |ui, i| {
                let (m, v) = fresh[i];
                let label = format!("{} S{}E{}", m.name, v.season.unwrap_or(0), v.episode.unwrap_or(0));
                let (r, rect) = card(ui, CARD, &label);
                self.paint_poster(ui, &r, rect, &m.poster, &m.name, &mut want);
                self.poster_menu(ui, &r, rect, m);
                card_caption(ui, &r, &m.name, &format!("S{}E{}{}", v.season.unwrap_or(0), v.episode.unwrap_or(0), v.title.as_deref().map(|t| format!(" · {t}")).unwrap_or_default()));
                let r = r.on_hover_text(label);
                if r.clicked() {
                    fresh_click = Some((m.clone(), v.id.clone()));
                }
                r
            });
        }
        if !self.switches.hide_watched && !self.watched.is_empty() {
            poster_heading(ui, tr("Watch It Again"));
            card_strip(ui, "watched", self.watched.len(), |ui, i| {
                let w = &self.watched[i];
                let (r, rect) = card(ui, CARD, &w.title);
                self.paint_poster(ui, &r, rect, &w.poster, &w.title, &mut want);
                let seen = match w.episodes {
                    0 => tr("Watched").into(),
                    1 => tr("1 episode watched").into(),
                    n => trf!("{n} episodes watched", n),
                };
                card_caption(ui, &r, &w.title, &seen);
                let meta = key::split(&w.key).map(|(kind, id)| MetaPreview { id: id.into(), kind: kind.into(), name: w.title.clone(), poster: w.poster.clone(), ..Default::default() });
                if let Some(m) = &meta { self.poster_menu(ui, &r, rect, m); }
                if card_play(ui, &r, rect, &w.title) {
                    quick = meta.clone();
                }
                let hint = format!("{} · {seen}", w.title);
                let r = r.on_hover_text(hint);
                if r.clicked()
                    && let Some(meta) = meta
                {
                    open = Some((meta, false));
                }
                r
            });
        }
        let (mut more, mut retry) = (Vec::new(), Vec::new());
        for row in &self.rows {
            match &row.page.items {
                Some(items) if items.is_empty() => {
                    if let Some(e) = &row.error {
                        poster_heading(ui, &row.title);
                        if load_error(ui, e) {
                            retry.push(row.src.clone());
                        }
                    }
                }
                Some(items) => {
                    let cards: Vec<_> = items.iter().filter(|m| self.visible_title(m)).collect();
                    if cards.is_empty() {
                        more.push(row.src.clone());
                        continue;
                    }
                    poster_heading(ui, &row.title);
                    // By key: the user can give two rows the same title.
                    let near_end = self.ui_cards(ui, &row_key(&row.src), &cards, &mut want, &mut open, &mut quick);
                    if near_end {
                        more.push(row.src.clone());
                    }
                }
                None => {
                    poster_heading(ui, &row.title);
                    card_placeholders(ui);
                }
            }
        }
        for src in retry {
            if let Some(row) = self.rows.iter_mut().find(|r| r.src == src) {
                (row.page, row.error) = (Paged::new(row.page.skippable), None);
                self.home_titles_changed();
            }
            self.fetch_row(&ctx, src);
        }
        for src in more {
            let Some(skip) = self.rows.iter_mut().find(|r| r.src == src).and_then(|r| r.page.next_page(true)) else { continue };
            let client = self.client.clone();
            self.spawn(&ctx, async move {
                let res = client.catalog(&src.0, &src.1, &src.2, skip).await.map_err(|e| format!("{e:#}"));
                Ok(Msg::More(src, skip, res))
            });
        }
        want.sort();
        want.dedup();
        for u in want {
            self.fetch_poster(&ctx, u);
        }
        if let Some((k, on)) = toggle {
            self.set_watched(&k, on);
        }
        if let Some((keys, on)) = bulk {
            self.set_watched_many(&keys, on);
        }
        if let Some(k) = remove {
            match self.db.remove_progress(&k) {
                Ok(gone) => {
                    self.removed = Some((gone, ctx.input(|i| i.time) + 10.0));
                    self.reload_history();
                }
                Err(e) => report(&mut self.error, format!("removing from Continue Watching: {e:#}")),
            }
        }
        if let Some(change) = queue {
            self.apply_queue_change(change);
        }
        if let Some((m, keep)) = auto {
            self.set_auto(&ctx, &m, keep);
        }
        if let Some(act) = stream {
            self.stream_act(&ctx, act);
        }
        if let Some((m, autoplay)) = open {
            self.open_meta(&ctx, m, autoplay);
        }
        if let Some((m, v)) = episode {
            self.open_streams(&ctx, m, Some(v), Autoplay::Only);
        }
        // Load the series page first, so no other series' episode list stays under it.
        if let Some((m, id)) = fresh_click {
            let sid = m.id.clone();
            self.open_meta(&ctx, m, false);
            self.pending = Some((sid, OnEpisodes::Pick(id)));
        }
        if let Some(m) = quick {
            self.quick_play(&ctx, m);
        }
        if let Some(p) = cont {
            self.resume(&ctx, p);
        }
        if let Some(p) = over {
            self.start_over(&ctx, p);
        }
        if let Some(p) = resume {
            self.open_progress(&ctx, p);
        }
        if let Some(name) = person {
            self.search = name;
            self.search(&ctx);
        }
    }

    /// Horizontally scrolling poster cards; a click selects the title.
    /// Returns true when one of the last 3 cards is on screen.
    pub(crate) fn ui_cards(&self, ui: &mut egui::Ui, salt: &str, items: &[&MetaPreview], want: &mut Vec<String>, open: &mut Option<(MetaPreview, bool)>, quick: &mut Option<MetaPreview>) -> bool {
        card_strip(ui, salt, items.len(), |ui, i| {
            let m = items[i];
            let (r, rect) = card(ui, CARD, &m.name);
            self.paint_poster(ui, &r, rect, &m.poster, &m.name, want);
            meta_caption(ui, &r, rect, m);
            self.poster_menu(ui, &r, rect, m);
            if card_play(ui, &r, rect, &m.name) {
                *quick = Some(m.clone());
            }
            let r = r.on_hover_text(card_tip(m));
            if r.clicked() {
                *open = Some((m.clone(), false));
            }
            r
        })
    }

    /// Poster image in `rect`, or the title on a gray card until it loads.
    pub(crate) fn paint_poster(&self, ui: &egui::Ui, r: &egui::Response, rect: egui::Rect, poster: &Option<String>, name: &str, want: &mut Vec<String>) {
        // Only fetch posters of cards that are on screen.
        if ui.is_rect_visible(r.rect) {
            self.paint_poster_art(ui, rect, poster, name, want);
        }
    }

    pub(super) fn paint_poster_art(&self, ui: &egui::Ui, rect: egui::Rect, poster: &Option<String>, name: &str, want: &mut Vec<String>) {
        match self.card_image(poster, want) {
            Some(t) => {
                let opacity = self.card_opacity(ui.ctx(), poster);
                if opacity < 1.0 {
                    card_text(ui, rect, name);
                }
                egui::Image::from_texture(t).alt_text(name).corner_radius(CARD_RADIUS).tint(Color32::WHITE.gamma_multiply(opacity)).paint_at(ui, rect);
            }
            None => card_text(ui, rect, name),
        }
        card_edge(ui, rect);
    }

    /// Edge-to-edge banner under the header: backdrop fading into the page, then the title.
    /// On Home the title, Play and description are centered; on the open title's page they sit left,
    /// with its facts and the Library and Trailer buttons. A clicked trailer goes to `trailer`, a progress to start over to `over`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ui_hero(
        &mut self,
        ui: &mut egui::Ui,
        meta: &MetaPreview,
        want: &mut Vec<String>,
        open: &mut Option<(MetaPreview, bool)>,
        over: &mut Option<Progress>,
        trailer: &mut Option<Stream>,
    ) {
        let detail = self.selected.as_ref().is_some_and(|(m, ..)| m == meta);
        let screen = ui.ctx().content_rect();
        let h = if detail { (screen.height() * 0.7).clamp(440.0, 640.0) } else { (screen.height() * 0.85).clamp(480.0, 900.0) };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        if std::mem::take(&mut self.scroll_top) {
            ui.scroll_to_rect(rect, Some(Align::TOP));
        }
        let (background, logo, genres, runtime, year, rating, trailers) = {
            let d = self.selected_details();
            (
                meta.background.clone().or_else(|| d?.background.clone()),
                d.and_then(|d| d.logo.clone()).or_else(|| meta.logo.clone()),
                d.map(|d| d.genres.clone()).filter(|g| !g.is_empty()).unwrap_or_else(|| meta.genres.clone()),
                d.and_then(|d| d.runtime.clone()).or_else(|| meta.runtime.clone()),
                d.and_then(|d| d.release_info.clone()).or_else(|| meta.release_info.clone()),
                d.and_then(|d| d.imdb_rating.clone()).or_else(|| meta.imdb_rating.clone()),
                d.map(|d| d.trailers.clone()).unwrap_or_default(),
            )
        };
        // Out through the page margins to the window edges, and up under the header.
        let bleed = rect.with_min_x(screen.left()).with_max_x(screen.right());
        let painter = ui.painter().with_clip_rect(bleed.intersect(screen));
        let (dark, bg) = (ui.visuals().dark_mode, ui.visuals().panel_fill);
        painter.rect_filled(bleed, 0, blank_fill(ui));
        // Backdrop first; fall back to the poster when it is missing or rejected.
        let backdrop = self.image(&background, want);
        let poster = if backdrop.is_none() {
            self.image(&meta.poster, want)
        } else {
            // Keep the fallback during the blend without starting a new download.
            meta.poster.as_ref().and_then(|url| self.posters.get(url)).and_then(|p| p.tex.as_ref()).map(egui::load::SizedTexture::from_handle)
        };
        let title = egui::Id::unique((&meta.kind, &meta.id, detail));
        let (bg_alpha, poster_alpha) = hero_opacity(ui.ctx(), title, backdrop.is_some(), poster.is_some(), self.reduce_motion);
        if bg_alpha < 1.0 && let Some(t) = poster {
            painter.image(t.id, bleed, cover_uv(bleed, t.size), Color32::WHITE.gamma_multiply(poster_alpha));
        }
        if let Some(t) = backdrop {
            painter.image(t.id, bleed, cover_uv(bleed, t.size), Color32::WHITE.gamma_multiply(bg_alpha));
        }
        // Darkens towards the foot, faster in its upper part, behind the title and into the page. The header shades the top.
        // Measured from the foot, like the text, so the shade behind the text is the same in a banner of any height.
        // Home's text stands higher than a title page's: a title of two lines starts about 410 up.
        let (from, middle, shade) = if detail { (380.0, 171.0, 0.7) } else { (600.0, 270.0, 0.85) };
        let (from, middle, shade) = (bleed.bottom() - from, bleed.bottom() - middle, bg.gamma_multiply(shade));
        fade(&painter, bleed.with_min_y(from).with_max_y(middle), Color32::TRANSPARENT, shade);
        fade(&painter, bleed.with_min_y(middle), shade, bg);
        let (strong, soft, weak) = (ui.visuals().strong_text_color(), soft(ui), ui.visuals().weak_text_color());
        let kind = title_kind(&meta.kind);
        let title_key = key::item(&meta.kind, &meta.id);
        let in_lib = self.saved.iter().any(|t| t.key == title_key);
        let (mut do_play, mut choose) = (false, false);
        let capped = |text: &str, font: egui::FontId, color, width, rows| {
            let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
            job.wrap.max_rows = rows;
            egui::Label::new(job).wrap()
        };
        if detail {
            let col_w = rect.width().min(1024.0);
            let col = egui::Rect::from_min_max(pos2(rect.center().x - col_w / 2.0, rect.top() + HEADER_H + 16.0), pos2(rect.center().x + col_w / 2.0, rect.bottom() - 40.0));
            ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::bottom_up(Align::LEFT)), |ui| {
                ui.allocate_ui_with_layout(vec2(col_w, LARGE), Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let next = self.episode.as_ref().or_else(|| self.next_up().map(|(v, _)| v));
                    // A narrow window has no room for the episode beside the other buttons.
                    let label = next.filter(|_| col_w >= 640.0).and_then(|v| Some(trf!("Play S{season}E{episode}", season = v.season?, episode = v.episode?)));
                    let (main, arrow) = split_button(ui, label.as_deref().unwrap_or(tr("Play")), tr("Choose source"));
                    (do_play, choose) = (main.clicked(), arrow.clicked());
                    let started = self.play_key().and_then(|(k, _)| self.db.progress(&k).ok().flatten()).filter(|p| p.position > 0.0);
                    if let Some(p) = started
                    {
                        let r = Button::secondary(tr("Start over")).large().icon_only(icons::ARROW_COUNTER_CLOCKWISE).show(ui);
                        if r.clicked() {
                            *over = Some(p);
                        }
                    }
                    self.library_button(ui, meta, in_lib, true);
                    // One button: addons often send several trailers under the title's own name.
                    match trailers.as_slice() {
                        [] => {}
                        [t] => {
                            let r = Button::secondary(tr("Trailer")).large().icon(icons::PLAY).show(ui);
                            if r.clicked() {
                                *trailer = Some(t.clone());
                            }
                        }
                        many => {
                            let r = Button::secondary(tr("Trailers")).large().icon(icons::PLAY).show(ui);
                            menu(egui::Popup::menu(&r), |ui| {
                                ui.set_width(200.0);
                                for (i, t) in many.iter().enumerate() {
                                    let name = match t.title.as_deref() {
                                        Some(title) if title != meta.name => title.to_string(),
                                        _ => trf!("Trailer {n}", n = i + 1),
                                    };
                                    if menu_item(ui, icons::PLAY, &name).clicked() {
                                        *trailer = Some(t.clone());
                                    }
                                }
                            });
                        }
                    }
                    self.list_menu(ui, meta);
                    self.title_queue_menu(ui, meta);
                });
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if let Some(r) = &rating {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(RichText::new(icons::STAR).family(fill()).size(14.0).color(Color32::from_rgb(250, 204, 21)));
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.label(RichText::new(r).size(14.0).family(bold()).color(if dark { Color32::from_rgb(74, 222, 128) } else { Color32::from_rgb(20, 107, 61) }));
                    }
                    for fact in [&year, &runtime].into_iter().flatten() {
                        ui.label(RichText::new(fact).size(14.0).color(soft));
                    }
                    tag(ui, kind);
                    if !genres.is_empty() {
                        ui.add(egui::Label::new(RichText::new(genres.join(", ")).size(14.0).color(weak)).truncate());
                    }
                });
                ui.add_space(18.0);
                match self.image(&logo, want) {
                    Some(t) => ui.add(egui::Image::from_texture(t).alt_text(&meta.name).max_height(110.0).max_width(col_w.min(520.0))),
                    None => ui.add(capped(&meta.name, egui::FontId::new(44.0, bold()), strong, col_w * 0.8, 2)),
                };
            });
        } else {
            let col_w = (rect.width() - 32.0).min(640.0);
            let col = egui::Rect::from_min_max(pos2(rect.center().x - col_w / 2.0, rect.top() + HEADER_H + 16.0), pos2(rect.center().x + col_w / 2.0, rect.bottom() - if screen.width() >= 768.0 { 102.0 } else { 56.0 }));
            ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::bottom_up(Align::Center)), |ui| {
                let muted = if dark { MUTED } else { weak };
                let facts: Vec<&String> = [&year, &runtime].into_iter().flatten().collect();
                if !facts.is_empty() {
                    ui.label(RichText::new(facts.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" · ")).size(12.0).color(muted));
                }
                ui.add_space(14.0);
                if let Some(d) = &meta.description {
                    // Laid out here: a Label given text would wrap it to the whole column.
                    let mut job = egui::text::LayoutJob::simple(d.clone(), egui::FontId::proportional(14.0), if dark { weak } else { soft }, col_w.min(448.0));
                    job.sections[0].format.line_height = Some(22.0);
                    (job.wrap.max_rows, job.halign) = (2, Align::Center);
                    ui.add(egui::Label::new(ui.painter().layout_job(job)));
                }
                ui.add_space(14.0);
                let row_w = split_button_width(ui, tr("Play")) + if meta.kind == "series" { 2.0 } else { 3.0 } * (12.0 + LARGE);
                ui.allocate_ui_with_layout(vec2(row_w, LARGE), Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (main, arrow) = split_button(ui, tr("Play"), tr("Choose source"));
                    (do_play, choose) = (main.clicked(), arrow.clicked());
                    self.library_button(ui, meta, in_lib, false);
                    self.list_menu(ui, meta);
                    self.title_queue_menu(ui, meta);
                });
                ui.add_space(18.0);
                let line: Vec<&str> = std::iter::once(kind).chain(genres.iter().take(2).map(String::as_str)).collect();
                ui.add(egui::Label::new(RichText::new(line.join(" · ")).size(14.0).color(soft)).truncate());
                ui.add_space(14.0);
                let r = match self.image(&logo, want) {
                    Some(t) => ui.add(egui::Image::from_texture(t).alt_text(&meta.name).max_height(if screen.width() >= 768.0 { 144.0 } else { 112.0 }).max_width(col_w.min(448.0)).sense(Sense::click())),
                    None => ui.add(capped(&meta.name, egui::FontId::new(53.0, bold()), strong, col_w, 2).sense(Sense::click())),
                };
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("More info")).clicked() {
                    *open = Some((meta.clone(), false));
                }
            });
        }
        // Bottom-up content ends above the bottom fade. Keep the next row below the full banner.
        ui.advance_cursor_after_rect(rect);
        if do_play || choose {
            let ctx = ui.ctx().clone();
            if self.selected.as_ref().is_some_and(|(m, ..)| m == meta) {
                self.press_play(&ctx, choose);
            } else if choose {
                self.poster_action(&ctx, meta.clone(), super::poster_menu::Action::Choose);
            } else {
                *open = Some((meta.clone(), true));
            }
        }
    }

    /// The banner's queue button. A series has none: its episodes are queued one by one.
    fn title_queue_menu(&mut self, ui: &mut egui::Ui, meta: &MetaPreview) {
        if meta.kind != "series"
            && let Some(change) = queue_menu(ui, true, &self.play_queue, || queued_title(meta, None))
        {
            self.apply_queue_change(change);
        }
    }

    /// The open title's page under its banner: description beside its facts (director, genres, links), then the cast.
    /// A clicked cast or director name goes to `search`.
    pub(crate) fn ui_details(ui: &mut egui::Ui, d: &Meta, search: &mut Option<String>) {
        ui.add_space(32.0);
        let (soft, weak) = (soft(ui), ui.visuals().weak_text_color());
        let facts_w = if ui.available_width() > 720.0 { 280.0 } else { ui.available_width() };
        let mut facts = |ui: &mut egui::Ui| {
            let heading = |ui: &mut egui::Ui, t: &str| {
                ui.label(RichText::new(t).size(13.0).color(weak));
            };
            if !d.director.is_empty() {
                heading(ui, tr("Director"));
                ui.horizontal_wrapped(|ui| {
                    // Flush: the separators carry their own spaces.
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (i, person) in d.director.iter().enumerate() {
                        if i > 0 {
                            ui.label(RichText::new(", ").size(15.0).color(soft));
                        }
                        if ui.link(RichText::new(person).size(15.0).color(soft)).on_hover_text(trf!("Search for {name}", name = person)).clicked() {
                            *search = Some(person.clone());
                        }
                    }
                });
                ui.add_space(14.0);
            }
            if !d.genres.is_empty() {
                heading(ui, tr("Genre"));
                chip_row(ui, |ui| {
                    for g in &d.genres {
                        tag(ui, g);
                    }
                });
                ui.add_space(14.0);
            }
            if !d.links.is_empty() {
                heading(ui, tr("Links"));
                ui.horizontal_wrapped(|ui| {
                    for l in &d.links {
                        // `links` holds only http(s) URLs (checked in `parse_meta`).
                        ui.hyperlink_to(&l.name, &l.url).on_hover_text(format!("{}: {}", l.category, l.url));
                    }
                });
            }
        };
        let description = |ui: &mut egui::Ui| {
            if let Some(text) = &d.description {
                ui.label(RichText::new(text).size(15.5).color(soft).line_height(Some(24.0)));
            }
        };
        if facts_w < ui.available_width() {
            ui.horizontal_top(|ui| {
                let w = ui.available_width() - facts_w - 36.0 - 2.0 * ui.spacing().item_spacing.x;
                ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(w);
                    description(ui);
                });
                ui.add_space(36.0);
                ui.allocate_ui_with_layout(vec2(facts_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(facts_w);
                    facts(ui);
                });
            });
        } else {
            description(ui);
            ui.add_space(20.0);
            facts(ui);
        }
        if !d.cast.is_empty() {
            ui.add_space(32.0);
            ui.label(heading_text(ui, tr("Cast"), 18.0));
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
                for name in &d.cast {
                    if person(ui, name).on_hover_text(trf!("Search for {name}", name)).clicked() {
                        *search = Some(name.clone());
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_banner_text_reads_over_any_picture() {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        let meta = MetaPreview { kind: "movie".into(), id: "a".into(), name: "A title long enough to take two lines".into(), description: Some("A description that is long enough to take two lines of the banner as well, like most of them.".into()), genres: vec!["Drama".into()], release_info: Some("2024".into()), ..Default::default() };
        // The worst picture for each theme's text.
        for (light_theme, picture) in [(false, Color32::WHITE), (true, Color32::BLACK)] {
            let (_dir, mut app) = crate::tests::test_app();
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            apply_theme(&ctx, light_theme, ACCENTS[0].1);
            let input = || egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))), ..Default::default() };
            let mut frame = || {
                let mut out = ctx.run_ui(input(), |ui| app.ui_hero(ui, &meta, &mut vec![], &mut None, &mut None, &mut None));
                out.textures_delta.clear();
                out.shapes
            };
            frame();
            let shapes = frame();
            // The two fades: untextured meshes over the whole width.
            let fades: Vec<_> = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.texture_id == egui::TextureId::default() && m.vertices.len() == 4 && m.calc_bounds().width() >= 1280.0 => Some(m),
                _ => None,
            }).collect();
            assert_eq!(fades.len(), 2);
            for (text, least) in [(meta.name.as_str(), 3.0), ("Movie · Drama", 4.5), (meta.description.as_deref().unwrap(), 4.5), ("2024", 4.5)] {
                let (y, rows, ink) = shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some((t.visual_bounding_rect().top(), t.galley.rows.len(), t.galley.job.sections[0].format.color)),
                    _ => None,
                }).unwrap_or_else(|| panic!("no {text:?}"));
                assert_eq!(rows, if text.len() > 20 { 2 } else { 1 }, "{text:?}");
                let behind = fades.iter().filter(|m| m.calc_bounds().y_range().contains(y)).fold(picture, |under, m| {
                    let area = m.calc_bounds();
                    under.blend(m.vertices[0].color.lerp_to_gamma(m.vertices[2].color, (y - area.top()) / area.height()))
                });
                let (a, b) = (light(behind), light(ink));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= least, "light theme {light_theme}: {text:?} in {ink:?} on {behind:?} is {ratio}");
            }
        }
    }

    #[test]
    fn only_late_artwork_fades_and_the_poster_stays_underneath() {
        for reduced in [false, true] {
            let ctx = egui::Context::default();
            let frame = |time, title, loaded, poster| {
                let mut opacity = (0.0, 0.0);
                let input = egui::RawInput { time: Some(time), ..Default::default() };
                ctx.run_ui(input, |ui| {
                    opacity = hero_opacity(ui.ctx(), egui::Id::unique(title), loaded, poster, reduced);
                }).textures_delta.clear();
                opacity
            };
            assert_eq!(frame(0.0, "a", false, true), (0.0, 1.0));
            let (bg, poster) = frame(0.1, "a", true, true);
            assert!(bg < 1.0 && poster == 1.0);
            let (bg, _) = frame(0.21, "a", true, true);
            assert_eq!(bg == 1.0, reduced);
            assert_eq!(frame(0.31, "a", true, true), (1.0, 1.0));
            assert_eq!(frame(0.32, "b", true, true), (1.0, 1.0));
            assert_eq!(frame(0.33, "c", false, false), (0.0, 0.0));
            assert!(frame(0.34, "c", false, true).1 < 1.0);
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
            assert_eq!(frame(0.38, "c", false, true), (0.0, 1.0));
        }
    }
}
