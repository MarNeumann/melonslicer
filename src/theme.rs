//! UI colour themes: the built-in melonslicer theme plus the Bearded Theme family.

use crate::themes_bearded::{BEARDED, ThemeColors};
use egui::Color32;
use egui_shadcn::{ColorPalette, ShadcnBaseColor};

pub const DEFAULT: &str = "melonslicer";

/// All selectable theme names: the default first, then dark and light Bearded themes.
pub fn names() -> Vec<(&'static str, bool)> {
    let mut v = vec![(DEFAULT, false)];
    v.extend(BEARDED.iter().map(|t| (t.name, t.light)));
    v
}

fn c(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn luma(c: Color32) -> f32 {
    0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32
}

/// Small preview swatches for the picker: (panel, accent, text).
pub fn swatches(name: &str) -> [Color32; 3] {
    match BEARDED.iter().find(|t| t.name == name) {
        Some(t) => [c(t.panel), c(t.accent), c(t.text)],
        None => {
            let p = ColorPalette::shadcn_dark(ShadcnBaseColor::Zinc);
            [p.background, Color32::from_rgb(235, 87, 87), p.foreground]
        }
    }
}

/// Palette and light/dark flag for a theme name (unknown names fall back to the default).
pub fn palette(name: &str) -> (ColorPalette, bool) {
    let Some(t) = BEARDED.iter().find(|t| t.name == name) else {
        return (ColorPalette::shadcn_dark(ShadcnBaseColor::Zinc), false);
    };
    (from_bearded(t), t.light)
}

fn from_bearded(t: &ThemeColors) -> ColorPalette {
    let mut p = if t.light {
        ColorPalette::shadcn_light(ShadcnBaseColor::Zinc)
    } else {
        ColorPalette::shadcn_dark(ShadcnBaseColor::Zinc)
    };
    let (panel, elevated, editor, text) = (c(t.panel), c(t.elevated), c(t.editor), c(t.text));
    let accent = c(t.accent);
    // Text on the accent colour: dark on light accents, light on dark ones.
    let on_accent = if luma(accent) > 140.0 {
        mix(panel, Color32::BLACK, 0.6)
    } else {
        Color32::WHITE
    };
    let border = mix(elevated, text, if t.light { 0.16 } else { 0.12 });
    p.background = panel;
    p.foreground = text;
    p.card = elevated;
    p.card_foreground = text;
    p.popover = elevated;
    p.popover_foreground = text;
    p.border = border;
    p.input = c(t.element);
    p.ring = accent;
    p.primary = accent;
    p.primary_foreground = on_accent;
    p.secondary = c(t.element);
    p.secondary_foreground = text;
    p.accent = c(t.hover);
    p.accent_foreground = text;
    p.muted = editor;
    p.muted_foreground = c(t.muted);
    p.destructive = c(t.error);
    p.destructive_foreground = Color32::WHITE;
    p.sidebar = panel;
    p.sidebar_foreground = text;
    p.sidebar_primary = accent;
    p.sidebar_primary_foreground = on_accent;
    p.sidebar_accent = c(t.hover);
    p.sidebar_accent_foreground = text;
    p.sidebar_border = border;
    p.sidebar_ring = accent;
    p
}
