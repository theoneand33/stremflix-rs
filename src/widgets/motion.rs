//! Shared timing of everything that moves or fades, and whether movement is reduced.

use eframe::egui;
use egui::style::ScrollAnimation;

/// Sets whether things jump instead of moving. Fades stay, but short ones.
pub fn set_reduced(ctx: &egui::Context, reduced: bool) {
    let normal = egui::Style::default();
    ctx.all_styles_mut(|s| {
        s.scroll_animation = if reduced { ScrollAnimation::none() } else { normal.scroll_animation };
        s.animation_time = if reduced { 0.08 } else { normal.animation_time };
    });
}

/// What [`set_reduced`] set.
pub fn reduced(ctx: &egui::Context) -> bool {
    ctx.global_style().scroll_animation == ScrollAnimation::none()
}

/// A value on its way to `to`.
#[derive(Clone, Copy)]
struct Track {
    from: f32,
    to: f32,
    start: f64,
    duration: f32,
}

impl Track {
    fn at(&self, now: f64) -> f32 {
        if self.duration <= 0.0 {
            return self.to;
        }
        let t = ((now - self.start) / f64::from(self.duration)).clamp(0.0, 1.0) as f32;
        egui::lerp(self.from..=self.to, ease_out(t))
    }
}

/// Eases the value `id` to `target` in `duration` seconds; 0 jumps. A new target starts from where the value is, which
/// egui's eased animations don't: they swap curves when reversed, and jump. The first call starts at its target.
pub fn ease_to(ctx: &egui::Context, id: egui::Id, target: f32, duration: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let old = ctx.data(|d| d.get_temp::<Track>(id));
    let track = match old {
        Some(track) if track.to == target && duration > 0.0 => track,
        Some(track) => Track { from: track.at(now), to: target, start: now, duration },
        None => Track { from: target, to: target, start: now, duration: 0.0 },
    };
    ctx.data_mut(|d| d.insert_temp(id, track));
    let value = track.at(now);
    if value != target {
        ctx.request_repaint();
    }
    value
}

/// How far along something is that began at `start`, in egui's time, and takes `duration` seconds.
pub fn since(ctx: &egui::Context, start: f64, duration: f64) -> f32 {
    let t = ((ctx.input(|i| i.time) - start) / duration).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    ease_out(t as f32)
}

/// One pointer-triggered animation per control. Replacing the content cancels it.
#[derive(Clone, Copy)]
pub struct Transition {
    slot: egui::Id,
    content: egui::Id,
}

impl Transition {
    pub fn new(slot: egui::Id, content: egui::Id) -> Self {
        Self { slot, content }
    }

    pub fn single(id: egui::Id) -> Self {
        Self::new(id, id)
    }

    pub fn icon(self, ctx: &egui::Context, reduced: bool) -> (f32, f32) {
        let t = self.progress(ctx, if reduced { 0.08 } else { 0.12 }).unwrap_or(1.0);
        (t, if reduced { 1.0 } else { 0.95 + 0.05 * t })
    }

    pub fn start(self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| d.insert_temp(self.slot, (self.content, now)));
        ctx.request_repaint();
    }

    pub fn progress(self, ctx: &egui::Context, duration: f64) -> Option<f32> {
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
pub fn ease_out(x: f32) -> f32 {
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
    fn a_reversed_value_goes_on_from_where_it_is() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("panel");
        let at = |time, target, duration| {
            let mut value = 0.0;
            ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| value = ease_to(ui.ctx(), id, target, duration)).textures_delta.clear();
            value
        };
        assert_eq!(at(0.0, 0.0, 0.2), 0.0);
        assert_eq!(at(1.0, 1.0, 0.2), 0.0);
        let midway = at(1.1, 1.0, 0.2);
        assert!(midway > 0.9 && midway < 1.0);
        assert_eq!(at(1.1, 0.0, 0.15), midway, "no jump");
        let leaving = at(1.13, 0.0, 0.15);
        assert!(leaving < midway * 0.5, "and it leaves at once: {leaving}");
        assert_eq!(at(1.14, 0.0, 0.0), 0.0, "no time left skips the rest");
        assert_eq!(at(1.15, 0.0, 0.15), 0.0);
    }

    #[test]
    fn reduced_motion_can_be_turned_on_and_off() {
        let ctx = egui::Context::default();
        assert!(!reduced(&ctx));
        set_reduced(&ctx, true);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.set_theme(theme);
            assert!(reduced(&ctx));
        }
        set_reduced(&ctx, false);
        assert!(!reduced(&ctx));
    }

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
