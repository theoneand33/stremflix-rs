//! The Library tab: saved titles and folders, downloads, local folders, calendar.

use crate::widgets::motion::Transition;
use crate::*;

fn selection_check(key: &str) -> Transition {
    Transition::single(egui::Id::unique(("library check", key)))
}

/// Size of the card in hand, relative to its size in the grid: small enough to see the drop target around it.
const DRAG_SCALE: f32 = 0.5;

pub(crate) enum Dragged {
    /// Every title that moves, and the one under the pointer, whose poster stands for them all.
    Titles(Selection, MetaPreview),
    Folder(i64),
}

pub(crate) struct LibraryDrag {
    pub(super) item: Dragged,
    /// Card size when it was picked up, and where on it the pointer pressed.
    size: egui::Vec2,
    grab: egui::Vec2,
}

impl LibraryDrag {
    fn start(r: &egui::Response, rect: egui::Rect, item: Dragged) {
        // The drag starts a few pixels after the press; hold the card where it was pressed, or by its edge for a press on the caption.
        let press = r.ctx.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
        r.dnd_set_drag_payload(Self { item, size: rect.size(), grab: rect.clamp(press) - rect.min });
        Self::pick_up().start(&r.ctx);
    }

    fn pick_up() -> Transition {
        let id = Self::layer().id;
        Transition::new(id, id)
    }

    /// Only painted to, never an `Area`: the card in hand must not hide the drop target from the pointer.
    pub(crate) fn layer() -> egui::LayerId {
        egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("library drag"))
    }

    fn carries_folder(&self, folder: i64) -> bool {
        matches!(self.item, Dragged::Folder(id) if id == folder)
    }

    fn carries_title(&self, key: &str) -> bool {
        matches!(&self.item, Dragged::Titles(titles, _) if titles.contains(key))
    }
}

/// Dims a card while it is dragged. Keyed by the item, so the fade survives the grid reflowing after a drop.
fn dim_dragged(ui: &mut egui::Ui, item: impl std::hash::Hash + std::fmt::Debug, dragged: bool) {
    let t = motion::ease_to(ui.ctx(), egui::Id::unique(("library dragged", item)), if dragged { 1.0 } else { 0.0 }, 0.15);
    ui.multiply_opacity(1.0 - 0.6 * t);
}

enum Destination<'a> {
    Folder(i64),
    Title(&'a str),
}

impl Destination<'_> {
    fn action(&self, drag: &LibraryDrag) -> Option<&'static str> {
        match (self, &drag.item) {
            (Self::Folder(id), Dragged::Folder(source)) if id != source => Some(tr("Move here")),
            (Self::Folder(_), Dragged::Titles(..)) => Some(tr("Add to folder")),
            (Self::Title(key), Dragged::Titles(titles, _)) if !titles.contains(key) => Some(tr("New folder")),
            _ => None,
        }
    }

    fn drop_target(&self, ui: &egui::Ui, r: &egui::Response, rect: egui::Rect) -> bool {
        let drag = egui::DragAndDrop::payload::<LibraryDrag>(ui.ctx());
        let label = drag.as_deref().and_then(|d| self.action(d));
        let active = r.contains_pointer() && label.is_some();
        let opacity = motion::ease_to(ui.ctx(), r.id.with("drop"), if active { 1.0 } else { 0.0 }, 0.15);
        if opacity > 0.0 {
            let mut painter = above_drag(ui.painter(), r.id);
            painter.set_opacity(opacity);
            painter.rect_stroke(rect, CARD_RADIUS, (3.0, accent(ui.ctx())), egui::StrokeKind::Inside);
            let Some(label) = label else { return false };
            let galley = painter.layout(label.into(), egui::FontId::proportional(14.0), egui::Color32::WHITE, rect.width() - 32.0);
            let badge = egui::Rect::from_center_size(rect.center_top() + vec2(0.0, 53.0), galley.size() + vec2(24.0, 12.0));
            painter.rect_filled(badge, 16, egui::Color32::BLACK);
            painter.galley(badge.center() - galley.size() / 2.0, galley, egui::Color32::WHITE);
        }
        label.is_some() && released_on(r)
    }
}

/// `painter` for drop feedback: above the card in hand, which would cover it, but still out of the page header.
pub(super) fn above_drag(painter: &egui::Painter, target: egui::Id) -> egui::Painter {
    let below_header = painter.clip_rect().top().max(painter.ctx().content_rect().top() + HEADER_H);
    painter.with_clip_rect(painter.clip_rect().with_min_y(below_header)).with_layer_id(egui::LayerId::new(egui::Order::Tooltip, target.with("drop")))
}

pub(super) fn released_on(r: &egui::Response) -> bool {
    // A later pointer move in the same frame can already be over a different card.
    let release = r.ctx.input(|i| i.events.iter().find_map(|event| match event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => Some(*pos),
        _ => None,
    }));
    release.is_some_and(|pos| r.interact_rect.contains(pos) && r.ctx.layer_id_at(pos) == Some(r.layer_id))
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) enum LibrarySection {
    #[default]
    Saved,
    Calendar,
    Downloads,
    Local,
}

/// Room for the buttons over a downloaded file's row.
const FILE_ACTIONS: f32 = 170.0;

/// Row as wide as a `list_row`: `add` puts its buttons from the right edge inwards and returns the text on the left.
fn side_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> String) {
    ui.allocate_ui_with_layout(vec2(ui.available_width().min(960.0), 36.0), Layout::right_to_left(Align::Center), |ui| {
        let text = add(ui);
        // Last and truncated: a long one would push the buttons out of the window. egui shows its full text on hover.
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(text).size(15.0)).truncate()));
    });
}

impl App {
    fn drop_titles(&mut self, destination: Destination<'_>, dragged: &Selection) {
        let mut titles = dragged.titles(&self.saved);
        match destination {
            Destination::Folder(id) => self.change_members(id, &titles, true),
            Destination::Title(key) => {
                let Some(target) = self.saved.iter().find(|t| t.key == key) else { return };
                titles.push(target.clone());
                let base = tr("New folder");
                let mut name = base.to_owned();
                let mut number = 2;
                while self.lists.iter().any(|f| f.parent == self.lib_list && unicase::eq(&name, &f.name)) {
                    name = format!("{base} {number}");
                    number += 1;
                }
                let res = self.db.create_folder(self.lib_list, &name, &titles, false);
                self.lists_changed(res.map(|_| ()));
            }
        }
    }

    /// Queue stream `source` (http URL or magnet) for the downloads folder as `d`; it starts when a slot is free.
    /// `hint` (a file name or URL path) gives the file extension.
    pub(crate) fn download(&mut self, ctx: &egui::Context, d: Download, source: String, headers: Vec<(String, String)>, hint: Option<String>) {
        let step = self.queue.add(&self.db, d, source, headers, hint.as_deref());
        self.apply_downloads(ctx, step);
    }

    /// Run the transfers a queue change started, show its errors, list what finished.
    pub(crate) fn apply_downloads(&mut self, ctx: &egui::Context, step: download::Step) {
        for e in step.errors {
            report(&mut self.error, e);
        }
        if step.disk_full && self.queue.jobs().iter().any(|j| j.is_auto() && j.state == State::DiskFull) {
            self.error = Some(tr("The disk is full. Automatic downloads wait until you free some space and press Resume in Library > Downloads.").into());
        }
        if let Some(d) = step.finished {
            self.downloads.insert(0, d);
        }
        for t in step.start {
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            let engine = self.engine();
            self.rt.spawn(download::run(t, engine, move |e| {
                let _ = tx.send(Msg::Download(e));
                wake_main(&ctx);
            }));
        }
    }

    pub(crate) fn reload_library(&mut self) {
        self.library = self.db.library_items().unwrap_or_default();
        self.library_folders = self.db.library_folders().unwrap_or_default();
    }

    /// Scan `dir` off the UI thread (a big folder or network share can take minutes); the reply replaces its library items.
    pub(crate) fn scan_folder(&self, ctx: &egui::Context, dir: PathBuf, rescan: bool) {
        self.spawn(ctx, async move {
            let res = tokio::task::spawn_blocking({
                let dir = dir.clone();
                move || scan(&dir).map_err(|e| e.to_string())
            })
            .await?;
            Ok(Msg::Scanned(dir, rescan, res))
        });
    }

    /// Store year and rating on a saved title once its details are known (imports and older rows lack them).
    pub(crate) fn backfill_saved_facts(&mut self, d: &Meta) {
        let key = key::item(&d.kind, &d.id);
        let (year, rating) = saved_facts(d);
        if let Some(t) = self.saved.iter_mut().find(|t| t.key == key && (year.is_some_and(|y| t.year != Some(y)) || rating.is_some_and(|r| t.rating != Some(r)))) {
            (t.year, t.rating) = (year.or(t.year), rating.or(t.rating));
            if let Err(e) = self.db.set_saved_facts(&key, year, rating) {
                report(&mut self.error, format!("saving library: {e:#}"));
            }
        }
    }

    pub(crate) fn saved_title(&self, meta: &MetaPreview) -> SavedTitle {
        let key = key::item(&meta.kind, &meta.id);
        if let Some(t) = self.saved.iter().find(|t| t.key == key) {
            return t.clone();
        }
        let t = SavedTitle { key, title: meta.name.clone(), kind: meta.kind.clone(), poster: meta.poster.clone(), year: None, rating: None, last_watched: None };
        match self.details.as_ref().filter(|d| d.kind == meta.kind && d.id == meta.id).map(saved_facts) {
            Some((year, rating)) => SavedTitle { year, rating, ..t },
            None => t,
        }
    }

    /// Add the selected title to the library, or remove it. Returns whether the write succeeded.
    pub(crate) fn toggle_saved(&mut self, meta: &MetaPreview) -> bool {
        let key = key::item(&meta.kind, &meta.id);
        let res = if self.saved.iter().any(|t| t.key == key) {
            self.saved.retain(|t| t.key != key);
            self.lists.iter_mut().for_each(|l| _ = l.keys.remove(&key));
            self.db.remove_saved_title(&key)
        } else {
            let t = self.saved_title(meta);
            self.db.add_saved_title(&t).map(|_| self.saved.insert(0, t))
        };
        if let Err(e) = res {
            report(&mut self.error, format!("saving library: {e:#}"));
            return false;
        }
        true
    }

    /// Re-read lists (and saved titles, which joining a list can add) after a list change; `res` errors are shown.
    pub(crate) fn lists_changed(&mut self, res: anyhow::Result<()>) {
        if let Err(e) = res {
            report(&mut self.error, format!("saving folder: {e:#}"));
        }
        self.reload_saved();
    }

    /// Re-read saved titles and lists.
    pub(crate) fn reload_saved(&mut self) {
        self.saved = self.db.saved_titles().unwrap_or_default();
        self.lists = self.db.lists().unwrap_or_default();
        if !self.lists.iter().any(|l| Some(l.id) == self.lib_list) {
            self.lib_list = None;
        }
    }

    /// Actions on the selected titles; `shown` are the keys of the cards on the page.
    fn ui_selection(&mut self, ui: &mut egui::Ui, shown: &[String]) {
        let Some(sel) = &self.lib_select else { return };
        let picked = sel.titles(&self.saved);
        let n = picked.len();
        let hidden = n.saturating_sub(shown.iter().filter(|k| sel.contains(k)).count());
        let mut remove = false;
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            field_label(ui, &if hidden > 0 { trf!("{n} selected ({hidden} not shown)", n, hidden) } else { trf!("{n} selected", n) });
            if secondary_button(ui, tr("Select all")).on_hover_text(tr("Every title shown below")).clicked() {
                self.lib_select.as_mut().unwrap().add(shown.iter().cloned());
            }
            if n == 0 {
                return;
            }
            if secondary_button(ui, tr("Clear selection")).clicked() {
                self.lib_select.as_mut().unwrap().clear();
                return;
            }
            self.folder_menu(ui, &picked, true);
            if let Some(id) = self.lib_list
                && secondary_button(ui, tr("Remove from folder")).on_hover_text(tr("They stay saved")).clicked()
            {
                self.change_members(id, &picked, false);
                return;
            }
            let sel = self.lib_select.as_mut().unwrap();
            if !sel.confirm {
                sel.confirm = secondary_button(ui, tr("Remove from library")).clicked();
                return;
            }
            match widgets::confirm(ui, &if n == 1 { tr("Remove 1 title?").into() } else { trf!("Remove {n} titles?", n) }) {
                Some(true) => remove = true,
                Some(false) => sel.confirm = false,
                None => {}
            }
        });
        if remove {
            let keys: Vec<String> = picked.into_iter().map(|t| t.key).collect();
            match self.db.remove_saved_titles(&keys) {
                Ok(()) => self.lib_select.as_mut().unwrap().clear(),
                Err(e) => report(&mut self.error, format!("saving library: {e:#}")),
            }
            self.reload_saved();
        }
    }

    /// Apply folder and watch filters to titles that matched the type and query.
    fn listed_preview(&self) -> impl Fn(&SavedTitle) -> Option<MetaPreview> {
        let folder = self.lists.iter().find(|l| Some(l.id) == self.lib_list);
        let groups: Vec<_> = self.lists.iter().filter(|f| f.grouped && f.parent == self.lib_list).collect();
        move |t| {
            if folder.is_some_and(|l| !l.keys.contains(&t.key)) || groups.iter().any(|f| f.keys.contains(&t.key)) {
                return None;
            }
            t.preview().filter(|m| !self.switches.library_progress || !self.unwatched_only || self.unwatched(m))
        }
    }

    pub(crate) fn ui_library(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let (mut want, mut open, mut quick) = (Vec::new(), None, None);
        browse_heading(ui, tr("Library"));
        use LibrarySection::*;
        if !self.show_calendar && self.library_section == Calendar {
            self.library_section = Saved;
        }
        chip_row(ui, |ui| {
            for (section, label) in [(Saved, tr("Saved titles")), (Calendar, tr("Calendar")), (Downloads, tr("Downloads")), (Local, tr("Local files"))] {
                if section == Calendar && !self.show_calendar {
                    continue;
                }
                if chip(ui, label, section == self.library_section, egui::Role::RadioButton).clicked() {
                    self.library_section = section;
                    self.delete_list = None;
                    if section == Calendar {
                        self.fetch_new_episodes(&ctx);
                    }
                }
            }
        });
        ui.add_space(20.0);
        match self.library_section {
            Calendar => return self.ui_calendar(ui),
            Downloads => return self.ui_downloads(ui),
            Local => return self.ui_local_files(ui),
            Saved => {}
        }
        // Nothing to sort, filter or file yet.
        if self.saved.is_empty() && self.lists.is_empty() {
            self.lib_select = None;
            muted(ui, tr("Nothing saved yet. Open a title and choose \"Add to library\"."));
            ui.add_space(8.0);
            let (tab, label) = if self.show_discover { (Tab::Discover, tr("Discover")) } else { (Tab::Home, tr("Home")) };
            if primary_button(ui, label).clicked() {
                self.go_tab(tab);
            }
            return;
        }
        let mut surprise = false;
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            if self.switches.library_progress && chip(ui, tr("Unwatched"), self.unwatched_only, egui::Role::CheckBox).clicked() {
                self.unwatched_only = !self.unwatched_only;
            }
            let before = self.lib_sort;
            dropdown(ui, "lib_sort", tr("Sort by"), self.lib_sort.label(), |ui| {
                for s in [LibSort::Added, LibSort::Title, LibSort::Watched, LibSort::Rating, LibSort::Year] {
                    option_value(ui, &mut self.lib_sort, s, s.label());
                }
            });
            // Watch times are read when loaded, so refresh them when the order is picked.
            if self.lib_sort != before {
                self.saved = self.db.saved_titles().unwrap_or_default();
            }
            dropdown(ui, "lib_kind", tr("Type"), self.lib_kind.label(), |ui| {
                for k in [LibKind::All, LibKind::Movie, LibKind::Series] {
                    option_value(ui, &mut self.lib_kind, k, k.label());
                }
            });
            let edit = text_field(ui, egui::TextEdit::singleline(&mut self.lib_query).hint_text(tr("Filter by title")).desired_width(180.0)).accessible_name(tr("Filter library"));
            // `lost_focus`: egui takes the focus on Escape before this runs.
            if (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape))) || (!self.lib_query.is_empty() && Button::secondary(tr("Clear filter")).icon_only(icons::X).show(ui).clicked()) {
                self.lib_query.clear();
            }
            if self.saved.is_empty() {
                self.lib_select = None;
            } else if secondary_button(ui, if self.lib_select.is_some() { tr("Done") } else { tr("Select") }).on_hover_text(tr("Pick several titles to organize or remove")).clicked() {
                self.lib_select = if self.lib_select.is_some() { None } else { Some(Selection::default()) };
            }
            if !self.saved.is_empty() && self.lib_select.is_none() {
                let any = matching_saved(&self.saved, self.lib_kind, &self.lib_query).find_map(self.listed_preview()).is_some();
                surprise = Button::secondary(tr("Surprise me")).icon(icons::SHUFFLE).enabled(any).show(ui).on_hover_text(tr("Open one of these titles at random")).clicked();
            }
        });
        self.folder_controls(ui);
        ui.add_space(4.0);
        let list = self.lists.iter().find(|l| Some(l.id) == self.lib_list);
        let children: Vec<_> = self.lists.iter().filter(|f| f.parent == self.lib_list).collect();
        let items: Vec<MetaPreview> = saved_view(&self.saved, self.lib_kind, self.lib_sort, &self.lib_query)
            .into_iter()
            .filter_map(self.listed_preview())
            .collect();
        if surprise && !items.is_empty() {
            // Without system randomness, the first one is as good.
            open = Some((items[pick_index(items.len(), getrandom::u32().unwrap_or(0))].clone(), false));
        }
        if items.is_empty() && children.is_empty() {
            muted(ui, if list.is_some() { tr("No titles match in this folder.") } else { tr("No saved titles match.") });
        }
        let shown: Vec<_> = items.iter().map(|m| key::item(&m.kind, &m.id)).collect();
        if self.lib_select.is_some() {
            self.ui_selection(ui, &shown);
        }
        let mut enter = None;
        let mut toggle = None;
        let mut drop_on = None;
        let folders: Vec<_> = self.lists.iter().filter(|f| f.parent == self.lib_list).collect();
        let (columns, size) = grid_card_size(ui.available_width());
        let slot = size * GROW + vec2(0.0, CAPTION_H);
        let step = slot + vec2(8.0, 4.0);
        let total = folders.len() + items.len();
        let rows = total.div_ceil(columns);
        let drag = egui::DragAndDrop::payload::<LibraryDrag>(&ctx);
        let (_, grid) = ui.allocate_space(vec2(ui.available_width(), (rows as f32 * step.y - 4.0).max(0.0)));
        // Keep a spare row on either side for Tab. Count skipped slots so widget IDs stay stable.
        let first = (((ui.clip_rect().top() - grid.top()) / step.y).floor() as usize).saturating_sub(1).min(rows);
        let last = (((ui.clip_rect().bottom() - grid.top()) / step.y).ceil() as usize + 1).min(rows);
        ui.skip_ahead_auto_ids(first * columns);
        for i in first * columns..(last * columns).min(total) {
            let origin = grid.min + vec2((i % columns) as f32 * step.x - card_inset(size.x), (i / columns) as f32 * step.y);
            detached(ui, egui::Rect::from_min_size(origin, slot), |ui| {
                if let Some(folder) = folders.get(i) {
                    dim_dragged(ui, folder.id, drag.as_ref().is_some_and(|d| d.carries_folder(folder.id)));
                    let (r, rect) = self.folder_card(ui, folder, size, &mut want);
                    let r = r.interact(egui::Sense::drag());
                    if r.drag_started_by(egui::PointerButton::Primary) {
                        LibraryDrag::start(&r, rect, Dragged::Folder(folder.id));
                    }
                    let destination = Destination::Folder(folder.id);
                    if destination.drop_target(ui, &r, rect) {
                        drop_on = Some(destination);
                    } else if r.clicked() {
                        enter = Some(folder.id);
                    }
                    return;
                }
                let index = i - folders.len();
                let (m, key) = (&items[index], &shown[index]);
                dim_dragged(ui, key, drag.as_ref().is_some_and(|d| d.carries_title(key)));
                let (r, rect) = card(ui, size, &m.name);
                let r = r.interact(egui::Sense::drag());
                if r.drag_started_by(egui::PointerButton::Primary) {
                    let mut titles = self.lib_select.as_ref().filter(|sel| sel.contains(key)).cloned().unwrap_or_default();
                    titles.add([key.clone()]);
                    LibraryDrag::start(&r, rect, Dragged::Titles(titles, m.clone()));
                }
                self.paint_poster(ui, &r, rect, &m.poster, &m.name, &mut want);
                meta_caption(ui, &r, rect, m);
                if self.switches.library_progress && let Some((left, total)) = self.remaining(key) {
                    card_badge(ui, rect, &trf!("{left} of {total} left", left, total));
                }
                if self.lib_select.is_none() {
                    self.poster_menu(ui, &r, rect, m);
                }
                let destination = Destination::Title(key);
                if destination.drop_target(ui, &r, rect) {
                    drop_on = Some(destination);
                }
                if let Some(sel) = &self.lib_select {
                    let selected = sel.contains(key);
                    let check = selection_check(key);
                    card_check(ui, &r, rect, &m.name, selected, check.icon(&ctx, self.reduce_motion));
                    if !selected && r.clicked_by(egui::PointerButton::Primary) {
                        check.start(&ctx);
                    }
                    if r.clicked() {
                        toggle = Some(key);
                    }
                } else if !egui::DragAndDrop::has_payload_of_type::<LibraryDrag>(&ctx) {
                    if card_play(ui, &r, rect, &m.name) {
                        quick = Some(m.clone());
                    }
                    if r.on_hover_text(card_tip(m)).clicked() {
                        open = Some((m.clone(), false));
                    }
                }
            });
        }
        if egui::DragAndDrop::has_payload_of_type::<LibraryDrag>(&ctx) {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if let Some(destination) = drop_on
            && let Some(drag) = egui::DragAndDrop::take_payload::<LibraryDrag>(&ctx)
        {
            match &drag.item {
                Dragged::Titles(titles, _) => self.drop_titles(destination, titles),
                Dragged::Folder(id) => {
                    if let Destination::Folder(parent) = destination {
                        self.move_folder(*id, Some(parent));
                    }
                }
            }
        }
        self.paint_library_drag(ui, &mut want);
        if let (Some(key), Some(sel)) = (toggle, &mut self.lib_select) {
            sel.toggle(key);
        }
        if enter.is_some() {
            self.enter_folder(enter);
        }
        for u in want {
            self.fetch_poster(&ctx, u);
        }
        if let Some((m, _)) = open {
            // The detail page lives on the Home tab.
            self.enter_title();
            self.open_meta(&ctx, m, false);
        }
        if let Some(m) = quick {
            self.quick_play(&ctx, m);
        }
    }

    /// The card in hand, held under the pointer at the point it was grabbed.
    fn paint_library_drag(&self, ui: &mut egui::Ui, want: &mut Vec<String>) {
        let ctx = ui.ctx().clone();
        let Some(drag) = egui::DragAndDrop::payload::<LibraryDrag>(&ctx) else { return };
        let Some(pointer) = ctx.pointer_interact_pos() else { return };
        // The position tracks the pointer exactly; only the size eases.
        let t = if self.reduce_motion { 1.0 } else { LibraryDrag::pick_up().progress(&ctx, 0.15).unwrap_or(1.0) };
        let scale = egui::lerp(1.0..=DRAG_SCALE, t);
        let layer = LibraryDrag::layer();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, drag.size);
        // A child that allocates nothing: the page must not grow under the drag.
        let mut ui = ui.new_child(UiBuilder::new().layer_id(layer).max_rect(rect));
        ui.set_clip_rect(egui::Rect::EVERYTHING);
        let count = match &drag.item {
            Dragged::Titles(titles, m) => {
                self.paint_poster_art(&ui, rect, &m.poster, &m.name, want);
                self.saved.iter().filter(|t| titles.contains(&t.key)).count()
            }
            Dragged::Folder(id) => {
                if let Some(folder) = self.lists.iter().find(|f| f.id == *id) {
                    self.paint_folder(&ui, rect, folder, want);
                }
                1
            }
        };
        let to_pointer = egui::emath::TSTransform::new(pointer.to_vec2() - drag.grab * scale, scale);
        ctx.transform_layer_shapes(layer, to_pointer);
        if count > 1 {
            // After the transform, so the number stays full size; at the bottom, clear of the drop label.
            count_badge(&ui, (to_pointer * rect).right_bottom(), count, 1.0);
        }
    }

    fn ui_calendar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let show_empty = self.calendar_pending == 0 && !self.calendar_failed;
        if self.calendar_pending > 0 {
            loading(ui, tr("Checking upcoming episodes…"));
        } else if self.calendar_failed {
            if retry_row(ui, tr("Some series could not be checked.")) {
                self.fetch_new_episodes(&ctx);
            }
        }
        let live = saved_episode_rows(&self.upcoming, self.saved.iter().map(|t| t.key.as_str()));
        let groups = calendar_groups(live, unix_days());
        if show_empty && groups.is_empty() {
            muted(ui, tr("No upcoming episodes for saved series in the next 30 days."));
        }
        let mut cal_open = None;
        for (head, eps) in groups {
            row_title(ui, &head);
            for (m, v) in eps {
                let (season, n) = (v.season.unwrap_or(0), v.episode.unwrap_or(0));
                let details = v.title.as_ref().map_or_else(|| format!("S{season}E{n}"), |t| format!("S{season}E{n} · {t}"));
                if open_row(ui, n as usize, m.name.clone(), details).clicked() {
                    cal_open = Some(m.clone());
                }
            }
        }
        if let Some(m) = cal_open {
            self.enter_title();
            self.open_meta(&ctx, m, false);
        }
    }

    fn ui_downloads(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.switches.storage { self.storage_panel(ui); }
        if self.downloads.is_empty() && self.queue.jobs().is_empty() {
            muted(ui, tr("Nothing downloaded yet. Open a title and choose \"Download\" on a stream."));
        }
        // (index, 0 pause, 1 resume, 2 remove)
        let mut act = None;
        for (i, j) in self.queue.jobs().iter().enumerate() {
            side_row(ui, |ui| {
                let (txt, frac) = match j.state {
                    State::Queued => (tr("Queued").to_string(), 0.0),
                    State::Active if j.total == 0 => (tr("Starting").to_string(), 0.0),
                    State::Failed => (tr("Failed").to_string(), 0.0),
                    State::DiskFull => (tr("Disk full").to_string(), 0.0),
                    s => {
                        let (got, total) = (fmt_size(j.got), fmt_size(j.total));
                        let speed = if s == State::Active { format!(" · {}/s", fmt_size(j.speed as u64)) } else { format!(" · {}", tr("Paused")) };
                        (format!("{got} / {total}{speed}"), j.got as f32 / j.total.max(1) as f32)
                    }
                };
                if secondary_button(ui, if matches!(j.state, State::Failed | State::DiskFull) { tr("Remove") } else { tr("Cancel") }).clicked() {
                    act = Some((i, 2));
                }
                match j.state {
                    State::Active | State::Queued if secondary_button(ui, tr("Pause")).clicked() => act = Some((i, 0)),
                    State::Paused | State::Failed | State::DiskFull if secondary_button(ui, tr("Resume")).clicked() => act = Some((i, 1)),
                    _ => {}
                }
                ui.add(egui::ProgressBar::new(frac).desired_width(160.0).text(RichText::new(txt).color(ui.visuals().strong_text_color())));
                let why = (j.state == State::Failed).then(|| format!(": {}", j.err.as_deref().unwrap_or("interrupted"))).unwrap_or_default();
                format!("{}{why}", j.d.title)
            });
        }
        let step = match act {
            Some((i, 0)) => self.queue.pause(&self.db, i),
            Some((i, 1)) => self.queue.resume(&self.db, i),
            Some((i, _)) => {
                self.skip_episode(&self.queue.jobs()[i].d.clone());
                self.queue.remove(&self.db, i)
            }
            None => download::Step::default(),
        };
        self.apply_downloads(&ctx, step);
        let (mut play, mut delete, mut queue) = (None, None, None);
        for (i, d) in self.downloads.iter().enumerate() {
            // Stale if the file was removed outside the app; Delete still clears the row.
            let on_disk = d.path.is_file();
            let missing = (!on_disk).then(|| tr("File is missing").to_owned());
            let details: Vec<String> = [Some(d.path.display().to_string()), self.deletion_note(d), missing].into_iter().flatten().collect();
            let asking = self.confirm_delete_dl.as_ref() == Some(&d.path);
            let r = ui.add_enabled_ui(on_disk, |ui| list_row(ui, i + 1, d.title.clone(), details.join("\n"), FILE_ACTIONS + 12.0)).inner;
            row_actions(ui, &r, FILE_ACTIONS, |ui| {
                if !asking && secondary_button(ui, tr("Delete")).on_hover_text(tr("Delete the downloaded file")).clicked() {
                    self.confirm_delete_dl = Some(d.path.clone());
                }
                if on_disk {
                    queue = queue_menu(ui, false, &self.play_queue, || queued_file(d.key(), &d.title, &d.path)).or(queue.take());
                }
            });
            if asking {
                // Under the row: beside its text there is no room in a narrow window.
                let answer = ui.horizontal(|ui| {
                    ui.set_min_height(32.0);
                    widgets::confirm(ui, tr("Delete file?"))
                });
                match answer.inner {
                    Some(true) => delete = Some(d.clone()),
                    Some(false) => self.confirm_delete_dl = None,
                    None => {}
                }
            }
            if r.clicked() {
                play = Some(d.clone());
            }
        }
        if let Some(d) = play {
            self.play(&ctx, d.key(), d.title, d.path.to_string_lossy().into_owned(), vec![]);
        }
        if let Some(d) = delete {
            self.confirm_delete_dl = None;
            if self.delete_download(&d) {
                self.skip_episode(&d);
            }
        }
        if let Some(change) = queue {
            self.apply_queue_change(change);
        }
    }

    /// Play the file typed as "Video path".
    pub(crate) fn open_video_path(&self, ctx: &egui::Context) {
        let path = PathBuf::from(self.video_path.trim());
        self.spawn(ctx, async move {
            anyhow::ensure!(is_media(&path) && tokio::fs::metadata(&path).await?.is_file(), "Choose a local video file");
            Ok(Msg::Link(path.to_string_lossy().into_owned()))
        });
    }

    fn ui_local_files(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if form_row(ui, tr("Video path"), &mut self.video_path, tr("Paste a local video path"), tr("Open video"), None, false) {
            self.open_video_path(&ctx);
        }
        let tip = tr("Or drop a .torrent file on the window, or paste a magnet anywhere");
        if form_row(ui, "Torrent", &mut self.magnet, "magnet:?xt=urn:btih:... or /path/to/file.torrent", tr("Play torrent"), Some(tip), false) {
            let m = self.magnet.clone();
            self.play_torrent(&ctx, &m);
        }
        if form_row(ui, tr("Folder path"), &mut self.folder, "/path/to/videos", tr("Add folder"), None, false) {
            self.scan_folder(&ctx, PathBuf::from(self.folder.trim()), false);
        }
        let (mut rescan, mut forget) = (None, None);
        for f in &self.library_folders {
            side_row(ui, |ui| {
                if secondary_button(ui, tr("Remove")).on_hover_text(tr("Take this folder out of the library; its files stay on disk")).clicked() {
                    forget = Some(f.clone());
                }
                if secondary_button(ui, tr("Rescan")).on_hover_text(tr("Look for added and removed files")).clicked() {
                    rescan = Some(f.clone());
                }
                f.clone()
            });
        }
        if let Some(f) = rescan {
            self.scan_folder(&ctx, PathBuf::from(f), true);
        }
        if let Some(f) = forget {
            match self.db.remove_library_folder(&f) {
                Ok(()) => self.reload_library(),
                Err(e) => report(&mut self.error, format!("removing {f}: {e:#}")),
            }
        }
        let mut play = None;
        let mut queue = None;
        if !self.library.is_empty() {
            text_field(ui, egui::TextEdit::singleline(&mut self.local_query).hint_text(tr("Filter local files"))).accessible_name(tr("Filter local files"));
        }
        let matches = title_filter(&self.local_query);
        for (i, it) in self.library.iter().filter(|it| matches(&it.title)).enumerate() {
            let r = list_row(ui, i + 1, it.title.clone(), it.path.display().to_string(), SMALL_ICON + 12.0);
            row_actions(ui, &r, SMALL_ICON, |ui| {
                queue = queue_menu(ui, false, &self.play_queue, || queued_file(key::file(&it.path.to_string_lossy()), &it.title, &it.path)).or(queue.take());
            });
            if r.clicked() {
                play = Some(it.clone());
            }
        }
        if let Some(change) = queue {
            self.apply_queue_change(change);
        }
        if let Some(it) = play {
            let p = it.path.to_string_lossy().into_owned();
            self.play(&ctx, key::file(&p), it.title, p, vec![]);
        }
    }
}

#[test]
fn selecting_a_card_animates_only_its_checkmark() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path().into(), vec![]).unwrap();
    app.go_tab(Tab::Library);
    for name in ["Alpha", "Beta"] {
        app.toggle_saved(&MetaPreview { id: name.into(), kind: "movie".into(), name: name.into(), ..Default::default() });
    }
    let ctx = egui::Context::default();
    install_fonts(&ctx);
    let mut click = |label| crate::tests::click_on(&mut app, &ctx, App::ui_library, label);
    click("Select");
    click("Alpha");
    assert!(selection_check(&key::item("movie", "Alpha")).icon(&ctx, false).0 < 1.0);
    click("Select all");
    assert_eq!(selection_check(&key::item("movie", "Beta")).icon(&ctx, false), (1.0, 1.0));
}
