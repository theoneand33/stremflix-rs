//! "Are you still watching?": asked instead of playing on after several episodes in a row without input.

use crate::*;

/// Episodes that may start by themselves in a row before the question.
const UNATTENDED_MAX: u32 = 3;

/// Episodes that started by themselves since the viewer last did something, and whether the question is up.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct Attendance {
    unattended: u32,
    pub(crate) asking: bool,
}

impl Attendance {
    /// The viewer did something. While the question is up only an answer counts: the pointer on its way to Stop must not
    /// start the next episode.
    pub(crate) fn seen(&mut self) {
        if !self.asking {
            self.unattended = 0;
        }
    }

    /// Whether the next episode may start by itself now; counts it, or puts the question up.
    pub(crate) fn may_play_next(&mut self, enabled: bool) -> bool {
        self.asking = enabled && (self.asking || self.unattended >= UNATTENDED_MAX);
        if !self.asking {
            self.unattended += 1;
        }
        !self.asking
    }

    /// The question is answered, or no longer applies.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Whether the viewer pressed, turned or moved something in this frame.
pub(crate) fn has_input(i: &egui::InputState) -> bool {
    use egui::Event::*;
    i.pointer.delta() != egui::Vec2::ZERO || i.events.iter().any(|e| matches!(e, Key { pressed: true, .. } | PointerButton { pressed: true, .. } | MouseWheel { .. } | Touch { .. }))
}

/// The question in the middle of `rect`; `Some(true)` to go on, `Some(false)` to stop.
pub(crate) fn ui_still_watching(ui: &mut egui::Ui, rect: egui::Rect) -> Option<bool> {
    let mut answer = None;
    egui::Area::new(ui.scope_id().with("still_watching")).order(egui::Order::Foreground).pivot(egui::Align2::CENTER_CENTER).fixed_pos(rect.center()).show(ui.ctx(), |ui| {
        // The mini player is as narrow as 240 px.
        let small = rect.width() < 480.0;
        dark_panel(ui, DIALOG_RADIUS, if small { 16 } else { 24 }, |ui| {
            ui.set_max_width((rect.width() - 48.0).min(360.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("Are you still watching?")).size(if small { 15.0 } else { 20.0 }).family(bold()).color(Color32::WHITE));
            });
            ui.add_space(12.0);
            // Under the middle of the question, where there is room.
            let buttons = small_button_width(ui, tr("Keep watching")) + 8.0 + small_button_width(ui, tr("Stop"));
            let indent = ((ui.min_rect().width() - buttons) / 2.0).max(0.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                ui.add_space(indent);
                if primary_button(ui, tr("Keep watching")).clicked() {
                    answer = Some(true);
                }
                if secondary_button(ui, tr("Stop")).clicked() {
                    answer = Some(false);
                }
            });
        });
    });
    answer
}

impl App {
    /// Show the question while it is up, and do what the viewer answers.
    pub(crate) fn ask_still_watching(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        if self.player.is_none() || !self.attendance.asking {
            return;
        }
        let Some(go_on) = ui_still_watching(ui, rect) else { return };
        self.attendance.reset();
        if go_on {
            self.play_next(ui.ctx());
        } else {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.stop_player();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_after_three_unattended_episodes() {
        let mut a = Attendance::default();
        assert!((0..3).all(|_| a.may_play_next(true)));
        assert!(!a.may_play_next(true) && a.asking);
        a.seen();
        assert!(!a.may_play_next(true), "moving the pointer is not an answer");
        a.reset();
        assert!(a.may_play_next(true));
    }

    #[test]
    fn input_starts_the_count_again_and_off_never_asks() {
        let mut a = Attendance::default();
        for _ in 0..10 {
            assert!(a.may_play_next(true));
            a.seen();
        }
        let mut off = Attendance::default();
        assert!((0..10).all(|_| off.may_play_next(false)));
        assert!(!off.may_play_next(true), "turned on meanwhile");
        assert!(off.may_play_next(false), "turned off while asking: plays on");
    }

    #[test]
    fn the_question_fits_the_mini_player() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.enable_accesskit();
        let rect = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(240.0, 150.0));
        let mut nodes = vec![];
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| _ = ui_still_watching(ui, rect));
            out.textures_delta.clear();
            nodes = out.platform_output.accesskit_update.unwrap().nodes;
        }
        for label in ["Keep watching", "Stop"] {
            let b = nodes.iter().find(|(_, n)| n.label() == Some(label)).and_then(|(_, n)| n.bounds()).unwrap();
            assert!(b.x0 >= 0.0 && b.x1 <= 240.0 && b.y0 >= 0.0 && b.y1 <= 150.0, "{label}: {b:?}");
        }
    }
}
