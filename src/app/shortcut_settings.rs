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

const LABEL_WIDTH: f32 = 218.0;
const KEY_WIDTH: f32 = 72.0;

impl App {
    pub(crate) fn settings_shortcuts(&mut self, ui: &mut egui::Ui) {
        for (scope, title) in [(Scope::Player, tr("In the player")), (Scope::Pages, tr("On the other pages"))] {
            caption(ui, title);
            for action in Action::ALL.iter().copied().filter(|a| a.scope() == scope) {
                self.ui_shortcut(ui, action);
            }
            ui.add_space(6.0);
        }
        let any = Action::ALL.iter().any(|a| self.shortcuts.is_custom(*a));
        if ui.add_enabled_ui(any, |ui| small_button(ui, tr("Reset all"))).inner.clicked() {
            self.shortcut_edit = None;
            if let Err(e) = self.shortcuts.reset(&self.db) {
                report(&mut self.error, format!("saving shortcuts: {e:#}"));
            }
        }
        caption(ui, tr("Esc, Tab and Enter can't be changed, so there is always a way back and to every button. A focused button keeps Space and a focused slider the arrow keys. While you type, the player's shortcuts are off, and on the other pages only those with Ctrl run."));
    }

    fn ui_shortcut(&mut self, ui: &mut egui::Ui, action: Action) {
        let chord = self.shortcuts.key(action);
        // The key to give the action, if this frame chose one.
        let mut wanted = None;
        let shown = chord.map_or(tr("Not set").into(), Chord::label);
        // Where they don't fit in one row (a narrow window, a long translation) the key and its buttons go below the label.
        let narrow = {
            let width = |text: &str, font| ui.painter().layout_no_wrap(text.into(), font, Color32::WHITE).size().x;
            let buttons: f32 = [tr("Change"), tr("Clear"), tr("Reset")].iter().map(|t| width(t, egui::FontId::new(14.0, bold())) + 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x).sum();
            let label = width(action.label(), egui::FontId::proportional(15.0)).max(LABEL_WIDTH);
            let key = (width(&shown, egui::FontId::proportional(14.0)) + 20.0).max(KEY_WIDTH);
            // Each spacer is a widget too, with a gap of its own.
            ui.available_width() < label + key + buttons + 3.0 * ui.spacing().item_spacing.x
        };
        if narrow {
            field_label(ui, action.label());
        }
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            if !narrow {
                let l = field_label(ui, action.label());
                ui.add_space((LABEL_WIDTH - l.rect.width()).max(0.0));
            }
            if let Some(ShortcutEdit::Recording { action: a, refused, focused }) = &mut self.shortcut_edit
                && *a == action
            {
                let r = record_field(ui, action);
                if !std::mem::replace(focused, true) {
                    r.request_focus();
                    // The lock below only holds from the next frame on, and it must before the first key comes.
                    ui.ctx().request_repaint();
                }
                // It keeps every key, even those that move or drop the focus.
                ui.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
                let pressed = ui.input_mut(|i| take_key(&mut i.events));
                let cancel = small_button(ui, tr("Cancel")).clicked();
                match pressed {
                    _ if cancel || !r.has_focus() => self.shortcut_edit = None,
                    Some(Recorded::Cancel) => self.shortcut_edit = None,
                    Some(Recorded::Key(c)) if c.allowed() => wanted = Some(c),
                    Some(Recorded::Key(c)) => *refused = Some(c),
                    None => {}
                }
                return;
            }
            let r = if chord.is_some() { tag(ui, &shown) } else { muted(ui, shown.as_str()) };
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &shown));
            if !narrow {
                ui.add_space((KEY_WIDTH - r.rect.width()).max(0.0));
            }
            if small_button(ui, tr("Change")).accessible_name(trf!("Change the key for {action}", action = action.label())).clicked() {
                self.shortcut_edit = Some(ShortcutEdit::Recording { action, refused: None, focused: false });
            }
            let clear = ui.add_enabled_ui(chord.is_some(), |ui| small_button(ui, tr("Clear"))).inner;
            if clear.accessible_name(trf!("Clear the key for {action}", action = action.label())).clicked() {
                self.set_shortcuts(&[(action, None)]);
            }
            let reset = ui.add_enabled_ui(self.shortcuts.is_custom(action), |ui| small_button(ui, tr("Reset"))).inner;
            if reset.accessible_name(trf!("Reset the key for {action}", action = action.label())).clicked() {
                match action.default_key() {
                    Some(c) => wanted = Some(c),
                    None => self.set_shortcuts(&[(action, None)]),
                }
            }
        });
        if let Some(chord) = wanted {
            if self.shortcuts.holders(action, chord).is_empty() {
                self.set_shortcuts(&[(action, Some(chord))]);
            } else {
                self.shortcut_edit = Some(ShortcutEdit::Taken { action, chord });
            }
        }
        match self.shortcut_edit {
            Some(ShortcutEdit::Recording { action: a, refused: Some(c), .. }) if a == action => {
                error_caption(ui, trf!("{key} can't be a shortcut. Press another key, or Esc to cancel.", key = c.label()));
            }
            Some(ShortcutEdit::Taken { action: a, chord }) if a == action => {
                let holders = self.shortcuts.holders(action, chord);
                error_caption(ui, trf!("{key} is already the key for \"{action}\". Using it here leaves that without a key.", key = chord.label(), action = names(&holders)));
                ui.horizontal(|ui| {
                    if primary_button(ui, tr("Use it here")).clicked() {
                        let taken = holders.iter().map(|a| (*a, None));
                        self.set_shortcuts(&taken.chain([(action, Some(chord))]).collect::<Vec<_>>());
                    } else if small_button(ui, tr("Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.shortcut_edit = None;
                    }
                });
            }
            _ => {
                if let (Some(c), Some(other)) = (self.shortcuts.key(action), self.shortcuts.overruled_by(action)) {
                    error_caption(ui, trf!("Does nothing now: {key} is also the key for \"{action}\". Change or clear one of them.", key = c.label(), action = other.label()));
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

/// Where the new key shows up. Not a button: Space and Enter would click it.
fn record_field(ui: &mut egui::Ui, action: Action) -> egui::Response {
    let text = tr("Press a key…");
    let g = ui.painter().layout_no_wrap(text.into(), egui::FontId::proportional(14.0), ui.visuals().strong_text_color());
    let (_, rect) = ui.allocate_space(vec2((g.size().x + 24.0).max(KEY_WIDTH), 32.0));
    let r = ui.interact(rect, egui::Id::unique("record shortcut"), Sense::focusable_noninteractive());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{}: {text}", action.label())));
    ui.painter().rect_filled(rect, 8, tint(ui, 16));
    focus_ring(ui, &r, 8);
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
