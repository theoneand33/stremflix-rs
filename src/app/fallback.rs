//! Trying another stream when one fails: a card over the page offers it, or a setting does it at once.
//! What was tried travels with the [`Request`] and the player it opens, so no stream is tried twice and the chain ends.

use crate::*;
use stremflix_rs::cast;

/// What was tried for one playback before the current stream. Playing a stream any other way starts a new one.
#[derive(Clone, Default)]
pub(crate) struct Attempt {
    /// Sources that failed, the first being what the viewer started.
    pub(crate) failed: Vec<String>,
    /// Binge group of that first one.
    group: Option<String>,
    /// Seconds played before the failure; `None` starts at the saved position.
    pub(crate) reached: Option<f64>,
    /// Length of the title as the failed stream had it, 0 if unknown: near the end it still counts as watched.
    pub(crate) duration: f64,
    /// Intros and recaps already skipped by themselves: whoever went back into one stays there.
    pub(crate) skipped: Vec<Skip>,
}

/// A failed stream, shown until the viewer decides.
pub(crate) struct Failed {
    request: Request,
    error: String,
    /// Another stream can be tried, as far as is known: the list may still have to be fetched.
    more: bool,
    /// The TV it was meant for. Its session ended with the player.
    tv: Option<cast::Device>,
}

/// Addons can offer other streams for `key`: not for trailers, local files (also downloaded titles) and pasted magnets.
fn has_alternatives(key: &str, source: &str) -> bool {
    key::addon_item(key).is_some() && (source.starts_with("http") || parse_magnet_hash(source).is_some())
}

impl App {
    /// The player can't play its stream.
    pub(crate) fn player_failed(&mut self, ctx: &egui::Context, error: String) {
        let on_page = !self.detached(ctx);
        let Some(p) = &mut self.player else { return };
        if !has_alternatives(&p.key, &p.source) {
            report(&mut self.error, error);
            self.show_main_for_player(ctx);
            return self.stop_player();
        }
        if let Some((pos, dur)) = p.player.position() {
            (p.pos, p.dur) = (pos, dur);
        }
        let attempt = Attempt { reached: Some(p.pos), duration: p.dur, skipped: p.auto_skipped.clone(), ..p.attempt.clone() };
        let mut r = Request { key: p.key.clone(), title: p.title.clone(), source: p.source.clone(), subs: vec![], sleep: self.sleep, origin: p.origin.clone(), nav: None, attempt };
        // Like on the way to the next episode, the TV and the player's window wait for what plays next.
        self.handover = Some(Handover { key: r.key.clone(), on_page, sleep: r.sleep, lookup: None });
        self.end_playback();
        r.nav = on_page.then(|| self.begin_nav());
        self.stream_failed(ctx, r, error);
    }

    /// `r` failed before it reached the player (a dead torrent).
    pub(crate) fn play_failed(&mut self, ctx: &egui::Context, r: Request, error: String) {
        if self.wanted(&r) && has_alternatives(&r.key, &r.source) {
            return self.stream_failed(ctx, r, error);
        }
        let retry = !r.attempt.failed.is_empty();
        self.handle(ctx, match r.nav {
            Some(nav) => Msg::OpenFailed(nav, error),
            None => Msg::NextFailed(r.key, error),
        });
        // The viewer moved on: the torrent of the stream before this one ran on for it.
        if retry {
            self.release_unused();
        }
    }

    fn stream_failed(&mut self, ctx: &egui::Context, mut r: Request, error: String) {
        stremflix_rs::elog!("error: {error}");
        r.attempt.failed.push(r.source.clone());
        if self.auto_next_stream {
            return self.next_stream(ctx, r, error);
        }
        let found = r.origin.as_ref().and_then(|o| o.found.as_ref());
        let more = found.is_none_or(|f| untried_stream(&f.0, None, &r.attempt.failed).is_some());
        self.offer(ctx, r, error, more);
    }

    /// Play the next stream after those that failed, fetching the list first if `r` was played without it
    /// (from Continue Watching). `error` is why the last one failed, shown when none is left.
    fn next_stream(&mut self, ctx: &egui::Context, mut r: Request, error: String) {
        let Some((kind, id)) = key::addon_item(&r.key) else { return };
        if let Some(nav) = r.nav {
            self.opening = Some((nav, r.title.clone()));
        }
        // Without a page it is known by its key alone, which is all that streams and subtitles need.
        let meta = || MetaPreview { id: id.into(), kind: kind.into(), name: r.title.clone(), ..Default::default() };
        let mut o = r.origin.take().unwrap_or_else(|| Origin { meta: meta(), ..Default::default() });
        let Some(found) = o.found.clone() else {
            let fetch = self.fetch_streams(kind, id);
            r.origin = Some(o);
            return self.spawn(ctx, async move { Ok(Msg::OtherStreams(r, error, fetch.await.map_err(|e| format!("{e:#}")))) });
        };
        let (streams, subs) = &*found;
        if let [first] = &r.attempt.failed[..] {
            let failed = |s: &&Stream| s.source().is_some_and(|s| same_source(&s, first));
            r.attempt.group = if let Some(s) = o.stream.as_ref().filter(failed) {
                s.hints.binge_group.clone()
            } else {
                // A resume can have just a URL. Prefer its saved group even if the URL expired.
                let saved = self.saved_binge(&self.title_of(&o, &r));
                preferred_match(streams.iter().filter(failed), saved.as_deref()).map_or(saved, |s| s.hints.binge_group.clone())
            };
        }
        let next = untried_stream(streams, r.attempt.group.as_deref(), &r.attempt.failed).and_then(|s| Some((s.source()?, s.clone())));
        let Some((source, stream)) = next else {
            r.origin = Some(o);
            return self.offer(ctx, r, error, false);
        };
        o.stream = Some(stream);
        // The title's own subtitles: those matched to the failed stream's file may not fit this one, and it gets its own match.
        (r.source, r.subs, r.origin) = (source, subs.clone(), Some(o));
        self.start_play(ctx, r);
        // The player's own window may have asked, and only the main one reads messages.
        wake_main(ctx);
    }

    /// The streams `r` was played without have arrived, or not.
    pub(crate) fn other_streams(&mut self, ctx: &egui::Context, mut r: Request, error: String, found: Result<(Vec<Stream>, Subs), String>) {
        if !self.wanted(&r) {
            self.end_page_handover();
            // The failed stream's torrent ran on for the next one.
            return self.release_unused();
        }
        match found {
            Ok(found) => {
                if let Some(o) = &mut r.origin {
                    o.found = Some(Arc::new(found));
                }
                self.next_stream(ctx, r, error);
            }
            // The addons may answer the next time.
            Err(e) => self.offer(ctx, r, e, true),
        }
    }

    /// Leave it to the viewer what happens after a failure.
    fn offer(&mut self, ctx: &egui::Context, request: Request, error: String, more: bool) {
        let tv = self.cast.session.as_ref().map(|s| s.device.clone());
        if request.nav.is_some() {
            self.opening = None;
            self.end_page_handover();
        } else {
            self.end_handover();
            self.show_main_for_player(ctx);
        }
        self.release_unused();
        let tv = tv.filter(|_| self.cast.session.is_none());
        self.failed = Some(Failed { request, error, more, tv });
        wake_main(ctx);
    }

    fn try_next(&mut self, ctx: &egui::Context, f: Failed) {
        let mut r = f.request;
        r.nav = Some(self.begin_nav());
        // One that ran out while the card was open would pause the new stream at once.
        r.sleep = r.sleep.filter(|s| !s.due(false));
        if let Some(tv) = f.tv.filter(|_| self.player.is_none()) {
            self.cast_to(ctx, tv);
            self.handover = Some(Handover { key: r.key.clone(), on_page: true, sleep: r.sleep, lookup: None });
        }
        self.next_stream(ctx, r, f.error);
    }

    /// Open the page of what failed at its list of streams.
    fn choose_stream(&mut self, ctx: &egui::Context, r: &Request) {
        self.tab = Tab::Home;
        let listed = self.selected.as_ref().is_some_and(|(_, streams, _)| !streams.is_empty());
        if listed && self.play_key().is_some_and(|(k, _)| k == r.key) {
            self.show_streams = true;
            return;
        }
        let meta = r.origin.as_ref().map_or_else(|| self.title_of(&Origin::default(), r), |o| self.title_of(o, r));
        let episode = key::id_of(&r.key, "series").map(|v| (meta.id.clone(), OnEpisodes::Pick(v.into())));
        // An episode's page scrolls to its streams by itself.
        self.show_streams = episode.is_none();
        self.open_meta(ctx, meta, false);
        self.pending = episode;
    }

    /// The title `r` belongs to: the series, for an episode, also when `o` only knows the episode's key.
    fn title_of(&self, o: &Origin, r: &Request) -> MetaPreview {
        if o.episode.is_some() || (o.meta.kind != "series" && !o.meta.id.is_empty()) {
            return o.meta.clone();
        }
        let p = Progress { key: r.key.clone(), title: r.title.clone(), source: String::new(), position: 0.0, duration: 0.0, poster: o.meta.poster.clone() };
        self.progress_meta(&p).unwrap_or_default()
    }

    /// The card about a stream that failed.
    pub(crate) fn ui_failed(&mut self, ctx: &egui::Context) {
        let Some(f) = &self.failed else { return };
        let (mut next, mut choose, mut close) = (false, false, false);
        let card = egui::Modal::new(egui::Id::unique("stream_failed")).frame(dialog_frame(&ctx.global_style())).backdrop_color(Color32::from_black_alpha(170)).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 72.0).min(440.0));
            close = dialog_head(ui, tr("This stream didn't play"));
            ui.add_space(4.0);
            ui.label(&f.request.title);
            error_caption(ui, &f.error);
            if !f.more {
                ui.add_space(4.0);
                ui.label(tr("There is no other stream left to try."));
            }
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                next = f.more && primary_button(ui, tr("Try next stream")).clicked();
                choose = secondary_button(ui, tr("Choose source")).clicked();
            });
        });
        if !(next || choose || close || card.should_close()) {
            return;
        }
        let Some(f) = self.failed.take() else { return };
        if next {
            self.try_next(ctx, f);
        } else if choose {
            self.choose_stream(ctx, &f.request);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "movie:a";

    fn stream(n: u32, group: Option<&str>) -> Stream {
        let hints = stremflix_rs::addon::BehaviorHints { binge_group: group.map(String::from), request_headers: vec![("Referer".into(), format!("https://r.example/{n}"))], ..Default::default() };
        Stream { url: Some(url(n)), hints, ..Default::default() }
    }

    fn url(n: u32) -> String {
        format!("https://x.example/{n}")
    }

    fn test_app(auto: bool) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        app.auto_next_stream = auto;
        (dir, app)
    }

    /// `key` as played from `source`, failed at 42 s; `streams` is its list, when known.
    fn request(app: &App, key: &str, source: &str, streams: Option<Vec<Stream>>) -> Request {
        let origin = streams.map(|s| Origin {
            meta: MetaPreview { id: key::id_of(key, "movie").unwrap().into(), kind: "movie".into(), name: "A".into(), ..Default::default() },
            stream: s.iter().find(|s| s.source().as_deref() == Some(source)).cloned(),
            found: Some(Arc::new((s, vec![("https://x.example/title.srt".into(), "eng".into())]))),
            ..Default::default()
        });
        // Matched to the file of the stream that failed.
        let subs = vec![("https://x.example/hashed.srt".into(), "eng".into())];
        Request { key: key.into(), title: "A".into(), source: source.into(), subs, sleep: None, origin, nav: Some(app.nav), attempt: Attempt { reached: Some(42.0), ..Default::default() } }
    }

    fn played(app: &App) -> Option<Request> {
        app.rx.try_iter().find_map(|m| if let Msg::Play(r, ..) = m { Some(r) } else { None })
    }

    #[test]
    fn failover_keeps_the_played_group_when_streams_share_a_url() {
        let (_dir, mut app) = test_app(true);
        let ctx = egui::Context::default();
        let hd = stream(1, Some("hd"));
        let list = vec![stream(1, Some("sd")), hd.clone(), stream(2, Some("sd")), stream(3, Some("hd"))];
        for (played_stream, saved) in [(Some(hd), "sd"), (None, "hd")] {
            settings::BINGE_GROUP.set_at(&app.db, KEY, &Some(saved.into())).unwrap();
            let mut r = request(&app, KEY, &url(1), Some(list.clone()));
            r.origin.as_mut().unwrap().stream = played_stream;
            app.play_failed(&ctx, r, "boom".into());
            assert_eq!(played(&app).unwrap().source, url(3));
        }
    }

    #[test]
    fn tries_every_stream_once_from_where_it_stopped_then_says_so() {
        let (_dir, mut app) = test_app(true);
        let ctx = egui::Context::default();
        let list = vec![stream(1, None), stream(2, Some("hd")), stream(3, None), stream(4, Some("hd"))];
        let mut r = request(&app, KEY, &url(2), Some(list));
        for n in [4, 3, 1] {
            app.play_failed(&ctx, r, "boom".into());
            r = played(&app).unwrap_or_else(|| panic!("stream {n} is next"));
            assert_eq!(r.source, url(n), "the binge group, then on down the list");
            assert_eq!(r.attempt.reached, Some(42.0));
            assert_eq!(r.subs, [("https://x.example/title.srt".to_string(), "eng".to_string())]);
            let headers = request_headers(r.origin.as_ref().unwrap().streams(), &r.source, &r.source);
            assert_eq!(headers, [("Referer".to_string(), format!("https://r.example/{n}"))]);
            assert!(app.failed.is_none());
        }
        app.play_failed(&ctx, r, "boom".into());
        assert!(played(&app).is_none());
        let f = app.failed.as_ref().expect("the viewer is told");
        assert!(!f.more && f.error == "boom");
        assert!(app.loading().is_none());
    }

    #[test]
    fn asks_first_unless_set_to_go_on_by_itself() {
        let (_dir, mut app) = test_app(false);
        let ctx = egui::Context::default();
        let r = request(&app, KEY, &url(1), Some(vec![stream(1, None), stream(2, None)]));
        app.play_failed(&ctx, r, "boom".into());
        assert!(played(&app).is_none());
        let f = app.failed.take().unwrap();
        assert!(f.more);
        app.try_next(&ctx, f);
        let r = played(&app).unwrap();
        assert_eq!((r.source.clone(), r.attempt.reached), (url(2), Some(42.0)));
        assert!(app.wanted(&r));
        app.play_failed(&ctx, r, "boom".into());
        assert!(!app.failed.as_ref().unwrap().more, "nothing left to offer");
        app.begin_nav();
        assert!(app.failed.is_none(), "opening something else puts the card away");
        // So does a title that was still on its way when the one in the player's window failed.
        let r = request(&app, "movie:b", &url(3), None);
        app.offer(&ctx, request(&app, KEY, &url(1), None), "boom".into(), true);
        player::load_mpv().unwrap();
        app.handle(&ctx, Msg::Play(r, url(3), None));
        assert!(app.failed.is_none(), "the card is not about what plays now");
    }

    #[test]
    fn a_resumed_title_gets_its_list_first() {
        let (_dir, mut app) = test_app(true);
        let ctx = egui::Context::default();
        let next = |app: &mut App, found| {
            let r = request(app, "series:tt1:1:2", "https://x.example/expired", None);
            app.play_failed(&ctx, r, "boom".into());
            match app.rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                Msg::OtherStreams(r, e, _) => app.handle(&ctx, Msg::OtherStreams(r, e, found)),
                _ => panic!("expected the title's streams"),
            }
            played(app)
        };
        settings::BINGE_GROUP.set_at(&app.db, "series:tt1", &Some("hd".into())).unwrap();
        let r = next(&mut app, Ok((vec![stream(1, None), stream(2, Some("hd"))], vec![]))).unwrap();
        assert_eq!((r.key.as_str(), r.source, r.attempt.reached), ("series:tt1:1:2", url(2), Some(42.0)), "the series' saved group");
        assert!(next(&mut app, Ok((vec![], vec![]))).is_none());
        assert!(!app.failed.take().unwrap().more);
        assert!(next(&mut app, Err("offline".into())).is_none());
        let f = app.failed.take().unwrap();
        assert!(f.more && f.error == "offline", "worth another try");
        // The viewer went on to something else while the list was on its way.
        let r = request(&app, KEY, &url(1), None);
        app.begin_nav();
        app.other_streams(&ctx, r, "boom".into(), Ok((vec![stream(2, None)], vec![])));
        assert!(played(&app).is_none() && app.failed.is_none());
    }

    #[test]
    fn what_no_addon_offers_only_reports_its_error() {
        let magnet = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        for (key, source) in [("trailer/aaaaaaaaaaa", "https://www.youtube.com/watch?v=aaaaaaaaaaa"), ("file:/v.mkv", "/v.mkv"), ("movie:a", "/downloads/a.mkv"), ("btih:aa", &magnet)] {
            let (_dir, mut app) = test_app(true);
            let r = request(&app, key, source, None);
            app.play_failed(&egui::Context::default(), r, "boom".into());
            assert!(app.failed.is_none() && played(&app).is_none(), "{key}");
            assert_eq!(app.error.as_deref(), Some("boom"), "{key}");
        }
        assert!(has_alternatives("movie:a", &magnet), "an addon's torrent");
    }

    #[test]
    fn a_tv_waits_while_streams_are_tried_and_is_let_go_when_none_is_left() {
        let (_dir, mut app) = test_app(true);
        let ctx = egui::Context::default();
        let tv = cast::Device { id: "x".into(), name: "x".into(), addr: ([127, 0, 0, 1], 9).into(), kind: cast::Kind::Chromecast };
        app.cast_to(&ctx, tv.clone());
        app.handover = Some(Handover { key: KEY.into(), on_page: true, sleep: None, lookup: None });
        let r = request(&app, KEY, &url(1), Some(vec![stream(1, None), stream(2, None)]));
        app.play_failed(&ctx, r, "boom".into());
        assert!(app.cast.session.is_some());
        let r = played(&app).unwrap();
        app.play_failed(&ctx, r, "boom".into());
        assert!(app.cast.session.is_none());
        let mut f = app.failed.take().unwrap();
        assert_eq!(f.tv.as_ref(), Some(&tv));
        // Picked by hand later, the next stream goes to the same TV.
        f.request.attempt.failed.pop();
        app.try_next(&ctx, f);
        assert!(app.cast.session.is_some() && played(&app).is_some());
    }

    #[test]
    fn choosing_a_source_opens_the_streams_of_what_failed() {
        let (_dir, mut app) = test_app(false);
        let ctx = egui::Context::default();
        let r = request(&app, "series:tt1:1:2", &url(1), None);
        app.choose_stream(&ctx, &r);
        assert!(matches!(&app.pending, Some((id, OnEpisodes::Pick(v))) if id == "tt1" && v == "tt1:1:2"));
        let r = request(&app, KEY, &url(1), Some(vec![stream(1, None)]));
        app.choose_stream(&ctx, &r);
        assert!(app.pending.is_none() && app.show_streams && app.loading() == Some("A"));
        // The page is already open.
        let nav = app.nav;
        app.selected = Some((r.origin.as_ref().unwrap().meta.clone(), vec![stream(1, None)], vec![]));
        app.show_streams = false;
        app.choose_stream(&ctx, &r);
        assert!(app.show_streams && app.nav == nav);
    }
}
