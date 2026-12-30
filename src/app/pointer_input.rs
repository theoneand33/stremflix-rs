//! Mouse input as egui needs it to select text. egui looks at the pointer once per frame, so a press, the drag after it and its release
//! that arrive together (a quick drag, a slow frame) would select nothing, or miss the end of the drag.

use std::collections::HashMap;

use egui::{Event, ViewportId};

/// Spreads a drag over as many frames as egui needs to see it.
#[derive(Default)]
pub(crate) struct DragPacer {
    /// What waits for the next frame of each window.
    held: HashMap<ViewportId, Held>,
}

struct Held {
    events: Vec<Event>,
    /// How many events were let through before these, and egui's pass count then.
    after: usize,
    pass: u64,
}

impl DragPacer {
    /// Leaves in `input` what this frame may see. The rest, in order, comes with the next one, which is requested here.
    pub(crate) fn pace(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let id = input.viewport_id;
        let pass = ctx.cumulative_pass_nr_for(id);
        if let Some(held) = self.held.remove(&id) {
            // Without a pass in between (a minimized window), eframe hands in again what was let through, with the new events behind it.
            let at = if held.pass == pass { held.after.min(input.events.len()) } else { 0 };
            input.events.splice(at..at, held.events);
        }
        if let Some(after) = frame_end(&input.events) {
            self.held.insert(id, Held { events: input.events.split_off(after), after, pass });
            ctx.request_repaint_of(id);
        }
    }
}

/// Where the frame must end: before the pointer moves away from a press, and before a release that follows a move.
/// A click without movement stays whole.
fn frame_end(events: &[Event]) -> Option<usize> {
    let (mut pressed_at, mut moved) = (None, false);
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::PointerButton { pos, pressed: true, .. } => (pressed_at, moved) = (Some(*pos), false),
            Event::PointerButton { pressed: false, .. } if moved => return Some(i),
            Event::PointerMoved(pos) if pressed_at.is_some_and(|at| at != *pos) => return Some(i),
            Event::PointerMoved(_) => moved = pressed_at.is_none(),
            _ => {}
        }
    }
    None
}

/// Uses the double-click time set in Windows (500 ms by default) instead of egui's 300 ms.
#[cfg(windows)]
pub(crate) fn use_system_double_click_time(ctx: &egui::Context) {
    // SAFETY: takes no arguments and only reads a system setting.
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    ctx.options_mut(|o| o.input_options.max_double_click_delay = f64::from(ms) / 1000.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::text_field;
    use egui::{Pos2, pos2, vec2};

    const FROM: Pos2 = pos2(9.0, 12.0);
    const TO: Pos2 = pos2(290.0, 12.0);

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    /// The text selected in a field after `frames`, and whether the field took a click.
    fn select(frames: Vec<Vec<Event>>) -> (String, bool) {
        let (ctx, mut pacer) = (egui::Context::default(), DragPacer::default());
        let (mut text, mut id, mut clicked) = ("some words here".to_string(), egui::Id::NULL, false);
        for events in std::iter::once(vec![]).chain(frames).chain(vec![vec![]; 3]) {
            let mut input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
            pacer.pace(&ctx, &mut input);
            ctx.run_ui(input, |ui| {
                let r = text_field(ui, egui::TextEdit::singleline(&mut text).desired_width(300.0));
                (id, clicked) = (r.id, clicked || r.clicked());
            }).textures_delta.clear();
        }
        assert!(pacer.held.is_empty());
        let range = egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range());
        (range.map(|r| r.slice_str(&text).to_string()).unwrap_or_default(), clicked)
    }

    #[test]
    fn a_drag_selects_however_its_events_fall_into_frames() {
        let drag = [Event::PointerMoved(FROM), button(FROM, true), Event::PointerMoved(TO), button(TO, false)];
        // Bit n ends a frame after event n.
        for ends in 0..8 {
            let mut frames = vec![vec![]];
            for (n, event) in drag.iter().enumerate() {
                frames.last_mut().unwrap().push(event.clone());
                if ends & (1 << n) != 0 {
                    frames.push(vec![]);
                }
            }
            assert_eq!(select(frames).0, "some words here", "{ends:03b}");
        }
    }

    #[test]
    fn events_keep_their_order_when_a_frame_is_not_drawn() {
        let (ctx, mut pacer) = (egui::Context::default(), DragPacer::default());
        let drag = [button(FROM, true), Event::PointerMoved(TO), button(TO, false)];
        let mut input = egui::RawInput { events: drag.to_vec(), ..Default::default() };
        pacer.pace(&ctx, &mut input);
        assert_eq!(input.events, drag[..1]);
        // eframe keeps the input of a frame it didn't draw, and adds the new events to it.
        input.events.push(Event::PointerGone);
        let mut seen = vec![];
        for _ in 0..3 {
            pacer.pace(&ctx, &mut input);
            seen.append(&mut input.events.clone());
            ctx.run_ui(std::mem::take(&mut input), |_| {}).textures_delta.clear();
        }
        assert_eq!(seen, [&drag[..], &[Event::PointerGone]].concat());
    }

    #[test]
    fn a_click_within_a_frame_stays_a_click() {
        assert_eq!(select(vec![vec![Event::PointerMoved(FROM), button(FROM, true), button(FROM, false)]]), (String::new(), true));
        assert_eq!(frame_end(&[button(FROM, true), Event::PointerMoved(FROM), button(FROM, false)]), None);
    }
}
