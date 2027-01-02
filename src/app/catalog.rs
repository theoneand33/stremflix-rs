//! Catalog rows (Home and search), the Discover grid, and the order rows and addons are shown in.

use std::collections::HashMap;
use stremflix_rs::addon::{CatalogDef, MetaPreview};
use stremflix_rs::i18n::tr;

/// One horizontal catalog row on Home or the search page; empty rows are hidden.
pub(crate) struct Row {
    pub(crate) title: String,
    pub(crate) src: (String, String, String),
    pub(crate) page: Paged,
    /// Why the first page failed; a Home row shows it with a Retry.
    pub(crate) error: Option<String>,
}

/// A catalog's items, loaded a page at a time through the `skip` extra.
#[derive(Default)]
pub(crate) struct Paged {
    /// `None` while the first page loads.
    pub(crate) items: Option<Vec<MetaPreview>>,
    /// The catalog declares the `skip` extra.
    pub(crate) skippable: bool,
    /// Items received so far (the next `skip`), before de-duplication.
    pub(crate) fetched: usize,
    pub(crate) loading_more: bool,
    /// The last page was empty, had nothing new, or failed.
    pub(crate) exhausted: bool,
}

impl Paged {
    pub(crate) fn new(skippable: bool) -> Self {
        Self { skippable, ..Default::default() }
    }

    pub(crate) fn first(&mut self, items: Vec<MetaPreview>) {
        *self = Self::new(self.skippable);
        self.append(items);
    }

    fn append(&mut self, page: Vec<MetaPreview>) {
        self.fetched += page.len();
        let items = self.items.get_or_insert_with(Vec::new);
        let key = |m: &MetaPreview| (m.kind.clone(), m.id.clone());
        let mut seen: std::collections::HashSet<_> = items.iter().map(key).collect();
        let before = items.len();
        items.extend(page.into_iter().filter(|m| seen.insert(key(m))).take(ROW_CAP - before));
        self.exhausted = items.len() == before;
    }

    pub(crate) fn has_more(&self) -> bool {
        self.skippable && !self.exhausted && self.items.as_ref().is_some_and(|i| !i.is_empty() && i.len() < ROW_CAP)
    }

    /// The `skip` of the next page to ask for once scrolled near the end, marked as in flight.
    pub(crate) fn next_page(&mut self, near_end: bool) -> Option<usize> {
        let can = !self.loading_more && self.has_more();
        self.loading_more |= near_end && can;
        (near_end && can).then_some(self.fetched)
    }

    /// The page asked for at `skip`: appended without repeats. `None` when it is not the awaited page (stale);
    /// an error ends the paging and is handed back.
    pub(crate) fn on_page(&mut self, skip: usize, res: Result<Vec<MetaPreview>, String>) -> Option<Result<(), String>> {
        if !self.loading_more || self.fetched != skip {
            return None;
        }
        self.loading_more = false;
        Some(match res {
            Ok(page) => {
                self.append(page);
                Ok(())
            }
            Err(e) => {
                self.exhausted = true;
                Err(e)
            }
        })
    }
}

/// What the search results page shows.
pub(crate) struct SearchPage {
    pub(crate) query: String,
    /// One row per searched catalog; empty rows are hidden.
    pub(crate) rows: Vec<Row>,
    /// Errors from the catalogs that failed; only reported if all of them did.
    pub(crate) failed: Vec<String>,
}

/// Row title of an addon's catalog.
pub(crate) fn catalog_title(addon: &str, c: &CatalogDef) -> String {
    let (name, kind) = (c.name.as_deref().unwrap_or(&c.id), kind_label(&c.kind));
    let suffix = if name.to_lowercase().contains(&kind.to_lowercase()) { String::new() } else { format!(" ({kind})") };
    format!("{addon} · {name}{suffix}")
}

/// Stable id of a Home row: `<addon url>|<type>|<catalog id>`.
pub(crate) fn row_key(src: &(String, String, String)) -> String {
    format!("{}|{}|{}", src.0, src.1, src.2)
}

/// A Home row being renamed in Settings.
pub(crate) struct RowRename {
    pub(crate) key: String,
    pub(crate) text: String,
    /// The text field has taken focus.
    pub(crate) focused: bool,
}

/// Title a Home row shows: the user's own, else `default`.
pub(crate) fn row_title_of(titles: &HashMap<String, String>, key: &str, default: &str) -> String {
    titles.get(key).map_or(default, String::as_str).to_string()
}

/// Name row `key` as typed; blank text or its `default` title goes back to the default.
pub(crate) fn rename_row(titles: &mut HashMap<String, String>, key: String, default: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() || text == default {
        titles.remove(&key);
    } else {
        titles.insert(key, text.to_string());
    }
}

fn first_positions<'a>(keys: impl ExactSizeIterator<Item = &'a String>) -> HashMap<&'a String, usize> {
    let mut first = HashMap::with_capacity(keys.len());
    for (i, key) in keys.enumerate() {
        first.entry(key).or_insert(i);
    }
    first
}

/// Reorder loaded rows after a Settings edit, keeping equal keys in their current order.
pub(crate) fn reorder_loaded_rows(rows: &mut [Row], order: &[(String, String)]) {
    let positions = first_positions(order.iter().map(|(key, _)| key));
    rows.sort_by_cached_key(|r| positions.get(&row_key(&r.src)).copied());
}

/// Indices into `keys` with the keys in `order` first (unknown or repeated ones skipped), the rest in their own order.
pub(crate) fn arrange_rows(keys: &[String], order: &[String]) -> Vec<usize> {
    if order.is_empty() {
        return (0..keys.len()).collect();
    }
    // Only the first row with a given key can be promoted.
    let mut first = first_positions(keys.iter());
    let mut out = Vec::with_capacity(keys.len());
    let mut promoted = vec![false; keys.len()];
    for key in order {
        if let Some(i) = first.remove(key) {
            promoted[i] = true;
            out.push(i);
        }
    }
    out.extend((0..keys.len()).filter(|&i| !promoted[i]));
    out
}

/// `urls` (global priority) with those in `order` first; stale ids in `order` are ignored, unlisted urls keep global order after.
pub(crate) fn order_urls(mut urls: Vec<String>, order: &[String]) -> Vec<String> {
    // Without a per-type override the input is already in request order.
    if order.is_empty() {
        return urls;
    }
    // arrange_rows visits each index once, so the strings can move with their priority.
    arrange_rows(&urls, order).into_iter().map(|i| std::mem::take(&mut urls[i])).collect()
}

/// Max items kept per catalog row.
pub(crate) const ROW_CAP: usize = 1000;

/// Addon URL, type and id of an addon catalog.
pub(crate) type AddonCatalogSrc = (String, String, String);

/// Addon URL, type, catalog id, picked extras (name, value).
pub(crate) type DiscoverSrc = (String, String, String, Vec<(String, String)>);

/// Discover tab pickers and the grid they loaded.
#[derive(Default)]
pub(crate) struct Discover {
    pub(crate) kind: String,
    /// Addon URL and catalog id.
    pub(crate) cat: (String, String),
    pub(crate) extras: Vec<(String, String)>,
    pub(crate) src: Option<DiscoverSrc>,
    pub(crate) page: Paged,
    /// Why the first page failed, shown with a Retry.
    pub(crate) error: Option<String>,
}

pub(crate) fn title_kind(kind: &str) -> &str {
    match kind {
        "movie" => tr("Movie"),
        "series" => tr("TV series"),
        k => k,
    }
}

pub(crate) fn kind_label(kind: &str) -> &str {
    match kind {
        "movie" => tr("Movies"),
        "series" => tr("Series"),
        k => k,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_asked_for_only_when_they_can_exist() {
        let m = |id: &str| MetaPreview { id: id.into(), kind: "movie".into(), name: id.into(), ..Default::default() };
        let loaded = |skippable, items: Vec<MetaPreview>| {
            let mut p = Paged::new(skippable);
            p.first(items);
            p
        };
        assert_eq!(Paged::new(true).next_page(true), None, "still loading");
        assert_eq!(loaded(true, vec![m("a")]).next_page(false), None, "not near the end");
        assert_eq!(loaded(false, vec![m("a")]).next_page(true), None, "no skip extra");
        assert_eq!(loaded(true, vec![]).next_page(true), None, "an empty catalog has no next page");
        assert_eq!(loaded(true, (0..ROW_CAP).map(|i| m(&i.to_string())).collect()).next_page(true), None, "capped");
        let mut p = loaded(true, vec![m("a")]);
        assert_eq!(p.next_page(true), Some(1));
        assert_eq!(p.next_page(true), None, "in flight");
        assert_eq!(p.on_page(1, Err("down".into())), Some(Err("down".into())));
        assert_eq!(p.next_page(true), None, "exhausted after a failure");
    }

    #[test]
    fn catalog_pages_keep_the_first_of_each_type_and_id_without_changing_skip() {
        let title = |kind: &str, name: &str| MetaPreview { kind: kind.into(), id: "1".into(), name: name.into(), ..Default::default() };
        let mut page = Paged::new(true);
        page.first(vec![title("movie", "First"), title("movie", "Repeat")]);
        assert_eq!(page.next_page(true), Some(2));
        assert_eq!(page.on_page(2, Ok(vec![title("movie", "Again"), title("series", "Show")])), Some(Ok(())));
        assert_eq!(page.next_page(true), Some(4));
        let names: Vec<_> = page.items.unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["First", "Show"]);
    }

    #[test]
    fn per_type_addon_order() {
        let k = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let global = k(&["a", "b", "c"]);
        assert_eq!(order_urls(global.clone(), &k(&["c", "a", "b"])), k(&["c", "a", "b"]), "per-type order applied");
        assert_eq!(order_urls(global.clone(), &[]), global, "type without an order follows global");
        assert_eq!(order_urls(global.clone(), &k(&["gone", "b"])), k(&["b", "a", "c"]), "stale ids ignored");
        assert_eq!(order_urls(k(&["a", "b", "a", "c"]), &k(&["b", "a", "b"])), k(&["b", "a", "a", "c"]), "each input slot is used once");
        assert_eq!(order_urls(k(&["a", "b", "c", "new"]), &k(&["c", "a", "b"])), k(&["c", "a", "b", "new"]), "new addons appended");
    }

    #[test]
    fn renamed_rows_fall_back_to_their_default_title() {
        let mut titles = HashMap::new();
        let shown = |t: &HashMap<String, String>| row_title_of(t, "a", "Addon - Popular");
        rename_row(&mut titles, "a".into(), "Addon - Popular", "  Date night ");
        assert_eq!(shown(&titles), "Date night");
        assert_eq!(row_title_of(&titles, "b", "Other"), "Other");
        for back in ["  ", "Addon - Popular"] {
            rename_row(&mut titles, "a".into(), "Addon - Popular", "x");
            rename_row(&mut titles, "a".into(), "Addon - Popular", back);
            assert_eq!(shown(&titles), "Addon - Popular");
            assert!(titles.is_empty(), "the default is not stored, so it follows the addon's name");
        }
    }

    #[test]
    fn loaded_rows_keep_stable_ties_and_use_the_first_position() {
        let row = |id: &str, title: &str| Row {
            title: title.into(),
            src: ("u".into(), "movie".into(), id.into()),
            page: Paged::default(),
            error: None,
        };
        let mut rows = [row("a", "A"), row("b", "B1"), row("x", "Unknown"), row("b", "B2")];
        let order = [1, 0, 3].map(|i| (row_key(&rows[i].src), rows[i].title.clone()));
        reorder_loaded_rows(&mut rows, &order);
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Unknown", "B1", "B2", "A"]);
    }

    #[test]
    fn home_rows_order_and_keys() {
        let k = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let keys = k(&["a", "b", "c", "d"]);
        assert_eq!(arrange_rows(&keys, &k(&["c", "zz", "a", "c"])), [2, 0, 1, 3], "stale and repeated keys ignored, rest keep priority");
        assert_eq!(arrange_rows(&keys, &[]), [0, 1, 2, 3], "no per-type order falls back to the global one");
        assert_eq!(arrange_rows(&k(&["a", "b", "a", "c"]), &k(&["c", "a", "a"])), [3, 0, 1, 2]);
        assert_eq!(row_key(&("u".into(), "movie".into(), "top".into())), "u|movie|top");
    }
}
