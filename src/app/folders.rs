//! Navigation, membership picker and poster covers for saved-title folders.
use crate::*;
use super::library_page::{Dragged, LibraryDrag, above_drag, released_on};

#[derive(Default)]
pub(crate) struct FolderPicker {
    parent: Option<i64>,
    name: String,
}

/// Walk upward iteratively so the path has no depth limit.
fn breadcrumbs(ui: &mut egui::Ui, folders: &[List], current: Option<i64>, mut ancestor: impl FnMut(&egui::Response, Option<i64>, &str)) -> Option<i64> {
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
                ancestor(&r, id, name);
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

impl FolderPicker {
    fn browse(&mut self, ui: &mut egui::Ui, folders: &[List], titles: &[SavedTitle]) -> Option<(i64, bool)> {
        let mut change = None;
        if let Some(current) = folders.iter().find(|f| Some(f.id) == self.parent) {
            ui.horizontal(|ui| {
                let parent = folders.iter().find(|f| Some(f.id) == current.parent);
                let name = parent.map_or(tr("All saved"), |f| &f.name);
                if icon_button(ui, icons::ARROW_LEFT, &trf!("Open {name}", name), true).clicked() {
                    self.parent = current.parent;
                }
                ui.add(egui::Label::new(RichText::new(&current.name).strong()).truncate());
            });
        }
        let parent = self.parent;
        egui::ScrollArea::vertical().id_salt(parent).max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
            let mut children = folders.iter().filter(|f| f.parent == parent).peekable();
            if children.peek().is_none() {
                ui.add_space(8.0);
                ui.weak(tr("No folders here yet."));
                ui.add_space(8.0);
            }
            for folder in children {
                ui.horizontal(|ui| {
                    if let Some(on) = membership_row(ui, folder, titles) {
                        change = Some((folder.id, on));
                    }
                    if icon_button(ui, icons::CARET_RIGHT, &trf!("Open {name}", name = folder.name), true).clicked() {
                        self.parent = Some(folder.id);
                    }
                });
            }
        });

        change
    }
}

fn membership_row(ui: &mut egui::Ui, folder: &List, titles: &[SavedTitle]) -> Option<bool> {
    let count = titles.iter().filter(|t| folder.keys.contains(&t.key)).count();
    let mut on = count == titles.len();
    let mixed = count > 0 && !on;
    let mut label = format!("{} · {}", tr("Folder"), folder.name);
    if mixed {
        label.push_str(&format!(" · {count}/{}", titles.len()));
    }
    let size = vec2(ui.available_width() - 32.0 - ui.spacing().item_spacing.x, 36.0);
    let check = ui
        .allocate_ui_with_layout(size, Layout::top_down_justified(Align::Min), |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.spacing_mut().interact_size.y = size.y;
            ui.spacing_mut().icon_width = 18.0;
            ui.spacing_mut().icon_spacing = 10.0;
            if count > 0 {
                let fill = ui.visuals().selection.bg_fill;
                ui.visuals_mut().widgets.inactive.bg_fill = fill;
            }
            ui.add(egui::Checkbox::new(&mut on, &folder.name).indeterminate(mixed))
        })
        .inner;
    check.accessible_name(label).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&folder.name).changed().then_some(on)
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
            ui.set_width(320.0);
            ui.spacing_mut().button_padding = vec2(12.0, 6.0);
            let mut change = None;
            let create = egui::Frame::NONE
                .inner_margin(8)
                .show(ui, |ui| {
                    let picker = &mut self.folder_picker;
                    ui.horizontal(|ui| {
                        ui.label(heading_text(ui, label, 17.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, icons::X, tr("Close"), true).clicked() {
                                ui.close();
                            }
                        });
                    });
                    let context = if bulk { trf!("{n} selected", n = titles.len()) } else { titles[0].title.clone() };
                    ui.add(egui::Label::new(RichText::new(context).weak()).truncate());
                    ui.add_space(4.0);
                    ui.separator();
                    change = picker.browse(ui, &self.lists, titles);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.set_min_height(32.0);
                        let field = ui.visuals().panel_fill;
                        let edit = egui::TextEdit::singleline(&mut picker.name)
                            .hint_text(tr("New folder"))
                            .char_limit(60)
                            .desired_width(ui.available_width() - 88.0)
                            .margin(egui::Margin::symmetric(10, 7))
                            .background_color(field);
                        let r = text_field(ui, edit)
                            .accessible_name(tr("New folder name"));
                        let named = !picker.name.trim().is_empty();
                        small_button_enabled(ui, tr("Create"), named).clicked() || (named && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    })
                    .inner
                })
                .inner;
            let picker = &mut self.folder_picker;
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
        let next = breadcrumbs(ui, &self.lists, self.lib_list, |r, parent, name| {
            let drag = egui::DragAndDrop::payload::<LibraryDrag>(&r.ctx);
            if let Some(Dragged::Folder(id)) = drag.as_deref().map(|d| &d.item) {
                if r.contains_pointer() {
                    // The card in hand covers the crumb, so its name is painted again above.
                    let painter = above_drag(&painter, r.id);
                    painter.rect(r.rect, 6, egui::Color32::BLACK, (2.0, accent(&r.ctx)), egui::StrokeKind::Inside);
                    painter.text(r.rect.center(), egui::Align2::CENTER_CENTER, name, egui::TextStyle::Button.resolve(&r.ctx.global_style()), egui::Color32::WHITE);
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
            let edit = text_field(ui, egui::TextEdit::singleline(&mut self.list_name).hint_text(tr("Folder name")).char_limit(60).desired_width(160.0))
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
            self.paint_folder(ui, rect, folder, want);
            let folders = self.lists.iter().filter(|f| f.parent == Some(folder.id)).count();
            let titles = folder.keys.len();
            card_caption(ui, &r, &folder.name, &trf!("Folders {folders} · Titles {titles}", folders, titles));
        }
        (r.on_hover_text(&folder.name), rect)
    }

    /// Up to four posters from the folder in `rect`, or its name if there are none.
    pub(super) fn paint_folder(&self, ui: &egui::Ui, rect: egui::Rect, folder: &List, want: &mut Vec<String>) {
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
    }
}
