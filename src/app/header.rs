//! The floating header, the search palette and the toasts over every page; tab and Back navigation.

use crate::*;
use crate::widgets::motion::Transition;

/// A new message slides in from the right, and one dismissed with the pointer leaves the same way. A replacement in the same slot stays open.
fn toast(ui: &mut egui::Ui, id: egui::Id, message: &str, reduced: bool, contents: impl FnOnce(&mut egui::Ui) -> Option<egui::Response>) -> bool {
    let exit = Transition::new(id, id.with(message));
    let progress = exit.progress(ui.ctx(), if reduced { 0.1 } else { 0.2 });
    if progress == Some(1.0) {
        ui.ctx().request_repaint();
        return true;
    }
    let closing = progress.is_some();
    let out = progress.unwrap_or(0.0);
    let inward = entrance(ui.ctx(), id, message).progress(ui.ctx(), if reduced { 0.1 } else { 0.2 }).unwrap_or(1.0);
    let shift = if reduced { 0.0 } else { 12.0 * (1.0 - inward + out) };
    let dismiss = ui.with_visual_transform(egui::emath::TSTransform::from_translation(vec2(shift, 0.0)), |ui| {
        if closing {
            ui.disable();
        }
        // Not multiplied: a disabled ui is already at half.
        ui.set_opacity(inward * (1.0 - out));
        panel(ui, 25.0, egui::Margin { left: 20, right: 9, top: 9, bottom: 9 }, |ui| {
            ui.style_mut().override_font_id = Some(egui::FontId::proportional(13.0));
            ui.visuals_mut().override_text_color = Some(soft(ui));
            contents(ui)
        }).inner
    }).inner;
    if let Some(r) = dismiss.filter(|r| r.clicked()) {
        if !r.clicked_by(egui::PointerButton::Primary) {
            return true;
        }
        exit.start(ui.ctx());
    }
    false
}

/// The way in of `message`, started when it was not in its slot in the last frame.
fn entrance(ctx: &egui::Context, id: egui::Id, message: &str) -> Transition {
    // The main window and the player's own both show toasts, each counting its own frames.
    let (slot, content) = (id.with(("entrance", ctx.viewport_id())), id.with(message));
    let frame = ctx.cumulative_frame_nr();
    let last = ctx.data_mut(|d| {
        let last = d.get_temp::<(egui::Id, u64)>(slot);
        d.insert_temp(slot, (content, frame));
        last
    });
    let entrance = Transition::new(slot, content);
    if last.is_none_or(|(shown, n)| shown != content || frame > n + 1) {
        entrance.start(ctx);
    }
    entrance
}

/// Between the nav island and the round buttons after it.
const HEADER_GAP: f32 = 8.0;
/// The avatar's button stands in this far from the page's edge, for the ring around it.
const AVATAR_INSET: f32 = 5.0;

impl App {
    pub(crate) fn main_tab_visible(&self, tab: Tab) -> bool {
        match tab {
            Tab::Home => true,
            Tab::Discover => self.show_discover,
            Tab::Library => self.show_library,
            Tab::Addons | Tab::Settings => false,
        }
    }

    pub(crate) fn main_tabs(&self) -> Vec<(Tab, &'static str)> {
        [(Tab::Home, tr("Home")), (Tab::Discover, tr("Discover")), (Tab::Library, tr("Library"))]
            .into_iter().filter(|(tab, _)| self.main_tab_visible(*tab)).collect()
    }

    /// A hidden page never shows, even for one frame; a saved tab or an install link may point there.
    /// A locked profile hides Addons.
    pub(crate) fn leave_hidden_tab(&mut self) {
        let hidden = match self.tab {
            Tab::Addons => self.locked(),
            Tab::Settings => false,
            tab => !self.main_tab_visible(tab),
        };
        if hidden {
            self.tab = Tab::Home;
        }
    }

    /// Floating header over the page: logo, centered nav, search and queue buttons, profile menu.
    /// `scrolled`: the page's scroll offset; the header turns solid as content moves under it.
    /// `banner`: the page starts with art under the header, not with a title right below it.
    pub(crate) fn ui_header(&mut self, ui: &mut egui::Ui, full: egui::Rect, scrolled: f32, banner: bool) {
        let ctx = ui.ctx().clone();
        let bar = egui::Rect::from_min_size(full.min, vec2(full.width(), HEADER_H));
        let bg = ui.visuals().panel_fill;
        // Registered before the header's buttons and after the page: clicks between the buttons stop here, not on what scrolled under it.
        ui.interact(bar, ui.make_persistent_id("header"), Sense::click());
        // Holds contrast behind the controls. Longer over art; on the other pages it would dim their title.
        let end = if banner { 120.0 } else { HEADER_H };
        fade(ui.painter(), bar.with_max_y(bar.top() + end), bg.gamma_multiply(0.9), Color32::TRANSPARENT);
        ui.painter().rect_filled(bar, 0, bg.gamma_multiply((scrolled / 100.0).clamp(0.0, 0.92)));
        let inset = ((full.width() - 1216.0) * 0.5).max(if full.width() < 768.0 { 24.0 } else { 32.0 });
        let inner = bar.shrink2(vec2(inset, 0.0));
        let left_end = ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.add(egui::Image::new((logo(ui.ctx()).id(), vec2(22.0, 22.0))).alt_text("Stremflix-rs"));
            // A narrow window has room for the logo only.
            if inner.width() >= 720.0 {
                ui.add_space(2.0);
                ui.label(RichText::new("Stremflix").size(16.0).family(bold()).color(ui.visuals().strong_text_color()));
            }
            if self.tab == Tab::Home && (self.selected.is_some() || self.search_page.is_some()) {
                ui.add_space(14.0);
                if header_button(ui, icons::ARROW_LEFT, tr("Back to browse")).clicked() {
                    self.go_back();
                }
            }
            // A clicked title shows no page until its addons reply.
            if let Some(title) = self.loading() {
                ui.add_space(12.0);
                ui.spinner().on_hover_text(trf!("Loading {title}", title));
            }
            ui.min_rect().right()
        }).inner;
        let locked = self.locked();
        let tabs = self.main_tabs();
        // Keep the tabs centered when Back or the loading spinner appears.
        let nav_w = tabs.iter().map(|(_, name)| nav_width(ui, name)).sum::<f32>() + 2.0 * (tabs.len() - 1) as f32 + 10.0;
        let right_controls = AVATAR_INSET + 32.0 + 10.0 + 2.0 * (HEADER_GAP + 42.0);
        let left = (bar.center().x - nav_w * 0.5).max(left_end + 10.0).min(inner.right() - right_controls - nav_w);
        let nav = egui::Rect::from_min_size(pos2(left, bar.center().y - 22.0), vec2(nav_w, 44.0));
        nav_groove(ui, nav);
        let pill_slot = ui.painter().add(egui::Shape::Noop);
        let mut sel_rect = None;
        let mut clicked = None;
        ui.scope_builder(UiBuilder::new().max_rect(nav.shrink(5.0)).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (tab, name) in tabs {
                let current = self.tab == tab
                    && (tab != Tab::Home || (self.selected.is_none() && self.search_page.is_none()));
                let r = nav_tab(ui, name, current);
                if current {
                    sel_rect = Some((r.id, r.rect));
                }
                if r.clicked() {
                    clicked = Some(tab);
                }
            }
        });
        // After the loop, so every tab in this frame agrees on which one is current.
        if let Some(tab) = clicked {
            self.go_tab(tab);
        }
        if let Some((id, target)) = sel_rect {
            let rect = self.pill_rect(&ctx, id, target);
            ui.painter().set(pill_slot, nav_pill(&ctx, rect));
        } else {
            self.pill = None;
        }
        let search = egui::Rect::from_min_size(pos2(nav.right() + HEADER_GAP, bar.center().y - 21.0), vec2(42.0, 42.0));
        let r = ui.put(search, |ui: &mut egui::Ui| header_button(ui, icons::MAGNIFYING_GLASS, tr("Search")));
        let ran = ui.input_mut(|i| self.shortcuts.take(Scope::Pages, &mut i.events, self.had_focus));
        if r.clicked() || ran.contains(&Action::Search) || ran.contains(&Action::SearchAlt) {
            // Opens empty, so recent searches show.
            (self.search_open, self.search) = (true, String::new());
        }
        self.ui_queue_button(ui, search.translate(vec2(42.0 + HEADER_GAP, 0.0)));
        let shown = if self.profile.is_empty() { tr("Default").to_string() } else { self.profile.clone() };
        let r = ui.put(egui::Rect::from_center_size(pos2(inner.right() - AVATAR_INSET - 16.0, bar.center().y), vec2(32.0, 32.0)), |ui: &mut egui::Ui| avatar(ui, &shown)).on_hover_text(if locked { tr("Settings") } else { tr("Addons and settings") });
        // Flush with the page's edge, which the button stands in from.
        let edge = egui::PopupAnchor::ParentRect(r.rect.with_max_x(inner.right()));
        menu(egui::Popup::menu(&r).anchor(edge).align(egui::RectAlign::BOTTOM_END).gap(13.0), |ui| {
            ui.set_width(238.0);
            ui.add_space(9.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                section_label(ui, &shown);
            });
            ui.add_space(4.0);
            if !locked && menu_item(ui, icons::PUZZLE_PIECE, tr("Addons")).clicked() {
                self.go_tab(Tab::Addons);
            }
            if menu_item(ui, icons::GEAR, tr("Settings")).clicked() {
                self.go_tab(Tab::Settings);
            }
            // The account is among the settings a lock hides.
            if !locked {
                self.account_item(ui);
            }
            if menu_item(ui, icons::CHAT_CIRCLE_TEXT, tr("Send feedback")).on_hover_text(tr("Report a bug or suggest an idea on GitHub")).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(stremflix_rs::update::issues_url()));
            }
        });
    }

    /// Signs out of the Stremio account, or opens its sign-in form in Settings.
    fn account_item(&mut self, ui: &mut egui::Ui) {
        if let Some(email) = &self.account {
            let note = trf!("Signed in as {email}", email);
            if menu_item(ui, icons::SIGN_OUT, tr("Sign out of Stremio")).on_hover_text(note).clicked() {
                self.sign_out(ui.ctx());
            }
        } else if menu_item(ui, icons::SIGN_IN, tr("Sign in to Stremio")).clicked() {
            self.settings_section = super::settings_page::Section::Profile;
            self.go_tab(Tab::Settings);
        }
    }

    /// Search as a centered command palette over the dimmed page: recent searches or matching titles.
    pub(crate) fn ui_search_palette(&mut self, ctx: &egui::Context) {
        if !self.search_open {
            return;
        }
        let id = egui::Id::unique("search_palette");
        // At once: it mostly opens from the keyboard, many times a day.
        let area = egui::Modal::default_area(id).fade_in(false).anchor(egui::Align2::CENTER_TOP, vec2(0.0, ctx.content_rect().height() * 0.15));
        if let Some(suggestions) = &mut self.suggestions {
            suggestions.navigate(ctx);
        }
        let mut open = None;
        let (mut run, mut del, mut clear) = (None, None, false);
        let resp = egui::Modal::new(id).area(area).frame(egui::Frame::NONE).backdrop_color(DIM).show(ctx, |ui| panel(ui, DIALOG_RADIUS, 0, |ui| {
            ui.set_width((ctx.content_rect().width() - 32.0).min(578.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            let weak = ui.visuals().weak_text_color();
            egui::Frame::NONE.inner_margin(egui::Margin { left: 23, right: 24, top: 16, bottom: 17 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Tall enough for the ESC tag, so the icon and the field center on it.
                    ui.set_min_height(28.0);
                    ui.label(RichText::new(icons::MAGNIFYING_GLASS).family(phosphor()).size(18.0).color(soft(ui)));
                    let edit = egui::TextEdit::singleline(&mut self.search).hint_text(tr("Search titles, people, genres…")).font(egui::FontId::proportional(13.0)).desired_width(ui.available_width() - 52.0);
                    let r = bare_text_field(ui, edit).accessible_name(tr("Search"));
                    // Checked before focus is taken back below, which would clear `lost_focus`.
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.search.trim().is_empty() {
                        run = Some(self.search.clone());
                    } else if ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    tag(ui, "ESC");
                });
            });
            let line = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), line, egui::Stroke::new(1.0, tint(ui, 30)));
            egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 10)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                open = self.ui_suggestions(ui, run.is_some());
                if !self.search.trim().is_empty() {
                    return;
                }
                if self.search_history.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(27.0);
                        caption(ui, tr("Start typing to search…"));
                        ui.add_space(33.0);
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        caption(ui, tr("Recent searches"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| clear = link_button(ui, tr("Clear")).clicked());
                    });
                    egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.85 - 120.0).show(ui, |ui| {
                        for (i, q) in self.search_history.iter().enumerate() {
                            let r = menu_item(ui, icons::MAGNIFYING_GLASS, q);
                            let x = egui::Rect::from_center_size(pos2(r.rect.right() - 20.0, r.rect.center().y), vec2(28.0, 28.0));
                            let xr = ui.interact(x, r.id.with("remove"), Sense::click()).on_hover_text(tr("Remove"));
                            xr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Remove {q} from recent searches", q)));
                            if r.hovered() || xr.hovered() {
                                ui.painter().text(x.center(), egui::Align2::CENTER_CENTER, icons::X, egui::FontId::new(14.0, phosphor()), weak);
                            }
                            if xr.clicked() {
                                del = Some(i);
                            } else if r.clicked() {
                                run = Some(q.clone());
                            }
                        }
                    });
                }
            });
        }).inner);
        if clear || del.is_some() {
            match del {
                Some(i) => drop(self.search_history.remove(i)),
                None => self.search_history.clear(),
            }
            self.save_search_history();
        }
        if let Some(meta) = open {
            self.remember_search(&meta.name);
            self.enter_title();
            self.open_meta(ctx, meta, false);
            self.search_open = false;
        } else if let Some(q) = run {
            self.search = q;
            self.search(ctx);
            self.search_open = false;
        } else if resp.should_close() {
            self.search_open = false;
        }
        if !self.search_open {
            self.suggestions = None;
        }
    }

    /// Errors, notices and the update offer as cards in a corner: the bottom right, or the top right under the player's top bar,
    /// clear of its controls.
    pub(crate) fn ui_toasts(&mut self, ctx: &egui::Context, over_player: bool) {
        if let Some((_, until)) = &self.removed {
            let left = until - ctx.input(|i| i.time);
            if left <= 0.0 {
                self.removed = None;
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(left));
            }
        }
        if self.error.is_none() && self.notice.is_none() && self.removed.is_none() && self.update.is_none() {
            return;
        }
        let (corner, offset) = if over_player { (egui::Align2::RIGHT_TOP, vec2(-24.0, 92.0)) } else { (egui::Align2::RIGHT_BOTTOM, vec2(-24.0, -24.0)) };
        egui::Area::new(egui::Id::unique("toasts")).fade_in(false).order(egui::Order::Foreground).anchor(corner, offset).show(ctx, |ui| {
            ui.set_max_width(440.0);
            let id = ui.scope_id();
            if let Some(e) = self.error.clone()
                && toast(ui, id.with("error"), &e, self.reduce_motion, |ui| Some(dismissible(ui, RichText::new(trf!("Error: {e}", e)).color(ERROR))))
            {
                self.error = None;
            }
            if let Some(n) = self.notice.clone()
                && toast(ui, id.with("notice"), &n, self.reduce_motion, |ui| Some(dismissible(ui, n.as_str())))
            {
                self.notice = None;
            }
            if let Some((points, _)) = self.removed.clone()
                && let Some(p) = points.first()
            {
                let mut undo = false;
                let message = trf!("Removed {title} from Continue Watching.", title = p.title);
                let gone = toast(ui, id.with("removed"), &p.key, self.reduce_motion, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(32.0);
                        ui.scope(|ui| {
                            ui.set_max_width((ui.available_width() - 180.0).max(40.0));
                            ui.add(egui::Label::new(message).wrap());
                        });
                        undo = secondary_button(ui, tr("Undo")).clicked();
                        Some(secondary_button(ui, tr("Dismiss")))
                    }).inner
                });
                if undo {
                    self.undo_removal(&points);
                }
                if undo || gone {
                    self.removed = None;
                }
            }
            if let Some((url, asset)) = self.update.clone()
                && toast(ui, id.with("update"), &url, self.reduce_motion, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(32.0);
                        ui.label(tr("A new version is available."));
                        if self.installing {
                            ui.spinner();
                            ui.label(tr("Installing…"));
                        } else if let Some(asset) = asset
                            && secondary_button(ui, tr("Install")).on_hover_text(tr("Download it and replace this build; it runs after a restart")).clicked()
                        {
                            self.installing = true;
                            let (tx, ctx) = (self.tx.clone(), ui.ctx().clone());
                            self.rt.spawn(async move {
                                let _ = tx.send(Msg::UpdateInstalled(stremflix_rs::update::install(&asset).await.map_err(|e| format!("{e:#}"))));
                                wake_main(&ctx);
                            });
                        }
                        ui.hyperlink_to(tr("Release page"), &url);
                        (!self.installing).then(|| secondary_button(ui, tr("Dismiss")))
                    }).inner
                })
            {
                self.update = None;
            }
        });
    }

    /// Put a title's resume points back in Continue Watching, except any played again since.
    fn undo_removal(&mut self, gone: &[Progress]) {
        if let Err(e) = self.db.restore_progress(gone) {
            report(&mut self.error, format!("saving progress: {e:#}"));
        }
        self.reload_history();
    }

    /// Nav pill position: eases from where it is to the selected tab, or jumps there with reduced motion.
    fn pill_rect(&mut self, ctx: &egui::Context, id: egui::Id, target: egui::Rect) -> egui::Rect {
        const DURATION: f64 = 0.25;
        let now = ctx.input(|i| i.time);
        let (tab, from, to, start) = self.pill.get_or_insert((id, target, target, now));
        if *tab != id {
            // Restart from the pill's current spot, so a mid-slide click doesn't jump.
            let t = ((now - *start) / DURATION).clamp(0.0, 1.0) as f32;
            *from = from.lerp_towards(to, motion::ease_out(t));
            (*tab, *start) = (id, now);
        }
        *to = target; // Follow window resizes without restarting.
        if self.reduce_motion {
            return target;
        }
        let t = ((now - *start) / DURATION).clamp(0.0, 1.0) as f32;
        if t < 1.0 {
            ctx.request_repaint();
        }
        from.lerp_towards(to, motion::ease_out(t))
    }

    /// A nav click. Home while already on Home also leaves the open title, like Back; from another tab it returns to that title.
    pub(crate) fn go_tab(&mut self, tab: Tab) {
        self.cancel_opening();
        if tab == Tab::Home && self.tab == Tab::Home && self.selected.is_some() {
            self.close_details();
        }
        self.previous_pages.clear();
        self.browse_origin = None;
        self.tab = tab;
        self.search_page = None;
    }

    /// Escape or the mouse's back button: leave the innermost lookup, title or search.
    pub(crate) fn go_back(&mut self) {
        if self.cancel_opening() {
            if self.selected.is_none() && self.search_page.is_none() && let Some(tab) = self.browse_origin.take() {
                self.tab = tab;
            }
        } else if self.tab == Tab::Home {
            self.back_one_page();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_avatar_stands_clear_of_the_queue_button_in_the_narrowest_window() {
        let (_dir, mut app) = crate::tests::test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.enable_accesskit();
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), MIN_WINDOW.into())), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let full = ui.max_rect();
            app.ui_header(ui, full, 0.0, true);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let bounds = |label| nodes.iter().find(|(_, n)| n.label() == Some(label)).and_then(|(_, n)| n.bounds()).unwrap();
        // The avatar's ring is 3 wider than its button.
        let gap = bounds(tr("Profile menu")).x0 - 3.0 - bounds(tr("Queue")).x1;
        assert!(gap >= 6.0, "{gap}");
    }

    #[test]
    fn a_toast_fades_in_and_leaves_from_full_opacity() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("slot");
        let opacity = |time, message: &str| {
            let mut seen = 0.0;
            ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
                toast(ui, id, message, false, |ui| {
                    seen = ui.opacity();
                    None
                });
            }).textures_delta.clear();
            seen
        };
        assert_eq!(opacity(0.0, "one"), 0.0);
        let midway = opacity(0.05, "one");
        assert!(midway > 0.0 && midway < 1.0);
        assert_eq!(opacity(1.0, "one"), 1.0);
        Transition::new(id, id.with("one")).start(&ctx);
        assert_eq!(opacity(1.0, "one"), 1.0);
        assert!(opacity(1.05, "one") < 1.0);
        assert_eq!(opacity(1.06, "two"), 0.0, "what replaces it comes in anew");
    }

    #[test]
    fn keyboard_dismissal_is_immediate() {
        let ctx = egui::Context::default();
        let mut dismissed = false;
        for events in [vec![], vec![crate::tests::key(egui::Key::Enter)]] {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                dismissed |= toast(ui, ui.scope_id(), "notice", false, |ui| {
                    let r = ui.button("Dismiss");
                    r.request_focus();
                    Some(r)
                });
            }).textures_delta.clear();
        }
        assert!(dismissed);
    }

    #[test]
    fn the_profile_menu_signs_in_and_out() {
        use crate::tests::{click_on, page_frame, test_app};
        let header = |app: &mut App, ui: &mut egui::Ui| {
            let full = ui.max_rect();
            app.ui_header(ui, full, 0.0, false);
        };
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        click_on(&mut app, &ctx, header, "Profile menu");
        click_on(&mut app, &ctx, header, "Sign in to Stremio");
        assert!(app.tab == Tab::Settings);
        assert!(page_frame(&ctx, vec![], |ui| app.ui_settings(ui)).contains_key("Password"), "opens at the sign-in form");

        // Signing out tells the server: keep that off the network.
        app.account_api = "http://127.0.0.1:1".into();
        app.account = Some("me@example.com".into());
        settings::STREMIO_AUTH.set(&app.db, &Some("key".into())).unwrap();
        settings::STREMIO_EMAIL.set(&app.db, &"me@example.com".into()).unwrap();
        app.child_pin = "1234".into();
        let menu = click_on(&mut app, &ctx, header, "Profile menu");
        assert!(menu.contains_key("Send feedback") && !menu.contains_key("Sign out of Stremio"), "a lock hides the account");
        app.child_pin.clear();
        assert!(!page_frame(&ctx, vec![], |ui| header(&mut app, ui)).contains_key("Sign in to Stremio"));
        click_on(&mut app, &ctx, header, "Sign out of Stremio");
        assert_eq!(app.account, None);
        assert_eq!(settings::STREMIO_AUTH.get(&app.db).unwrap(), None, "still signed out after a restart");
        assert_eq!(settings::STREMIO_EMAIL.get(&app.db).unwrap(), "");
    }
}
