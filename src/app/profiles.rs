//! A profile owns its runtime and mailbox. Only desktop services survive a switch.

use crate::*;
use std::thread::JoinHandle;
use tokio::runtime::Runtime;

/// Longest wait for the old profile's blocking work. A folder scan on a slow share can take minutes;
/// what is left then only reads, and its result has nowhere to go.
const DRAIN: Duration = Duration::from_secs(2);

pub(crate) type Prepared = Box<dyn FnOnce() -> App + Send>;

pub(crate) enum Transition {
    Loading(JoinHandle<anyhow::Result<Prepared>>),
    Closing(JoinHandle<()>, bool),
}

impl App {
    pub(crate) fn request_profile(&mut self, ctx: &egui::Context, name: String) {
        if self.locked() || self.transition.is_some() || name == self.profile {
            return;
        }
        let (root, current, locales, bundled) = (self.root.clone(), self.data_dir.clone(), self.locales.clone(), self.bundled);
        let worker = std::thread::spawn(move || {
            profile::prepare(&root, &name)?;
            // Different spellings can refer to the same folder on case-insensitive filesystems.
            anyhow::ensure!(profile::dir(&root, &name).canonicalize()? != current.canonicalize()?, "profile already open");
            Self::prepare_profile(root, name, locales, bundled)
        });
        self.transition = Some(Transition::Loading(worker));
        ctx.request_repaint();
    }

    /// Hold input and messages until the old runtime has drained, for at most [`DRAIN`].
    pub(crate) fn advance_profile(&mut self, ctx: &egui::Context) -> bool {
        let Some(transition) = &self.transition else { return false };
        let ready = match transition {
            Transition::Loading(worker) => worker.is_finished(),
            Transition::Closing(worker, _) => worker.is_finished(),
        };
        if ready {
            self.complete_phase(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        self.transition.is_some()
    }

    pub(crate) fn complete_phase(&mut self, ctx: &egui::Context) {
        match self.transition.take().unwrap() {
            Transition::Loading(worker) => {
                // Finished work, such as a download or an addon install, is saved to the profile it belongs to.
                while let Ok(msg) = self.rx.try_recv() {
                    self.handle(ctx, msg);
                }
                let result = worker.join().map_err(|_| anyhow::anyhow!("profile loader stopped"))
                    .and_then(|loaded| loaded)
                    .and_then(|make| self.replace_profile(make()));
                if let Err(e) = result {
                    self.profile_next = self.profile.clone();
                    report(&mut self.error, format!("switching profile: {e:#}"));
                }
            }
            Transition::Closing(worker, crashed) => {
                if worker.join().is_err() {
                    report(&mut self.error, "previous profile did not close cleanly");
                }
                self.activate_profile(crashed);
                if let Some(tray) = &self.tray {
                    tray.relabel(&self.rt);
                }
                // Drop text undo histories, open popups, scroll positions and focus.
                ctx.memory_mut(|m| {
                    let options = m.options.clone();
                    *m = Default::default();
                    m.options = options;
                });
                ctx.clear_animations();
                self.start_profile(ctx);
            }
        }
        ctx.request_repaint();
    }

    fn replace_profile(&mut self, mut next: Self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.locked(), "profile is locked");
        // Its task lives on this profile's runtime.
        anyhow::ensure!(!self.installing, "an update is being installed");
        if let Some(error) = next.error.take() {
            anyhow::bail!("{error}");
        }
        // The last fallible step. Until this succeeds even playback stays with the current profile.
        let crashed = next.db.begin_session()?;
        if let Err(error) = profile::switch(&self.root, &next.profile) {
            // Preserve a pre-existing crash marker for the next successful open.
            if !crashed {
                next.db.end_session()?;
            }
            return Err(error);
        }
        let finish = self.finish_profile();
        self.publish_media();
        next.window = self.window;
        next.hidden = self.hidden;
        next.update = self.update.take();
        next.video = self.video.take();
        if let (Some(video), Some(gl)) = (&mut next.video, &self.gl) {
            video.release(gl);
        }
        next.gl = self.gl.take();
        next.gl_proc = self.gl_proc.take();
        next.media = self.media.take();
        next.tray = self.tray.take();
        std::mem::swap(&mut next.desktop, &mut self.desktop);
        let old = std::mem::replace(self, next);
        let (rt, db) = (old.rt, old.db);
        self.transition = Some(Transition::Closing(std::thread::spawn(move || {
            finish(&rt, &db);
            rt.shutdown_timeout(DRAIN);
        }), crashed));
        Ok(())
    }

    /// Save playback before collecting account changes. Network waits can run off the UI thread.
    pub(crate) fn finish_profile(&mut self) -> impl FnOnce(&Runtime, &Db) + use<> {
        let _ = WINDOW.set(&self.db, &self.window);
        let _ = TAB.set(&self.db, &self.tab);
        self.save_player_window();
        let tv = self.cast.session.take();
        self.stop_player();
        let account = self.final_sync();
        move |rt, db| {
            if let Some(tv) = tv {
                Self::stop_casting_on_exit(rt, tv);
            }
            if let Some(account) = account {
                Self::sync_before_exit(rt, db, account);
            }
            let _ = db.end_session();
        }
    }
}
