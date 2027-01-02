//! One directory view over every installed provider's addon catalogs.
use crate::*;
use crate::widgets::motion::Transition;
use super::addon_card::{addon_card, addon_heading, host, remove_button};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Store {
    pub(crate) open: bool,
    query: String,
    category: &'static str,
    generation: u64,
    sources: Vec<AddonCatalogSrc>,
    started: usize,
    extra_pages: usize,
    replies: Vec<Option<Result<Vec<AddonEntry>, String>>>,
}

const PAGE_SIZE: usize = 48;

/// Directories loaded per addon, and in all: every reply stays in memory while the Store is open.
const PROVIDER_CATALOGS: usize = 10;
const MAX_CATALOGS: usize = 40;

const CATEGORIES: &[(&str, &str)] = &[
    ("", mark("All")), ("catalog", mark("Catalogs")), ("stream", mark("Streams")), ("subtitles", mark("Subtitles")),
    ("meta", mark("Metadata")), ("addon_catalog", mark("Directories")),
];

fn provides(m: &Manifest, resource: &str) -> bool {
    resource.is_empty() || m.resources.iter().any(|r| r.name() == resource)
        || (resource == "addon_catalog" && !m.addon_catalogs.is_empty())
}

impl Store {
    pub(super) fn clear(&mut self) {
        *self = Self { generation: self.generation + 1, ..Default::default() };
    }

    fn sync(&mut self, addons: &[(String, Manifest)], refresh: bool) {
        let mut seen = HashSet::new();
        let sources: Vec<_> = addons.iter().flat_map(|(url, m)| {
            m.addon_catalogs.iter().take(PROVIDER_CATALOGS).map(move |c| (url.clone(), c.kind.clone(), c.id.clone()))
        }).filter(|s| seen.insert(s.clone())).take(MAX_CATALOGS).collect();
        if refresh || sources != self.sources {
            self.generation += 1;
            self.started = 0;
            self.extra_pages = 0;
            self.replies = vec![None; sources.len()];
            self.sources = sources;
        }
    }

    // Keep provider priority independent of network completion order.
    pub(crate) fn receive(&mut self, generation: u64, index: usize, result: Result<Vec<AddonEntry>, String>) {
        if self.generation == generation {
            self.replies[index] = Some(result);
        }
    }

    // One completed request frees one slot, including when it failed.
    fn start_requests(&mut self) -> std::ops::Range<usize> {
        let completed = self.replies.iter().flatten().count();
        let start = self.started;
        self.started = self.sources.len().min(completed + 4);
        start..self.started
    }

    fn limit(&self) -> usize {
        (1 + self.extra_pages) * PAGE_SIZE
    }

    fn matches(&self) -> Vec<&AddonEntry> {
        // One extra match tells us whether to offer another page.
        let matches = title_filter(&self.query);
        let mut seen = HashSet::new();
        self.replies.iter().flatten().filter_map(|r| r.as_ref().ok()).flatten().filter(|a| {
            let m = &a.manifest;
            seen.insert(&a.transport_url) && provides(m, self.category) &&
                (matches(&m.name) || matches(&m.id) || m.description.as_deref().is_some_and(&matches)
                    || matches(&host(&a.transport_url)))
        }).take(self.limit() + 1).collect()
    }
}

// Use the normalized URL for matching and the original database key for removal.
fn installed_urls(addons: &[(String, Manifest)]) -> HashMap<String, &String> {
    addons.iter().filter_map(|(url, _)|
        stremflix_rs::addon::safe_http_url(url).map(|u| (u.to_string(), url))).collect()
}

impl App {
    pub(super) fn ui_addon_store(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let can_refresh = !self.store.sources.is_empty() && self.store.replies.iter().all(Option::is_some);
        let mut refresh = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 116.0).clamp(100.0, 480.0);
            if text_field(ui, egui::TextEdit::singleline(&mut self.store.query).desired_width(width)
                .hint_text(tr("Search addons"))).accessible_name(tr("Search addons")).changed() {
                self.store.extra_pages = 0;
            }
            refresh = Button::secondary(tr("Refresh")).enabled(can_refresh).show(ui).clicked();
        });
        self.store.sync(&self.addons, refresh);
        if self.store.sources.is_empty() {
            ui.add_space(16.0);
            muted(ui, tr("No addon directories installed. Open Installed to add a directory by manifest URL or import from Stremio."));
            return;
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for &(key, label) in CATEGORIES {
                if chip(ui, tr(label), self.store.category == key, egui::Role::RadioButton).clicked() {
                    self.store.category = key;
                    self.store.extra_pages = 0;
                }
            }
        });
        ui.add_space(12.0);
        let generation = self.store.generation;
        for i in self.store.start_requests() {
            let (url, kind, id) = self.store.sources[i].clone();
            let client = self.client.clone();
            self.spawn(&ctx, async move {
                let result = client.addon_catalog(&url, &kind, &id).await.map_err(|e| health_error(&e));
                Ok(Msg::AddonCatalog(generation, i, result))
            });
        }
        let mut retry = false;
        for ((url, _, id), reply) in self.store.sources.iter().zip(&self.store.replies) {
            // Once all have answered, like Refresh: a retry starts every request again.
            if can_refresh && let Some(Err(error)) = reply {
                retry |= retry_row(ui, trf!("Couldn't load {catalog} from {host}: {error}", catalog = sanitize_text(id, 100), host = host(url), error));
            }
        }
        if retry {
            self.store.sync(&self.addons, true);
            ctx.request_repaint();
            return;
        }
        let mut items = self.store.matches();
        if self.store.replies.iter().any(Option::is_none) {
            loading(ui, tr("Loading addon catalogs…"));
        } else if items.is_empty() {
            if self.store.replies.iter().flatten().all(Result::is_err) {
                return;
            }
            if self.store.query.trim().is_empty() && self.store.category.is_empty() {
                muted(ui, tr("No addons in these catalogs."));
            } else if secondary_button(ui, tr("No matches · Clear filters")).clicked() {
                self.store.query.clear();
                self.store.category = "";
            }
            return;
        }
        let limit = self.store.limit();
        let more = items.len() > limit;
        items.truncate(limit);
        let installed = installed_urls(&self.addons);
        let mut want = Vec::new();
        let mut install = None;
        let mut remove = None;
        let mut confirm = self.confirm_uninstall.take();
        let cols = (ui.available_width() / 340.0).floor().max(1.0) as usize;
        ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
        for row in items.chunks(cols) {
            ui.columns(cols, |columns| {
                for (ui, entry) in columns.iter_mut().zip(row) {
                    let url = &entry.transport_url;
                    let installed_caption = Transition::single(egui::Id::unique(("installed caption", url)));
                    let m = &entry.manifest;
                    ui.push_id(url, |ui| addon_card(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                        addon_heading(ui, m, url, self.addon_texture(ui, m, &mut want));
                        ui.add_space(5.0);
                        let desc = m.description.as_deref().unwrap_or(&m.id);
                        let mut job = egui::text::LayoutJob::simple(desc.replace('\n', " "), egui::FontId::proportional(13.0), soft(ui), ui.available_width());
                        job.sections[0].format.line_height = Some(17.0);
                        job.wrap.max_rows = 2;
                        ui.allocate_ui(vec2(ui.available_width(), 38.0), |ui| {
                            ui.set_min_height(38.0);
                            ui.add(egui::Label::new(ui.painter().layout_job(job))).on_hover_text(desc);
                        });
                        ui.add_space(5.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.set_min_height(32.0);
                            if let Some(original) = installed.get(url) {
                                if remove_button(ui, original, &mut confirm) {
                                    remove = Some((*original).clone());
                                }
                                if confirm.as_ref() != Some(*original) && ui.available_width() > 100.0 {
                                    let opacity = installed_caption.progress(&ctx, if self.reduce_motion { 0.08 } else { 0.15 }).unwrap_or(1.0);
                                    ui.scope(|ui| {
                                        ui.set_opacity(opacity);
                                        caption(ui, tr("Installed"));
                                    });
                                }
                            } else {
                                if self.adding.contains_key(url) {
                                    Button::secondary(tr("Installing…")).enabled(false).show(ui);
                                } else {
                                    let r = primary_button(ui, tr("Install")).on_hover_text(host(url));
                                    if r.clicked() {
                                        install = Some((url.clone(), r.clicked_by(egui::PointerButton::Primary).then_some(installed_caption)));
                                    }
                                }
                                if let Some((_, label)) = CATEGORIES.iter().skip(1).find(|(key, _)| provides(m, key)) {
                                    caption(ui, tr(label));
                                }
                            }
                        });
                    }));
                }
            });
        }
        if more && secondary_button(ui, tr("Show more")).clicked() {
            self.store.extra_pages += 1;
        }
        self.confirm_uninstall = confirm;
        for key in want {
            self.fetch_poster(&ctx, key);
        }
        if let Some((url, feedback)) = install {
            self.install_addon(&ctx, url, feedback);
        }
        if let Some(url) = remove {
            self.remove_addon(&ctx, &url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stremflix_rs::addon::{parse_addon_catalog, parse_manifest};

    fn provider() -> (String, Manifest) {
        let m = parse_manifest(br#"{"id":"index","version":"1","name":"Index","resources":["addon_catalog"],"types":["all"],
            "addonCatalogs":[{"type":"all","id":"official"},{"type":"all","id":"community"},{"type":"all","id":"community"}]}"#).unwrap();
        ("https://index.example/manifest.json".into(), m)
    }

    fn listings() -> Vec<AddonEntry> {
        parse_addon_catalog(br#"{"addons":[
            {"transportUrl":"https://A.example:443/manifest.json","manifest":{"id":"a","name":"Movies","version":"1",
             "resources":["catalog"],"types":["movie"],"logo":"https://a.example/icon.png"}},
            {"transportUrl":"https://b.example/manifest.json","manifest":{"id":"b","name":"Captions","version":"2",
             "resources":[{"name":"subtitles","types":["movie"]}],"types":["movie"],"description":"French translations","logo":"file:///bad"}},
            {"transportUrl":"https://a.example/config/manifest.json","manifest":{"id":"a","name":"Personal","version":"1",
             "resources":["stream"],"types":["movie"],"logo":{}}}
        ]}"#).unwrap()
    }

    #[test]
    fn merges_directories_in_provider_order_and_filters_by_capability() {
        let mut store = Store::default();
        let extra = ("https://other.example/manifest.json".into(), provider().1);
        store.sync(&[provider(), extra], false);
        assert_eq!(store.sources.len(), 4);
        let mut community = listings();
        community[0].manifest.name = "Duplicate".into();
        store.receive(store.generation, 1, Ok(community));
        store.receive(store.generation, 2, Err("offline".into()));
        store.receive(store.generation, 3, Ok(vec![]));
        store.receive(store.generation, 0, Ok(vec![listings().remove(0)]));
        let items = store.matches();
        assert_eq!(items.iter().map(|a| a.manifest.name.as_str()).collect::<Vec<_>>(), ["Movies", "Captions", "Personal"]);
        assert_eq!(items[0].manifest.logo.as_deref(), Some("https://a.example/icon.png"));
        assert!(items[1].manifest.logo.is_none() && items[2].manifest.logo.is_none());
        store.category = "subtitles";
        store.query = " FRENCH ".into();
        assert_eq!(store.matches()[0].manifest.name, "Captions");
        store.query = "a.example".into();
        assert!(store.matches().is_empty());
        store.category = "";
        assert_eq!(store.matches().len(), 2);
    }

    #[test]
    fn requests_are_bounded_and_failed_requests_free_slots() {
        let mut store = Store::default();
        let addons: Vec<_> = (0..3).map(|i| (format!("https://index{i}.example/manifest.json"), provider().1)).collect();
        store.sync(&addons, false);
        assert_eq!(store.start_requests(), 0..4);
        assert!(store.start_requests().is_empty());
        store.receive(store.generation, 2, Err("offline".into()));
        assert_eq!(store.start_requests(), 4..5);
        store.receive(store.generation, 0, Ok(vec![]));
        assert_eq!(store.start_requests(), 5..6);
    }

    #[test]
    fn large_directories_limit_layout_but_search_every_listing() {
        let mut store = Store::default();
        store.sync(&[provider()], false);
        let sample = listings().remove(0);
        let entries = (0..PAGE_SIZE + 10).map(|i| AddonEntry {
            transport_url: format!("https://addon{i}.example/manifest.json"),
            manifest: sample.manifest.clone(),
        }).collect();
        store.receive(store.generation, 0, Ok(entries));
        assert_eq!(store.matches().len(), PAGE_SIZE + 1);
        store.query = format!("addon{PAGE_SIZE}.example");
        assert_eq!(store.matches().len(), 1);
        store.query.clear();
        store.extra_pages += 1;
        assert_eq!(store.matches().len(), PAGE_SIZE + 10);
    }

    #[test]
    fn only_a_successful_install_starts_its_pending_caption() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        let ctx = egui::Context::default();
        let (url, manifest) = provider();
        let feedback = Transition::single(egui::Id::unique("pending caption"));
        app.adding.insert(url.clone(), Some(feedback));
        app.handle(&ctx, Msg::InstallFailed(url.clone(), "offline".into()));
        assert_eq!(feedback.progress(&ctx, 0.15), None);
        app.adding.insert(url.clone(), None);
        app.handle(&ctx, Msg::Installed(url.clone(), manifest.clone(), None));
        assert_eq!(feedback.progress(&ctx, 0.15), None);
        app.adding.insert(url.clone(), Some(feedback));
        app.handle(&ctx, Msg::Installed(url, manifest, None));
        assert_eq!(feedback.progress(&ctx, 0.15), Some(0.0));
    }

    #[test]
    fn store_removal_uses_the_original_installed_url() {
        let original = "https://A.example:443/manifest.json";
        let addons = vec![(original.to_string(), provider().1)];
        let installed = installed_urls(&addons);
        assert_eq!(installed[&listings()[0].transport_url], original);
        assert!(!installed.contains_key(&listings()[2].transport_url));
    }

    #[test]
    fn the_search_field_has_the_right_click_menu() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut frame = |events| crate::tests::page_frame(&ctx, events, |ui| app.ui_addon_store(ui));
        let pos = frame(vec![])["Search addons"];
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        assert!(frame(vec![]).contains_key("Paste"));
    }

    #[test]
    fn refresh_removal_and_lock_discard_stale_catalogs() {
        let mut store = Store::default();
        store.sync(&[provider()], false);
        let first = store.generation;
        store.sync(&[provider()], true);
        store.receive(first, 0, Ok(listings()));
        assert!(store.matches().is_empty());
        store.receive(store.generation, 0, Ok(listings()));
        store.sync(&[provider()], false);
        assert_eq!(store.matches().len(), 3);
        store.sync(&[], false);
        assert!(store.sources.is_empty() && store.matches().is_empty());
        store.sync(&[provider()], false);
        let before_lock = store.generation;
        store.clear();
        store.receive(before_lock, 0, Ok(listings()));
        assert!(store.matches().is_empty());
    }
}
