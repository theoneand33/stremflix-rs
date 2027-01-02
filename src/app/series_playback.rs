//! The scope of manual choices is fixed when the video opens, even while browsing in another window.
use crate::{Origin, remember_track};
use anyhow::Result;
use stremflix_rs::{db::Db, key, lang, player::{SPEEDS, Track}, settings::{self, SeriesPlayback, SubtitleChoice, TrackChoice}};

#[derive(Default)]
pub(crate) struct PlaybackChoices {
    series: Option<String>,
    saved: SeriesPlayback,
    pending: bool,
    adding: Option<String>,
}

impl PlaybackChoices {
    pub(crate) fn load(db: &Db, enabled: bool, origin: Option<&Origin>) -> Self {
        let Some(o) = origin.filter(|o| enabled && o.episode.is_some() && !o.meta.id.is_empty()) else {
            return Self::default();
        };
        let series = key::item(&o.meta.kind, &o.meta.id);
        // A read error must not redirect future changes to the profile defaults.
        let saved = settings::SERIES_PLAYBACK.get_at(db, &series).unwrap_or_else(|e| {
            stremflix_rs::elog!("loading series preferences: {e:#}");
            SeriesPlayback::default()
        });
        let pending = saved.audio.is_some() || matches!(saved.subtitles, Some(SubtitleChoice::Track(_)));
        Self { series: Some(series), saved, pending, adding: None }
    }

    pub(crate) fn speed(&self, default: f64) -> f64 {
        self.saved.speed.filter(|s| SPEEDS.contains(s)).unwrap_or(default)
    }

    pub(crate) fn subs_off(&self, default: bool) -> bool {
        default || matches!(self.saved.subtitles, Some(SubtitleChoice::Off))
    }

    pub(crate) fn save_speed(&mut self, db: &Db, default: &mut f64, speed: f64) -> Result<()> {
        if let Some(series) = &self.series {
            self.saved.speed = Some(speed);
            settings::SERIES_PLAYBACK.set_at(db, series, &self.saved)
        } else {
            settings::DEFAULT_SPEED.set(db, &speed)?;
            *default = speed;
            Ok(())
        }
    }

    pub(crate) fn save_track(&mut self, db: &Db, langs: &mut [String; 2], kind: &str, track: Option<&Track>) -> Result<()> {
        let Some(series) = &self.series else {
            return remember_track(db, langs, kind, track.is_none(), track.and_then(|t| t.lang.as_deref()));
        };
        let choice = track.map(track_choice);
        if kind == "audio" {
            self.saved.audio = choice;
        } else {
            self.adding = None;
            self.saved.subtitles = Some(choice.map_or(SubtitleChoice::Off, SubtitleChoice::Track));
        }
        settings::SERIES_PLAYBACK.set_at(db, series, &self.saved)
    }

    /// The command reply and the updated track list can arrive in either order.
    pub(crate) fn expect_subtitle(&mut self, source: &str) {
        if self.series.is_some() {
            self.adding = Some(source.to_owned());
        }
    }

    /// `source_of` tells what a track was added as: an online one plays from a fetched file.
    pub(crate) fn observe_subtitle<'a>(&mut self, db: &Db, tracks: &'a [Track], source_of: impl Fn(&'a Track) -> Option<&'a str>) -> Result<()> {
        if let (Some(series), Some(source)) = (&self.series, self.adding.as_deref())
            && let Some(t) = tracks.iter().find(|t| t.kind == "sub" && t.selected && source_of(t) == Some(source))
        {
            self.adding = None;
            self.saved.subtitles = Some(SubtitleChoice::Track(track_choice(t)));
            settings::SERIES_PLAYBACK.set_at(db, series, &self.saved)?;
        }
        Ok(())
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    /// Wait for addon subtitles too. A missing match leaves mpv's usual choice in place.
    pub(crate) fn take_tracks(&mut self, tracks: &[Track]) -> [Option<i64>; 2] {
        if !std::mem::take(&mut self.pending) {
            return [None, None];
        }
        let audio = self.saved.audio.as_ref().and_then(|choice| find_track(tracks, "audio", choice));
        let sub = match &self.saved.subtitles {
            Some(SubtitleChoice::Track(choice)) if self.adding.is_none() => find_track(tracks, "sub", choice),
            _ => None,
        };
        [audio, sub]
    }
}

fn track_choice(t: &Track) -> TrackChoice {
    TrackChoice {
        lang: t.lang.clone().filter(|l| lang::same(l, l)),
        // External titles may contain file names or source URLs specific to this episode.
        title: t.title.clone().filter(|s| t.external.is_none() && !s.trim().is_empty()),
        forced: t.forced,
    }
}

fn find_track(tracks: &[Track], kind: &str, choice: &TrackChoice) -> Option<i64> {
    let variant = choice.lang.as_deref().and_then(lang::variant);
    tracks.iter().filter(|t| t.kind == kind && !t.secondary && t.forced == choice.forced).filter_map(|t| {
        let title = choice.title.as_ref().zip(t.title.as_ref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        // Language alone cannot distinguish the main soundtrack from commentary.
        if choice.title.is_some() && !title {
            return None;
        }
        let exact = match (&choice.lang, &t.lang) {
            (Some(a), Some(b)) if lang::same(a, b) => a.eq_ignore_ascii_case(b),
            (None, _) if title => false,
            _ => return None,
        };
        // A different episode may label the saved variant with another code (pt-BR and pob).
        let same_variant = variant.is_some() && t.lang.as_deref().and_then(lang::variant) == variant;
        Some(((exact, same_variant, t.selected), t.id))
    }).max_by_key(|(score, _)| *score).map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stremflix_rs::{addon::MetaPreview, player::parse_tracks};

    fn episode(series: &str, id: &str) -> Origin {
        Origin {
            meta: MetaPreview { kind: "series".into(), id: series.into(), ..Default::default() },
            episode: Some(serde_json::from_value(serde_json::json!({"id": id})).unwrap()),
            ..Default::default()
        }
    }

    #[test]
    fn choices_follow_the_parent_across_restarts_without_changing_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.db");
        let db = Db::open(&path).unwrap();
        let mut speed = 1.0;
        let mut langs = ["en".into(), "fr".into()];
        let mut first = PlaybackChoices::load(&db, true, Some(&episode("show:a", "opaque")));
        let tracks = parse_tracks(r#"[{"id":1,"type":"audio","lang":"jpn","title":"Main"},{"id":2,"type":"sub","lang":"eng"}]"#);
        first.save_track(&db, &mut langs, "audio", Some(&tracks[0])).unwrap();
        first.save_track(&db, &mut langs, "sub", Some(&tracks[1])).unwrap();
        first.save_speed(&db, &mut speed, 1.5).unwrap();
        assert_eq!(speed, 1.0);
        assert_eq!(langs, ["en", "fr"]);
        drop(db);

        let db = Db::open(&path).unwrap();
        assert_eq!(settings::DEFAULT_SPEED.get(&db).unwrap(), 1.0);
        assert_eq!(settings::SUB_OFF.get(&db).unwrap(), None);
        assert_eq!(settings::ALANG.get(&db).unwrap(), "");
        assert_eq!(settings::SLANG.get(&db).unwrap(), "");
        let next = episode("show:a", "unrelated-video-id");
        let tracks = parse_tracks(r#"[
            {"id":1,"type":"audio","lang":"en"},
            {"id":4,"type":"audio","lang":"ja","title":"Main"},
            {"id":5,"type":"audio","lang":"jpn","title":"Commentary"},
            {"id":2,"type":"sub","lang":"fr"},
            {"id":6,"type":"sub","lang":"en-US"},
            {"id":7,"type":"sub","lang":"eng","forced":true}
        ]"#);
        let mut choices = PlaybackChoices::load(&db, true, Some(&next));
        assert_eq!(choices.speed(speed), 1.5);
        let mut missing_main = PlaybackChoices::load(&db, true, Some(&next));
        assert_eq!(missing_main.take_tracks(&tracks[2..]), [None, Some(6)], "commentary is not the main track");
        assert_eq!(choices.take_tracks(&tracks), [Some(4), Some(6)]);
        assert_eq!(choices.take_tracks(&tracks), [None, None], "only apply once");
        let other = Db::open(&dir.path().join("two.db")).unwrap();
        let different = episode("show:b", "opaque");
        let movie = Origin { meta: next.meta.clone(), ..Default::default() };
        for (profile, enabled, origin) in [(&other, true, Some(&next)), (&db, true, Some(&different)), (&db, false, Some(&next)), (&db, true, Some(&movie)), (&db, true, None)] {
            let mut choices = PlaybackChoices::load(profile, enabled, origin);
            assert_eq!(choices.speed(speed), speed);
            assert_eq!(choices.take_tracks(&tracks), [None, None]);
        }
    }

    #[test]
    fn remembered_variants_outrank_the_next_episodes_default_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("profile.db")).unwrap();
        let mut first = PlaybackChoices::load(&db, true, Some(&episode("a", "1")));
        let tracks = parse_tracks(r#"[{"type":"audio","id":1,"lang":"en-GB"},{"type":"sub","id":2,"lang":"pt-BR"}]"#);
        let mut langs = Default::default();
        for track in &tracks {
            first.save_track(&db, &mut langs, &track.kind, Some(track)).unwrap();
        }
        let next = || PlaybackChoices::load(&db, true, Some(&episode("a", "2")));
        let tracks = parse_tracks(r#"[
            {"type":"audio","id":3,"lang":"en-US","selected":true},
            {"type":"sub","id":4,"lang":"pt-PT","selected":true},
            {"type":"audio","id":5,"lang":"eng_GB"},
            {"type":"sub","id":6,"lang":"pob"},
            {"type":"sub","id":7,"lang":"pt-BR"}
        ]"#);
        assert_eq!(next().take_tracks(&tracks[..4]), [Some(5), Some(6)]);
        assert_eq!(next().take_tracks(&tracks), [Some(5), Some(7)]);
        assert_eq!(next().take_tracks(&tracks[..2]), [Some(3), Some(4)]);
    }

    #[test]
    fn missing_tracks_fall_back_without_forgetting_and_off_is_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("profile.db")).unwrap();
        let origin = episode("a", "1");
        let load = || PlaybackChoices::load(&db, true, Some(&origin));
        let mut langs = Default::default();
        let tracks = parse_tracks(r#"[{"type":"sub","id":3,"title":"Signs"}]"#);
        load().save_track(&db, &mut langs, "sub", Some(&tracks[0])).unwrap();
        let missing = parse_tracks(r#"[{"type":"sub","id":3,"title":"Dialogue"}]"#);
        assert_eq!(load().take_tracks(&missing), [None, None]);
        let secondary = parse_tracks(r#"[{"type":"sub","id":4,"title":"Signs","main-selection":1,"selected":true}]"#);
        assert_eq!(load().take_tracks(&secondary), [None, None], "leave the second subtitle alone");
        assert_eq!(load().take_tracks(&tracks), [None, Some(3)]);
        load().save_track(&db, &mut langs, "sub", None).unwrap();
        assert!(load().subs_off(false));
        assert_eq!(load().take_tracks(&tracks), [None, None]);
        assert_eq!(settings::SUB_OFF.get(&db).unwrap(), None);
        load().save_track(&db, &mut langs, "sub", Some(&tracks[0])).unwrap();
        assert!(!load().subs_off(false));
    }

    #[test]
    fn added_subtitles_follow_language_without_reusing_episode_urls() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("profile.db")).unwrap();
        let origin = episode("a", "1");
        let load = || PlaybackChoices::load(&db, true, Some(&origin));
        let added = parse_tracks(r#"[{"id":2,"type":"sub","lang":"de","selected":true,"external-filename":"episode-one.srt","title":"episode-one.srt"}]"#);
        let mut choices = load();
        choices.expect_subtitle("episode-one.srt");
        let old = parse_tracks(r#"[{"id":1,"type":"sub","lang":"en","selected":true,"external-filename":"old.srt"}]"#);
        choices.observe_subtitle(&db, &old, |t| t.external.as_deref()).unwrap();
        assert!(!load().pending());
        choices.observe_subtitle(&db, &added, |t| t.external.as_deref()).unwrap();
        assert!(!db.setting(&settings::SERIES_PLAYBACK.key_at(&key::item("series", "a"))).unwrap().unwrap().contains("episode-one"));
        let tracks = parse_tracks(r#"[{"id":4,"type":"sub","lang":"deu"}]"#);
        assert_eq!(load().take_tracks(&tracks), [None, Some(4)]);
    }

    #[test]
    fn disabled_keeps_the_existing_global_behavior() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("profile.db")).unwrap();
        let mut choices = PlaybackChoices::load(&db, false, Some(&episode("show", "1")));
        let mut speed = 1.0;
        choices.save_speed(&db, &mut speed, 1.25).unwrap();
        choices.save_track(&db, &mut Default::default(), "sub", None).unwrap();
        assert_eq!(speed, 1.25);
        assert_eq!(settings::DEFAULT_SPEED.get(&db).unwrap(), speed);
        assert_eq!(settings::SUB_OFF.get(&db).unwrap(), Some(true));
        assert!(settings::SERIES_PLAYBACK.all(&db).unwrap().is_empty());
    }
}
