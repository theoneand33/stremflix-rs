//! Keeping the signed-in Stremio account in sync: at startup, soon after a change here, on Sync, and before quitting.

use crate::*;
use stremflix_rs::stremio_account::{self, Account, Synced, Upload};

/// Changes made together go up together.
const SETTLE: Duration = Duration::from_secs(3);
/// Playback saves its position every second; it is sent this often, and once it ends.
const WHILE_PLAYING: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(60);
/// The longest quitting waits for the last upload. Changes not sent by then go up at the next start.
const ON_EXIT: Duration = Duration::from_secs(3);

/// When local changes are due for upload.
#[derive(Default)]
pub(crate) struct AutoSync {
    /// The first change since the last sync started.
    changed: Option<Instant>,
    started: Option<Instant>,
    failed: bool,
}

impl AutoSync {
    fn change(&mut self, now: Instant) {
        self.changed.get_or_insert(now);
    }

    fn start(&mut self, now: Instant) {
        (self.changed, self.started) = (None, Some(now));
    }

    fn end(&mut self, now: Instant, ok: bool) {
        self.failed = !ok;
        if !ok {
            self.change(now);
        }
    }

    /// How long until a sync is due; `None` with nothing to upload.
    fn wait(&self, now: Instant, playing: bool) -> Option<Duration> {
        let gap = match (playing, self.failed) {
            (true, _) => WHILE_PLAYING,
            (false, true) => RETRY,
            (false, false) => Duration::ZERO,
        };
        let due = (self.changed? + SETTLE).max(self.started.map_or(now, |s| s + gap));
        Some(due.saturating_duration_since(now))
    }
}

/// API base URL, overridden for tests against a local server.
pub(crate) fn account_api() -> String {
    std::env::var("STREMFLIX_RS_STREMIO_API").unwrap_or_else(|_| stremio_account::API_URL.into())
}

impl App {
    /// The signed-in Stremio account.
    pub(crate) fn account(&self) -> Option<Account> {
        let auth_key = settings::STREMIO_AUTH.get(&self.db).ok().flatten()?;
        Some(Account { client: self.client.clone(), api: self.account_api.clone(), auth_key })
    }

    /// Forget the account here, and its key on the server.
    pub(crate) fn sign_out(&mut self, ctx: &egui::Context) {
        let account = self.account();
        let cleared = self.db.transaction(|| settings::STREMIO_AUTH.clear(&self.db).and_then(|()| settings::STREMIO_EMAIL.clear(&self.db)));
        if let Err(e) = cleared {
            return report(&mut self.error, format!("signing out: {e:#}"));
        }
        // A running sync for this key is dropped when it ends.
        (self.account, self.account_busy, self.account_note) = (None, false, None);
        // The key is already forgotten here. Said when the server didn't forget it: a copy of it would still work.
        if let Some(account) = account {
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            self.rt.spawn(async move {
                if let Err(e) = account.logout().await {
                    let _ = tx.send(Msg::Error(format!("signed out here, but Stremio could not be told to end the session: {e:#}")));
                    wake_main(&ctx);
                }
            });
        }
    }

    /// Upload what is newer here to the account, then take over the rest. `asked`: by the Sync button, so a failure
    /// is shown as an error instead of a note in Settings.
    pub(crate) fn sync_account(&mut self, ctx: &egui::Context, asked: bool) {
        // A locked profile keeps the addons it was locked with.
        if self.account_busy || self.locked() {
            return;
        }
        let Some(account) = self.account() else { return };
        let up = match Upload::read(&self.db) {
            Ok(up) => up,
            Err(e) => {
                self.auto_sync.start(Instant::now());
                return report(&mut self.error, format!("reading library: {e:#}"));
            }
        };
        self.db.take_changed();
        self.auto_sync.start(Instant::now());
        self.account_busy = true;
        self.spawn(ctx, async move {
            let res = account.sync(&up).await.map_err(|e| format!("Stremio account sync: {e:#}"));
            Ok(Msg::Synced(account.auth_key, res, asked))
        });
    }

    /// Start a sync once changes here are due for one; otherwise wake up when they are.
    pub(crate) fn auto_sync(&mut self, ctx: &egui::Context) {
        if self.db.take_changed() {
            self.auto_sync.change(Instant::now());
        }
        if self.account.is_none() || self.account_busy || self.locked() {
            return;
        }
        match self.auto_sync.wait(Instant::now(), self.player.is_some()) {
            Some(Duration::ZERO) => self.sync_account(ctx, false),
            Some(wait) => ctx.request_repaint_after(wait),
            None => {}
        }
    }

    pub(crate) fn synced(&mut self, ctx: &egui::Context, res: Result<Synced, String>, asked: bool) {
        self.account_busy = false;
        // Locked while it ran.
        if self.locked() {
            return;
        }
        let saved = res.and_then(|s| s.save(&self.db).map(|()| s.sent).map_err(|e| format!("saving account data: {e:#}")));
        self.auto_sync.end(Instant::now(), saved.is_ok());
        match saved {
            Ok((addons, items)) => {
                let sent = match (addons, items) {
                    (false, 0) => tr("nothing to upload").into(),
                    (true, 0) => tr("uploaded the addon list").into(),
                    (false, 1) => tr("uploaded 1 library item").into(),
                    (false, n) => trf!("uploaded {n} library items", n),
                    (true, 1) => tr("uploaded the addon list and 1 library item").into(),
                    (true, n) => trf!("uploaded the addon list and {n} library items", n),
                };
                self.account_note = Some(trf!("Up to date. Last sync: {sent}.", sent));
            }
            Err(e) if asked => return report(&mut self.error, e),
            Err(e) => {
                stremflix_rs::elog!("{e}");
                self.account_note = Some(trf!("Not synced, trying again after the next change or in a minute. {e}", e));
                return;
            }
        }
        let urls = |app: &Self| app.addons.iter().map(|(u, _)| u.clone()).collect::<Vec<_>>();
        let before = urls(self);
        self.reload_addons();
        self.reload_saved();
        self.reload_history();
        self.merge_open_series();
        // Rows load from the network, so only when their addons changed.
        if urls(self) != before {
            self.build_rows(ctx);
        }
        self.fetch_recent_posters(ctx);
    }

    /// Merge the open series' episode marks with the account's after either changed.
    pub(crate) fn merge_open_series(&mut self) {
        let Some((m, ..)) = self.selected.as_ref().filter(|(m, ..)| m.kind == "series" && !self.episodes.is_empty()) else { return };
        self.merge_watched(&m.clone(), &self.episodes.clone());
    }

    /// Merge a series' episode marks with the ones the account has, now that its `videos` are known.
    pub(crate) fn merge_watched(&mut self, series: &MetaPreview, videos: &[Video]) {
        if self.account.is_some() {
            match stremio_account::merge_episodes(&self.db, series, videos) {
                Ok(()) => self.reload_watched_keys(),
                Err(e) => report(&mut self.error, format!("saving watched episodes: {e:#}")),
            }
        }
        self.remember_episodes(series, videos);
    }

    /// Keep the name of movie `key` being marked watched: the account needs it to list the movie.
    pub(crate) fn remember_movie(&mut self, key: &str) {
        if key::id_of(key, "movie").is_none() {
            return;
        }
        let open = self.selected.as_ref().map(|(m, ..)| m).filter(|m| key::item(&m.kind, &m.id) == key).map(|m| (m.name.clone(), m.poster.clone()));
        let playing = || self.player.as_ref().filter(|p| p.key == key).map(|p| (p.title.clone(), p.poster.clone()));
        let recent = || self.recent.iter().find(|p| p.key == key).map(|p| (p.title.clone(), p.poster.clone()));
        if let title @ Some(_) = open.or_else(playing).or_else(recent)
            && let Err(e) = settings::HISTORY_TITLE.set_at(&self.db, key, &title)
        {
            report(&mut self.error, format!("saving watched state: {e:#}"));
        }
    }

    /// Send the last changes (the position of what was playing) before quitting, within [`ON_EXIT`].
    pub(crate) fn final_sync(&self) -> Option<Account> {
        let unsent = self.db.take_changed() || self.auto_sync.changed.is_some() || self.account_busy;
        self.account().filter(|_| unsent && !self.locked())
    }

    pub(crate) fn sync_before_exit(rt: &tokio::runtime::Runtime, db: &Db, account: Account) {
        let res = Upload::read(db).and_then(|up| {
            let synced = rt.block_on(async { tokio::time::timeout(ON_EXIT, account.sync(&up)).await })??;
            synced.save(db)
        });
        if let Err(e) = res {
            stremflix_rs::elog!("Stremio account sync on quit: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_go_up_once_settled_and_playback_less_often() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut a = AutoSync::default();
        assert_eq!(a.wait(t0, false), None, "nothing changed");
        a.change(t0);
        a.change(at(2));
        assert_eq!(a.wait(at(2), false), Some(Duration::from_secs(1)), "counted from the first change");
        assert_eq!(a.wait(at(3), true), Some(Duration::ZERO), "playback that just started goes up at once");
        a.start(at(3));
        a.end(at(4), true);
        assert_eq!(a.wait(at(5), false), None, "sent");
        a.change(at(5));
        assert_eq!(a.wait(at(8), true), Some(WHILE_PLAYING - Duration::from_secs(5)));
        assert_eq!(a.wait(at(8), false), Some(Duration::ZERO), "playback ended");
        a.start(at(8));
        a.end(at(9), false);
        assert_eq!(a.wait(at(20), false), Some(RETRY - Duration::from_secs(12)), "a failure is retried, not at once");
    }
}
