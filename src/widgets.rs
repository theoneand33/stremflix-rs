//! Reusable egui widgets and the app's theme. Nothing here knows about the app's state or
//! addon types: screens in `main.rs` compose these and own what they mean.

use eframe::egui;
use egui::{Align, Color32, Layout, RichText, Sense, UiBuilder, pos2, vec2};
use std::sync::Arc;
use stremflix_rs::i18n::{mark, tr};
use stremflix_rs::trf;

mod group;
pub use group::{Group, Text, group, pane};

/// Dark palette (warm "stone" grays): page, raised surface, hairline border, card year text.
pub const BG: Color32 = Color32::from_rgb(12, 10, 9);
pub const RAISED: Color32 = Color32::from_rgb(28, 25, 23);
/// rgba(231, 229, 228, 0.08), premultiplied.
pub const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 20);
pub const MUTED: Color32 = Color32::from_rgb(138, 131, 126);
/// Fill of the dark round and pill buttons, and the hovered shade.
const DARK_BUTTON: [Color32; 2] = [Color32::from_rgb(41, 40, 46), Color32::from_rgb(58, 56, 64)];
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
        v.menu_corner_radius = 12.into();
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

/// Phosphor Fill weight (same codepoints as Regular); used for play and pause.
pub fn fill() -> egui::FontFamily {
    egui::FontFamily::Name("Phosphor-Fill".into())
}

/// Phosphor Regular alone. Inter has its own glyphs at some Phosphor codepoints (e.g. ARROW_LEFT), so icons must not go through Inter.
pub fn phosphor() -> egui::FontFamily {
    egui::FontFamily::Name("Phosphor".into())
}

/// Bold weight of the UI font (egui's `strong()` only brightens the color).
pub fn bold() -> egui::FontFamily {
    egui::FontFamily::Name("bold".into())
}

/// Phosphor Regular codepoints used by the UI.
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
    // Phosphor icons (MIT). Kept as the last fallback: it also maps a-z for ligatures.
    f.font_data.insert("Phosphor".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Phosphor.ttf"))));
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
    let c = if ui.visuals().dark_mode { Color32::from_rgb(231, 229, 228) } else { ui.visuals().strong_text_color() };
    ui.label(RichText::new(title).size(18.0).color(c));
    ui.add_space(8.0);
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

pub fn field_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let c = ui.visuals().text_color();
    ui.label(RichText::new(text).size(15.0).color(c))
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
    tone: fn(bool) -> Tone,
    height: f32,
    label: &'a str,
    icon: Option<&'a str>,
    label_hidden: bool,
    /// Opacity and scale of the icon, whose slot keeps its size.
    icon_look: (f32, f32),
    enabled: bool,
    wide: bool,
}

impl<'a> Button<'a> {
    /// The main action of its row or page.
    pub fn primary(label: &'a str) -> Self {
        Self { tone: Tone::primary, height: SMALL, label, icon: None, label_hidden: false, icon_look: (1.0, 1.0), enabled: true, wide: false }
    }
    /// Every other action.
    pub fn secondary(label: &'a str) -> Self {
        Self { tone: Tone::secondary, ..Self::primary(label) }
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

    pub fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let enabled = self.enabled;
        self.add(ui, |ui, b| (ui.add_enabled(enabled, b), ())).0
    }

    /// Shows the button; a click opens a menu with `content`.
    pub fn menu<R>(self, ui: &mut egui::Ui, config: egui::containers::menu::MenuConfig, content: impl FnOnce(&mut egui::Ui) -> R) -> Option<egui::InnerResponse<R>> {
        self.add(ui, |ui, b| egui::containers::menu::MenuButton::from_button(b).config(config).ui(ui, content)).1
    }

    /// Adds the button `add` makes on its glass.
    fn add<R>(self, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, egui::Button<'a>) -> (egui::Response, R)) -> (egui::Response, R) {
        let large = self.height == LARGE;
        let dark = ui.visuals().dark_mode;
        let tone = (self.tone)(dark);
        let tone = if large { tone.thin(dark) } else { tone };
        let icon_size = if large { 18.0 } else { 16.0 };
        let mut content = egui::Atoms::default();
        if let Some(icon) = self.icon {
            let (icon, (opacity, scale)) = (icon.to_owned(), self.icon_look);
            content.push_right(egui::Atom::paint(vec2(icon_size, icon_size), move |ui, args| {
                ui.painter().text(args.rect.center(), egui::Align2::CENTER_CENTER, &icon, egui::FontId::new(icon_size * scale, phosphor()), args.fallback_text_color.gamma_multiply(opacity));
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
        let (r, inner) = with_widgets(ui, label_color, |ui| add(ui, button));
        (ui.spacing_mut().button_padding, ui.spacing_mut().icon_spacing) = (padding, gap);
        let highlight = r.enabled() && (r.hovered() || r.has_focus() || r.is_pointer_button_down_on());
        let mut painter = ui.painter().clone();
        // A button disabled on its own, not with its whole ui, is faded by egui; fade its backing too.
        if !r.enabled() && ui.is_enabled() {
            painter.multiply_opacity(ui.visuals().disabled_alpha());
        }
        painter.set(slot, tone.glass(ui.ctx(), r.rect, highlight));
        focus_ring(ui, &r, pill_radius(r.rect));
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        (if self.label_hidden { r.accessible_name(self.label).on_hover_text(self.label) } else { r }, inner)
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

/// Colors of a glass control: body [normal, highlighted], rim, strength of the sheen, and label.
#[derive(Clone, Copy)]
pub struct Tone {
    fill: [Color32; 2],
    rim: Color32,
    sheen: u8,
    fg: Color32,
    /// How much of its body it keeps over a picture.
    keep: f32,
}

/// Blurred copies of the pictures on the page, to show through the glass that floats over them.
#[derive(Clone)]
pub struct Frost {
    /// Where the pictures are on screen.
    pub area: egui::Rect,
    /// Bottom first: one fades in over the other.
    pub pictures: Vec<FrostPicture>,
}

#[derive(Clone)]
pub struct FrostPicture {
    pub texture: egui::TextureId,
    /// The part of the picture shown in the area.
    pub uv: egui::Rect,
    pub opacity: f32,
}

/// Darkens the picture behind dark glass, so a label reads over a white one too.
const FROST_SHADE: u8 = 110;

impl Frost {
    /// The pictures behind a fully rounded control at `rect`.
    pub fn behind(&self, rect: egui::Rect, dark: bool) -> egui::Shape {
        let shape = |p: &FrostPicture| {
            let uv = |at: egui::Pos2| p.uv.lerp_inside((at - self.area.min) / self.area.size());
            let shade = Color32::from_gray(if dark { FROST_SHADE } else { 255 }).gamma_multiply(p.opacity);
            egui::epaint::RectShape::filled(rect, pill_radius(rect), shade).with_texture(p.texture, egui::Rect::from_min_max(uv(rect.min), uv(rect.max))).into()
        };
        egui::Shape::Vec(self.pictures.iter().map(shape).collect())
    }

    /// How much of what is under the pictures they hide together.
    pub fn opacity(&self) -> f32 {
        1.0 - self.pictures.iter().map(|p| 1.0 - p.opacity).product::<f32>()
    }

    pub fn faded(mut self, by: f32) -> Self {
        self.pictures.iter_mut().for_each(|p| p.opacity *= by);
        self
    }
}

impl Tone {
    /// Thinner, for a control over a picture, which shows through blurred (see [`Frost`]).
    /// The light theme's pale glass needs its body to keep dark text readable.
    fn thin(self, dark: bool) -> Self {
        if dark { Self { fill: self.fill.map(|c| c.gamma_multiply(self.keep)), rim: self.rim.gamma_multiply(1.3), ..self } } else { self }
    }

    /// The main action: pale frost, or smoke on the light theme.
    pub fn primary(dark: bool) -> Self {
        let fill = if dark { [faded(112, 111, 118, 214), faded(120, 119, 126, 230)] } else { [faded(52, 51, 58, 225), faded(78, 77, 84, 230)] };
        Self { fill, rim: Color32::from_white_alpha(107), sheen: 26, fg: Color32::WHITE, keep: 0.85 }
    }

    /// Every other action, and a choice that is off.
    pub fn secondary(dark: bool) -> Self {
        let (fill, fg) = if dark { ([faded(36, 35, 43, 220), faded(54, 53, 60, 225)], WARM_WHITE) } else { ([faded(212, 212, 214, 225), faded(226, 226, 228, 230)], Color32::BLACK) };
        Self { fg, ..Self::plain(fill) }
    }

    /// A choice that is on: the glass tinted with `accent`.
    pub fn on(dark: bool, accent: Color32) -> Self {
        let mix = |base: Color32, t, alpha| {
            let c = base.lerp_to_gamma(accent, t);
            faded(c.r(), c.g(), c.b(), alpha)
        };
        if dark {
            let base = Color32::from_rgb(36, 35, 43);
            Self { fill: [mix(base, 0.5, 219), mix(base, 0.65, 225)], rim: mix(Color32::WHITE, 0.4, 153), sheen: 20, fg: Color32::WHITE, keep: 1.0 }
        } else {
            Self { fill: [mix(Color32::WHITE, 0.3, 235), mix(Color32::WHITE, 0.4, 235)], rim: mix(Color32::WHITE, 0.7, 153), sheen: 20, fg: mix(Color32::BLACK, 0.5, 255), keep: 1.0 }
        }
    }

    /// Part of the way `t` to `to`.
    fn toward(&self, to: &Self, t: f32) -> Self {
        let mix = |a: Color32, b| a.lerp_to_gamma(b, t);
        Self {
            fill: [mix(self.fill[0], to.fill[0]), mix(self.fill[1], to.fill[1])],
            rim: mix(self.rim, to.rim),
            sheen: egui::lerp(f32::from(self.sheen)..=f32::from(to.sheen), t).round() as u8,
            fg: mix(self.fg, to.fg),
            keep: egui::lerp(self.keep..=to.keep, t),
        }
    }

    /// Glass with the neutral rim and sheen.
    fn plain(fill: [Color32; 2]) -> Self {
        Self { fill, rim: Color32::from_white_alpha(48), sheen: 16, fg: Color32::WHITE, keep: 0.45 }
    }

    /// Backing of every filled button: a bright top edge over the body, and a sheen at its foot.
    pub fn glass(&self, ctx: &egui::Context, rect: egui::Rect, highlight: bool) -> egui::Shape {
        let radius = pill_radius(rect);
        let sheen = strip(ctx, "glass-sheen", || vec![Color32::TRANSPARENT, Color32::WHITE]);
        let shine = egui::epaint::RectShape::filled(rect, radius, Color32::from_white_alpha(self.sheen))
            .with_texture(sheen, egui::Rect::from_min_max(pos2(0.0, 0.25), pos2(1.0, 0.75)));
        let rim = egui::Shape::rect_stroke(rect, radius, egui::Stroke::new(1.0, self.rim), egui::StrokeKind::Inside);
        let body = egui::Shape::rect_filled(rect.with_min_y(rect.top() + 1.0), radius, self.fill[highlight as usize]);
        egui::Shape::Vec(vec![rim, body, shine.into()])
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

/// A choice that is on or off: tinted with the accent when on, a secondary button when off.
pub fn chip(ui: &mut egui::Ui, label: &str, selected: bool, role: egui::Role) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let tone = if selected { Tone::on(dark, accent(ui.ctx())) } else { Tone::secondary(dark) };
    let g = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::new(14.0, if selected { bold() } else { egui::FontFamily::Proportional }), tone.fg);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 24.0, SMALL), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(role, true, selected, label));
    ui.painter().add(tone.glass(ui.ctx(), rect, r.hovered()));
    focus_ring(ui, &r, pill_radius(rect));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, tone.fg);
    // A filter strip scrolls sideways.
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Single-line filters scroll independently of the poster grid.
pub fn filter_strip(ui: &mut egui::Ui, salt: impl egui::AsIdSalt, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::horizontal().id_salt(salt).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            add(ui);
        });
    });
}

/// Wrapping line of `chip`s.
pub fn chip_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        add(ui);
    });
}

/// Color dot with an accent ring when selected.
pub fn swatch(ui: &mut egui::Ui, name: &str, color: Color32, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, name));
    focus_ring(ui, &r, 15);
    if selected || r.hovered() {
        ui.painter().circle_stroke(rect.center(), 13.0, egui::Stroke::new(2.0, if selected { accent(ui.ctx()) } else { Color32::from_gray(120) }));
    }
    ui.painter().circle_filled(rect.center(), 9.0, color);
    // Edge, so a dot the color of the panel (white on the light theme) still shows.
    ui.painter().circle_stroke(rect.center(), 9.0, egui::Stroke::new(1.0, tint(ui, 50)));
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
    ui.add_sized([STEPPER_VALUE, 30.0], egui::Label::new(RichText::new(value).size(14.0).color(ui.visuals().strong_text_color())));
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

/// Shading of a switch from top to bottom, one step per point: white of that alpha, or black where negative.
/// The track is sunk into its row: shadow under its top edge, light on its lower one.
const TRACK_SHADE: [i16; 24] = [-130, -110, -80, -52, -30, -14, -5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 12, 40, 80];
/// The knob is raised: light on its top edge, shadow around its foot.
const KNOB_SHADE: [i16; 18] = [230, 120, 45, 12, 0, 0, 0, 0, 0, 0, 0, -4, -10, -18, -30, -44, -62, -84];

/// The glass of a switch's track and the color of its knob.
fn switch_look(dark: bool, accent: Color32, on: bool) -> (Tone, Color32) {
    match (on, dark) {
        // Deep glass on the light theme too: its pale one barely differs from a track that is off.
        (true, _) => (Tone::on(true, accent), WARM_WHITE),
        (false, true) => (Tone::secondary(true), Color32::from_rgb(168, 162, 158)),
        (false, false) => (Tone::secondary(false), Color32::from_gray(110)),
    }
}

/// Paints the switch of the row `id`: a sunken glass track that takes the accent, and a raised knob that slides.
fn switch(ui: &egui::Ui, id: egui::Id, track: egui::Rect, on: bool) {
    let t = ui.ctx().animate_bool_with_time(id, on, 0.12);
    let (p, ctx, dark) = (ui.painter(), ui.ctx(), ui.visuals().dark_mode);
    let [(off, off_knob), (on, on_knob)] = [false, true].map(|on| switch_look(dark, accent(ctx), on));
    p.add(off.toward(&on, t).glass(ctx, track, false));
    p.add(shade(ctx, "switch-track", track, &TRACK_SHADE, 1.0));
    let knob = knob_rect(track, t);
    let shadow = egui::epaint::Shadow { offset: [0, 2], blur: 4, spread: 0, color: Color32::from_black_alpha(if dark { 150 } else { 90 }) };
    p.add(shadow.as_shape(knob, pill_radius(knob)));
    p.rect_filled(knob, pill_radius(knob), off_knob.lerp_to_gamma(on_knob, t));
    // Softer on the gray knob, where full white is a hard line.
    p.add(shade(ctx, "switch-knob", knob, &KNOB_SHADE, egui::lerp(0.5..=1.0, t)));
}

/// Where the knob is, `t` of the way from off to on: as far from the track's ends as from its long edges.
fn knob_rect(track: egui::Rect, t: f32) -> egui::Rect {
    let room = track.shrink((track.height() - KNOB.y) / 2.0);
    egui::Rect::from_min_size(pos2(egui::lerp(room.left()..=room.right() - KNOB.x, t), room.top()), KNOB)
}

/// Light and shadow over the pill `rect`: `steps` from its top to its foot, white of that alpha, or black where negative, all scaled by `strength`.
fn shade(ctx: &egui::Context, name: &'static str, rect: egui::Rect, steps: &[i16], strength: f32) -> egui::Shape {
    let texture = strip(ctx, name, || steps.iter().map(|&a| if a < 0 { Color32::from_black_alpha(-a as u8) } else { Color32::from_white_alpha(a as u8) }).collect());
    egui::epaint::RectShape::filled(rect, pill_radius(rect), Color32::WHITE.gamma_multiply(strength)).with_texture(texture, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))).into()
}

/// A one pixel wide texture of `colors` from top to bottom, made once per `name` and stretched across what it covers.
fn strip(ctx: &egui::Context, name: &'static str, colors: impl FnOnce() -> Vec<Color32>) -> egui::TextureId {
    let id = egui::Id::unique(name);
    let texture = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let colors = colors();
        let texture = ctx.load_texture(name, egui::ColorImage::new([1, colors.len()], colors), egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
        texture
    });
    texture.id()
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
    let size = vec2(ui.available_width() - reserve, 36.0);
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

/// Width of a [`dropdown`] that shows `text`: [`DROPDOWN`], or more for a longer text.
pub fn dropdown_width(ui: &egui::Ui, text: &str) -> f32 {
    let s = ui.spacing();
    let text = ui.painter().layout_no_wrap(text.into(), egui::TextStyle::Button.resolve(ui.style()), Color32::PLACEHOLDER).size().x;
    (text + s.icon_spacing + s.icon_width + 2.0 * s.button_padding.x).ceil().max(DROPDOWN)
}

/// Field look for the buttons drawn next in `ui`: field fill and a thin edge that brightens on hover and takes the accent while open.
pub fn field_style(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    let accent = v.selection.bg_fill;
    let (field, edge, edge_hover) = if v.dark_mode { (v.extreme_bg_color, Color32::from_gray(60), Color32::from_gray(110)) } else { (v.extreme_bg_color, Color32::from_gray(205), Color32::from_gray(150)) };
    let w = &mut v.widgets;
    for (st, edge) in [(&mut w.inactive, edge), (&mut w.hovered, edge_hover), (&mut w.active, edge_hover), (&mut w.open, accent)] {
        (st.weak_bg_fill, st.bg_stroke, st.corner_radius) = (field, egui::Stroke::new(1.0, edge), 8.into());
    }
}

/// The app's dropdown: a field-styled button with a chevron over a rounded, shadowed menu
/// whose picked row is an accent wash instead of a solid fill. `name` is what a screen reader calls it.
pub fn dropdown<'a, R>(
    ui: &mut egui::Ui,
    id_salt: impl egui::AsIdSalt,
    name: &str,
    text: impl egui::IntoAtoms<'a>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let r = with_widgets(ui, field_style, |ui| {
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(text)
            .wrap_mode(egui::TextWrapMode::Extend)
            .icon(|ui, rect, vis, open| {
                // Thin chevron that flips up while the menu is open.
                let (c, s) = (rect.center(), rect.height().min(rect.width()) * 0.3);
                let dy = if open { -s / 2.0 } else { s / 2.0 };
                let tip = pos2(c.x, c.y + dy);
                let stroke = egui::Stroke::new(1.5, vis.fg_stroke.color);
                ui.painter().line(vec![pos2(c.x - s, c.y - dy), tip, pos2(c.x + s, c.y - dy)], stroke);
            })
            .popup_style(egui::style::StyleModifier::from(|s: &mut egui::Style| {
                let dark = s.visuals.dark_mode;
                let v = &mut s.visuals;
                v.window_fill = if dark { Color32::from_gray(30) } else { Color32::WHITE };
                v.window_stroke = egui::Stroke::new(1.0, Color32::from_gray(if dark { 52 } else { 215 }));
                v.menu_corner_radius = 10.into();
                v.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if dark { 140 } else { 45 }) };
                let a = v.selection.bg_fill;
                v.selection.bg_fill = Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), if dark { 100 } else { 55 });
                v.selection.stroke.color = v.strong_text_color();
                let hover = if dark { Color32::from_gray(48) } else { Color32::from_gray(236) };
                for st in [&mut v.widgets.hovered, &mut v.widgets.active] {
                    st.weak_bg_fill = hover;
                }
                for st in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
                    st.corner_radius = 6.into();
                }
                s.spacing.menu_margin = egui::Margin::same(6);
                s.spacing.button_padding = vec2(12.0, 7.0);
                s.spacing.item_spacing.y = 2.0;
            }))
            .show_ui(ui, add)
    });
    egui::InnerResponse { response: r.response.accessible_name(name), ..r }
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
    outlined(ui, |ui| field_with_menu(ui, as_tall_as_a_button(edit), true))
}

/// A [`text_field`] without its look, where the panel around it is the field.
pub fn bare_text_field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    field_with_menu(ui, edit.frame(egui::Frame::NONE), true)
}

/// The edge a text field shares with the dropdowns; the accent while focused.
fn outlined(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    let r = with_widgets(ui, field_style, add);
    if r.has_focus() {
        ui.painter().rect_stroke(r.rect, 8, egui::Stroke::new(1.0, accent(ui.ctx())), egui::StrokeKind::Inside);
    }
    r
}

/// A [`text_field`] with its text masked; the menu won't copy it.
pub fn password_field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    outlined(ui, |ui| field_with_menu(ui, as_tall_as_a_button(edit).password(true), false))
}

/// A field and the button after it share their height.
fn as_tall_as_a_button(edit: egui::TextEdit) -> egui::TextEdit {
    edit.min_size(vec2(0.0, SMALL)).align(egui::Align2([Align::Min, Align::Center]))
}

fn field_with_menu(ui: &mut egui::Ui, edit: egui::TextEdit, copyable: bool) -> egui::Response {
    use egui::{PointerButton::Secondary, ViewportCommand, containers::menu, text_edit::TextEditState};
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
        popup.show(|ui| {
            ui.spacing_mut().button_padding = vec2(12.0, 7.0);
            ui.set_min_width(120.0);
            let selected = copyable && field.range.is_some_and(|r| !r.is_empty());
            for (label, enabled, command) in [(tr("Cut"), selected, ViewportCommand::RequestCut), (tr("Copy"), selected, ViewportCommand::RequestCopy), (tr("Paste"), true, ViewportCommand::RequestPaste)] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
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
        if menu::is_in_menu(ui) {
            menu::MenuState::from_ui(ui, |state, _| state.open_item = Some(id));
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

/// Message followed by a Dismiss button. Returns the button's response.
pub fn dismissible(ui: &mut egui::Ui, message: impl Into<egui::WidgetText>) -> egui::Response {
    ui.horizontal(|ui| {
        // Row as tall as the button, so the message centers on it.
        ui.set_min_height(32.0);
        // Wrapped short of the edge: a long error would otherwise push Dismiss out of the window.
        ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - 100.0).max(40.0));
            ui.add(egui::Label::new(message).wrap());
        });
        secondary_button(ui, tr("Dismiss"))
    })
    .inner
}

/// Frame of the cards that open over a dimmed page.
pub fn dialog_frame(style: &egui::Style) -> egui::Frame {
    egui::Frame::popup(style).corner_radius(14).inner_margin(20)
}

/// Let a [`dialog_frame`] card grow to `height`, for a list that scrolls beyond it. An egui area only offers its content the
/// height it had last frame (400 at first), so a scroll area in it would never get taller.
pub fn dialog_height(ui: &mut egui::Ui, height: f32) {
    ui.set_max_height(height);
}

/// Title of a [`dialog_frame`] card with its close button; true when that is pressed.
pub fn dialog_head(ui: &mut egui::Ui, title: &str) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let close = icon_button(ui, icons::X, tr("Close"), true).clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(heading_text(ui, title, 20.0)).truncate()));
            close
        }).inner
    })
    .inner
}

/// Small caps section heading inside a player popover.
pub fn menu_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(RichText::new(text.to_uppercase()).size(11.5).family(bold()).color(ui.visuals().weak_text_color()));
    ui.add_space(4.0);
}

/// Full-width popover row: accent check when selected, highlight on hover, long labels truncated.
pub fn menu_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    focus_ring(ui, &r, 6);
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 6, tint(ui, 14));
    }
    if selected {
        p.text(pos2(rect.left() + 14.0, rect.center().y), egui::Align2::LEFT_CENTER, icons::CHECK, egui::FontId::new(16.0, phosphor()), accent(ui.ctx()));
    }
    let font = egui::FontId::new(15.0, if selected { bold() } else { egui::FontFamily::Proportional });
    let color = if selected { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 50.0);
    let g = p.layout_job(job);
    p.galley(pos2(rect.left() + 40.0, rect.center().y - g.size().y / 2.0), g, color);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Popup menu row with a leading icon (Settings, Addons …).
pub fn menu_item(ui: &mut egui::Ui, icon: &str, label: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, label));
    focus_ring(ui, &r, 6);
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 6, tint(ui, 14));
    }
    let c = ui.visuals().text_color();
    p.text(pos2(rect.left() + 12.0, rect.center().y), egui::Align2::LEFT_CENTER, icon, egui::FontId::new(16.0, phosphor()), c);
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

/// Buttons laid over a [`list_row`], from its play circle leftwards, at most `width` wide.
pub fn row_actions<R>(ui: &mut egui::Ui, row: &egui::Response, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let right = row.rect.right() - 80.0;
    let rect = egui::Rect::from_x_y_ranges(right - width..=right, row.rect.center().y - 16.0..=row.rect.center().y + 16.0);
    let r = ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), add).inner;
    // The overlay moved the cursor to its own bottom; put it back under the row.
    ui.advance_cursor_after_rect(row.rect);
    r
}

fn content_row(ui: &mut egui::Ui, n: usize, head: String, details: String, reserve: f32, label: String, play: bool) -> egui::Response {
    let (w, text_x, pad) = (ui.available_width().min(960.0), 84.0, 18.0);
    let wrap = (w - text_x - 96.0 - reserve).max(40.0);
    let (strong, weak, panel) = (ui.visuals().strong_text_color(), ui.visuals().weak_text_color(), ui.visuals().panel_fill);
    let p = ui.painter();
    let hg = p.layout(head.clone(), egui::FontId::new(17.0, bold()), strong, wrap);
    let has_details = !details.is_empty();
    let mut job = egui::text::LayoutJob::simple(details.clone(), egui::FontId::proportional(14.0), weak, wrap);
    job.sections[0].format.line_height = Some(20.0);
    let dg = p.layout_job(job);
    let block = hg.size().y + if has_details { 8.0 + dg.size().y } else { 0.0 };
    let h = (pad * 2.0 + block).max(88.0);
    let (rect, r) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    if has_details {
        ui.ctx().accesskit_node_builder(r.id, |n| n.set_description(details));
    }
    let t = ui.ctx().animate_bool(r.id, r.hovered() || r.has_focus());
    // The wash of every hovered row; stronger, and it hides the buttons laid over the row.
    let hover = tint(ui, 14);
    let p = ui.painter();
    // Inset so neighbouring rows' highlights never touch.
    p.rect_filled(rect.shrink2(vec2(4.0, 4.0)), 8, hover.gamma_multiply(t));
    let num = p.layout_no_wrap(n.to_string(), egui::FontId::proportional(24.0), strong);
    p.galley(pos2(rect.left() + text_x / 2.0 - num.size().x / 2.0, rect.center().y - num.size().y / 2.0), num, strong);
    let top = rect.center().y - block / 2.0;
    p.galley(pos2(rect.left() + text_x, top), hg.clone(), strong);
    p.galley(pos2(rect.left() + text_x, top + hg.size().y + 8.0), dg, weak);
    let c = pos2(rect.right() - 48.0, rect.center().y);
    if !play {
        p.text(c, egui::Align2::CENTER_CENTER, icons::CARET_RIGHT, egui::FontId::new(20.0, phosphor()), weak.lerp_to_gamma(strong, t));
        return r;
    }
    // Play button: outlined circle that fills with strong text on hover.
    p.circle(c, 20.0, strong.gamma_multiply(t), (2.0, strong));
    let tri = strong.lerp_to_gamma(panel, t);
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-6.0, -9.0), c + vec2(10.0, 0.0), c + vec2(-6.0, 9.0)], tri, egui::Stroke::NONE));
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

/// Horizontal gradient over `rect`, `left` color fading to `right`.
pub fn fade_x(painter: &egui::Painter, rect: egui::Rect, left: Color32, right: Color32) {
    let mut m = egui::Mesh::default();
    for (p, c) in [(rect.left_top(), left), (rect.right_top(), right), (rect.right_bottom(), right), (rect.left_bottom(), left)] {
        m.colored_vertex(p, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(m);
}

/// Shade the edges of a full-bleed backdrop, keeping its center clear.
pub fn vignette(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    const STEPS: u32 = 16;
    let mut mesh = egui::Mesh::default();
    for y in 0..=STEPS {
        for x in 0..=STEPS {
            let uv = vec2(x as f32, y as f32) / STEPS as f32;
            let radius = (uv - vec2(0.5, 0.5)).length() * std::f32::consts::SQRT_2;
            let opacity = (radius - 0.5).max(0.0) * 1.2;
            mesh.colored_vertex(rect.min + rect.size() * uv, color.gamma_multiply(opacity));
            if x > 0 && y > 0 {
                let i = y * (STEPS + 1) + x;
                mesh.add_triangle(i - STEPS - 2, i - STEPS - 1, i);
                mesh.add_triangle(i - STEPS - 2, i, i - 1);
            }
        }
    }
    painter.add(mesh);
}

pub fn shadow(painter: &egui::Painter, rect: egui::Rect, radius: u8) {
    let shadow = egui::epaint::Shadow { offset: [0, 3], blur: 10, spread: 0, color: Color32::from_black_alpha(85) };
    painter.add(shadow.as_shape(rect, radius));
}

/// Corner radius that fully rounds `rect`.
fn pill_radius(rect: egui::Rect) -> u8 {
    (rect.height() * 0.5).ceil() as u8
}

/// Translucent, fully rounded backing of the header's nav group and search button.
/// `frost`: the picture it floats over, if any.
pub fn island(painter: &egui::Painter, rect: egui::Rect, frost: Option<&Frost>) {
    let radius = (rect.height() / 2.0) as u8;
    shadow(painter, rect, radius);
    let mut body = 205.0;
    if let Some(frost) = frost {
        painter.add(frost.behind(rect, true));
        body = egui::lerp(body..=70.0, frost.opacity());
    }
    painter.add(Tone::plain([faded(9, 8, 10, body as u8); 2]).glass(painter.ctx(), rect, false));
}

const NAV_FONT: egui::FontId = egui::FontId::proportional(13.0);
pub fn nav_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.into(), NAV_FONT, Color32::WHITE).size().x + 28.0
}

/// Header nav tab: soft text, or a bright raised pill when current.
pub fn nav_tab(ui: &mut egui::Ui, label: &str, current: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(nav_width(ui, label), 34.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, current, label));
    let fg = if current { Color32::from_rgb(250, 250, 249) } else if r.hovered() { Color32::from_rgb(245, 245, 244) } else { Color32::from_rgb(214, 211, 209) };
    if r.hovered() && !current {
        ui.painter().rect_filled(rect, 17, Color32::from_white_alpha(8));
    }
    focus_ring(ui, &r, 17);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, NAV_FONT, fg);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The current nav tab's pill; it slides between tabs, so the caller places it under them.
pub fn nav_pill(ctx: &egui::Context, rect: egui::Rect) -> egui::Shape {
    Tone::plain([Color32::from_white_alpha(17); 2]).glass(ctx, rect, false)
}

/// Round icon button on an `island`, like the header's search button.
pub fn island_button(ui: &mut egui::Ui, icon: &str, label: &str, frost: Option<&Frost>) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    island(ui.painter(), rect, frost);
    if r.hovered() {
        ui.painter().circle_filled(rect.center(), 20.0, Color32::from_white_alpha(10));
    }
    focus_ring(ui, &r, 21);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, egui::FontId::new(17.0, phosphor()), Color32::from_rgb(250, 250, 249));
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label)
}

/// Frameless square icon button of a compact row.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, label: &str, enabled: bool) -> egui::Response {
    let r = ui.add_enabled_ui(enabled, |ui| ui.allocate_response(vec2(30.0, 30.0), Sense::click())).inner;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if r.hovered() {
        ui.painter().rect_filled(r.rect, 6, tint(ui, 20));
    }
    focus_ring(ui, &r, 6);
    let color = ui.visuals().text_color().gamma_multiply(if enabled { 1.0 } else { 0.3 });
    ui.painter().text(r.rect.center(), egui::Align2::CENTER_CENTER, icon, egui::FontId::new(16.0, phosphor()), color);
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
    ui.painter().circle_filled(c, 19.0, Color32::from_rgba_unmultiplied(231, 229, 228, 40));
    ui.painter().circle_filled(c, 17.5, Color32::from_black_alpha(160));
    ui.painter().circle_filled(c, 16.0, AVATAR[usize::from(r.hovered())]);
    focus_ring(ui, &r, 16);
    let badge = c + vec2(12.0, 12.0);
    ui.painter().circle_filled(badge, 8.0, Color32::from_gray(45));
    ui.painter().text(badge, egui::Align2::CENTER_CENTER, icons::CARET_DOWN, egui::FontId::new(12.0, phosphor()), Color32::WHITE);
    let initial = name.chars().next().map_or("?".to_string(), |ch| ch.to_uppercase().collect());
    ui.painter().text(c, egui::Align2::CENTER_CENTER, initial, egui::FontId::new(14.0, bold()), Color32::WHITE);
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
    let tone = Tone::primary(dark).thin(dark);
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
    let p = ui.painter();
    shadow(p, rect, 23);
    // Hover lightens only the half under the pointer.
    for (r, rr, cr) in [(&main, main_rect, egui::CornerRadius { nw: 23, sw: 23, ne: 0, se: 0 }), (&arrow, arrow_rect, egui::CornerRadius { nw: 0, sw: 0, ne: 23, se: 23 })] {
        p.with_clip_rect(rr.intersect(p.clip_rect())).add(tone.glass(ui.ctx(), rect, r.hovered()));
        if r.has_focus() {
            p.rect_stroke(rr, cr, egui::Stroke::new(2.0, accent(ui.ctx())), egui::StrokeKind::Inside);
        }
    }
    p.line_segment([pos2(main_rect.right(), rect.top() + 8.0), pos2(main_rect.right(), rect.bottom() - 8.0)], egui::Stroke::new(1.0, Color32::from_black_alpha(40)));
    // Play triangle, centroid on its slot's center.
    let c = pos2(main_rect.left() + 24.0 + icon_w / 2.0 - 2.0, rect.center().y);
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-5.0, -7.5), c + vec2(9.0, 0.0), c + vec2(-5.0, 7.5)], tone.fg, egui::Stroke::NONE));
    p.galley(pos2(main_rect.left() + 24.0 + icon_w + 2.0, rect.center().y - g.size().y / 2.0), g, tone.fg);
    p.text(arrow_rect.center() + vec2(-2.0, 0.0), egui::Align2::CENTER_CENTER, icons::CARET_DOWN, egui::FontId::new(16.0, phosphor()), tone.fg);
    (main.on_hover_cursor(egui::CursorIcon::PointingHand), arrow.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(arrow_label))
}

/// Small outlined chip, such as a genre or the title's type.
pub fn tag(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let (fg, wash): (_, fn(u8) -> Color32) = if ui.visuals().dark_mode { (Color32::from_rgb(231, 229, 228), Color32::from_white_alpha) } else { (Color32::from_gray(50), Color32::from_black_alpha) };
    let g = ui.painter().layout_no_wrap(text.into(), egui::FontId::proportional(12.0), fg);
    let (rect, r) = ui.allocate_exact_size(g.size() + vec2(20.0, 7.0), Sense::hover());
    ui.painter().rect(rect, (rect.height() / 2.0) as u8, wash(8), egui::Stroke::new(1.0, wash(24)), egui::StrokeKind::Inside);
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
    p.circle(c, 39.0, blank_fill(ui), egui::Stroke::new(1.0, tint(ui, if r.hovered() { 90 } else { 30 })));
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
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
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
    let s = ui.ctx().animate_value_with_time(r.id, target, 0.15);
    let poster = egui::Rect::from_min_size(slot.min, size * GROW);
    let rect = egui::Rect::from_center_size(poster.center(), size * s);
    if ui.is_rect_visible(rect) {
        shadow(ui.painter(), rect, 12);
    }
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
    ui.painter().circle(center, 21.0, Color32::from_black_alpha(if r.hovered() { 235 } else { 190 }), egui::Stroke::new(1.0, Color32::from_white_alpha(60)));
    ui.painter().text(center, egui::Align2::CENTER_CENTER, icon, egui::FontId::new(20.0, phosphor()), Color32::WHITE);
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
        painter.rect_filled(first.translate(vec2(i as f32 * step, 0.0)), 12, blank_fill(ui));
    }
    egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(first.center(), vec2(24.0, 24.0)));
}

/// Makes a painted card a checkbox: a round check in its top-left corner, and an accent ring when selected.
pub fn card_check(ui: &egui::Ui, card: &egui::Response, rect: egui::Rect, label: &str, selected: bool, (opacity, scale): (f32, f32)) {
    card.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, label));
    let (p, accent, c) = (ui.painter(), accent(ui.ctx()), rect.left_top() + vec2(20.0, 20.0));
    if selected {
        p.rect_stroke(rect, 12, (3.0, accent), egui::StrokeKind::Inside);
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
    let title_c = if hover { strong } else { strong.gamma_multiply(0.94) };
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

/// Hairline frame over a painted card, so posters keep an edge on the dark page.
pub fn card_edge(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter().rect_stroke(rect, 12, egui::Stroke::new(1.0, if ui.visuals().dark_mode { HAIRLINE } else { Color32::from_black_alpha(20) }), egui::StrokeKind::Inside);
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
    let ink = ui.visuals().strong_text_color();
    p.rect_filled(rect, 12, blank_fill(ui));
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), egui::FontId::proportional(15.0), ink, rect.width() - 16.0);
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

    /// Index and fill of the glass backing that covers `rect`.
    fn backing(shapes: &[egui::Shape], rect: egui::Rect) -> (usize, Color32) {
        let found = shapes.iter().enumerate().find_map(|(i, s)| match s {
            egui::Shape::Vec(parts) => match &parts[..] {
                [egui::Shape::Rect(rim), egui::Shape::Rect(body), _] if rim.rect == rect => Some((i, body.fill)),
                _ => None,
            },
            _ => None,
        });
        found.expect("button should have a glass backing")
    }

    #[test]
    fn glass_backs_the_label_and_follows_hover() {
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
    fn labels_read_on_their_glass_in_both_themes() {
        // WCAG contrast of the label on the glass over the page.
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for (dark, page) in [(true, BG), (false, Color32::from_gray(245))] {
            let on = ACCENTS.map(|(_, accent)| Tone::on(dark, accent));
            for tone in [Tone::primary(dark), Tone::secondary(dark)].iter().chain(&on) {
                for fill in tone.fill {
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
                let (a, b) = (light(page.blend(tone.fill[0])), light(knob));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 3.0, "dark {dark}, {name}, on {on}: {ratio}");
            }
        }
    }

    #[test]
    fn labels_read_on_thin_glass_over_a_white_picture() {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for tone in [Tone::primary(true), Tone::secondary(true)].map(|t| t.thin(true)) {
            for fill in tone.fill {
                let ratio = (light(tone.fg) + 0.05) / (light(Color32::from_gray(FROST_SHADE).blend(fill)) + 0.05);
                assert!(ratio >= 4.5, "{:?} on {fill:?} is {ratio}", tone.fg);
            }
        }
    }

    #[test]
    fn frost_shows_the_part_of_the_picture_behind_the_control() {
        let area = egui::Rect::from_min_size(pos2(0.0, -100.0), vec2(1000.0, 500.0));
        let picture = |opacity| FrostPicture { texture: egui::TextureId::default(), uv: egui::Rect::from_min_max(pos2(0.0, 0.2), pos2(1.0, 0.7)), opacity };
        let frost = Frost { area, pictures: vec![picture(1.0), picture(0.1)] };
        assert_eq!(frost.opacity(), 1.0, "one fading in leaves no gap over the other");
        assert_eq!(frost.clone().faded(0.0).opacity(), 0.0);
        let egui::Shape::Vec(shapes) = frost.behind(egui::Rect::from_min_size(pos2(500.0, 150.0), vec2(100.0, 50.0)), true) else { panic!("both") };
        let [egui::Shape::Rect(shape), _] = &shapes[..] else { panic!("two rects") };
        let uv = shape.brush.as_ref().unwrap().uv;
        assert!((uv.min - pos2(0.5, 0.45)).length() < 1e-4 && (uv.max - pos2(0.6, 0.5)).length() < 1e-4, "{uv:?}");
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
    fn open_dropdown_menu_gets_the_accent_wash() {
        let ctx = egui::Context::default();
        let (mut id, mut fill) = (None, None);
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |ui| {
                let r = dropdown(ui, "d", "Name", "Pick", |ui| ui.visuals().selection.bg_fill);
                id = Some(r.response.id);
                fill = r.inner;
            })
            .drop_without_applying_deltas();
            egui::Popup::open_id(&ctx, id.unwrap().with("popup"));
        }
        let fill = fill.expect("menu should render once opened");
        assert!(fill.a() < 255 && fill != accent(&ctx));
    }
}
