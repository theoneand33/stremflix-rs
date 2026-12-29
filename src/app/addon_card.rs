//! Shared presentation and removal confirmation for Installed and Store.

use crate::*;

pub(super) fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

fn addon_logo(ui: &mut egui::Ui, texture: Option<egui::load::SizedTexture>, name: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::hover());
    if let Some(tex) = texture {
        let size = tex.size * (rect.width() / tex.size.max_elem());
        egui::Image::new(tex).corner_radius(8).paint_at(ui, egui::Rect::from_center_size(rect.center(), size));
    } else {
        ui.painter().rect_filled(rect, 12, accent(ui.ctx()).gamma_multiply(0.25));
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

pub(super) fn addon_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new().inner_margin(16).corner_radius(16).fill(tint(ui, 13)).stroke(egui::Stroke::new(1.0, tint(ui, 20)))
}

pub(super) fn remove_button(ui: &mut egui::Ui, url: &str, confirm: &mut Option<String>) -> bool {
    // A configured URL can't be recovered once removed.
    if confirm.as_deref() == Some(url) {
        field_label(ui, tr("Uninstall?"));
        if small_button(ui, tr("Yes")).clicked() {
            return true;
        }
        if small_button(ui, tr("No")).clicked() {
            *confirm = None;
        }
    } else if small_button(ui, tr("Uninstall")).clicked() {
        *confirm = Some(url.to_string());
    }
    false
}
