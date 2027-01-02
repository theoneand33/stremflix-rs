//! Reusable egui widgets and the app's theme. Nothing here knows about the app's state or
//! addon types: screens in `main.rs` compose these and own what they mean.

use eframe::egui;
use egui::{Align, Color32, Layout, RichText, Sense, UiBuilder, layers::ShapeIdx, pos2, vec2};
use std::sync::Arc;
use stremflix_rs::i18n::{mark, tr};
use stremflix_rs::trf;

mod backdrop;
mod group;
mod material;
pub mod motion;
pub use group::{Group, Text, group, pane};
pub use material::{Depth, Surface, dark_panel, floating, panel, relief, rim};

/// Dark palette (warm "stone" grays): page, raised surface, hairline border, card year text.
pub const BG: Color32 = Color32::from_rgb(12, 10, 9);
pub const RAISED: Color32 = Color32::from_rgb(28, 25, 23);
pub const MUTED: Color32 = Color32::from_rgb(138, 131, 126);
/// Text that stands back from the white titles: menu rows, card titles, dialogs.
pub const SOFT: Color32 = Color32::from_rgb(231, 229, 228);
/// Fill of egui's own dark buttons and the key caps, and the hovered shade.
pub const DARK_BUTTON: [Color32; 2] = [Color32::from_rgb(41, 40, 46), Color32::from_rgb(58, 56, 64)];
/// Text and icons on the dark buttons.
const WARM_WHITE: Color32 = Color32::from_rgb(255, 241, 225);
/// Height of the floating header; pages without a full-bleed banner start below it.
pub const HEADER_H: f32 = 64.0;

/// Validation and failure text.
pub const ERROR: Color32 = Color32::from_rgb(230, 90, 90);
/// Selectable accent colors; the first is the logo's purple.
pub const ACCENTS: [(&str, Color32); 4] = [
    (mark("Purple"), Color32::from_rgb(124, 58, 237)),
    (mark("Blue"), Color32::from_rgb(37, 120, 235)),
    (mark("Green"), Color32::from_rgb(30, 160, 90)),
    (mark("Orange"), Color32::from_rgb(230, 120, 20)),
];
/// The accent color [`apply_theme`] set.
pub fn accent(ctx: &egui::Context) -> Color32 {
    ctx.style_of(ctx.theme()).visuals.selection.bg_fill
}
/// Index of the saved accent name; unknown or missing falls back to the default.
pub fn accent_index(name: &str) -> usize {
    ACCENTS.iter().position(|a| a.0 == name).unwrap_or(0)
}
/// The app logo as a texture, decoded and downscaled once per context (the source PNG is 512px).
pub fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("app-logo");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("bundled icon is a valid PNG").resize(128, 128, image::imageops::FilterType::Lanczos3).to_rgba8();
    let tex = ctx.load_texture("app-logo", egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()), egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}
/// Strong text color at `alpha`: a hover/fill wash that reads on both themes.
pub fn tint(ui: &egui::Ui, alpha: u8) -> Color32 {
    let c = ui.visuals().strong_text_color();
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}
/// Text of menus and dialogs.
pub fn soft(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { SOFT } else { ui.visuals().text_color() }
}
/// Fill where a picture is missing: a card without a poster, a cast member, a backdrop.
pub fn blank_fill(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { RAISED } else { Color32::from_gray(225) }
}
/// Dark background of the player's floating panels and buttons.
pub fn surface(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(24, 24, 28, alpha)
}
/// Applies the theme and accent to egui; the player menu keeps the dark visuals.
pub fn apply_theme(ctx: &egui::Context, light: bool, accent: Color32) {
    for (theme, is_light) in [(egui::Theme::Dark, false), (egui::Theme::Light, true)] {
        let mut v = if is_light { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = if is_light { Color32::from_gray(245) } else { BG };
        v.window_fill = if is_light { v.panel_fill } else { RAISED };
        v.window_stroke = egui::Stroke::new(1.0, if is_light { Color32::from_gray(215) } else { Color32::from_white_alpha(30) });
        v.popup_shadow = egui::Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(if is_light { 45 } else { 150 }) };
        v.extreme_bg_color = if is_light { Color32::WHITE } else { RAISED };
        v.selection.bg_fill = accent;
        // Text on the accent: egui's own color is a blue that vanishes on it.
        v.selection.stroke = egui::Stroke::new(1.0, Color32::WHITE);
        v.menu_corner_radius = (MENU_RADIUS as u8).into();
        if !is_light {
            // Keep the old dark palette: egui's defaults are dimmer than the grays used before theming.
            v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(214, 211, 209);
            v.weak_text_color = Some(Color32::from_rgb(168, 162, 158));
        } else {
            v.weak_text_color = Some(Color32::from_gray(95));
        }
        // Netflix-style flat buttons: no outline or grow on hover, gray that dims when hovered.
        let w = &mut v.widgets;
        let grays = if is_light { [215, 200, 185, 200].map(Color32::from_gray) } else { [DARK_BUTTON[0], DARK_BUTTON[1], RAISED, DARK_BUTTON[1]] };
        for (st, gray) in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open].into_iter().zip(grays) {
            (st.weak_bg_fill, st.bg_stroke, st.corner_radius, st.expansion) = (gray, egui::Stroke::NONE, 4.into(), 0.0);
            st.fg_stroke.color = if is_light { Color32::BLACK } else { Color32::WHITE };
        }
        ctx.set_visuals_of(theme, v);
        ctx.style_mut_of(theme, |s| {
            s.spacing.button_padding = vec2(14.0, 6.0);
            s.spacing.menu_margin = egui::Margin::same(6);
        });
    }
    ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
}

/// Phosphor Fill weight (same codepoints as Bold), for the icons drawn solid.
pub fn fill() -> egui::FontFamily {
    egui::FontFamily::Name("Phosphor-Fill".into())
}

/// Icons drawn solid.
const SOLID: [&str; 13] = [icons::PLAY, icons::PAUSE, icons::GEAR, icons::PUZZLE_PIECE, icons::PENCIL, icons::EYE, icons::EYE_SLASH, icons::QUESTION, icons::PICTURE_IN_PICTURE, icons::SPEAKER_HIGH, icons::SPEAKER_X, icons::SUBTITLES, icons::CHAT_CIRCLE_TEXT];

/// The weight `icon` is drawn in.
pub fn icon_font(icon: &str, size: f32) -> egui::FontId {
    egui::FontId::new(size, if SOLID.contains(&icon) { fill() } else { phosphor() })
}

/// Phosphor's Bold weight alone. Inter has its own glyphs at some Phosphor codepoints (e.g. ARROW_LEFT), so icons must not go through Inter.
pub fn phosphor() -> egui::FontFamily {
    egui::FontFamily::Name("Phosphor".into())
}

/// Bold weight of the UI font (egui's `strong()` only brightens the color).
pub fn bold() -> egui::FontFamily {
    egui::FontFamily::Name("bold".into())
}

/// Phosphor codepoints used by the UI.
pub mod icons {
    pub const ARROW_LEFT: &str = "\u{E058}";
    pub const ARROW_COUNTER_CLOCKWISE: &str = "\u{E038}";
    pub const ARROWS_IN: &str = "\u{E09A}";
    pub const ARROWS_OUT: &str = "\u{E0A2}";
    pub const CARET_DOWN: &str = "\u{E136}";
    pub const CARET_LEFT: &str = "\u{E138}";
    pub const CARET_LINE_LEFT: &str = "\u{E132}";
    pub const CARET_LINE_RIGHT: &str = "\u{E130}";
    pub const CARET_RIGHT: &str = "\u{E13A}";
    pub const CARET_UP: &str = "\u{E13C}";
    pub const CHAT_CIRCLE_TEXT: &str = "\u{E16E}";
    pub const CHECK: &str = "\u{E182}";
    pub const MAGNIFYING_GLASS: &str = "\u{E30C}";
    pub const PAUSE: &str = "\u{E39E}";
    pub const PENCIL: &str = "\u{E3B4}";
    pub const PICTURE_IN_PICTURE: &str = "\u{E64C}";
    pub const PLAY: &str = "\u{E3D0}";
    pub const PLUS: &str = "\u{E3D4}";
    pub const LIST_PLUS: &str = "\u{E2F8}";
    pub const PUZZLE_PIECE: &str = "\u{E596}";
    pub const QUESTION: &str = "\u{E3E8}";
    pub const QUEUE: &str = "\u{E6AC}";
    pub const SHUFFLE: &str = "\u{E422}";
    pub const SIGN_IN: &str = "\u{E428}";
    pub const SIGN_OUT: &str = "\u{E42A}";
    pub const STAR: &str = "\u{E46A}";
    pub const SKIP_FORWARD: &str = "\u{E5A6}";
    pub const SPEAKER_HIGH: &str = "\u{E44A}";
    pub const SPEAKER_X: &str = "\u{E45C}";
    pub const SUBTITLES: &str = "\u{E1A8}";
    pub const WAVEFORM: &str = "\u{E802}";
    pub const EYE: &str = "\u{E220}";
    pub const EYE_SLASH: &str = "\u{E224}";
    pub const LIST: &str = "\u{E2F0}";
    pub const GEAR: &str = "\u{E270}";
    pub const SCREENCAST: &str = "\u{E404}";
    pub const X: &str = "\u{E4F6}";
}

/// Inter (OFL) as the UI font: the closest free match to Netflix Sans, which is proprietary.
/// egui's default fonts stay as fallbacks for symbols and emoji.
pub fn install_fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    for (name, bytes) in [("Inter", &include_bytes!("../assets/fonts/Inter-Regular.ttf")[..]), ("Inter-Bold", &include_bytes!("../assets/fonts/Inter-Bold.ttf")[..])] {
        f.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    // Phosphor icons (MIT), in the Bold weight. Kept as the last fallback: it also maps a-z for ligatures.
    f.font_data.insert("Phosphor".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Phosphor-Bold.ttf"))));
    f.families.insert(phosphor(), vec!["Phosphor".into()]);
    f.families.get_mut(&egui::FontFamily::Proportional).unwrap().push("Phosphor".into());
    f.font_data.insert("Phosphor-Fill".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Phosphor-Fill.ttf"))));
    f.families.insert(fill(), vec!["Phosphor-Fill".into()]);
    let fallback = f.families[&egui::FontFamily::Proportional].clone();
    f.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "Inter".into());
    f.families.insert(bold(), std::iter::once("Inter-Bold".into()).chain(fallback).collect());
    ctx.set_fonts(f);
}

// Text

pub fn heading_text(ui: &egui::Ui, text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).strong().family(bold()).color(ui.visuals().strong_text_color())
}

/// Top-level title on pages without a backdrop.
pub fn browse_heading(ui: &mut egui::Ui, title: impl Into<String>) -> egui::Response {
    ui.add_space(24.0);
    let r = ui.label(heading_text(ui, title, 30.0));
    ui.add_space(20.0);
    r
}

/// Heading of a title's Streams/Episodes block.
pub fn page_heading(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let t = heading_text(ui, text, 24.0);
    ui.label(t)
}

/// Scrolls the page so `rect` starts just under the floating header, which covers the top of the scroll area.
pub fn scroll_below_header(ui: &egui::Ui, rect: egui::Rect) {
    ui.scroll_to_rect(rect.with_min_y(rect.top() - HEADER_H - 8.0), Some(Align::TOP));
}

/// Heading of a section; see `row_title` for one that also sets the space around it.
pub fn section_heading(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let t = heading_text(ui, text, 20.0);
    ui.label(t)
}

/// Heading of a poster row: medium-size, soft white, spaced apart from what comes before it.
pub fn row_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(30.0);
    let c = if ui.visuals().dark_mode { SOFT } else { ui.visuals().strong_text_color() };
    ui.label(RichText::new(title).size(18.0).color(c));
    ui.add_space(10.0);
}

/// Secondary line of explanation or status.
pub fn caption(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let c = ui.visuals().weak_text_color();
    ui.scope(|ui| {
        // Capped measure: a caption across a wide window is hard to read.
        ui.set_max_width(ui.available_width().min(720.0));
        ui.label(RichText::new(text).size(13.0).color(c))
    })
    .inner
}

/// Validation or failure message at caption size.
pub fn error_caption(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.label(RichText::new(text).size(13.0).color(ERROR))
}

/// Body-sized text in the weak color, for empty states and statuses.
pub fn muted(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let c = ui.visuals().weak_text_color();
    ui.label(RichText::new(text).color(c))
}

const FIELD_LABEL: egui::FontId = egui::FontId::proportional(15.0);

pub fn field_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let c = ui.visuals().text_color();
    ui.label(RichText::new(text).font(FIELD_LABEL).color(c))
}

// Buttons

/// Keyboard-focus outline for the custom-painted controls.
pub fn focus_ring(ui: &egui::Ui, r: &egui::Response, radius: u8) {
    if r.has_focus() {
        ui.painter().rect_stroke(r.rect, radius, egui::Stroke::new(2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
    }
}

/// Runs `add` with the widget visuals `style` sets, then puts the old ones back.
/// Not `ui.scope`: a child ui starts its own row, so its content never wraps to the next row of a wrapping layout.
fn with_widgets<R>(ui: &mut egui::Ui, style: impl FnOnce(&mut egui::Ui), add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let old = ui.visuals().widgets.clone();
    style(ui);
    let r = add(ui);
    ui.visuals_mut().widgets = old;
    r
}

/// Heights of the two button sizes: in rows and panels, and beside a banner's Play.
pub const SMALL: f32 = 32.0;
pub const LARGE: f32 = 46.0;
/// Space between a small button's edge and its content.
const SMALL_PADDING: f32 = 14.0;
/// Width of a small button that shows only an icon.
pub const SMALL_ICON: f32 = 44.0;

/// A filled button: a role, one of two sizes, and a label, an icon or both.
pub struct Button<'a> {
    role: Role,
    height: f32,
    label: &'a str,
    icon: Option<&'a str>,
    label_hidden: bool,
    /// Opacity and scale of the icon, whose slot keeps its size.
    icon_look: (f32, f32),
    enabled: bool,
    wide: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Primary,
    Secondary,
}

impl<'a> Button<'a> {
    /// The main action of its row or page.
    pub fn primary(label: &'a str) -> Self {
        Self { role: Role::Primary, height: SMALL, label, icon: None, label_hidden: false, icon_look: (1.0, 1.0), enabled: true, wide: false }
    }
    /// Every other action.
    pub fn secondary(label: &'a str) -> Self {
        Self { role: Role::Secondary, ..Self::primary(label) }
    }
    pub fn large(self) -> Self {
        Self { height: LARGE, ..self }
    }
    /// Icon before the label.
    pub fn icon(self, icon: &'a str) -> Self {
        Self { icon: Some(icon), ..self }
    }
    /// Only the icon; the label becomes its tooltip and spoken name.
    pub fn icon_only(self, icon: &'a str) -> Self {
        Self { icon: Some(icon), label_hidden: true, ..self }
    }
    pub fn icon_look(self, opacity: f32, scale: f32) -> Self {
        Self { icon_look: (opacity, scale), ..self }
    }
    /// For `show`; a menu is always enabled.
    // Disables the widget itself, not a child ui, so it still wraps inside `horizontal_wrapped`.
    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
    /// As wide as the space left.
    pub fn wide(self) -> Self {
        Self { wide: true, ..self }
    }

    /// Shows the button; a click opens a menu with `content`.
    pub fn menu<R>(self, ui: &mut egui::Ui, close: egui::PopupCloseBehavior, content: impl FnOnce(&mut egui::Ui) -> R) -> Option<egui::InnerResponse<R>> {
        let r = self.show(ui);
        menu(egui::Popup::menu(&r).close_behavior(close), content)
    }

    pub fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let large = self.height == LARGE;
        let dark = ui.visuals().dark_mode;
        let tone = match (self.role, large) {
            (Role::Primary, false) => Tone::primary(dark),
            (Role::Primary, true) => Tone::play(dark),
            (Role::Secondary, false) => Tone::secondary(dark),
            (Role::Secondary, true) => Tone::clear(dark),
        };
        let icon_size = if large { 18.0 } else { 16.0 };
        let mut content = egui::Atoms::default();
        if let Some(icon) = self.icon {
            let (icon, (opacity, scale)) = (icon.to_owned(), self.icon_look);
            content.push_right(egui::Atom::paint(vec2(icon_size, icon_size), move |ui, args| {
                ui.painter().text(args.rect.center(), egui::Align2::CENTER_CENTER, &icon, icon_font(&icon, icon_size * scale), args.fallback_text_color.gamma_multiply(opacity));
            }));
        }
        if !self.label_hidden {
            content.push_right(RichText::new(self.label).size(14.0).strong().family(bold()));
        }
        if self.wide {
            // Space on both sides centers the content.
            content.push_left(egui::Atom::grow());
            content.push_right(egui::Atom::grow());
        }
        let min_w = if self.wide { ui.available_width() } else if !self.label_hidden { 0.0 } else if large { LARGE } else { SMALL_ICON };
        // Never wrapped: in a wrapping row a button moves to the next row whole.
        let button = egui::Button::new(content).min_size(vec2(min_w, self.height)).fill(Color32::TRANSPARENT).stroke(egui::Stroke::NONE).wrap_mode(egui::TextWrapMode::Extend);
        // The backing goes under the label, but its size and state are known only after the button is added.
        let first = next_shape(ui);
        let slot = ui.painter().add(egui::Shape::Noop);
        let (padding, gap) = (ui.spacing().button_padding, ui.spacing().icon_spacing);
        ui.spacing_mut().button_padding = vec2(if large && !self.label_hidden { 17.0 } else { SMALL_PADDING }, 6.0);
        ui.spacing_mut().icon_spacing = 8.0;
        let label_color = |ui: &mut egui::Ui| {
            let w = &mut ui.visuals_mut().widgets;
            for st in [&mut w.inactive, &mut w.hovered, &mut w.active] {
                // An outline would widen the button.
                (st.bg_stroke, st.fg_stroke.color) = (egui::Stroke::NONE, tone.fg);
            }
        };
        let enabled = self.enabled;
        let r = with_widgets(ui, label_color, |ui| ui.add_enabled(enabled, button));
        (ui.spacing_mut().button_padding, ui.spacing_mut().icon_spacing) = (padding, gap);
        let highlight = r.enabled() && (r.hovered() || r.has_focus() || r.is_pointer_button_down_on());
        let mut painter = ui.painter().clone();
        // A button disabled on its own, not with its whole ui, is faded by egui; fade its backing too.
        if !r.enabled() && ui.is_enabled() {
            painter.multiply_opacity(ui.visuals().disabled_alpha());
        }
        painter.set(slot, tone.shape(ui.ctx(), r.rect, highlight));
        focus_ring(ui, &r, pill_radius(r.rect));
        press(ui, first, &r);
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        if self.label_hidden { r.accessible_name(self.label).on_hover_text(self.label) } else { r }
    }
}

/// Where the next shape on the layer of `ui` goes: taken before painting a control, for [`press`].
fn next_shape(ui: &egui::Ui) -> ShapeIdx {
    ui.ctx().graphics(|g| g.get(ui.layer_id()).map_or(ShapeIdx(0), |l| l.next_idx()))
}

/// Gives a control under the pointer's press: what was painted since `first` shrinks a little towards its middle.
fn press(ui: &egui::Ui, first: ShapeIdx, r: &egui::Response) {
    press_part(ui, first, r.id, r.rect, r.is_pointer_button_down_on());
}

/// [`press`] for a control of several parts, which give as one.
// Moves the painted shapes, not a child ui, so a button still wraps in a row.
fn press_part(ui: &egui::Ui, first: ShapeIdx, id: egui::Id, rect: egui::Rect, down: bool) {
    let down = down && !motion::reduced(ui.ctx());
    let scale = motion::ease_to(ui.ctx(), id.with("press"), if down { 0.97 } else { 1.0 }, 0.12);
    if scale < 1.0 {
        let give = egui::emath::TSTransform::new(rect.center().to_vec2() * (1.0 - scale), scale);
        ui.ctx().graphics_mut(|g| {
            let shapes = g.entry(ui.layer_id());
            shapes.transform_range(first, shapes.next_idx(), give);
        });
    }
}

/// Width of a small button that shows only `label`.
pub fn small_button_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.into(), egui::FontId::new(14.0, bold()), Color32::PLACEHOLDER).size().x + 2.0 * SMALL_PADDING
}

/// Small `Button::primary`.
pub fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    Button::primary(label).show(ui)
}

/// Small `Button::secondary`.
pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    Button::secondary(label).show(ui)
}

/// Colors of a raised control: body [normal, highlighted], each at its top and foot, rim, light along its top edge, and label.
#[derive(Clone, Copy)]
pub struct Tone {
    fill: [[Color32; 2]; 2],
    rim: Color32,
    light: u8,
    pub fg: Color32,
    dark: bool,
}

impl Tone {
    /// The main action: pale, or smoke on the light theme.
    pub fn primary(dark: bool) -> Self {
        let fill = if dark { [[faded(98, 97, 103, 240), faded(117, 116, 121, 240)], [faded(110, 109, 115, 245), faded(120, 119, 124, 245)]] } else { [[faded(58, 57, 64, 240), faded(48, 47, 54, 240)], [faded(78, 77, 84, 240), faded(68, 67, 74, 240)]] };
        Self { fill, rim: Color32::from_white_alpha(77), light: 140, fg: Color32::WHITE, dark }
    }

    /// Every other action, and a choice that is off.
    pub fn secondary(dark: bool) -> Self {
        if dark {
            Self { fill: [[faded(35, 34, 41, 240), faded(45, 44, 51, 240)], [faded(52, 51, 59, 240), faded(62, 61, 69, 240)]], rim: Color32::from_white_alpha(28), light: 64, fg: WARM_WHITE, dark }
        } else {
            Self { fill: [[faded(222, 222, 224, 240), faded(210, 210, 213, 240)], [faded(234, 234, 236, 240), faded(222, 222, 225, 240)]], rim: Color32::from_black_alpha(30), light: 230, fg: Color32::BLACK, dark }
        }
    }

    /// The main action of a banner, whose picture shows through.
    pub fn play(dark: bool) -> Self {
        if dark {
            Self { fill: [[faded(96, 95, 101, 219), faded(115, 114, 120, 219)], [faded(106, 105, 111, 230), faded(118, 117, 122, 230)]], rim: Color32::from_white_alpha(107), ..Self::primary(dark) }
        } else {
            Self::primary(dark)
        }
    }

    /// Every other action of a banner. The light theme's needs its body to keep dark text readable.
    pub fn clear(dark: bool) -> Self {
        if dark {
            Self { fill: [[faded(36, 35, 43, 102), faded(45, 44, 51, 128)], [faded(62, 61, 69, 140), faded(72, 71, 79, 160)]], rim: Color32::from_white_alpha(36), ..Self::secondary(dark) }
        } else {
            Self::secondary(dark)
        }
    }

    /// A choice that is on: tinted with `accent`.
    pub fn on(dark: bool, accent: Color32) -> Self {
        let mix = |base: Color32, t, alpha| {
            let c = base.lerp_to_gamma(accent, t);
            faded(c.r(), c.g(), c.b(), alpha)
        };
        if dark {
            let base = Color32::from_rgb(42, 45, 48);
            Self { fill: [[mix(base, 0.45, 245); 2], [mix(base, 0.58, 245); 2]], rim: mix(Color32::WHITE, 0.4, 77), light: 102, fg: Color32::WHITE, dark }
        } else {
            Self { fill: [[mix(Color32::WHITE, 0.3, 240); 2], [mix(Color32::WHITE, 0.4, 240); 2]], rim: mix(Color32::WHITE, 0.7, 153), light: 200, fg: mix(Color32::BLACK, 0.5, 255), dark }
        }
    }

    fn surface(&self, highlight: bool, depth: Depth) -> Surface {
        Surface { fill: self.fill[usize::from(highlight)], rim: self.rim, depth, dark: self.dark }
    }

    /// Backing of a raised control, fully rounded.
    pub fn shape(&self, ctx: &egui::Context, rect: egui::Rect, highlight: bool) -> egui::Shape {
        self.surface(highlight, Depth::raised(self.light)).shape(ctx, rect, rect.height() / 2.0)
    }
}

fn faded(r: u8, g: u8, b: u8, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Frameless accent-colored text button (Reset delay …).
pub fn link_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(13.0).color(accent(ui.ctx()))).frame(false))
}

/// `question` with Yes and No after it; the answer.
pub fn confirm(ui: &mut egui::Ui, question: &str) -> Option<bool> {
    field_label(ui, question);
    let yes = secondary_button(ui, tr("Yes")).clicked();
    let no = secondary_button(ui, tr("No")).clicked();
    (yes || no).then_some(yes)
}

/// Button that asks `question` before it counts as pressed. The question goes away with the page it is on.
pub fn confirm_button(ui: &mut egui::Ui, label: &str, question: &str, enabled: bool, tip: Option<&str>) -> bool {
    let id = ui.make_persistent_id(("confirm", label));
    let frame = ui.ctx().cumulative_frame_nr();
    let asking = enabled && ui.data(|d| d.get_temp::<u64>(id)).is_some_and(|last| last + 1 >= frame);
    let (ask, yes) = ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        if asking {
            let answer = confirm(ui, question);
            return (answer.is_none(), answer == Some(true));
        }
        let r = Button::secondary(label).enabled(enabled).show(ui);
        (if let Some(tip) = tip { r.on_hover_text(tip) } else { r }.clicked(), false)
    }).inner;
    if ask {
        ui.data_mut(|d| d.insert_temp(id, frame));
    } else if asking {
        ui.data_mut(|d| d.remove::<u64>(id));
    }
    yes
}

fn chip_font(selected: bool) -> egui::FontId {
    egui::FontId::new(14.0, if selected { bold() } else { egui::FontFamily::Proportional })
}

fn chip_width(ui: &egui::Ui, label: &str, selected: bool) -> f32 {
    ui.painter().layout_no_wrap(label.into(), chip_font(selected), Color32::PLACEHOLDER).size().x + 24.0
}

/// A choice that is on or off: tinted with the accent when on, a secondary button when off.
pub fn chip(ui: &mut egui::Ui, label: &str, selected: bool, role: egui::Role) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let tone = if selected { Tone::on(dark, accent(ui.ctx())) } else { Tone::secondary(dark) };
    let g = ui.painter().layout_no_wrap(label.to_string(), chip_font(selected), tone.fg);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 24.0, SMALL), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(role, true, selected, label));
    let first = next_shape(ui);
    ui.painter().add(tone.shape(ui.ctx(), rect, r.hovered()));
    focus_ring(ui, &r, pill_radius(rect));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, tone.fg);
    press(ui, first, &r);
    // A filter strip scrolls sideways.
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Between chips.
const CHIP_GAP: f32 = 8.0;
/// Room for the shadow under a row of chips that is clipped.
const CHIP_SHADOW: i8 = 6;

/// Single-line filters scroll independently of the poster grid.
pub fn filter_strip(ui: &mut egui::Ui, salt: impl egui::AsIdSalt, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::horizontal().id_salt(salt).content_margin(egui::Margin { bottom: CHIP_SHADOW, ..Default::default() }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CHIP_GAP;
            add(ui);
        });
    });
}

/// Wrapping line of `chip`s.
pub fn chip_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(CHIP_GAP, CHIP_GAP);
        add(ui);
    });
}

/// `label`, and a chip per `(name, is it on)` choice: at the right edge, or under the label where that is too narrow.
/// Returns the index of the one clicked.
pub fn labelled_chips(ui: &mut egui::Ui, label: &str, choices: &[(&str, bool)]) -> Option<usize> {
    let mut picked = None;
    let mut chips = |ui: &mut egui::Ui| {
        for (i, (name, on)) in choices.iter().enumerate() {
            if chip(ui, name, *on, egui::Role::RadioButton).clicked() {
                picked = Some(i);
            }
        }
    };
    let width = |text: &str, font| ui.painter().layout_no_wrap(text.into(), font, Color32::PLACEHOLDER).size().x;
    let all: f32 = choices.iter().map(|(name, on)| chip_width(ui, name, *on) + CHIP_GAP).sum::<f32>() - CHIP_GAP;
    let space = ui.available_width() - width(label, FIELD_LABEL) - all;
    if space < CHIP_GAP {
        field_label(ui, label);
        chip_row(ui, chips);
    } else {
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            ui.spacing_mut().item_spacing.x = 0.0;
            field_label(ui, label);
            ui.add_space(space);
            ui.spacing_mut().item_spacing.x = CHIP_GAP;
            chips(ui);
        });
    }
    picked
}

/// Color dot with an accent ring when selected.
pub fn swatch(ui: &mut egui::Ui, name: &str, color: Color32, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, name));
    focus_ring(ui, &r, 15);
    if selected || r.hovered() {
        ui.painter().circle_stroke(rect.center(), 13.0, egui::Stroke::new(2.0, if selected { accent(ui.ctx()) } else { Color32::from_gray(120) }));
    }
    // The rim keeps a dot the color of the panel (white on the light theme) visible.
    let dot = Surface { fill: [color; 2], rim: tint(ui, 50), depth: Depth::raised(64), dark: ui.visuals().dark_mode };
    ui.painter().add(dot.shape(ui.ctx(), egui::Rect::from_center_size(rect.center(), vec2(19.0, 19.0)), 9.5));
    r.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand)
}

// Rows

/// Label on the left, a color dot per `(name, hex)` choice on the right.
pub fn swatch_row(ui: &mut egui::Ui, label: &str, choices: &[(&str, &str)], selected: &mut usize) {
    end_row(ui, label, 30.0, |ui, _| {
        for (i, (name, hex)) in choices.iter().enumerate().rev() {
            if swatch(ui, name, Color32::from_hex(hex).unwrap_or(Color32::WHITE), *selected == i).clicked() {
                *selected = i;
            }
        }
    });
}

/// What a screen reader asked of a slider.
#[derive(Debug, PartialEq)]
pub enum SliderMove {
    /// Steps up or down.
    By(f64),
    To(f64),
}

/// Tell screen readers about the custom-painted slider `r` from 0 to `max`, read out as `text`, and return what they asked of it.
pub fn slider_node(ui: &egui::Ui, r: &egui::Response, label: &str, value: f64, max: f64, text: String) -> Option<SliderMove> {
    use egui::accesskit::{Action, ActionData};
    r.widget_info(|| egui::WidgetInfo::slider(true, value, label));
    ui.ctx().accesskit_node_builder(r.id, |n| {
        n.set_min_numeric_value(0.0);
        n.set_max_numeric_value(max);
        n.set_value(text);
        for a in [Action::Increment, Action::Decrement, Action::SetValue] {
            n.add_action(a);
        }
    });
    ui.input(|i| {
        let to = i.accesskit_action_requests(r.id, Action::SetValue).filter_map(|q| if let Some(ActionData::NumericValue(v)) = q.data { Some(v) } else { None }).last();
        let by = i.num_accesskit_action_requests(r.id, Action::Increment) as f64 - i.num_accesskit_action_requests(r.id, Action::Decrement) as f64;
        to.map(|v| SliderMove::To(v.clamp(0.0, max))).or((by != 0.0).then_some(SliderMove::By(by)))
    })
}

/// Height of a [`check_row`].
pub const CHECK_ROW: f32 = 36.0;

/// Label on the left, `− value +` on the right; returns -1, 0 or 1.
pub fn stepper(ui: &mut egui::Ui, label: &str, value: &str) -> i32 {
    end_row(ui, label, 36.0, |ui, _| steps(ui, label, value))
}

/// Room for a stepper's value between its buttons.
const STEPPER_VALUE: f32 = 56.0;

/// The buttons and value of a [`stepper`], from the right.
fn steps(ui: &mut egui::Ui, label: &str, value: &str) -> i32 {
    let mut step = 0;
    if secondary_button(ui, "+").on_hover_text(trf!("Increase {label}", label)).clicked() {
        step = 1;
    }
    ui.add_sized([STEPPER_VALUE, 30.0], egui::Label::new(RichText::new(value).size(13.0).color(ui.visuals().strong_text_color())));
    if secondary_button(ui, "−").on_hover_text(trf!("Decrease {label}", label)).clicked() {
        step = -1;
    }
    step
}

/// Row with a label and an on/off switch, as wide as the other settings rows.
pub fn switch_row(ui: &mut egui::Ui, label: &str, on: &mut bool) -> egui::Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(row_width(ui), 36.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    focus_ring(ui, &r, 6);
    let p = ui.painter();
    if r.hovered() {
        // Wider than the row, so the label and switch keep the edges of the rows around them.
        p.rect_filled(rect.expand2(vec2(8.0, 0.0)), 6, tint(ui, 14));
    }
    p.text(pos2(rect.left(), rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(15.0), ui.visuals().text_color());
    switch(ui, r.id, egui::Rect::from_center_size(pos2(rect.right() - SWITCH.x / 2.0, rect.center().y), SWITCH), *on);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

const SWITCH: egui::Vec2 = vec2(46.0, 24.0);
const KNOB: egui::Vec2 = vec2(24.0, 18.0);

/// The track of a switch and the color of its knob.
fn switch_look(dark: bool, accent: Color32, on: bool) -> (Tone, Color32) {
    match (on, dark) {
        // Deep on the light theme too: its pale one barely differs from a track that is off.
        (true, _) => (Tone::on(true, accent), WARM_WHITE),
        (false, true) => (Tone::secondary(true), Color32::from_rgb(168, 162, 158)),
        (false, false) => (Tone::secondary(false), Color32::from_gray(110)),
    }
}

/// Paints the switch of the row `id`: a sunken track that takes the accent, and a raised knob that slides.
fn switch(ui: &egui::Ui, id: egui::Id, track: egui::Rect, on: bool) {
    let to = if on { 1.0 } else { 0.0 };
    let t = motion::ease_to(ui.ctx(), id.with("switch"), to, 0.16);
    let (p, ctx, dark) = (ui.painter(), ui.ctx(), ui.visuals().dark_mode);
    let [(off, off_knob), (on, on_knob)] = [false, true].map(|on| switch_look(dark, accent(ctx), on));
    // One fades in over the other.
    for (look, light, opacity) in [(off, 51, 1.0), (on, 89, t)] {
        if opacity > 0.0 {
            let mut p = p.clone();
            p.multiply_opacity(opacity);
            p.add(look.surface(false, Depth::Sunken { light }).shape(ctx, track, track.height() / 2.0));
        }
    }
    // With reduced motion the knob jumps, and only the colors fade.
    let knob = knob_rect(track, if motion::reduced(ctx) { to } else { t });
    let depth = if t < 0.5 { Depth::Raised { light: 140, foot: 115 } } else { Depth::raised(255) };
    let look = Surface { fill: [off_knob.lerp_to_gamma(on_knob, t); 2], rim: Color32::TRANSPARENT, depth, dark };
    p.add(look.shape(ctx, knob, knob.height() / 2.0));
}

/// Where the knob is, `t` of the way from off to on: as far from the track's ends as from its long edges.
fn knob_rect(track: egui::Rect, t: f32) -> egui::Rect {
    let room = track.shrink((track.height() - KNOB.y) / 2.0);
    egui::Rect::from_min_size(pos2(egui::lerp(room.left()..=room.right() - KNOB.x, t), room.top()), KNOB)
}

/// Settings column width: fields of consecutive rows start at the same x.
const LABEL_WIDTH: f32 = 180.0;
/// Width of a `form_row`'s text field, in a window wide enough for it.
const FIELD_WIDTH: f32 = 370.0;
/// Width of a settings row (label column, gap, field): switches, steppers and swatches end where the fields do.
const ROW_WIDTH: f32 = LABEL_WIDTH + 8.0 + FIELD_WIDTH;

/// [`ROW_WIDTH`], or less in a narrow window.
pub fn row_width(ui: &egui::Ui) -> f32 {
    ROW_WIDTH.min(ui.available_width())
}

/// Width of a text field with `after` pixels of controls on its right.
pub fn field_width(ui: &egui::Ui, after: f32) -> f32 {
    FIELD_WIDTH.min(ui.available_width() - after).max(80.0)
}

/// A label and whatever `add` puts after it; `add` gets the label's id for `labelled_by`.
pub fn field_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui, egui::Id) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let l = field_label(ui, label);
        ui.add_space((LABEL_WIDTH - l.rect.width()).max(0.0));
        add(ui, l.id)
    })
    .inner
}

/// Label on the left, and what `add` puts from the right edge inwards; it gets the label's id for `labelled_by`.
pub fn end_row<R>(ui: &mut egui::Ui, label: &str, height: f32, add: impl FnOnce(&mut egui::Ui, egui::Id) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(row_width(ui), height), Layout::left_to_right(Align::Center), |ui| {
        let l = field_label(ui, label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui, l.id)).inner
    })
    .inner
}

/// Width the action button `text` takes after a field: its text, padding and the gap before it.
pub fn action_width(ui: &egui::Ui, text: &str) -> f32 {
    small_button_width(ui, text) + ui.spacing().item_spacing.x
}

/// Checkbox in a list to pick from, leaving `reserve` free on its right. `mixed`: only part of what it stands for is on.
pub fn check_row(ui: &mut egui::Ui, label: &str, on: &mut bool, mixed: bool, reserve: f32) -> egui::Response {
    let size = vec2(ui.available_width() - reserve, CHECK_ROW);
    ui.allocate_ui_with_layout(size, Layout::top_down_justified(Align::Min), |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        ui.spacing_mut().interact_size.y = size.y;
        ui.spacing_mut().icon_width = 18.0;
        ui.spacing_mut().icon_spacing = 10.0;
        if *on || mixed {
            let fill = ui.visuals().selection.bg_fill;
            ui.visuals_mut().widgets.inactive.bg_fill = fill;
        }
        ui.add(egui::Checkbox::new(on, label).indeterminate(mixed))
    })
    .inner
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One width down a column of dropdowns.
pub const DROPDOWN: f32 = 180.0;

/// Between the edge of a field and its text.
const FIELD_PADDING: f32 = 14.0;
const FIELD_FONT: egui::FontId = egui::FontId::proportional(13.0);
/// Corners of a menu, and of what covers its rows.
pub const MENU_RADIUS: f32 = 24.0;
const MENU_MARGIN: i8 = 8;

/// The caret of a dropdown: its icon's size, the space before and after it, and its width.
struct Caret {
    size: f32,
    before: f32,
    after: f32,
    width: f32,
}
const CARET: Caret = Caret { size: 16.0, before: 10.0, after: 15.0, width: 11.5 };
const SMALL_CARET: Caret = Caret { size: 12.0, before: 10.0, after: 12.0, width: 8.6 };

fn select_width(ui: &egui::Ui, text: &str, caret: &Caret) -> f32 {
    let text = ui.painter().layout_no_wrap(text.into(), FIELD_FONT, Color32::PLACEHOLDER).size().x;
    FIELD_PADDING + text + caret.before + caret.width + caret.after
}

/// Width of a [`dropdown`] that shows `text`: [`DROPDOWN`], or more for a longer text.
pub fn dropdown_width(ui: &egui::Ui, text: &str) -> f32 {
    select_width(ui, text, &CARET).ceil().max(DROPDOWN)
}

/// A field to type or pick in: sunk into what it is on.
fn field_surface(ui: &egui::Ui) -> Surface {
    let v = ui.visuals();
    Surface { fill: [v.extreme_bg_color; 2], rim: if v.dark_mode { Color32::from_white_alpha(38) } else { Color32::from_black_alpha(50) }, depth: Depth::Sunken { light: 51 }, dark: v.dark_mode }
}

/// Puts the look of a field under the widget `add` makes, which loses its own. Its edge takes the accent while `active`.
pub fn field_look(ui: &mut egui::Ui, active: impl FnOnce(&egui::Response) -> bool, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    let slot = ui.painter().add(egui::Shape::Noop);
    let bare = |ui: &mut egui::Ui| {
        let w = &mut ui.visuals_mut().widgets;
        for st in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            (st.weak_bg_fill, st.bg_fill, st.bg_stroke) = (Color32::TRANSPARENT, Color32::TRANSPARENT, egui::Stroke::NONE);
        }
    };
    // A number being edited brings egui's own text field, with a frame of these.
    let (fill, stroke) = (ui.visuals().text_edit_bg_color, ui.visuals().selection.stroke);
    ui.visuals_mut().text_edit_bg_color = Some(Color32::TRANSPARENT);
    ui.visuals_mut().selection.stroke.width = 0.0;
    let r = with_widgets(ui, bare, add);
    (ui.visuals_mut().text_edit_bg_color, ui.visuals_mut().selection.stroke) = (fill, stroke);
    let look = field_surface(ui);
    let edge = if r.hovered() { tint(ui, 80) } else { look.rim };
    ui.painter().set(slot, Surface { rim: edge, ..look }.shape(ui.ctx(), r.rect, SMALL / 2.0));
    if active(&r) {
        ui.painter().rect_stroke(r.rect, pill_radius(r.rect), egui::Stroke::new(2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
    }
    r
}

/// The app's dropdown: a field with a chevron over a menu of [`option`]s. `name` is what a screen reader calls it.
/// As wide as `combo_width` says, or its text needs.
pub fn dropdown<R>(ui: &mut egui::Ui, id_salt: impl egui::AsIdSalt, name: &str, text: impl Into<String>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let text = text.into();
    let width = select_width(ui, &text, &CARET).max(ui.spacing().combo_width);
    select(ui, id_salt, name, text, width, &CARET, add)
}

/// A [`dropdown`] no wider than its text, for a row of filters.
pub fn filter_dropdown<R>(ui: &mut egui::Ui, id_salt: impl egui::AsIdSalt, name: &str, text: impl Into<String>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let text = text.into();
    let width = select_width(ui, &text, &SMALL_CARET);
    select(ui, id_salt, name, text, width, &SMALL_CARET, add)
}

fn select<R>(ui: &mut egui::Ui, id_salt: impl egui::AsIdSalt, name: &str, text: String, width: f32, caret: &Caret, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let id = ui.make_persistent_id(id_salt);
    let popup = id.with("popup");
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let response = field_look(ui, |r| open || r.has_focus(), |ui| {
        let (_, rect) = ui.allocate_space(vec2(width, SMALL));
        ui.interact(rect, id, Sense::click())
    });
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name);
        info.current_text_value = Some(text.clone());
        info
    });
    let (rect, ink) = (response.rect, ui.visuals().strong_text_color());
    let mut job = egui::text::LayoutJob::simple_singleline(text, FIELD_FONT, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width - FIELD_PADDING - caret.before - caret.width - caret.after);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(rect.left() + FIELD_PADDING, rect.center().y - galley.size().y / 2.0), galley, ink);
    ui.painter().text(pos2(rect.right() - caret.after - caret.width / 2.0, rect.center().y), egui::Align2::CENTER_CENTER, icons::CARET_DOWN, egui::FontId::new(caret.size, phosphor()), ink);
    let height = ui.spacing().combo_height;
    let inner = egui::Popup::menu(&response).id(popup).gap(2.0).frame(egui::Frame::NONE).show(|ui| {
        panel(ui, OPTION / 2.0 + 6.0, MENU_MARGIN, |ui| {
            ui.set_min_width(width - 2.0 * f32::from(MENU_MARGIN));
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                add(ui)
            }).inner
        }).inner
    }).map(|r| r.inner);
    if inner.is_some() {
        ui.ctx().accesskit_node_builder(popup, |n| n.set_role(egui::accesskit::Role::ListBox));
    }
    egui::InnerResponse { inner, response: response.on_hover_cursor(egui::CursorIcon::PointingHand) }
}

/// Height of a dropdown's row.
const OPTION: f32 = 30.0;

/// A row of a [`dropdown`]: raised and tinted with the accent when it is the one picked.
pub fn option(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    const PAD: f32 = 12.0;
    let galley = ui.painter().layout_no_wrap(label.into(), FIELD_FONT, ui.visuals().strong_text_color());
    let own = galley.size().x + 2.0 * PAD;
    // As wide as the menu, once egui has measured that by its rows.
    let width = if ui.is_sizing_pass() { own } else { own.max(ui.available_width()) };
    let (rect, r) = ui.allocate_exact_size(vec2(width, OPTION), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label));
    let dark = ui.visuals().dark_mode;
    if selected {
        let base = if dark { Color32::from_rgb(37, 35, 51) } else { Color32::WHITE };
        let look = Surface { fill: [base.lerp_to_gamma(accent(ui.ctx()), 0.3); 2], rim: Color32::TRANSPARENT, depth: Depth::raised(if dark { 64 } else { 200 }), dark };
        ui.painter().add(look.shape(ui.ctx(), rect, OPTION / 2.0));
    } else if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, pill_radius(rect), tint(ui, 20));
    }
    focus_ring(ui, &r, pill_radius(rect));
    ui.painter().galley(pos2(rect.left() + PAD, rect.center().y - galley.size().y / 2.0), galley, Color32::PLACEHOLDER);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An [`option`] that sets `current` to `value`.
pub fn option_value<T: PartialEq>(ui: &mut egui::Ui, current: &mut T, value: T, label: &str) -> egui::Response {
    let mut r = option(ui, *current == value, label);
    if r.clicked() && *current != value {
        *current = value;
        r.mark_changed();
    }
    r
}

/// Shows `popup` as one of the app's menus.
pub fn menu<R>(popup: egui::Popup, add: impl FnOnce(&mut egui::Ui) -> R) -> Option<egui::InnerResponse<R>> {
    popup.frame(egui::Frame::NONE).show(|ui| {
        panel(ui, MENU_RADIUS, MENU_MARGIN, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // Not the popup's own layout, which spreads the words of a wrapped line over its width.
            ui.vertical(add).inner
        }).inner
    })
}

/// What the right-click menu of a text field remembers while it is open.
#[derive(Clone, Copy, Default)]
struct FieldMenu {
    /// Where it opened; `None` while closed.
    at: Option<egui::Pos2>,
    /// The selection it acts on: egui drops the field's own on a right press, and when the menu takes the focus.
    range: Option<egui::text::CCursorRange>,
}

/// Every `TextEdit` of the app goes through this, [`password_field`] or [`bare_text_field`]: egui's has no right-click Cut, Copy and Paste.
/// `edit` must keep its automatic id.
pub fn text_field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    field_look(ui, egui::Response::has_focus, |ui| field_with_menu(ui, in_field(edit), true))
}

/// A [`text_field`] without its look, where the panel around it is the field.
pub fn bare_text_field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    field_with_menu(ui, edit.frame(egui::Frame::NONE), true)
}

/// A [`text_field`] with its text masked; the menu won't copy it.
pub fn password_field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    field_look(ui, egui::Response::has_focus, |ui| {
        let r = field_with_menu(ui, in_field(edit).password(true), false);
        // Ctrl+Z in a field the app has emptied would bring the secret back.
        if let Some(mut s) = egui::text_edit::TextEditState::load(ui.ctx(), r.id) {
            s.clear_undoer();
            s.store(ui.ctx(), r.id);
        }
        r
    })
}

/// Fits [`field_look`]. A field and the button after it share their height.
fn in_field(edit: egui::TextEdit) -> egui::TextEdit {
    edit.font(FIELD_FONT).frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(FIELD_PADDING as i8, 0))).min_size(vec2(0.0, SMALL)).align(egui::Align2([Align::Min, Align::Center]))
}

fn field_with_menu(ui: &mut egui::Ui, edit: egui::TextEdit, copyable: bool) -> egui::Response {
    use egui::{PointerButton::Secondary, ViewportCommand, containers::menu::{MenuState, is_in_menu}, text_edit::TextEditState};
    let ctx = ui.ctx().clone();
    let selection = |id| TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range());
    let select = |id, range| {
        let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(range);
        state.store(&ctx, id);
    };
    let id = ui.next_auto_id();
    let before = selection(id).filter(|r| !r.is_empty());
    let shown = edit.show(ui);
    let r = shown.response.response;
    // Once a touch screen was used, egui lets only a focused field select by dragging, so that a finger can scroll. A mouse always selects.
    let mouse_press = ctx.input(|i| i.pointer.primary_pressed() && i.pointer.primary_down() && !i.any_touches());
    if mouse_press && !r.sense.senses_drag() && r.is_pointer_button_down_on() && let Some(at) = r.interact_pointer_pos() {
        r.request_focus();
        select(id, Some(egui::text::CCursorRange::one(shown.galley.cursor_from_pos(at - shown.galley_pos))));
        ctx.set_dragged_id(id);
    }
    debug_assert_eq!(r.id, id, "a text field keeps its automatic id");
    let key = r.id.with("field_menu");
    let mut field: FieldMenu = ctx.data(|d| d.get_temp(key)).unwrap_or_default();
    let (pressed, held, released, pos) = ctx.input(|i| (i.pointer.button_pressed(Secondary), i.pointer.button_down(Secondary), i.pointer.button_released(Secondary), i.pointer.interact_pos()));
    if pressed && r.contains_pointer() {
        field.range = before.or_else(|| selection(r.id));
    } else if r.has_focus() && !held && !released {
        field.range = selection(r.id);
    }
    if r.is_pointer_button_down_on() && held || r.clicked_by(Secondary) {
        select(r.id, field.range);
    }
    let asked = r.secondary_clicked();
    if asked {
        field.at = pos;
    } else if ctx.read_response(egui::Popup::default_response_id(&r)).is_none() {
        // The page or popup around the field went away with the menu open, and is back.
        field.at = None;
    }
    // Taken here, or Escape would also close the dialog or popup around the field.
    if field.at.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        field.at = None;
        r.request_focus();
    }
    if let Some(at) = field.at {
        let mut open = true;
        let popup = egui::Popup::menu(&r).open_bool(&mut open).at_position(at);
        let id = popup.get_id();
        let layer = egui::LayerId::new(egui::PopupKind::Menu.order(), id);
        if ui.layer_id().order == layer.order {
            // The field is in a popup or dialog, and the click that opens the menu raises that one too.
            ctx.set_sublayer(ui.layer_id(), layer);
        }
        menu(popup, |ui| {
            ui.set_width(120.0);
            let selected = copyable && field.range.is_some_and(|r| !r.is_empty());
            for (label, enabled, command) in [(tr("Cut"), selected, ViewportCommand::RequestCut), (tr("Copy"), selected, ViewportCommand::RequestCopy), (tr("Paste"), true, ViewportCommand::RequestPaste)] {
                if ui.add_enabled_ui(enabled, |ui| option(ui, false, label)).inner.clicked() {
                    // The command comes back as an event in the next frame, for the focused field.
                    select(r.id, field.range);
                    r.request_focus();
                    ctx.send_viewport_cmd(command);
                    ui.close(); // a press of Enter doesn't
                    ctx.request_repaint();
                }
            }
        });
        // In a popup, count as its submenu, or a click here would close it as a click outside.
        if is_in_menu(ui) {
            MenuState::from_ui(ui, |state, _| state.open_item = Some(id));
        }
        // Another right click closes the menu where it was and opens it where it is.
        if !open && !asked {
            field.at = None;
        }
    }
    ctx.data_mut(|d| d.insert_temp(key, field));
    r
}

/// Labeled text field and its action button on one centered line.
/// True when the button is pressed, or Enter in the field, with non-blank text (any text if `allow_blank`).
/// `tip`: hover text of the button. Sets the space after it, so consecutive rows don't touch.
pub fn form_row(ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str, action: &str, tip: Option<&str>, allow_blank: bool) -> bool {
    let go = field_row(ui, label, |ui, l| {
        let (r, go) = action_field(ui, text, hint, action, tip, allow_blank);
        r.labelled_by(l);
        go
    });
    ui.add_space(8.0);
    go
}

/// The field and button of a [`form_row`]: the field, and whether to act.
fn action_field(ui: &mut egui::Ui, text: &mut String, hint: &str, action: &str, tip: Option<&str>, allow_blank: bool) -> (egui::Response, bool) {
    let width = field_width(ui, action_width(ui, action));
    let r = text_field(ui, egui::TextEdit::singleline(text).hint_text(hint).desired_width(width));
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let valid = allow_blank || !text.trim().is_empty();
    let b = ui.add_enabled_ui(valid, |ui| primary_button(ui, action)).inner;
    let b = match tip {
        Some(t) => b.on_hover_text(t),
        None => b,
    };
    (r, (b.clicked() || enter) && valid)
}

/// A [`form_row`] in the middle of the page, with its label only for screen readers.
pub fn centered_form(ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str, action: &str) -> bool {
    let after = action_width(ui, action);
    let size = vec2(field_width(ui, after) + after, 32.0);
    ui.vertical_centered(|ui| {
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            let (r, go) = action_field(ui, text, hint, action, None, false);
            r.accessible_name(label);
            go
        }).inner
    }).inner
}

/// Spinner and what it waits for.
pub fn loading(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        muted(ui, text);
    });
}

/// Why something didn't load, after a Retry button; true when it is pressed.
pub fn load_error(ui: &mut egui::Ui, error: &str) -> bool {
    retry_row(ui, trf!("Couldn't load: {error}", error))
}

/// `message` about something that failed, after a Retry button; true when it is pressed.
pub fn retry_row(ui: &mut egui::Ui, message: impl Into<String>) -> bool {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let retry = secondary_button(ui, tr("Retry")).clicked();
        // Last and truncated: a long error would push the button out of the window. egui shows a cut-off label's full text on hover.
        ui.add(egui::Label::new(RichText::new(message).color(ui.visuals().weak_text_color())).truncate());
        retry
    })
    .inner
}

const MAX_MESSAGE_ROWS: usize = 8;

/// Message followed by a Dismiss button. Returns the button's response.
pub fn dismissible(ui: &mut egui::Ui, message: impl Into<egui::WidgetText>) -> egui::Response {
    ui.horizontal(|ui| {
        // Row as tall as the button, so the message centers on it.
        ui.set_min_height(32.0);
        // Wrapped short of the edge: a long error would otherwise push Dismiss out of the window.
        ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - 100.0).max(40.0));
            // Cut off, with the rest on hover: a message taller than the window would take Dismiss out of it.
            let mut job = Arc::unwrap_or_clone(message.into().into_layout_job(ui.style(), egui::FontSelection::Default, Align::Center));
            job.wrap.max_rows = MAX_MESSAGE_ROWS;
            ui.add(egui::Label::new(job).wrap());
        });
        secondary_button(ui, tr("Dismiss"))
    })
    .inner
}

/// Corners of the panels that open over a dimmed page.
pub const DIALOG_RADIUS: f32 = 28.0;
/// Dims the page under a dialog.
pub const DIM: Color32 = Color32::from_black_alpha(168);

/// The panel of a dialog. Its modal or area must have no frame.
pub fn dialog<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    panel(ui, DIALOG_RADIUS, 24, add).inner
}

/// A [`dialog`] over the dimmed page.
pub fn modal<R>(ctx: &egui::Context, id: egui::Id, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::ModalResponse<R> {
    egui::Modal::new(id).frame(egui::Frame::NONE).backdrop_color(DIM).show(ctx, |ui| dialog(ui, add))
}

/// Let a [`dialog`] grow to `height`, for a list that scrolls beyond it. An egui area only offers its content the
/// height it had last frame (400 at first), so a scroll area in it would never get taller.
pub fn dialog_height(ui: &mut egui::Ui, height: f32) {
    ui.set_max_height(height);
}

/// Title of a [`dialog`] with its close button; true when that is pressed.
pub fn dialog_head(ui: &mut egui::Ui, title: &str) -> bool {
    let title = heading_text(ui, title, 20.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    detached(ui, rect.with_max_x(rect.right() - 28.0), |ui| ui.add(egui::Label::new(title).truncate()));
    // Its cross stands near the corner, its square around it reaches into the margin.
    let at = egui::Rect::from_center_size(rect.right_center() - vec2(5.0, 0.0), vec2(30.0, 30.0));
    let close = detached(ui, at, |ui| icon_button(ui, icons::X, tr("Close"), true)).clicked();
    ui.add_space(4.0);
    close
}

/// Small caps name of a part of a menu.
pub fn section_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(RichText::new(text.to_uppercase()).size(12.0).family(bold()).color(ui.visuals().weak_text_color()))
}

/// A [`section_label`] with room around it.
pub fn menu_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    section_label(ui, text);
    ui.add_space(5.0);
}

/// Full-width popover row: accent check when selected, highlight on hover, long labels truncated.
pub fn menu_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    focus_ring(ui, &r, 18);
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 18, tint(ui, 14));
    }
    if selected {
        p.text(pos2(rect.left() + 14.0, rect.center().y), egui::Align2::LEFT_CENTER, icons::CHECK, egui::FontId::new(16.0, phosphor()), accent(ui.ctx()));
    }
    let font = egui::FontId::new(15.0, if selected { bold() } else { egui::FontFamily::Proportional });
    let color = if selected { ui.visuals().strong_text_color() } else { soft(ui) };
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 50.0);
    let g = p.layout_job(job);
    p.galley(pos2(rect.left() + 40.0, rect.center().y - g.size().y / 2.0), g, color);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Popup menu row with a leading icon (Settings, Addons …).
pub fn menu_item(ui: &mut egui::Ui, icon: &str, label: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, label));
    focus_ring(ui, &r, 16);
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 16, tint(ui, 14));
    }
    let c = soft(ui);
    p.text(pos2(rect.left() + 20.0, rect.center().y), egui::Align2::CENTER_CENTER, icon, icon_font(icon, 16.0), c);
    p.text(pos2(rect.left() + 38.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(15.0), c);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Netflix episode-list row: index, bold name, gray details, play circle; highlights on hover.
/// `reserve`: extra width kept free of text on the right (for an overlaid button).
pub fn list_row(ui: &mut egui::Ui, n: usize, head: String, details: String, reserve: f32) -> egui::Response {
    let label = trf!("Play {title}", title = head);
    content_row(ui, n, head, details, reserve, label, true)
}

/// A [`list_row`] that opens a page instead of playing.
pub fn open_row(ui: &mut egui::Ui, n: usize, head: String, details: String) -> egui::Response {
    let label = trf!("Open {name}", name = head);
    content_row(ui, n, head, details, 0.0, label, false)
}

/// The round play button at the end of a [`list_row`].
const ROW_PLAY: f32 = 44.0;
/// Room it takes from the row's right edge, before what is laid beside it.
pub const ROW_END: f32 = ROW_PLAY + 12.0;

/// Buttons laid over a [`list_row`], from its play circle leftwards, at most `width` wide.
pub fn row_actions<R>(ui: &mut egui::Ui, row: &egui::Response, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let right = row.rect.right() - ROW_END;
    let rect = egui::Rect::from_x_y_ranges(right - width..=right, row.rect.center().y - 16.0..=row.rect.center().y + 16.0);
    let r = ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), add).inner;
    // The overlay moved the cursor to its own bottom; put it back under the row.
    ui.advance_cursor_after_rect(row.rect);
    r
}

fn content_row(ui: &mut egui::Ui, n: usize, head: String, details: String, reserve: f32, label: String, play: bool) -> egui::Response {
    let (strong, weak) = (ui.visuals().strong_text_color(), ui.visuals().weak_text_color());
    let p = ui.painter();
    let num = p.layout_no_wrap(n.to_string(), egui::FontId::proportional(22.0), soft(ui));
    let (w, text_x, pad) = (ui.available_width().min(1024.0), (num.size().x + 10.0).max(36.0), 9.0);
    let wrap = (w - text_x - ROW_PLAY - 16.0 - reserve).max(40.0);
    let hg = p.layout(head.clone(), egui::FontId::new(15.0, bold()), strong, wrap);
    let has_details = !details.is_empty();
    let mut job = egui::text::LayoutJob::simple(details.clone(), egui::FontId::proportional(13.0), weak, wrap);
    job.sections[0].format.line_height = Some(18.0);
    let dg = p.layout_job(job);
    let block = hg.size().y + if has_details { 9.0 + dg.size().y } else { 0.0 };
    let h = (pad * 2.0 + block).max(64.0);
    let (rect, r) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    if has_details {
        ui.ctx().accesskit_node_builder(r.id, |n| n.set_description(details));
    }
    let t = ui.ctx().animate_bool(r.id, r.hovered() || r.has_focus());
    let p = ui.painter();
    // Wider than the row, whose number and button stand on the page's edges.
    p.rect_filled(rect.expand2(vec2(10.0, 0.0)), 20, tint(ui, 14).gamma_multiply(t));
    p.galley(pos2(rect.left(), rect.center().y - num.size().y / 2.0), num, strong);
    let top = rect.center().y - block / 2.0;
    p.galley(pos2(rect.left() + text_x, top), hg.clone(), strong);
    p.galley(pos2(rect.left() + text_x, top + hg.size().y + 9.0), dg, weak);
    let button = egui::Rect::from_center_size(pos2(rect.right() - ROW_PLAY / 2.0, rect.center().y), vec2(ROW_PLAY, ROW_PLAY));
    if !play {
        p.text(button.center(), egui::Align2::CENTER_CENTER, icons::CARET_RIGHT, egui::FontId::new(20.0, phosphor()), weak.lerp_to_gamma(strong, t));
        return r;
    }
    let dark = ui.visuals().dark_mode;
    let tone = Tone { rim: if dark { Color32::from_white_alpha(36) } else { Color32::from_black_alpha(30) }, ..Tone::secondary(dark) };
    p.add(tone.shape(ui.ctx(), button, r.hovered() || r.has_focus()));
    p.text(button.center() + vec2(1.4, 0.0), egui::Align2::CENTER_CENTER, icons::PLAY, egui::FontId::new(20.0, fill()), strong);
    r
}

/// Vertical gradient over `rect`, `top` color fading to `bottom`.
pub fn fade(painter: &egui::Painter, rect: egui::Rect, top: Color32, bottom: Color32) {
    let mut m = egui::Mesh::default();
    for (p, c) in [(rect.left_top(), top), (rect.right_top(), top), (rect.right_bottom(), bottom), (rect.left_bottom(), bottom)] {
        m.colored_vertex(p, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(m);
}

/// Corner radius that fully rounds `rect`.
fn pill_radius(rect: egui::Rect) -> u8 {
    (rect.height() * 0.5).ceil() as u8
}

/// The clear dark glass of the header's controls. A light page needs it nearly solid under their white text.
fn header_tone(dark: bool) -> Tone {
    if dark { Tone::clear(true) } else { Tone { fill: [[faded(9, 8, 10, 205); 2], [faded(30, 29, 34, 215); 2]], ..Tone::clear(true) } }
}

/// The groove the header's tabs lie in.
pub fn nav_groove(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter().add(header_tone(ui.visuals().dark_mode).surface(false, Depth::Sunken { light: 51 }).shape(ui.ctx(), rect, rect.height() / 2.0));
}

const NAV_FONT: egui::FontId = egui::FontId::proportional(13.0);
pub fn nav_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.into(), NAV_FONT, Color32::WHITE).size().x + 28.0
}

/// Header nav tab: soft text, or a bright raised pill when current.
pub fn nav_tab(ui: &mut egui::Ui, label: &str, current: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(nav_width(ui, label), 34.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, current, label));
    let fg = if current || r.hovered() { Color32::WHITE } else { SOFT };
    if r.hovered() && !current {
        ui.painter().rect_filled(rect, 17, Color32::from_white_alpha(8));
    }
    focus_ring(ui, &r, 17);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, NAV_FONT, fg);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The current nav tab's pill; it slides between tabs, so the caller places it under them.
pub fn nav_pill(ctx: &egui::Context, rect: egui::Rect) -> egui::Shape {
    let look = Surface { fill: [Color32::from_white_alpha(31), Color32::from_white_alpha(46)], rim: Color32::from_white_alpha(71), depth: Depth::raised(102), dark: true };
    look.shape(ctx, rect, rect.height() / 2.0)
}

/// Round icon button of the header.
pub fn header_button(ui: &mut egui::Ui, icon: &str, label: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let tone = header_tone(ui.visuals().dark_mode);
    let first = next_shape(ui);
    ui.painter().add(tone.shape(ui.ctx(), rect, r.hovered()));
    focus_ring(ui, &r, 21);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, icon_font(icon, 18.0), tone.fg);
    press(ui, first, &r);
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label)
}

/// Frameless square icon button of a compact row.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, label: &str, enabled: bool) -> egui::Response {
    let r = ui.add_enabled_ui(enabled, |ui| ui.allocate_response(vec2(30.0, 30.0), Sense::click())).inner;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let first = next_shape(ui);
    if r.hovered() {
        ui.painter().rect_filled(r.rect, 15, tint(ui, 20));
    }
    focus_ring(ui, &r, 15);
    // A child ui that is disabled fades by itself.
    let color = ui.visuals().strong_text_color().gamma_multiply(if enabled { 1.0 } else { 0.4 });
    ui.painter().text(r.rect.center(), egui::Align2::CENTER_CENTER, icon, icon_font(icon, 16.0), color);
    press(ui, first, &r);
    if enabled { r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label) } else { r }
}

/// Accent-colored count over the corner of an icon button, at opacity `a`; nothing at 0.
pub fn count_badge(ui: &egui::Ui, center: egui::Pos2, n: usize, a: f32) {
    if n > 0 {
        let text = if n > 99 { "99+".into() } else { n.to_string() };
        let g = ui.painter().layout_no_wrap(text, egui::FontId::new(10.5, bold()), Color32::WHITE.gamma_multiply(a));
        let r = egui::Rect::from_center_size(center, vec2((g.size().x + 9.0).max(17.0), 17.0));
        ui.painter().rect_filled(r, 9, accent(ui.ctx()).gamma_multiply(a));
        ui.painter().galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    }
}

/// Fill of the avatar, and the hovered shade; both dark enough for its white initial.
const AVATAR: [Color32; 2] = [Color32::from_rgb(95, 98, 237), Color32::from_rgb(79, 82, 221)];

/// Round avatar with the profile's initial, ringed like the header's profile button.
pub fn avatar(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Profile menu")));
    let c = rect.center();
    let first = next_shape(ui);
    let round = |at: egui::Pos2, size: f32, fill: Color32, rim: Color32, depth: Depth| {
        ui.painter().add(Surface { fill: [fill; 2], rim, depth, dark: true }.shape(ui.ctx(), egui::Rect::from_center_size(at, vec2(size, size)), size / 2.0));
    };
    round(c, 38.0, BG.gamma_multiply(0.6), Color32::from_white_alpha(46), Depth::Sunken { light: 51 });
    round(c, 32.0, AVATAR[usize::from(r.hovered())], Color32::TRANSPARENT, Depth::raised(64));
    focus_ring(ui, &r, 16);
    let badge = c + vec2(12.0, 12.0);
    round(badge, 16.0, DARK_BUTTON[0], Color32::TRANSPARENT, Depth::raised(64));
    ui.painter().text(badge, egui::Align2::CENTER_CENTER, icons::CARET_DOWN, egui::FontId::new(10.0, phosphor()), Color32::WHITE);
    let initial = name.chars().next().map_or("?".to_string(), |ch| ch.to_uppercase().collect());
    ui.painter().text(c, egui::Align2::CENTER_CENTER, initial, egui::FontId::new(14.0, bold()), Color32::WHITE);
    press(ui, first, &r);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Width `split_button` takes for `text`.
pub fn split_button_width(ui: &egui::Ui, text: &str) -> f32 {
    24.0 + 22.0 + ui.painter().layout_no_wrap(text.into(), egui::FontId::new(16.0, bold()), Color32::PLACEHOLDER).size().x + 20.0 + 44.0
}

/// Primary split pill: a main action and a chevron for its options (Play | choose a source).
/// Returns the main and chevron responses.
pub fn split_button(ui: &mut egui::Ui, text: &str, arrow_label: &str) -> (egui::Response, egui::Response) {
    let font = egui::FontId::new(16.0, bold());
    let dark = ui.visuals().dark_mode;
    let tone = Tone::play(dark);
    let g = ui.painter().layout_no_wrap(text.into(), font, tone.fg);
    let icon_w = 22.0;
    let main_w = 24.0 + icon_w + g.size().x + 20.0;
    let (rect, _) = ui.allocate_exact_size(vec2(split_button_width(ui, text), LARGE), Sense::hover());
    let main_rect = egui::Rect::from_min_size(rect.min, vec2(main_w, LARGE));
    let arrow_rect = egui::Rect::from_min_max(pos2(main_rect.right(), rect.top()), rect.max);
    let main = ui.interact(main_rect, ui.scope_id().with(("split", text)), Sense::click());
    let arrow = ui.interact(arrow_rect, ui.scope_id().with(("split-arrow", text)), Sense::click());
    main.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, arrow_label));
    let first = next_shape(ui);
    let p = ui.painter();
    // Hover lightens only the half under the pointer.
    for (r, rr, cr) in [(&main, main_rect, egui::CornerRadius { nw: 23, sw: 23, ne: 0, se: 0 }), (&arrow, arrow_rect, egui::CornerRadius { nw: 0, sw: 0, ne: 23, se: 23 })] {
        // With the shadow, which falls outside the button.
        let mut part = rr.expand(8.0);
        if cr.nw == 0 { part.min.x = rr.left() } else { part.max.x = rr.right() }
        p.with_clip_rect(part.intersect(p.clip_rect())).add(tone.shape(ui.ctx(), rect, r.hovered()));
        if r.has_focus() {
            p.rect_stroke(rr, cr, egui::Stroke::new(2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
        }
    }
    p.line_segment([pos2(main_rect.right(), rect.top() + 8.0), pos2(main_rect.right(), rect.bottom() - 8.0)], egui::Stroke::new(1.0, Color32::from_black_alpha(64)));
    p.text(pos2(main_rect.left() + 35.7, rect.center().y), egui::Align2::CENTER_CENTER, icons::PLAY, egui::FontId::new(18.0, fill()), tone.fg);
    p.galley(pos2(main_rect.left() + 24.0 + icon_w + 2.0, rect.center().y - g.size().y / 2.0), g, tone.fg);
    p.text(arrow_rect.center() + vec2(-1.0, 0.0), egui::Align2::CENTER_CENTER, icons::CARET_DOWN, egui::FontId::new(16.0, phosphor()), tone.fg);
    press_part(ui, first, main.id, rect, main.is_pointer_button_down_on() || arrow.is_pointer_button_down_on());
    (main.on_hover_cursor(egui::CursorIcon::PointingHand), arrow.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(arrow_label))
}

/// Small sunken label, such as a genre or the title's type.
pub fn tag(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let fg = if dark { SOFT } else { Color32::from_gray(50) };
    let g = ui.painter().layout_no_wrap(text.into(), egui::FontId::proportional(12.0), fg);
    let (rect, r) = ui.allocate_exact_size(vec2((g.size().x + 17.5).ceil(), 22.0), Sense::hover());
    let (fill, edge) = if dark { (RAISED.gamma_multiply(0.8), Color32::from_white_alpha(30)) } else { (Color32::from_white_alpha(200), Color32::from_black_alpha(30)) };
    ui.painter().add(Surface { fill: [fill; 2], rim: edge, depth: Depth::Sunken { light: 51 }, dark }.shape(ui.ctx(), rect, 11.0));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    r
}

/// Round initials badge with the name under it, for a cast member; clickable.
pub fn person(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(84.0, 108.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let c = pos2(rect.center().x, rect.top() + 40.0);
    let p = ui.painter();
    let ink = ui.visuals().text_color();
    let look = Surface { fill: [blank_fill(ui); 2], rim: tint(ui, if r.hovered() { 90 } else { 20 }), depth: Depth::raised(64), dark: ui.visuals().dark_mode };
    p.add(look.shape(ui.ctx(), egui::Rect::from_center_size(c, vec2(78.0, 78.0)), 39.0));
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).flat_map(char::to_uppercase).collect();
    p.text(c, egui::Align2::CENTER_CENTER, initials, egui::FontId::new(22.0, bold()), ink);
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), egui::FontId::proportional(12.0), ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let g = p.layout_job(job);
    p.galley(pos2(rect.center().x - g.size().x / 2.0, rect.top() + 90.0), g, ink);
    focus_ring(ui, &r, 12);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// Cards

pub const CARD: egui::Vec2 = egui::Vec2::new(176.0, 264.0);
/// Corners of a poster.
pub const CARD_RADIUS: u8 = 20;
/// Largest poster width in a responsive grid, also used for decoded image sizes.
pub const MAX_CARD_WIDTH: f32 = 224.0;
/// A hovered or focused card's scale.
pub const GROW: f32 = 1.0 + 8.0 / CARD.x;

/// How far a card `width` wide stands in from each side of its slot: half of what it grows on hover.
pub fn card_inset(width: f32) -> f32 {
    width * (GROW - 1.0) / 2.0
}

/// Fit whole columns with room for hover growth and the gutter between slots.
/// The outer posters end on the edges of `width`, so the grid of slots starts [`card_inset`] before it and ends as far after it.
pub fn grid_card_size(width: f32) -> (usize, egui::Vec2) {
    let columns = ((width + 2.0 * card_inset(MAX_CARD_WIDTH) + 8.0) / (MAX_CARD_WIDTH * GROW + 8.0)).ceil().max(1.0);
    let w = ((width + 8.0 - 8.0 * columns) / (columns * GROW - (GROW - 1.0))).floor().max(1.0);
    (columns as usize, CARD * (w / CARD.x))
}

/// Runs `add` in `rect` without taking up space in `ui`: for card slots, which stick out of the page and would widen it.
pub fn detached<R>(ui: &mut egui::Ui, rect: egui::Rect, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    add(&mut ui.new_child(UiBuilder::new().max_rect(rect)))
}

/// Wrapping grid whose outer posters end on the edges of `ui`; `add` gets the number of columns and the size to draw each `card` at.
pub fn card_grid(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, usize, egui::Vec2)) {
    let (columns, size) = grid_card_size(ui.available_width());
    let page = ui.available_rect_before_wrap();
    let mut slots = page.expand2(vec2(card_inset(size.x), 0.0));
    // egui rounds each slot, which could wrap a last column that fits exactly.
    slots.max.x += 1.0;
    let used = detached(ui, slots, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 9.0);
            add(ui, columns, size);
        }).response.rect
    });
    ui.advance_cursor_after_rect(egui::Rect::from_x_y_ranges(page.x_range(), used.y_range()));
}

/// Height of the title and year lines under a card.
pub const CAPTION_H: f32 = 44.0;

/// Poster card with room for `card_caption` under it: grows on hover/focus, shrinks while pressed.
/// Returns the click response (poster and caption) and the animated poster rect to paint into.
pub fn card(ui: &mut egui::Ui, size: egui::Vec2, label: &str) -> (egui::Response, egui::Rect) {
    // Reserve room for the grown card so the scroll area doesn't clip it.
    let (slot, r) = ui.allocate_exact_size(size * GROW + vec2(0.0, CAPTION_H), Sense::click());
    // Bring spare cards into view so Tab can advance beyond the currently built rows or strip.
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let target = if r.is_pointer_button_down_on() { 0.96 } else if r.contains_pointer() || r.has_focus() { GROW } else { 1.0 };
    // With reduced motion it jumps: its size is what shows the focus.
    let s = motion::ease_to(ui.ctx(), r.id.with("scale"), target, if motion::reduced(ui.ctx()) { 0.0 } else { 0.2 });
    let poster = egui::Rect::from_min_size(slot.min, size * GROW);
    let rect = egui::Rect::from_center_size(poster.center(), size * s);
    (r.on_hover_cursor(egui::CursorIcon::PointingHand), rect)
}

/// Horizontally scrolling strip of `n` cards; `add` draws card `i` with `card` and returns its response.
/// Arrows over its edges, shown while the pointer is on it, turn it a page of whole cards at a time.
/// True when the strip is scrolled near its end.
pub fn card_strip(ui: &mut egui::Ui, salt: &str, n: usize, mut add: impl FnMut(&mut egui::Ui, usize) -> egui::Response) -> bool {
    if n == 0 {
        return false;
    }
    // Cards past the viewport are not built at all; the spare ones keep Tab able to walk into the next card.
    const SPARE: usize = 2;
    let mut near_end = false;
    let slot = CARD * GROW + vec2(0.0, CAPTION_H);
    let step = slot.x + ui.spacing().item_spacing.x;
    let turn = ui.make_persistent_id((salt, "turn"));
    let mut x = 0.0;
    let out = egui::ScrollArea::horizontal().id_salt(salt).show_viewport(ui, |ui, view| {
        x = view.min.x;
        if let Some(delta) = ui.data_mut(|d| d.remove_temp::<f32>(turn)) {
            ui.scroll_with_delta(vec2(delta, 0.0));
        }
        ui.set_width((step * n as f32 - ui.spacing().item_spacing.x).max(0.0));
        ui.set_height(slot.y);
        let origin = ui.max_rect().min;
        let first = ((view.min.x / step).floor() as usize).saturating_sub(SPARE).min(n);
        let last = ((view.max.x / step).ceil() as usize + SPARE).min(n);
        // A child's widget ids depend on how many siblings came before it: count the skipped cards so focus and hover animations survive scrolling.
        ui.skip_ahead_auto_ids(first);
        for i in first..last {
            let at = egui::Rect::from_min_size(origin + vec2(i as f32 * step, 0.0), slot);
            ui.scope_builder(UiBuilder::new().max_rect(at), |ui| {
                let r = add(ui, i);
                // The scroll viewport clips, so a visible third-to-last card means near the end.
                near_end |= i + 3 >= n && ui.is_rect_visible(r.rect);
            });
        }
    });
    // Not the output's height: that is what the page had left, nothing once it scrolls.
    let view = egui::Rect::from_min_size(out.inner_rect.min, vec2(out.inner_rect.width(), slot.y));
    if ui.rect_contains_pointer(view) {
        let y = view.top() + CARD.y * GROW / 2.0;
        // After the cards, so an arrow takes the click.
        for (forward, icon, label, at) in [
            (false, icons::CARET_LEFT, tr("Scroll back"), pos2(view.left() + 28.0, y)),
            (true, icons::CARET_RIGHT, tr("Scroll forward"), pos2(view.right() - 28.0, y)),
        ] {
            let more = if forward { x + view.width() < out.content_size.x - 1.0 } else { x > 1.0 };
            if more && strip_arrow(ui, turn.with(forward), icon, label, at) {
                let to = page_turn(x, step, view.width() + ui.spacing().item_spacing.x, forward);
                ui.data_mut(|d| d.insert_temp(turn, x - to));
                ui.ctx().request_repaint();
            }
        }
    }
    near_end
}

/// Offset a page further or back from offset `x`, with a card on the left edge. A card cut off at the edge comes fully into view.
/// `width` includes the gap after the last card, as `step` does.
fn page_turn(x: f32, step: f32, width: f32, forward: bool) -> f32 {
    let page = (width / step).floor().max(1.0);
    // Resting on a card, give or take rounding, is not past it.
    let at = x / step;
    (if forward { (at + 0.01).floor() + page } else { ((at - 0.01).ceil() - page).max(0.0) }) * step
}

/// Not a Tab stop: Tab already walks through the cards themselves.
fn strip_arrow(ui: &egui::Ui, id: egui::Id, icon: &str, label: &str, center: egui::Pos2) -> bool {
    let r = ui.interact(egui::Rect::from_center_size(center, vec2(44.0, 44.0)), id, Sense::CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let tone = Tone::secondary(true);
    ui.painter().add(tone.shape(ui.ctx(), egui::Rect::from_center_size(center, vec2(42.0, 42.0)), r.hovered()));
    ui.painter().text(center, egui::Align2::CENTER_CENTER, icon, egui::FontId::new(20.0, phosphor()), tone.fg);
    r.clicked()
}

/// Stands in for a [`card_strip`] while it loads, as tall as one, so what is below it stays in place.
pub fn card_placeholders(ui: &mut egui::Ui) {
    let slot = CARD * GROW + vec2(0.0, CAPTION_H);
    let step = slot.x + ui.spacing().item_spacing.x;
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), slot.y), Sense::hover());
    r.widget_info(|| egui::WidgetInfo::new(egui::Role::ProgressIndicator));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let first = egui::Rect::from_center_size(rect.min + CARD * GROW / 2.0, CARD);
    for i in 0..(rect.width() / step).ceil() as usize {
        painter.rect_filled(first.translate(vec2(i as f32 * step, 0.0)), CARD_RADIUS, blank_fill(ui));
    }
    egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(first.center(), vec2(24.0, 24.0)));
}

/// Makes a painted card a checkbox: a round check in its top-left corner, and an accent ring when selected.
pub fn card_check(ui: &egui::Ui, card: &egui::Response, rect: egui::Rect, label: &str, selected: bool, (opacity, scale): (f32, f32)) {
    card.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, label));
    let (p, accent, c) = (ui.painter(), accent(ui.ctx()), rect.left_top() + vec2(20.0, 20.0));
    if selected {
        p.rect_stroke(rect, CARD_RADIUS, (3.0, accent), egui::StrokeKind::Inside);
        p.circle_filled(c, 12.0, accent);
        p.text(c, egui::Align2::CENTER_CENTER, icons::CHECK, egui::FontId::new(15.0 * scale, phosphor()), Color32::WHITE.gamma_multiply(opacity));
    } else {
        p.circle(c, 12.0, Color32::from_black_alpha(140), (2.0, Color32::WHITE));
    }
}

/// Title and a dim second line (year, progress …) under a `card`, truncated to its width.
pub fn card_caption(ui: &egui::Ui, card: &egui::Response, title: &str, sub: &str) {
    let slot = card.rect;
    let x = slot.left() + slot.width() * (1.0 - 1.0 / GROW) / 2.0;
    let w = slot.width() / GROW;
    let top = slot.bottom() - CAPTION_H - (slot.width() - w) * CARD.y / CARD.x / 2.0 + 8.0;
    let hover = card.contains_pointer();
    let strong = ui.visuals().strong_text_color();
    let title_c = if hover { strong } else if ui.visuals().dark_mode { SOFT } else { strong.gamma_multiply(0.94) };
    let sub_c = if ui.visuals().dark_mode { MUTED } else { ui.visuals().weak_text_color() };
    for (text, size, color, y) in [(title, 14.0, title_c, top), (sub, 12.0, sub_c, top + 19.0)] {
        if text.is_empty() {
            continue;
        }
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(w);
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(x, y), g, color);
    }
}

/// Small dark rating pill in a card's bottom-right corner.
pub fn card_badge(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    let g = ui.painter().layout_no_wrap(text.into(), egui::FontId::proportional(10.5), Color32::WHITE);
    let b = egui::Rect::from_min_size(rect.right_bottom() - vec2(8.0 + g.size().x + 12.0, 8.0 + 19.0), vec2(g.size().x + 12.0, 19.0));
    ui.painter().rect_filled(b, 10, Color32::from_black_alpha(153));
    ui.painter().galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
}

/// Raises a painted card off the page, and draws its edge.
pub fn card_edge(ui: &egui::Ui, rect: egui::Rect) {
    let (dark, radius) = (ui.visuals().dark_mode, f32::from(CARD_RADIUS));
    ui.painter().add(relief(ui.ctx(), rect, radius, Depth::raised(64), dark));
    ui.painter().add(rim(ui.ctx(), rect, radius, if dark { Color32::from_white_alpha(20) } else { Color32::from_black_alpha(20) }));
}

/// Round play button in the middle of a card, shown while the card is hovered or the button focused.
/// Registered after the card, so it takes the click.
pub fn card_play(ui: &mut egui::Ui, card: &egui::Response, rect: egui::Rect, label: &str) -> bool {
    let b = egui::Rect::from_center_size(rect.center(), vec2(56.0, 56.0));
    let r = ui.interact(b, card.id.with("play"), Sense::click());
    // Shift+Tab reaches the play button before its card.
    if r.gained_focus() {
        card.scroll_to_me(None);
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf!("Play {title}", title = label)));
    if card.contains_pointer() || r.has_focus() {
        let p = ui.painter();
        p.circle_filled(b.center(), 28.0, Color32::from_black_alpha(if r.hovered() { 210 } else { 140 }));
        p.circle_stroke(b.center(), 27.0, (2.0, Color32::WHITE));
        // Triangle centroid on the circle center; a font glyph centers on its line box, not its ink.
        let c = b.center();
        p.add(egui::Shape::convex_polygon(vec![c + vec2(-7.0, -11.0), c + vec2(14.0, 0.0), c + vec2(-7.0, 11.0)], Color32::WHITE, egui::Stroke::NONE));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label).clicked()
}

/// Gray card with centered, wrapped text (used when there's no poster).
pub fn card_text(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    // Clipped: a very long title would otherwise spill past the card.
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let ink = ui.visuals().weak_text_color();
    p.rect_filled(rect, CARD_RADIUS, blank_fill(ui));
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), egui::FontId::proportional(14.0), ink, rect.width() - 16.0);
    job.halign = Align::Center; // each line centered around x = 0
    let g = p.layout_job(job);
    p.galley(pos2(rect.center().x, rect.center().y - g.size().y / 2.0), g, ink);
}

/// Draw `text` as a QR code of egui rects (no image files); dark on white so phones scan it in any theme.
pub fn qr_ui(ui: &mut egui::Ui, text: &str) {
    let Ok(code) = qrcode::QrCode::new(text) else {
        muted(ui, tr("Link too long for a QR code"));
        return;
    };
    let (w, quiet, px) = (code.width(), 2, 4.0);
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat((w + 2 * quiet) as f32 * px), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
    for (i, c) in code.to_colors().into_iter().enumerate() {
        if c == qrcode::Color::Dark {
            let p = rect.min + vec2(((i % w) + quiet) as f32, ((i / w) + quiet) as f32) * px;
            ui.painter().rect_filled(egui::Rect::from_min_size(p, egui::Vec2::splat(px)), 0.0, Color32::BLACK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_grid_row_holds_every_column_and_ends_on_the_page_edges() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        // 2310: slots that fill the row exactly, which rounding must not wrap.
        for width in (200..2600).step_by(45).chain([2087, 2310, 2426]) {
            let (mut page, mut posters) = (egui::Rect::NOTHING, vec![]);
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width as f32 + 40.0, 900.0))), ..Default::default() };
            ctx.run_ui(input, |ui| {
                page = egui::Rect::from_min_size(pos2(20.0, 0.0), vec2(width as f32, 900.0));
                posters.clear();
                ui.scope_builder(UiBuilder::new().max_rect(page), |ui| {
                    card_grid(ui, |ui, columns, size| {
                        assert!(size.x <= MAX_CARD_WIDTH, "{size:?} at {width}");
                        posters.extend((0..columns).map(|i| card(ui, size, &i.to_string()).1));
                    });
                    let used = ui.min_rect();
                    assert!(page.expand(0.1).contains_rect(used) && used.height() > posters[0].height(), "{used:?} widens the page at {width}");
                });
            }).drop_without_applying_deltas();
            let (first, last) = (posters[0], posters[posters.len() - 1]);
            assert!((first.top() - last.top()).abs() < 0.1, "the last column wrapped at {width}");
            assert!((first.left() - page.left()).abs() < 0.1, "{first:?} at {width}");
            // Card widths are whole pixels, so each column can fall short by one.
            assert!(last.right() < page.right() + 1.0 && page.right() - last.right() < posters.len() as f32 * GROW + 1.0, "{last:?} at {width}");
        }
    }

    #[test]
    fn consecutive_form_rows_do_not_touch() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut tops = vec![];
        ctx.run_ui(Default::default(), |ui| {
            tops.clear();
            for label in ["Video path", "Folder path"] {
                tops.push(ui.cursor().top());
                form_row(ui, label, &mut String::new(), "", "Open", None, false);
            }
        }).drop_without_applying_deltas();
        assert!(tops[1] - tops[0] >= 32.0 + 8.0, "{tops:?}");
    }

    #[test]
    fn small_text_colors_are_readable_on_their_backgrounds() {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for (text, fill) in [(MUTED, BG), (MUTED, RAISED), (Color32::WHITE, AVATAR[0]), (Color32::WHITE, AVATAR[1])] {
            let ratio = (light(text) + 0.05) / (light(fill) + 0.05);
            assert!(ratio >= 4.5, "{ratio} on {fill:?}");
        }
    }

    #[test]
    fn selecting_a_tab_keeps_its_label_in_the_same_font() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for selected in [false, true] {
                nav_tab(ui, "Home", selected);
            }
        });
        out.textures_delta.clear();
        let fonts: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Home" => Some(&t.galley.job.sections[0].format.font_id.family),
            _ => None,
        }).collect();
        assert_eq!(fonts, vec![&egui::FontFamily::Proportional; 2]);
    }

    /// Runs a field at the top left through `events`, a frame each, answering clipboard commands like eframe with "PASTED"; what was asked for,
    /// and where the last frame drew each text.
    fn drive_field(ctx: &egui::Context, text: &mut String, secret: bool, frames: Vec<Vec<egui::Event>>) -> (Vec<egui::ViewportCommand>, HashMap<String, egui::Pos2>) {
        let (mut asked, mut answers, mut drawn) = (vec![], vec![], HashMap::new());
        for mut events in frames.into_iter().chain([vec![], vec![]]) {
            events.append(&mut answers);
            let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let edit = egui::TextEdit::singleline(text).desired_width(300.0);
                _ = if secret { password_field(ui, edit) } else { text_field(ui, edit) };
            });
            out.textures_delta.clear();
            drawn = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.visual_bounding_rect().center())),
                _ => None,
            }).collect();
            for command in out.viewport_output.into_values().flat_map(|v| v.commands) {
                answers.push(match command {
                    egui::ViewportCommand::RequestCut => egui::Event::Cut,
                    egui::ViewportCommand::RequestCopy => egui::Event::Copy,
                    egui::ViewportCommand::RequestPaste => egui::Event::Paste("PASTED".into()),
                    _ => continue,
                });
                asked.push(command);
            }
        }
        (asked, drawn)
    }

    fn click(at: egui::Pos2, button: egui::PointerButton) -> Vec<Vec<egui::Event>> {
        let press = |pressed| egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE };
        vec![vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], vec![]]
    }

    /// Selects all of a focused field, right-clicks it and picks `item`. `quick`: press and release fall in one frame.
    fn pick(item: &str, text: &mut String, secret: bool, quick: bool) -> Vec<egui::ViewportCommand> {
        use egui::PointerButton::{Primary, Secondary};
        let ctx = egui::Context::default();
        let at = pos2(20.0, 12.0);
        let all = egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        let mut frames = click(at, Primary);
        frames.push(vec![all]);
        let right = click(at, Secondary);
        frames.extend(if quick { vec![right.concat()] } else { right });
        let (_, menu) = drive_field(&ctx, text, secret, frames);
        drive_field(&ctx, text, secret, click(menu[item], Primary)).0
    }

    #[test]
    fn the_right_click_menu_acts_on_the_selection() {
        use egui::ViewportCommand::{RequestCopy, RequestCut, RequestPaste};
        for (item, command, left) in [("Cut", RequestCut, ""), ("Copy", RequestCopy, "some words"), ("Paste", RequestPaste, "PASTED")] {
            for quick in [false, true] {
                let mut text = "some words".to_string();
                assert_eq!(pick(item, &mut text, false, quick), [command.clone()]);
                assert_eq!(text, left);
            }
        }
    }

    #[test]
    fn a_password_can_be_pasted_but_not_copied() {
        for (item, asked, left) in [("Cut", 0, "secret"), ("Copy", 0, "secret"), ("Paste", 1, "PASTED")] {
            let mut text = "secret".to_string();
            assert_eq!(pick(item, &mut text, true, false).len(), asked);
            assert_eq!(text, left);
        }
    }

    #[test]
    fn pasting_works_in_a_field_that_was_not_focused() {
        use egui::PointerButton::{Primary, Secondary};
        let (ctx, mut text) = (egui::Context::default(), String::new());
        let (_, menu) = drive_field(&ctx, &mut text, false, click(pos2(20.0, 12.0), Secondary));
        drive_field(&ctx, &mut text, false, click(menu["Paste"], Primary));
        assert_eq!(text, "PASTED");
    }

    #[test]
    fn a_menu_left_open_in_a_popup_does_not_come_back_with_it() {
        use egui::PointerButton::{Primary, Secondary};
        let (ctx, mut text, mut shown) = (egui::Context::default(), String::new(), HashMap::new());
        let mut run = |events: Vec<egui::Event>, open: Option<bool>| {
            let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let button = ui.button("Open");
                let mut popup = egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                if let Some(open) = open {
                    popup = popup.open_memory(egui::SetOpenCommand::Bool(open));
                }
                shown.remove("field");
                popup.show(|ui| {
                    shown.insert("field".to_string(), text_field(ui, egui::TextEdit::singleline(&mut text)).rect.center());
                    ui.allocate_space(vec2(200.0, 150.0)); // the menu opens over the popup
                });
            });
            out.textures_delta.clear();
            shown.remove("Paste");
            shown.extend(out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Paste" => Some(("Paste".to_string(), t.visual_bounding_rect().center())),
                _ => None,
            }));
            let pasted = out.viewport_output.into_values().flat_map(|v| v.commands).any(|c| c == egui::ViewportCommand::RequestPaste);
            (shown.clone(), pasted)
        };
        run(vec![], Some(true));
        let field = run(vec![], None).0["field"];
        for events in click(field, Secondary) {
            run(events, None);
        }
        assert!(run(vec![], None).0.contains_key("Paste"));
        run(vec![], Some(false));
        run(vec![], None);
        run(vec![], Some(true));
        assert!(!run(vec![], None).0.contains_key("Paste"), "the menu closed with the popup");
        // Twice: the second right click moves the menu.
        for at in [field, field - vec2(40.0, 0.0)] {
            // Press and release within one frame, which also raises the popup.
            run(click(at, Secondary).concat(), None);
        }
        let escape = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        run(vec![escape], None);
        let left = run(vec![], None).0;
        assert!(!left.contains_key("Paste") && left.contains_key("field"), "Escape closes the menu only");
        run(click(field, Secondary).concat(), None);
        let at = run(vec![], None).0["Paste"];
        let pasted = click(at, Primary).into_iter().filter(|e| run(e.clone(), None).1).count();
        assert_eq!(pasted, 1);
        assert!(run(vec![], None).0.contains_key("field"), "the popup stays open");
    }

    #[test]
    fn the_mouse_selects_in_an_unfocused_field_after_a_touch() {
        let (from, to) = (pos2(9.0, 12.0), pos2(290.0, 12.0));
        let touch = |phase| egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: pos2(200.0, 200.0), force: None };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let copied = |finger: bool| {
            let (ctx, mut text, mut id) = (egui::Context::default(), "some words here".to_string(), egui::Id::NULL);
            let mut press = vec![button(from, true)];
            let mut frames = vec![vec![], vec![touch(egui::TouchPhase::Start)], vec![touch(egui::TouchPhase::End)], vec![egui::Event::PointerMoved(from)]];
            if finger {
                press.insert(0, touch(egui::TouchPhase::Start));
            }
            // The pointer moves on after the release: the drag must have ended.
            frames.extend([press, vec![egui::Event::PointerMoved(to)], vec![button(to, false)], vec![egui::Event::PointerMoved(from)]]);
            for events in frames {
                let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
                ctx.run_ui(input, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        id = text_field(ui, egui::TextEdit::singleline(&mut text).desired_width(300.0)).id;
                        ui.allocate_space(vec2(300.0, 900.0));
                    });
                }).textures_delta.clear();
            }
            let range = egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range());
            range.map(|r| r.slice_str(&text).to_string()).unwrap_or_default()
        };
        assert_eq!(copied(false), "some words here");
        assert_eq!(copied(true), "", "a finger scrolls the page");
    }

    #[test]
    fn hovering_a_cut_off_error_shows_all_of_it() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let error = "a long reason ".repeat(20);
        let full = format!("Couldn't load: {error}");
        // Whether the text is drawn uncut, `secs` in, with the pointer resting on the row's label.
        let whole = |secs: f64| {
            let events = if secs == 0.0 { vec![egui::Event::PointerMoved(egui::pos2(200.0, 16.0))] } else { vec![] };
            let input = egui::RawInput { time: Some(secs), events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| _ = load_error(ui, &error));
            out.textures_delta.clear();
            out.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == full && !t.galley.elided)).count()
        };
        assert_eq!(whole(0.0), 0, "cut off in the row");
        let shown = (1..20).map(|i| whole(f64::from(i) * 0.2)).max();
        assert_eq!(shown, Some(1), "once, in the tooltip");
    }

    #[test]
    fn tab_scrolls_the_next_poster_into_view() {
        let ctx = egui::Context::default();
        let mut visible = false;
        for i in 0..20 {
            let mut input = egui::RawInput { time: Some(i as f64 / 10.0), screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 400.0))), ..Default::default() };
            if i == 2 {
                input.events.push(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
            }
            ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let (first, _) = card(ui, CARD, "First");
                    if i == 1 {
                        first.request_focus();
                    }
                    let (next, _) = card(ui, CARD, "Next");
                    visible = next.has_focus() && next.rect.bottom() <= ui.clip_rect().bottom() + 1.0;
                });
            }).textures_delta.clear();
        }
        assert!(visible);
    }

    #[test]
    fn scrolling_to_a_heading_leaves_it_below_the_header() {
        let ctx = egui::Context::default();
        let mut top = 0.0;
        // Enough frames for the scroll animation to end.
        for i in 0..60 {
            let input = egui::RawInput { time: Some(i as f64 / 10.0), screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), ..Default::default() };
            ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(900.0);
                    let r = ui.label("Streams").rect;
                    if i == 2 {
                        scroll_below_header(ui, r);
                    }
                    top = r.top();
                    ui.add_space(900.0);
                });
            })
            .textures_delta
            .clear();
        }
        assert!((HEADER_H..HEADER_H + 40.0).contains(&top), "heading at {top}");
    }

    #[test]
    fn a_painted_slider_is_read_out_and_moved_by_a_screen_reader() {
        use egui::accesskit::{Action, ActionData, ActionRequest, NodeId, Role, TreeId};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |asked: Option<(NodeId, Action, Option<ActionData>)>| {
            let events = asked.map(|(target_node, action, data)| egui::Event::AccessKitActionRequest(ActionRequest { action, target_tree: TreeId::ROOT, target_node, data })).into_iter().collect();
            let mut moved = None;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                let r = ui.interact(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 20.0)), ui.scope_id().with("s"), Sense::click());
                moved = slider_node(ui, &r, "Seek", 30.0, 60.0, "0:30 of 1:00".into());
            });
            out.textures_delta.clear();
            let slider = out.platform_output.accesskit_update.unwrap().nodes.into_iter().find(|(_, n)| n.role() == Role::Slider).unwrap();
            (slider, moved)
        };
        let ((id, node), moved) = frame(None);
        assert_eq!((node.label(), node.value(), node.max_numeric_value()), (Some("Seek"), Some("0:30 of 1:00"), Some(60.0)));
        assert!(moved.is_none());
        assert!(matches!(frame(Some((id, Action::Increment, None))).1, Some(SliderMove::By(1.0))));
        assert!(matches!(frame(Some((id, Action::Decrement, None))).1, Some(SliderMove::By(-1.0))));
        let far = Some(ActionData::NumericValue(900.0));
        assert!(matches!(frame(Some((id, Action::SetValue, far))).1, Some(SliderMove::To(60.0))), "kept within the range");
    }

    #[test]
    fn a_question_left_behind_is_not_waiting_on_return() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |shown: bool, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| if shown {
                assert!(!confirm_button(ui, "Clear", "Sure?", true, None));
            });
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            nodes.iter().find(|(_, n)| n.label() == Some("Clear")).and_then(|(_, n)| n.bounds())
        };
        frame(true, vec![]);
        let at = frame(true, vec![]).unwrap();
        for events in click(pos2(at.x0 as f32 + 5.0, at.y0 as f32 + 5.0), egui::PointerButton::Primary) {
            frame(true, events);
        }
        assert!(frame(true, vec![]).is_none(), "it asks");
        frame(false, vec![]);
        frame(false, vec![]);
        assert!(frame(true, vec![]).is_some(), "the button is back");
    }

    #[test]
    fn accent_name_decodes_with_fallback() {
        assert_eq!(accent_index("Green"), 2);
        assert_eq!(accent_index("nope"), 0);
    }

    #[test]
    fn the_theme_carries_the_accent() {
        let ctx = egui::Context::default();
        apply_theme(&ctx, true, ACCENTS[2].1);
        assert_eq!(accent(&ctx), ACCENTS[2].1);
        apply_theme(&ctx, false, ACCENTS[3].1);
        assert_eq!(accent(&ctx), ACCENTS[3].1);
    }

    #[test]
    fn a_focused_card_grows_at_once_with_reduced_motion() {
        for reduced in [false, true] {
            let ctx = egui::Context::default();
            motion::set_reduced(&ctx, reduced);
            let width = |focus: bool| {
                let mut width = 0.0;
                ctx.run_ui(Default::default(), |ui| {
                    let (r, rect) = card(ui, CARD, "Film");
                    if focus {
                        r.request_focus();
                    }
                    width = rect.width();
                }).textures_delta.clear();
                width
            };
            assert_eq!(width(true), CARD.x);
            assert_eq!(width(false) > CARD.x + 7.0, reduced);
        }
    }

    #[test]
    fn emoji_fonts_are_bundled() {
        // Addon text is full of emoji; they must not depend on the OS having an emoji font.
        let f = egui::FontDefinitions::default();
        assert!(f.families[&egui::FontFamily::Proportional].iter().any(|n| n == "NotoEmoji-Regular"));
    }

    #[test]
    fn field_rows_line_up() {
        let (ctx, mut xs) = (egui::Context::default(), Vec::new());
        ctx.run_ui(Default::default(), |ui| {
            xs.clear();
            for label in ["A", "A longer label"] {
                field_row(ui, label, |ui, _| xs.push(ui.cursor().left()));
            }
        })
        .drop_without_applying_deltas();
        assert_eq!(xs[0], xs[1]);
    }

    #[test]
    fn captions_stay_narrow() {
        let (ctx, mut cap) = (egui::Context::default(), 0.0);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 800.0))), ..Default::default() };
        ctx.run_ui(input, |ui| {
            cap = caption(ui, "word ".repeat(400)).rect.width();
        })
        .drop_without_applying_deltas();
        assert!(cap > 600.0 && cap <= 720.0, "{cap}");
    }

    #[test]
    fn long_dismissible_message_keeps_its_button_in_view() {
        let (ctx, mut used, mut max) = (egui::Context::default(), 0.0, 0.0);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 400.0))), ..Default::default() };
        ctx.run_ui(input, |ui| {
            dismissible(ui, "error ".repeat(100));
            (used, max) = (ui.min_rect().right(), ui.max_rect().right());
        })
        .drop_without_applying_deltas();
        assert!(used <= max, "{used} > {max}");
    }

    #[test]
    fn pills_and_dropdowns_wrap_to_the_next_row_and_restore_the_style() {
        let (ctx, mut rects, mut same) = (egui::Context::default(), Vec::new(), false);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0))), ..Default::default() };
        ctx.run_ui(input, |ui| {
            rects.clear();
            let before = ui.visuals().widgets.inactive.weak_bg_fill;
            ui.horizontal_wrapped(|ui| {
                for i in 0..4 {
                    rects.push(secondary_button(ui, "A button label").rect);
                    rects.push(dropdown(ui, i, "Name", "A dropdown label", |_| ()).response.rect);
                }
            });
            same = ui.visuals().widgets.inactive.weak_bg_fill == before;
        })
        .drop_without_applying_deltas();
        assert!(rects.iter().all(|r| r.right() <= 300.0), "{rects:?}");
        assert!(rects.last().unwrap().top() > rects[0].bottom());
        assert!(same);
    }

    /// Shapes of the last of a few frames of `add`, with the pointer at `pointer`.
    fn painted(pointer: egui::Pos2, mut add: impl FnMut(&mut egui::Ui)) -> Vec<egui::Shape> {
        let ctx = egui::Context::default();
        let mut shapes = vec![];
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput { events: vec![egui::Event::PointerMoved(pointer)], ..Default::default() }, &mut add);
            out.textures_delta.clear();
            shapes = std::mem::take(&mut out.shapes).into_iter().map(|s| s.shape).collect();
        }
        shapes
    }

    /// Index of the backing that covers `rect`, and its fill at the top.
    fn backing(shapes: &[egui::Shape], rect: egui::Rect) -> (usize, Color32) {
        let found = shapes.iter().enumerate().find_map(|(i, s)| match s {
            egui::Shape::Vec(parts) => match &parts[..] {
                [egui::Shape::Mesh(body), _, _] if (body.calc_bounds().center() - rect.center()).length() < 1.0 => Some((i, body.vertices[0].color)),
                _ => None,
            },
            _ => None,
        });
        found.expect("button should have a backing")
    }

    #[test]
    fn the_backing_is_under_the_label_and_follows_hover() {
        let mut rect = egui::Rect::NOTHING;
        let mut frame = |at| painted(at, |ui| rect = primary_button(ui, "Go").rect);
        let idle = frame(pos2(900.0, 900.0));
        let hovered = frame(pos2(20.0, 20.0));
        let (at, fill) = backing(&idle, rect);
        let label = idle.iter().position(|s| matches!(s, egui::Shape::Text(_))).unwrap();
        assert!(at < label);
        assert_ne!(fill, backing(&hovered, rect).1);
    }

    #[test]
    fn buttons_and_chips_share_two_heights() {
        let away = pos2(900.0, 900.0);
        let mut rects = vec![];
        painted(away, |ui| {
            let small = [Button::primary("Go").show(ui), Button::secondary("Go").icon(icons::PLUS).show(ui), Button::secondary("Go").icon_only(icons::PLUS).show(ui), Button::secondary("Go").wide().show(ui), chip(ui, "Go", true, egui::Role::RadioButton)];
            let large = [Button::primary("Go").large().show(ui), Button::secondary("Go").large().icon(icons::PLUS).show(ui), Button::secondary("Go").large().icon_only(icons::PLUS).show(ui)];
            rects = [small.map(|r| r.rect).to_vec(), large.map(|r| r.rect).to_vec()].concat();
        });
        let heights: Vec<f32> = rects.iter().map(|r| r.height()).collect();
        assert_eq!(heights, [SMALL, SMALL, SMALL, SMALL, SMALL, LARGE, LARGE, LARGE]);
        assert_eq!((rects[2].width(), rects[7].width()), (SMALL_ICON, LARGE), "rows reserve these widths");
    }

    #[test]
    fn an_icon_only_button_is_spoken_by_its_label() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            Button::secondary("Add to queue").icon_only(icons::QUEUE).show(ui);
            Button::secondary("Surprise me").icon(icons::SHUFFLE).show(ui);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let mut names: Vec<_> = nodes.iter().filter(|(_, n)| n.role() == egui::Role::Button).filter_map(|(_, n)| n.label()).collect();
        names.sort();
        assert_eq!(names, ["Add to queue", "Surprise me"]);
    }

    #[test]
    fn labels_read_on_their_buttons_in_both_themes() {
        // WCAG contrast of the label on the button over the page.
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for (dark, page) in [(true, BG), (false, Color32::from_gray(245))] {
            let on = ACCENTS.map(|(_, accent)| Tone::on(dark, accent));
            for tone in [Tone::primary(dark), Tone::secondary(dark)].iter().chain(&on) {
                for fill in tone.fill.into_iter().flatten() {
                    let (a, b) = (light(page.blend(fill)), light(tone.fg));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 4.5, "dark {dark}: {:?} on {fill:?} is {ratio}", tone.fg);
                }
            }
        }
    }

    #[test]
    fn a_switch_moves_its_knob_from_end_to_end() {
        let track = egui::Rect::from_min_size(pos2(100.0, 50.0), SWITCH);
        let (off, on) = (knob_rect(track, 0.0), knob_rect(track, 1.0));
        assert_eq!((off.left() - track.left(), track.right() - on.right()), (3.0, 3.0));
        for knob in [off, on] {
            assert_eq!((knob.size(), knob.center().y), (KNOB, track.center().y));
        }
    }

    #[test]
    fn a_switch_shows_its_knob_in_both_themes() {
        // WCAG contrast of the knob on its track, before the shading.
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for (dark, page) in [(true, BG), (false, Color32::WHITE)] {
            for ((name, accent), on) in ACCENTS.iter().flat_map(|a| [(a, false), (a, true)]) {
                let (tone, knob) = switch_look(dark, *accent, on);
                let (a, b) = (light(page.blend(tone.fill[0][0])), light(knob));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 3.0, "dark {dark}, {name}, on {on}: {ratio}");
            }
        }
    }

    #[test]
    fn labels_read_on_clear_buttons_over_a_white_picture() {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        // A banner's shade is at least this strong where its buttons are.
        let shaded = Color32::WHITE.blend(BG.gamma_multiply(0.6));
        for tone in [Tone::play(true), Tone::clear(true)] {
            for fill in tone.fill.into_iter().flatten() {
                let ratio = (light(tone.fg) + 0.05) / (light(shaded.blend(fill)) + 0.05);
                assert!(ratio >= 4.5, "{:?} on {fill:?} is {ratio}", tone.fg);
            }
        }
    }

    #[test]
    fn an_icon_only_menu_button_keeps_its_name_and_opens() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut opened = false;
        let mut frame = |events| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                opened |= Button::secondary("Add to queue").icon_only(icons::QUEUE).menu(ui, Default::default(), |_| ()).is_some();
            });
            out.textures_delta.clear();
            out.platform_output.accesskit_update.unwrap().nodes
        };
        frame(vec![]);
        let nodes = frame(vec![]);
        let b = nodes.iter().find(|(_, n)| n.label() == Some("Add to queue")).and_then(|(_, n)| n.bounds()).unwrap();
        let pos = pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0);
        let press = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(vec![egui::Event::PointerMoved(pos), press(true)]);
        frame(vec![press(false)]);
        frame(vec![]);
        assert!(opened);
    }

    #[test]
    fn a_disabled_button_fades_its_glass_once() {
        let away = pos2(900.0, 900.0);
        let mut rect = egui::Rect::NOTHING;
        let enabled = painted(away, |ui| rect = secondary_button(ui, "Go").rect);
        let enabled = backing(&enabled, rect).1;
        let alone = painted(away, |ui| rect = Button::secondary("Go").enabled(false).show(ui).rect);
        let alone = backing(&alone, rect).1;
        let in_ui = painted(away, |ui| rect = ui.add_enabled_ui(false, |ui| secondary_button(ui, "Go")).inner.rect);
        assert_ne!(alone, enabled);
        assert_eq!(alone, backing(&in_ui, rect).1);
    }

    #[test]
    fn a_dropdown_is_read_out_and_works_from_the_keyboard() {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut picked = 1;
        let mut frame = |keys: &[egui::Key]| {
            let events = keys.iter().map(|&key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }).collect();
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                dropdown(ui, "d", "Name", "Shown", |ui| {
                    for (n, label) in [(1, "One"), (2, "Two")] {
                        option_value(ui, &mut picked, n, label);
                    }
                });
            });
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let combo = nodes.iter().any(|(_, n)| n.role() == Role::ComboBox && n.label() == Some("Name") && n.value() == Some("Shown"));
            (combo, nodes.iter().any(|(_, n)| n.role() == Role::ListBox), picked)
        };
        assert_eq!(frame(&[]), (true, false, 1));
        for key in [egui::Key::Tab, egui::Key::Enter, egui::Key::ArrowDown] {
            frame(&[key]);
            frame(&[]);
        }
        assert!(frame(&[]).1, "the open menu is a list");
        for _ in 0..2 {
            if frame(&[]).2 == 1 {
                frame(&[egui::Key::ArrowDown]);
                frame(&[egui::Key::Enter]);
            }
        }
        assert_eq!(frame(&[]).2, 2);
    }

    #[test]
    fn labelled_chips_go_under_a_label_they_do_not_fit_beside() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        for (width, beside) in [(300.0, true), (120.0, false)] {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.set_max_width(width);
                labelled_chips(ui, "Font", &[("Sans", true), ("Mono", false)]);
            });
            out.textures_delta.clear();
            let at = |text: &str| out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            }).unwrap();
            assert_eq!(at("Font").y_range().intersects(at("Mono").y_range()), beside, "{width}");
            assert!(at("Mono").right() <= width + 8.0);
        }
    }

    #[test]
    fn a_dropdown_opens_its_options_and_takes_a_pick() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut picked = 1;
        let mut frame = |events| {
            let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                dropdown(ui, "d", "Name", "Shown", |ui| {
                    for (n, label) in [(1, "One"), (2, "Two")] {
                        option_value(ui, &mut picked, n, label);
                    }
                });
            });
            out.textures_delta.clear();
            let texts = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.visual_bounding_rect().center())) } else { None });
            (texts.collect::<HashMap<_, _>>(), picked)
        };
        let closed = frame(vec![]).0;
        assert!(!closed.contains_key("Two"));
        for events in click(closed["Shown"], egui::PointerButton::Primary) {
            frame(events);
        }
        let open = frame(vec![]).0;
        for events in click(open["Two"], egui::PointerButton::Primary) {
            frame(events);
        }
        let (after, picked) = frame(vec![]);
        assert_eq!(picked, 2);
        assert!(!after.contains_key("Two"), "a pick closes the menu");
    }
}
