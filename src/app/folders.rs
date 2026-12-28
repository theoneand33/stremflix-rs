//! Navigation, membership picker and poster covers for saved-title folders.
use crate::*;
use super::library_page::{LibraryDrag, released_on};

#[derive(Default)]
pub(crate) struct FolderPicker {
    parent: Option<i64>,
    name: String,
}

/// Walk upward iteratively so the path has no depth limit.
fn breadcrumbs(ui: &mut egui::Ui, folders: &[List], current: Option<i64>, mut ancestor: impl FnMut(&egui::Response, Option<i64>)) -> Option<i64> {
    let mut path = Vec::new();
    let mut at = current;
    while let Some(folder) = folders.iter().find(|f| Some(f.id) == at) {
        path.push(folder);
        at = folder.parent;
    }
    let mut next = current;
    ui.horizontal_wrapped(|ui| {
        let mut crumb = |ui: &mut egui::Ui, id, name: &str| {
            let r = ui.selectable_label(current == id, name);
            if current != id {
                ancestor(&r, id);
            }
            if r.clicked() {
                next = id;
            }
        };
        crumb(ui, None, tr("All saved"));
        for folder in path.into_iter().rev() {
            ui.label("›");
            crumb(ui, Some(folder.id), &folder.name);
        }
    });
    next
}

impl App {
    pub(crate) fn list_menu(&mut self, ui: &mut egui::Ui, meta: &MetaPreview) {
        let t = SavedTitle {
            key: key::item(&meta.kind, &meta.id),
            title: meta.name.clone(),
            kind: meta.kind.clone(),
            poster: meta.poster.clone(),
            year: None,
            rating: None,
            last_watched: None,
        };
        self.folder_menu(ui, &[t], false);
    }

    pub(crate) fn folder_menu(&mut self, ui: &mut egui::Ui, titles: &[SavedTitle], bulk: bool) {
        let label = tr("Add to Folder");
        let button = if bulk { egui::Button::new(label).corner_radius(16).min_size(vec2(0.0, 32.0)) } else { round_pill(icons::LIST_PLUS) };
        let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let r = egui::containers::menu::MenuButton::from_button(button).config(config).ui(ui, |ui| {
            ui.set_width(270.0);
            let picker = &mut self.folder_picker;
            let mut change = None;
            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                picker.parent = breadcrumbs(ui, &self.lists, picker.parent, |_, _| {});
                let parent = picker.parent;
                for folder in self.lists.iter().filter(|f| f.parent == parent) {
                    ui.horizontal(|ui| {
                        if ui.button("›").accessible_name(trf!("Open {name}", name = folder.name)).clicked() {
                            picker.parent = Some(folder.id);
                        }
                        let mut on = titles.iter().all(|t| folder.keys.contains(&t.key));
                        if ui.checkbox(&mut on, &folder.name).changed() {
                            change = Some((folder.id, on));
                        }
                    });
                }
            });
            ui.separator();
            let create = ui
                .horizontal(|ui| {
                    ui.set_min_height(32.0);
                    let field = ui.visuals().panel_fill;
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut picker.name).hint_text(tr("New folder")).char_limit(60).desired_width(150.0).background_color(field))
                        .accessible_name(tr("New folder name"));
                    let named = !picker.name.trim().is_empty();
                    small_button_enabled(ui, tr("Create"), named).clicked() || (named && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                })
                .inner;
            if create {
                let res = self.db.create_folder(picker.parent, &picker.name, titles, false);
                if res.is_ok() {
                    picker.name.clear();
                }
                self.lists_changed(res.map(|_| ()));
            } else if let Some((id, on)) = change {
                self.change_members(id, titles, on);
                if bulk {
                    ui.close();
                }
            }
        });
        if r.1.is_none() {
            self.folder_picker = FolderPicker::default();
        }
        r.0.accessible_name(label).on_hover_text(label);
    }

    pub(crate) fn change_members(&mut self, id: i64, titles: &[SavedTitle], on: bool) {
        let res = self.db.set_many_in_list(id, titles, on);
        if !on
            && res.is_ok()
            && self.lib_list == Some(id)
            && let Some(sel) = &mut self.lib_select
            && let Some(folder) = self.lists.iter().find(|f| f.id == id)
        {
            sel.remove(&folder.keys);
        }
        self.lists_changed(res);
    }

    pub(crate) fn enter_folder(&mut self, id: Option<i64>) {
        self.lib_list = id;
        self.delete_list = None;
        self.list_name.clear();
        self.lib_select = None;
    }

    pub(super) fn move_folder(&mut self, id: i64, parent: Option<i64>) {
        let res = self.db.move_folder(id, parent);
        self.lists_changed(res);
    }

    pub(crate) fn folder_controls(&mut self, ui: &mut egui::Ui) {
        let mut moved = None;
        let painter = ui.painter().clone();
        let next = breadcrumbs(ui, &self.lists, self.lib_list, |r, parent| {
            let drag = egui::DragAndDrop::payload::<LibraryDrag>(&r.ctx);
            if let Some(LibraryDrag::Folder(id)) = drag.as_deref() {
                if r.contains_pointer() {
                    painter.rect_stroke(r.rect, 6, (2.0, accent(&r.ctx)), egui::StrokeKind::Inside);
                }
                if released_on(r) {
                    moved = Some((*id, parent));
                }
            }
        });
        if let Some((id, parent)) = moved {
            egui::DragAndDrop::clear_payload(ui.ctx());
            self.move_folder(id, parent);
        }
        if next != self.lib_list {
            self.enter_folder(next);
        }
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            let edit = ui
                .add(egui::TextEdit::singleline(&mut self.list_name).hint_text(tr("Folder name")).char_limit(60).desired_width(160.0))
                .accessible_name(tr("Folder name"));
            let named = !self.list_name.trim().is_empty();
            let selected = self.lib_select.as_ref().map_or(0, |s| self.saved.iter().filter(|t| s.contains(&t.key)).count());
            let action = if selected > 0 { tr("New folder from selection") } else { tr("New folder") };
            let create = small_button_enabled(ui, action, named).clicked() || (named && edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            let merge = selected >= 2 && small_button_enabled(ui, tr("Merge into group"), named).clicked();
            if create || merge {
                let picked = self.lib_select.as_ref().map(|s| s.titles(&self.saved)).unwrap_or_default();
                let res = self.db.create_folder(self.lib_list, &self.list_name, &picked, merge);
                if res.is_ok() {
                    self.enter_folder(self.lib_list);
                }
                self.lists_changed(res.map(|_| ()));
            }
            if let Some(id) = self.lib_list {
                if small_button_enabled(ui, tr("Rename"), named).clicked() {
                    let res = self.db.rename_list(id, &self.list_name);
                    if res.is_ok() {
                        self.list_name.clear();
                    }
                    self.lists_changed(res);
                }
                if self.delete_list == Some(id) {
                    field_label(ui, tr("Delete this folder and its subfolders? Titles stay saved."));
                    if small_button(ui, tr("Confirm deletion")).clicked() {
                        let res = self.db.delete_list(id);
                        if res.is_ok() {
                            self.enter_folder(self.lists.iter().find(|f| f.id == id).and_then(|f| f.parent));
                        }
                        self.lists_changed(res);
                    }
                    if small_button(ui, tr("Cancel")).clicked() {
                        self.delete_list = None;
                    }
                } else if small_button(ui, tr("Delete folder")).clicked() {
                    self.delete_list = Some(id);
                }
            }
        });
    }

    pub(crate) fn folder_card(&self, ui: &mut egui::Ui, folder: &List, size: egui::Vec2, want: &mut Vec<String>) -> (egui::Response, egui::Rect) {
        let (r, rect) = card(ui, size, &folder.name);
        if ui.is_rect_visible(r.rect) {
            let posters: Vec<_> =
                self.saved.iter().filter(|t| folder.keys.contains(&t.key) && t.poster.is_some()).take(4).filter_map(|t| self.card_image(&t.poster, want)).collect();
            if posters.is_empty() {
                card_text(ui, rect, &folder.name);
            } else {
                ui.painter().rect_filled(rect, 12, RAISED);
            }
            let area = rect.shrink(5.0);
            for (i, &texture) in posters.iter().enumerate() {
                let mut tile = area;
                if posters.len() > 1 {
                    if i % 2 == 0 {
                        tile.max.x = area.center().x - 1.5;
                    } else {
                        tile.min.x = area.center().x + 1.5;
                    }
                    if i + 2 < posters.len() {
                        tile.max.y = area.center().y - 1.5;
                    }
                    if i >= 2 {
                        tile.min.y = area.center().y + 1.5;
                    }
                }
                egui::Image::from_texture(texture).uv(cover_uv(tile, texture.size)).corner_radius(8).paint_at(ui, tile);
            }
            card_edge(ui, rect);
            card_badge(ui, rect, if folder.grouped { tr("Group") } else { tr("Folder") });
            let folders = self.lists.iter().filter(|f| f.parent == Some(folder.id)).count();
            let titles = folder.keys.len();
            card_caption(ui, &r, &folder.name, &trf!("Folders {folders} · Titles {titles}", folders, titles));
        }
        (r.on_hover_text(&folder.name), rect)
    }
}
