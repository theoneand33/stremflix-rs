//! Playback rules that do not touch the GUI: pausing on minimize, the sleep timer, autoplay, loops, media keys, the screen-sleep inhibit,
//! chapters, typed times, automatic skips, and what a track or delay choice saves.

use std::path::PathBuf;
use stremflix_rs::addon::{Skip, SkipKind};
use stremflix_rs::i18n::tr;
use stremflix_rs::player::{Delays, SPEEDS, Track, is_subtitle, prefer_lang};
use stremflix_rs::settings;
use stremflix_rs::db::{Db, Progress};
use stremflix_rs::shortcuts::Action;

pub(crate) const CONTROLS_SECONDS: f64 = 3.0;

/// The pointer may disappear before the controls, but never while a menu or slider needs it.
pub(crate) fn cursor_deadline(controls_until: f64, early: bool) -> f64 {
    if early { controls_until - CONTROLS_SECONDS + 1.0 } else { controls_until }
}

/// Our own pause from minimizing: `Sent` until mpv reports it, `Held` while it stays paused,
/// `Yielded` once the user or the sleep timer changes the pause while minimized (left alone until restore).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum AutoPause {
    Off,
    Sent,
    Held,
    Yielded,
}

/// Whether to pause (`Some(true)`) or resume (`Some(false)`) for a minimize change, and the new bookkeeping; only resumes what it paused.
pub(crate) fn pause_step(enabled: bool, away: bool, paused: bool, auto: AutoPause) -> (Option<bool>, AutoPause) {
    // A resume only counts as the user's once mpv has confirmed our pause.
    let auto = match auto {
        AutoPause::Sent if paused => AutoPause::Held,
        AutoPause::Held if !paused => AutoPause::Yielded,
        other => other,
    };
    match (enabled && away, auto) {
        (true, AutoPause::Off) if !paused => (Some(true), AutoPause::Sent),
        (true, _) => (None, auto),
        (false, AutoPause::Sent | AutoPause::Held) => (Some(false), AutoPause::Off),
        (false, _) => (None, AutoPause::Off),
    }
}

/// Preload the next episode in the last 2 min; the 60 s floor keeps a still-loading stream from triggering it.
pub(crate) fn preload_due(pos: f64, dur: f64) -> bool {
    dur > 60.0 && dur - pos <= 120.0
}

pub(crate) fn watched_at(pos: f64, dur: f64) -> bool {
    dur > 0.0 && pos >= dur * 0.9
}

/// mpv's `keep-open` pauses on the last frame at end of file. That frame can sit well before the declared
/// duration, so trust `eof`; the 90% floor keeps a stream that died mid-episode from skipping to the next one.
pub(crate) fn at_end(pos: f64, dur: f64, paused: bool, eof: bool) -> bool {
    paused && eof && watched_at(pos, dur)
}

/// Where a video starts: where the stream it replaces stopped, else its saved position unless that is the very start or end.
pub(crate) fn start_at(reached: Option<f64>, saved: Option<&Progress>, rewind: bool) -> f64 {
    let resumable = |p: &&Progress| p.position > 3.0 && (p.duration <= 0.0 || p.position < p.duration - 5.0);
    reached.or(saved.filter(resumable).map(|p| (p.position - if rewind { 5.0 } else { 0.0 }).max(0.0))).unwrap_or(0.0)
}

/// Sets loop point `i` (0 = A, 1 = B) to `t`, keeping A before B; true if the points were swapped.
pub(crate) fn set_ab(ab: &mut [Option<f64>; 2], i: usize, t: f64) -> bool {
    ab[i] = Some(t);
    let swap = matches!(*ab, [Some(a), Some(b)] if a > b);
    if swap {
        ab.swap(0, 1);
    }
    swap
}

/// mpv loops only with Repeat on or both A-B points set.
pub(crate) fn looping(repeat: bool, ab: [Option<f64>; 2]) -> bool {
    repeat || (ab[0].is_some() && ab[1].is_some())
}

/// `timer_paused` bookkeeping: confirmed once mpv reports paused, dropped when the user resumes.
pub(crate) fn timer_pause_step(state: Option<bool>, paused: bool) -> Option<bool> {
    match (state, paused) {
        (Some(false), true) => Some(true),
        (Some(true), false) => None,
        (s, _) => s,
    }
}

/// End-of-episode autoplay; never after the sleep timer's own pause or while our minimize pause holds.
pub(crate) fn autoplay_due(autoplay_next: bool, timer_paused: Option<bool>, auto: AutoPause, at_end: bool) -> bool {
    autoplay_next && timer_paused.is_none() && matches!(auto, AutoPause::Off | AutoPause::Yielded) && at_end
}

/// Fraction of the seek bar the cache covers, never behind the playhead.
pub(crate) fn buffered_frac(pos: f64, cached_to: f64, dur: f64) -> f32 {
    if dur > 0.0 { (cached_to.max(pos) / dur).clamp(0.0, 1.0) as f32 } else { 0.0 }
}

/// What an OS media control event does to the player.
#[derive(Debug, PartialEq)]
pub(crate) enum MediaAction {
    Cmd(&'static [&'static str]),
    /// Seconds, and whether relative.
    Seek(f64, bool),
    Next,
    Stop,
}

pub(crate) fn media_action(e: souvlaki::MediaControlEvent) -> Option<MediaAction> {
    use souvlaki::{MediaControlEvent as E, SeekDirection};
    let sign = |d| if d == SeekDirection::Forward { 1.0 } else { -1.0 };
    Some(match e {
        E::Play => MediaAction::Cmd(&["set", "pause", "no"]),
        E::Pause => MediaAction::Cmd(&["set", "pause", "yes"]),
        E::Toggle => MediaAction::Cmd(&["cycle", "pause"]),
        E::Next => MediaAction::Next,
        E::Stop => MediaAction::Stop,
        E::Seek(d) => MediaAction::Seek(10.0 * sign(d), true),
        E::SeekBy(d, by) => MediaAction::Seek(by.as_secs_f64() * sign(d), true),
        E::SetPosition(p) => MediaAction::Seek(p.0.as_secs_f64(), false),
        _ => return None,
    })
}

/// Inhibits screen dimming, blanking and idle sleep until dropped; `None` when no inhibit service is reachable.
pub(crate) fn keep_awake() -> Option<keepawake::KeepAwake> {
    // Linux: one missing service (ScreenSaver or logind) fails the combined request outright, so fall back to each alone.
    // catch_unwind: a failed attempt drops its half-built guard, whose unwrap can panic (see release_awake).
    [(true, true), (true, false), (false, true)].into_iter().find_map(|(display, idle)| {
        std::panic::catch_unwind(|| keepawake::Builder::default().display(display).idle(idle).reason("Video playback").app_name("Stremflix").app_reverse_domain("io.github.stremflix").create().ok()).ok().flatten()
    })
}

/// keepawake's Linux drop unwraps the D-Bus UnInhibit call, which fails if the screensaver service went away mid-playback.
pub(crate) fn release_awake(awake: Option<Option<keepawake::KeepAwake>>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(awake)));
}

/// Width of the volume slider from `left`: 150 px, less when the Audio button (244 px from the window's `right` edge) is closer.
pub(crate) fn volume_width(left: f32, right: f32) -> f32 {
    (right - 244.0 - 28.0 - 12.0 - left).clamp(24.0, 150.0)
}

/// A shortcut's key while it is held down, and the physical key it is on. Not only `InputState::key_down`: when Shift goes up
/// before `?`, the release comes as `/`, and egui keeps `?` down.
#[derive(Default)]
pub(crate) struct HeldKey(Option<(egui::Key, Option<egui::Key>)>);

impl HeldKey {
    /// Follow this frame's `events`; `starts` tells whether a press is the shortcut's,
    /// and `down` whether egui still has a key down: the release may have gone to another window. Returns the key if it was released.
    pub(crate) fn update(&mut self, events: &[egui::Event], starts: impl Fn(egui::Key, egui::Modifiers) -> bool, down: impl Fn(egui::Key) -> bool) -> Option<egui::Key> {
        let mut released = None;
        for e in events {
            let egui::Event::Key { key, physical_key, pressed, modifiers, .. } = e else { continue };
            match self.0 {
                None if *pressed && starts(*key, *modifiers) => self.0 = Some((*key, *physical_key)),
                Some((k, physical)) if !pressed && (k == *key || physical.is_some() && physical == *physical_key) => {
                    (self.0, released) = (None, Some(k));
                }
                _ => {}
            }
        }
        self.0 = self.0.filter(|(k, _)| down(*k));
        released
    }

    pub(crate) fn is_down(&self) -> bool {
        self.0.is_some()
    }
}

/// The seek shortcuts: direction, and whether it is the long one.
pub(crate) const SEEKS: [(Action, f64, bool); 4] = [(Action::SeekBack, -1.0, false), (Action::SeekBackLong, -1.0, true), (Action::SeekForward, 1.0, false), (Action::SeekForwardLong, 1.0, true)];

/// Whether Shift was down when `key` was pressed. Not `InputState::modifiers`: that is the state at the end of
/// the frame, so a quick Shift+arrow within one slow frame would lose its Shift.
pub(crate) fn shift_held(events: &[egui::Event], key: egui::Key) -> bool {
    events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && modifiers.shift))
}

/// `<data>/screenshots/<title>-<unix secs>.png`, with the title reduced to filename-safe characters.
pub(crate) fn screenshot_path(dir: &std::path::Path, title: &str, secs: u64) -> PathBuf {
    let t: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(60).collect();
    dir.join("screenshots").join(format!("{t}-{secs}.png"))
}

pub(crate) fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Turn wheel scroll (points) into whole volume steps, keeping the remainder; one wheel line is one step.
pub(crate) fn wheel_steps(acc: &mut f32, dy: f32, line: f32) -> i32 {
    if dy * *acc < 0.0 { *acc = 0.0; } // a direction change starts fresh
    *acc += dy;
    // egui spreads a notch over frames, and those parts can add up to just under a line.
    let n = (*acc / line + 0.01_f32.copysign(*acc)).trunc();
    *acc -= n * line;
    n as i32
}

/// Whole-number volume at a fraction of the width of a slider that ends at `max`.
pub(crate) fn volume_at(frac: f32, max: f64) -> f64 {
    (f64::from(frac.clamp(0.0, 1.0)) * max).round()
}

/// Hover time snapped to steps of 1/200 of the duration (at least 2 s), so small mouse moves reuse the last preview.
pub(crate) fn preview_time(t: f64, dur: f64) -> f64 {
    let step = (dur / 200.0).max(2.0);
    ((t / step).round() * step).clamp(0.0, dur.max(0.0))
}

/// Seconds playback keeps buffered ahead before a preview may take bandwidth to fetch a missing part.
const SPARE_BUFFER: f64 = 10.0;

/// Whether playback at `pos` can do without some bandwidth: `cached_to` is well ahead of it, or at the end.
pub(crate) fn can_spare(pos: f64, dur: f64, cached_to: f64, buffering: bool) -> bool {
    !buffering && dur > 0.0 && cached_to - pos >= SPARE_BUFFER.min(dur - pos - 1.0)
}

/// The offered speed above (`dir` > 0) or below `now`, or the last one there is. mpv reports 0 until a file plays.
pub(crate) fn next_speed(now: f64, dir: i32) -> f64 {
    let now = if now > 0.0 { now } else { 1.0 };
    let (first, last) = (SPEEDS[0], SPEEDS[SPEEDS.len() - 1]);
    if dir > 0 { SPEEDS.into_iter().find(|s| *s > now + 0.01).unwrap_or(last) } else { SPEEDS.into_iter().rev().find(|s| *s < now - 0.01).unwrap_or(first) }
}

/// The track after the selected one of `kind`; subtitles also go through off (`Some(None)`). `None` when there is nothing to change to.
pub(crate) fn next_track<'a>(tracks: &'a [Track], kind: &str) -> Option<Option<&'a Track>> {
    let of_kind: Vec<&Track> = tracks.iter().filter(|t| t.kind == kind && !t.secondary).collect();
    let next = of_kind.iter().position(|t| t.selected).map_or(0, |i| i + 1);
    match of_kind.get(next) {
        Some(t) => Some(Some(t)),
        None if of_kind.is_empty() => None,
        None if kind == "sub" => Some(None),
        None => (of_kind.len() > 1).then(|| Some(of_kind[0])),
    }
}

/// Remember a picked track for later videos: its language goes first in `langs` (audio, subtitles), and subtitles stay on or off.
pub(crate) fn remember_track(db: &Db, langs: &mut [String; 2], kind: &str, off: bool, lang: Option<&str>) -> anyhow::Result<()> {
    let sub = kind == "sub";
    if sub {
        settings::SUB_OFF.set(db, &Some(off))?;
    }
    // shortcut: name-only addon languages ("English") fail `valid_langs` and aren't remembered; map names to codes if users hit it.
    let (langs, setting) = if sub { (&mut langs[1], settings::SLANG) } else { (&mut langs[0], settings::ALANG) };
    if let Some(v) = lang.and_then(|l| prefer_lang(langs, l)) {
        setting.set(db, &v)?;
        *langs = v;
    }
    Ok(())
}

/// Keep the delays of the video with progress key `key`; none leaves no row.
pub(crate) fn save_delays(db: &Db, key: &str, d: &Delays) -> anyhow::Result<()> {
    if *d == Delays::default() { settings::DELAYS.clear_at(db, key) } else { settings::DELAYS.set_at(db, key, d) }
}

/// Seconds of a typed time: `1:23:45`, `23:45`, or plain seconds.
pub(crate) fn parse_time(s: &str) -> Option<f64> {
    let parts: Vec<u32> = s.trim().split(':').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    // Only the leading part may run over: 90:00 is an hour and a half.
    (parts.len() <= 3 && parts[1..].iter().all(|p| *p < 60)).then(|| parts.iter().fold(0.0, |t, p| t * 60.0 + f64::from(*p)))
}

/// Clock time (HH:MM) when `left` seconds of video are over at `speed` (0: not known yet).
pub(crate) fn ends_at(now: &jiff::ZonedDateTime, left: f64, speed: f64) -> String {
    let secs = left.max(0.0) / if speed > 0.0 { speed } else { 1.0 };
    let end = jiff::SignedDuration::try_from_secs_f64(secs).ok().and_then(|d| now.checked_add(d).ok());
    end.map(|t| t.strftime("%H:%M").to_string()).unwrap_or_default()
}

/// Where the next (`dir` > 0) or previous chapter button goes. Back first returns to the start of a chapter that has played a while.
pub(crate) fn chapter_target(chapters: &[(f64, String)], pos: f64, dir: i32) -> Option<f64> {
    // Seeks are rounded to tenths, so one to a chapter can land just before it.
    let slack = 0.5;
    if dir > 0 {
        return chapters.iter().map(|c| c.0).find(|t| *t > pos + slack);
    }
    let i = chapters.iter().rposition(|c| c.0 <= pos + slack)?;
    Some(chapters[if pos - chapters[i].0 > 3.0 { i } else { i.saturating_sub(1) }].0)
}

/// Whether the control row has room for two chapter buttons before the volume at slot `slots` (64 px each) in a window `width` wide.
pub(crate) fn chapter_room(slots: f32, width: f32) -> bool {
    let left = 48.0 + (slots + 2.0) * 64.0 + 36.0;
    left + 60.0 <= width - 244.0 - 28.0 - 12.0
}

/// The intro or recap to skip by itself at `pos`. Nothing inside one already skipped (`done`): whoever goes back into it
/// wants to see it. Two sources can give one intro with different times, so it is the position that counts, not the span.
/// One that lasts to the end of the video is left alone, or it would count as watched.
pub(crate) fn auto_skip(mut spans: impl Iterator<Item = Skip>, pos: f64, dur: f64, done: &[Skip]) -> Option<Skip> {
    let inside = |s: &Skip| s.start <= pos && pos < s.end;
    if done.iter().any(inside) {
        return None;
    }
    spans.find(|s| matches!(s.kind, SkipKind::Intro | SkipKind::Recap) && inside(s) && s.end < dur - 1.0)
}

/// A subtitle file's path as typed (or pasted with quotes), checked. Absolute: a relative one would depend on the working directory.
pub(crate) fn subtitle_path(typed: &str) -> Result<String, &'static str> {
    let p = typed.trim().trim_matches(['"', '\'']);
    let path = std::path::Path::new(p);
    match () {
        _ if !is_subtitle(path) => Err(tr("Choose an SRT, ASS, SSA, VTT or SUB file")),
        _ if !path.is_absolute() || !path.is_file() => Err(tr("No such file: use its full path")),
        _ => Ok(p.into()),
    }
}

/// The frame mpv wrote to `path`, which is removed.
pub(crate) fn read_frame(path: &std::path::Path) -> anyhow::Result<egui::ColorImage> {
    let bytes = std::fs::read(path)?;
    let _ = std::fs::remove_file(path);
    let img = image::load_from_memory(&bytes)?.into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_steps_through_the_offered_ones() {
        assert_eq!((next_speed(1.0, 1), next_speed(1.0, -1)), (1.25, 0.75));
        assert_eq!((next_speed(2.0, 1), next_speed(0.5, -1)), (2.0, 0.5));
        assert_eq!((next_speed(1.1, 1), next_speed(1.1, -1)), (1.25, 1.0), "from one set elsewhere");
        assert_eq!(next_speed(0.0, 1), 1.25, "not known yet");
    }

    #[test]
    fn track_cycling_goes_through_off_for_subtitles_only() {
        let t = |kind: &str, id, selected| Track { id, kind: kind.into(), label: String::new(), title: None, lang: None, selected, secondary: false, forced: false, external: None };
        let id = |r: Option<Option<&Track>>| r.map(|t| t.map(|t| t.id));
        let on = |sub: i64, audio: i64| [t("sub", 1, sub == 1), t("sub", 2, sub == 2), t("audio", 1, audio == 1), t("audio", 2, audio == 2)];
        assert_eq!(id(next_track(&on(0, 1), "sub")), Some(Some(1)));
        assert_eq!(id(next_track(&on(1, 1), "sub")), Some(Some(2)));
        assert_eq!(id(next_track(&on(2, 1), "sub")), Some(None));
        assert_eq!(id(next_track(&on(0, 1), "audio")), Some(Some(2)));
        assert_eq!(id(next_track(&on(0, 2), "audio")), Some(Some(1)));
        assert_eq!(id(next_track(&[t("audio", 1, true)], "audio")), None);
        assert_eq!(id(next_track(&[], "sub")), None);
    }

    #[test]
    fn a_picked_track_and_delays_are_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let mut langs = ["en".to_string(), String::new()];
        remember_track(&db, &mut langs, "audio", false, Some("ja")).unwrap();
        assert_eq!((settings::ALANG.get(&db).unwrap().as_str(), settings::SUB_OFF.get(&db).unwrap()), ("ja,en", None));
        remember_track(&db, &mut langs, "sub", false, Some("de")).unwrap();
        remember_track(&db, &mut langs, "sub", true, None).unwrap();
        assert_eq!(langs, ["ja,en", "de"], "off keeps the languages");
        assert_eq!(settings::SUB_OFF.get(&db).unwrap(), Some(true));
        let d = Delays { sub: 1.5, audio: 0.0 };
        save_delays(&db, "movie:a", &d).unwrap();
        assert_eq!(settings::DELAYS.all(&db).unwrap(), [("movie:a".to_string(), d)]);
        save_delays(&db, "movie:a", &Delays::default()).unwrap();
        assert!(settings::DELAYS.all(&db).unwrap().is_empty());
    }

    #[test]
    fn typed_times() {
        for (s, t) in [("90", 90.0), (" 1:30 ", 90.0), ("1:02:03", 3723.0), ("90:00", 5400.0), ("0", 0.0)] {
            assert_eq!(parse_time(s), Some(t), "{s}");
        }
        for bad in ["", ":", "1:", "1:75", "1:60:00", "1:2:3:4", "-5", "1.5", "abc"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_end_time_follows_the_speed() {
        let now: jiff::ZonedDateTime = "2026-01-01T23:30:00[UTC]".parse().unwrap();
        assert_eq!(ends_at(&now, 3600.0, 1.0), "00:30");
        assert_eq!(ends_at(&now, 3600.0, 2.0), "00:00");
        assert_eq!(ends_at(&now, 600.0, 0.0), "23:40", "speed not known yet");
        assert_eq!(ends_at(&now, f64::INFINITY, 1.0), "");
    }

    #[test]
    fn chapter_buttons_move_between_starts() {
        let ch: Vec<(f64, String)> = [0.0, 30.54, 120.0].map(|t| (t, String::new())).into();
        assert_eq!(chapter_target(&ch, 10.0, 1), Some(30.54));
        assert_eq!(chapter_target(&ch, 30.5, 1), Some(120.0), "a rounded seek landed just before the chapter");
        assert_eq!(chapter_target(&ch, 130.0, 1), None);
        assert_eq!(chapter_target(&ch, 60.0, -1), Some(30.54), "back to the start of this one");
        assert_eq!(chapter_target(&ch, 31.0, -1), Some(0.0), "just started: the one before");
        assert_eq!(chapter_target(&ch, 1.0, -1), Some(0.0));
        assert_eq!(chapter_target(&[], 1.0, -1), None);
        assert!(chapter_room(2.0, 1000.0) && !chapter_room(2.0, 560.0));
    }

    #[test]
    fn intros_and_recaps_skip_once() {
        let s = |kind, start, end| Skip { kind, start, end };
        let spans = [s(SkipKind::Recap, 0.0, 30.0), s(SkipKind::Intro, 30.0, 90.0), s(SkipKind::Credits, 900.0, 990.0)];
        let [recap, intro, _] = spans;
        let at = |pos, done: &[Skip]| auto_skip(spans.iter().copied(), pos, 1000.0, done).map(|s| s.end);
        assert_eq!((at(5.0, &[]), at(30.0, &[recap])), (Some(30.0), Some(90.0)));
        assert_eq!(at(40.0, &[recap, intro]), None, "gone back into it");
        let other = |pos, done: &[Skip]| auto_skip([intro, s(SkipKind::Intro, 32.0, 95.0)].into_iter(), pos, 1000.0, done).map(|s| s.end);
        assert_eq!(other(40.0, &[intro]), None, "nor by another source's times for it");
        assert_eq!(other(90.0, &[intro]), Some(95.0), "the rest of a longer one still goes");
        assert_eq!((at(100.0, &[]), at(950.0, &[])), (None, None), "credits keep their button");
        assert_eq!(auto_skip([s(SkipKind::Intro, 0.0, 1000.0)].into_iter(), 5.0, 1000.0, &[]), None, "the whole video");
    }

    #[test]
    fn typed_subtitle_paths_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b.srt");
        std::fs::write(&file, "").unwrap();
        let p = file.to_str().unwrap();
        assert_eq!(subtitle_path(&format!(" \"{p}\" ")).as_deref(), Ok(p));
        assert!(subtitle_path("a b.srt").is_err() && subtitle_path(&format!("{p}x")).is_err() && subtitle_path("").is_err());
        assert!(subtitle_path(dir.path().join("missing.srt").to_str().unwrap()).is_err());
    }

    #[test]
    fn a_copied_frame_is_read_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.png");
        image::RgbImage::from_pixel(3, 2, image::Rgb([10, 20, 30])).save(&path).unwrap();
        let img = read_frame(&path).unwrap();
        assert_eq!((img.resolution(), img.pixels()[5]), ([3, 2], egui::Color32::from_rgb(10, 20, 30)));
        assert!(!path.exists() && read_frame(&path).is_err());
    }

    #[test]
    fn a_replacement_starts_where_the_failed_stream_stopped() {
        let saved = |position| Progress { key: "movie:a".into(), title: "A".into(), source: String::new(), position, duration: 100.0, poster: None };
        assert_eq!(start_at(None, Some(&saved(50.0)), false), 50.0);
        assert_eq!(start_at(None, Some(&saved(2.0)), false), 0.0);
        assert_eq!(start_at(None, Some(&saved(97.0)), false), 0.0);
        assert_eq!(start_at(None, Some(&saved(50.0)), true), 45.0);
        assert_eq!(start_at(None, Some(&saved(4.0)), true), 0.0);
        assert_eq!(start_at(Some(60.0), Some(&saved(50.0)), true), 60.0);
        assert_eq!(start_at(None, None, false), 0.0);
        // Past 90% the title counts as watched and has no saved position any more.
        assert_eq!(start_at(Some(95.0), None, false), 95.0);
        assert_eq!(start_at(Some(60.0), Some(&saved(50.0)), false), 60.0);
    }
    use stremflix_rs::player::VOLUME_MAX;
    use std::time::Duration;

    #[test]
    fn end_of_file_and_loops() {
        assert!(at_end(99.5, 100.0, true, true) && at_end(95.0, 100.0, true, true), "last frame before the declared duration");
        assert!(!at_end(99.5, 100.0, false, true) && !at_end(99.5, 100.0, true, false), "user pause near the end");
        assert!(!at_end(50.0, 100.0, true, true) && !at_end(0.0, 0.0, true, true), "stream died early, no duration");
        let mut ab = [None; 2];
        assert!(!set_ab(&mut ab, 1, 10.0) && ab == [None, Some(10.0)]);
        assert!(set_ab(&mut ab, 0, 20.0) && ab == [Some(10.0), Some(20.0)], "A after B swaps");
        assert!(!looping(false, [None, Some(1.0)]) && looping(false, ab) && looping(true, [None; 2]));
    }

    #[test]
    fn cursor_timeout_leaves_controls_visible() {
        let until = 10.0 + CONTROLS_SECONDS;
        assert_eq!(cursor_deadline(until, false), 13.0);
        assert_eq!(cursor_deadline(until, true), 11.0);
    }

    #[test]
    fn pause_on_minimize_only_resumes_own_pause() {
        use AutoPause::*;
        assert_eq!(pause_step(true, true, false, Off), (Some(true), Sent));
        assert_eq!(pause_step(true, true, true, Off), (None, Off)); // user paused: leave alone
        assert_eq!(pause_step(true, false, true, Held), (Some(false), Off));
        assert_eq!(pause_step(false, true, false, Off), (None, Off));
        assert_eq!(pause_step(false, true, true, Held), (Some(false), Off)); // setting turned off
        assert_eq!(pause_step(true, true, true, Held), (None, Held)); // our pause, still minimized: hold
    }

    #[test]
    fn sleep_timer_pause_survives_minimize() {
        use AutoPause::*;
        // The sleep timer paused while minimized: no re-pause, and restore does not resume it.
        assert_eq!(pause_step(true, true, true, Yielded), (None, Yielded));
        assert_eq!(pause_step(true, false, true, Yielded), (None, Off));
        assert_eq!(pause_step(true, false, true, Sent), (Some(false), Off), "our own pause still resumes");
    }

    #[test]
    fn user_pause_while_minimized_is_kept() {
        // Auto-pause, media-key Play, then Pause again, all while minimized: the user's state wins until restore.
        let mut auto = AutoPause::Off;
        let mut step = |paused, away| {
            let (pause, next) = pause_step(true, away, paused, auto);
            auto = next;
            pause
        };
        assert_eq!(step(false, true), Some(true)); // auto-pause sent
        assert_eq!(step(false, true), None); // mpv not paused yet: still ours
        assert_eq!(step(true, true), None); // mpv confirms the pause
        assert_eq!(step(false, true), None); // user Play: not re-paused
        assert_eq!(step(true, true), None); // user Pause: kept
        assert_eq!(step(true, false), None); // restore: user's pause stays
        assert_eq!(auto, AutoPause::Off);
    }

    #[test]
    fn volume_at_spans_the_whole_range() {
        assert_eq!(volume_at(0.0, VOLUME_MAX), 0.0);
        assert_eq!(volume_at(0.5, VOLUME_MAX), 65.0);
        assert_eq!(volume_at(1.0, VOLUME_MAX), VOLUME_MAX);
        // Dragging past either end of the slider.
        assert_eq!(volume_at(-0.2, VOLUME_MAX), 0.0);
        assert_eq!(volume_at(1.2, VOLUME_MAX), VOLUME_MAX);
    }

    #[test]
    fn wheel_accumulates_to_steps() {
        let mut acc = 0.0;
        // egui's native line_scroll_speed: one real notch is 40 pt.
        assert_eq!(wheel_steps(&mut acc, 40.0, 40.0), 1);
        assert_eq!((0..5).map(|_| wheel_steps(&mut acc, 40.0, 40.0)).sum::<i32>(), 5);
        assert_eq!(wheel_steps(&mut acc, -80.0, 40.0), -2);
        assert_eq!((0..4).map(|_| wheel_steps(&mut acc, 10.0, 40.0)).sum::<i32>(), 1);
        assert_eq!(wheel_steps(&mut acc, 0.0, 40.0), 0);
        // A +30 leftover must not cancel a fresh -40 notch.
        acc = 30.0;
        assert_eq!(wheel_steps(&mut acc, -40.0, 40.0), -1);
    }

    #[test]
    fn buffered_frac_clamps() {
        assert_eq!(buffered_frac(10.0, 50.0, 100.0), 0.5);
        assert_eq!(buffered_frac(10.0, 0.0, 100.0), 0.1);
        assert_eq!(buffered_frac(10.0, 500.0, 100.0), 1.0);
        assert_eq!(buffered_frac(10.0, 50.0, 0.0), 0.0);
    }

    #[test]
    fn media_events_map_to_player_actions() {
        use souvlaki::{MediaControlEvent as E, MediaPosition, SeekDirection::*};
        let s = Duration::from_secs;
        assert_eq!(media_action(E::Toggle), Some(MediaAction::Cmd(&["cycle", "pause"])));
        assert_eq!(media_action(E::Play), Some(MediaAction::Cmd(&["set", "pause", "no"])));
        assert_eq!(media_action(E::Pause), Some(MediaAction::Cmd(&["set", "pause", "yes"])));
        assert_eq!(media_action(E::Next), Some(MediaAction::Next));
        assert_eq!(media_action(E::Stop), Some(MediaAction::Stop));
        assert_eq!(media_action(E::Seek(Backward)), Some(MediaAction::Seek(-10.0, true)));
        assert_eq!(media_action(E::SeekBy(Forward, s(30))), Some(MediaAction::Seek(30.0, true)));
        assert_eq!(media_action(E::SetPosition(MediaPosition(s(95)))), Some(MediaAction::Seek(95.0, false)));
        assert_eq!(media_action(E::Previous), None);
        assert_eq!(media_action(E::Quit), None);
    }

    #[test]
    fn volume_slider_stops_short_of_the_audio_button() {
        assert_eq!(volume_width(148.0, 1000.0), 150.0);
        // 560 px, the smallest window, with a Next button before the speaker.
        let left = 48.0 + 2.0 * 64.0 + 36.0;
        assert!((24.0..150.0).contains(&volume_width(left, 560.0)) && left + volume_width(left, 560.0) < 560.0 - 244.0 - 28.0);
    }

    #[test]
    fn a_smoothed_wheel_notch_is_one_step() {
        // One notch as egui 0.37 delivered it, at 40 points a line: the sum rounds to just under 40.
        for sign in [1.0, -1.0] {
            let mut acc = 0.0;
            let mut notch = |parts: &[f32]| parts.iter().map(|d| wheel_steps(&mut acc, d * sign, 40.0)).sum::<i32>();
            assert_eq!(notch(&[25.0, 10.0, 4.9999]), sign as i32);
            assert_eq!(notch(&[25.0, 10.0, 4.9999]), sign as i32, "nothing carries over");
            assert_eq!(notch(&[20.0]), 0, "half a line is not a step");
        }
    }

    #[test]
    fn shift_is_read_from_the_key_press() {
        use egui::{Event, Key, Modifiers};
        let press = |key, pressed, modifiers| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        // Shift+Right pressed and let go within one frame.
        let quick = [press(Key::ArrowRight, true, Modifiers::SHIFT), press(Key::ArrowRight, false, Modifiers::NONE)];
        assert!(shift_held(&quick, Key::ArrowRight));
        assert!(!shift_held(&quick, Key::ArrowLeft));
        assert!(!shift_held(&[press(Key::ArrowRight, true, Modifiers::NONE), press(Key::ArrowRight, false, Modifiers::SHIFT)], Key::ArrowRight));
    }

    #[test]
    fn screenshot_path_is_filename_safe() {
        let p = screenshot_path(std::path::Path::new("/d"), "A/B: c", 7);
        assert_eq!(p, std::path::Path::new("/d/screenshots/A_B__c-7.png"));
    }

    #[test]
    fn previews_fetch_only_with_buffer_to_spare() {
        assert!(can_spare(100.0, 1000.0, 110.0, false));
        assert!(!can_spare(100.0, 1000.0, 109.0, false), "under 10 s ahead");
        assert!(!can_spare(100.0, 1000.0, 200.0, true), "stalled");
        assert!(can_spare(995.0, 1000.0, 999.5, false), "buffered to the end");
        assert!(!can_spare(980.0, 1000.0, 985.0, false));
        assert!(!can_spare(0.0, 0.0, 0.0, false), "not loaded yet");
    }

    #[test]
    fn preview_time_snaps_to_steps() {
        assert_eq!(preview_time(61.0, 100.0), 62.0);
        assert_eq!(preview_time(1001.0, 2000.0), 1000.0);
        assert_eq!(preview_time(1999.0, 2000.0), 2000.0);
        assert_eq!(preview_time(-5.0, 100.0), 0.0);
    }

    #[test]
    fn a_held_key_ends_with_its_physical_key() {
        use egui::{Event, Key, Modifiers};
        let event = |key, physical, pressed, modifiers| Event::Key { key, physical_key: Some(physical), pressed, repeat: false, modifiers };
        let starts = |key, _| key == Key::Questionmark;
        let mut held = HeldKey::default();
        assert_eq!(held.update(&[event(Key::Questionmark, Key::Slash, true, Modifiers::SHIFT)], starts, |_| true), None);
        assert!(held.is_down());
        assert_eq!(held.update(&[event(Key::K, Key::K, true, Modifiers::NONE), event(Key::K, Key::K, false, Modifiers::NONE)], starts, |_| true), None);
        assert!(held.is_down(), "another key changes nothing");
        // Shift went up first.
        assert_eq!(held.update(&[event(Key::Slash, Key::Slash, false, Modifiers::NONE)], starts, |_| true), Some(Key::Questionmark));
        assert!(!held.is_down());
        // Released where the player didn't see it, as in the mini player.
        held.update(&[event(Key::Questionmark, Key::Slash, true, Modifiers::SHIFT)], starts, |_| true);
        assert!(held.is_down());
        assert_eq!(held.update(&[], starts, |_| false), None);
        assert!(!held.is_down());
        // Pressed as another shortcut, its release is not ours.
        assert_eq!(held.update(&[event(Key::Slash, Key::Slash, true, Modifiers::NONE), event(Key::Slash, Key::Slash, false, Modifiers::NONE)], starts, |_| true), None);
    }
}
