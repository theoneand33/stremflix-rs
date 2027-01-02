//! The Addons tab: install, order, configure, update and browse addons.

use crate::*;
use super::addon_card::{addon_card, addon_heading, remove_button};

/// Remember the visible fraction so reversing a click starts where the panel is.
#[derive(Clone, Copy)]
struct Reveal {
    from: f32,
    start: f64,
}

fn fraction(ctx: &egui::Context, id: egui::Id, open: bool, reduced: bool) -> f32 {
    let end = if open { 1.0 } else { 0.0 };
    let Some(reveal) = ctx.data(|d| d.get_temp::<Reveal>(id)) else { return end };
    let duration = if reduced { 0.08 } else if open { 0.2 } else { 0.15 };
    let t = ((ctx.input(|i| i.time) - reveal.start) / duration) as f32;
    if t >= 1.0 {
        ctx.data_mut(|d| d.remove::<Reveal>(id));
        return end;
    }
    ctx.request_repaint();
    egui::lerp(reveal.from..=end, motion::ease_out(t))
}

fn details_id(url: &str) -> egui::Id {
    egui::Id::unique(("addon details", url))
}

impl App {
    pub(crate) fn ui_addons(&mut self, ui: &mut egui::Ui) {
        browse_heading(ui, tr("Addons"));
        chip_row(ui, |ui| {
            for (store, title) in [(false, tr("Installed")), (true, tr("Store"))] {
                if chip(ui, title, self.store.open == store, egui::Role::Tab).clicked() {
                    self.store.open = store;
                    self.confirm_uninstall = None;
                }
            }
        });
        ui.add_space(20.0);
        if self.store.open {
            self.ui_addon_store(ui);
            return;
        }
        let ctx = ui.ctx().clone();
        caption(ui, tr("Import your addons, library and progress from Stremio on this device."));
        ui.add_space(8.0);
        let action = if self.importing { tr("Importing…") } else { tr("Import from Stremio") };
        if ui.add_enabled_ui(!self.importing, |ui| form_row(ui, tr("Stremio data"), &mut self.import_path, tr("Auto-detect local Stremio"), action, Some(tr("Import addons, library, watched titles and progress")), true)).inner {
            self.importing = true;
            let path = Some(PathBuf::from(self.import_path.trim())).filter(|p| !p.as_os_str().is_empty());
            self.spawn_or(&ctx, Msg::ImportFailed, async move {
                let (_, imp) = tokio::task::spawn_blocking(move || stremio_import::import(path.as_deref())).await??;
                Ok(Msg::Imported(imp))
            });
        }
        ui.add_space(9.0);
        caption(ui, tr("Or paste the installation link provided by an addon to add its catalogs or streams."));
        ui.add_space(8.0);
        let adding = self.adding.contains_key(self.addon_url.trim());
        let action = if adding { tr("Installing…") } else { tr("Install") };
        if ui.add_enabled_ui(!adding, |ui| form_row(ui, tr("Manifest URL"), &mut self.addon_url, tr("Addon link or manifest URL"), action, None, false)).inner {
            // A pasted stremio:// link becomes its manifest URL (http for loopback).
            if let Some(stremflix_rs::addon::DeepLink::Addon(u)) = stremflix_rs::addon::parse_deep_link(&self.addon_url) {
                self.addon_url = u.into();
            }
            self.install_addon(&ctx, self.addon_url.trim().to_string(), None);
        }
        if ui.add_enabled_ui(!self.checking_updates && !self.addons.is_empty(), |ui| secondary_button(ui, if self.checking_updates { tr("Checking…") } else { tr("Check for updates") })).inner.clicked() {
            self.checking_updates = true;
            let (client, urls) = (self.client.clone(), self.addons.iter().map(|(u, _)| u.clone()).collect::<Vec<_>>());
            self.spawn(&ctx, async move {
                let mut out = Vec::new();
                // Four at a time keeps a long addon list from opening dozens of connections.
                for chunk in urls.chunks(4) {
                    let res = concurrently(chunk.to_vec(), |u| {
                        let c = client.clone();
                        async move { Ok((u.clone(), c.fetch_manifest(&u).await.map_err(|e| health_error(&e)))) }
                    })
                    .await;
                    out.extend(res.into_iter().flatten());
                }
                Ok(Msg::UpdateCheck(out))
            });
        }
        ui.add_space(16.0);
        let mut update = None;
        let mut remove = None;
        let mut configure = None;
        let mut replace = None;
        let mut swap = None;
        let mut details = None;
        let mut reset_order = false;
        if self.addons.is_empty() {
            muted(ui, tr("No addons installed. Paste a manifest URL above or import from Stremio."));
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                field_label(ui, tr("Order for"));
                ui.spacing_mut().item_spacing.x = 8.0;
                for (k, label) in [("", tr("All")), ("movie", tr("Movies")), ("series", tr("Series"))] {
                    if chip(ui, label, self.addon_order_kind == k, egui::Role::RadioButton).clicked() {
                        self.addon_order_kind = k.to_string();
                    }
                }
                if !self.addon_order_kind.is_empty() && self.addon_orders.get(&self.addon_order_kind).is_some_and(|o| !o.is_empty()) && secondary_button(ui, tr("Reset to global")).clicked() {
                    reset_order = true;
                }
            });
            ui.add_space(5.0);
            caption(ui, tr("Per-type order applies to metadata, streams and subtitles; catalog rows and search keep the global order."));
        }
        let n = self.addons.len();
        let urls: Vec<String> = self.addons.iter().map(|(u, _)| u.clone()).collect();
        let view = arrange_rows(&urls, self.addon_orders.get(&self.addon_order_kind).map_or(&[][..], |o| o));
        let mut want = Vec::new();
        for (pos, &i) in view.iter().enumerate() {
            let (url, m) = &self.addons[i];
            ui.add_space(9.0);
            let texture = self.addon_texture(ui, m, &mut want);
            ui.push_id(url, |ui| addon_card(ui, |ui| {
                ui.set_width(ui.available_width());
                addon_heading(ui, m, url, texture);
                ui.add_space(6.0);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.0), Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                    // Order is priority: streams and catalogs of higher addons come first.
                    if icon_button(ui, icons::CARET_UP, &trf!("Move {title} up", title = m.name), pos > 0).clicked() {
                        swap = Some(pos - 1);
                    }
                    if icon_button(ui, icons::CARET_DOWN, &trf!("Move {title} down", title = m.name), pos + 1 < n).clicked() {
                        swap = Some(pos);
                    }
                    let open = self.addon_details.as_ref() == Some(url);
                    let r = secondary_button(ui, if open { tr("Hide details") } else { tr("Details") });
                    if r.clicked() {
                        details = Some(((!open).then(|| url.clone()), r.clicked_by(egui::PointerButton::Primary)));
                    }
                    if m.behavior_hints.configurable {
                        // The second press puts the pasted-URL row away.
                        let open = self.configuring.as_ref().is_some_and(|(u, _)| u == url);
                        if secondary_button(ui, if open { tr("Cancel configure") } else { tr("Configure") }).clicked() {
                            configure = Some((!open).then(|| url.clone()));
                        }
                    }
                    if remove_button(ui, url, &mut self.confirm_uninstall) {
                        remove = Some(url.clone());
                    }
                });
                match self.addon_updates.iter().find(|(u, _)| u == url).map(|(_, r)| r) {
                    Some(Ok(new)) if !same_addon(m, new) => {
                        muted(ui, tr("Addon id changed; not offered"));
                    }
                    Some(Ok(new)) if stremflix_rs::addon::is_newer_addon(&new.version, &m.version) => {
                        ui.horizontal(|ui| {
                            ui.set_min_height(32.0);
                            ui.label(trf!("Update available: {old} → {new}", old = m.version, new = new.version));
                            if secondary_button(ui, tr("Update")).clicked() {
                                update = Some((url.clone(), new.clone()));
                            }
                        });
                    }
                    Some(Err(e)) => {
                        muted(ui, e);
                    }
                    Some(Ok(_)) => {
                        muted(ui, tr("Reachable"));
                    }
                    None => {}
                }
                if m.behavior_hints.configuration_required {
                    muted(ui, tr("Needs configuration before use. Press Configure."));
                }
                let id = details_id(url);
                let open = self.addon_details.as_ref() == Some(url);
                let opacity = fraction(&ctx, id, open, self.reduce_motion);
                if open || opacity > 0.0 {
                    // Lay out at full width even while clipped, so wrapped text never reflows.
                    let mut body = ui.new_child(UiBuilder::new().id_salt("details"));
                    body.set_opacity(opacity);
                    let height = if self.reduce_motion { 1.0 } else { opacity };
                    if height < 1.0 {
                        let measured = ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or_else(|| {
                            // Repeat layout with the measured height before painting the first reveal frame.
                            ctx.request_discard("measure addon details");
                            0.0
                        });
                        let mut clip = body.clip_rect();
                        clip.max.y = clip.bottom().min(body.max_rect().top() + measured * height);
                        body.set_clip_rect(clip);
                    }
                    Self::ui_addon_details(&mut body, m);
                    let full = body.min_rect().height();
                    ctx.data_mut(|d| d.insert_temp(id, full));
                    ui.add_space((full + ui.spacing().item_spacing.y) * height);
                }
                if let Some(link) = stremflix_rs::addon::install_link(url) {
                    ui.collapsing(tr("Install on phone (QR)"), |ui| qr_ui(ui, &link));
                }
                if let Some((old, pasted)) = self.configuring.as_mut().filter(|(o, _)| o == url)
                    && form_row(ui, tr("Configured URL"), pasted, "https://.../manifest.json", tr("Replace"), None, false)
                {
                    replace = Some((old.clone(), pasted.trim().to_string()));
                }
            }));
        }
        for key in want {
            self.fetch_poster(&ctx, key);
        }
        if let Some((url, new)) = update
            && self.addons.iter().any(|(u, m)| *u == url && same_addon(m, &new))
        {
            self.addon_updates.retain(|(u, _)| *u != url);
            self.handle(&ctx, Msg::Installed(url, new, None));
        }
        if let Some((old, new)) = replace {
            let client = self.client.clone();
            self.spawn(&ctx, async move {
                let m = client.fetch_manifest(&new).await?;
                Ok(Msg::Installed(new, m, Some(old)))
            });
        }
        if configure == Some(None) {
            self.configuring = None;
        }
        if let Some(Some(u)) = configure {
            match stremflix_rs::addon::configure_url(&u) {
                Ok(page) => {
                    ctx.open_url(egui::OpenUrl::new_tab(page.as_str()));
                    self.configuring = Some((u, String::new()));
                }
                Err(e) => report(&mut self.error, e),
            }
        }
        if let Some((next, pointer)) = details {
            let start = ctx.input(|i| i.time);
            for url in self.addon_details.iter().chain(&next) {
                let id = details_id(url);
                let open = self.addon_details.as_ref() == Some(url);
                let from = fraction(&ctx, id, open, self.reduce_motion);
                ctx.data_mut(|d| {
                    // A reduced-motion close releases its space immediately, leaving nothing to fade.
                    if pointer && !(self.reduce_motion && open) {
                        d.insert_temp(id, Reveal { from, start });
                    } else {
                        d.remove::<Reveal>(id);
                    }
                });
            }
            self.addon_details = next;
            ctx.request_repaint();
        }
        if reset_order {
            match settings::ADDON_ORDER.set_at(&self.db, &self.addon_order_kind, &Vec::new()) {
                Ok(()) => {
                    self.addon_orders.remove(&self.addon_order_kind);
                    self.build_rows(&ctx);
                }
                Err(e) => report(&mut self.error, format!("saving addon order: {e:#}")),
            }
        }
        if let Some(p) = swap {
            let mut ordered: Vec<String> = view.iter().map(|&i| urls[i].clone()).collect();
            ordered.swap(p, p + 1);
            let kind = self.addon_order_kind.clone();
            let saved = if kind.is_empty() {
                // The global view follows self.addons directly. Publish the swap only after it commits.
                self.db.reorder_addons(&ordered).map(|()| self.addons.swap(p, p + 1))
            } else {
                let r = settings::ADDON_ORDER.set_at(&self.db, &kind, &ordered);
                if r.is_ok() {
                    self.addon_orders.insert(kind, ordered);
                }
                r
            };
            match saved {
                Ok(()) => self.build_rows(&ctx),
                Err(e) => report(&mut self.error, format!("saving addon order: {e:#}")),
            }
        }
        if let Some(u) = remove {
            self.remove_addon(&ctx, &u);
        }
    }

    pub(super) fn remove_addon(&mut self, ctx: &egui::Context, url: &str) {
        self.confirm_uninstall = None;
        if let Err(e) = self.db.remove_addon(url) {
            report(&mut self.error, e);
            return;
        }
        self.addons.retain(|(x, _)| x != url);
        self.build_rows(ctx);
    }

    pub(super) fn install_addon(&mut self, ctx: &egui::Context, url: String, feedback: Option<motion::Transition>) {
        // Directory entries are previews. Always install the manifest served by the addon.
        self.adding.insert(url.clone(), feedback);
        let (client, failed) = (self.client.clone(), url.clone());
        self.spawn_or(ctx, |e| Msg::InstallFailed(failed, e), async move {
            let m = client.fetch_manifest(&url).await?;
            Ok(Msg::Installed(url, m, None))
        });
    }

    /// Manifest facts under an addon row: id, types, resources, catalogs, description.
    pub(crate) fn ui_addon_details(ui: &mut egui::Ui, m: &Manifest) {
        // Types and resource names are not sanitized at parse time; strip control and bidi characters here.
        let list = |v: Vec<&str>| v.into_iter().map(|t| sanitize_text(t, 64)).collect::<Vec<_>>().join(", ");
        let catalogs: Vec<&str> = m.catalogs.iter().map(|c| c.name.as_deref().unwrap_or(&c.id)).collect();
        let gray = ui.visuals().weak_text_color();
        egui::Frame::new().inner_margin(egui::Margin { left: 24, top: 4, bottom: 8, right: 0 }).show(ui, |ui| {
            let facts = [
                ("ID", sanitize_text(&m.id, 300)),
                (tr("Version"), m.version.clone()),
                (tr("Types"), list(m.types.iter().map(String::as_str).collect())),
                (tr("Resources"), list(m.resources.iter().map(|r| r.name()).collect())),
                (tr("Catalogs"), list(catalogs)),
            ];
            for (name, v) in facts.into_iter().filter(|f| !f.1.is_empty()) {
                ui.add(egui::Label::new(RichText::new(format!("{name}: {v}")).color(gray)).wrap());
            }
            if let Some(d) = &m.description {
                ui.add(egui::Label::new(RichText::new(d).color(ui.visuals().strong_text_color())).wrap());
            }
        });
    }
}
