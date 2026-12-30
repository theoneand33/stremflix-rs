//! Shared timing for artwork and pointer feedback.

use eframe::egui;

/// One pointer-triggered animation per control. Replacing the content cancels it.
#[derive(Clone, Copy)]
pub(crate) struct Transition {
    slot: egui::Id,
    content: egui::Id,
}

impl Transition {
    pub(super) fn new(slot: egui::Id, content: egui::Id) -> Self {
        Self { slot, content }
    }

    pub(super) fn single(id: egui::Id) -> Self {
        Self::new(id, id)
    }

    pub(super) fn icon(self, ctx: &egui::Context, reduced: bool) -> (f32, f32) {
        let t = self.progress(ctx, if reduced { 0.08 } else { 0.12 }).unwrap_or(1.0);
        (t, if reduced { 1.0 } else { 0.95 + 0.05 * t })
    }

    pub(crate) fn start(self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| d.insert_temp(self.slot, (self.content, now)));
        ctx.request_repaint();
    }

    pub(super) fn progress(self, ctx: &egui::Context, duration: f64) -> Option<f32> {
        let (content, start) = ctx.data(|d| d.get_temp::<(egui::Id, f64)>(self.slot))?;
        let t = ((ctx.input(|i| i.time) - start) / duration).clamp(0.0, 1.0);
        if content != self.content || t >= 1.0 {
            ctx.data_mut(|d| d.remove::<(egui::Id, f64)>(self.slot));
        } else {
            ctx.request_repaint();
        }
        (content == self.content).then(|| ease_out(t as f32))
    }
}

/// CSS cubic-bezier(0.23, 1, 0.32, 1). Invert the x coordinate before evaluating y.
pub(super) fn ease_out(x: f32) -> f32 {
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    let mut t = x;
    for _ in 0..5 {
        let error = t * (0.69 + t * (-0.42 + 0.73 * t)) - x;
        t -= error / (0.69 + t * (-0.84 + 2.19 * t));
    }
    1.0 - (1.0 - t).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_message_cancels_its_exit() {
        let ctx = egui::Context::default();
        let slot = egui::Id::unique("notice");
        let first = Transition::new(slot, slot.with("first"));
        first.start(&ctx);
        assert_eq!(first.progress(&ctx, 0.2), Some(0.0));
        assert_eq!(Transition::new(slot, slot.with("second")).progress(&ctx, 0.2), None);
        assert_eq!(first.progress(&ctx, 0.2), None);
    }

    #[test]
    fn icon_feedback_is_local_and_reduced_motion_only_fades() {
        let ctx = egui::Context::default();
        let icon = Transition::single(egui::Id::unique("selected"));
        let other = Transition::single(egui::Id::unique("other"));
        let frame = |time| {
            ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |_| {}).textures_delta.clear();
        };
        frame(0.0);
        icon.start(&ctx);
        assert_eq!(icon.icon(&ctx, false), (0.0, 0.95));
        assert_eq!(other.icon(&ctx, false), (1.0, 1.0));
        frame(0.04);
        let (opacity, scale) = icon.icon(&ctx, true);
        assert!(opacity > 0.0 && opacity < 1.0);
        assert_eq!(scale, 1.0);
        frame(0.08);
        assert!(icon.icon(&ctx, false).0 < 1.0);
        assert_eq!(icon.icon(&ctx, true), (1.0, 1.0));
    }

    #[test]
    fn timing_follows_the_bezier_in_elapsed_time() {
        assert_eq!(ease_out(0.0), 0.0);
        // At parameter 0.5 the curve passes through (0.33125, 0.875).
        assert!((ease_out(0.33125) - 0.875).abs() < 0.0001);
        assert_eq!(ease_out(1.0), 1.0);
    }
}
