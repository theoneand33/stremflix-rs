//! A view over the playback-ordered list. Only row indices are filtered and reordered.

use crate::{Stream, egui, filter_dropdown, muted, option_value, secondary_button, tr};
use regex::Regex;
use std::sync::LazyLock;

const RESOLUTIONS: &[u64] = &[4320, 2160, 1440, 1080, 720, 576, 480, 360];
const GB: u64 = 1_000_000_000;

#[derive(Default, Debug, PartialEq)]
struct Facts {
    quality: Option<u64>,
    bytes: Option<u64>,
    seeders: Option<u64>,
}

// Addons often repeat values in a filename and description. Never guess between conflicting ones.
fn unique(mut values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    let first = values.next()??;
    values.all(|v| v == Some(first)).then_some(first)
}

fn size(n: &str, unit: &str) -> Option<u64> {
    let scale = match unit.to_ascii_lowercase().as_str() {
        "kb" => 1000,
        "mb" => 1_000_000,
        "gb" => GB,
        "tb" => 1000 * GB,
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        _ => return None,
    };
    let bytes = n.parse::<f64>().ok()? * scale as f64;
    (bytes >= 1.0 && bytes < u64::MAX as f64).then(|| bytes.round() as u64)
}

fn fields(s: &Stream) -> impl Iterator<Item = &String> {
    [&s.name, &s.title, &s.description, &s.hints.filename].into_iter().flatten()
}

pub(crate) fn resolution(s: &Stream) -> Option<u64> {
    unique(fields(s)
        .flat_map(|text| text.split(|c: char| !c.is_alphanumeric()))
        .filter_map(|token| match token {
            "4K" | "4k" => Some(2160),
            "8K" | "8k" => Some(4320),
            _ => {
                let n = token.strip_suffix(['p', 'P'])?.parse().ok()?;
                RESOLUTIONS.contains(&n).then_some(n)
            }
        }).map(Some))
}

impl Facts {
    fn read(s: &Stream) -> Self {
        static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)([0-9.,]+)\s*([kmgt]i?b)\b").unwrap());
        static SEEDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:👤\u{fe0f}?|\bseed(?:er)?s?\s*[:=]?)\s*([0-9.,]+)|([0-9.,]+)\s*seed(?:er)?s?\b").unwrap());

        let quality = resolution(s);
        // Precise byte counts take precedence over rounded text (which may describe a pack).
        let bytes = s.hints.video_size.filter(|&n| n > 0).or_else(|| unique(fields(s).flat_map(|text| {
            SIZE.captures_iter(text).map(|c| {
                let m = c.get(1)?;
                // Reject numeric suffixes, signed sizes and transfer rates.
                if text[..m.start()].ends_with(attached) || text[c.get(0)?.end()..].starts_with('/') {
                    return None;
                }
                size(m.as_str(), &c[2])
            })
        })));
        let seeders = unique(fields(s).flat_map(|text| SEEDS.captures_iter(text).map(|c| {
            let m = c.get(1).or_else(|| c.get(2))?;
            let invalid = if c.get(1).is_some() {
                text[m.end()..].starts_with(attached)
            } else {
                text[..m.start()].ends_with(attached)
            };
            if invalid {
                return None;
            }
            m.as_str().parse::<u32>().ok().map(u64::from)
        })));
        Self { quality, bytes, seeders }
    }
}

fn attached(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '+' | '−')
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Filter {
    #[default]
    All,
    Unknown,
    Value(u64),
}

impl Filter {
    fn accepts(self, actual: Option<u64>, compare: impl Fn(u64, u64) -> bool) -> bool {
        match self {
            Self::All => true,
            Self::Unknown => actual.is_none(),
            Self::Value(v) => actual.is_some_and(|n| compare(n, v)),
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, label: &str, values: &[u64], format: impl Fn(u64) -> String) {
        let name = match *self {
            Self::All => tr("All").to_owned(),
            Self::Unknown => tr("Unknown").to_owned(),
            Self::Value(n) => format(n),
        };
        filter_dropdown(ui, label, label, format!("{label}: {name}"), |ui| {
            option_value(ui, self, Self::All, tr("All"));
            for &n in values {
                option_value(ui, self, Self::Value(n), &format(n));
            }
            option_value(ui, self, Self::Unknown, tr("Unknown"));
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Field { Quality, Size, Seeders }

#[derive(Default, PartialEq)]
struct Options {
    quality: Filter,
    size: Filter,
    seeders: Filter,
    sort: Option<(Field, bool)>,
}

impl Options {
    fn rows(&self, facts: &[Facts]) -> Vec<usize> {
        let mut rows: Vec<_> = (0..facts.len()).filter(|&i| {
            let f = &facts[i];
            self.quality.accepts(f.quality, |n, v| n == v)
                && self.size.accepts(f.bytes, |n, v| n <= v * GB)
                && self.seeders.accepts(f.seeders, |n, v| n >= v)
        }).collect();
        if let Some((field, descending)) = self.sort {
            rows.sort_by_key(|&i| {
                let f = &facts[i];
                let value = match field {
                    Field::Quality => f.quality,
                    Field::Size => f.bytes,
                    Field::Seeders => f.seeders,
                };
                (value.is_none(), value.map(|v| if descending { u64::MAX - v } else { v }))
            });
        }
        rows
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let quality = tr("Quality");
        let size = tr("Size");
        let seeds = tr("Seeders");
        ui.horizontal_wrapped(|ui| {
            self.quality.show(ui, quality, RESOLUTIONS, |n| format!("{n}p"));
            self.size.show(ui, size, &[1, 2, 5, 10, 20, 50], |n| format!("≤ {n} GB"));
            self.seeders.show(ui, seeds, &[1, 5, 10, 25, 50, 100], |n| format!("≥ {n}"));
            let mut choices = vec![(None, tr("Default").to_owned())];
            for (field, label) in [(Field::Quality, quality), (Field::Size, size), (Field::Seeders, seeds)] {
                choices.push((Some((field, true)), format!("{label} ↓")));
                choices.push((Some((field, false)), format!("{label} ↑")));
            }
            let sort = tr("Sort by");
            let selected = &choices.iter().find(|(key, _)| *key == self.sort).unwrap().1;
            filter_dropdown(ui, "stream_sort", sort, format!("{sort}: {selected}"), |ui| {
                for (key, label) in choices {
                    option_value(ui, &mut self.sort, key, &label);
                }
            });
            if secondary_button(ui, tr("Reset")).clicked() {
                *self = Self::default();
            }
        });
    }
}

#[derive(Default)]
pub(crate) struct Picker {
    options: Options,
    facts: Option<Vec<Facts>>,
}

impl Picker {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, streams: &[Stream]) -> Vec<usize> {
        if streams.is_empty() {
            return vec![];
        }
        self.options.controls(ui);
        if self.options == Options::default() {
            return (0..streams.len()).collect();
        }
        // Parse at most once per list, and only when a filter or sort needs it.
        let facts = self.facts.get_or_insert_with(|| streams.iter().map(Facts::read).collect());
        let rows = self.options.rows(facts);
        if rows.is_empty() {
            muted(ui, tr("No streams match these filters."));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stremflix_rs::addon::parse_streams;

    fn facts(description: &str) -> Facts {
        Facts::read(&Stream { description: Some(description.into()), ..Default::default() })
    }

    #[test]
    fn reads_labels_and_prefers_exact_bytes() {
        let streams = parse_streams(br#"{"streams":[{"url":"https://example.org/video","name":"4K","title":"2 GB","description":"Seeders: 0","behaviorHints":{"filename":"Movie.2160p.mkv","videoSize":1999999999}}]}"#).unwrap();
        assert_eq!(Facts::read(&streams[0]), Facts { quality: Some(2160), bytes: Some(1_999_999_999), seeders: Some(0) });
        assert_eq!(facts("720P 👤 12 💾 1.5 GiB"), Facts { quality: Some(720), bytes: Some(1_610_612_736), seeders: Some(12) });
        assert_eq!(facts("850 mb · 14 seeds").bytes, Some(850_000_000));
    }

    #[test]
    fn conflicting_or_invalid_values_are_unknown() {
        for text in [
            "4K / 1080p 1GB / 2GB 👤 2 · 8 seeders",
            "11080p -1 GB 2.5 seeds",
            "x720p 1.2.3 GB Seeders: 4294967296",
            "24k 2 MB/s -7 seeders",
            "2024 S01E02 5.1 10bit x265",
            "",
        ] {
            assert_eq!(facts(text), Facts::default(), "{text}");
        }
        assert_eq!(facts("720p 1080p 1 GB 4 seeds"), Facts { quality: None, bytes: Some(GB), seeders: Some(4) });
    }

    #[test]
    fn filters_combine_inclusively_and_unknowns_can_be_selected() {
        let list = ["720p 1GB 5 seeds", "1080p 2GB 5 seeds", "1080p 3GB 5 seeds", "1080p 2GB 0 seeds", "Direct"].map(facts);
        let mut options = Options { quality: Filter::Value(1080), size: Filter::Value(2), seeders: Filter::Value(5), sort: None };
        assert_eq!(options.rows(&list), [1]);
        options.seeders = Filter::Value(10);
        assert!(options.rows(&list).is_empty());
        options = Options { quality: Filter::Unknown, size: Filter::Unknown, seeders: Filter::Unknown, sort: None };
        assert_eq!(options.rows(&list), [4]);
        assert_eq!(Options::default().rows(&list), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn sorts_numerically_with_stable_ties_and_unknowns_last() {
        let list = ["Direct", "720p 12GB 5 seeds", "1080p 2GB 0 seeds", "720p 850MB 24 seeds", "Other"].map(facts);
        for (field, ascending, descending) in [
            (Field::Quality, [1, 3, 2, 0, 4], [2, 1, 3, 0, 4]),
            (Field::Size, [3, 2, 1, 0, 4], [1, 2, 3, 0, 4]),
            (Field::Seeders, [2, 1, 3, 0, 4], [3, 1, 2, 0, 4]),
        ] {
            let mut options = Options { sort: Some((field, false)), ..Default::default() };
            assert_eq!(options.rows(&list), ascending);
            options.sort = Some((field, true));
            assert_eq!(options.rows(&list), descending);
        }
    }
}
