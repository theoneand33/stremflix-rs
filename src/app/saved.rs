//! The Library tab's saved-titles list: filters, sort orders, and the facts they sort by.

use std::collections::HashSet;
use stremflix_rs::addon::Meta;
use stremflix_rs::db::SavedTitle;
use stremflix_rs::i18n::tr;

/// Order of the saved-titles list in the Library tab.
#[derive(PartialEq, Clone, Copy)]
pub(crate) enum LibSort {
    Added,
    Title,
    Watched,
    Rating,
    Year,
}

/// Type filter of the saved-titles list in the Library tab.
#[derive(PartialEq, Clone, Copy)]
pub(crate) enum LibKind {
    All,
    Movie,
    Series,
}

impl LibSort {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Added => tr("Recently added"),
            Self::Title => tr("Title A–Z"),
            Self::Watched => tr("Recently watched"),
            Self::Rating => tr("Rating"),
            Self::Year => tr("Year"),
        }
    }
}

impl LibKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => tr("All types"),
            Self::Movie => tr("Movies"),
            Self::Series => tr("Series"),
        }
    }

    pub(crate) fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Movie => kind == "movie",
            Self::Series => kind == "series",
        }
    }
}

/// Titles picked in the Library tab for a bulk action. They stay picked when a filter hides them.
#[derive(Clone, Default)]
pub(crate) struct Selection {
    /// Saved-title keys.
    keys: HashSet<String>,
    /// "Remove from library" was clicked and waits for confirmation.
    pub(crate) confirm: bool,
}

impl Selection {
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    // A changed selection must be confirmed anew.
    pub(crate) fn toggle(&mut self, key: &str) {
        self.confirm = false;
        if !self.keys.remove(key) {
            self.keys.insert(key.to_string());
        }
    }

    pub(crate) fn add(&mut self, keys: impl IntoIterator<Item = String>) {
        self.confirm = false;
        self.keys.extend(keys);
    }

    pub(crate) fn remove(&mut self, keys: &HashSet<String>) {
        self.confirm = false;
        self.keys.retain(|k| !keys.contains(k));
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The picked titles that are still saved, in the order of `saved`.
    pub(crate) fn titles(&self, saved: &[SavedTitle]) -> Vec<SavedTitle> {
        saved.iter().filter(|t| self.contains(&t.key)).cloned().collect()
    }
}

/// Release year from free text like "2010" or "2010–2015".
pub(crate) fn parse_year(s: &str) -> Option<i32> {
    let d: String = s.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    d.parse().ok().filter(|y| (1800..=2200).contains(y))
}

/// Year and IMDb rating of a title's details.
pub(crate) fn saved_facts(d: &Meta) -> (Option<i32>, Option<f64>) {
    (d.release_info.as_deref().and_then(parse_year), d.imdb_rating.as_deref().and_then(|r| r.trim().parse::<f64>().ok()).filter(|r| (0.0..=10.0).contains(r)))
}

/// One of `n` (at least 1) items, each as likely as the others for a random `r`.
pub(crate) fn pick_index(n: usize, r: u32) -> usize {
    (u64::from(r) * n as u64 >> 32) as usize
}

/// Case-insensitive substring match; a blank query matches everything.
pub(crate) fn title_filter(query: &str) -> impl Fn(&str) -> bool + use<> {
    let needle = query.trim().to_lowercase();
    move |title| needle.is_empty() || title.to_lowercase().contains(&needle)
}

pub(crate) fn matching_saved<'a>(items: &'a [SavedTitle], kind: LibKind, query: &str) -> impl Iterator<Item = &'a SavedTitle> {
    let matches = title_filter(query);
    items.iter().filter(move |t| kind.matches(&t.kind) && matches(&t.title))
}

/// Saved titles of `kind` matching `query`, newest first unless sorted: by title (case-insensitive), or best first with missing values last.
pub(crate) fn saved_view<'a>(items: &'a [SavedTitle], kind: LibKind, sort: LibSort, query: &str) -> Vec<&'a SavedTitle> {
    let mut v: Vec<&SavedTitle> = matching_saved(items, kind, query).collect();
    // Stable sorts keep the "Recently added" order among ties; `None` is the smallest, so it ends up last when reversed.
    match sort {
        LibSort::Added => {}
        LibSort::Title => v.sort_by_cached_key(|t| t.title.to_lowercase()),
        LibSort::Watched => v.sort_by_key(|t| std::cmp::Reverse(t.last_watched)),
        LibSort::Year => v.sort_by_key(|t| std::cmp::Reverse(t.year)),
        LibSort::Rating => v.sort_by(|a, b| b.rating.unwrap_or(f64::NEG_INFINITY).total_cmp(&a.rating.unwrap_or(f64::NEG_INFINITY))),
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_view_filters_and_sorts() {
        let t = |key: &str, title: &str| SavedTitle {
            key: key.into(),
            title: title.into(),
            kind: key.split_once(':').unwrap().0.into(),
            poster: None,
            year: None,
            rating: None,
            last_watched: None,
        };
        // Newest first, as stored.
        let items = [t("series:tt2", "beta"), t("movie:tt3", "Alpha"), t("movie:tt1", "gamma")];
        let keys = |v: Vec<&SavedTitle>| v.into_iter().map(|t| t.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(saved_view(&items, LibKind::All, LibSort::Added, "")), ["series:tt2", "movie:tt3", "movie:tt1"]);
        assert_eq!(keys(saved_view(&items, LibKind::Movie, LibSort::Added, "")), ["movie:tt3", "movie:tt1"]);
        // Case-insensitive title order, and the filter holds while sorting.
        assert_eq!(keys(saved_view(&items, LibKind::All, LibSort::Title, "")), ["movie:tt3", "series:tt2", "movie:tt1"]);
        assert_eq!(keys(saved_view(&items, LibKind::Series, LibSort::Title, "")), ["series:tt2"]);
        assert!(saved_view(&items, LibKind::Series, LibSort::Added, "").len() == 1);
        let tied = [
            SavedTitle { title: "Écho".into(), ..items[0].clone() },
            items[1].clone(),
            SavedTitle { title: "éCHO".into(), ..items[2].clone() },
        ];
        assert_eq!(keys(saved_view(&tied, LibKind::All, LibSort::Title, "")), keys(vec![&tied[1], &tied[0], &tied[2]]));
        // Watched, rating and year: best first, missing last, ties keep the added order.
        let items = [
            SavedTitle { last_watched: Some(5), year: Some(1999), rating: Some(6.0), ..items[0].clone() },
            items[1].clone(),
            SavedTitle { last_watched: Some(9), year: Some(2020), rating: Some(8.5), ..items[2].clone() },
        ];
        let best_first = ["movie:tt1", "series:tt2", "movie:tt3"];
        for sort in [LibSort::Watched, LibSort::Rating, LibSort::Year] {
            assert_eq!(keys(saved_view(&items, LibKind::All, sort, "")), best_first);
        }
        assert_eq!(parse_year("2010–2015"), Some(2010));
        assert_eq!(parse_year("n/a"), None);
        assert_eq!(saved_view(&[], LibKind::All, LibSort::Title, "").len(), 0);
        // Query combines with kind and sort.
        assert_eq!(keys(saved_view(&items, LibKind::All, LibSort::Title, " A ")), ["movie:tt3", "series:tt2", "movie:tt1"]);
        assert_eq!(keys(saved_view(&items, LibKind::Movie, LibSort::Added, "ALPH")), ["movie:tt3"]);
    }

    #[test]
    fn random_picks_cover_every_item() {
        assert_eq!((pick_index(1, 0), pick_index(1, u32::MAX)), (0, 0));
        assert_eq!((pick_index(3, 0), pick_index(3, u32::MAX / 2), pick_index(3, u32::MAX)), (0, 1, 2));
    }

    #[test]
    fn title_match_folds_case() {
        let matches = title_filter("  AMÉL  ");
        assert!(matches("Amélie"));
        assert!(!matches("Alpha"));
        assert!(matches("Madame Amélie"));
        assert!(title_filter("straße")("Straße"));
        assert!(title_filter("  ")("anything"));
        assert!(title_filter("")(""));
    }

    #[test]
    fn saved_facts_rejects_non_finite_ratings() {
        let rated = |r: &str| serde_json::from_value::<Meta>(serde_json::json!({"id": "tt1", "type": "movie", "name": "x", "imdbRating": r})).unwrap();
        assert_eq!(saved_facts(&rated("NaN")).1, None);
        assert_eq!(saved_facts(&rated("inf")).1, None);
        assert_eq!(saved_facts(&rated("infinity")).1, None);
        assert_eq!(saved_facts(&rated("11")).1, None);
        assert_eq!(saved_facts(&rated("8.5")).1, Some(8.5));
    }
}
