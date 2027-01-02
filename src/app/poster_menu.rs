//! Title actions shared by the poster grids and shelves.
use crate::*;

pub(crate) enum Action {
    Choose,
    Watched(bool),
    Save,
    Folder(i64, bool),
}

impl App {
    fn unwatched_episodes(&self, key: &str) -> Option<(impl Iterator<Item = &String>, usize)> {
        let episodes = self.series_keys.get(key).filter(|v| !v.is_empty())?;
        Some((episodes.iter().filter(|k| !self.watched_keys.contains(*k)), episodes.len()))
    }

    pub(crate) fn remaining(&self, key: &str) -> Option<(usize, usize)> {
        self.unwatched_episodes(key).map(|(left, total)| (left.count(), total))
    }

    pub(crate) fn unwatched(&self, m: &MetaPreview) -> bool {
        let key = key::item(&m.kind, &m.id);
        // A series-level import can stand for just one episode.
        self.unwatched_episodes(&key).map_or_else(|| m.kind == "series" || !self.watched_keys.contains(&key), |(mut left, _)| left.next().is_some())
    }

    /// Right-click menu of a title's card, and with the setting on a button for it.
    pub(crate) fn poster_menu(&self, ui: &egui::Ui, r: &egui::Response, rect: egui::Rect, m: &MetaPreview) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        // The centered play button also intercepts secondary clicks.
        let right_click = r.contains_pointer() && ui.input(|i| i.pointer.secondary_clicked());
        let mut popup = if self.switches.poster_menu { egui::Popup::menu(&self.poster_menu_button(ui, r, rect, m)) } else { egui::Popup::context_menu(r) };
        if right_click {
            popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
        }
        menu(popup, |ui| self.poster_menu_items(ui, m));
    }

    /// The three dots in the card's corner.
    fn poster_menu_button(&self, ui: &egui::Ui, r: &egui::Response, rect: egui::Rect, m: &MetaPreview) -> egui::Response {
        let b = egui::Rect::from_center_size(rect.left_top() + vec2(21., 21.), vec2(32., 32.));
        let button = ui.interact(b, r.id.with("actions"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Actions for {title}", title = m.name)));
        ui.painter().circle_filled(b.center(), 16., if button.hovered() || button.has_focus() { accent(ui.ctx()) } else { Color32::BLACK });
        for dx in [-6., 0., 6.] {
            ui.painter().circle_filled(b.center() + vec2(dx, 0.), 1.8, Color32::WHITE);
        }
        button
    }

    fn poster_menu_items(&self, ui: &mut egui::Ui, m: &MetaPreview) {
        let key = key::item(&m.kind, &m.id);
        let on = self.unwatched(m);
        let mark = match (m.kind == "series", on) {
            (true, true) => tr("Mark series watched"),
            (true, false) => tr("Mark series unwatched"),
            (false, true) => tr("Mark watched"),
            (false, false) => tr("Mark unwatched"),
        };
        let (save_icon, save) = if self.saved.iter().any(|t| t.key == key) { (icons::X, tr("Remove from library")) } else { (icons::PLUS, tr("Add to library")) };
        // Translations can be long.
        let width = |label: &str| ui.painter().layout_no_wrap(label.into(), egui::FontId::proportional(15.0), Color32::WHITE).size().x + 50.0;
        ui.set_width([tr("Choose source"), mark, save].into_iter().map(width).fold(216.0, f32::max));
        let send = |ui: &mut egui::Ui, r: egui::Response, action| {
            if r.clicked() {
                let _ = self.tx.send(Msg::PosterAction(m.clone(), action));
                wake_main(ui.ctx());
                ui.close();
            }
        };
        let row = |ui: &mut egui::Ui, icon, label, action| {
            let r = menu_item(ui, icon, label);
            send(ui, r, action);
        };
        row(ui, icons::LIST, tr("Choose source"), Action::Choose);
        row(ui, if on { icons::EYE } else { icons::EYE_SLASH }, mark, Action::Watched(on));
        row(ui, save_icon, save, Action::Save);
        if !self.lists.is_empty() {
            menu_heading(ui, tr("Folders"));
            egui::ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                for folder in &self.lists {
                    let filed = folder.keys.contains(&key);
                    let r = menu_row(ui, &folder.name, filed);
                    send(ui, r, Action::Folder(folder.id, !filed));
                }
            });
        }
    }

    pub(crate) fn poster_action(&mut self, ctx: &egui::Context, m: MetaPreview, action: Action) {
        let key = key::item(&m.kind, &m.id);
        match action {
            Action::Choose => {
                self.enter_title();
                let series = (m.kind == "series").then(|| (m.id.clone(), OnEpisodes::Next(Start::Choose)));
                self.open_meta(ctx, m, false);
                self.choosing = series.is_none();
                self.pending = series;
            }
            Action::Watched(on) if m.kind == "series" => {
                if let Some(keys) = self.series_keys.get(&key).cloned() {
                    self.set_watched_many(&keys, on);
                } else {
                    self.enter_title();
                    let id = m.id.clone();
                    self.open_meta(ctx, m, false);
                    self.pending = Some((id, OnEpisodes::Mark(on)));
                }
            }
            Action::Watched(on) => {
                if on && let Err(e) = settings::HISTORY_TITLE.set_at(&self.db, &key, &Some((m.name, m.poster))) {
                    return report(&mut self.error, e);
                }
                self.set_watched(&key, on);
            }
            Action::Save => { self.toggle_saved(&m); }
            Action::Folder(id, add) => {
                let title = self.saved_title(&m);
                self.change_members(id, &[title], add);
            }
        }
    }
}
