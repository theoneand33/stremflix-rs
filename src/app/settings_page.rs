//! The Settings tab, the profile lock, and the Stremio account.

use crate::*;

/// An `end_row` whose choices, `size` in all, are added from left to right, so Tab goes through them in that order.
fn end_group(ui: &mut egui::Ui, label: &str, size: egui::Vec2, add: impl FnOnce(&mut egui::Ui)) {
    end_row(ui, label, size.y, |ui, _| {
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            add(ui);
        });
    });
}

impl App {
    /// Profile switcher and the child-safe lock. True while the profile is locked: the rest of Settings stays hidden.
    pub(crate) fn ui_profile(&mut self, ui: &mut egui::Ui) -> bool {
        let shown = |p: &str| if p.is_empty() { tr("Default").to_string() } else { p.to_string() };
        if self.locked() {
            caption(ui, trf!("{profile} is child-safe: addons and settings are locked.", profile = shown(&self.profile)));
            if pin_row(ui, &mut self.pin_entry, tr("Unlock")) {
                if self.pin_entry == self.child_pin {
                    self.set_child_pin(ui.ctx(), String::new());
                } else {
                    report(&mut self.error, tr("wrong PIN"));
                }
                self.pin_entry.clear();
            }
            return self.locked();
        }
        let names = profile::list(&self.root);
        let switch = end_row(ui, tr("Profile"), 32.0, |ui, _| {
            ui.spacing_mut().combo_width = 160.0;
            let switch = Button::secondary(tr("Switch")).enabled(self.profile_next != self.profile).show(ui).clicked();
            dropdown(ui, "profiles", tr("Profile"), shown(&self.profile_next), |ui| {
                for name in std::iter::once(String::new()).chain(names) {
                    let label = shown(&name);
                    ui.selectable_value(&mut self.profile_next, name, label);
                }
            });
            switch
        });
        if switch {
            self.request_profile(ui.ctx(), self.profile_next.clone());
        }
        if form_row(ui, tr("New profile"), &mut self.profile_new, tr("Name"), tr("Create"), Some(tr("A profile has its own addons, library, progress and settings")), false) {
            match profile::valid_name(&self.profile_new) {
                Some(name) => self.request_profile(ui.ctx(), name.to_owned()),
                None => report(&mut self.error, profile::NAME_ERROR),
            }
        }
        if pin_row(ui, &mut self.pin_entry, tr("Lock")) {
            let pin = std::mem::take(&mut self.pin_entry);
            self.set_child_pin(ui.ctx(), pin);
        }
        caption(ui, tr("Child-safe: a PIN locks this profile. It hides the Addons page, these settings and addons flagged adult until the PIN is entered here."));
        self.locked()
    }

    /// Lock the profile with `pin`, or unlock it with an empty one, and reload the addons either way.
    pub(crate) fn set_child_pin(&mut self, ctx: &egui::Context, pin: String) {
        if let Err(e) = settings::CHILD_PIN.set(&self.db, &pin) {
            return report(&mut self.error, format!("saving the PIN: {e:#}"));
        }
        self.profile_next = self.profile.clone();
        self.child_pin = pin;
        if let (true, Ok(urls)) = (self.locked(), self.db.unrated_addons()) && !urls.is_empty() {
            let client = self.client.clone();
            self.spawn(ctx, async move {
                let mut found = Vec::new();
                for u in urls {
                    // A failed fetch leaves the addon hidden.
                    if let Ok(m) = client.fetch_manifest(&u).await {
                        found.push((u, m));
                    }
                }
                Ok(Msg::Rated(found))
            });
        }
        self.reload_addons();
        // Unfinished automatic downloads may come from one: they are looked up again among the addons left.
        if self.locked() {
            let step = self.queue.forget_auto(&self.db);
            self.apply_downloads(ctx, step);
            self.auto.recheck = true;
        }
        // Nothing loaded from a now hidden addon stays open, and replies still on their way are dropped (`nav`).
        self.close_details();
        self.store.clear();
        (self.search_page, self.discover) = (None, Discover::default());
        self.build_rows(ctx);
    }

    pub(crate) fn ui_settings(&mut self, ui: &mut egui::Ui) {
        browse_heading(ui, tr("Settings"));
        if self.locked() {
            section_heading(ui, tr("Profile"));
            self.ui_profile(ui);
            return;
        }
        self.settings_layout(ui);
    }

    fn controls(&mut self, ui: &mut egui::Ui, section: Section) {
        let mut save = Vec::new();
        ui.push_id(section, |ui| {
            ui.spacing_mut().item_spacing.y = 9.0;
            match section {
                Section::Appearance => self.settings_appearance(ui, &mut save),
                Section::Profile => self.settings_profile(ui),
                Section::Statistics => self.settings_statistics(ui),
                Section::Home => self.settings_home(ui, &mut save),
                Section::Player => self.settings_player(ui, &mut save),
                Section::Shortcuts => self.settings_shortcuts(ui),
                Section::Subtitles => self.settings_subtitles(ui, &mut save),
                Section::Languages => self.settings_languages(ui, &mut save),
                Section::Torrents => self.settings_torrents(ui, &mut save),
                Section::Downloads => self.settings_downloads(ui),
                Section::Network => self.settings_network(ui, &mut save),
                Section::Data => self.settings_data(ui),
            }
        });
        for (k, v) in save {
            if let Err(e) = self.db.set_setting(k, &v) {
                report(&mut self.error, format!("saving {k}: {e:#}"));
            }
        }
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let languages: Vec<_> = std::iter::once((tr("System default"), String::new())).chain(LANGUAGES.iter().map(|l| (l.name, l.code.to_string()))).collect();
        if combo_row(ui, tr("Language"), &mut self.language, &languages) {
            stremflix_rs::i18n::set(&self.language, &self.locales);
            save.push(settings::LANGUAGE.entry(&self.language));
            // Home rows and the tray menu were labelled when they were built.
            self.build_rows(ui.ctx());
            if let Some(t) = &self.tray {
                t.relabel(&self.rt);
            }
        }
        end_group(ui, tr("Theme"), vec2(280.0, 100.0), |ui| {
            for (name, light) in [(tr("Dark"), false), (tr("Light"), true)] {
                let selected = self.light == light;
                let (rect, r) = ui.allocate_exact_size(vec2(136.0, 94.0), Sense::click());
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, name));
                let p = ui.painter();
                let (bg, ink) = if light { (Color32::from_gray(238), BG) } else { (RAISED, Color32::WHITE) };
                p.rect_filled(rect, 12, bg);
                let a = accent(ui.ctx());
                let origin = rect.min + vec2(14.0, 13.0);
                p.rect_filled(egui::Rect::from_min_size(origin, vec2(44.0, 6.0)), 3, ink);
                for i in 0..4 {
                    let tile = egui::Rect::from_min_size(origin + vec2(i as f32 * 28.0, 14.0), vec2(24.0, 30.0));
                    p.rect_filled(tile, 4, if i == 0 { a } else { ink.gamma_multiply(0.15) });
                }
                p.text(origin + vec2(0.0, 62.0), egui::Align2::LEFT_CENTER, name, egui::FontId::new(14.0, bold()), ink);
                if selected {
                    p.text(rect.right_bottom() - vec2(23.0, 19.0), egui::Align2::CENTER_CENTER, icons::CHECK, egui::FontId::new(18.0, phosphor()), a);
                }
                if selected || r.hovered() {
                    p.rect_stroke(rect.expand(2.0), 14, egui::Stroke::new(2.0, if selected { a } else { tint(ui, 80) }), egui::StrokeKind::Outside);
                }
                focus_ring(ui, &r, 12);
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !selected {
                    self.light = light;
                    save.push(settings::THEME_LIGHT.entry(&light));
                }
            }
        });
        end_group(ui, tr("Accent"), vec2(144.0, 30.0), |ui| {
            for (i, (name, color)) in ACCENTS.iter().enumerate() {
                if swatch(ui, tr(name), *color, self.accent == i).clicked() && self.accent != i {
                    self.accent = i;
                    save.push(settings::ACCENT.entry(&name.to_string()));
                }
            }
        });
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            let step = stepper(ui, tr("UI scale"), &format!("{:.0}%", self.ui_scale * 100.0));
            if step != 0 {
                self.set_scale(ui.ctx(), self.ui_scale + step as f32 * 0.25);
            }
        });
        caption(ui, tr("Also Ctrl and +, Ctrl and −, Ctrl and 0."));
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            if switch_row(ui, tr("Reduce motion"), &mut self.reduce_motion).changed() {
                save.push(settings::REDUCE_MOTION.entry(&self.reduce_motion));
            }
        });
        if !save.is_empty() {
            apply_theme(ui.ctx(), self.light, ACCENTS[self.accent].1);
        }
        row_title(ui, tr("Customize navigation"));
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            for (label, setting, on) in [
                (tr("Show Discover"), &settings::SHOW_DISCOVER, &mut self.show_discover),
                (tr("Show Library"), &settings::SHOW_LIBRARY, &mut self.show_library),
                (tr("Show Calendar in Library"), &settings::SHOW_CALENDAR, &mut self.show_calendar),
            ] {
                if switch_row(ui, label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
        });
        caption(ui, tr("Hiding a section keeps its data."));
        let mut choices = vec![(tr("Last used tab"), None)];
        choices.extend(self.main_tabs().into_iter().map(|(tab, label)| (label, Some(tab))));
        // Hiding the chosen tab restores the default in the same settings update.
        let mut startup = self.startup_tab.filter(|tab| self.main_tab_visible(*tab));
        combo_row(ui, tr("Startup tab"), &mut startup, &choices);
        if startup != self.startup_tab {
            self.startup_tab = startup;
            save.push(STARTUP_TAB.entry(&startup));
        }
    }

    fn settings_profile(&mut self, ui: &mut egui::Ui) {
        if self.ui_profile(ui) { return; }
        row_title(ui, tr("Stremio account"));
        let ctx = ui.ctx().clone();
        if let Some(email) = self.account.clone() {
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                ui.label(trf!("Signed in as {email}", email));
                let busy = self.account_busy;
                if ui.add_enabled_ui(!busy, |ui| primary_button(ui, tr("Sync now"))).inner.on_hover_text(tr("Upload changes made here, then download the account's")).clicked() {
                    self.sync_account(&ctx, true);
                }
                if busy {
                    ui.spinner();
                }
                if secondary_button(ui, tr("Sign out")).clicked() {
                    let account = self.account();
                    let cleared = self.db.transaction(|| settings::STREMIO_AUTH.clear(&self.db).and_then(|()| settings::STREMIO_EMAIL.clear(&self.db)));
                    match cleared {
                        Ok(()) => {
                            // A running sync for this key is dropped when it ends.
                            (self.account, self.account_busy, self.account_note) = (None, false, None);
                            // Best effort: the key is already forgotten locally.
                            if let Some(account) = account {
                                self.rt.spawn(async move { account.logout().await.inspect_err(|e| stremflix_rs::elog!("Stremio sign-out: {e:#}")) });
                            }
                        }
                        Err(e) => report(&mut self.error, format!("signing out: {e:#}")),
                    }
                }
            });
            caption(ui, tr("Addons, library, watched marks and resume points sync by themselves, both ways. Where both sides changed, the newer change wins."));
            if let Some(note) = &self.account_note {
                caption(ui, note);
            }
        } else {
            let mut go = false;
            field_row(ui, tr("Email"), |ui, l| {
                text_field(ui, egui::TextEdit::singleline(&mut self.login.0).desired_width(field_width(ui, 0.0))).labelled_by(l);
            });
            field_row(ui, tr("Password"), |ui, l| {
                let spinner = if self.account_busy { ui.spacing().interact_size.y + ui.spacing().item_spacing.x } else { 0.0 };
                let width = field_width(ui, action_width(ui, tr("Sign in")) + spinner);
                let r = password_field(ui, egui::TextEdit::singleline(&mut self.login.1).desired_width(width)).labelled_by(l);
                go = ui.add_enabled_ui(!self.account_busy, |ui| primary_button(ui, tr("Sign in"))).inner.clicked()
                    || !self.account_busy && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if self.account_busy {
                    ui.spinner();
                }
            });
            caption(ui, tr("Merges your addons, library, watched marks and resume points with the account, then keeps both in sync."));
            let email = self.login.0.trim().to_string();
            if go && !email.is_empty() && !self.login.1.is_empty() {
                // Not kept after use, even if signing in fails.
                let (client, password) = (self.client.clone(), std::mem::take(&mut self.login.1));
                self.account_busy = true;
                self.spawn(&ctx, async move {
                    let key = Account::login(&client, &account_api(), &email, &password).await.map_err(|e| format!("Stremio sign-in: {e:#}"));
                    Ok(Msg::SignedIn(email, key))
                });
            }
        }
    }

    fn settings_home(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let ctx = ui.ctx().clone();
        let needed_episodes = self.switches.library_progress || self.switches.poster_menu;
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            for (label, setting, on) in [
                (tr("Show a menu button on posters"), &settings::POSTER_MENU, &mut self.switches.poster_menu),
                (tr("Show unwatched filter and episode counts in Library"), &settings::LIBRARY_PROGRESS, &mut self.switches.library_progress),
                (tr("Show storage usage in Library downloads"), &settings::STORAGE, &mut self.switches.storage),
                (tr("Hide watched titles on Home and Discover"), &settings::HIDE_WATCHED, &mut self.switches.hide_watched),
                (tr("Show recently viewed titles"), &settings::VIEWED, &mut self.switches.viewed),
            ] {
                if switch_row(ui, label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
        });
        if !needed_episodes && (self.switches.library_progress || self.switches.poster_menu) {
            self.fetch_new_episodes(&ctx);
        }
        let (mut swap, mut toggle, mut reset, mut renamed) = (None, None, false, false);
        let n = self.home_all.len();
        for (i, (key, default)) in self.home_all.iter().enumerate() {
            let title = row_title_of(&self.home_titles, key, default);
            ui.horizontal(|ui| {
                if icon_button(ui, icons::CARET_UP, &trf!("Move {title} up", title), i > 0).clicked() {
                    swap = Some(i - 1);
                }
                if icon_button(ui, icons::CARET_DOWN, &trf!("Move {title} down", title), i + 1 < n).clicked() {
                    swap = Some(i);
                }
                let hidden = self.home_hidden.contains(key);
                if secondary_button(ui, if hidden { tr("Show") } else { tr("Hide") }).clicked() {
                    toggle = Some(key.clone());
                }
                let Some(edit) = self.home_rename.as_mut().filter(|r| r.key == *key) else {
                    if secondary_button(ui, tr("Rename")).clicked() {
                        self.home_rename = Some(RowRename { key: key.clone(), text: title.clone(), focused: false });
                    }
                    let r = ui.add(egui::Label::new(if hidden { RichText::new(&title).weak() } else { RichText::new(&title) }).truncate());
                    if title != *default {
                        r.on_hover_text(default);
                    }
                    return;
                };
                let width = field_width(ui, 160.0).min(280.0); // room for Save and Cancel
                let field = egui::TextEdit::singleline(&mut edit.text).hint_text(default).desired_width(width);
                let r = text_field(ui, field).accessible_name(tr("Row title"));
                if !std::mem::replace(&mut edit.focused, true) {
                    r.request_focus();
                }
                let pressed = |k| r.lost_focus() && ui.input(|i| i.key_pressed(k));
                let (enter, escape) = (pressed(egui::Key::Enter), pressed(egui::Key::Escape));
                if secondary_button(ui, tr("Save")).on_hover_text(tr("Leave empty for the original title")).clicked() || enter {
                    rename_row(&mut self.home_titles, key.clone(), default, &edit.text);
                    (self.home_rename, renamed) = (None, true);
                } else if secondary_button(ui, tr("Cancel")).clicked() || escape {
                    self.home_rename = None;
                }
            });
        }
        if self.home_all.is_empty() {
            muted(ui, tr("No catalog rows yet."));
        }
        if confirm_button(ui, tr("Reset"), tr("Reset the Home rows?"), !self.home_all.is_empty(), Some(tr("Addon order, original titles, nothing hidden"))) {
            reset = true;
        }
        if reset {
            (renamed, self.home_rename) = (true, None);
            self.home_titles.clear();
        }
        if renamed {
            save.push(settings::HOME_TITLES.entry(&self.home_titles));
            self.name_rows();
        }
        if swap.is_some() || toggle.is_some() || reset {
            // Show and Reset need a fetch, so they rebuild. Up, Down and Hide reorder or filter the loaded rows.
            let rebuild = reset || toggle.as_ref().is_some_and(|k| self.home_hidden.contains(k));
            if let Some(i) = swap {
                self.home_all.swap(i, i + 1);
                self.home_order = self.home_all.iter().map(|(k, _)| k.clone()).collect();
            }
            if let Some(k) = toggle {
                match self.home_hidden.iter().position(|x| *x == k) {
                    Some(p) => drop(self.home_hidden.remove(p)),
                    None => self.home_hidden.push(k),
                }
            }
            if reset {
                (self.home_order, self.home_hidden) = (Vec::new(), Vec::new());
            }
            save.push(settings::HOME_ORDER.entry(&self.home_order));
            save.push(settings::HOME_HIDDEN.entry(&self.home_hidden));
            if rebuild {
                self.build_rows(&ctx);
            } else {
                let order = &self.home_all;
                self.rows.sort_by_key(|r| order.iter().position(|(k, _)| *k == row_key(&r.src)));
                self.rows.retain(|r| !self.home_hidden.contains(&row_key(&r.src)));
                self.home_titles_changed();
            }
        }
    }

    fn settings_player(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let choices = [(tr("Addon order"), ""), ("2160p", "2160p"), ("1080p", "1080p"), ("720p", "720p"), ("480p", "480p")].map(|(label, value)| (label, value.to_owned()));
        if combo_row(ui, tr("Preferred stream quality"), &mut self.quality, &choices) {
            save.push(settings::QUALITY.entry(&self.quality));
        }
        if form_row(ui, tr("Discord application ID"), &mut self.discord_input, tr("Numeric ID"), tr("Save"), Some(tr("Use your Discord application's public ID")), true) {
            if self.discord_input.is_empty() || super::presence::valid_id(&self.discord_input) {
                self.discord_id.clone_from(&self.discord_input);
                save.push(settings::DISCORD_ID.entry(&self.discord_id));
            } else {
                report(&mut self.error, tr("Enter a valid Discord application ID to connect."));
            }
        }
        if switch_row(ui, tr("Discord Rich Presence · share playing or paused status only"), &mut self.switches.discord).changed() {
            save.push(settings::DISCORD.entry(&self.switches.discord));
        }
        if self.switches.discord && !super::presence::valid_id(&self.discord_id) {
            muted(ui, tr("Enter a valid Discord application ID to connect."));
        }
        if form_row(ui, tr("External player"), &mut self.external_player, "vlc", tr("Save"), Some(tr("Command run with the stream URL; no shell")), true) {
            save.push(settings::EXTERNAL_PLAYER.entry(&self.external_player.trim().to_string()));
        }
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            if switch_row(ui, tr("Play next episode automatically"), &mut self.autoplay_next).changed() {
                save.push(settings::AUTOPLAY_NEXT.entry(&self.autoplay_next));
            }
            if switch_row(ui, tr("Try the next stream automatically when one fails"), &mut self.auto_next_stream).changed() {
                save.push(settings::AUTO_NEXT_STREAM.entry(&self.auto_next_stream));
            }
            if switch_row(ui, tr("Get skip times from TheIntroDB (sends what you watch)"), &mut self.introdb).changed() {
                save.push(settings::INTRODB.entry(&self.introdb));
            }
            for (label, setting, on) in [
                (tr("Remember audio, subtitles and speed per series"), &settings::REMEMBER_SERIES, &mut self.switches.remember_series),
                (tr("Show bookmarks in Playback"), &settings::BOOKMARKS, &mut self.switches.bookmarks),
                (tr("Show second track in Subtitles"), &settings::DUAL_SUBS, &mut self.switches.dual_subs),
                (tr("Skip intros and recaps automatically"), &settings::AUTO_SKIP, &mut self.switches.auto_skip),
                (tr("Ask \"Are you still watching?\" after 3 episodes"), &settings::STILL_WATCHING, &mut self.switches.still_watching),
                (tr("Show time left and when the video ends"), &settings::TIME_LEFT, &mut self.switches.time_left),
                (tr("Show chapter marks on the seek bar"), &settings::CHAPTER_MARKS, &mut self.switches.chapter_marks),
                (tr("Rewind 5 seconds when resuming"), &settings::REWIND_RESUME, &mut self.switches.rewind_resume),
                (tr("Hide cursor after 1 second"), &settings::EARLY_CURSOR, &mut self.switches.early_cursor),
                (tr("Cinema mode"), &settings::CINEMA, &mut self.switches.cinema),
                (tr("Hide pictures of unwatched episodes"), &settings::HIDE_SPOILERS, &mut self.switches.hide_spoilers),
            ] {
                if switch_row(ui, label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
            if switch_row(ui, tr("Play in a separate window"), &mut self.player_window).changed() {
                save.push(settings::PLAYER_WINDOW.entry(&self.player_window));
            }
            if switch_row(ui, tr("Hardware decoding"), &mut self.hwdec).changed() {
                save.push(settings::HWDEC.entry(&self.hwdec));
            }
            if switch_row(ui, tr("Notify about new episodes"), &mut self.notify_eps).changed() {
                save.push(settings::NOTIFY_EPS.entry(&self.notify_eps));
            }
            if switch_row(ui, tr("Minimize to tray on close"), &mut self.tray_on_close).changed() {
                save.push(settings::TRAY_ON_CLOSE.entry(&self.tray_on_close));
            }
            if switch_row(ui, tr("Pause when minimized"), &mut self.pause_on_minimize).changed() {
                save.push(settings::PAUSE_ON_MINIMIZE.entry(&self.pause_on_minimize));
            }
            let names = SPEEDS.map(|sp| format!("{sp}x"));
            let speeds: Vec<_> = names.iter().map(String::as_str).zip(SPEEDS).collect();
            if combo_row(ui, tr("Default speed"), &mut self.default_speed, &speeds) {
                save.push(settings::DEFAULT_SPEED.entry(&self.default_speed));
            }
        });
        for (i, setting, label) in [(0, &settings::SEEK_STEP, tr("Short seek")), (1, &settings::SEEK_STEP_SHIFT, tr("Long seek"))] {
            end_row(ui, label, 32.0, |ui, l| {
                field_style(ui);
                if ui.add(egui::DragValue::new(&mut self.seek_steps[i]).range(SEEK_STEP_RANGE).suffix(" s")).labelled_by(l).changed() {
                    save.push(setting.entry(&self.seek_steps[i]));
                }
            });
        }
        if combo_row(ui, tr("Buffer size"), &mut self.tuning.buffer, &tr_choices(&BUFFER_SIZES)) {
            save.push(settings::BUFFER.entry(&self.tuning.buffer));
        }
        let mut read_ahead = self.tuning.read_ahead();
        if combo_row(ui, tr("Read ahead"), &mut read_ahead, &tr_choices(&READ_AHEADS)) {
            self.tuning.read_ahead = Some(read_ahead);
            save.push(settings::READ_AHEAD.entry(&self.tuning.read_ahead));
        }
        caption(ui, tr("How much of a stream to load ahead of playback, in memory. Loading stops at whichever limit comes first."));
        if combo_row(ui, tr("Audio passthrough"), &mut self.tuning.passthrough, &PASSTHROUGHS.map(|(label, v)| (tr(label), v.to_string()))) {
            save.push(settings::PASSTHROUGH.entry(&self.tuning.passthrough));
        }
        caption(ui, tr("Sends these formats undecoded to a soundbar or receiver that supports them. An optical cable can't carry E-AC3. The app's volume and mute don't affect passed-through sound, and it may stutter at speeds other than 1x."));
        if form_row(ui, tr("Video shaders"), &mut self.shader_entry, "/path/to/crt.glsl", tr("Add"), Some(tr("An mpv GLSL shader file")), false) {
            match shader_path(&self.shader_entry) {
                Ok(f) => {
                    if !self.tuning.shaders.contains(&f) {
                        self.tuning.shaders.push(f);
                        save.push(settings::SHADERS.entry(&self.tuning.shaders));
                    }
                    self.shader_entry.clear();
                }
                Err(e) => report(&mut self.error, e),
            }
        }
        let mut remove = None;
        for (i, f) in self.tuning.shaders.iter().enumerate() {
            ui.horizontal(|ui| {
                if secondary_button(ui, tr("Remove")).clicked() {
                    remove = Some(i);
                }
                ui.add(egui::Label::new(f).truncate());
            });
        }
        if let Some(i) = remove {
            self.tuning.shaders.remove(i);
            save.push(settings::SHADERS.entry(&self.tuning.shaders));
        }
        caption(ui, tr("Shaders run in this order. These settings apply from the next video."));
    }

    fn settings_subtitles(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let mut style = self.sub_style;
        ui.scope(|ui| {
            ui.set_max_width(row_width(ui));
            let step = stepper(ui, tr("Subtitle size"), &format!("{:.1}x", style.scale));
            if step != 0 {
                style.scale = (style.scale * 10.0).round() / 10.0 + step as f64 * 0.1;
            }
            swatch_row(ui, tr("Subtitle color"), &tr_choices(&SUB_COLORS), &mut style.color);
            swatch_row(ui, tr("Subtitle outline"), &tr_choices(&SUB_OUTLINES), &mut style.outline);
            style.pos += stepper(ui, tr("Subtitle position"), &format!("{}%", style.pos)) as f64 * 5.0;
            switch_row(ui, tr("Subtitle background box"), &mut style.background);
            let mut off = settings::subs_off(&self.db).unwrap_or(true);
            if switch_row(ui, tr("Subtitles off by default"), &mut off).changed() {
                save.push(settings::SUB_OFF.entry(&Some(off)));
            }
            let mut smart = settings::SUB_SMART.get(&self.db).unwrap_or_default();
            if switch_row(ui, tr("Hide subtitles in the audio's language"), &mut smart).changed() {
                save.push(settings::SUB_SMART.entry(&smart));
            }
        });
        let style = style.clamped();
        if style != self.sub_style {
            self.sub_style = style;
            save.push(settings::SUB_STYLE.entry(&style));
        }
        if form_row(ui, tr("Subtitle font"), &mut self.font_entry, tr("Sans"), tr("Save"), Some(tr("Name of an installed font; empty for the default")), true) {
            match player::valid_font(&self.font_entry) {
                Some(f) => {
                    save.push(settings::SUB_FONT.entry(&f));
                    if let Some(Err(e)) = self.player.as_ref().map(|p| p.player.set_sub_font(&f)) {
                        report(&mut self.error, e);
                    }
                    (self.sub_font, self.font_entry) = (f.clone(), f);
                }
                None => report(&mut self.error, tr("that is not a font name")),
            }
        }
        caption(ui, tr("Subtitles with a style of their own (ASS) keep their font."));
    }

    fn settings_languages(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        for (i, setting, label) in [(0, &settings::ALANG, tr("Audio")), (1, &settings::SLANG, tr("Subtitles"))] {
            field_row(ui, label, |ui, l| {
                let width = field_width(ui, 0.0);
                let r = text_field(ui, egui::TextEdit::singleline(&mut self.langs[i]).hint_text("en,eng").desired_width(width)).labelled_by(l);
                match valid_langs(&self.langs[i]) {
                    Some(v) if r.changed() => {
                        // As in the player: a subtitle language preference turns subtitles back on after a remembered "Off".
                        if i == 1 && !v.is_empty() {
                            save.push(settings::SUB_OFF.entry(&Some(false)));
                        }
                        save.push(setting.entry(&v));
                    }
                    None => {
                        error_caption(ui, tr("Use codes like en,eng,pt-BR (max 8)"));
                    }
                    _ => {}
                }
            });
        }
        caption(ui, tr("Comma-separated, most preferred first. Also editable in the player."));
    }

    fn settings_torrents(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let hint = self.data_dir.join("torrents").display().to_string();
        if form_row(ui, tr("Cache location"), &mut self.torrent_dir, &hint, tr("Save"), Some(tr("Empty: the app's data folder")), true) {
            let d = self.torrent_dir.trim().to_string();
            // Relative paths would depend on the working directory.
            if d.is_empty() || std::path::Path::new(&d).is_absolute() {
                save.push(settings::TORRENT_DIR.entry(&d));
            } else {
                report(&mut self.error, tr("cache location must be an absolute path"));
            }
        }
        if combo_row(ui, tr("Cache size"), &mut self.torrent_cache, &tr_choices(&CACHE_SIZES)) {
            save.push(settings::TORRENT_CACHE.entry(&self.torrent_cache));
        }
        if combo_row(ui, tr("Connections"), &mut self.torrent_profile, &Profile::ALL.map(|p| (tr(p.label()), p))) {
            save.push(settings::TORRENT_PROFILE.entry(&self.torrent_profile));
        }
        for (title, setting, val) in [(tr("Download limit"), &settings::TORRENT_DOWN_LIMIT, &mut self.torrent_limits.0), (tr("Upload limit"), &settings::TORRENT_UP_LIMIT, &mut self.torrent_limits.1)] {
            if combo_row(ui, title, val, &tr_choices(&SPEED_LIMITS)) {
                save.push(setting.entry(val));
            }
        }
        if form_row(ui, tr("Listen port"), &mut self.port_entry, tr("Off"), tr("Save"), Some(tr("Empty: peers can't connect to you")), true) {
            match settings::parse_port(&self.port_entry) {
                Some(port) => {
                    self.torrent_listen.port = port;
                    save.push(settings::TORRENT_PORT.entry(&port));
                }
                None => report(&mut self.error, tr("the listen port must be between 1024 and 65535")),
            }
        }
        if self.torrent_listen.port != 0 {
            ui.scope(|ui| {
                ui.set_max_width(row_width(ui));
                if switch_row(ui, tr("Forward the port on the router (UPnP, NAT-PMP)"), &mut self.torrent_listen.forward).changed() {
                    save.push(settings::TORRENT_FORWARD.entry(&self.torrent_listen.forward));
                }
            });
            // What the running engine got, once there is one.
            match self.torrent.get().map(|e| e.listening()) {
                Some(Some(port)) => _ = caption(ui, trf!("Peers can connect on port {port}.", port)),
                Some(None) => _ = caption(ui, tr("Peers can't connect: the port is taken, or was set after a torrent played.")),
                None => _ = caption(ui, tr("Lets peers connect to you, which can find more of them. Not used with a SOCKS5 proxy.")),
            }
        }
        if combo_row(ui, tr("Seed to ratio"), &mut self.torrent_seed.ratio, &tr_choices(&SEED_RATIOS)) {
            save.push(settings::SEED_RATIO.entry(&self.torrent_seed.ratio));
        }
        if combo_row(ui, tr("Seed for"), &mut self.torrent_seed.secs, &tr_choices(&SEED_TIMES)) {
            save.push(settings::SEED_SECS.entry(&self.torrent_seed.secs));
        }
        let note = tr("Finished torrents keep seeding after playback ends (the \"Seed for\" timer starts then, not when the download completes) until a seeding limit is reached (both Off: stop at once). Seeding torrents are exempt from the cache size: they stay on disk until their limit is reached and the next release. Other stopped torrents stay on disk up to the cache size, and are cleared when the app starts.");
        caption(ui, note);
        if self.torrent.get().is_some() {
            caption(ui, tr("A torrent has already played: restart the app to apply changes."));
        }
        if let Some(engine) = self.torrent.get() {
            ui.ctx().request_repaint_after(Duration::from_secs(2));
            let playing = self.player.as_ref().and_then(|p| p.torrent);
            for t in engine.list() {
                ui.horizontal(|ui| {
                    if self.confirm_delete == Some(t.id) {
                        let answer = widgets::confirm(ui, tr("Delete files?"));
                        if answer.is_some() {
                            self.confirm_delete = None;
                        }
                        if answer == Some(true) {
                            // The engine also refuses the torrent being streamed; this covers a play that started after the prompt.
                            if playing == Some(t.id) {
                                report(&mut self.error, tr("torrent is playing"));
                            } else {
                                // Off the UI thread: deleting a big torrent's files can take a while.
                                let (engine, id, tx, ctx) = (engine.clone(), t.id, self.tx.clone(), ui.ctx().clone());
                                self.rt.spawn(async move {
                                    if let Err(e) = engine.remove(id).await {
                                        let _ = tx.send(Msg::Error(format!("{e:#}")));
                                    }
                                    wake_main(&ctx);
                                });
                            }
                        }
                    } else if playing != Some(t.id) && secondary_button(ui, tr("Delete")).on_hover_text(tr("Stop and delete its files")).clicked() {
                        self.confirm_delete = Some(t.id);
                    }
                    let state = if t.paused { tr("stopped") } else { tr("running") };
                    let (done, total) = t.progress;
                    ui.add(egui::Label::new(trf!("{name} · {state}, {percent}% of {size}, uploaded {uploaded}", name = t.name, state, percent = done * 100 / total.max(1), size = fmt_size(total), uploaded = fmt_size(t.uploaded))).truncate());
                });
            }
        }
    }

    fn settings_downloads(&mut self, ui: &mut egui::Ui) {
        let mut on = self.auto.delete_watched;
        if switch_row(ui, tr("Delete watched episodes"), &mut on).changed() {
            self.set_delete_watched(on);
        }
        caption(ui, tr("Only episodes downloaded automatically, 24 hours after you finish one here or mark it watched by itself. Marking a whole season or series, or syncing an account, deletes nothing."));
    }

    fn settings_network(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        field_row(ui, "User-Agent", |ui, l| {
            let width = field_width(ui, 0.0);
            let r = text_field(ui, egui::TextEdit::singleline(&mut self.user_agent).hint_text("stremflix-rs").desired_width(width)).labelled_by(l);
            match stremflix_rs::addon::valid_user_agent(&self.user_agent) {
                Some(v) if r.changed() => {
                    stremflix_rs::addon::set_user_agent(&v);
                    save.push(settings::USER_AGENT.entry(&v));
                }
                None => {
                    error_caption(ui, trf!("Printable ASCII only, max {n} characters", n = stremflix_rs::addon::MAX_UA_LEN));
                }
                _ => {}
            }
        });
        caption(ui, tr("Sent to addons and for downloads. Empty uses the default. Torrent (librqbit) traffic is not covered."));
        row_title(ui, tr("Proxy"));
        combo_row(ui, tr("Type"), &mut self.proxy[0], &[(tr("Off"), String::new()), ("HTTP", "http".to_string()), ("SOCKS5", "socks5".to_string())]);
        let mut apply = false;
        if !self.proxy[0].is_empty() {
            field_row(ui, tr("Address"), |ui, l| {
                text_field(ui, egui::TextEdit::singleline(&mut self.proxy[1]).hint_text("host:port").desired_width(field_width(ui, 0.0))).labelled_by(l);
            });
            field_row(ui, tr("Username"), |ui, l| {
                text_field(ui, egui::TextEdit::singleline(&mut self.proxy[2]).hint_text("optional").desired_width(field_width(ui, 0.0))).labelled_by(l);
            });
            field_row(ui, tr("Password"), |ui, l| {
                password_field(ui, egui::TextEdit::singleline(&mut self.proxy[3]).desired_width(field_width(ui, 0.0))).labelled_by(l);
            });
        }
        let [kind, addr, user, pass] = &self.proxy;
        match stremflix_rs::addon::proxy_url(kind, addr, user, pass) {
            Ok(_) => apply = primary_button(ui, tr("Save proxy")).clicked(),
            Err(e) => {
                error_caption(ui, e);
            }
        }
        if apply {
            for (setting, v) in settings::PROXY.iter().zip(&self.proxy) {
                save.push(setting.entry(v));
            }
        }
        let note = tr("Applies after a restart. HTTP covers addons, downloads, the update check and mpv streams, but not torrents. SOCKS5 covers addons, downloads, the update check and torrent peers and HTTP trackers, but not mpv's direct HTTP streams (mpv has no SOCKS support) or DHT. The password is stored unencrypted in the app's database.");
        caption(ui, note);
    }

    fn settings_data(&mut self, ui: &mut egui::Ui) {
        if secondary_button(ui, tr("Export data")).on_hover_text(tr("Write addons, saved titles, progress and settings to a JSON file in the data folder")).clicked() {
            match self.db.export_file(&self.data_dir.join("exports")) {
                Ok(p) => self.data_msg = Some(trf!("Exported to {path}", path = p.display())),
                Err(e) => report(&mut self.error, format!("exporting: {e:#}")),
            }
        }
        caption(ui, tr("The export includes addon URLs, which can hold account tokens. Keep it private."));
        if form_row(ui, tr("Import file"), &mut self.data_import, "/path/to/stremflix-rs-export.json", tr("Import"), Some(tr("Merges the file into your data; nothing is deleted")), false) {
            match self.db.import_file(std::path::Path::new(self.data_import.trim())) {
                Ok(m) => self.data_msg = Some(trf!("{result}. Restart the app to apply.", result = m)),
                Err(e) => report(&mut self.error, format!("importing: {e:#}")),
            }
        }
        if let Some(m) = &self.data_msg {
            caption(ui, m);
        }
        row_title(ui, tr("Diagnostics"));
        caption(ui, trf!("Version {v}", v = stremflix_rs::diag::version()));
        let out = self.data_dir.join("diagnostics.txt");
        if secondary_button(ui, tr("Export diagnostics")).on_hover_text(trf!("Version, OS and recent log without secrets, saved to {path}", path = out.display())).clicked() {
            let summary = format!("addons: {}\nsigned in: {}", self.addons.len(), self.account.is_some());
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            let res = o.open(&out).and_then(|mut f| {
                // `mode` only applies to a new file: tighten an older one.
                #[cfg(unix)]
                f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
                std::io::Write::write_all(&mut f, stremflix_rs::diag::bundle(&summary).as_bytes())
            });
            match res {
                Ok(()) => self.diag_msg = Some(trf!("Diagnostics saved to {path}", path = out.display())),
                Err(e) => report(&mut self.error, format!("diagnostics export: {e}")),
            }
        }
        if let Some(m) = &self.diag_msg {
            caption(ui, m);
        }
    }

    fn settings_layout(&mut self, ui: &mut egui::Ui) {
        let id = ui.make_persistent_id("section");
        let mut current = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(Section::Appearance);
        if ui.available_width() < 800.0 {
            chip_row(ui, |ui| {
                for s in Section::ALL {
                    if chip(ui, s.title(), current == s, egui::Role::RadioButton).clicked() {
                        current = s;
                    }
                }
            });
            ui.add_space(20.0);
            self.controls(ui, current);
        } else {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(220.0);
                    for s in Section::ALL {
                        let selected = current == s;
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
                        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, s.title()));
                        if selected || r.hovered() {
                            ui.painter().rect_filled(rect, 12, tint(ui, if selected { 23 } else { 12 }));
                        }
                        focus_ring(ui, &r, 12);
                        let color = if selected { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
                        let p = ui.painter();
                        p.text(rect.left_center() + vec2(24.0, 0.0), egui::Align2::CENTER_CENTER, s.icon(), egui::FontId::new(21.0, phosphor()), if selected { accent(ui.ctx()) } else { color });
                        p.text(rect.left_center() + vec2(48.0, 0.0), egui::Align2::LEFT_CENTER, s.title(), egui::FontId::proportional(15.0), color);
                        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            current = s;
                        }
                    }
                });
                ui.add_space(40.0);
                ui.vertical(|ui| {
                    ui.set_width(row_width(ui));
                    ui.add_space(9.0);
                    section_heading(ui, current.title());
                    ui.add_space(18.0);
                    self.controls(ui, current);
                });
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, current));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Section {
    Appearance, Profile, Statistics, Home, Player, Shortcuts, Subtitles, Languages, Torrents, Downloads, Network, Data,
}

impl Section {
    const ALL: [Self; 12] = [
        Self::Appearance,
        Self::Profile,
        Self::Statistics,
        Self::Home,
        Self::Player,
        Self::Shortcuts,
        Self::Subtitles,
        Self::Languages,
        Self::Torrents,
        Self::Downloads,
        Self::Network,
        Self::Data,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => tr("Appearance"),
            Self::Profile => tr("Profile"),
            Self::Statistics => tr("Watch statistics"),
            Self::Home => tr("Customize Home"),
            Self::Player => tr("Player"),
            Self::Shortcuts => tr("Keyboard shortcuts"),
            Self::Subtitles => tr("Subtitles"),
            Self::Languages => tr("Languages"),
            Self::Torrents => tr("Torrents"),
            Self::Downloads => tr("Downloads"),
            Self::Network => tr("Network"),
            Self::Data => tr("Data"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Appearance => "\u{e6c8}",
            Self::Profile => "\u{e4c4}",
            Self::Statistics => "\u{e150}",
            Self::Home => "\u{e2c2}",
            Self::Player => icons::PLAY,
            Self::Shortcuts => "\u{e2d8}",
            Self::Subtitles => icons::SUBTITLES,
            Self::Languages => "\u{e4a2}",
            Self::Torrents => "\u{e20c}",
            Self::Downloads => "\u{e232}",
            Self::Network => "\u{e288}",
            Self::Data => "\u{e1de}",
        }
    }
}
