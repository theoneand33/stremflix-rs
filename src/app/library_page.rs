//! The Library tab: saved titles and lists, downloads, local folders, calendar.

use crate::*;

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) enum LibrarySection {
    #[default]
    Saved,
    Calendar,
    Downloads,
    Local,
}

impl App {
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

    /// Add the selected title to the library, or remove it.
    pub(crate) fn toggle_saved(&mut self, meta: &MetaPreview) {
        let key = key::item(&meta.kind, &meta.id);
        let res = if self.saved.iter().any(|t| t.key == key) {
            self.saved.retain(|t| t.key != key);
            self.lists.iter_mut().for_each(|l| _ = l.keys.remove(&key));
            self.db.remove_saved_title(&key)
        } else {
            let t = SavedTitle { key, title: meta.name.clone(), kind: meta.kind.clone(), poster: meta.poster.clone(), year: None, rating: None, last_watched: None };
            let t = match self.details.as_ref().filter(|d| d.kind == meta.kind && d.id == meta.id).map(saved_facts) {
                Some((year, rating)) => SavedTitle { year, rating, ..t },
                None => t,
            };
            self.saved.insert(0, t.clone());
            self.db.add_saved_title(&t)
        };
        if let Err(e) = res {
            report(&mut self.error, format!("saving library: {e:#}"));
        }
    }

    /// Re-read lists (and saved titles, which joining a list can add) after a list change; `res` errors are shown.
    pub(crate) fn lists_changed(&mut self, res: anyhow::Result<()>) {
        if let Err(e) = res {
            report(&mut self.error, format!("saving list: {e:#}"));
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

    /// "Add to list" menu: a checkbox per list, plus a new list that gets `meta`.
    pub(crate) fn list_menu(&mut self, ui: &mut egui::Ui, meta: &MetaPreview) {
        let t = SavedTitle { key: key::item(&meta.kind, &meta.id), title: meta.name.clone(), kind: meta.kind.clone(), poster: meta.poster.clone(), year: None, rating: None, last_watched: None };
        // Open until a click outside: the default closes on any click, so the name field couldn't be typed in.
        let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let r = egui::containers::menu::MenuButton::from_button(round_pill(icons::LIST_PLUS)).config(config).ui(ui, |ui| {
            let mut change = None;
            for l in &self.lists {
                let mut on = l.keys.contains(&t.key);
                if ui.checkbox(&mut on, &l.name).changed() {
                    change = Some((l.id, on));
                }
            }
            if !self.lists.is_empty() {
                ui.separator();
            }
            ui.horizontal(|ui| {
                // Row as tall as the button, so the field centers on it.
                ui.set_min_height(32.0);
                // The menu's fill is the field's: without the page color behind it the field can't be seen.
                let field = ui.visuals().panel_fill;
                let r = ui.add(egui::TextEdit::singleline(&mut self.list_name).hint_text(tr("New list…")).char_limit(60).desired_width(140.0).background_color(field)).accessible_name(tr("New list name"));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.list_name.trim().is_empty();
                if ui.add_enabled_ui(!self.list_name.trim().is_empty(), |ui| small_button(ui, tr("Create"))).inner.clicked() || enter {
                    match self.db.create_list(&self.list_name) {
                        Ok(id) => {
                            self.list_name.clear();
                            change = Some((id, true));
                        }
                        Err(e) => report(&mut self.error, format!("creating list: {e:#}")),
                    }
                }
            });
            if let Some((id, on)) = change {
                let res = self.db.set_in_list(id, &t, on);
                self.lists_changed(res);
            }
        });
        r.0.accessible_name(tr("Add to list")).on_hover_text(tr("Add to list"));
    }

    /// Actions on the selected titles; `shown` are the keys of the cards on the page.
    fn ui_selection(&mut self, ui: &mut egui::Ui, shown: &[String]) {
        let Some(sel) = &mut self.lib_select else { return };
        let picked = sel.titles(&self.saved);
        let n = picked.len();
        let hidden = picked.iter().filter(|t| !shown.contains(&t.key)).count();
        // Set by a click: the list to change, and whether the titles join or leave it.
        let (mut to_list, mut remove) = (None, false);
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            field_label(ui, &if hidden > 0 { trf!("{n} selected ({hidden} not shown)", n, hidden) } else { trf!("{n} selected", n) });
            if small_button(ui, tr("Select all")).on_hover_text(tr("Every title shown below")).clicked() {
                sel.add(shown.iter().cloned());
            }
            if n == 0 {
                return;
            }
            if small_button(ui, tr("Clear selection")).clicked() {
                sel.clear();
            }
            dropdown(ui, "bulk_list", tr("Add to list"), tr("Add to list"), |ui| {
                if self.lists.is_empty() {
                    muted(ui, tr("No lists yet: name one above and press New list."));
                }
                for l in &self.lists {
                    if ui.selectable_label(picked.iter().all(|t| l.keys.contains(&t.key)), &l.name).clicked() {
                        to_list = Some((l.id, true));
                    }
                }
            });
            if let Some(id) = self.lib_list
                && small_button(ui, tr("Remove from list")).on_hover_text(tr("They stay saved")).clicked()
            {
                to_list = Some((id, false));
            }
            if !sel.confirm {
                sel.confirm = small_button(ui, tr("Remove from library")).clicked();
                return;
            }
            field_label(ui, &if n == 1 { tr("Remove 1 title?").into() } else { trf!("Remove {n} titles?", n) });
            remove = small_button(ui, tr("Yes")).clicked();
            if small_button(ui, tr("No")).clicked() {
                sel.confirm = false;
            }
        });
        if let Some((id, on)) = to_list {
            let res = self.db.set_many_in_list(id, &picked, on);
            // Titles taken out of the list leave the page, so they must not stay picked.
            if !on
                && res.is_ok()
                && let Some(l) = self.lists.iter().find(|l| l.id == id)
            {
                sel.remove(&l.keys);
            }
            self.lists_changed(res);
        } else if remove {
            let keys: Vec<String> = picked.into_iter().map(|t| t.key).collect();
            match self.db.remove_saved_titles(&keys) {
                Ok(()) => sel.clear(),
                Err(e) => report(&mut self.error, format!("saving library: {e:#}")),
            }
            self.reload_saved();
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
        ui.horizontal_wrapped(|ui| {
            for (section, label) in [(Saved, tr("Saved titles")), (Calendar, tr("Calendar")), (Downloads, tr("Downloads")), (Local, tr("Local files"))] {
                if section == Calendar && !self.show_calendar {
                    continue;
                }
                if pill(ui, label, section == self.library_section, egui::Role::RadioButton).clicked() {
                    self.library_section = section;
                    self.delete_list = None;
                    if section == Calendar {
                        self.fetch_new_episodes(&ctx);
                    }
                }
            }
        });
        ui.add_space(16.0);
        match self.library_section {
            Calendar => return self.ui_calendar(ui),
            Downloads => return self.ui_downloads(ui),
            Local => return self.ui_local_files(ui),
            Saved => {}
        }
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(32.0);
            let before = self.lib_sort;
            dropdown(ui, "lib_sort", tr("Sort by"), self.lib_sort.label(), |ui| {
                for s in [LibSort::Added, LibSort::Title, LibSort::Watched, LibSort::Rating, LibSort::Year] {
                    ui.selectable_value(&mut self.lib_sort, s, s.label());
                }
            });
            // Watch times are read when loaded, so refresh them when the order is picked.
            if self.lib_sort != before {
                self.saved = self.db.saved_titles().unwrap_or_default();
            }
            dropdown(ui, "lib_kind", tr("Type"), self.lib_kind.label(), |ui| {
                for k in [LibKind::All, LibKind::Movie, LibKind::Series] {
                    ui.selectable_value(&mut self.lib_kind, k, k.label());
                }
            });
            let previous = self.lib_list;
            let list = self.lists.iter().find(|l| Some(l.id) == self.lib_list);
            dropdown(ui, "lib_list", tr("List"), list.map_or(tr("All saved"), |l| l.name.as_str()), |ui| {
                ui.selectable_value(&mut self.lib_list, None, tr("All saved"));
                for l in &self.lists {
                    ui.selectable_value(&mut self.lib_list, Some(l.id), &l.name);
                }
            });
            if previous != self.lib_list {
                self.delete_list = None;
            }
            ui.add(egui::TextEdit::singleline(&mut self.list_name).hint_text(tr("List name")).char_limit(60).desired_width(140.0)).accessible_name(tr("List name"));
            let mut res = None;
            let named = !self.list_name.trim().is_empty();
            if ui.add_enabled_ui(named, |ui| small_button(ui, tr("New list"))).inner.clicked() {
                res = Some(self.db.create_list(&self.list_name).map(|id| self.lib_list = Some(id)));
            }
            if let Some(id) = self.lib_list {
                if ui.add_enabled_ui(named, |ui| small_button(ui, tr("Rename"))).inner.clicked() {
                    res = Some(self.db.rename_list(id, &self.list_name));
                }
                if self.delete_list == Some(id) {
                    field_label(ui, tr("Delete this list? Its titles stay saved."));
                    if small_button(ui, tr("Confirm deletion")).clicked() {
                        self.delete_list = None;
                        res = Some(self.db.delete_list(id));
                    }
                    if small_button(ui, tr("Cancel")).clicked() {
                        self.delete_list = None;
                    }
                } else if small_button(ui, tr("Delete list")).clicked() {
                    self.delete_list = Some(id);
                }
            }
            if let Some(res) = res {
                if res.is_ok() {
                    self.list_name.clear();
                }
                self.lists_changed(res);
            }
            let edit = ui.add(egui::TextEdit::singleline(&mut self.lib_query).hint_text(tr("Filter by title")).desired_width(180.0)).accessible_name(tr("Filter library"));
            // `lost_focus`: egui takes the focus on Escape before this runs.
            if (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape))) || (!self.lib_query.is_empty() && small_button(ui, icons::X).accessible_name(tr("Clear filter")).on_hover_text(tr("Clear filter")).clicked()) {
                self.lib_query.clear();
            }
            if self.saved.is_empty() {
                self.lib_select = None;
            } else if small_button(ui, if self.lib_select.is_some() { tr("Done") } else { tr("Select") }).on_hover_text(tr("Pick several titles to list or remove")).clicked() {
                self.lib_select = if self.lib_select.is_some() { None } else { Some(Selection::default()) };
            }
        });
        ui.add_space(4.0);
        let list = self.lists.iter().find(|l| Some(l.id) == self.lib_list);
        let items: Vec<MetaPreview> = saved_view(&self.saved, self.lib_kind, self.lib_sort, &self.lib_query)
            .into_iter()
            .filter(|t| list.is_none_or(|l| l.keys.contains(&t.key)))
            .filter_map(SavedTitle::preview)
            .collect();
        if !items.is_empty() && self.lib_select.is_none() {
            let label = format!("{}  {}", icons::SHUFFLE, tr("Surprise me"));
            if small_button(ui, &label).on_hover_text(tr("Open one of these titles at random")).clicked() {
                // Without system randomness, the first one is as good.
                open = Some((items[pick_index(items.len(), getrandom::u32().unwrap_or(0))].clone(), false));
            }
        }
        if self.saved.is_empty() {
            muted(ui, tr("Nothing saved yet. Open a title and choose \"+ Library\"."));
        } else if items.is_empty() {
            muted(ui, if list.is_some() { tr("No titles match in this list.") } else { tr("No saved titles match.") });
        }
        if self.lib_select.is_some() {
            let shown: Vec<String> = items.iter().map(|m| key::item(&m.kind, &m.id)).collect();
            self.ui_selection(ui, &shown);
            let mut toggled = None;
            // The salt of the normal strip, so entering and leaving selection keeps the scroll position.
            card_strip(ui, "saved", items.len(), |ui, i| {
                let m = &items[i];
                let on = self.lib_select.as_ref().is_some_and(|s| s.contains(&shown[i]));
                let (r, rect) = card(ui, CARD, &m.name);
                self.paint_poster(ui, &r, rect, &m.poster, &m.name, &mut want);
                meta_caption(ui, &r, rect, m);
                card_check(ui, &r, rect, &m.name, on);
                let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                if r.clicked() {
                    toggled = Some(i);
                }
                r
            });
            if let (Some(i), Some(sel)) = (toggled, &mut self.lib_select) {
                sel.toggle(&shown[i]);
            }
        } else {
            self.ui_cards(ui, "saved", &items, &mut want, &mut open, &mut quick);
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

    fn ui_calendar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let live: Vec<_> = self.upcoming.iter().filter(|(m, _)| self.saved.iter().any(|t| t.key == key::item("series", &m.id))).cloned().collect();
        let groups = calendar_groups(&live, unix_days());
        if self.calendar_pending > 0 {
            muted(ui, tr("Checking upcoming episodes…"));
        } else if self.calendar_failed {
            muted(ui, tr("Some series could not be checked."));
            if small_button(ui, tr("Retry")).clicked() {
                self.fetch_new_episodes(&ctx);
            }
        } else if groups.is_empty() {
            muted(ui, tr("No upcoming episodes for saved series in the next 30 days."));
        }
        let mut cal_open = None;
        for (head, eps) in groups {
            ui.label(RichText::new(head).strong());
            for (m, v) in eps {
                let text = format!("{}  S{}E{}  {}", m.name, v.season.unwrap_or(0), v.episode.unwrap_or(0), v.title.as_deref().unwrap_or(""));
                if ui.link(text).clicked() {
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
        if self.downloads.is_empty() && self.queue.jobs().is_empty() {
            muted(ui, tr("Nothing downloaded yet. Open a title and choose \"Download\" on a stream."));
        }
        // (index, 0 pause, 1 resume, 2 remove)
        let mut act = None;
        for (i, j) in self.queue.jobs().iter().enumerate() {
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                let (txt, frac) = match j.state {
                    State::Queued => (tr("Queued").to_string(), 0.0),
                    State::Active if j.total == 0 => (tr("Starting").to_string(), 0.0),
                    State::Failed => (tr("Failed").to_string(), 0.0),
                    State::DiskFull => (tr("Disk full").to_string(), 0.0),
                    s => {
                        let (got, total) = (fmt_size(j.got), fmt_size(j.total));
                        let speed = if s == State::Active { format!(" - {}/s", fmt_size(j.speed as u64)) } else { format!(" - {}", tr("Paused")) };
                        (format!("{got} / {total}{speed}"), j.got as f32 / j.total.max(1) as f32)
                    }
                };
                ui.add(egui::ProgressBar::new(frac).desired_width(160.0).text(txt));
                match j.state {
                    State::Active | State::Queued if small_button(ui, tr("Pause")).clicked() => act = Some((i, 0)),
                    State::Paused | State::Failed | State::DiskFull if small_button(ui, tr("Resume")).clicked() => act = Some((i, 1)),
                    _ => {}
                }
                if small_button(ui, if matches!(j.state, State::Failed | State::DiskFull) { tr("Remove") } else { tr("Cancel") }).clicked() {
                    act = Some((i, 2));
                }
                // Last and truncated: a long title would push the buttons out of the window.
                // egui shows a cut-off label's full text on hover.
                let why = (j.state == State::Failed).then(|| format!(": {}", j.err.as_deref().unwrap_or("interrupted"))).unwrap_or_default();
                ui.add(egui::Label::new(format!("{}{why}", j.d.title)).truncate());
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
        for d in &self.downloads {
            let note = self.deletion_note(d);
            ui.horizontal(|ui| {
                // Stale if the file was removed outside the app; Delete still clears the row.
                let on_disk = d.path.exists();
                let btn = ui.add_enabled_ui(on_disk, |ui| primary_button(ui, &trf!("Play {title}", title = d.title))).inner;
                if btn.on_disabled_hover_text(tr("File is missing")).clicked() {
                    play = Some(d.clone());
                }
                if on_disk {
                    let button = small_round_pill(ui, icons::QUEUE);
                    queue = queue_menu(ui, button, &self.play_queue, || queued_file(d.key(), &d.title, &d.path)).or(queue.take());
                }
                if self.confirm_delete_dl.as_ref() == Some(&d.path) {
                    field_label(ui, tr("Delete file?"));
                    if small_button(ui, tr("Yes")).clicked() {
                        delete = Some(d.clone());
                    }
                    if small_button(ui, tr("No")).clicked() {
                        self.confirm_delete_dl = None;
                    }
                } else if small_button(ui, tr("Delete")).on_hover_text(tr("Delete the downloaded file")).clicked() {
                    self.confirm_delete_dl = Some(d.path.clone());
                }
                if let Some(note) = &note {
                    field_label(ui, note);
                }
                ui.add(egui::Label::new(d.path.display().to_string()).truncate());
            });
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

    pub(crate) fn video_form(&mut self, ui: &mut egui::Ui) {
        if form_row(ui, tr("Video path"), &mut self.video_path, tr("Paste a local video path"), tr("Open video"), None, false) {
            let path = PathBuf::from(self.video_path.trim());
            self.spawn(ui.ctx(), async move {
                anyhow::ensure!(is_media(&path) && tokio::fs::metadata(&path).await?.is_file(), "Choose a local video file");
                Ok(Msg::Link(path.to_string_lossy().into_owned()))
            });
        }
    }

    fn ui_local_files(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.video_form(ui);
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
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                if small_button(ui, tr("Rescan")).on_hover_text(tr("Look for added and removed files")).clicked() {
                    rescan = Some(f.clone());
                }
                if small_button(ui, tr("Remove")).on_hover_text(tr("Take this folder out of the library; its files stay on disk")).clicked() {
                    forget = Some(f.clone());
                }
                // Last and truncated: a long path would push the buttons out of the window.
                ui.add(egui::Label::new(f).truncate());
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
            ui.add(egui::TextEdit::singleline(&mut self.local_query).hint_text(tr("Filter local files"))).accessible_name(tr("Filter local files"));
        }
        for it in self.library.iter().filter(|it| title_matches(&it.title, &self.local_query)) {
            ui.horizontal(|ui| {
                if primary_button(ui, &trf!("Play {title}", title = it.title)).clicked() {
                    play = Some(it.clone());
                }
                let button = small_round_pill(ui, icons::QUEUE);
                queue = queue_menu(ui, button, &self.play_queue, || queued_file(key::file(&it.path.to_string_lossy()), &it.title, &it.path)).or(queue.take());
                ui.add(egui::Label::new(it.path.display().to_string()).truncate());
            });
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
