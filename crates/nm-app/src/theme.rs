//! Colors and small drawing helpers, modeled on VB-Audio Matrix's dark UI.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Ui};

pub const BG: Color32 = Color32::from_rgb(0x35, 0x39, 0x3d);
pub const SECTION: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x32);
pub const PANEL: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x0f);
pub const PANEL_ACTIVE: Color32 = Color32::from_rgb(0x12, 0x15, 0x18);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xec);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8a, 0x92, 0x9a);
pub const TEXT_HINT: Color32 = Color32::from_rgb(0x5f, 0x9e, 0xc8);
pub const MASTER_ON: Color32 = Color32::from_rgb(0xe8, 0xb0, 0x00);
pub const MASTER_OFF: Color32 = Color32::from_rgb(0x3a, 0x34, 0x18);
pub const MASTER_OFF_TEXT: Color32 = Color32::from_rgb(0x7a, 0x6c, 0x2c);
pub const ONLINE_ON: Color32 = Color32::from_rgb(0x2a, 0xa4, 0xfa);
pub const ONLINE_OFF: Color32 = Color32::from_rgb(0x14, 0x32, 0x50);
pub const ONLINE_OFF_TEXT: Color32 = Color32::from_rgb(0x3c, 0x6e, 0x96);
pub const CYAN: Color32 = Color32::from_rgb(0x2e, 0xc8, 0xe0);
pub const ASIO_BADGE: Color32 = Color32::from_rgb(0xb0, 0x20, 0x30);
pub const METER_ON: Color32 = Color32::from_rgb(0x08, 0xf7, 0x29);
pub const METER_HOT: Color32 = Color32::from_rgb(0xf0, 0xd0, 0x10);
pub const METER_CLIP: Color32 = Color32::from_rgb(0xf0, 0x30, 0x30);
pub const METER_OFF: Color32 = Color32::from_rgb(0x1e, 0x20, 0x1e);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x60, 0x50);
pub const ACCENT: Color32 = Color32::from_rgb(0xf0, 0xc8, 0x30);

/// Slot colors by index (settings `color`).
pub const SLOT_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x35, 0x39, 0x3d),
    Color32::from_rgb(0x6b, 0x2d, 0x27),
    Color32::from_rgb(0x2a, 0x6a, 0x2e),
    Color32::from_rgb(0x1e, 0x3a, 0x7e),
    Color32::from_rgb(0x8a, 0x6a, 0x1e),
    Color32::from_rgb(0x74, 0x20, 0x7d),
    Color32::from_rgb(0x80, 0x1e, 0x27),
    Color32::from_rgb(0x1e, 0x6e, 0x6e),
];
pub const COLOR_NAMES: [&str; 8] = ["Grey (Default)", "Bordeaux", "Green", "Deep Blue", "Ochre", "Violet", "Red", "Teal"];

pub fn slot_color(c: i32) -> Color32 {
    SLOT_COLORS[(c.max(0) as usize).min(SLOT_COLORS.len() - 1)]
}

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SECTION;
    v.extreme_bg_color = PANEL;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgb(0x29, 0x35, 0x40);
    ctx.set_visuals(v);
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

/// A small label box like VB-Audio Matrix's `48000 Hz` / `480 smp` fields.
pub fn value_box(ui: &Ui, rect: Rect, text: &str, color: Color32) {
    let p = ui.painter();
    p.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, color), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, text, font(12.0), color);
}

/// Text drawn rotated 90° counter-clockwise, its baseline starting at `pos` (bottom-left).
pub fn vertical_text(ui: &Ui, pos: Pos2, text: &str, size: f32, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), font(size), color);
    ui.painter().add(egui::epaint::TextShape::new(pos, galley, color).with_angle(-std::f32::consts::FRAC_PI_2));
}

/// Width of `text` in pixels.
pub fn text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), font(size), TEXT).size().x
}

/// Converts a linear peak to a 0..1 meter position (−60 dB … 0 dB).
pub fn meter_pos(peak: f32) -> f32 {
    if peak <= 1e-6 { 0.0 } else { ((20.0 * peak.log10() + 60.0) / 60.0).clamp(0.0, 1.0) }
}
