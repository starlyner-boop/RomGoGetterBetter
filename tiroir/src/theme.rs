//! Couleurs et polices.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, FontId, Stroke, TextStyle, Theme, Visuals};
use std::sync::Arc;

pub struct Palette {
    pub side: Color32,
    pub panel: Color32,
    pub raise: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub soft: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub tint: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const fn c(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const LIGHT: Palette = Palette {
    side: c(0xe6ecea), panel: c(0xfbfcfc), raise: c(0xeff3f2), line: c(0xccd6d2), ink: c(0x16211d), soft: c(0x55655f),
    accent: c(0x176b52), on_accent: c(0xffffff), tint: c(0xd6eae2), warn: c(0x8a5200), bad: c(0xb3261e),
};
const DARK: Palette = Palette {
    side: c(0x121817), panel: c(0x1a2220), raise: c(0x232d2a), line: c(0x35423e), ink: c(0xe4ece8), soft: c(0x9aaba4),
    accent: c(0x5cc3a0), on_accent: c(0x0b1c16), tint: c(0x21402f), warn: c(0xefb45c), bad: c(0xff9a90),
};

pub fn palette(ctx: &egui::Context) -> &'static Palette {
    if ctx.theme() == Theme::Dark { &DARK } else { &LIGHT }
}

fn visuals(base: Visuals, p: &Palette) -> Visuals {
    let mut v = base;
    v.panel_fill = p.panel;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0_f32, p.line);
    v.extreme_bg_color = p.raise;
    v.faint_bg_color = p.raise;
    v.override_text_color = Some(p.ink);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.tint;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let w = &mut v.widgets;
    for (s, fill, line) in [
        (&mut w.noninteractive, p.panel, p.line),
        (&mut w.inactive, p.raise, p.line),
        (&mut w.hovered, p.raise, p.accent),
        (&mut w.active, p.tint, p.accent),
        (&mut w.open, p.raise, p.accent),
    ] {
        s.bg_fill = fill;
        s.weak_bg_fill = fill;
        s.bg_stroke = Stroke::new(1.0_f32, line);
        s.fg_stroke = Stroke::new(1.5_f32, p.ink);
        s.corner_radius = CornerRadius::same(6);
        s.expansion = 0.0;
    }
    // Fond des cases à cocher et des curseurs, qui n'ont pas de bordure.
    v.widgets.inactive.bg_fill = p.line;
    v.widgets.hovered.bg_fill = p.line;
    v
}

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut heavy = fonts.families[&FontFamily::Proportional].clone();
    // Police de Windows quand elle est là, sinon celle fournie avec l'application.
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())).join("Fonts");
    for (file, bold) in [("segoeui.ttf", false), ("seguisb.ttf", true)] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(bytes)));
            let list = if bold { &mut heavy } else { fonts.families.get_mut(&FontFamily::Proportional).unwrap() };
            list.insert(0, file.into());
        }
    }
    fonts.families.insert(bold(), heavy);
    ctx.set_fonts(fonts);
    ctx.set_visuals_of(Theme::Light, visuals(Visuals::light(), &LIGHT));
    ctx.set_visuals_of(Theme::Dark, visuals(Visuals::dark(), &DARK));
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(12.5)),
            (TextStyle::Body, FontId::proportional(14.5)),
            (TextStyle::Button, FontId::proportional(14.5)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
            (TextStyle::Heading, FontId::new(21.0, bold())),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.icon_width = 17.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.interaction.selectable_labels = false;
    });
}
