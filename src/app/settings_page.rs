//! The Settings tab, the profile lock, and the Stremio account.

use crate::*;

impl App {
    /// Profile switcher and the child-safe lock. True while the profile is locked: the rest of Settings stays hidden.
    pub(crate) fn ui_profile(&mut self, ui: &mut egui::Ui) -> bool {
        let shown = |p: &str| if p.is_empty() { tr("Default").to_string() } else { p.to_string() };
        if self.locked() {
            let note = trf!("{profile} is child-safe: addons and settings are locked.", profile = shown(&self.profile));
            if group(ui, None, |g| pin_row(g, &note, &mut self.pin_entry, tr("Unlock"))) {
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
        let (switch, create, lock) = group(ui, None, |g| {
            let button = Button::secondary(tr("Switch")).enabled(self.profile_next != self.profile);
            let menu = dropdown_width(g.ui(), &shown(&self.profile_next));
            let width = menu + 8.0 + small_button_width(g.ui(), tr("Switch"));
            let switch = g.row(tr("Profile"), vec2(width, SMALL), |ui, _| {
                ui.spacing_mut().combo_width = menu;
                dropdown(ui, "profiles", tr("Profile"), shown(&self.profile_next), |ui| {
                    for name in std::iter::once(String::new()).chain(names) {
                        let label = shown(&name);
                        ui.selectable_value(&mut self.profile_next, name, label);
                    }
                });
                button.show(ui).clicked()
            });
            let create = g.form((tr("New profile"), tr("A profile has its own addons, library, progress and settings")), &mut self.profile_new, tr("Name"), tr("Create"), false);
            let note = tr("Child-safe: a PIN locks this profile. It hides the Addons page, these settings and addons flagged adult until the PIN is entered here.");
            (switch, create, pin_row(g, note, &mut self.pin_entry, tr("Lock")))
        });
        if switch {
            self.request_profile(ui.ctx(), self.profile_next.clone());
        }
        if create {
            match profile::valid_name(&self.profile_new) {
                Some(name) => self.request_profile(ui.ctx(), name.to_owned()),
                None => report(&mut self.error, profile::NAME_ERROR),
            }
        }
        if lock {
            let pin = std::mem::take(&mut self.pin_entry);
            self.set_child_pin(ui.ctx(), pin);
        }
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
            ui.add_space(12.0);
            self.ui_profile(ui);
            return;
        }
        self.settings_layout(ui);
    }

    fn controls(&mut self, ui: &mut egui::Ui, section: Section) {
        let mut save = Vec::new();
        ui.push_id(section, |ui| {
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
        let (mut translated, mut step) = (false, 0);
        group(ui, None, |g| {
            translated = g.combo(tr("Language"), &mut self.language, &languages);
            g.row(tr("Theme"), vec2(280.0, 100.0), |ui, _| {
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
            g.row(tr("Accent"), vec2(144.0, 30.0), |ui, _| {
                for (i, (name, color)) in ACCENTS.iter().enumerate() {
                    if swatch(ui, tr(name), *color, self.accent == i).clicked() && self.accent != i {
                        self.accent = i;
                        save.push(settings::ACCENT.entry(&name.to_string()));
                    }
                }
            });
            step = g.stepper((tr("UI scale"), tr("Also Ctrl and +, Ctrl and −, Ctrl and 0.")), &format!("{:.0}%", self.ui_scale * 100.0));
            if g.switch(tr("Reduce motion"), &mut self.reduce_motion).changed() {
                save.push(settings::REDUCE_MOTION.entry(&self.reduce_motion));
            }
        });
        if translated {
            stremflix_rs::i18n::set(&self.language, &self.locales);
            save.push(settings::LANGUAGE.entry(&self.language));
            // Home rows and the tray menu were labelled when they were built.
            self.build_rows(ui.ctx());
            if let Some(t) = &self.tray {
                t.relabel(&self.rt);
            }
        }
        if step != 0 {
            self.set_scale(ui.ctx(), self.ui_scale + step as f32 * 0.25);
        }
        if !save.is_empty() {
            apply_theme(ui.ctx(), self.light, ACCENTS[self.accent].1);
        }
        group(ui, Some(tr("Customize navigation")), |g| {
            for (label, setting, on) in [
                (tr("Show Discover"), &settings::SHOW_DISCOVER, &mut self.show_discover),
                (tr("Show Library"), &settings::SHOW_LIBRARY, &mut self.show_library),
                (tr("Show Calendar in Library"), &settings::SHOW_CALENDAR, &mut self.show_calendar),
            ] {
                if g.switch(label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
            let mut choices = vec![(tr("Last used tab"), None)];
            choices.extend(self.main_tabs().into_iter().map(|(tab, label)| (label, Some(tab))));
            // Hiding the chosen tab restores the default in the same settings update.
            let mut startup = self.startup_tab.filter(|tab| self.main_tab_visible(*tab));
            g.combo(tr("Startup tab"), &mut startup, &choices);
            if startup != self.startup_tab {
                self.startup_tab = startup;
                save.push(STARTUP_TAB.entry(&startup));
            }
            g.note(tr("Hiding a section keeps its data."));
        });
    }

    fn settings_profile(&mut self, ui: &mut egui::Ui) {
        if self.ui_profile(ui) { return; }
        let ctx = ui.ctx().clone();
        group(ui, Some(tr("Stremio account")), |g| self.stremio_account(&ctx, g));
    }

    fn stremio_account(&mut self, ctx: &egui::Context, g: &mut Group) {
        let busy = self.account_busy;
        let spinner = if busy { SMALL + 8.0 } else { 0.0 };
        if let Some(email) = self.account.clone() {
            let label = trf!("Signed in as {email}", email);
            let note = tr("Addons, library, watched marks and resume points sync by themselves, both ways. Where both sides changed, the newer change wins.");
            let buttons = small_button_width(g.ui(), tr("Sync now")) + 8.0 + small_button_width(g.ui(), tr("Sign out"));
            g.row((&*label, note), vec2(spinner + buttons, SMALL), |ui, _| {
                if busy {
                    ui.spinner();
                }
                if ui.add_enabled_ui(!busy, |ui| primary_button(ui, tr("Sync now"))).inner.on_hover_text(tr("Upload changes made here, then download the account's")).clicked() {
                    self.sync_account(ctx, true);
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
            if let Some(note) = &self.account_note {
                g.under(|ui| caption(ui, note));
            }
        } else {
            let mut go = false;
            g.field(tr("Email"), |ui, l| {
                text_field(ui, egui::TextEdit::singleline(&mut self.login.0).desired_width(ui.available_width())).labelled_by(l);
            });
            g.field(tr("Password"), |ui, l| {
                let width = ui.available_width() - 8.0 - small_button_width(ui, tr("Sign in")) - spinner;
                let r = password_field(ui, egui::TextEdit::singleline(&mut self.login.1).desired_width(width)).labelled_by(l);
                if busy {
                    ui.spinner();
                }
                go = ui.add_enabled_ui(!busy, |ui| primary_button(ui, tr("Sign in"))).inner.clicked()
                    || !busy && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
            g.note(tr("Merges your addons, library, watched marks and resume points with the account, then keeps both in sync."));
            let email = self.login.0.trim().to_string();
            if go && !email.is_empty() && !self.login.1.is_empty() {
                // Not kept after use, even if signing in fails.
                let (client, password) = (self.client.clone(), std::mem::take(&mut self.login.1));
                self.account_busy = true;
                self.spawn(ctx, async move {
                    let key = Account::login(&client, &account_api(), &email, &password).await.map_err(|e| format!("Stremio sign-in: {e:#}"));
                    Ok(Msg::SignedIn(email, key))
                });
            }
        }
    }

    fn settings_home(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let ctx = ui.ctx().clone();
        let needed_episodes = self.switches.library_progress || self.switches.poster_menu;
        group(ui, None, |g| {
            for (label, setting, on) in [
                (tr("Show a menu button on posters"), &settings::POSTER_MENU, &mut self.switches.poster_menu),
                (tr("Show unwatched filter and episode counts in Library"), &settings::LIBRARY_PROGRESS, &mut self.switches.library_progress),
                (tr("Show storage usage in Library downloads"), &settings::STORAGE, &mut self.switches.storage),
                (tr("Hide watched titles on Home and Discover"), &settings::HIDE_WATCHED, &mut self.switches.hide_watched),
                (tr("Show recently viewed titles"), &settings::VIEWED, &mut self.switches.viewed),
            ] {
                if g.switch(label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
        });
        if !needed_episodes && (self.switches.library_progress || self.switches.poster_menu) {
            self.fetch_new_episodes(&ctx);
        }
        let (mut swap, mut toggle, mut reset, mut renamed) = (None, None, false, false);
        let n = self.home_all.len();
        group(ui, Some(tr("Home rows")), |g| {
            for (i, (key, default)) in self.home_all.iter().enumerate() {
                let title = row_title_of(&self.home_titles, key, default);
                if let Some(edit) = self.home_rename.as_mut().filter(|r| r.key == *key) {
                    let done = g.free(|ui| ui.horizontal(|ui| {
                        let buttons = small_button_width(ui, tr("Save")) + small_button_width(ui, tr("Cancel")) + 16.0;
                        let field = egui::TextEdit::singleline(&mut edit.text).hint_text(default).desired_width(ui.available_width() - buttons);
                        let r = text_field(ui, field).accessible_name(tr("Row title"));
                        if !std::mem::replace(&mut edit.focused, true) {
                            r.request_focus();
                        }
                        let pressed = |k| r.lost_focus() && ui.input(|i| i.key_pressed(k));
                        let (enter, escape) = (pressed(egui::Key::Enter), pressed(egui::Key::Escape));
                        if secondary_button(ui, tr("Save")).on_hover_text(tr("Leave empty for the original title")).clicked() || enter {
                            rename_row(&mut self.home_titles, key.clone(), default, &edit.text);
                            renamed = true;
                        }
                        renamed || secondary_button(ui, tr("Cancel")).clicked() || escape
                    }).inner);
                    if done {
                        self.home_rename = None;
                    }
                    continue;
                }
                let hidden = self.home_hidden.contains(key);
                // A renamed row still tells which one it is.
                let text = if title == *default { Text::from(&*title) } else { Text::from((&*title, &**default)) };
                g.row(text.dimmed(hidden), vec2(4.0 * 30.0 + 3.0 * 8.0, 30.0), |ui, _| {
                    if icon_button(ui, icons::CARET_UP, &trf!("Move {title} up", title), i > 0).clicked() {
                        swap = Some(i - 1);
                    }
                    if icon_button(ui, icons::CARET_DOWN, &trf!("Move {title} down", title), i + 1 < n).clicked() {
                        swap = Some(i);
                    }
                    if icon_button(ui, icons::PENCIL, tr("Rename"), true).clicked() {
                        self.home_rename = Some(RowRename { key: key.clone(), text: title.clone(), focused: false });
                    }
                    let (icon, label) = if hidden { (icons::EYE_SLASH, tr("Show")) } else { (icons::EYE, tr("Hide")) };
                    if icon_button(ui, icon, label, true).clicked() {
                        toggle = Some(key.clone());
                    }
                });
            }
            if self.home_all.is_empty() {
                g.free(|ui| muted(ui, tr("No catalog rows yet.")));
            }
            reset = g.free(|ui| confirm_button(ui, tr("Reset"), tr("Reset the Home rows?"), !self.home_all.is_empty(), Some(tr("Addon order, original titles, nothing hidden"))));
        });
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
        group(ui, Some(tr("Streams")), |g| {
            let choices = [(tr("Addon order"), ""), ("2160p", "2160p"), ("1080p", "1080p"), ("720p", "720p"), ("480p", "480p")].map(|(label, value)| (label, value.to_owned()));
            if g.combo(tr("Preferred stream quality"), &mut self.quality, &choices) {
                save.push(settings::QUALITY.entry(&self.quality));
            }
            if g.switch(tr("Try the next stream automatically when one fails"), &mut self.auto_next_stream).changed() {
                save.push(settings::AUTO_NEXT_STREAM.entry(&self.auto_next_stream));
            }
            if g.combo(tr("Buffer size"), &mut self.tuning.buffer, &tr_choices(&BUFFER_SIZES)) {
                save.push(settings::BUFFER.entry(&self.tuning.buffer));
            }
            let mut read_ahead = self.tuning.read_ahead();
            let note = tr("How much of a stream to load ahead of playback, in memory. Loading stops at whichever limit comes first.");
            if g.combo((tr("Read ahead"), note), &mut read_ahead, &tr_choices(&READ_AHEADS)) {
                self.tuning.read_ahead = Some(read_ahead);
                save.push(settings::READ_AHEAD.entry(&self.tuning.read_ahead));
            }
            if g.form((tr("External player"), tr("Command run with the stream URL; no shell")), &mut self.external_player, "vlc", tr("Save"), true) {
                save.push(settings::EXTERNAL_PLAYER.entry(&self.external_player.trim().to_string()));
            }
        });
        group(ui, Some(tr("Playback")), |g| {
            if g.switch(tr("Play next episode automatically"), &mut self.autoplay_next).changed() {
                save.push(settings::AUTOPLAY_NEXT.entry(&self.autoplay_next));
            }
            if g.switch(tr("Get skip times from TheIntroDB (sends what you watch)"), &mut self.introdb).changed() {
                save.push(settings::INTRODB.entry(&self.introdb));
            }
            for (label, setting, on) in [
                (tr("Skip intros and recaps automatically"), &settings::AUTO_SKIP, &mut self.switches.auto_skip),
                (tr("Ask \"Are you still watching?\" after 3 episodes"), &settings::STILL_WATCHING, &mut self.switches.still_watching),
                (tr("Remember audio, subtitles and speed per series"), &settings::REMEMBER_SERIES, &mut self.switches.remember_series),
                (tr("Rewind 5 seconds when resuming"), &settings::REWIND_RESUME, &mut self.switches.rewind_resume),
            ] {
                if g.switch(label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
            let names = SPEEDS.map(|sp| format!("{sp}x"));
            let speeds: Vec<_> = names.iter().map(String::as_str).zip(SPEEDS).collect();
            if g.combo(tr("Default speed"), &mut self.default_speed, &speeds) {
                save.push(settings::DEFAULT_SPEED.entry(&self.default_speed));
            }
            for (i, setting, label) in [(0, &settings::SEEK_STEP, tr("Short seek")), (1, &settings::SEEK_STEP_SHIFT, tr("Long seek"))] {
                g.row(label, vec2(72.0, SMALL), |ui, l| {
                    field_style(ui);
                    let value = egui::DragValue::new(&mut self.seek_steps[i]).range(SEEK_STEP_RANGE).suffix(" s");
                    if ui.add_sized(ui.available_size(), value).labelled_by(l).changed() {
                        save.push(setting.entry(&self.seek_steps[i]));
                    }
                });
            }
        });
        group(ui, Some(tr("On screen")), |g| {
            for (label, setting, on) in [
                (tr("Show time left and when the video ends"), &settings::TIME_LEFT, &mut self.switches.time_left),
                (tr("Show chapter marks on the seek bar"), &settings::CHAPTER_MARKS, &mut self.switches.chapter_marks),
                (tr("Show bookmarks in Playback"), &settings::BOOKMARKS, &mut self.switches.bookmarks),
                (tr("Show second track in Subtitles"), &settings::DUAL_SUBS, &mut self.switches.dual_subs),
                (tr("Hide pictures of unwatched episodes"), &settings::HIDE_SPOILERS, &mut self.switches.hide_spoilers),
                (tr("Hide cursor after 1 second"), &settings::EARLY_CURSOR, &mut self.switches.early_cursor),
                (tr("Cinema mode"), &settings::CINEMA, &mut self.switches.cinema),
            ] {
                if g.switch(label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
        });
        group(ui, Some(tr("Window and notifications")), |g| {
            for (label, setting, on) in [
                (tr("Play in a separate window"), &settings::PLAYER_WINDOW, &mut self.player_window),
                (tr("Pause when minimized"), &settings::PAUSE_ON_MINIMIZE, &mut self.pause_on_minimize),
                (tr("Minimize to tray on close"), &settings::TRAY_ON_CLOSE, &mut self.tray_on_close),
                (tr("Notify about new episodes"), &settings::NOTIFY_EPS, &mut self.notify_eps),
            ] {
                if g.switch(label, on).changed() {
                    save.push(setting.entry(on));
                }
            }
        });
        group(ui, Some(tr("Video and audio")), |g| {
            if g.switch(tr("Hardware decoding"), &mut self.hwdec).changed() {
                save.push(settings::HWDEC.entry(&self.hwdec));
            }
            let note = tr("Sends these formats undecoded to a soundbar or receiver that supports them. An optical cable can't carry E-AC3. The app's volume and mute don't affect passed-through sound, and it may stutter at speeds other than 1x.");
            if g.combo((tr("Audio passthrough"), note), &mut self.tuning.passthrough, &PASSTHROUGHS.map(|(label, v)| (tr(label), v.to_string()))) {
                save.push(settings::PASSTHROUGH.entry(&self.tuning.passthrough));
            }
            if g.form((tr("Video shaders"), tr("An mpv GLSL shader file")), &mut self.shader_entry, "/path/to/crt.glsl", tr("Add"), false) {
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
                if g.button(&**f, Button::secondary(tr("Remove"))).clicked() {
                    remove = Some(i);
                }
            }
            if let Some(i) = remove {
                self.tuning.shaders.remove(i);
                save.push(settings::SHADERS.entry(&self.tuning.shaders));
            }
            g.note(tr("Shaders run in this order. These settings apply from the next video."));
        });
        group(ui, Some("Discord"), |g| {
            if g.switch(tr("Discord Rich Presence · share playing or paused status only"), &mut self.switches.discord).changed() {
                save.push(settings::DISCORD.entry(&self.switches.discord));
            }
            if g.form((tr("Discord application ID"), tr("Use your Discord application's public ID")), &mut self.discord_input, tr("Numeric ID"), tr("Save"), true) {
                if self.discord_input.is_empty() || super::presence::valid_id(&self.discord_input) {
                    self.discord_id.clone_from(&self.discord_input);
                    save.push(settings::DISCORD_ID.entry(&self.discord_id));
                } else {
                    report(&mut self.error, tr("Enter a valid Discord application ID to connect."));
                }
            }
            if self.switches.discord && !super::presence::valid_id(&self.discord_id) {
                g.under(|ui| caption(ui, tr("Enter a valid Discord application ID to connect.")));
            }
        });
    }

    fn settings_subtitles(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let mut style = self.sub_style;
        let mut set_font = false;
        group(ui, None, |g| {
            let step = g.stepper(tr("Subtitle size"), &format!("{:.1}x", style.scale));
            if step != 0 {
                style.scale = (style.scale * 10.0).round() / 10.0 + step as f64 * 0.1;
            }
            style.pos += g.stepper(tr("Subtitle position"), &format!("{}%", style.pos)) as f64 * 5.0;
            g.swatches(tr("Subtitle color"), &tr_choices(&SUB_COLORS), &mut style.color);
            g.swatches(tr("Subtitle outline"), &tr_choices(&SUB_OUTLINES), &mut style.outline);
            g.switch(tr("Subtitle background box"), &mut style.background);
            let note = format!("{}. {}", tr("Name of an installed font; empty for the default"), tr("Subtitles with a style of their own (ASS) keep their font."));
            set_font = g.form((tr("Subtitle font"), &*note), &mut self.font_entry, tr("Sans"), tr("Save"), true);
        });
        group(ui, None, |g| {
            let mut off = settings::subs_off(&self.db).unwrap_or(true);
            if g.switch(tr("Subtitles off by default"), &mut off).changed() {
                save.push(settings::SUB_OFF.entry(&Some(off)));
            }
            let mut smart = settings::SUB_SMART.get(&self.db).unwrap_or_default();
            if g.switch(tr("Hide subtitles in the audio's language"), &mut smart).changed() {
                save.push(settings::SUB_SMART.entry(&smart));
            }
        });
        let style = style.clamped();
        if style != self.sub_style {
            self.sub_style = style;
            save.push(settings::SUB_STYLE.entry(&style));
        }
        if set_font {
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
    }

    fn settings_languages(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        group(ui, None, |g| {
            for (i, setting, label) in [(0, &settings::ALANG, tr("Audio")), (1, &settings::SLANG, tr("Subtitles"))] {
                let changed = g.field(label, |ui, l| {
                    text_field(ui, egui::TextEdit::singleline(&mut self.langs[i]).hint_text("en,eng").desired_width(ui.available_width())).labelled_by(l).changed()
                });
                match valid_langs(&self.langs[i]) {
                    Some(v) if changed => {
                        // As in the player: a subtitle language preference turns subtitles back on after a remembered "Off".
                        if i == 1 && !v.is_empty() {
                            save.push(settings::SUB_OFF.entry(&Some(false)));
                        }
                        save.push(setting.entry(&v));
                    }
                    None => _ = g.under(|ui| error_caption(ui, tr("Use codes like en,eng,pt-BR (max 8)"))),
                    _ => {}
                }
            }
            g.note(tr("Comma-separated, most preferred first. Also editable in the player."));
        });
    }

    fn settings_torrents(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        let hint = self.data_dir.join("torrents").display().to_string();
        group(ui, None, |g| {
            if g.form((tr("Cache location"), tr("Empty: the app's data folder")), &mut self.torrent_dir, &hint, tr("Save"), true) {
                let d = self.torrent_dir.trim().to_string();
                // Relative paths would depend on the working directory.
                if d.is_empty() || std::path::Path::new(&d).is_absolute() {
                    save.push(settings::TORRENT_DIR.entry(&d));
                } else {
                    report(&mut self.error, tr("cache location must be an absolute path"));
                }
            }
            if g.combo(tr("Cache size"), &mut self.torrent_cache, &tr_choices(&CACHE_SIZES)) {
                save.push(settings::TORRENT_CACHE.entry(&self.torrent_cache));
            }
        });
        group(ui, Some(tr("Connection")), |g| {
            if g.combo(tr("Connections"), &mut self.torrent_profile, &Profile::ALL.map(|p| (tr(p.label()), p))) {
                save.push(settings::TORRENT_PROFILE.entry(&self.torrent_profile));
            }
            for (title, setting, val) in [(tr("Download limit"), &settings::TORRENT_DOWN_LIMIT, &mut self.torrent_limits.0), (tr("Upload limit"), &settings::TORRENT_UP_LIMIT, &mut self.torrent_limits.1)] {
                if g.combo(title, val, &tr_choices(&SPEED_LIMITS)) {
                    save.push(setting.entry(val));
                }
            }
            if g.form((tr("Listen port"), tr("Empty: peers can't connect to you")), &mut self.port_entry, tr("Off"), tr("Save"), true) {
                match settings::parse_port(&self.port_entry) {
                    Some(port) => {
                        self.torrent_listen.port = port;
                        save.push(settings::TORRENT_PORT.entry(&port));
                    }
                    None => report(&mut self.error, tr("the listen port must be between 1024 and 65535")),
                }
            }
            if self.torrent_listen.port != 0 {
                // What the running engine got, once there is one.
                let note = match self.torrent.get().map(|e| e.listening()) {
                    Some(Some(port)) => trf!("Peers can connect on port {port}.", port),
                    Some(None) => tr("Peers can't connect: the port is taken, or was set after a torrent played.").into(),
                    None => tr("Lets peers connect to you, which can find more of them. Not used with a SOCKS5 proxy.").into(),
                };
                if g.switch((tr("Forward the port on the router (UPnP, NAT-PMP)"), &*note), &mut self.torrent_listen.forward).changed() {
                    save.push(settings::TORRENT_FORWARD.entry(&self.torrent_listen.forward));
                }
            }
        });
        group(ui, Some(tr("Seeding")), |g| {
            if g.combo(tr("Seed to ratio"), &mut self.torrent_seed.ratio, &tr_choices(&SEED_RATIOS)) {
                save.push(settings::SEED_RATIO.entry(&self.torrent_seed.ratio));
            }
            if g.combo(tr("Seed for"), &mut self.torrent_seed.secs, &tr_choices(&SEED_TIMES)) {
                save.push(settings::SEED_SECS.entry(&self.torrent_seed.secs));
            }
            g.note(tr("Finished torrents keep seeding after playback ends (the \"Seed for\" timer starts then, not when the download completes) until a seeding limit is reached (both Off: stop at once). Seeding torrents are exempt from the cache size: they stay on disk until their limit is reached and the next release. Other stopped torrents stay on disk up to the cache size, and are cleared when the app starts."));
        });
        let Some(engine) = self.torrent.get() else { return };
        caption(ui, tr("A torrent has already played: restart the app to apply changes."));
        ui.add_space(12.0);
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        let playing = self.player.as_ref().and_then(|p| p.torrent);
        let torrents = engine.list();
        if torrents.is_empty() {
            return;
        }
        group(ui, None, |g| {
            for t in torrents {
                let state = if t.paused { tr("stopped") } else { tr("running") };
                let (done, total) = t.progress;
                let label = trf!("{name} · {state}, {percent}% of {size}, uploaded {uploaded}", name = t.name, state, percent = done * 100 / total.max(1), size = fmt_size(total), uploaded = fmt_size(t.uploaded));
                if self.confirm_delete == Some(t.id) {
                    g.row(&*label, egui::Vec2::ZERO, |_, _| ());
                    let answer = g.under(|ui| ui.horizontal(|ui| widgets::confirm(ui, tr("Delete files?"))).inner);
                    if answer.is_some() {
                        self.confirm_delete = None;
                    }
                    if answer == Some(true) {
                        // The engine also refuses the torrent being streamed; this covers a play that started after the prompt.
                        if playing == Some(t.id) {
                            report(&mut self.error, tr("torrent is playing"));
                        } else {
                            // Off the UI thread: deleting a big torrent's files can take a while.
                            let (engine, id, tx, ctx) = (engine.clone(), t.id, self.tx.clone(), g.ui().ctx().clone());
                            self.rt.spawn(async move {
                                if let Err(e) = engine.remove(id).await {
                                    let _ = tx.send(Msg::Error(format!("{e:#}")));
                                }
                                wake_main(&ctx);
                            });
                        }
                    }
                    continue;
                }
                if playing == Some(t.id) {
                    g.row(&*label, egui::Vec2::ZERO, |_, _| ());
                } else if g.button(&*label, Button::secondary(tr("Delete"))).on_hover_text(tr("Stop and delete its files")).clicked() {
                    self.confirm_delete = Some(t.id);
                }
            }
        });
    }

    fn settings_downloads(&mut self, ui: &mut egui::Ui) {
        let mut on = self.auto.delete_watched;
        let note = tr("Only episodes downloaded automatically, 24 hours after you finish one here or mark it watched by itself. Marking a whole season or series, or syncing an account, deletes nothing.");
        if group(ui, None, |g| g.switch((tr("Delete watched episodes"), note), &mut on).changed()) {
            self.set_delete_watched(on);
        }
    }

    fn settings_network(&mut self, ui: &mut egui::Ui, save: &mut Vec<(&'static str, String)>) {
        group(ui, None, |g| {
            let note = tr("Sent to addons and for downloads. Empty uses the default. Torrent (librqbit) traffic is not covered.");
            let changed = g.field(("User-Agent", note), |ui, l| {
                text_field(ui, egui::TextEdit::singleline(&mut self.user_agent).hint_text("stremflix-rs").desired_width(ui.available_width())).labelled_by(l).changed()
            });
            match stremflix_rs::addon::valid_user_agent(&self.user_agent) {
                Some(v) if changed => {
                    stremflix_rs::addon::set_user_agent(&v);
                    save.push(settings::USER_AGENT.entry(&v));
                }
                None => _ = g.under(|ui| error_caption(ui, trf!("Printable ASCII only, max {n} characters", n = stremflix_rs::addon::MAX_UA_LEN))),
                _ => {}
            }
        });
        let apply = group(ui, Some(tr("Proxy")), |g| {
            g.combo(tr("Type"), &mut self.proxy[0], &[(tr("Off"), String::new()), ("HTTP", "http".to_string()), ("SOCKS5", "socks5".to_string())]);
            if !self.proxy[0].is_empty() {
                for (i, label, hint) in [(1, tr("Address"), "host:port"), (2, tr("Username"), "optional")] {
                    g.field(label, |ui, l| {
                        text_field(ui, egui::TextEdit::singleline(&mut self.proxy[i]).hint_text(hint).desired_width(ui.available_width())).labelled_by(l);
                    });
                }
                g.field(tr("Password"), |ui, l| {
                    password_field(ui, egui::TextEdit::singleline(&mut self.proxy[3]).desired_width(ui.available_width())).labelled_by(l);
                });
            }
            let [kind, addr, user, pass] = &self.proxy;
            let valid = stremflix_rs::addon::proxy_url(kind, addr, user, pass);
            let apply = g.free(|ui| match valid {
                Ok(_) => primary_button(ui, tr("Save proxy")).clicked(),
                Err(e) => {
                    error_caption(ui, e);
                    false
                }
            });
            g.note(tr("Applies after a restart. HTTP covers addons, downloads, the update check and mpv streams, but not torrents. SOCKS5 covers addons, downloads, the update check and torrent peers and HTTP trackers, but not mpv's direct HTTP streams (mpv has no SOCKS support) or DHT. The password is stored unencrypted in the app's database."));
            apply
        });
        if apply {
            for (setting, v) in settings::PROXY.iter().zip(&self.proxy) {
                save.push(setting.entry(v));
            }
        }
    }

    fn settings_data(&mut self, ui: &mut egui::Ui) {
        let (export, import) = group(ui, None, |g| {
            let note = tr("The export includes addon URLs, which can hold account tokens. Keep it private.");
            let export = g.button((tr("Export data"), note), Button::secondary(tr("Export"))).on_hover_text(tr("Write addons, saved titles, progress and settings to a JSON file in the data folder")).clicked();
            let import = g.form((tr("Import file"), tr("Merges the file into your data; nothing is deleted")), &mut self.data_import, "/path/to/stremflix-rs-export.json", tr("Import"), false);
            if let Some(m) = &self.data_msg {
                g.note(m);
            }
            (export, import)
        });
        if export {
            match self.db.export_file(&self.data_dir.join("exports")) {
                Ok(p) => self.data_msg = Some(trf!("Exported to {path}", path = p.display())),
                Err(e) => report(&mut self.error, format!("exporting: {e:#}")),
            }
        }
        if import {
            match self.db.import_file(std::path::Path::new(self.data_import.trim())) {
                Ok(m) => self.data_msg = Some(trf!("{result}. Restart the app to apply.", result = m)),
                Err(e) => report(&mut self.error, format!("importing: {e:#}")),
            }
        }
        let out = self.data_dir.join("diagnostics.txt");
        let export = group(ui, Some(tr("Diagnostics")), |g| {
            let version = trf!("Version {v}", v = stremflix_rs::diag::version());
            let tip = trf!("Version, OS and recent log without secrets, saved to {path}", path = out.display());
            let export = g.button(&*version, Button::secondary(tr("Export diagnostics"))).on_hover_text(tip).clicked();
            if let Some(m) = &self.diag_msg {
                g.note(m);
            }
            export
        });
        if export {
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
                let backing = ui.painter().add(egui::Shape::Noop);
                let list = egui::Frame::NONE.inner_margin(8).show(ui, |ui| ui.vertical(|ui| {
                    ui.set_width(212.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for s in Section::ALL {
                        let selected = current == s;
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, s.title()));
                        if selected || r.hovered() {
                            ui.painter().rect_filled(rect, 10, tint(ui, if selected { 24 } else { 10 }));
                        }
                        focus_ring(ui, &r, 10);
                        let color = if selected { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
                        let p = ui.painter();
                        p.text(rect.left_center() + vec2(22.0, 0.0), egui::Align2::CENTER_CENTER, s.icon(), egui::FontId::new(19.0, phosphor()), if selected { accent(ui.ctx()) } else { color });
                        p.text(rect.left_center() + vec2(44.0, 0.0), egui::Align2::LEFT_CENTER, s.title(), egui::FontId::proportional(15.0), color);
                        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            current = s;
                        }
                    }
                }));
                ui.painter().set(backing, pane(ui, list.response.rect));
                ui.add_space(32.0);
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    section_heading(ui, current.title());
                    ui.add_space(14.0);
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
