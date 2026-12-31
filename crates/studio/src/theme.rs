//! Colours, sizes and spacing.

use eframe::egui::{Color32, Context, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, Visuals, vec2};

/// Behind everything.
pub const DESK: Color32 = Color32::from_rgb(0x1E, 0x1F, 0x22);
pub const PANEL: Color32 = Color32::from_rgb(0x27, 0x28, 0x2C);
pub const EDGE: Color32 = Color32::from_rgb(0x3A, 0x3C, 0x42);
pub const TEXT: Color32 = Color32::from_rgb(0xDC, 0xDC, 0xD6);
pub const QUIET: Color32 = Color32::from_rgb(0x93, 0x95, 0x9B);
/// For the play button and what is selected.
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x8B, 0x3A);
pub const BAD: Color32 = Color32::from_rgb(0xF0, 0x74, 0x6A);

pub const KEYWORD: Color32 = Color32::from_rgb(0xE8, 0xA0, 0x62);
pub const TYPE: Color32 = Color32::from_rgb(0x7F, 0xC4, 0xC9);
pub const STRING: Color32 = Color32::from_rgb(0xA8, 0xC0, 0x7A);
pub const NUMBER: Color32 = Color32::from_rgb(0xC9, 0xA6, 0xE0);
pub const COMMENT: Color32 = Color32::from_rgb(0x80, 0x84, 0x8C);

pub fn apply(context: &Context) {
    context.set_theme(Theme::Dark);
    let mut visuals = Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, EDGE);
    visuals.extreme_bg_color = DESK;
    visuals.faint_bg_color = DESK;
    visuals.override_text_color = None;
    visuals.selection.bg_fill = Color32::from_rgb(0x5A, 0x42, 0x2C);
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    visuals.error_fg_color = BAD;
    let round = CornerRadius::same(3);
    let widgets = &mut visuals.widgets;
    for look in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        look.corner_radius = round;
        look.expansion = 0.0;
        look.fg_stroke = Stroke::new(1.0, TEXT);
    }
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, EDGE);
    widgets.inactive.weak_bg_fill = Color32::from_rgb(0x35, 0x37, 0x3D);
    widgets.hovered.weak_bg_fill = Color32::from_rgb(0x41, 0x43, 0x4A);
    widgets.hovered.bg_stroke = Stroke::NONE;
    widgets.active.weak_bg_fill = Color32::from_rgb(0x4A, 0x4D, 0x55);
    widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    context.set_visuals_of(Theme::Dark, visuals);
    context.all_styles_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.window_margin = Margin::same(12);
        let font = |size| FontId::new(size, FontFamily::Proportional);
        style.text_styles.insert(TextStyle::Body, font(14.0));
        style.text_styles.insert(TextStyle::Button, font(14.0));
        style.text_styles.insert(TextStyle::Small, font(12.0));
        style.text_styles.insert(TextStyle::Heading, font(22.0));
        style.text_styles.insert(TextStyle::Monospace, FontId::new(14.0, FontFamily::Monospace));
    });
}
