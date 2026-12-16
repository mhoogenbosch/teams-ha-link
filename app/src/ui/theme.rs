//! Look of the window: typography, spacing, the light and dark styles, and the reusable
//! widgets (cards, form rows, callouts, status pills, stat tiles, buttons).
//!
//! The colours (and their WCAG contrast tests) live in `core::brand`. Both styles are
//! installed; egui picks one from the Windows theme, or from the user's choice.
//!
//! Layout rule: nothing here is ever wider than `ui.available_width()`. Fixed sizes are upper
//! bounds or minimums that give way to the available width, so the window works from its
//! minimum size up to a full screen at any DPI. The headless render tests check this.

use egui::text::LayoutJob;
use egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke,
    TextFormat, TextStyle, Vec2,
};

use crate::core::brand::{self, Rgb};

const fn c(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.0, rgb.1, rgb.2)
}

/// Tray-state colours, for the status pills.
pub const TRAY_CONNECTED: Color32 = c(brand::TEAL);
pub const TRAY_AMBER: Color32 = c(brand::TRAY_AMBER);
pub const TRAY_RED: Color32 = c(brand::TRAY_RED);
pub const TRAY_GRAY: Color32 = c(brand::TRAY_GRAY);

/// Small icons, drawn with shapes: the bundled egui fonts (without the optional emoji
/// fonts) have no glyphs for symbols such as a check mark or a warning sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Warning,
    Error,
    Info,
    Ok,
}

/// One spacing unit; everything is a multiple of it.
pub const UNIT: f32 = 8.0;
/// Upper bound for input widths, so very wide windows keep a readable form.
pub const MAX_INPUT_WIDTH: f32 = 360.0;
/// Below this input width the form puts labels above the inputs.
pub const MIN_INPUT_WIDTH: f32 = 200.0;
/// Upper bound for the content column.
pub const MAX_CONTENT_WIDTH: f32 = 760.0;
/// Preferred inner window size, in points.
pub const WINDOW_SIZE: Vec2 = Vec2::new(720.0, 680.0);
/// Smallest inner window size, in points.
pub const WINDOW_MIN_SIZE: Vec2 = Vec2::new(520.0, 440.0);
/// Room around the window inside the work area: the frame on each side, plus the title bar
/// at the top (inner sizes exclude both).
const WINDOW_MARGIN: f32 = 24.0;
const TITLE_BAR: f32 = 40.0;

/// Initial inner window size for a monitor work area (screen minus taskbar), both in points:
/// the preferred size, shrunk to fit with a margin, but never below the minimum.
pub fn initial_window_size(work_area: Option<Vec2>) -> Vec2 {
    let Some(area) = work_area else {
        return WINDOW_SIZE;
    };
    let room = Vec2::new(
        area.x - 2.0 * WINDOW_MARGIN,
        area.y - 2.0 * WINDOW_MARGIN - TITLE_BAR,
    );
    WINDOW_SIZE.min(room).max(WINDOW_MIN_SIZE)
}
/// Narrowest stat tile before the tiles stack.
const MIN_TILE_WIDTH: f32 = 140.0;

const CARD_MARGIN: i8 = 16;
const TILE_MARGIN: i8 = 12;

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
    sp.combo_width = MIN_INPUT_WIDTH;
    sp.text_edit_width = MIN_INPUT_WIDTH;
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

/// Width of the content column: the available width, at most [`MAX_CONTENT_WIDTH`].
pub fn content_width(ui: &egui::Ui) -> f32 {
    ui.available_width().min(MAX_CONTENT_WIDTH)
}

/// Runs `add` in a framed box exactly `outer` points wide (border included).
fn framed<R>(
    ui: &mut egui::Ui,
    outer: f32,
    fill: Color32,
    stroke: Stroke,
    radius: f32,
    margin: i8,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let inner = (outer - 2.0 * f32::from(margin) - 2.0 * stroke.width).max(0.0);
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(radius)
        .inner_margin(Margin::same(margin))
        .show(ui, |ui| {
            ui.set_width(inner);
            // Always top-down inside, also when the parent row is horizontal.
            ui.with_layout(Layout::top_down(Align::Min), add).inner
        })
        .inner
}

/// A titled card: rounded panel with a heading and its content, never wider than the
/// available width.
pub fn card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = palette(ui);
    let outer = content_width(ui);
    let r = framed(
        ui,
        outer,
        p.card,
        Stroke::new(1.0, p.card_stroke),
        8.0,
        CARD_MARGIN,
        |ui| {
            ui.label(RichText::new(title).heading().strong().color(p.text));
            ui.add_space(UNIT / 2.0);
            add(ui)
        },
    );
    ui.add_space(UNIT * 1.5);
    r
}

/// A settings form: a label column sized to the longest label, inputs of one width, and
/// labels above the inputs when the window is too narrow for both side by side.
#[derive(Clone, Copy, Debug)]
pub struct Form {
    label_width: f32,
    input_width: f32,
    stacked: bool,
}

impl Form {
    /// `labels`: every label the form shows (also from other cards, so all cards line up).
    pub fn new(ui: &egui::Ui, labels: &[&str]) -> Self {
        let font = TextStyle::Body.resolve(ui.style());
        let widest = ui.ctx().fonts_mut(|f| {
            labels
                .iter()
                .map(|l| {
                    f.layout_no_wrap((*l).to_owned(), font.clone(), Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0.0, f32::max)
        });
        let label_width = (widest + 2.0 * UNIT).clamp(10.0 * UNIT, 28.0 * UNIT);
        let avail = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let beside = avail - label_width - gap;
        let stacked = beside < MIN_INPUT_WIDTH;
        let input_width = if stacked { avail } else { beside }.min(MAX_INPUT_WIDTH);
        Self {
            label_width,
            input_width,
            stacked,
        }
    }

    /// Width for every input in the form.
    pub fn input_width(&self) -> f32 {
        self.input_width
    }

    /// One row: the label, then `add` with the input(s) and help text below each other.
    /// The label lines up with the first line of the input, not with the whole block.
    pub fn row<R>(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        add: impl FnOnce(&mut egui::Ui, egui::Id) -> R,
    ) -> R {
        let p = palette(ui);
        let text = RichText::new(label).color(p.text);
        let r = if self.stacked {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = UNIT / 2.0;
                let id = if label.is_empty() {
                    ui.scope_id()
                } else {
                    ui.add(egui::Label::new(text).wrap()).id
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(self.input_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(self.input_width);
                        ui.spacing_mut().item_spacing.y = UNIT / 2.0;
                        add(ui, id)
                    },
                )
                .inner
            })
            .inner
        } else {
            ui.horizontal_top(|ui| {
                // Centre the label on the first input line (inputs are interact_size high).
                let pad = ((ui.spacing().interact_size.y - ui.text_style_height(&TextStyle::Body))
                    / 2.0)
                    .max(0.0);
                let id = ui
                    .allocate_ui_with_layout(
                        egui::vec2(self.label_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(self.label_width);
                            ui.add_space(pad);
                            ui.add(egui::Label::new(text).wrap()).id
                        },
                    )
                    .inner;
                ui.allocate_ui_with_layout(
                    egui::vec2(self.input_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(self.input_width);
                        ui.spacing_mut().item_spacing.y = UNIT / 2.0;
                        add(ui, id)
                    },
                )
                .inner
            })
            .inner
        };
        ui.add_space(UNIT / 2.0);
        r
    }
}

/// Help text under a field, in the weaker text colour, wrapped.
pub fn help(ui: &mut egui::Ui, text: &str) {
    let p = palette(ui);
    ui.add(egui::Label::new(RichText::new(text).small().color(p.weak)).wrap());
}

/// Kind of callout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callout {
    Warning,
    Error,
    Info,
}

/// A coloured callout box with an icon, as wide as the available width.
pub fn callout(ui: &mut egui::Ui, kind: Callout, text: &str) {
    let p = palette(ui);
    let (kind_icon, color) = match kind {
        Callout::Warning => (Icon::Warning, p.warn),
        Callout::Error => (Icon::Error, p.error),
        Callout::Info => (Icon::Info, p.accent),
    };
    let outer = ui.available_width();
    framed(
        ui,
        outer,
        color.gamma_multiply(0.12),
        Stroke::new(1.0, color.gamma_multiply(0.7)),
        6.0,
        10,
        |ui| {
            ui.horizontal_top(|ui| {
                icon(ui, kind_icon, color);
                ui.add(egui::Label::new(RichText::new(text).color(p.text)).wrap());
            });
        },
    );
    ui.add_space(UNIT / 2.0);
}

/// A status pill: coloured dot, label (weaker colour) and value, as one widget so it wraps
/// as a whole in a `horizontal_wrapped` row. `sep` goes between label and value.
pub fn pill(ui: &mut egui::Ui, label: &str, sep: &str, value: &str, color: Color32) {
    let p = palette(ui);
    let font = TextStyle::Body.resolve(ui.style());
    let mut job = LayoutJob::default();
    if !label.is_empty() {
        job.append(
            &format!("{label}{sep}"),
            0.0,
            TextFormat::simple(font.clone(), p.weak),
        );
    }
    job.append(value, 0.0, TextFormat::simple(font, p.text));
    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
    let pad = egui::vec2(10.0, 4.0);
    let dot = ui.text_style_height(&TextStyle::Body) * 0.6;
    let size = egui::vec2(
        pad.x * 2.0 + dot + UNIT * 0.75 + galley.size().x,
        pad.y * 2.0 + galley.size().y,
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(12),
            color.gamma_multiply(0.15),
            Stroke::new(1.0, color),
            egui::StrokeKind::Inside,
        );
        let dot_center = egui::pos2(rect.left() + pad.x + dot / 2.0, rect.center().y);
        painter.circle_filled(dot_center, dot * 0.45, color);
        let text_pos = egui::pos2(
            rect.left() + pad.x + dot + UNIT * 0.75,
            rect.center().y - galley.size().y / 2.0,
        );
        painter.galley(text_pos, galley, p.text);
    }
}

/// Stat tiles in equal columns that share the available width; they stack when the
/// window is too narrow.
pub fn stat_tiles(ui: &mut egui::Ui, tiles: &[(&str, String, String)]) {
    let n = tiles.len().max(1) as f32;
    let gap = UNIT;
    let avail = ui.available_width();
    if avail >= n * MIN_TILE_WIDTH + (n - 1.0) * gap {
        let w = ((avail - (n - 1.0) * gap) / n).floor();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (caption, value, sub) in tiles {
                stat_tile(ui, w, caption, value, sub);
            }
        });
    } else {
        for (caption, value, sub) in tiles {
            stat_tile(ui, avail, caption, value, sub);
        }
    }
}

fn stat_tile(ui: &mut egui::Ui, outer: f32, caption: &str, value: &str, sub: &str) {
    let p = palette(ui);
    framed(
        ui,
        outer,
        p.panel,
        Stroke::new(1.0, p.card_stroke),
        8.0,
        TILE_MARGIN,
        |ui| {
            ui.spacing_mut().item_spacing.y = UNIT / 2.0;
            ui.label(RichText::new(caption).small().color(p.weak));
            ui.label(RichText::new(value).size(24.0).strong().color(p.text));
            // Keep tiles the same height when there is no sub line.
            ui.label(RichText::new(if sub.is_empty() { " " } else { sub }).color(p.weak));
        },
    );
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

/// Draws an icon one text line high, in `color`.
pub fn icon(ui: &mut egui::Ui, icon: Icon, color: Color32) -> egui::Response {
    let pal = palette(ui);
    let size = ui.text_style_height(&TextStyle::Body);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let painter = ui.painter();
    let mid = rect.center();
    let rad = size * 0.42;
    let mark = Stroke::new((size * 0.12).max(1.5), pal.card);
    match icon {
        Icon::Warning => {
            let top = egui::pos2(mid.x, mid.y - rad * 1.05);
            let right = egui::pos2(mid.x + rad * 1.1, mid.y + rad * 0.9);
            let left = egui::pos2(mid.x - rad * 1.1, mid.y + rad * 0.9);
            painter.add(egui::Shape::convex_polygon(
                vec![top, right, left],
                color,
                Stroke::NONE,
            ));
            painter.line_segment(
                [
                    egui::pos2(mid.x, mid.y - rad * 0.4),
                    egui::pos2(mid.x, mid.y + rad * 0.25),
                ],
                mark,
            );
            painter.circle_filled(
                egui::pos2(mid.x, mid.y + rad * 0.58),
                mark.width * 0.6,
                pal.card,
            );
        }
        Icon::Error => {
            painter.circle_filled(mid, rad, color);
            let off = rad * 0.42;
            painter.line_segment(
                [mid + egui::vec2(-off, -off), mid + egui::vec2(off, off)],
                mark,
            );
            painter.line_segment(
                [mid + egui::vec2(-off, off), mid + egui::vec2(off, -off)],
                mark,
            );
        }
        Icon::Info => {
            painter.circle_filled(mid, rad, color);
            painter.circle_filled(
                egui::pos2(mid.x, mid.y - rad * 0.45),
                mark.width * 0.6,
                pal.card,
            );
            painter.line_segment(
                [
                    egui::pos2(mid.x, mid.y - rad * 0.1),
                    egui::pos2(mid.x, mid.y + rad * 0.55),
                ],
                mark,
            );
        }
        Icon::Ok => {
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(mid.x - rad * 0.8, mid.y),
                    egui::pos2(mid.x - rad * 0.2, mid.y + rad * 0.6),
                    egui::pos2(mid.x + rad * 0.85, mid.y - rad * 0.6),
                ],
                Stroke::new((size * 0.13).max(1.5), color),
            ));
        }
    }
    resp
}
