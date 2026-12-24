//! The app's text in other languages. The English text in the source is the key: `tr("Play")`, or `trf!("Season {n}")`
//! where it holds values. A text kept in a table goes in with `mark` and is translated where it is shown.
//! Each `assets/lang/<code>.json` maps every such text; the test below fails when one is missing or no longer used.
//! Errors from the network, mpv or the system stay English, as do names from addons.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A language of the UI: its code and its own name for itself.
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    /// JSON object, English text to translation.
    json: &'static str,
}

/// English first: it is the source text and the fallback.
pub const LANGUAGES: [Language; 5] = [
    Language { code: "en", name: "English", json: "{}" },
    Language { code: "de", name: "Deutsch", json: include_str!("../assets/lang/de.json") },
    Language { code: "es", name: "Español", json: include_str!("../assets/lang/es.json") },
    Language { code: "fr", name: "Français", json: include_str!("../assets/lang/fr.json") },
    Language { code: "pt-BR", name: "Português (Brasil)", json: include_str!("../assets/lang/pt-BR.json") },
];

type Catalog = HashMap<String, String>;

static CATALOGS: LazyLock<Vec<Catalog>> = LazyLock::new(|| LANGUAGES.iter().map(|l| serde_json::from_str(l.json).expect("bundled catalogs are valid JSON")).collect());

/// Index into [`LANGUAGES`]. The whole process shows one language, and text is made all over the UI.
static SHOWN: AtomicUsize = AtomicUsize::new(0);

/// Show the language with code `chosen`, or with none the first of the system's `locales` there is one for.
pub fn set(chosen: &str, locales: &[String]) {
    SHOWN.store(pick(chosen, locales), Ordering::Relaxed);
}

fn pick(chosen: &str, locales: &[String]) -> usize {
    let exact = LANGUAGES.iter().position(|l| l.code == chosen);
    exact.or_else(|| locales.iter().find_map(|tag| LANGUAGES.iter().position(|l| crate::lang::same(l.code, tag)))).unwrap_or(0)
}

/// `text` in the shown language.
pub fn tr(text: &'static str) -> &'static str {
    match SHOWN.load(Ordering::Relaxed) {
        0 => text,
        i => CATALOGS[i].get(text).map_or(text, String::as_str),
    }
}

/// Marks a text of a table for the catalogs; [`tr`] translates it where it is shown.
pub const fn mark(text: &'static str) -> &'static str {
    text
}

/// A table of labelled choices with its labels in the shown language.
pub fn tr_choices<T: Clone>(choices: &[(&'static str, T)]) -> Vec<(&'static str, T)> {
    choices.iter().map(|(label, v)| (tr(label), v.clone())).collect()
}

/// `text` with each `{name}` replaced by its value; used through [`trf!`](crate::trf).
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some((before, (name, after))) = rest.split_once('{').and_then(|(b, r)| Some((b, r.split_once('}')?))) {
        out.push_str(before);
        if let Some((_, v)) = values.iter().find(|(n, _)| *n == name) {
            out.push_str(&v.to_string());
        }
        rest = after;
    }
    out + rest
}

/// `format!` in the shown language, with named values only: `trf!("Playing on {tv}", tv = name)`, or `trf!("Season {n}", n)`.
#[macro_export]
macro_rules! trf {
    (@value $k:ident) => { &$k };
    (@value $k:ident = $v:expr) => { &$v };
    ($text:literal $(, $k:ident $(= $v:expr)?)* $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($text), &[$((stringify!($k), $crate::trf!(@value $k $(= $v)?) as &dyn std::fmt::Display)),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Every text the source passes to `tr`, `trf!` or `mark`.
    fn used() -> BTreeSet<String> {
        let mut texts = BTreeSet::new();
        for f in walkdir::WalkDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).into_iter().map(Result::unwrap) {
            // Not this file: its own examples are no texts of the app.
            if f.path().extension().is_none_or(|e| e != "rs") || f.file_name() == "i18n.rs" {
                continue;
            }
            let src = std::fs::read_to_string(f.path()).unwrap();
            for call in ["tr(\"", "trf!(\"", "mark(\""] {
                for (at, _) in src.match_indices(call) {
                    // `tr(` also ends other names, like `as_str(`.
                    if src[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let text = &src[at + call.len() - 1..];
                    let end = text.char_indices().skip(1).find(|&(i, c)| c == '"' && !text[..i].ends_with('\\')).unwrap().0;
                    texts.insert(serde_json::from_str(&text[..=end]).unwrap());
                }
            }
        }
        texts
    }

    fn placeholders(text: &str) -> BTreeSet<&str> {
        text.split('{').skip(1).map(|s| s.split_once('}').unwrap().0).collect()
    }

    #[test]
    fn every_language_has_every_text() {
        let used = used();
        assert!(used.len() > 300, "the scan finds the texts");
        for (l, catalog) in LANGUAGES.iter().zip(CATALOGS.iter()).skip(1) {
            let missing: Vec<_> = used.iter().filter(|t| !catalog.contains_key(*t)).collect();
            assert!(missing.is_empty(), "{} lacks {missing:#?}", l.code);
            let stale: Vec<_> = catalog.keys().filter(|t| !used.contains(*t)).collect();
            assert!(stale.is_empty(), "{} has unused {stale:#?}", l.code);
            for (text, translated) in catalog {
                assert!(!translated.trim().is_empty(), "{}: {text}", l.code);
                assert_eq!(placeholders(text), placeholders(translated), "{}: {text}", l.code);
            }
        }
    }

    #[test]
    fn the_setting_wins_over_the_systems_languages() {
        let sys = |tags: &[&str]| tags.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let code = |chosen, tags: &[&str]| LANGUAGES[pick(chosen, &sys(tags))].code;
        assert_eq!(code("fr", &["de-DE"]), "fr");
        assert_eq!(code("en", &["de-DE"]), "en");
        assert_eq!(code("", &["ja-JP", "pt_PT", "de"]), "pt-BR", "the first there is a catalog for");
        assert_eq!(code("", &["ja-JP"]), "en");
        assert_eq!(code("xx", &[]), "en");
    }

    #[test]
    fn values_go_where_the_translation_wants_them() {
        assert_eq!(fill("{b} von {a}", &[("a", &3), ("b", &"x{a}")]), "x{a} von 3", "a value is not searched for more");
        assert_eq!(fill("50 % {", &[]), "50 % {");
        let n = 2;
        assert_eq!(trf!("Season {n} of {total}", n, total = n + 1), "Season 2 of 3");
    }
}
