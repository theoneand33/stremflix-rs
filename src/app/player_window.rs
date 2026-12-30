//! The player in a window of its own: full, or a small one that stays on top (picture-in-picture).
//!
//! These windows are egui's deferred viewports: they draw by themselves, so they play on smoothly while the main window
//! is minimized or covered. eframe calls them outside `App`'s own callbacks, so the app is shared through [`Shell`].

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Mutex;

use crate::app::pointer_input::DragPacer;
use crate::*;
use egui::{ViewportBuilder, ViewportClass, ViewportCommand, ViewportId};

/// Size and place of the player's own window and of the mini player at their last close.
const PLAYER_GEO: Setting<Geo> = Setting::new("player_window", || Geo { maximized: false, ..Geo::default() }, |s| s.parse().ok(), Geo::to_string);
const MINI_GEO: Setting<Geo> = Setting::new("mini_player", || Geo { size: [480.0, 270.0], pos: None, maximized: false }, |s| s.parse().ok(), Geo::to_string);

const MINI_MIN: [f32; 2] = [240.0, 150.0];

/// Which window the player is in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum View {
    Main,
    Window,
    Mini,
}

impl View {
    pub(crate) fn id(self) -> ViewportId {
        match self {
            Self::Main => ViewportId::ROOT,
            Self::Window => ViewportId::from_hash_of("player window"),
            Self::Mini => ViewportId::from_hash_of("mini player"),
        }
    }

    fn geo(self) -> &'static Setting<Geo> {
        match self {
            Self::Mini => &MINI_GEO,
            _ => &PLAYER_GEO,
        }
    }
}

/// The player's window while it is open.
pub(crate) struct PlayerWindow {
    pub(crate) view: View,
    /// Where it opened. Fixed meanwhile: egui turns a changed one into a move of the window.
    opened: Geo,
    now: Geo,
}

/// Wakes the main window, the only one that reads messages. From other threads, a plain `request_repaint` would wake
/// whichever window is drawing at that moment.
pub(crate) fn wake_main(ctx: &egui::Context) {
    ctx.request_repaint_of(ViewportId::ROOT);
}

/// Wakes the window the player is in; mpv calls it from its own threads.
#[derive(Clone)]
pub(crate) struct Waker {
    target: Arc<Mutex<ViewportId>>,
}

impl Default for Waker {
    fn default() -> Self {
        Self { target: Arc::new(Mutex::new(ViewportId::ROOT)) }
    }
}

impl Waker {
    fn aim(&self, id: ViewportId) {
        *self.target.lock().unwrap() = id;
    }

    pub(crate) fn callback(&self, ctx: &egui::Context) -> Box<dyn Fn() + Send + Sync> {
        let (target, ctx) = (self.target.clone(), ctx.clone());
        Box::new(move || {
            let id = *target.lock().unwrap();
            ctx.request_repaint_of(id);
        })
    }
}

thread_local! {
    /// The running app. A viewport's callback must be `Send`, which `App` is not, but eframe only calls it on this thread.
    static RUNNING: RefCell<Weak<RefCell<App>>> = const { RefCell::new(Weak::new()) };
}

/// The app as eframe runs it.
pub(crate) struct Shell(Rc<RefCell<App>>, DragPacer);

impl Shell {
    pub(crate) fn new(app: App) -> Self {
        let app = Rc::new(RefCell::new(app));
        RUNNING.set(Rc::downgrade(&app));
        Self(app, DragPacer::default())
    }
}

impl eframe::App for Shell {
    /// Paces the mouse for egui, and caps its textures: it makes its glyph atlas as wide as the GPU allows (often 16384), and doubling a sheet that wide wastes megabytes, on the GPU and in a copy here.
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // Dragging the mini player moves its window, which must not start once the button is up.
        if input.viewport_id != View::Mini.id() {
            self.1.pace(ctx, input);
        }
        if let Some(side) = &mut input.max_texture_side {
            *side = (*side).min(stremflix_rs::addon::MAX_POSTER_SIDE as usize);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.borrow_mut().logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.borrow_mut().ui(ui);
    }

    fn on_exit(&mut self, _gl: Option<&glow::Context>) {
        self.0.borrow_mut().on_exit();
    }
}

impl App {
    /// Where the player belongs now.
    pub(crate) fn view(&self, ctx: &egui::Context) -> View {
        match () {
            // Without windows of their own (egui's tests) viewports would be drawn over the page.
            _ if ctx.embed_viewports() => View::Main,
            _ if self.mini => View::Mini,
            _ if self.player_window => View::Window,
            _ => View::Main,
        }
    }

    /// The player is outside the main window, which goes on showing pages.
    pub(crate) fn detached(&self, ctx: &egui::Context) -> bool {
        self.view(ctx) != View::Main
    }

    /// Keep the player's window open while it has something to show. Runs in every pass of the main window: egui closes
    /// a window its parent stops asking for.
    pub(crate) fn show_player_window(&mut self, ctx: &egui::Context) {
        let view = self.view(ctx);
        let wanted = view != View::Main && (self.player.is_some() || self.handover.is_some());
        if self.window_out.as_ref().is_some_and(|w| !wanted || w.view != view) {
            self.save_player_window();
        }
        self.waker.aim(if wanted { view.id() } else { ViewportId::ROOT });
        if !wanted {
            // Without a next episode or a video the mini player is over; the next video opens at its usual place.
            self.mini &= self.player.is_some() || self.handover.is_some();
            return;
        }
        let w = self.window_out.get_or_insert_with(|| {
            let geo = view.geo().get(&self.db).unwrap_or_default();
            PlayerWindow { view, opened: geo, now: geo }
        });
        let info = ctx.input(|i| i.raw.viewports.get(&view.id()).cloned());
        if let Some(info) = &info {
            w.now.track(info, 1.0);
        }
        let title = self.player.as_ref().map_or("Stremflix-rs".into(), |p| format!("{} - Stremflix-rs", p.title));
        let mut b = ViewportBuilder::default().with_title(title).with_inner_size(w.opened.size).with_icon(app_icon());
        if let Some(p) = w.opened.pos {
            b = b.with_position(p);
        }
        b = match view {
            View::Mini => b.with_min_inner_size(MINI_MIN).with_decorations(false).with_always_on_top(),
            _ => b.with_min_inner_size(MIN_WINDOW).with_maximized(w.opened.maximized),
        };
        ctx.show_viewport_deferred(view.id(), b, |ui, class| {
            let app = RUNNING.with_borrow(Weak::upgrade);
            // Embedded, it would run inside `App`'s own call.
            if let Some(app) = app.filter(|_| class == ViewportClass::Deferred) {
                app.borrow_mut().ui_player_window(ui);
            }
        });
        // Closed while minimized, so its own pass, which would see it, doesn't run.
        if info.is_some_and(|i| i.close_requested()) {
            self.stop_player();
        }
    }

    /// The player's window closes because of an error or a choice, which only the main window shows: bring that one up,
    /// as it may be minimized or in the tray.
    pub(crate) fn show_main_for_player(&mut self, ctx: &egui::Context) {
        if self.detached(ctx) {
            self.show_window(ctx, true);
        }
    }

    /// Forget the player's window, keeping its size and place for the next time.
    pub(crate) fn save_player_window(&mut self) {
        if let Some(w) = self.window_out.take() {
            let _ = w.view.geo().set(&self.db, &w.now);
        }
    }

    /// Everything in the player's own window.
    fn ui_player_window(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.scale_shortcuts(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.stop_player();
        }
        if ctx.input(has_input) {
            self.attendance.seen();
        }
        self.poll_player(&ctx);
        if self.player.is_none() {
            let rect = ui.max_rect();
            ui.painter().rect_filled(rect, 0, Color32::BLACK);
            // The mini player has no frame to close or move it by.
            if self.mini {
                if ui.interact(rect, ui.scope_id().with("video"), Sense::CLICK | Sense::DRAG).drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if mini_close(ui, 1.0) {
                    self.stop_player();
                }
            }
            if self.handover.is_some() {
                egui::Spinner::new().size(56.0).color(accent(&ctx)).paint_at(ui, egui::Rect::from_center_size(ui.max_rect().center(), vec2(56.0, 56.0)));
            }
        } else if self.mini {
            self.ui_mini_player(ui);
        } else {
            self.ui_player(ui);
            self.ui_toasts(&ctx, true);
        }
        // The main window closes this one, or opens the other.
        let stays = self.window_out.as_ref().is_some_and(|w| w.view == self.view(&ctx)) && (self.player.is_some() || self.handover.is_some());
        if !stays {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// Video with only the controls a small window has room for, shown under the pointer. Drag it anywhere to move it.
    fn ui_mini_player(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let tv = self.cast.session.as_ref();
        let Some(p) = &mut self.player else { return };
        if let Err(e) = p.take_dropped_subtitle(&ctx, tv.is_some()) {
            report(&mut self.error, e);
        }
        ui.painter().rect_filled(rect, 0, Color32::BLACK);
        let shown = match (&self.gl, &mut self.video) {
            (Some(gl), Some(v)) if tv.is_none() => v.show(gl, ui, rect, &mut p.player, p.fill, p.panel.rotate),
            _ => false,
        };
        let st = p.player.state.clone();
        if let Some(tv) = tv {
            ui.painter().text(rect.center() - vec2(0.0, 44.0), egui::Align2::CENTER_CENTER, trf!("Playing on {tv}", tv = tv.device.name), egui::FontId::proportional(14.0), Color32::WHITE);
        } else if st.buffering || !shown {
            egui::Spinner::new().size(36.0).color(accent(&ctx)).paint_at(ui, egui::Rect::from_center_size(rect.center(), vec2(36.0, 36.0)));
        }
        let mut cmds: Vec<&[&str]> = vec![];
        let (mut seek, mut close, mut expand): (Option<(f64, bool)>, _, _) = (None, false, false);
        let bg = ui.interact(rect, ui.scope_id().with("video"), Sense::CLICK | Sense::DRAG);
        if bg.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        expand |= bg.double_clicked();
        let focused = ctx.memory(|m| m.focused());
        ctx.input(|i| {
            use egui::Key::*;
            let pressed = self.shortcuts.pressed(Scope::Player, &i.events);
            // A focused button takes Space for itself, and the arrows move the focus.
            let free = |key| focused.is_none() || !matches!(key, Space | ArrowLeft | ArrowRight | ArrowUp | ArrowDown);
            let hit = |action| pressed.iter().any(|p| p.action == action && free(p.key));
            // No holding for 2x speed here, so it pauses at once.
            if hit(Action::Pause) || hit(Action::PauseHold) {
                cmds.push(&["cycle", "pause"]);
            }
            for (action, dir, long) in SEEKS {
                if hit(action) {
                    seek = Some((dir * f64::from(self.seek_steps[long as usize]), true));
                }
            }
            if hit(Action::Mute) {
                cmds.push(&["cycle", "mute"]);
            }
            expand |= hit(Action::FullScreen) || (i.key_pressed(Escape) && p.control_focus.is_none());
        });
        p.control_focus = focused;
        // Windowing systems can report a pointer outside the window when it gets the focus.
        let over = ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| rect.contains(q)) && i.pointer.time_since_last_movement() < 3.0);
        let show = over || focused.is_some() || st.paused || ctx.dragged_id().is_some();
        let a = ctx.animate_bool_with_time(ui.scope_id().with("osd"), show, 0.2);
        // A thin line of progress stays when the controls are gone.
        let frac = if st.dur > 0.0 { (st.pos / st.dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let line = |h: f32| egui::Rect::from_min_size(pos2(rect.left(), rect.bottom() - h), vec2(rect.width() * frac, h));
        if a <= 0.01 {
            ui.painter().rect_filled(line(2.0), 0, accent(&ctx));
        } else {
            ui.painter().rect_filled(rect, 0, Color32::from_black_alpha((110.0 * a) as u8));
            expand |= mini_button(ui, "expand", rect.min + vec2(24.0, 24.0), 36.0, (icons::ARROWS_OUT, phosphor()), tr("Back to the full player"), a);
            close = mini_close(ui, a);
            let (glyph, label) = if st.paused { (icons::PLAY, tr("Play")) } else { (icons::PAUSE, tr("Pause")) };
            if mini_button(ui, "pause", rect.center(), 56.0, (glyph, fill()), label, a) {
                cmds.push(&["cycle", "pause"]);
            }
            let bar = egui::Rect::from_min_max(pos2(rect.left(), rect.bottom() - 16.0), rect.max);
            let r = ui.interact(bar, ui.scope_id().with("seek"), Sense::click());
            focus_ring(ui, &r, 2);
            match slider_node(ui, &r, tr("Seek"), st.pos, st.dur, trf!("{pos} of {total}", pos = fmt_time(st.pos), total = fmt_time(st.dur))) {
                Some(SliderMove::By(n)) => seek = Some((n * f64::from(self.seek_steps[0]), true)),
                Some(SliderMove::To(t)) => seek = Some((t, false)),
                None => {}
            }
            if let Some(q) = r.interact_pointer_pos().filter(|_| r.clicked() && st.dur > 0.0) {
                seek = Some((f64::from(((q.x - bar.left()) / bar.width()).clamp(0.0, 1.0)) * st.dur, false));
            }
            let h = if r.hovered() { 6.0 } else { 4.0 };
            ui.painter().rect_filled(egui::Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max), 0, Color32::from_gray(128).gamma_multiply(a * 0.5));
            ui.painter().rect_filled(line(h), 0, accent(&ctx));
        }
        // It has no frame to resize it by.
        let grip = egui::Rect::from_min_max(rect.max - vec2(14.0, 14.0), rect.max);
        let r = ui.interact(grip, ui.scope_id().with("resize"), Sense::DRAG).on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        if r.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
        }
        if let Some((to, relative)) = seek
            && let Err(e) = p.seek(tv, to, relative)
        {
            report(&mut self.error, e);
        }
        for c in cmds {
            if let Err(e) = p.command(tv, c) {
                report(&mut self.error, e);
            }
        }
        if close {
            self.stop_player();
        } else if expand {
            self.mini = false;
            // It may be minimized or in the tray.
            if self.view(&ctx) == View::Main {
                self.show_window(&ctx, true);
            }
        } else {
            self.ask_still_watching(ui, rect);
        }
    }
}

/// A button of the mini player at opacity `a`; whether it was clicked.
/// Its `id` stays while the label changes, or pressing it would lose the keyboard focus.
fn mini_button(ui: &mut egui::Ui, id: &str, c: egui::Pos2, size: f32, (glyph, family): (&str, egui::FontFamily), label: &str, a: f32) -> bool {
    let (r, highlight) = super::player_page::player_button(ui, egui::Rect::from_center_size(c, vec2(size, size)), id, label);
    if highlight {
        ui.painter().rect_filled(r.rect, 8, Color32::from_white_alpha((30.0 * a) as u8));
    }
    focus_ring(ui, &r, 8);
    ui.painter().text(c, egui::Align2::CENTER_CENTER, glyph, egui::FontId::new(size * 0.5, family), Color32::WHITE.gamma_multiply(a));
    r.on_hover_text(label).clicked()
}

fn mini_close(ui: &mut egui::Ui, a: f32) -> bool {
    let rect = ui.max_rect();
    mini_button(ui, "close", pos2(rect.right() - 24.0, rect.top() + 24.0), 36.0, (icons::X, phosphor()), tr("Close player"), a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_wakes_the_window_the_player_is_in() {
        let ctx = egui::Context::default();
        let woken = Arc::new(Mutex::new(vec![]));
        let log = woken.clone();
        ctx.set_request_repaint_callback(move |i| log.lock().unwrap().push(i.viewport_id));
        let waker = Waker::default();
        let wake = waker.callback(&ctx);
        wake();
        waker.aim(View::Mini.id());
        wake();
        assert_eq!(*woken.lock().unwrap(), [ViewportId::ROOT, View::Mini.id()]);
    }
}
