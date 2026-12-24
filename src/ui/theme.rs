//! Visual style modelled on the layout of a modern desktop task manager: light/dark themes,
//! blue accent, per-device graph colours and a yellow→orange heat map. Colours are LinuxTM's own values.

use crate::settings::Theme;
use egui::{Color32, CornerRadius, Stroke};
use std::path::Path;

pub const ACCENT: Color32 = Color32::from_rgb(0x1A, 0x6F, 0xC9);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(0x62, 0xB6, 0xF0);
pub const CPU: Color32 = Color32::from_rgb(0x1C, 0x82, 0xC4);
pub const KERNEL: Color32 = Color32::from_rgb(0x0C, 0x4F, 0x80);
pub const MEMORY: Color32 = Color32::from_rgb(0x92, 0x2C, 0xB2);
pub const DISK: Color32 = Color32::from_rgb(0x56, 0xA0, 0x1E);
pub const NET: Color32 = Color32::from_rgb(0xB0, 0x60, 0x14);
pub const GPU: Color32 = Color32::from_rgb(0x1C, 0x82, 0xC4);
pub const NPU: Color32 = Color32::from_rgb(0x1F, 0x9E, 0x93);
pub const SECONDARY: Color32 = Color32::from_rgb(0xB0, 0x60, 0x14);
pub const WARN: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);
pub const LEAF: Color32 = Color32::from_rgb(0x2E, 0x9E, 0x45);

pub fn accent(dark: bool) -> Color32 {
    if dark {
        ACCENT_DARK
    } else {
        ACCENT
    }
}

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
            let text = if dark { Color32::from_rgb(0xF2, 0xF2, 0xF2) } else { Color32::from_rgb(0x1B, 0x1B, 0x1B) };
            v.override_text_color = Some(text);
            v.selection.bg_fill = if dark { Color32::from_rgb(0x2D, 0x3E, 0x52) } else { Color32::from_rgb(0xCC, 0xE4, 0xF7) };
            v.selection.stroke = Stroke::new(1.0, text);
            v.hyperlink_color = accent(dark);
            v.window_corner_radius = CornerRadius::same(8);
            v.menu_corner_radius = CornerRadius::same(8);
            for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.corner_radius = CornerRadius::same(4);
            }
            v.widgets.noninteractive.fg_stroke.color = text;
            v.widgets.inactive.fg_stroke.color = text;
            v.widgets.inactive.weak_bg_fill = if dark { Color32::from_rgb(0x2D, 0x2D, 0x2D) } else { Color32::from_rgb(0xFB, 0xFB, 0xFB) };
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, if dark { Color32::from_rgb(0x3A, 0x3A, 0x3A) } else { Color32::from_rgb(0xE0, 0xE0, 0xE0) });
            v.widgets.hovered.weak_bg_fill = if dark { Color32::from_rgb(0x38, 0x38, 0x38) } else { Color32::from_rgb(0xF0, 0xF0, 0xF0) };
            v.panel_fill = if dark { Color32::from_rgb(0x20, 0x20, 0x20) } else { Color32::from_rgb(0xFF, 0xFF, 0xFF) };
            v.window_fill = if dark { Color32::from_rgb(0x2B, 0x2B, 0x2B) } else { Color32::from_rgb(0xF9, 0xF9, 0xF9) };
            v.extreme_bg_color = if dark { Color32::from_rgb(0x1A, 0x1A, 0x1A) } else { Color32::WHITE };
            v.faint_bg_color = if dark { Color32::from_rgb(0x27, 0x27, 0x27) } else { Color32::from_rgb(0xF7, 0xF7, 0xF7) };
            v.window_stroke = Stroke::new(1.0, if dark { Color32::from_rgb(0x40, 0x40, 0x40) } else { Color32::from_rgb(0xDD, 0xDD, 0xDD) });
            s.spacing.item_spacing = egui::vec2(8.0, 4.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
            s.spacing.menu_margin = egui::Margin::same(6);
        });
    }
}

/// Navigation pane / title strip background (slightly darker than content).
pub fn nav_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x1A, 0x1A, 0x1A)
    } else {
        Color32::from_rgb(0xF3, 0xF3, 0xF3)
    }
}

/// Heat map: pale yellow at low use to orange at high use.
pub fn heat(frac: f32, dark: bool) -> Color32 {
    let f = frac.clamp(0.0, 1.0);
    let (lo, hi) = if dark { ((0x3A, 0x33, 0x1C), (0x9C, 0x52, 0x10)) } else { ((0xFF, 0xF4, 0xC4), (0xFF, 0xA8, 0x3E)) };
    let t = f.powf(0.8);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    if f <= 0.0 && !dark {
        return Color32::from_rgb(lo.0, lo.1, lo.2);
    }
    Color32::from_rgb(mix(lo.0, hi.0), mix(lo.1, hi.1), mix(lo.2, hi.2))
}

/// The icon for an app or process: its theme icon when known, else a letter badge.
pub fn app_icon(ui: &mut egui::Ui, icon: Option<&Path>, name: &str, size: f32) {
    if let Some(p) = icon {
        let size = egui::vec2(size, size);
        let image = egui::Image::new(format!("file://{}", p.display())).fit_to_exact_size(size);
        // Not every icon file can be drawn; some are in formats of old.
        if image.load_for_size(ui.ctx(), size).is_ok() {
            ui.add(image);
            return;
        }
    }
    initial_badge(ui, name, size);
}

/// Small rounded badge with the first letter of a name.
pub fn initial_badge(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let h = name.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let hue = (h % 360) as f32 / 360.0;
    let col: Color32 = egui::ecolor::Hsva::new(hue, 0.45, 0.72, 1.0).into();
    ui.painter().rect_filled(rect, CornerRadius::same(3), col);
    let ch = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().to_string();
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, ch, egui::FontId::proportional(size * 0.62), Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Python's icon on Debian is an XPM file, which can't be drawn.
    #[test]
    fn an_icon_that_cannot_be_read_becomes_a_letter() {
        let file = std::env::temp_dir().join(format!("linuxtm-icon-{}.xpm", std::process::id()));
        std::fs::write(&file, "/* XPM */").unwrap();
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut texts = vec![];
        for _ in 0..50 {
            let out = ctx.run_ui(Default::default(), |ui| app_icon(ui, Some(&file), "python3", 16.0));
            texts = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
            out.drop_without_applying_deltas();
            if !texts.is_empty() {
                break;
            }
            // The file is read by another thread.
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::remove_file(&file).unwrap();
        assert_eq!(texts, ["P"]);
    }

    /// A sign that the fonts don't have comes out as an empty box.
    #[test]
    fn every_sign_on_the_pages_can_be_drawn() {
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).drop_without_applying_deltas();
        let mut missing = std::collections::BTreeSet::new();
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui")).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let signs = text.lines().filter(|l| !l.trim_start().starts_with("//")).flat_map(str::chars).filter(|c| !c.is_ascii());
            missing.extend(signs.filter(|c| !ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), *c))));
        }
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn heat_ramp() {
        let lo = heat(0.0, false);
        let hi = heat(1.0, false);
        assert_eq!((lo.r(), lo.g(), lo.b()), (0xFF, 0xF4, 0xC4));
        assert!(hi.g() < lo.g() && hi.b() < lo.b());
    }
}
