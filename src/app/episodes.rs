//! Episodes of series: watch order, what is new or upcoming, and which new ones were already notified.

use std::time::Duration;
use stremflix_rs::addon::{MetaPreview, Video};
use stremflix_rs::i18n::tr;
use stremflix_rs::{key, trf};

/// Cached episodes can outlive a library removal. Check current membership once
/// per frame, skipping the library scan while there are no results.
pub(crate) fn saved_episode_rows<'a>(
    rows: &'a [(MetaPreview, Vec<Video>)],
    saved_keys: impl Iterator<Item = &'a str> + 'a,
) -> impl Iterator<Item = &'a (MetaPreview, Vec<Video>)> {
    let ids = std::cell::LazyCell::new(move || {
        saved_keys.filter_map(|k| key::id_of(k, "series")).collect::<std::collections::HashSet<_>>()
    });
    rows.iter().filter(move |(meta, _)| ids.contains(meta.id.as_str()))
}

/// How far back an episode's release date still counts as new.
pub(crate) const NEW_EPISODE_DAYS: i64 = 14;

/// Most `<series id>:<episode id>` keys kept per series; the oldest of that series go first.
/// A series' own `<series id>:` marker is never evicted, or its next episode would be silently re-seeded.
pub(crate) const NOTIFIED_PER_SERIES: usize = 50;

/// How often saved series are re-checked for new episodes while the app runs.
pub(crate) const NOTIFY_EVERY: Duration = Duration::from_secs(6 * 3600);

/// Drops every notified key whose series is no longer in the saved library, so stale keys don't pile up.
pub(crate) fn prune_unsaved(seen: &mut Vec<String>, saved: &[&str]) {
    let saved: std::collections::HashSet<_> = saved.iter().copied().collect();
    // Both series and episode IDs may contain colons. Try each possible boundary
    // instead of scanning the entire library for every notification.
    seen.retain(|k| k.match_indices(':').any(|(i, _)| saved.contains(&k[..i])));
}

/// Records `eps` of `series` in `seen` and returns those never seen before. A series
/// with no entry yet (first run, or newly saved) is only recorded, so its backlog stays silent.
pub(crate) fn fresh_episodes<'a>(seen: &mut Vec<String>, series: &str, eps: &'a [Video]) -> Vec<&'a Video> {
    let marker = format!("{series}:");
    // Scan the profile's history once, regardless of how many episodes arrived.
    let mut unseen: std::collections::HashSet<_> = eps.iter().map(|v| v.id.as_str()).collect();
    let mut known = false;
    let mut count = 0usize;
    for ep in seen.iter().filter_map(|k| k.strip_prefix(&marker)) {
        if ep.is_empty() {
            known = true;
        } else {
            count += 1;
            unseen.remove(ep);
        }
    }
    if !known {
        seen.push(marker.clone());
    }
    let mut fresh = Vec::new();
    for video in eps {
        let ep = video.id.as_str();
        if !ep.is_empty() && unseen.remove(ep) {
            seen.push(format!("{series}:{ep}"));
            count += 1;
            if known {
                fresh.push(video);
            }
        }
    }
    // Cap only this series' episode keys (never its marker, never other series), but always
    // keep the whole current window so an episode still listed can't be dropped and re-notified.
    let mut excess = count.saturating_sub(NOTIFIED_PER_SERIES.max(eps.len()));
    if excess > 0 {
        let current: std::collections::HashSet<_> = eps.iter().map(|v| v.id.as_str()).collect();
        seen.retain(|k| {
            let evict = excess > 0 && k.strip_prefix(&marker).is_some_and(|ep| !ep.is_empty() && !current.contains(ep));
            if evict {
                excess -= 1;
            }
            !evict
        });
    }
    fresh
}

/// Replaces any earlier row for the series, so refetches don't duplicate rows; an empty `videos` only removes it.
pub(crate) fn upsert_by_id(list: &mut Vec<(MetaPreview, Vec<Video>)>, meta: MetaPreview, videos: Vec<Video>) {
    list.retain(|(m, _)| m.id != meta.id);
    if !videos.is_empty() {
        list.push((meta, videos));
    }
}

/// Desktop notification; never blocks the UI and a missing notification service only logs.
pub(crate) fn os_notify(title: String, body: String) {
    std::thread::spawn(move || {
        if let Err(e) = notify_rust::Notification::new().appname("Stremflix-rs").summary(&title).body(&body).show() {
            stremflix_rs::elog!("notification: {e}");
        }
    });
}

/// Days since 1970-01-01 (UTC) today.
pub(crate) fn unix_days() -> i64 {
    jiff::Timestamp::now().as_second().div_euclid(86400)
}

/// `YYYY-MM-DD` of a day count since 1970-01-01; empty outside jiff's year range (-9999..=9999).
pub(crate) fn date_string(days: i64) -> String {
    jiff::Span::new().try_days(days).and_then(|n| jiff::civil::date(1970, 1, 1).checked_add(n)).map(|d| d.to_string()).unwrap_or_default()
}

fn release_day(released: &str) -> Option<&str> {
    let day = released.get(..10)?;
    day.parse::<jiff::civil::Date>().ok()?;
    Some(day)
}

/// Recent and upcoming episodes in list order. Only today's releases belong to both lists.
pub(crate) fn episode_windows(videos: Vec<Video>, today: i64) -> (Vec<Video>, Vec<Video>) {
    let since = date_string(today - (NEW_EPISODE_DAYS - 1));
    let until = date_string(today + CALENDAR_DAYS);
    let today = date_string(today);
    let (mut recent, mut upcoming) = (Vec::new(), Vec::new());
    for video in videos.into_iter().filter(|v| v.episode.is_some() && v.season != Some(0)) {
        let Some(day) = video.released.as_deref().and_then(release_day) else { continue };
        match day.cmp(today.as_str()) {
            std::cmp::Ordering::Less if day >= since.as_str() => recent.push(video),
            std::cmp::Ordering::Equal => {
                recent.push(video.clone());
                upcoming.push(video);
            }
            std::cmp::Ordering::Greater if day <= until.as_str() => upcoming.push(video),
            _ => {}
        }
    }
    (recent, upcoming)
}

/// How far ahead the Library calendar looks.
pub(crate) const CALENDAR_DAYS: i64 = 30;

/// Calendar entries (series, episode) grouped by release day within `today..=today+CALENDAR_DAYS`, earliest
/// first, headed Today, Tomorrow, then the date. `released` is read as a UTC date (no timezone database);
/// anything that is not `YYYY-MM-DD` is skipped.
pub(crate) fn calendar_groups<'a>(entries: impl IntoIterator<Item = &'a (MetaPreview, Vec<Video>)>, today: i64) -> Vec<(String, Vec<(&'a MetaPreview, &'a Video)>)> {
    let (from, to) = (date_string(today), date_string(today + CALENDAR_DAYS));
    let mut days: Vec<(&str, &MetaPreview, &Video)> = entries
        .into_iter()
        .flat_map(|(m, vs)| vs.iter().map(move |v| (m, v)))
        .filter(|(_, v)| v.episode.is_some() && v.season != Some(0))
        .filter_map(|(m, v)| v.released.as_deref().and_then(release_day).filter(|d| *d >= from.as_str() && *d <= to.as_str()).map(|d| (d, m, v)))
        .collect();
    days.sort_by(|a, b| (a.0, &a.1.name, a.2.season, a.2.episode).cmp(&(b.0, &b.1.name, b.2.season, b.2.episode)));
    let tomorrow = date_string(today + 1);
    days.chunk_by(|a, b| a.0 == b.0)
        .map(|day| {
            let d = day[0].0;
            let head = if d == from { tr("Today").to_string() } else if d == tomorrow { tr("Tomorrow").to_string() } else { d.to_string() };
            (head, day.iter().map(|&(_, m, v)| (m, v)).collect())
        })
        .collect()
}

/// An episode's release day, marked when it is after `today` (both `YYYY-MM-DD`): addons list episodes before they air, with no streams yet.
pub(crate) fn episode_date(released: Option<&str>, today: &str) -> String {
    let day = released.and_then(release_day).unwrap_or_default();
    if day > today { trf!("Airs {day}", day) } else { day.into() }
}

pub(crate) fn season_label(season: Option<u32>) -> String {
    match season {
        Some(0) => tr("Specials").into(),
        Some(n) => trf!("Season {n}", n),
        None => tr("Other").into(),
    }
}

fn is_regular(v: &Video) -> bool {
    v.season.is_some_and(|s| s > 0)
}

/// Episodes in watch order: by season then episode, with specials (season 0), then unnumbered videos, last.
pub(crate) fn sort_episodes(videos: &mut [Video]) {
    videos.sort_by_key(|v| (!is_regular(v), v.season.is_none(), v.season, v.episode));
}

/// The episode after `current` in `sort_episodes` order; a regular episode never rolls over into specials or unnumbered videos.
pub(crate) fn next_episode<'a>(episodes: &'a [Video], current: &str) -> Option<&'a Video> {
    next_episode_matching(episodes, current, |_| true)
}

pub(crate) fn next_episode_matching<'a>(episodes: &'a [Video], current: &str, accept: impl Fn(&Video) -> bool) -> Option<&'a Video> {
    let i = episodes.iter().position(|v| v.id == current)?;
    episodes[i + 1..].iter().take_while(|n| is_regular(n) || !is_regular(&episodes[i])).find(|v| accept(v))
}

/// The next `n` episodes to have ready: aired by `today` (`YYYY-MM-DD`), after the last watched one, without the ones to `skip`.
/// Specials don't count, watched or not. An episode without a date counts as aired only where no episode has one.
pub(crate) fn episodes_ahead<'a>(episodes: &'a [Video], n: usize, today: &str, watched: impl Fn(&Video) -> bool, skip: impl Fn(&Video) -> bool) -> Vec<&'a Video> {
    let numbered = episodes.iter().any(is_regular);
    let regular: Vec<&Video> = episodes.iter().filter(|v| if numbered { is_regular(v) } else { v.season.is_none() }).collect();
    let dated = regular.iter().any(|v| v.released.is_some());
    let aired = |v: &Video| v.released.as_deref().map_or(!dated, |d| release_day(d).is_some_and(|d| d <= today));
    let from = regular.iter().rposition(|v| watched(v)).map_or(0, |i| i + 1);
    regular[from..].iter().copied().filter(|v| aired(v) && !skip(v)).take(n).collect()
}

/// Episode to start in watch order. Specials and extras only decide this when there are no regular seasons.
pub(crate) fn start_episode(episodes: &[Video], watched: impl Fn(&Video) -> bool) -> Option<&Video> {
    let end = episodes.partition_point(is_regular);
    let series = if end == 0 { episodes } else { &episodes[..end] };
    series.iter().rposition(watched).and_then(|i| series.get(i + 1)).or_else(|| series.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_ids(seen: &mut Vec<String>, series: &str, ids: &[&str]) -> Vec<String> {
        let videos: Vec<_> = ids.iter().map(|id| Video {
            id: id.to_string(), title: None, season: None, episode: None, released: None, thumbnail: None,
        }).collect();
        fresh_episodes(seen, series, &videos).into_iter().map(|v| v.id.clone()).collect()
    }

    #[test]
    fn cached_episodes_keep_only_current_series_in_result_order() {
        let rows = ["a:2", "removed", "film", "a"].map(|id| (MetaPreview { id: id.into(), ..Default::default() }, vec![]));
        let keys = [key::item("series", "a"), key::item("movie", "film"), key::item("series", "a:2")];
        let visits = std::cell::Cell::new(0);
        let saved = || keys.iter().map(String::as_str).inspect(|_| visits.set(visits.get() + 1));
        assert_eq!(saved_episode_rows(&[], saved()).count(), 0);
        assert_eq!(visits.get(), 0);
        let ids: Vec<_> = saved_episode_rows(&rows, saved()).map(|(m, _)| m.id.as_str()).collect();
        assert_eq!(ids, ["a:2", "a"]);
        assert_eq!(visits.get(), keys.len());
    }

    #[test]
    fn fresh_episodes_seeds_dedupes_and_roundtrips() {
        let mut seen = Vec::new();
        // First sight of a series records its backlog silently.
        assert!(fresh_ids(&mut seen, "tt1", &["tt1:1:1", "tt1:1:2"]).is_empty());
        assert_eq!(fresh_ids(&mut seen, "tt1", &["tt1:1:1", "tt1:1:2", "tt1:1:3"]), ["tt1:1:3"]);
        // Each episode notifies once.
        assert!(fresh_ids(&mut seen, "tt1", &["tt1:1:3"]).is_empty());
        // Another series is seeded on its own.
        assert!(fresh_ids(&mut seen, "tt2", &["tt2:1:1"]).is_empty());
    }

    #[test]
    fn repeated_episode_ids_notify_once_in_addon_order() {
        let mut seen = vec!["tt1:".into(), "tt1:old".into(), "tt2:second".into()];
        let video = |id: &str, episode| Video {
            id: id.into(), title: None, season: Some(1), episode: Some(episode), released: None, thumbnail: None,
        };
        let batch = [video("second", 2), video("old", 3), video("first", 1), video("second", 4), video("first", 5)];
        assert_eq!(fresh_episodes(&mut seen, "tt1", &batch), [&batch[0], &batch[2]]);
        assert_eq!(seen, ["tt1:", "tt1:old", "tt2:second", "tt1:second", "tt1:first"]);
        assert!(fresh_episodes(&mut seen, "tt1", &batch).is_empty());
    }

    #[test]
    fn episodes_still_listed_are_not_announced_again() {
        let mut seen = Vec::new();
        fresh_ids(&mut seen, "tt1", &["ongoing"]);
        for i in 0..NOTIFIED_PER_SERIES {
            let new = i.to_string();
            assert_eq!(fresh_ids(&mut seen, "tt1", &["ongoing", &new]), [new]);
        }
        assert!(fresh_ids(&mut seen, "tt1", &["ongoing"]).is_empty());
        assert_eq!(seen.len(), NOTIFIED_PER_SERIES + 1);
    }

    #[test]
    fn markers_survive_the_cap_and_other_series_are_untouched() {
        let mut seen = Vec::new();
        fresh_ids(&mut seen, "tt1", &["e1", "e2"]);
        fresh_ids(&mut seen, "tt3", &[]);
        // Many batches for one series push it past its per-series cap.
        for batch in 0..5 {
            let eps: Vec<String> = (0..20).map(|i| format!("b{batch}e{i}")).collect();
            let refs: Vec<&str> = eps.iter().map(String::as_str).collect();
            fresh_ids(&mut seen, "tt3", &refs);
        }
        let tt3: Vec<&String> = seen.iter().filter(|k| k.starts_with("tt3:") && k.as_str() != "tt3:").collect();
        assert_eq!(tt3.len(), NOTIFIED_PER_SERIES, "capped per series");
        assert_eq!(tt3.last().unwrap().as_str(), "tt3:b4e19", "newest kept, oldest dropped");
        // Markers survive the cap pass, and the other series keeps its keys.
        assert!(seen.contains(&"tt3:".to_string()) && seen.contains(&"tt1:".to_string()));
        assert!(seen.contains(&"tt1:e1".to_string()) && seen.contains(&"tt1:e2".to_string()));
        // A series whose marker survived still notifies its next episode instead of re-seeding.
        assert_eq!(fresh_ids(&mut seen, "tt3", &["new"]), ["new"]);
        // A window larger than the cap is kept whole (no re-notify of episodes still listed).
        let big: Vec<String> = (0..NOTIFIED_PER_SERIES + 5).map(|i| format!("w{i}")).collect();
        let refs: Vec<&str> = big.iter().map(String::as_str).collect();
        fresh_ids(&mut seen, "tt3", &refs);
        assert!(fresh_ids(&mut seen, "tt3", &refs).is_empty());
    }

    #[test]
    fn prune_unsaved_drops_only_unsaved_series() {
        let mut seen = vec!["tt1:".into(), "tt1:e1".into(), "tt10:".into(), "tt10:e1".into(), "kitsu:7:".into(), "kitsu:7:e1".into(), "gone:".into(), "gone:e1".into()];
        prune_unsaved(&mut seen, &["tt1", "kitsu:7"]);
        // tt10 is a different series than tt1 even though its id starts with "tt1".
        assert_eq!(seen, ["tt1:", "tt1:e1", "kitsu:7:", "kitsu:7:e1"]);
    }

    #[test]
    fn notification_pruning_keeps_nested_series_ids_and_exact_boundaries() {
        let mut seen = ["a:b:1:", "a:b:10:ep", "a:b:1:a:b:1:2", "a:b:1", "別:番組:3:4"].map(String::from).to_vec();
        prune_unsaved(&mut seen, &["a:b:1", "別:番組"]);
        assert_eq!(seen, ["a:b:1:", "a:b:1:a:b:1:2", "別:番組:3:4"]);
        prune_unsaved(&mut seen, &[]);
        assert!(seen.is_empty());
    }

    #[test]
    fn empty_window_still_seeds_marker() {
        let mut seen = Vec::new();
        assert!(fresh_ids(&mut seen, "tt1", &[]).is_empty());
        assert_eq!(fresh_ids(&mut seen, "tt1", &["tt1:1:5"]), ["tt1:1:5"]);
    }

    #[test]
    fn refetch_does_not_duplicate_rows() {
        let meta = |id: &str| MetaPreview { id: id.into(), kind: "series".into(), name: id.into(), ..Default::default() };
        let video = |id: &str| Video { id: id.into(), title: None, released: None, season: Some(1), episode: Some(1), thumbnail: None };
        let mut list = Vec::new();
        upsert_by_id(&mut list, meta("a"), vec![video("a1")]);
        upsert_by_id(&mut list, meta("b"), vec![video("b1")]);
        upsert_by_id(&mut list, meta("a"), vec![video("a2")]);
        assert_eq!(list.iter().map(|(m, _)| m.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(list[1].1[0].id, "a2");
        // An empty refetch (episodes aged out of the window) removes the old row.
        upsert_by_id(&mut list, meta("a"), vec![]);
        assert_eq!(list.iter().map(|(m, _)| m.id.as_str()).collect::<Vec<_>>(), ["b"]);

    }

    #[test]
    fn episode_labels_only_show_real_dates() {
        assert_eq!(episode_date(Some("2024-02-29T12:00:00Z"), "2024-03-01"), "2024-02-29");
        assert_eq!(episode_date(Some("2023-02-29"), "2023-02-01"), "");
    }

    #[test]
    fn calendar_window() {
        let meta = MetaPreview { id: "tt1".into(), kind: "series".into(), name: "Show".into(), ..Default::default() };
        let v = |id: &str, d: Option<&str>, season| Video { id: id.into(), title: None, season: Some(season), episode: Some(1), released: d.map(Into::into), thumbnail: None };
        let today = 19_800; // any fixed day
        let (t, tm, far) = (date_string(today), date_string(today + 1), date_string(today + 5));
        let videos = vec![
            v("far", Some(&format!("{far}T00:00:00.000Z")), 1),
            v("tm", Some(&tm), 1),
            v("today", Some(&t), 1),
            v("tm-later", Some(&format!("{tm}T22:00:00Z")), 2),
            v("past", Some(&date_string(today - 1)), 1),
            v("out", Some(&date_string(today + CALENDAR_DAYS + 1)), 1),
            v("bad", Some("2024-0x-10"), 1),
            v("impossible", Some("2024-03-32"), 1),
            v("short", Some("2024"), 1),
            v("none", None, 1),
            v("special", Some(&t), 0),
        ];
        let entries = [(meta, videos)];
        let g = calendar_groups(&entries, today);
        let shape: Vec<(&str, Vec<&str>)> = g.iter().map(|(h, e)| (h.as_str(), e.iter().map(|(_, v)| v.id.as_str()).collect())).collect();
        assert_eq!(shape, vec![("Today", vec!["today"]), ("Tomorrow", vec!["tm", "tm-later"]), (far.as_str(), vec!["far"])]);
        assert!(calendar_groups(&[], today).is_empty());
    }

    #[test]
    fn new_episodes_window() {
        assert_eq!(date_string(0), "1970-01-01");
        assert_eq!(date_string(19782), "2024-02-29");
        assert_eq!((date_string(3_000_000), date_string(i64::MAX)), (String::new(), String::new()), "out of range is empty");
        let v = |id: &str, season, rel: Option<&str>| Video { id: id.into(), title: None, season, episode: Some(1), released: rel.map(Into::into), thumbnail: None };
        let vs = vec![
            v("old", Some(1), Some("2024-01-01T00:00:00.000Z")),
            v("impossible", Some(1), Some("2024-02-30")),
            v("new", Some(1), Some("2024-03-05T00:00:00.000Z")),
            v("future", Some(1), Some("2024-04-01")),
            v("special", Some(0), Some("2024-03-05")),
            v("undated", Some(1), None),
        ];
        let today = 19788; // 2024-03-06
        let ids = |vs: Vec<Video>| vs.into_iter().map(|v| v.id).collect::<Vec<_>>();
        let (recent, upcoming) = episode_windows(vs, today);
        assert_eq!(ids(recent), ["new"]);
        assert_eq!(ids(upcoming), ["future"]);
        // Both ends of the window are inclusive; a day outside either is not.
        let edge = vec![
            v("before", Some(1), Some("2024-02-21")),
            v("since", Some(1), Some("2024-02-22")),
            v("today", Some(1), Some("2024-03-06")),
            v("after", Some(1), Some("2024-03-07")),
            v("until", Some(1), Some("2024-04-05")),
            v("outside", Some(1), Some("2024-04-06")),
        ];
        let (recent, upcoming) = episode_windows(edge, today);
        assert_eq!(ids(recent), ["since", "today"]);
        assert_eq!(ids(upcoming), ["today", "after", "until"]);
    }

    #[test]
    fn episodes_sort_with_specials_last() {
        let v = |season, episode| Video { id: format!("tt1:{season:?}:{episode}"), title: None, season, episode: Some(episode), released: None, thumbnail: None };
        let mut eps = vec![v(Some(0), 1), v(None, 1), v(Some(2), 1), v(Some(1), 2), v(Some(1), 1)];
        sort_episodes(&mut eps);
        let order: Vec<_> = eps.iter().map(|e| (e.season, e.episode)).collect();
        assert_eq!(order, [(Some(1), Some(1)), (Some(1), Some(2)), (Some(2), Some(1)), (Some(0), Some(1)), (None, Some(1))]);
        assert_eq!((season_label(Some(0)), season_label(Some(3))), ("Specials".to_string(), "Season 3".to_string()));
    }

    #[test]
    fn next_episode_in_watch_order() {
        let v = |season, episode| Video { id: format!("{season:?}:{episode}"), title: None, season, episode: Some(episode), released: None, thumbnail: None };
        let mut eps = vec![v(Some(1), 1), v(Some(1), 2), v(Some(2), 1), v(Some(0), 1), v(Some(0), 2), v(None, 1)];
        sort_episodes(&mut eps);
        let next = |id: &str| next_episode(&eps, id).map(|n| n.id.as_str());
        assert_eq!(next("Some(1):2"), Some("Some(2):1"), "crosses seasons");
        assert_eq!(next("Some(1):1"), Some("Some(1):2"));
        assert_eq!(next("Some(2):1"), None, "finale doesn't roll into specials");
        assert_eq!(next("Some(0):1"), Some("Some(0):2"));
        assert_eq!(next("None:1"), None, "last video");
        assert_eq!(next("missing"), None);
        let start = |seen: &[&str]| start_episode(&eps, |v| seen.contains(&v.id.as_str())).map(|n| n.id.as_str());
        assert_eq!(start(&[]), Some("Some(1):1"), "first regular episode");
        assert_eq!(start(&["Some(1):1", "Some(1):2"]), Some("Some(2):1"), "after the last watched");
        assert_eq!(start(&["Some(2):1"]), Some("Some(1):1"), "finale watched: start over");
        assert_eq!(start(&["Some(0):1"]), Some("Some(1):1"), "a special does not start the regular season");
        assert_eq!(start(&["Some(1):1", "Some(0):1", "None:1"]), Some("Some(1):2"), "extras do not reset progress");
        assert_eq!(start_episode(&eps[3..], |v| v.id == "Some(0):1"), Some(&eps[4]), "no regular seasons");
    }

    #[test]
    fn episodes_ahead_are_the_next_aired_ones() {
        let v = |season, episode, released: Option<&str>| Video { id: format!("{season}:{episode}"), title: None, season: Some(season), episode: Some(episode), released: released.map(Into::into), thumbnail: None };
        let day = Some("2024-03-01T00:00:00.000Z");
        let mut eps = vec![v(0, 1, day), v(1, 1, day), v(1, 2, day), v(1, 3, day), v(2, 1, Some("2024-03-06")), v(2, 2, Some("2024-03-07")), v(2, 3, None), v(2, 4, Some("2024-02-30"))];
        sort_episodes(&mut eps);
        let ahead = |n, seen: &[&str], skip: &[&str]| episodes_ahead(&eps, n, "2024-03-06", |v| seen.contains(&v.id.as_str()), |v| skip.contains(&v.id.as_str())).iter().map(|v| v.id.clone()).collect::<Vec<_>>();
        assert_eq!(ahead(2, &[], &[]), ["1:1", "1:2"], "a new series starts at the first episode");
        assert_eq!(ahead(3, &["1:2"], &[]), ["1:3", "2:1"], "after the last watched one, over seasons, up to today");
        assert_eq!(ahead(2, &["1:1"], &["1:2"]), ["1:3", "2:1"], "a skipped one makes room");
        assert_eq!(ahead(5, &["1:1", "0:1"], &[]), ["1:2", "1:3", "2:1"], "a watched special changes nothing");
        assert!(ahead(5, &["2:1"], &[]).is_empty(), "caught up: it doesn't start over");
        let undated: Vec<Video> = (1..=3).map(|e| v(1, e, None)).collect();
        assert_eq!(episodes_ahead(&undated, 2, "2024-03-06", |_| false, |_| false).len(), 2, "an addon that gives no dates");
    }

}
