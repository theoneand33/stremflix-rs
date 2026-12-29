//! Local to a profile. Resume points and watched marks can come from elsewhere.
use crate::*;

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Totals {
    ms: u64,
    movies: usize,
    episodes: usize,
}

impl Totals {
    pub(crate) fn load(db: &Db) -> anyhow::Result<Self> {
        let mut totals = Self { ms: settings::WATCH_MS.get(db)?, ..Default::default() };
        for (key, counted) in settings::COUNTED_TITLE.all(db)? {
            if counted && let Some(count) = totals.count_for(&key) {
                *count += 1;
            }
        }
        Ok(totals)
    }

    fn count_for(&mut self, key: &str) -> Option<&mut usize> {
        match key::addon_item(key)?.0 {
            "movie" => Some(&mut self.movies),
            "series" => Some(&mut self.episodes),
            _ => None,
        }
    }
}

/// One player lifetime. A resume, stream replacement or profile switch starts without a baseline.
#[derive(Default)]
pub(crate) struct Clock {
    previous: Option<(Instant, f64)>,
    pending: Duration,
    completed: bool,
}

impl Clock {
    pub(crate) fn discontinuity(&mut self) {
        self.previous = None;
    }

    pub(crate) fn observe(&mut self, now: Instant, state: &player::State, enabled: bool, on_tv: bool) {
        if !enabled || (state.paused && !state.eof) || state.buffering || state.seeking || !state.pos.is_finite() {
            self.discontinuity();
            return;
        }
        // mpv and TVs can pause on the final frame. Consume that interval once,
        // without starting another one while the last frame stays on screen.
        let previous = self.previous;
        if state.eof {
            self.discontinuity();
        } else if previous.is_none_or(|(_, pos)| pos != state.pos) {
            // Keep the sample time until the device reports a new position.
            self.previous = Some((now, state.pos));
        }
        let Some((then, pos)) = previous else { return };
        let elapsed = now.duration_since(then);
        let advance = state.pos - pos;
        // A TV report can round the extrapolated position back to a whole second.
        // Accept that correction around normal playback. Explicit seeks reset the clock.
        let seconds = elapsed.as_secs_f64();
        let progressing = if on_tv {
            advance != 0.0 && (advance - seconds).abs() <= 1.0
        } else {
            advance > 0.0 && advance <= seconds * state.speed.max(1.0) + 1.0
        };
        if elapsed > Duration::from_secs(3) || !progressing {
            return;
        }
        self.pending += elapsed;
        self.completed |= !watched_at(pos, state.dur) && watched_at(state.pos, state.dur);
    }

    /// Flush alongside progress (once a second and when leaving the player).
    pub(crate) fn save(&mut self, db: &Db, totals: &mut Totals, key: &str) -> anyhow::Result<()> {
        let ms = self.pending.as_millis() as u64;
        if ms > 0 {
            let total = totals.ms.saturating_add(ms);
            settings::WATCH_MS.set(db, &total)?;
            totals.ms = total;
            self.pending -= Duration::from_millis(ms);
        }
        if self.completed {
            if let Some(count) = totals.count_for(key) && !settings::COUNTED_TITLE.get_at(db, key)? {
                settings::COUNTED_TITLE.set_at(db, key, &true)?;
                *count += 1;
            }
            self.completed = false;
        }
        Ok(())
    }
}

impl App {
    pub(crate) fn settings_statistics(&mut self, ui: &mut egui::Ui) {
        let mut enabled = self.switches.watch_stats;
        if switch_row(ui, tr("Track watch statistics"), &mut enabled).changed() {
            match settings::WATCH_STATS.set(&self.db, &enabled) {
                Ok(()) => {
                    self.switches.watch_stats = enabled;
                    if let Some(p) = &mut self.player {
                        p.watch_clock.discontinuity();
                    }
                }
                Err(e) => report(&mut self.error, format!("saving watch statistics preference: {e:#}")),
            }
        }
        caption(ui, tr("Saved only on this device for this profile. Turning tracking off keeps your totals."));
        ui.add_space(16.0);
        let totals = &self.watch_totals;
        for (label, value) in [
            (tr("Time spent watching"), fmt_time(totals.ms as f64 / 1000.0)),
            (tr("Movies watched"), totals.movies.to_string()),
            (tr("Episodes watched"), totals.episodes.to_string()),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(value).strong().size(20.0));
                });
            });
        }
        ui.add_space(8.0);
        caption(ui, tr("Each movie or episode counts once when playback crosses 90%. Rewatching adds time."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_elapsed_time_survives_a_resume_pause_seek_or_stall() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        let key = key::item("movie", "old");
        db.save_progress(&Progress { key: key.clone(), position: 800.0, duration: 1000.0,
            title: "Old".into(), source: String::new(), poster: None }).unwrap();
        db.set_watched_many(&[key::item("series", "a")], true).unwrap();
        let mut totals = Totals::load(&db).unwrap();
        assert_eq!(totals, Totals::default());

        let start = Instant::now();
        let mut clock = Clock::default();
        let mut state = player::State { dur: 1000.0, speed: 2.0, ..Default::default() };
        for (sec, pos, mode) in [
            (0, 800., "off"), (1, 802., "off"), (2, 804., "play"), (3, 806., "play"),
            (4, 806., "pause"), (40, 806., "play"), (41, 808., "play"),
            (42, 950., "seek"), (43, 950., "play"), (44, 500., "play"),
            (45, 955., "play"), (46, 955., "buffer"), (47, 957., "play"),
            (48, 957., "play"), (80, 959., "play"), (81, 961., "play"),
        ] {
            state.pos = pos;
            state.paused = mode == "pause";
            state.seeking = mode == "seek";
            state.buffering = mode == "buffer";
            clock.observe(start + Duration::from_secs(sec), &state, mode != "off", false);
            clock.save(&db, &mut totals, &key).unwrap();
        }
        assert_eq!(Totals::load(&db).unwrap(), Totals { ms: 3000, movies: 0, episodes: 0 });
    }

    #[test]
    fn tv_position_corrections_preserve_time_but_seeks_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        let mut totals = Totals::default();
        let mut clock = Clock::default();
        let start = Instant::now();
        // A correction, a repeated position and a backwards seek at half-second intervals.
        for (i, pos) in [10.55, 11.05, 11.0, 11.5, 11.5, 12.5, 4.0, 4.5].into_iter().enumerate() {
            let state = player::State { pos, dur: 100.0, ..Default::default() };
            clock.observe(start + Duration::from_millis(i as u64 * 500), &state, true, true);
        }
        clock.save(&db, &mut totals, &key::item("movie", "tv")).unwrap();
        assert_eq!(totals.ms, 3000);
    }

    #[test]
    fn replay_adds_time_once_per_interval_and_counts_each_title_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        let mut totals = Totals::default();
        for key in [key::item("movie", "a"), key::item("movie", "a"), key::item("series", "a:1:1"),
                    key::item("series", "a:1:2"), key::file("film.mp4"), key::item("anime", "b")] {
            let mut clock = Clock::default();
            let start = Instant::now();
            for i in 0..=2 {
                let state = player::State { pos: 89.75 + i as f64 * 0.25, dur: 100.0, ..Default::default() };
                clock.observe(start + Duration::from_millis(i * 250), &state, true, false);
            }
            clock.save(&db, &mut totals, &key).unwrap();
            clock.save(&db, &mut totals, &key).unwrap();
        }
        assert_eq!(totals, Totals { ms: 3000, movies: 1, episodes: 2 });
        assert_eq!(Totals::load(&db).unwrap(), totals);
        let export = db.export_json().unwrap();
        assert!(!export.contains(settings::WATCH_MS.key) && !export.contains(settings::COUNTED_TITLE.key));
    }
}
