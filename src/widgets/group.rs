//! A card of settings: every row has its label and note on the left and its control on the right edge.

use super::*;

/// Widest a card gets; its longest notes are still easy to read.
const WIDTH: f32 = 720.0;
/// Between the card's edge and its rows.
const PAD: f32 = 18.0;
const ROW: f32 = 48.0;
/// Width of a text field, with its button if it has one.
const FIELD: f32 = 340.0;
/// Between a label and its control.
const GAP: f32 = 20.0;
/// A label narrower than this moves above its control.
const MIN_LABEL: f32 = 120.0;

/// What a row says: a label, or a `(label, note)` pair.
#[derive(Clone, Copy)]
pub struct Text<'a> {
    label: &'a str,
    note: Option<&'a str>,
    dim: bool,
}

impl Text<'_> {
    /// Grayed when `dim`, for something hidden or off.
    pub fn dimmed(self, dim: bool) -> Self {
        Self { dim, ..self }
    }
}

impl<'a> From<&'a str> for Text<'a> {
    fn from(label: &'a str) -> Self {
        Self { label, note: None, dim: false }
    }
}

impl<'a> From<(&'a str, &'a str)> for Text<'a> {
    fn from((label, note): (&'a str, &'a str)) -> Self {
        Self { label, note: Some(note), dim: false }
    }
}

/// The rows of a [`group`], divided by hairlines.
pub struct Group<'u> {
    ui: &'u mut egui::Ui,
    empty: bool,
}

/// Where a row's parts go.
struct Line {
    response: egui::Response,
    label: Arc<egui::Galley>,
    note: Option<Arc<egui::Galley>>,
    label_at: egui::Pos2,
    note_at: egui::Pos2,
    control: egui::Rect,
}

/// A card of settings under an optional title.
pub fn group<R>(ui: &mut egui::Ui, title: Option<&str>, add: impl FnOnce(&mut Group) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.set_max_width(ui.available_width().min(WIDTH));
        if let Some(title) = title {
            ui.add_space(8.0);
            ui.label(heading_text(ui, title, 14.0));
            ui.add_space(12.0);
        }
        let backing = ui.painter().add(egui::Shape::Noop);
        let card = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(PAD as i8, 2)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(&mut Group { ui, empty: true })
        });
        ui.painter().set(backing, pane(ui, card.response.rect, 24.0));
        ui.add_space(20.0);
        card.inner
    })
    .inner
}

impl Group<'_> {
    fn divide(&mut self) {
        if !std::mem::replace(&mut self.empty, false) {
            let (x, y) = (self.ui.max_rect().x_range(), self.ui.cursor().top());
            self.ui.painter().hline(x, y, egui::Stroke::new(1.0, tint(self.ui, 16)));
        }
    }

    fn line(&mut self, text: Text, control: egui::Vec2, sense: Sense) -> Line {
        self.divide();
        let ui = &mut *self.ui;
        let width = ui.available_width();
        let stacked = control.x > 0.0 && width - control.x - GAP < MIN_LABEL;
        let wrap = if stacked { width } else { width - control.x - GAP };
        let (ink, weak) = (ui.visuals().text_color(), ui.visuals().weak_text_color());
        let label = ui.painter().layout(text.label.to_owned(), egui::FontId::proportional(15.0), if text.dim { weak } else { ink }, wrap);
        let note = text.note.map(|n| {
            let mut job = egui::text::LayoutJob::simple(n.to_owned(), egui::FontId::proportional(13.0), weak, wrap);
            job.sections[0].format.line_height = Some(18.0);
            ui.painter().layout_job(job)
        });
        let words = label.size().y + note.as_ref().map_or(0.0, |n| 4.0 + n.size().y);
        let height = if stacked { words + control.y + 34.0 } else { (words + 24.0).max(control.y + 16.0).max(ROW) };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let top = if stacked { rect.top() + 12.0 } else { rect.center().y - words / 2.0 };
        let control = if stacked {
            egui::Rect::from_min_size(pos2(rect.left(), rect.bottom() - 12.0 - control.y), vec2(control.x.min(width), control.y))
        } else {
            egui::Rect::from_min_size(pos2(rect.right() - control.x, rect.center().y - control.y / 2.0), control)
        };
        let label_at = pos2(rect.left(), top);
        Line { response, note_at: label_at + vec2(0.0, label.size().y + 4.0), label, note, label_at, control }
    }

    /// A row with a control of `size`, which `add` fills from the left; it gets the label's id for `labelled_by`.
    pub fn row<'a, R>(&mut self, text: impl Into<Text<'a>>, size: egui::Vec2, add: impl FnOnce(&mut egui::Ui, egui::Id) -> R) -> R {
        let line = self.line(text.into(), size, Sense::hover());
        let ui = &mut *self.ui;
        let at = |min, galley: &egui::Galley| UiBuilder::new().max_rect(egui::Rect::from_min_size(min, galley.size()));
        let label = ui.scope_builder(at(line.label_at, &line.label), |ui| ui.label(line.label).id).inner;
        if let Some(note) = line.note {
            ui.scope_builder(at(line.note_at, &note), |ui| ui.label(note));
        }
        let r = ui.scope_builder(UiBuilder::new().max_rect(line.control).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.spacing_mut().interact_size.y = SMALL;
            add(ui, label)
        });
        // The label and control moved the cursor to their own bottoms.
        ui.advance_cursor_after_rect(line.response.rect);
        r.inner
    }

    /// More about the row above, such as why its value is refused.
    pub fn under<R>(&mut self, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        let r = self.ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            add(ui)
        });
        self.ui.add_space(12.0);
        r.inner
    }

    /// A row without a label, laid out by `add`.
    pub fn free<R>(&mut self, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        self.divide();
        self.ui.add_space(12.0);
        self.under(add)
    }

    /// Text about several of the rows above.
    pub fn note(&mut self, text: impl Into<String>) {
        self.free(|ui| caption(ui, text));
    }

    /// The row's text and an on/off switch; all of the row toggles it.
    pub fn switch<'a>(&mut self, text: impl Into<Text<'a>>, on: &mut bool) -> egui::Response {
        let text = text.into();
        let mut line = self.line(text, SWITCH, Sense::click());
        let (ui, r) = (&*self.ui, &mut line.response);
        if r.clicked() {
            *on = !*on;
            r.mark_changed();
        }
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, text.label));
        if let Some(note) = text.note {
            ui.ctx().accesskit_node_builder(r.id, |n| n.set_description(note));
        }
        let around = r.rect.expand2(vec2(10.0, -3.0));
        if r.hovered() {
            ui.painter().rect_filled(around, 20, tint(ui, 10));
        }
        if r.has_focus() {
            ui.painter().rect_stroke(around, 20, egui::Stroke::new(2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
        }
        ui.painter().galley(line.label_at, line.label, Color32::PLACEHOLDER);
        if let Some(note) = line.note {
            ui.painter().galley(line.note_at, note, Color32::PLACEHOLDER);
        }
        switch(ui, r.id, line.control, *on);
        line.response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// Dropdown over `(name, value)` choices; a value not listed shows as "Custom". True when one is picked.
    pub fn combo<'a, T: Clone + PartialEq>(&mut self, text: impl Into<Text<'a>>, value: &mut T, choices: &[(&str, T)]) -> bool {
        let text = text.into();
        let shown = choices.iter().find(|c| c.1 == *value).map_or(tr("Custom"), |c| c.0);
        let width = dropdown_width(self.ui, shown);
        self.row(text, vec2(width, SMALL), |ui, _| {
            let mut changed = false;
            ui.spacing_mut().combo_width = width;
            dropdown(ui, text.label, text.label, shown, |ui| {
                for (name, v) in choices {
                    changed |= option_value(ui, value, v.clone(), name).changed();
                }
            });
            changed
        })
    }

    /// `− value +`; returns -1, 0 or 1.
    pub fn stepper<'a>(&mut self, text: impl Into<Text<'a>>, value: &str) -> i32 {
        let text = text.into();
        let width = small_button_width(self.ui, "−") + STEPPER_VALUE + small_button_width(self.ui, "+") + 16.0;
        self.row(text, vec2(width, SMALL), |ui, _| {
            // From the right, so the last button ends on the card's edge whatever the glyphs measure.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| steps(ui, text.label, value)).inner
        })
    }

    /// A color dot per `(name, hex)` choice.
    pub fn swatches<'a>(&mut self, text: impl Into<Text<'a>>, choices: &[(&str, &str)], selected: &mut usize) {
        self.row(text, vec2(choices.len() as f32 * 38.0 - 8.0, 30.0), |ui, _| {
            for (i, (name, hex)) in choices.iter().enumerate() {
                if swatch(ui, name, Color32::from_hex(hex).unwrap_or(Color32::WHITE), *selected == i).clicked() {
                    *selected = i;
                }
            }
        })
    }

    /// Room for a text field; `add` gets the label's id for `labelled_by`.
    pub fn field<'a, R>(&mut self, text: impl Into<Text<'a>>, add: impl FnOnce(&mut egui::Ui, egui::Id) -> R) -> R {
        self.row(text, vec2(FIELD, SMALL), add)
    }

    /// Text field and its action button.
    /// True when the button is pressed, or Enter in the field, with non-blank text (any text if `allow_blank`).
    pub fn form<'a>(&mut self, text: impl Into<Text<'a>>, value: &mut String, hint: &str, action: &str, allow_blank: bool) -> bool {
        self.field(text, |ui, l| {
            let (r, go) = action_field(ui, value, hint, action, None, allow_blank);
            r.labelled_by(l);
            go
        })
    }

    /// A row that is only a button, at its right edge.
    pub fn button<'a>(&mut self, text: impl Into<Text<'a>>, button: Button) -> egui::Response {
        let width = small_button_width(self.ui, button.label);
        self.row(text, vec2(width, SMALL), |ui, _| button.show(ui))
    }

    pub fn ui(&self) -> &egui::Ui {
        self.ui
    }
}

/// Sheet under a card or the list of sections, sunk into the page, with light along its top edge on the dark theme.
pub fn pane(ui: &egui::Ui, rect: egui::Rect, radius: f32) -> egui::Shape {
    /// The light fades out this far from the corners.
    const INSET: f32 = 16.0;
    let dark = ui.visuals().dark_mode;
    let (fill, rim, light) = if dark { (Color32::from_white_alpha(10), Color32::from_white_alpha(20), Color32::from_white_alpha(70)) } else { (Color32::WHITE, Color32::from_black_alpha(26), Color32::TRANSPARENT) };
    let sheet = Surface { fill: [fill; 2], rim, depth: Depth::Sunken { light: 38 }, dark }.shape(ui.ctx(), rect, radius);
    let (left, right, mid) = (rect.left() + INSET, rect.right() - INSET, rect.center().x);
    let mut edge = egui::Mesh::default();
    for (x, color) in [(left, Color32::TRANSPARENT), (mid, light), (right, Color32::TRANSPARENT)] {
        edge.colored_vertex(pos2(x, rect.top()), color);
        edge.colored_vertex(pos2(x, rect.top() + 1.0), color);
    }
    for i in [0, 2] {
        edge.add_triangle(i, i + 1, i + 2);
        edge.add_triangle(i + 1, i + 2, i + 3);
    }
    egui::Shape::Vec(vec![sheet, egui::Shape::mesh(edge)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rects `add` returns, on a card in a window `width` wide.
    fn laid_out(width: f32, mut add: impl FnMut(&mut Group) -> Vec<egui::Rect>) -> (Vec<egui::Rect>, egui::Rect) {
        let (ctx, mut rects, mut card) = (egui::Context::default(), vec![], egui::Rect::NOTHING);
        install_fonts(&ctx);
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0))), ..Default::default() };
            ctx.run_ui(input, |ui| {
                rects = group(ui, None, |g| {
                    let rects = add(g);
                    card = g.ui.min_rect();
                    rects
                });
            }).drop_without_applying_deltas();
        }
        (rects, card)
    }

    #[test]
    fn controls_of_every_kind_end_on_one_edge() {
        let (mut text, mut value) = (String::new(), 7u32);
        let (rects, card) = laid_out(1000.0, |g| {
            let field = g.field("Address", |ui, _| text_field(ui, egui::TextEdit::singleline(&mut text).desired_width(ui.available_width())).rect);
            let action = g.field("File", |ui, _| {
                action_field(ui, &mut text, "", "Import", None, false);
                ui.min_rect()
            });
            let button = g.button("Data", Button::secondary("Export")).rect;
            let mut menu = |shown: &str| {
                let width = dropdown_width(g.ui, shown);
                g.row("Limit", vec2(width, SMALL), |ui, _| {
                    ui.spacing_mut().combo_width = width;
                    dropdown(ui, shown, "Limit", shown, |_| ()).response.rect
                })
            };
            let menus = [menu("Off"), menu("A choice too long for the usual width")];
            vec![field, action, button, menus[0], menus[1], g.switch("On", &mut true).rect]
        });
        for r in rects {
            assert!((r.right() - card.right()).abs() < 1.5, "{r:?} in {card:?}");
        }
        laid_out(1000.0, |g| {
            assert!(!g.combo("Limit", &mut value, &[("Off", 0)]));
            vec![]
        });
        assert_eq!(value, 7, "a value that isn't listed stays");
    }

    #[test]
    fn a_narrow_card_puts_the_control_under_its_label() {
        let field = |g: &mut Group| {
            let mut rects = vec![];
            g.field("Address", |ui, l| rects.extend([ui.ctx().read_response(l).map_or(egui::Rect::NOTHING, |r| r.rect), ui.max_rect()]));
            rects
        };
        let (wide, _) = laid_out(900.0, field);
        assert!(wide[0].right() <= wide[1].left() && wide[0].y_range().intersects(wide[1].y_range()), "{wide:?}");
        let (narrow, card) = laid_out(400.0, field);
        assert!(narrow[0].bottom() <= narrow[1].top() && narrow[1].right() <= card.right() + 1.0, "{narrow:?}");
    }

    #[test]
    fn a_long_note_makes_its_row_taller_and_stays_off_the_switch() {
        let note = "word ".repeat(80);
        let (rects, _) = laid_out(700.0, |g| vec![g.switch("On", &mut true).rect, g.switch(("On", &*note), &mut true).rect]);
        assert_eq!(rects[0].height(), ROW);
        assert!(rects[1].height() > 2.0 * ROW && rects[1].top() >= rects[0].bottom());
    }
}
