//! LinuxTM palette and visuals. Original colours: teal accent, violet kernel time, orange secondary.

use crate::settings::Theme;
use egui::{Color32, CornerRadius, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(0x2B, 0xB3, 0xA3);
pub const KERNEL: Color32 = Color32::from_rgb(0x7A, 0x5C, 0xFA);
pub const SECONDARY: Color32 = Color32::from_rgb(0xF2, 0x8C, 0x28);
pub const MEMORY: Color32 = Color32::from_rgb(0xC0, 0x5C, 0xE0);
pub const DISK: Color32 = Color32::from_rgb(0x4C, 0xAF, 0x50);
pub const NET: Color32 = Color32::from_rgb(0xE0, 0x6C, 0x75);
pub const GPU: Color32 = Color32::from_rgb(0x3D, 0x8B, 0xFD);
pub const WARN: Color32 = Color32::from_rgb(0xE5, 0x48, 0x4D);

pub fn apply(ctx: &egui::Context, theme: Theme) {
    ctx.set_theme(match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
    for t in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(t, |s| {
            let dark = t == egui::Theme::Dark;
            let v = &mut s.visuals;
            v.selection.bg_fill = if dark { Color32::from_rgb(0x1E, 0x5F, 0x58) } else { Color32::from_rgb(0xC9, 0xEE, 0xE9) };
            v.selection.stroke = Stroke::new(1.0, if dark { Color32::WHITE } else { Color32::from_rgb(0x0B, 0x3D, 0x37) });
            v.hyperlink_color = ACCENT;
            v.window_corner_radius = CornerRadius::same(10);
            v.menu_corner_radius = CornerRadius::same(8);
            v.widgets.noninteractive.corner_radius = CornerRadius::same(6);
            v.widgets.inactive.corner_radius = CornerRadius::same(6);
            v.widgets.hovered.corner_radius = CornerRadius::same(6);
            v.widgets.active.corner_radius = CornerRadius::same(6);
            v.panel_fill = if dark { Color32::from_rgb(0x1C, 0x1F, 0x24) } else { Color32::from_rgb(0xF7, 0xF8, 0xFA) };
            v.window_fill = if dark { Color32::from_rgb(0x24, 0x28, 0x2E) } else { Color32::WHITE };
            v.extreme_bg_color = if dark { Color32::from_rgb(0x16, 0x18, 0x1C) } else { Color32::WHITE };
            v.faint_bg_color = if dark { Color32::from_rgb(0x22, 0x25, 0x2B) } else { Color32::from_rgb(0xF1, 0xF3, 0xF5) };
            s.spacing.item_spacing = egui::vec2(8.0, 4.0);
            s.spacing.button_padding = egui::vec2(10.0, 4.0);
        });
    }
}

pub fn nav_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x15, 0x17, 0x1B)
    } else {
        Color32::from_rgb(0xEC, 0xEF, 0xF2)
    }
}

/// Background for a numeric cell, stronger as the value approaches its share of capacity.
pub fn heat(frac: f32, dark: bool) -> Color32 {
    let f = frac.clamp(0.0, 1.0);
    if f <= 0.0 {
        return Color32::TRANSPARENT;
    }
    // Light: pale teal → saturated amber at high load. Dark: deep teal → amber.
    let lo = if dark { (0x1F, 0x4A, 0x46) } else { (0xDF, 0xF5, 0xF2) };
    let hi = if dark { (0x8A, 0x4B, 0x12) } else { (0xFF, 0xC0, 0x7A) };
    let t = f.powf(0.7);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    let alpha = (60.0 + 195.0 * f.powf(0.5)).min(255.0) as u8;
    Color32::from_rgba_unmultiplied(mix(lo.0, hi.0), mix(lo.1, hi.1), mix(lo.2, hi.2), alpha)
}

/// Small rounded badge with the first letter of a name, used in place of app icons.
pub fn initial_badge(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let h = name.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let hue = (h % 360) as f32 / 360.0;
    let col: Color32 = egui::ecolor::Hsva::new(hue, 0.45, 0.75, 1.0).into();
    ui.painter().rect_filled(rect, CornerRadius::same(4), col);
    let ch = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().to_string();
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, ch, egui::FontId::proportional(size * 0.62), Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn heat_ramp() {
        assert_eq!(heat(0.0, false).a(), 0);
        assert!(heat(1.0, false).a() >= 200);
        assert!(heat(1.0, true).a() >= 200);
    }
}
