//! Settings > Keyboard shortcuts: every action with its key, to change, clear or reset it.

use crate::*;

/// The shortcut being changed.
pub(crate) enum ShortcutEdit {
    /// Waiting for the new key of `action`. `refused` is the last one pressed, if it can't be used.
    Recording { action: Action, refused: Option<Chord>, focused: bool },
    /// `chord` belongs to other actions: the user decides who gets it.
    Taken { action: Action, chord: Chord },
}

/// What a key press does to a recording.
enum Recorded {
    Cancel,
    Key(Chord),
}

const KEY_WIDTH: f32 = 72.0;
/// Side of a row's icon buttons, and the space between them.
const ICON: f32 = 30.0;
const GAP: f32 = 8.0;

impl App {
    pub(crate) fn settings_shortcuts(&mut self, ui: &mut egui::Ui) {
        for (scope, title) in [(Scope::Player, tr("In the player")), (Scope::Pages, tr("On the other pages"))] {
            group(ui, Some(title), |g| {
                for action in Action::ALL.iter().copied().filter(|a| a.scope() == scope) {
                    self.ui_shortcut(g, action);
                }
            });
        }
        let any = Action::ALL.iter().any(|a| self.shortcuts.is_custom(*a));
        if confirm_button(ui, tr("Reset all"), tr("Reset all shortcuts?"), any, None) {
            self.shortcut_edit = None;
            if let Err(e) = self.shortcuts.reset(&self.db) {
                report(&mut self.error, format!("saving shortcuts: {e:#}"));
            }
        }
        caption(ui, tr("Esc, Tab and Enter can't be changed, so there is always a way back and to every button. A focused button keeps Space and a focused slider the arrow keys. While you type, the player's shortcuts are off, and on the other pages only those with Ctrl run."));
    }

    fn ui_shortcut(&mut self, g: &mut Group, action: Action) {
        let chord = self.shortcuts.key(action);
        // The key to give the action, if this frame chose one.
        let mut wanted = None;
        if let Some(ShortcutEdit::Recording { action: a, refused, focused }) = &mut self.shortcut_edit
            && *a == action
        {
            let width = record_width(g.ui()) + GAP + small_button_width(g.ui(), tr("Cancel"));
            let end = g.row(action.label(), vec2(width, SMALL), |ui, _| {
                let r = record_field(ui, action);
                if !std::mem::replace(focused, true) {
                    r.request_focus();
                    // The lock below only holds from the next frame on, and it must before the first key comes.
                    ui.ctx().request_repaint();
                }
                // It keeps every key, even those that move or drop the focus.
                ui.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
                let pressed = ui.input_mut(|i| take_key(&mut i.events));
                let cancel = secondary_button(ui, tr("Cancel")).clicked();
                match pressed {
                    _ if cancel || !r.has_focus() => return true,
                    Some(Recorded::Cancel) => return true,
                    Some(Recorded::Key(c)) if c.allowed() => wanted = Some(c),
                    Some(Recorded::Key(c)) => *refused = Some(c),
                    None => {}
                }
                false
            });
            if end {
                self.shortcut_edit = None;
            }
        } else {
            let shown = chord.map_or(tr("Not set").into(), Chord::label);
            let key = key_cap_width(g.ui(), &shown);
            g.row(action.label(), vec2(key + 3.0 * (GAP + ICON), SMALL), |ui, _| {
                key_cap(ui, &shown, chord.is_some());
                let label = action.label();
                if icon_button(ui, icons::PENCIL, &trf!("Change the key for {action}", action = label), true).clicked() {
                    self.shortcut_edit = Some(ShortcutEdit::Recording { action, refused: None, focused: false });
                }
                if icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, &trf!("Reset the key for {action}", action = label), self.shortcuts.is_custom(action)).clicked() {
                    match action.default_key() {
                        Some(c) => wanted = Some(c),
                        None => self.set_shortcuts(&[(action, None)]),
                    }
                }
                if icon_button(ui, icons::X, &trf!("Clear the key for {action}", action = label), chord.is_some()).clicked() {
                    self.set_shortcuts(&[(action, None)]);
                }
            });
        }
        if let Some(chord) = wanted {
            if self.shortcuts.holders(action, chord).is_empty() {
                self.set_shortcuts(&[(action, Some(chord))]);
            } else {
                self.shortcut_edit = Some(ShortcutEdit::Taken { action, chord });
            }
        }
        match self.shortcut_edit {
            Some(ShortcutEdit::Recording { action: a, refused: Some(c), .. }) if a == action => {
                g.under(|ui| error_caption(ui, trf!("{key} can't be a shortcut. Press another key, or Esc to cancel.", key = c.label())));
            }
            Some(ShortcutEdit::Taken { action: a, chord }) if a == action => {
                let holders = self.shortcuts.holders(action, chord);
                g.under(|ui| {
                    error_caption(ui, trf!("{key} is already the key for \"{action}\". Using it here leaves that without a key.", key = chord.label(), action = names(&holders)));
                    ui.horizontal(|ui| {
                        if primary_button(ui, tr("Use it here")).clicked() {
                            let taken = holders.iter().map(|a| (*a, None));
                            self.set_shortcuts(&taken.chain([(action, Some(chord))]).collect::<Vec<_>>());
                        } else if secondary_button(ui, tr("Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            self.shortcut_edit = None;
                        }
                    });
                });
            }
            _ => {
                if let (Some(c), Some(other)) = (self.shortcuts.key(action), self.shortcuts.overruled_by(action)) {
                    g.under(|ui| error_caption(ui, trf!("Does nothing now: {key} is also the key for \"{action}\". Change or clear one of them.", key = c.label(), action = other.label())));
                }
            }
        }
    }

    /// Store these keys. Ends any change under way, whose question may no longer hold.
    fn set_shortcuts(&mut self, changes: &[(Action, Option<Chord>)]) {
        self.shortcut_edit = None;
        if let Err(e) = self.shortcuts.change(&self.db, changes) {
            report(&mut self.error, format!("saving shortcuts: {e:#}"));
        }
    }
}

fn names(actions: &[Action]) -> String {
    actions.iter().map(|a| a.label()).collect::<Vec<_>>().join(", ")
}

fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.into(), KEY_FONT, Color32::PLACEHOLDER).size().x
}

const KEY_FONT: egui::FontId = egui::FontId::proportional(14.0);

fn key_cap_width(ui: &egui::Ui, text: &str) -> f32 {
    (text_width(ui, text) + 21.6).ceil().max(30.0)
}

/// The action's key, drawn like one; plain weak text if it has none.
fn key_cap(ui: &mut egui::Ui, text: &str, set: bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(key_cap_width(ui, text), 30.0), Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    let color = if set { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
    if set {
        let dark = ui.visuals().dark_mode;
        let (fill, light) = if dark { (DARK_BUTTON[0], 64) } else { (Color32::from_gray(228), 230) };
        ui.painter().add(Surface { fill: [fill; 2], rim: tint(ui, 30), depth: Depth::raised(light), dark }.shape(ui.ctx(), rect, 15.0));
    }
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, KEY_FONT, color);
}

fn record_width(ui: &egui::Ui) -> f32 {
    (text_width(ui, tr("Press a key…")) + 24.0).max(KEY_WIDTH)
}

/// Where the new key shows up. Not a button: Space and Enter would click it.
fn record_field(ui: &mut egui::Ui, action: Action) -> egui::Response {
    let text = tr("Press a key…");
    let g = ui.painter().layout_no_wrap(text.into(), KEY_FONT, ui.visuals().strong_text_color());
    let (_, rect) = ui.allocate_space(vec2(record_width(ui), SMALL));
    let r = ui.interact(rect, egui::Id::unique("record shortcut"), Sense::focusable_noninteractive());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{}: {text}", action.label())));
    ui.painter().rect_filled(rect, 16, tint(ui, 16));
    focus_ring(ui, &r, 16);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, Color32::PLACEHOLDER);
    r
}

/// Takes all keyboard input, so the key being recorded does nothing else, and returns the first key pressed.
/// Not a repeat: the key that pressed the button may still be down.
fn take_key(events: &mut Vec<egui::Event>) -> Option<Recorded> {
    use egui::{Event, Key, Modifiers};
    let mut first = None;
    events.retain(|e| {
        let found = match e {
            Event::Key { key: Key::Escape, pressed: true, repeat: false, .. } => Some(Recorded::Cancel),
            Event::Key { key, pressed: true, repeat: false, modifiers, .. } if !is_modifier(*key) => Some(Recorded::Key(Chord::new(*key, *modifiers))),
            Event::Key { pressed: true, .. } | Event::Text(_) => None,
            // What the window system makes of Ctrl+C, X and V.
            Event::Copy => Some(Recorded::Key(Chord::new(Key::C, Modifiers::COMMAND))),
            Event::Cut => Some(Recorded::Key(Chord::new(Key::X, Modifiers::COMMAND))),
            Event::Paste(_) => Some(Recorded::Key(Chord::new(Key::V, Modifiers::COMMAND))),
            _ => return true,
        };
        first = first.take().or(found);
        false
    });
    first
}
