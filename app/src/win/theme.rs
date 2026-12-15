//! Look of the window: typography, spacing, the light and dark styles, and a few reusable
//! widgets (cards, callouts, status pill, stat tiles, primary button).
//!
//! The colours (and their WCAG contrast tests) live in `core::brand`. Both styles are
//! installed; egui picks one from the Windows theme, or from the user's choice.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle,
};
use teams_ha_link::core::brand::{self, Rgb};

const fn c(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.0, rgb.1, rgb.2)
}

/// Tray-state colours, for the status pill.
pub const TRAY_CONNECTED: Color32 = c(brand::TEAL);
pub const TRAY_AMBER: Color32 = c(brand::TRAY_AMBER);
pub const TRAY_RED: Color32 = c(brand::TRAY_RED);
pub const TRAY_GRAY: Color32 = c(brand::TRAY_GRAY);

/// One spacing unit; everything is a multiple of it.
pub const UNIT: f32 = 8.0;
/// Width of the label column in settings cards (logical points, so it scales with DPI).
pub const LABEL_WIDTH: f32 = 168.0;
/// Upper bound for input widths, so very wide windows keep a readable form.
pub const MAX_INPUT_WIDTH: f32 = 360.0;
/// Upper bound for the content column.
pub const MAX_CONTENT_WIDTH: f32 = 720.0;

/// Theme-dependent colours, as egui colours.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub accent: Color32,
    pub on_accent: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub weak: Color32,
    pub text: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub card_stroke: Color32,
    pub input: Color32,
    pub selection: Color32,
    pub selection_text: Color32,
}

const fn convert(p: brand::Palette) -> Palette {
    Palette {
        accent: c(p.accent),
        on_accent: c(p.on_accent),
        ok: c(p.ok),
        warn: c(p.warn),
        error: c(p.error),
        weak: c(p.weak),
        text: c(p.text),
        panel: c(p.panel),
        card: c(p.card),
        card_stroke: c(p.card_stroke),
        input: c(p.input),
        selection: c(p.selection),
        selection_text: c(p.selection_text),
    }
}

const LIGHT: Palette = convert(brand::LIGHT);
const DARK: Palette = convert(brand::DARK);

pub fn palette(ui: &egui::Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

/// Installs the light and dark styles. Call once at start-up.
pub fn install(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Light, |s| apply(s, false));
    ctx.style_mut_of(egui::Theme::Dark, |s| apply(s, true));
}

fn apply(style: &mut egui::Style, dark: bool) {
    use FontFamily::{Monospace, Proportional};
    let p = if dark { DARK } else { LIGHT };
    style.text_styles = [
        (TextStyle::Small, FontId::new(12.5, Proportional)),
        (TextStyle::Body, FontId::new(15.0, Proportional)),
        (TextStyle::Button, FontId::new(15.0, Proportional)),
        (TextStyle::Heading, FontId::new(18.0, Proportional)),
        (TextStyle::Monospace, FontId::new(14.0, Monospace)),
    ]
    .into();

    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(UNIT, UNIT);
    sp.button_padding = egui::vec2(1.5 * UNIT, 0.5 * UNIT);
    sp.interact_size = egui::vec2(5.0 * UNIT, 3.5 * UNIT);
    sp.combo_width = 2.0 * LABEL_WIDTH;
    sp.text_edit_width = 2.0 * LABEL_WIDTH;
    sp.window_margin = Margin::same(16);

    let v = &mut style.visuals;
    *v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.hyperlink_color = p.accent;
    v.weak_text_color = Some(p.weak);
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.error;
    v.panel_fill = p.panel;
    v.window_fill = p.card;
    v.faint_bg_color = p.card;
    v.extreme_bg_color = p.input;
    v.text_edit_bg_color = Some(p.input);
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0, p.selection_text);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let r = CornerRadius::same(6);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.fg_stroke.color = p.text;
    v.widgets.noninteractive.bg_stroke.color = p.card_stroke;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.card_stroke);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.bg_stroke = Stroke::new(1.5, p.accent);
    v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
}

/// A titled card: rounded panel with a heading and its content.
pub fn card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = palette(ui);
    let r = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.card_stroke))
        .corner_radius(8.0)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).heading().strong().color(p.text));
            ui.add_space(UNIT / 2.0);
            add(ui)
        })
        .inner;
    ui.add_space(UNIT * 1.5);
    r
}

/// Width for inputs in a card, so all inputs line up and fit at any DPI.
pub fn input_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - LABEL_WIDTH - UNIT * 2.0).clamp(UNIT * 18.0, MAX_INPUT_WIDTH)
}

/// A settings grid with a fixed label column.
pub fn form_grid(id: &str) -> egui::Grid {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(LABEL_WIDTH)
        .spacing([UNIT * 2.0, UNIT * 1.5])
}

/// Help text under a field, in the weaker text colour.
pub fn help(ui: &mut egui::Ui, text: &str) {
    let p = palette(ui);
    ui.label(RichText::new(text).small().color(p.weak));
}

/// Kind of callout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callout {
    Warning,
    Error,
    Info,
}

/// A coloured callout box with an icon.
pub fn callout(ui: &mut egui::Ui, kind: Callout, text: &str) {
    let p = palette(ui);
    let (icon, color) = match kind {
        Callout::Warning => ("⚠", p.warn),
        Callout::Error => ("⛔", p.error),
        Callout::Info => ("ℹ", p.accent),
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.7)))
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(icon).color(color).strong());
                ui.add(egui::Label::new(RichText::new(text).color(p.text)).wrap());
            });
        });
    ui.add_space(UNIT / 2.0);
}

/// A rounded status pill: coloured dot, label and value.
pub fn pill(ui: &mut egui::Ui, label: &str, value: &str, color: Color32) {
    let p = palette(ui);
    egui::Frame::new()
        .fill(color.gamma_multiply(0.15))
        .stroke(Stroke::new(1.0, color))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = UNIT * 0.75;
                // Drawn, not a glyph: no dependency on what the fonts cover.
                let size = ui.text_style_height(&TextStyle::Body);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(size * 0.6, size), egui::Sense::hover());
                ui.painter()
                    .circle_filled(rect.center(), size * 0.28, color);
                if !label.is_empty() {
                    ui.label(RichText::new(label).strong().color(p.text));
                }
                ui.label(RichText::new(value).color(p.text));
            });
        });
}

/// A stat tile: big value, caption below.
pub fn stat_tile(ui: &mut egui::Ui, caption: &str, value: &str, sub: &str) {
    let p = palette(ui);
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.card_stroke))
        .corner_radius(8.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(caption).small().color(p.weak));
            ui.label(RichText::new(value).size(24.0).strong().color(p.text));
            // Keep tiles the same height when there is no sub line.
            ui.label(RichText::new(if sub.is_empty() { " " } else { sub }).color(p.weak));
        });
}

/// The primary button: accent fill, contrasting text.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = palette(ui);
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(p.on_accent))
            .fill(p.accent)
            .min_size(egui::vec2(UNIT * 12.0, UNIT * 4.0)),
    )
}

/// A secondary button: normal frame, same height as the primary one.
pub fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(text).min_size(egui::vec2(0.0, UNIT * 4.0)))
}

/// A secondary button with coloured text, for destructive actions.
pub fn secondary_button_colored(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(color)).min_size(egui::vec2(0.0, UNIT * 4.0)),
    )
}
