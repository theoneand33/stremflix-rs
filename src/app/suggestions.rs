//! One search palette query. Dropping it cancels outstanding requests and discards queued replies.

use crate::*;
use std::cmp::Reverse;
use tokio::task::JoinSet;

type Source = (String, String, String);

pub(crate) struct Suggestions {
    query: String,
    _requests: JoinSet<()>,
    replies: Receiver<(Source, Vec<MetaPreview>)>,
    results: Vec<(Source, Vec<MetaPreview>)>,
    home_changed: bool,
    items: Vec<MetaPreview>,
    selected: Option<usize>,
}

impl Suggestions {
    fn new(app: &App, ctx: &egui::Context, query: &str) -> Self {
        let (tx, replies) = channel();
        let mut requests = JoinSet::new();
        for (_, src) in app.search_catalogs() {
            let (client, ctx, tx, query) = (app.client.clone(), ctx.clone(), tx.clone(), query.to_owned());
            requests.spawn_on(async move {
                // Wait for a typing pause before sending partial queries to addons.
                tokio::time::sleep(Duration::from_millis(250)).await;
                // Suggestions are best effort. The full search reports catalog errors.
                if let Ok(items) = client.search(&src.0, &src.1, &src.2, &query).await
                    && tx.send((src, items)).is_ok()
                {
                    wake_main(&ctx);
                }
            }, app.rt.handle());
        }
        Self { query: query.into(), _requests: requests, replies, results: vec![], home_changed: true, items: vec![], selected: None }
    }

    fn update(&mut self, rows: &[Row]) {
        let previous = self.results.len();
        self.results.extend(self.replies.try_iter());
        if previous == self.results.len() && !self.home_changed {
            return;
        }
        self.home_changed = false;
        let home = rows.iter().filter_map(|r| Some((&r.src, r.page.items.as_ref()?)));
        let remote = self.results.iter().map(|(src, items)| (src, items));
        let items = ranked(&self.query, home.chain(remote));
        // Keep the highlighted title stable as slower catalogs arrive.
        self.selected = self.selected.and_then(|i| {
            let old = &self.items[i];
            items.iter().position(|m| m.id == old.id && m.kind == old.kind)
        });
        self.items = items;
    }

    pub(crate) fn navigate(&mut self, ctx: &egui::Context) {
        if self.items.is_empty() {
            return;
        }
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                self.selected = Some(self.selected.map_or(0, |n| (n + 1).min(self.items.len() - 1)));
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                self.selected = self.selected.and_then(|n| n.checked_sub(1));
            }
        });
    }
}

impl App {
    pub(crate) fn home_titles_changed(&mut self) {
        if let Some(suggestions) = &mut self.suggestions {
            suggestions.home_changed = true;
        }
    }

    pub(crate) fn ui_suggestions(&mut self, ui: &mut egui::Ui, enter: bool) -> Option<MetaPreview> {
        let query = self.search.trim();
        if query.is_empty() {
            self.suggestions = None;
            return None;
        }
        if self.suggestions.as_ref().is_none_or(|s| s.query != query) {
            self.suggestions = Some(Suggestions::new(self, ui.ctx(), query));
        }
        let suggestions = self.suggestions.as_mut().unwrap();
        suggestions.update(&self.rows);
        let mut open = None;
        egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.85 - 120.0).show(ui, |ui| {
            // A wash like the other menus: the year and type on the right stay readable on it.
            let (wash, strong) = (tint(ui, 23), ui.visuals().strong_text_color());
            let v = ui.visuals_mut();
            (v.selection.bg_fill, v.selection.stroke.color) = (wash, strong);
            for st in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
                st.corner_radius = 6.into();
            }
            for (i, m) in suggestions.items.iter().enumerate() {
                let selected = suggestions.selected == Some(i);
                let kind = title_kind(&m.kind);
                let info = m.release_info.as_ref().map_or_else(|| kind.to_owned(), |year| format!("{kind}  ·  {year}"));
                let button = egui::Button::selectable(selected, RichText::new(&m.name).size(15.0))
                    .shortcut_text(info).truncate().min_size(vec2(ui.available_width(), 36.0));
                let r = ui.push_id((&m.kind, &m.id), |ui| ui.add(button)).inner;
                if selected {
                    // At once: the arrow keys must not wait for the list.
                    r.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                }
                if r.clicked() || (selected && enter) {
                    open = Some(m.clone());
                }
            }
        });
        ui.vertical_centered(|ui| {
            if suggestions.selected.is_some() {
                muted(ui, format!("Enter  ·  {}", tr("Details")));
            } else {
                muted(ui, tr("Press Enter to search"));
            }
        });
        open
    }
}

fn relevance(name: &str, query: &str) -> Option<u8> {
    let name = name.trim().to_lowercase();
    if name == query {
        return Some(4);
    }
    if name.starts_with(query) {
        return Some(3);
    }
    let mut score = None;
    for (i, _) in name.match_indices(query) {
        if name[..i].ends_with(|c: char| !c.is_alphanumeric()) {
            return Some(2);
        }
        score = Some(1);
    }
    score
}

fn ranked<'a>(query: &str, catalogs: impl Iterator<Item = (&'a Source, &'a Vec<MetaPreview>)>) -> Vec<MetaPreview> {
    let query = query.to_lowercase();
    let mut hits = HashMap::new();
    for (src, items) in catalogs {
        for (pos, m) in items.iter().enumerate() {
            let Some(score) = relevance(&m.name, &query) else { continue };
            let (best, title, ranks) = hits.entry((&m.kind, &m.id)).or_insert((score, m, HashMap::new()));
            if score > *best {
                (*best, *title) = (score, m);
            }
            // Count a catalog once even if the title occurs on Home and in search.
            ranks.entry(src).or_insert(pos);
        }
    }
    let mut hits: Vec<_> = hits.into_values().map(|(score, m, ranks)| {
        // Reciprocal rank rewards both prominent placement and appearances across catalogs.
        let popularity: usize = ranks.values().map(|pos| 10000 / (10 + pos)).sum();
        (Reverse((score, popularity)), m)
    }).collect();
    const LIMIT: usize = 8;
    let order = |(rank, m): &(_, &'a MetaPreview)| (*rank, &m.name, &m.kind, &m.id);
    if hits.len() > LIMIT {
        hits.select_nth_unstable_by_key(LIMIT, order);
        hits.truncate(LIMIT);
    }
    hits.sort_unstable_by_key(order);
    hits.into_iter().map(|(_, m)| m.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(name: &str) -> MetaPreview {
        MetaPreview { id: name.into(), name: name.into(), kind: "movie".into(), ..Default::default() }
    }

    #[test]
    fn searchable_addon_suggests_titles_without_loaded_home_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        let base = test_addon::spawn(test_addon::Config::default()).unwrap();
        let url = format!("{base}/manifest.json");
        let manifest = app.rt.block_on(app.client.fetch_manifest(&url)).unwrap();
        app.addons = vec![(url, manifest)];
        let mut suggestions = Suggestions::new(&app, &egui::Context::default(), "patt");
        app.rt.block_on(suggestions._requests.join_next()).unwrap().unwrap();
        suggestions.update(&[]);
        assert_eq!(suggestions.items[0].id, test_addon::META_ID);
        assert!(app.search_history.is_empty() && app.search_page.is_none());
    }

    #[test]
    fn match_quality_precedes_catalog_order() {
        let src = Source::default();
        let items = ["Stardust", "Postwar", "The War Room", "War Games", "WAR"].map(title).to_vec();
        let hits = ranked("War", [(&src, &items)].into_iter());
        assert_eq!(hits.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["WAR", "War Games", "The War Room", "Postwar"]);
    }

    #[test]
    fn a_later_word_match_outranks_an_earlier_substring() {
        let src = Source::default();
        let items = ["Postwar", "Prewar — War Stories"].map(title).to_vec();
        let hits = ranked("war", [(&src, &items)].into_iter());
        assert_eq!(hits.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Prewar — War Stories", "Postwar"]);
    }

    #[test]
    fn suggestions_keep_the_best_eight_across_catalogs() {
        let a = Source::default();
        let b = ("b".into(), String::new(), String::new());
        let first = (0..10).map(|i| title(&format!("Sky {i}"))).collect();
        let second = vec![title("Sky 9"), title("Sky")];
        let hits = ranked("sky", [(&a, &first), (&b, &second)].into_iter());
        assert_eq!(hits.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Sky", "Sky 9", "Sky 0", "Sky 1", "Sky 2", "Sky 3", "Sky 4", "Sky 5"]);
    }

    #[test]
    fn popularity_counts_each_catalog_once_and_breaks_ties_by_position() {
        let a = Source::default();
        let b = ("b".into(), String::new(), String::new());
        let first = ["Sky High", "Sky Blue", "Sky Fall"].map(title).to_vec();
        let second = vec![title("Sky Fall")];
        let repeated = vec![title("Sky Blue")];
        let hits = ranked("sky", [(&a, &first), (&a, &repeated), (&b, &second)].into_iter());
        assert_eq!(hits.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Sky Fall", "Sky High", "Sky Blue"]);
    }
}
