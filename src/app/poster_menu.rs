//! Title actions shared by the poster grids and shelves.
use crate::*;

pub(crate) enum Action {
    Choose,
    Watched(bool),
    Save,
    Folder(i64, bool),
}

impl App {
    pub(crate) fn remaining(&self, key: &str) -> Option<(usize, usize)> {
        let episodes = self.series_keys.get(key).filter(|v| !v.is_empty())?;
        Some((episodes.iter().filter(|k| !self.watched_keys.contains(*k)).count(), episodes.len()))
    }

    pub(crate) fn unwatched(&self, m: &MetaPreview) -> bool {
        let key = key::item(&m.kind, &m.id);
        // A series-level import can stand for just one episode.
        self.remaining(&key).map_or_else(|| m.kind == "series" || !self.watched_keys.contains(&key), |(left, _)| left > 0)
    }

    pub(crate) fn poster_menu(&self, ui: &egui::Ui, r: &egui::Response, rect: egui::Rect, m: &MetaPreview) {
        if !self.switches.poster_menu || !ui.is_rect_visible(rect) {
            return;
        }
        let b = egui::Rect::from_center_size(rect.left_top() + vec2(21., 21.), vec2(32., 32.));
        let button = ui.interact(b, r.id.with("actions"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Actions for {title}", title = m.name)));
        ui.painter().circle_filled(b.center(), 16., if button.hovered() || button.has_focus() { accent(ui.ctx()) } else { Color32::BLACK });
        for dx in [-6., 0., 6.] {
            ui.painter().circle_filled(b.center() + vec2(dx, 0.), 1.8, Color32::WHITE);
        }
        let mut popup = egui::Popup::menu(&button);
        // The centered play button also intercepts secondary clicks.
        if r.contains_pointer() && ui.input(|i| i.pointer.secondary_clicked()) {
            popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
        }
        popup.show(|ui| {
            let key = key::item(&m.kind, &m.id);
            let row = |ui: &mut egui::Ui, label: &str, action| {
                if ui.button(label).clicked() {
                    let _ = self.tx.send(Msg::PosterAction(m.clone(), action));
                    wake_main(ui.ctx());
                    ui.close();
                }
            };
            row(ui, tr("Choose source"), Action::Choose);
            {
                let on = self.unwatched(m);
                let label = match (m.kind == "series", on) {
                    (true, true) => tr("Mark series watched"),
                    (true, false) => tr("Mark series unwatched"),
                    (false, true) => tr("Mark watched"),
                    (false, false) => tr("Mark unwatched"),
                };
                row(ui, label, Action::Watched(on));
            }
            row(ui, if self.saved.iter().any(|t| t.key == key) { tr("Remove from Library") } else { tr("+ Library") }, Action::Save);
            if !self.lists.is_empty() {
                ui.menu_button(tr("Folders"), |ui| {
                    egui::ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                        for folder in &self.lists {
                            let add = !folder.keys.contains(&key);
                            let label = format!("{} {}", if add { "+" } else { "−" }, folder.name);
                            row(ui, &label, Action::Folder(folder.id, add));
                        }
                    });
                });
            }
        });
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
