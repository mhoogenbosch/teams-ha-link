//! Look of the window: typography, spacing, the light and dark styles, and the reusable
//! widgets (menu items, page and group titles, setting rows, switches, problem blocks,
//! callouts, the meeting-time bars, buttons).
//!
//! The colours (and their WCAG contrast tests) live in `core::brand`. Both styles are
//! installed; egui picks one from the Windows theme, or from the user's choice.
//!
//! Layout rule: nothing here is ever wider than `ui.available_width()`. Fixed sizes are upper
//! bounds or minimums that give way to the available width, so the window works from its
//! minimum size up to a full screen at any DPI. The headless render tests check this.

use egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke,
    TextStyle, Vec2,
};

use crate::core::brand::{self, Rgb};

const fn c(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.0, rgb.1, rgb.2)
}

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
/// Width of the control column of a setting row (text fields, choices).
pub const CONTROL_WIDTH: f32 = 270.0;
/// Width of the control column of a setting row with only a switch.
pub const SWITCH_WIDTH: f32 = UNIT * 7.0;
/// Below this label width a setting row puts its control under the label.
const MIN_LABEL_WIDTH: f32 = 140.0;
/// Room on the right of a page for its scroll bar (egui draws it over the content, up to
/// `bar_width` 10 wide when hovered), plus a gap: the content never runs under it. With
/// [`PAGE_RIGHT_MARGIN`] the content keeps its 24-point margin to the window edge.
pub const SCROLL_LANE: f32 = 16.0;
/// The page's own right margin; the scroll bar sits in it and in [`SCROLL_LANE`].
const PAGE_RIGHT_MARGIN: i8 = 8;
/// Upper bound for the content column.
pub const MAX_CONTENT_WIDTH: f32 = 760.0;
/// From this window width on, the menu is a column on the left; below it, a bar on top.
pub const SIDE_MENU_FROM: f32 = 640.0;
/// Width of the menu column.
pub const MENU_WIDTH: f32 = 184.0;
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

/// Theme-dependent colours, as egui colours.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub nav: Color32,
    pub off: Color32,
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
        nav: c(p.nav),
        off: c(p.off),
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

/// Installs the light and dark styles and the bundled fonts. Call once at start-up.
pub fn install(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Light, |s| apply(s, false));
    ctx.style_mut_of(egui::Theme::Dark, |s| apply(s, true));
    set_fonts(ctx, None, None);
}

/// Name of the font family for titles, the chosen menu item and the primary button.
const STRONG: &str = "strong";

/// The font family for titles: a semibold font from the PC when there is one, else the
/// normal font (then size and colour still make the difference).
pub fn strong_family() -> FontFamily {
    FontFamily::Name(STRONG.into())
}

/// Sets the fonts: the bundled ones, with fonts from the PC itself (Segoe UI on Windows) in
/// front when given. The bundled fonts stay behind them as fallback, for glyphs they lack.
/// Nothing is bundled. Only pass data that passed `sysfont::check`: a bad font makes egui
/// panic or hang (see `sysfont`).
pub fn set_fonts(ctx: &egui::Context, regular: Option<Vec<u8>>, semibold: Option<Vec<u8>>) {
    let mut defs = egui::FontDefinitions::default();
    let mut strong = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (name, data, normal) in [
        ("system-regular", regular, true),
        ("system-semibold", semibold, false),
    ] {
        let Some(data) = data else { continue };
        defs.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(data)),
        );
        if normal {
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, name.to_owned());
        }
        strong.insert(0, name.to_owned());
    }
    defs.families.insert(strong_family(), strong);
    ctx.set_fonts(defs);
}

/// Line height of small text: about 1.4 times its size, so wrapped help reads easily.
const SMALL_LINE: f32 = 17.5;

/// Small text with room between its lines.
pub fn small(text: &str) -> RichText {
    RichText::new(text).small().line_height(Some(SMALL_LINE))
}

/// A one-line text field with its text in the middle of the field's height.
pub fn single_line(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
}

fn apply(style: &mut egui::Style, dark: bool) {
    use FontFamily::{Monospace, Proportional};
    let p = if dark { DARK } else { LIGHT };
    style.text_styles = [
        (TextStyle::Small, FontId::new(12.5, Proportional)),
        (TextStyle::Body, FontId::new(15.0, Proportional)),
        (TextStyle::Button, FontId::new(15.0, Proportional)),
        (TextStyle::Heading, FontId::new(22.0, Proportional)),
        (TextStyle::Monospace, FontId::new(14.0, Monospace)),
    ]
    .into();

    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(UNIT, UNIT);
    sp.button_padding = egui::vec2(1.5 * UNIT, 0.5 * UNIT);
    sp.interact_size = egui::vec2(5.0 * UNIT, 3.5 * UNIT);
    sp.combo_width = CONTROL_WIDTH;
    sp.text_edit_width = CONTROL_WIDTH;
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
    for w in [&mut v.widgets.inactive, &mut v.widgets.open] {
        w.bg_fill = p.card;
        w.weak_bg_fill = p.card;
        w.fg_stroke.color = p.text;
    }
    for w in [&mut v.widgets.hovered, &mut v.widgets.active] {
        w.bg_fill = p.card_stroke;
        w.weak_bg_fill = p.card_stroke;
        w.fg_stroke.color = p.text;
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    // Also the keyboard focus (egui draws a focused widget as active): clearly visible.
    v.widgets.active.bg_stroke = Stroke::new(2.0, p.accent);
    v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
}

/// Vertical margin inside the save bar.
const BAR_MARGIN_Y: i8 = 10;

/// Height of the save bar's row: a button or two lines of text, whichever is more. The same
/// with and without a button, so the page does not move when the save state changes.
pub fn save_bar_row_height(ui: &egui::Ui) -> f32 {
    (2.0 * ui.text_style_height(&TextStyle::Body)).max(UNIT * 4.0)
}

/// The page area: the page itself, scrolling, with the save bar under it when `bar` is
/// given. The bar is built after the page, so Tab reaches the fields before Save (#121
/// review N6); its height is taken from the previous frame.
pub fn page_area<R>(
    ui: &mut egui::Ui,
    page: impl FnOnce(&mut egui::Ui),
    bar: Option<impl FnOnce(&mut egui::Ui) -> R>,
) -> Option<R> {
    let p = palette(ui);
    let id = ui.make_persistent_id("save-bar-height");
    let full = ui.available_rect_before_wrap();
    let bar_h = if bar.is_some() {
        ui.data(|d| d.get_temp::<f32>(id))
            .unwrap_or_else(|| save_bar_row_height(ui) + 2.0 * f32::from(BAR_MARGIN_Y))
    } else {
        0.0
    };
    let split = (full.max.y - bar_h).max(full.min.y);
    let page_rect = egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, split));
    ui.scope_builder(egui::UiBuilder::new().max_rect(page_rect), |ui| {
        egui::Frame::new()
            .inner_margin(Margin {
                left: 24,
                right: PAGE_RIGHT_MARGIN,
                top: 20,
                bottom: 20,
            })
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // Never wider than the window (set_max_width can also widen), and
                        // the scroll bar's lane stays free whether it shows or not, so the
                        // content never jumps.
                        let w = (ui.available_width() - SCROLL_LANE).min(MAX_CONTENT_WIDTH);
                        ui.set_max_width(w.max(0.0));
                        page(ui);
                    });
            });
    });
    let bar = bar?;
    let bar_rect = egui::Rect::from_min_max(egui::pos2(full.min.x, split), full.max);
    let (inner, h) = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
            let r = egui::Frame::new()
                .fill(p.card)
                .inner_margin(Margin::symmetric(16, BAR_MARGIN_Y))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    bar(ui)
                });
            (r.inner, r.response.rect.height())
        })
        .inner;
    if (h - bar_h).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, h));
        ui.ctx().request_repaint();
    }
    Some(inner)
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

/// Help text under a field, in the weaker text colour, wrapped.
pub fn help(ui: &mut egui::Ui, text: &str) {
    let p = palette(ui);
    ui.add(egui::Label::new(small(text).color(p.weak)).wrap());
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

/// A button with its text in the middle. egui places a button's text by the layout it is
/// in, so in a row aligned to the top the text sat at the top of the button (#121). The
/// button is laid out in a rect of its own, centred both ways. It is one line high when the
/// text fits; otherwise it is as wide as the room there is and the text wraps, so a long
/// text or a large scale never sticks out of a narrow window.
fn button(
    ui: &mut egui::Ui,
    text: RichText,
    fill: Option<Color32>,
    min_width: f32,
) -> egui::Response {
    let pad = ui.spacing().button_padding;
    let galley = |ui: &egui::Ui, mode, width| {
        egui::WidgetText::from(text.clone()).into_galley(ui, Some(mode), width, TextStyle::Button)
    };
    let one_line = galley(ui, egui::TextWrapMode::Extend, f32::INFINITY)
        .size()
        .x
        + 2.0 * pad.x;
    // A wrapping row moves a button that does not fit to the next line, so there the whole
    // line width counts; elsewhere what is left.
    let room = if ui.layout().main_wrap() {
        ui.max_rect().width()
    } else {
        ui.available_width()
    }
    .max(2.0 * pad.x + UNIT);
    let wide = one_line.max(min_width);
    let (size, wrap) = if wide <= room {
        (egui::vec2(wide, UNIT * 4.0), false)
    } else {
        let wrapped = galley(ui, egui::TextWrapMode::Wrap, room - 2.0 * pad.x);
        let height = (wrapped.size().y + 2.0 * pad.y).max(UNIT * 4.0);
        (egui::vec2(room, height), true)
    };
    let (_, rect) = ui.allocate_space(size);
    let mut b = egui::Button::new(text);
    if wrap {
        b = b.wrap();
    }
    if let Some(f) = fill {
        b = b.fill(f);
    }
    ui.put(rect, b)
}

/// The primary button: accent fill, contrasting text.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = palette(ui);
    button(
        ui,
        RichText::new(text)
            .family(strong_family())
            .color(p.on_accent),
        Some(p.accent),
        UNIT * 12.0,
    )
}

/// A secondary button: normal frame, same height as the primary one.
pub fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    button(ui, RichText::new(text), None, 0.0)
}

/// A secondary button with coloured text, for destructive actions.
pub fn secondary_button_colored(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    button(ui, RichText::new(text).color(color), None, 0.0)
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

/// Width of `text` in `style`, on one line.
pub fn text_width(ui: &egui::Ui, text: &str, style: &TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

/// The title of a page, with an optional line under it.
pub fn page_header(ui: &mut egui::Ui, title: &str, sub: Option<&str>) {
    let p = palette(ui);
    ui.add(
        egui::Label::new(
            RichText::new(title)
                .size(22.0)
                .family(strong_family())
                .color(p.text),
        )
        .wrap(),
    );
    if let Some(sub) = sub {
        ui.add(egui::Label::new(RichText::new(sub).color(p.weak)).wrap());
    }
    ui.add_space(UNIT * 1.5);
}

/// The title of a group of rows on a page.
pub fn group_title(ui: &mut egui::Ui, title: &str) {
    let p = palette(ui);
    ui.add_space(UNIT * 2.5);
    ui.add(
        egui::Label::new(
            RichText::new(title)
                .size(17.0)
                .family(strong_family())
                .color(p.text),
        )
        .wrap(),
    );
    ui.add_space(UNIT / 4.0);
}

/// Setting rows of one group: the label (and its help) on the left, the control on the
/// right, a line between the rows. In a narrow column the control goes under the label.
#[derive(Debug)]
pub struct Rows {
    first: bool,
}

impl Default for Rows {
    fn default() -> Self {
        Self::new()
    }
}

impl Rows {
    pub fn new() -> Self {
        Self { first: true }
    }

    /// One row. `control` is the width of the control column, at most the available width;
    /// `add` gets the label id (for `labelled_by`). The help text goes under the whole row,
    /// over the full width.
    pub fn row<R>(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        help_text: Option<&str>,
        control: f32,
        add: impl FnOnce(&mut egui::Ui, egui::Id) -> R,
    ) -> R {
        if !std::mem::replace(&mut self.first, false) {
            ui.add(egui::Separator::default().spacing(UNIT * 1.25));
        }
        let p = palette(ui);
        let avail = ui.available_width();
        let gap = UNIT * 2.0;
        let cw = control.min(avail);
        let lw = avail - cw - gap;
        let left = |ui: &mut egui::Ui| {
            ui.add(egui::Label::new(RichText::new(label).color(p.text)).wrap())
                .id
        };
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = UNIT / 4.0;
            let r = if lw < MIN_LABEL_WIDTH {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = UNIT / 2.0;
                    let id = left(ui);
                    ui.allocate_ui_with_layout(
                        egui::vec2(avail, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| add(ui, id),
                    )
                    .inner
                })
                .inner
            } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    // Centre the label on the first control line (controls are interact_size high).
                    let pad = ((ui.spacing().interact_size.y
                        - ui.text_style_height(&TextStyle::Body))
                        / 2.0)
                        .max(0.0);
                    let id = ui
                        .allocate_ui_with_layout(
                            egui::vec2(lw, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(lw);
                                ui.add_space(pad);
                                left(ui)
                            },
                        )
                        .inner;
                    ui.allocate_ui_with_layout(
                        egui::vec2(cw, 0.0),
                        Layout::top_down(Align::Max),
                        |ui| {
                            ui.set_width(cw);
                            ui.spacing_mut().item_spacing.y = UNIT / 2.0;
                            add(ui, id)
                        },
                    )
                    .inner
                })
                .inner
            };
            if let Some(h) = help_text {
                help(ui, h);
            }
            r
        })
        .inner
    }
}

/// A value on the right of a row: right-aligned, wrapped, `strong` in the accent colour for
/// an active state (the word itself carries the meaning, never the colour alone).
pub fn value(ui: &mut egui::Ui, text: &str, strong: bool) -> egui::Response {
    let p = palette(ui);
    if ui.layout().is_vertical() {
        // On the first control line, like the label.
        ui.add_space(
            ((ui.spacing().interact_size.y - ui.text_style_height(&TextStyle::Body)) / 2.0)
                .max(0.0),
        );
    }
    let t = RichText::new(text);
    let t = if strong {
        t.strong().color(p.accent)
    } else {
        t.color(p.weak)
    };
    ui.add(egui::Label::new(t).wrap())
}

/// An on/off switch. `name` is what a screen reader says; the switch also shows its state
/// by the position of the knob, not only by colour. Space or Enter toggles it.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool, name: &str) -> egui::Response {
    let p = palette(ui);
    let enabled = ui.is_enabled();
    let size = egui::vec2(UNIT * 5.25, UNIT * 3.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let state = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, state, name));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, state);
        let dim = |c: Color32| if enabled { c } else { c.gamma_multiply(0.5) };
        let (fill, stroke, knob) = if state {
            (p.accent, p.accent, p.on_accent)
        } else {
            (p.input, p.off, p.off)
        };
        let radius = rect.height() / 2.0;
        let painter = ui.painter();
        if resp.has_focus() {
            painter.rect_stroke(
                rect.expand(3.0),
                CornerRadius::same((radius + 3.0) as u8),
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        painter.rect(
            rect,
            CornerRadius::same(radius as u8),
            dim(fill),
            Stroke::new(1.5, dim(stroke)),
            egui::StrokeKind::Inside,
        );
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        painter.circle_filled(egui::pos2(x, rect.center().y), radius * 0.6, dim(knob));
    }
    resp
}

/// A menu item: full `width` in the menu column, or as wide as its text in the menu bar.
/// The selected one gets a bar on its left edge (not only a colour), `badge` is a count of
/// problems drawn after the text. `name` is what a screen reader says.
pub fn nav_item(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    badge: usize,
    width: Option<f32>,
    name: &str,
) -> egui::Response {
    let p = palette(ui);
    let mut font = TextStyle::Body.resolve(ui.style());
    if selected {
        font.family = strong_family();
    }
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, p.text));
    let badge_text = (badge > 0).then(|| badge.to_string());
    let small = TextStyle::Small.resolve(ui.style());
    let badge_galley = badge_text.as_ref().map(|b| {
        ui.ctx()
            .fonts_mut(|f| f.layout_no_wrap(b.clone(), small, p.panel))
    });
    let pad = if width.is_some() { UNIT * 1.5 } else { UNIT };
    let badge_w = badge_galley
        .as_ref()
        .map_or(0.0, |g| (g.size().x + UNIT * 1.5).max(UNIT * 2.5) + UNIT);
    let w = width.unwrap_or(galley.size().x + 2.0 * pad + badge_w);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, UNIT * 4.5), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let r = CornerRadius::same(6);
        if selected {
            painter.rect_filled(rect, r, p.card);
            let bar = egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height()));
            painter.rect_filled(bar, CornerRadius::same(2), p.accent);
        } else if resp.hovered() {
            painter.rect_filled(rect, r, p.card.gamma_multiply(0.6));
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect.shrink(1.0),
                r,
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        let text_pos = egui::pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
        let color = if selected {
            p.text
        } else {
            p.text.gamma_multiply(0.9)
        };
        painter.galley(text_pos, galley, color);
        if let Some(g) = badge_galley {
            let bw = (g.size().x + UNIT * 1.5).max(UNIT * 2.5);
            let center = egui::pos2(rect.right() - pad - bw / 2.0, rect.center().y);
            let pill = egui::Rect::from_center_size(center, egui::vec2(bw, UNIT * 2.5));
            painter.rect_filled(pill, CornerRadius::same(10), p.error);
            painter.galley(center - g.size() / 2.0, g, p.panel);
        }
    }
    resp
}

/// A block for one problem: an icon and a short title, the explanation, and optionally a
/// button to the place where it is solved. Returns true when the button was clicked.
/// `primary`: the button is the accent-filled one.
pub fn problem(
    ui: &mut egui::Ui,
    kind: Callout,
    title: &str,
    text: &str,
    button: Option<(&str, bool)>,
) -> bool {
    let p = palette(ui);
    let color = match kind {
        Callout::Error => p.error,
        Callout::Warning => p.warn,
        Callout::Info => p.accent,
    };
    let kind_icon = match kind {
        Callout::Error => Icon::Error,
        Callout::Warning => Icon::Warning,
        Callout::Info => Icon::Info,
    };
    let outer = ui.available_width();
    let mut clicked = false;
    let resp = egui::Frame::new()
        .fill(p.card)
        .corner_radius(6.0)
        .inner_margin(Margin {
            left: 16,
            right: 12,
            top: 10,
            bottom: 10,
        })
        .show(ui, |ui| {
            let inner = outer - 28.0;
            ui.set_width(inner);
            let bw = button.map_or(0.0, |(b, primary)| {
                let w = text_width(ui, b, &TextStyle::Button) + 2.0 * ui.spacing().button_padding.x;
                if primary { w.max(UNIT * 12.0) } else { w }
            });
            let button_ui = |ui: &mut egui::Ui| match button {
                Some((b, true)) => primary_button(ui, b).clicked(),
                Some((b, false)) => secondary_button(ui, b).clicked(),
                None => false,
            };
            // The icon in its own column; title, text (and a narrow button) beside it, all
            // starting at the same edge.
            let icon_w = ui.text_style_height(&TextStyle::Body) + UNIT;
            let beside = button.is_some() && inner - icon_w - bw - UNIT * 2.0 >= 240.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = UNIT;
                icon(ui, kind_icon, color);
                let tw = if beside {
                    inner - icon_w - bw - UNIT * 2.0
                } else {
                    inner - icon_w
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(tw, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(tw);
                        ui.spacing_mut().item_spacing.y = UNIT / 4.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(title).family(strong_family()).color(p.text),
                            )
                            .wrap(),
                        );
                        ui.add(egui::Label::new(small(text).color(p.text)).wrap());
                        if button.is_some() && !beside {
                            ui.add_space(UNIT / 2.0);
                            clicked = button_ui(ui);
                        }
                    },
                );
                if beside {
                    ui.add_space(UNIT);
                    clicked = button_ui(ui);
                }
            });
        })
        .response;
    let stripe = egui::Rect::from_min_size(resp.rect.min, egui::vec2(3.0, resp.rect.height()));
    ui.painter()
        .rect_filled(stripe, CornerRadius::same(2), color);
    ui.add_space(UNIT);
    clicked
}

/// The meeting-time bars, oldest first; the last one is today, in the accent colour (and
/// named "today" under the bars by the caller). `tips` is the hover text per bar; `name` is
/// what a screen reader says for the whole chart.
pub fn bars(ui: &mut egui::Ui, values: &[u64], tips: &[String], name: &str) {
    let p = palette(ui);
    let width = ui.available_width();
    let height = UNIT * 10.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    let count = values.len().max(1) as f32;
    let gap = (width * 0.015).clamp(2.0, UNIT);
    let bw = ((width - gap * (count - 1.0)) / count).max(1.0);
    let max = values.iter().copied().max().unwrap_or(0).max(1) as f32;
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        for (i, v) in values.iter().enumerate() {
            let bh = (height * *v as f32 / max).max(2.0);
            let x = rect.left() + i as f32 * (bw + gap);
            let bar = egui::Rect::from_min_max(
                egui::pos2(x, rect.bottom() - bh),
                egui::pos2(x + bw, rect.bottom()),
            );
            let color = if i + 1 == values.len() {
                p.accent
            } else {
                p.off
            };
            painter.rect_filled(bar, CornerRadius::same(2), color);
        }
    }
    if let Some(pos) = resp.hover_pos() {
        let i = (((pos.x - rect.left()) / (bw + gap)) as usize).min(values.len().saturating_sub(1));
        if let Some(t) = tips.get(i) {
            resp.on_hover_text(t);
        }
    }
}
