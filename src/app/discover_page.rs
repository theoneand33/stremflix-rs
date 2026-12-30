//! The Discover tab: a catalog grid picked by type, catalog and extras.

use crate::*;

impl App {
    fn browse_catalogs(addons: &[(String, Manifest)]) -> impl Iterator<Item = (&String, &String, &CatalogDef)> {
        addons.iter().filter(|(_, m)| m.has_resource("catalog")).flat_map(|(u, m)| {
            m.catalogs.iter().filter(|c| c.discoverable()).map(move |c| (u, &m.name, c))
        })
    }

    /// Pick a type, catalog and its extras (genre, year, sort, ...); the catalog shows as a poster grid that loads further pages as it scrolls.
    pub(crate) fn ui_discover(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cats: Vec<_> = Self::browse_catalogs(&self.addons).collect();
        if cats.is_empty() {
            ui.add_space(40.0);
            if self.locked() {
                muted(ui, tr("No catalogs are available for this profile."));
            } else {
                muted(ui, tr("Install an addon with a catalog to start browsing."));
                if primary_button(ui, tr("Addons")).clicked() {
                    self.go_tab(Tab::Addons);
                }
            }
            return;
        }
        let d = &mut self.discover;
        let mut kinds: Vec<&str> = Vec::new();
        for (_, _, c) in &cats {
            if !kinds.contains(&c.kind.as_str()) {
                kinds.push(&c.kind);
            }
        }
        // Keep the pickers valid as addons change: fall back to the first type and catalog, and to each required extra's first option.
        if !kinds.contains(&d.kind.as_str()) {
            d.kind = kinds[0].into();
        }
        let in_kind: Vec<_> = cats.iter().filter(|(_, _, c)| c.kind == d.kind).collect();
        // After a type switch: the same catalog, else the addon's catalog of the same name, else the addon's first.
        let shown = d.src.as_ref().and_then(|s| cats.iter().find(|(u, _, c)| **u == s.0 && c.kind == s.1 && c.id == s.2));
        let name = shown.and_then(|(_, _, c)| c.name.as_ref());
        let same_addon = || in_kind.iter().filter(|(u, _, _)| **u == d.cat.0);
        let cur = **same_addon()
            .find(|(_, _, c)| c.id == d.cat.1)
            .or_else(|| same_addon().find(|(_, _, c)| name.is_some() && c.name.as_ref() == name))
            .or_else(|| same_addon().next())
            .unwrap_or(&in_kind[0]);
        d.cat = (cur.0.clone(), cur.2.id.clone());
        d.extras = cur.2.valid_extras(&d.extras);
        let src = (d.cat.0.clone(), d.kind.clone(), d.cat.1.clone(), d.extras.clone());
        if d.src.as_ref() != Some(&src) {
            (d.src, d.page, d.error) = (Some(src.clone()), Paged::new(cur.2.supports("skip")), None);
            let client = self.client.clone();
            self.spawn(&ctx, async move {
                let res = client.discover(&src.0, &src.1, &src.2, &src.3).await.map_err(|e| format!("{e:#}"));
                Ok(Msg::Discover(src, res))
            });
        }
        // Picker changes apply on the next frame, after the checks above.
        let d = &mut self.discover;
        browse_heading(ui, tr("Discover"));
        if kinds.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for k in &kinds {
                    if chip(ui, kind_label(k), d.kind == *k, egui::Role::RadioButton).clicked() {
                        d.kind = k.to_string();
                    }
                }
            });
            ui.add_space(12.0);
        }
        // Multiple sources need room for the addon's name beside each catalog.
        if in_kind.iter().any(|(u, ..)| **u != d.cat.0) {
            let label = |addon: &str, c: &CatalogDef| format!("{addon} · {}", c.name.as_deref().unwrap_or(&c.id));
            dropdown(ui, "discover_cat", tr("Catalog"), label(cur.1, cur.2), |ui| {
                for (u, addon, c) in &in_kind {
                    ui.selectable_value(&mut d.cat, ((*u).clone(), c.id.clone()), label(addon, c));
                }
            });
        } else {
            filter_strip(ui, "catalogs", |ui| {
                for (_, _, c) in &in_kind {
                    let name = c.name.as_deref().unwrap_or(&c.id);
                    if chip(ui, name, c.id == d.cat.1, egui::Role::RadioButton).clicked() {
                        d.cat.1.clone_from(&c.id);
                    }
                }
            });
        }
        for e in cur.2.pickers() {
            ui.add_space(16.0);
            let at = d.extras.iter().find(|(n, _)| *n == e.name).map(|(_, value)| value);
            let optional = !cur.2.is_required(&e.name);
            let mut pick = None;
            // Genres are a browsing row. Other filters retain their names and dropdowns.
            if e.name == "genre" {
                filter_strip(ui, (&d.cat, &e.name), |ui| {
                    if optional && chip(ui, tr("All"), at.is_none(), egui::Role::RadioButton).clicked() {
                        pick = Some(None);
                    }
                    for o in &e.options {
                        if chip(ui, o, at == Some(o), egui::Role::RadioButton).clicked() {
                            pick = Some(Some(o.clone()));
                        }
                    }
                });
            } else {
                let any = trf!("Any {filter}", filter = e.name);
                dropdown(ui, ("discover_extra", &e.name), &e.name, at.unwrap_or(&any), |ui| {
                    if optional && ui.selectable_label(at.is_none(), &any).clicked() {
                        pick = Some(None);
                    }
                    for o in &e.options {
                        if ui.selectable_label(at == Some(o), o).clicked() {
                            pick = Some(Some(o.clone()));
                        }
                    }
                });
            }
            if let Some(p) = pick {
                d.extras.retain(|(n, _)| *n != e.name);
                d.extras.extend(p.map(|o| (e.name.clone(), o)));
            }
        }
        // What an empty grid can offer to drop. A required filter always has a value.
        let filters: Vec<(String, String)> = d.extras.iter().filter(|(n, _)| !cur.2.is_required(n)).cloned().collect();
        ui.add_space(16.0);
        let mut clear = false;
        let (mut want, mut open, mut quick, mut more, mut retry) = (Vec::new(), None, None, false, false);
        match &self.discover.page.items {
            None => {
                ui.spinner();
            }
            Some(items) if items.is_empty() && self.discover.error.is_some() => {
                retry = load_error(ui, self.discover.error.as_deref().unwrap_or_default());
            }
            Some(items) if items.is_empty() && !filters.is_empty() => {
                let picked = filters.iter().map(|(_, value)| value.as_str()).collect::<Vec<_>>().join(", ");
                muted(ui, trf!("Nothing in this catalog for {filters}.", filters = picked));
                ui.add_space(8.0);
                clear = secondary_button(ui, tr("Clear filters")).clicked();
            }
            Some(items) if items.is_empty() => {
                muted(ui, tr("Nothing in this catalog."));
            }
            Some(items) => {
                let items: Vec<_> = items.iter().filter(|m| self.visible_title(m)).collect();
                let mut near_end = items.is_empty();
                if items.is_empty() && !self.discover.page.has_more() {
                    muted(ui, tr("Nothing in this catalog."));
                }
                let (columns, size) = grid_card_size(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                    for (i, &m) in items.iter().enumerate() {
                        let (r, rect) = card(ui, size, &m.name);
                        // About a row of cards before the end, so the next page is on its way when the grid runs out.
                        near_end |= i + columns >= items.len() && ui.is_rect_visible(r.rect);
                        self.paint_poster(ui, &r, rect, &m.poster, &m.name, &mut want);
                        meta_caption(ui, &r, rect, m);
                        self.poster_menu(ui, &r, rect, m);
                        if card_play(ui, &r, rect, &m.name) {
                            quick = Some(m.clone());
                        }
                        if r.on_hover_text(card_tip(m)).clicked() {
                            open = Some(m.clone());
                        }
                    }
                });
                if self.discover.page.loading_more {
                    ui.spinner();
                }
                more = near_end;
            }
        }
        if clear {
            self.discover.extras.retain(|e| !filters.contains(e));
            ctx.request_repaint();
        }
        if retry {
            // Forgetting the selection loads it again on the next frame.
            self.discover.src = None;
            ctx.request_repaint();
        }
        if let (true, Some(src)) = (more, self.discover.src.clone())
            && let Some(skip) = self.discover.page.next_page(true)
        {
            let client = self.client.clone();
            self.spawn(&ctx, async move {
                let extras: Vec<_> = src.3.iter().cloned().chain([("skip".to_string(), skip.to_string())]).collect();
                let res = client.discover(&src.0, &src.1, &src.2, &extras).await.map_err(|e| format!("{e:#}"));
                Ok(Msg::DiscoverMore(src, skip, res))
            });
        }
        want.sort();
        want.dedup();
        for u in want {
            self.fetch_poster(&ctx, u);
        }
        // The detail view lives on Home.
        if let Some(m) = open {
            self.enter_title();
            self.open_meta(&ctx, m, false);
        }
        if let Some(m) = quick {
            self.quick_play(&ctx, m);
        }
    }
}
