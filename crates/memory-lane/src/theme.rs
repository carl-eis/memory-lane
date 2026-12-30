//! The look, taken from Asset Studio (`crates/asset-studio/src/theme.rs`): its colours, Inter
//! and JetBrains Mono, and egui visuals to match.

// The whole palette is here from the start, ahead of the features that use it.
#![allow(dead_code)]

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
};
use std::sync::Arc;

/// Window background.
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x0F);
/// Panel (dock area) background.
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x13, 0x16);
/// Header bars and tab strips.
pub const BAR: Color32 = Color32::from_rgb(0x0E, 0x10, 0x12);
/// Module cards.
pub const CARD: Color32 = Color32::from_rgb(0x15, 0x18, 0x1C);
/// Buttons and raised controls.
pub const RAISED: Color32 = Color32::from_rgb(0x22, 0x26, 0x2B);
/// Plot backgrounds.
pub const PLOT: Color32 = Color32::from_rgb(0x0A, 0x0C, 0x0E);
/// Plot grid lines.
pub const GRID: Color32 = Color32::from_rgb(0x1A, 0x1E, 0x22);
/// Plot zero lines and control tracks.
pub const TRACK: Color32 = Color32::from_rgb(0x2A, 0x2F, 0x35);
/// Borders.
pub const BORDER: Color32 = Color32::from_rgb(0x23, 0x27, 0x2D);
/// Borders of inputs and chips.
pub const BORDER_HI: Color32 = Color32::from_rgb(0x2C, 0x31, 0x37);
/// Separators inside cards.
pub const DIVIDER: Color32 = Color32::from_rgb(0x1C, 0x20, 0x25);
/// Main text.
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEA);
/// Secondary text (buttons, values).
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xC9, 0xCE, 0xD4);
/// Control labels.
pub const LABEL: Color32 = Color32::from_rgb(0x9A, 0xA3, 0xAD);
/// Captions and hints.
pub const MUTED: Color32 = Color32::from_rgb(0x8A, 0x93, 0x9C);
/// Disabled marks, arrows between chips.
pub const FAINT: Color32 = Color32::from_rgb(0x4A, 0x52, 0x5A);
/// The accent: selection, edited values, the main curve.
pub const AMBER: Color32 = Color32::from_rgb(0xF5, 0xB5, 0x44);
/// Text on amber.
pub const ON_AMBER: Color32 = Color32::from_rgb(0x1A, 0x12, 0x06);
/// Background of a selected tab or chip.
pub const AMBER_BG: Color32 = Color32::from_rgb(0x2A, 0x24, 0x16);
/// Border of a selected tab or chip.
pub const AMBER_BORDER: Color32 = Color32::from_rgb(0x5C, 0x4A, 0x22);
/// Secondary data (true rate, gain reduction), learn mode.
pub const BLUE: Color32 = Color32::from_rgb(0x6C, 0xB8, 0xF0);
/// Text on blue.
pub const ON_BLUE: Color32 = Color32::from_rgb(0x08, 0x13, 0x1C);
/// Background of learn mode.
pub const BLUE_BG: Color32 = Color32::from_rgb(0x12, 0x21, 0x2D);
/// Healthy status.
pub const GREEN: Color32 = Color32::from_rgb(0x7F, 0xD4, 0x8A);
/// Background of the CPU chip.
pub const GREEN_BG: Color32 = Color32::from_rgb(0x16, 0x20, 0x1A);
/// Recording, errors.
pub const RED: Color32 = Color32::from_rgb(0xF0, 0x64, 0x5A);
/// Background of the record button.
pub const RED_BG: Color32 = Color32::from_rgb(0x3A, 0x16, 0x14);
/// Neutral data (noise layer, output spectrum).
pub const GREY: Color32 = Color32::from_rgb(0x7D, 0x85, 0x8D);

/// Preset browser (TDD-055): row hover, selected row, row rule, segmented "on", star off,
/// raised-button border.
pub const ROW_HOVER: Color32 = Color32::from_rgb(0x17, 0x1A, 0x1E);
pub const ROW_SELECTED: Color32 = Color32::from_rgb(0x1F, 0x23, 0x28);
pub const ROW_RULE: Color32 = Color32::from_rgb(0x1A, 0x1D, 0x21);
pub const SEGMENT_ON: Color32 = Color32::from_rgb(0x2B, 0x30, 0x36);
pub const STAR_OFF: Color32 = Color32::from_rgb(0x5A, 0x62, 0x6B);
pub const BUTTON_BORDER: Color32 = Color32::from_rgb(0x30, 0x35, 0x3B);

/// Colours for a series of categories, in order.
pub const SERIES_COLORS: [Color32; 6] = [
    Color32::from_rgb(0xE5, 0x8A, 0x6B),
    Color32::from_rgb(0x9B, 0xD0, 0x7A),
    Color32::from_rgb(0xC9, 0x8B, 0xE0),
    Color32::from_rgb(0x6C, 0xB8, 0xF0),
    Color32::from_rgb(0xE0, 0xC8, 0x6B),
    Color32::from_rgb(0x6B, 0xD5, 0xC8),
];

const SEMIBOLD: &str = "semibold";

/// Monospace font (values, readouts).
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Proportional font.
pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Semibold proportional font (titles, tabs).
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Install the fonts and the dark style.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(
        &mut fonts,
        "inter",
        include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    );
    add(
        &mut fonts,
        "inter-semibold",
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    );
    add(
        &mut fonts,
        "jetbrains-mono",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    );
    // Our fonts first. JetBrains Mono backs Inter up for symbols Inter lacks (▾ ✕ ▸ ≡);
    // egui's defaults stay as the last fallbacks (emoji).
    let fallbacks = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .splice(0..0, ["inter".to_string(), "jetbrains-mono".to_string()]);
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains-mono".into());
    let mut semibold = vec!["inter-semibold".to_string(), "jetbrains-mono".to_string()];
    semibold.extend(fallbacks);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        use egui::TextStyle as T;
        style.text_styles = [
            (T::Small, body(10.0)),
            (T::Body, body(12.0)),
            (T::Button, body(12.0)),
            (T::Heading, strong(14.0)),
            (T::Monospace, mono(11.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 22.0;
        style.spacing.slider_rail_height = 4.0;
        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = PLOT;
        v.faint_bg_color = CARD;
        v.hyperlink_color = AMBER;
        v.selection.bg_fill = AMBER_BORDER;
        v.selection.stroke = Stroke::new(1.0, AMBER);
        v.warn_fg_color = AMBER;
        v.error_fg_color = RED;
        let r = CornerRadius::same(6);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, LABEL);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = RAISED;
        w.inactive.weak_bg_fill = RAISED;
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER_HI);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = Color32::from_rgb(0x2B, 0x30, 0x36);
        w.hovered.weak_bg_fill = Color32::from_rgb(0x2B, 0x30, 0x36);
        w.hovered.bg_stroke = Stroke::new(1.0, FAINT);
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.corner_radius = r;
        w.active.bg_fill = AMBER_BG;
        w.active.weak_bg_fill = AMBER_BG;
        w.active.bg_stroke = Stroke::new(1.0, AMBER);
        w.active.fg_stroke = Stroke::new(1.0, AMBER);
        w.active.corner_radius = r;
        w.open = w.hovered;
    });
}

/// `color` at `alpha` (0..1).
pub fn alpha(color: Color32, alpha: f32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0) as u8)
}
