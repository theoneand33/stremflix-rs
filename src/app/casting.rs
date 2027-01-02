//! Casting from the player page: the page turns into the TV's remote. mpv gives up the file meanwhile, and the TV's
//! position, pause and end go into the player's state, so progress, autoplay, skip buttons and media keys work the same.

use crate::*;
use stremflix_rs::cast::{self, Control, Item, Phase, Session, Subtitle};

/// Longest wait for the TV to be told to stop when the app quits.
const ON_EXIT: Duration = Duration::from_secs(2);

/// TVs found by the last search, and the one being cast to.
#[derive(Default)]
pub(crate) struct Casting {
    pub(crate) devices: Vec<cast::Device>,
    pub(crate) searching: bool,
    /// Outlives a player: the next episode goes to the same TV.
    pub(crate) session: Option<Session>,
}

impl Casting {
    /// The row's text, with the address when another device has the same name.
    pub(crate) fn label(&self, d: &cast::Device) -> String {
        let twin = self.devices.iter().any(|x| x.label() == d.label() && x.addr.ip() != d.addr.ip());
        if twin { format!("{} ({})", d.label(), d.addr.ip()) } else { d.label() }
    }

    /// Later finds go last, so rows don't move under the pointer. A device can answer more than once.
    pub(crate) fn found(&mut self, d: cast::Device) {
        // Devices make up their own ids, so one at another address is another row: a device posing as a TV must not replace it.
        match self.devices.iter_mut().find(|x| x.id == d.id && x.addr.ip() == d.addr.ip()) {
            Some(x) => *x = d,
            None => self.devices.push(d),
        }
    }
}

/// What an mpv command asks of a TV; `None` for what TVs have no equivalent of (speed, frame steps, picture).
fn tv_control(args: &[&str], st: &player::State) -> Option<Control> {
    Some(match args {
        ["cycle", "pause"] => if st.paused { Control::Play } else { Control::Pause },
        ["set", "pause", v] => if *v == "yes" { Control::Pause } else { Control::Play },
        ["cycle", "mute"] => Control::Mute(!st.muted),
        ["set", "mute", v] => Control::Mute(*v == "yes"),
        ["set", "volume", v] => Control::Volume((v.parse::<f64>().ok()? / TV_VOLUME_MAX).clamp(0.0, 1.0)),
        _ => return None,
    })
}

/// Full volume of a TV on the player's scale; mpv alone can amplify beyond the original.
pub(crate) const TV_VOLUME_MAX: f64 = 100.0;

/// Puts what the TV reports into the player's state.
fn overlay(s: &mut player::State, tv: &cast::Status) {
    s.pos = tv.pos;
    if tv.dur > 0.0 {
        s.dur = tv.dur;
    }
    s.buffering = tv.phase == Phase::Buffering;
    // Like mpv at the end of a file: paused on the last frame.
    s.eof = tv.phase == Phase::Finished;
    s.paused = tv.paused;
    s.muted = tv.muted;
}

impl Playing {
    /// Runs an mpv command, or its equivalent on the TV while that plays.
    pub(crate) fn command(&mut self, tv: Option<&Session>, args: &[&str]) -> anyhow::Result<()> {
        match tv {
            // mpv stays paused until it hands the file over; the TV gets this then.
            Some(_) if !self.on_tv && args.contains(&"pause") => {
                self.tv_paused = tv_control(args, &self.player.state) == Some(Control::Pause);
                self.player.state.paused = self.tv_paused;
                Ok(())
            }
            Some(tv) if self.on_tv => {
                // A step from a volume the TV hasn't told yet could be a loud one.
                if let Some(c) = tv_control(args, &self.player.state).filter(|c| !matches!(c, Control::Volume(_)) || tv.status().volume.is_some()) {
                    tv.send(c);
                }
                Ok(())
            }
            _ => self.player.command(args),
        }
    }

    /// Seeks to `to` seconds, or by `to` if `relative`.
    pub(crate) fn seek(&mut self, tv: Option<&Session>, to: f64, relative: bool) -> anyhow::Result<()> {
        let from = self.player.state.pos;
        if let Some(tv) = tv.filter(|_| self.on_tv) {
            let dest = if relative { from + to } else { to }.max(0.0);
            let st = &mut self.player.state;
            st.pos = if st.dur > 0.0 { dest.min(st.dur) } else { dest };
            tv.send(Control::Seek(st.pos));
        } else {
            self.player.seek(to, relative)?;
        }
        self.watch_clock.discontinuity();
        self.undo_seek = Some(from);
        Ok(())
    }

    /// Whether the end of the file is not the end: only mpv loops, a TV plays it once.
    pub(crate) fn looping(&self) -> bool {
        !self.on_tv && looping(self.repeat, self.ab)
    }

    /// The open file as the TV should play it, and what the viewer should know about it.
    fn tv_item(&self) -> Result<(Item, Option<&'static str>), &'static str> {
        let st = &self.player.state;
        let mut item = Item::new(&self.url, &st.format, self.headers.clone(), &self.title)?;
        item.dur = st.dur;
        item.start = self.player.position().map_or(self.pos, |(pos, _)| pos);
        let sub = st.tracks.iter().find(|t| t.kind == "sub" && t.selected).filter(|_| !self.player.subs_hidden());
        item.subtitle = sub.and_then(|t| Some(Subtitle { source: t.external.clone()?, lang: t.lang.clone().unwrap_or_default(), delay: self.delays.sub }));
        let inside = sub.is_some() && item.subtitle.is_none();
        Ok((item, inside.then_some(tr("Subtitles inside the video file aren't sent to the TV"))))
    }
}

impl App {
    /// Look for TVs for a few seconds; they arrive as [`Msg::Tv`].
    pub(crate) fn find_tvs(&mut self, ctx: &egui::Context) {
        if std::mem::replace(&mut self.cast.searching, true) {
            return;
        }
        self.cast.devices.clear();
        let (tx, wake) = (self.tx.clone(), ctx.clone());
        self.spawn(ctx, async move {
            cast::discover(move |d| {
                let _ = tx.send(Msg::Tv(d));
                wake_main(&wake);
            })
            .await;
            Ok(Msg::TvSearched)
        });
    }

    /// Play on `device` from here on, instead of in the window or on another TV.
    pub(crate) fn cast_to(&mut self, ctx: &egui::Context, device: cast::Device) {
        if let Some(p) = self.player.as_ref().filter(|p| p.player.ready() || p.on_tv)
            && let Err(e) = p.tv_item()
        {
            return report(&mut self.error, e);
        }
        // From one TV to another, paused stays paused.
        let paused = self.player.as_ref().is_some_and(|p| p.on_tv && p.player.state.paused);
        self.stop_casting();
        // No sound from here until the TV has it, however long it takes to open.
        if let Some(p) = &mut self.player {
            p.tv_paused = paused;
            if let Err(e) = p.player.command(&["set", "pause", "yes"]) {
                report(&mut self.error, e);
            }
        }
        let wake = self.waker.callback(ctx);
        let _rt = self.rt.enter();
        self.cast.session = Some(Session::start(device, wake));
    }

    /// Stop the TV and go back to the window, paused where the TV was.
    pub(crate) fn stop_casting(&mut self) {
        let Some(tv) = self.cast.session.take() else { return };
        self.rt.spawn(tv.stop());
        let Some(p) = &mut self.player else { return };
        if !std::mem::take(&mut p.on_tv) {
            // It was still opening, paused for the TV.
            (p.tv_paused, p.player.state.paused) = (false, true);
        } else {
            p.volume = self.volume;
            let pos = p.player.state.pos;
            if let Err(e) = p.player.resume(pos) {
                report(&mut self.error, e);
            }
            // The surface still holds the frame from before casting.
            if let Some(v) = &mut self.video {
                v.invalidate();
            }
        }
    }

    /// The session and the player's window are kept from one episode to the next. Without a player they have nothing
    /// to play and no controls, so every way of not getting to the next episode ends them.
    pub(crate) fn end_handover(&mut self) {
        self.handover = None;
        if self.player.is_none() {
            self.stop_casting();
        }
    }

    /// The main window's page failed or was left: that ends a handover through it, not one the user browses beside.
    pub(crate) fn end_page_handover(&mut self) {
        // Nor one whose own lookup still runs: what failed is something asked before it.
        if self.handover.as_ref().is_none_or(|h| h.on_page && h.lookup != Some(self.nav)) {
            self.end_handover();
        }
    }

    /// [`end_page_handover`](Self::end_page_handover) when nothing plays instead: the torrent kept for what was next stops too.
    pub(crate) fn drop_page_handover(&mut self) {
        let waiting = self.handover.is_some();
        self.end_page_handover();
        if waiting {
            self.release_unused();
        }
    }

    /// Stop the TV before the process, and with it the file server, goes away.
    pub(crate) fn stop_casting_on_exit(rt: &tokio::runtime::Runtime, tv: Session) {
        let _ = rt.block_on(async { tokio::time::timeout(ON_EXIT, tv.stop()).await });
    }

    /// Give the open file to the TV once mpv knows what it is, and take over what the TV reports.
    pub(crate) fn poll_tv(&mut self) {
        let (Some(p), Some(tv)) = (&mut self.player, &self.cast.session) else { return };
        if !p.on_tv && p.player.ready() {
            match p.tv_item() {
                Ok((item, note)) => {
                    if let Err(e) = p.player.suspend() {
                        report(&mut self.error, e);
                    }
                    (p.on_tv, p.tv_note) = (true, note);
                    tv.load(item);
                    if std::mem::take(&mut p.tv_paused) {
                        tv.send(Control::Pause);
                    }
                }
                Err(e) => {
                    report(&mut self.error, e);
                    return self.stop_casting();
                }
            }
        }
        if let Some(w) = tv.take_warning() {
            report(&mut self.error, w);
        }
        let status = tv.status();
        if p.on_tv {
            overlay(&mut p.player.state, &status);
            p.volume = status.volume.map_or(self.volume, |v| (v * TV_VOLUME_MAX).round());
        } else {
            // Not mpv's, which is always paused here: what the TV will do, and what the next press toggles.
            p.player.state.paused = p.tv_paused;
        }
        if let Phase::Closed(why) = status.phase {
            match why {
                Some(e) => report(&mut self.error, e),
                None => self.notice = Some(trf!("{tv} stopped playing", tv = tv.device.name)),
            }
            self.stop_casting();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_for_the_tv() {
        let st = player::State { paused: true, ..Default::default() };
        assert_eq!(tv_control(&["cycle", "pause"], &st), Some(Control::Play));
        assert_eq!(tv_control(&["cycle", "pause"], &Default::default()), Some(Control::Pause));
        assert_eq!(tv_control(&["set", "pause", "yes"], &st), Some(Control::Pause));
        assert_eq!(tv_control(&["cycle", "mute"], &st), Some(Control::Mute(true)));
        assert_eq!(tv_control(&["set", "volume", "50"], &st), Some(Control::Volume(0.5)));
        assert_eq!(tv_control(&["set", "volume", "130"], &st), Some(Control::Volume(1.0)));
        assert_eq!(tv_control(&["multiply", "speed", "2"], &st), None);
        assert_eq!(tv_control(&["frame-step"], &st), None);
    }

    #[test]
    fn a_finished_tv_counts_as_the_end_of_the_file() {
        let tv = |phase, pos| cast::Status { paused: matches!(phase, Phase::Paused | Phase::Finished), phase, pos, dur: 100.0, volume: None, muted: false };
        let mut st = player::State::default();
        overlay(&mut st, &tv(Phase::Finished, 100.0));
        assert!(at_end(st.pos, st.dur, st.paused, st.eof), "autoplays the next episode");
        overlay(&mut st, &tv(Phase::Paused, 99.0));
        assert!(!at_end(st.pos, st.dur, st.paused, st.eof), "paused by the viewer near the end");
        overlay(&mut st, &cast::Status { dur: 0.0, ..tv(Phase::Buffering, 5.0) });
        assert!(st.buffering && !st.paused && st.dur == 100.0, "keeps the length mpv knew");
    }

    #[test]
    fn a_tv_finishing_between_updates_counts_the_last_interval_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        let mut totals = app::watch_stats::Totals::default();
        let mut clock = app::watch_stats::Clock::default();
        let key = key::item("series", "show:1:1");
        let mut st = player::State::default();
        let start = Instant::now();
        for (sec, phase, pos) in [(0, Phase::Playing, 8.0), (2, Phase::Finished, 10.0), (3, Phase::Finished, 10.0)] {
            overlay(&mut st, &cast::Status { paused: phase == Phase::Finished, phase, pos, dur: 10.0, volume: None, muted: false });
            clock.observe(start + Duration::from_secs(sec), &st, true, true);
        }
        clock.save(&db, &mut totals, &key).unwrap();
        assert_eq!(settings::WATCH_MS.get(&db).unwrap(), 2000);
        assert!(settings::COUNTED_TITLE.get_at(&db, &key).unwrap());
    }

    #[test]
    fn devices_are_listed_once_in_place() {
        let d = |id: &str, name: &str, port| cast::Device { id: id.into(), name: name.into(), addr: ([10, 0, 0, 1], port).into(), kind: cast::Kind::Chromecast };
        let mut c = Casting::default();
        for x in [d("b", "Kitchen", 1), d("a", "bedroom", 1), d("b", "Kitchen", 2)] {
            c.found(x);
        }
        assert_eq!(c.devices, [d("b", "Kitchen", 2), d("a", "bedroom", 1)]);
        assert_eq!(c.label(&c.devices[0]), "Kitchen · Chromecast");
        let fake = cast::Device { addr: ([10, 0, 0, 66], 2).into(), ..d("b", "Kitchen", 2) };
        c.found(fake.clone());
        assert_eq!(c.devices[0], d("b", "Kitchen", 2), "a device with the id of another doesn't replace it");
        assert_eq!((c.label(&c.devices[0]), c.label(&fake)), ("Kitchen · Chromecast (10.0.0.1)".into(), "Kitchen · Chromecast (10.0.0.66)".into()));
    }
}
