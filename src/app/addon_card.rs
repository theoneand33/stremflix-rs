//! Shared presentation and removal confirmation for Installed and Store.

use crate::*;

pub(super) fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

fn addon_logo(ui: &mut egui::Ui, texture: Option<egui::load::SizedTexture>, name: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::hover());
    if let Some(tex) = texture {
        let size = tex.size * (rect.width() / tex.size.max_elem());
        egui::Image::new(tex).corner_radius(12).paint_at(ui, egui::Rect::from_center_size(rect.center(), size));
    } else {
        let dark = ui.visuals().dark_mode;
        let base = if dark { Color32::from_rgb(20, 19, 23) } else { Color32::WHITE };
        let look = Surface { fill: [base.lerp_to_gamma(accent(ui.ctx()), 0.25); 2], rim: Color32::TRANSPARENT, depth: Depth::Sunken { light: 51 }, dark };
        ui.painter().add(look.shape(ui.ctx(), rect, 23.0));
        let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, egui::FontId::new(22.0, bold()), ui.visuals().strong_text_color());
    }
}

impl App {
    pub(super) fn addon_texture(&self, ui: &egui::Ui, m: &Manifest, want: &mut Vec<String>) -> Option<egui::load::SizedTexture> {
        if ui.is_rect_visible(ui.available_rect_before_wrap().with_max_y(ui.cursor().top() + 80.0)) {
            self.card_image(&m.logo, want)
        } else {
            None
        }
    }
}

pub(super) fn addon_heading(ui: &mut egui::Ui, m: &Manifest, url: &str, texture: Option<egui::load::SizedTexture>) {
    ui.horizontal(|ui| {
        addon_logo(ui, texture, &m.name);
        ui.vertical(|ui| {
            ui.add(egui::Label::new(heading_text(ui, &m.name, 17.0)).truncate()).on_hover_text(&m.name);
            let info = format!("{}  ·  {}", host(url), m.version);
            ui.add(egui::Label::new(RichText::new(&info).weak().size(13.0)).truncate()).on_hover_text(info);
        });
    });
}

/// Runs `add` on an addon's card.
pub(super) fn addon_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let slot = ui.painter().add(egui::Shape::Noop);
    let card = egui::Frame::NONE.inner_margin(16).show(ui, add).response.rect;
    let dark = ui.visuals().dark_mode;
    let fill = if dark { Color32::from_rgb(24, 23, 26) } else { Color32::WHITE };
    ui.painter().set(slot, Surface { fill: [fill; 2], rim: tint(ui, 20), depth: Depth::Sunken { light: 38 }, dark }.shape(ui.ctx(), card, 24.0));
}

pub(super) fn remove_button(ui: &mut egui::Ui, url: &str, confirm: &mut Option<String>) -> bool {
    // A configured URL can't be recovered once removed.
    if confirm.as_deref() == Some(url) {
        match widgets::confirm(ui, tr("Uninstall?")) {
            Some(true) => return true,
            Some(false) => *confirm = None,
            None => {}
        }
    } else if secondary_button(ui, tr("Uninstall")).clicked() {
        *confirm = Some(url.to_string());
    }
    false
}
