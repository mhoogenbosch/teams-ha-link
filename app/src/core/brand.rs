//! Brand and window colours, platform-independent so their contrast is tested on every
//! platform. The window theme (`win::theme`) turns these into egui colours.
//!
//! Brand colours come from `assets/icon/app.svg`: teal `#19C3A8` and deep blue `#0B5C8C`.
//! Teal is too light for text on white (about 2.2:1), so the light theme uses deep blue as
//! its accent and the dark theme uses teal.

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub const TEAL: Rgb = Rgb(0x19, 0xC3, 0xA8);
pub const DEEP_BLUE: Rgb = Rgb(0x0B, 0x5C, 0x8C);

/// Tray-state colours (see `assets/render.py`).
pub const TRAY_AMBER: Rgb = Rgb(0xF5, 0x9E, 0x0B);
pub const TRAY_RED: Rgb = Rgb(0xE5, 0x38, 0x3B);
pub const TRAY_GRAY: Rgb = Rgb(0x8A, 0x96, 0xA3);

/// Theme-dependent colours.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Links, the primary button, focus and selection.
    pub accent: Rgb,
    /// Text on top of `accent`.
    pub on_accent: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    pub error: Rgb,
    /// Help text and secondary labels.
    pub weak: Rgb,
    pub text: Rgb,
    pub panel: Rgb,
    pub card: Rgb,
    pub card_stroke: Rgb,
    pub input: Rgb,
    /// Selection background and the text drawn on it.
    pub selection: Rgb,
    pub selection_text: Rgb,
}

pub const LIGHT: Palette = Palette {
    accent: DEEP_BLUE,
    on_accent: Rgb(0xFF, 0xFF, 0xFF),
    ok: Rgb(0x1A, 0x7F, 0x37),
    warn: Rgb(0x8A, 0x4B, 0x00),
    error: Rgb(0xB4, 0x23, 0x18),
    weak: Rgb(0x5A, 0x64, 0x72),
    text: Rgb(0x1F, 0x23, 0x28),
    panel: Rgb(0xF4, 0xF6, 0xF8),
    card: Rgb(0xFF, 0xFF, 0xFF),
    card_stroke: Rgb(0xD5, 0xDB, 0xE1),
    input: Rgb(0xFF, 0xFF, 0xFF),
    selection: Rgb(0xBF, 0xE0, 0xF0),
    selection_text: DEEP_BLUE,
};

pub const DARK: Palette = Palette {
    accent: TEAL,
    on_accent: Rgb(0x06, 0x1C, 0x22),
    ok: Rgb(0x3F, 0xB9, 0x50),
    warn: Rgb(0xF0, 0xB4, 0x29),
    error: Rgb(0xFF, 0x7B, 0x72),
    weak: Rgb(0xA0, 0xA8, 0xB4),
    text: Rgb(0xE6, 0xE8, 0xEB),
    panel: Rgb(0x16, 0x19, 0x1D),
    card: Rgb(0x1F, 0x23, 0x28),
    card_stroke: Rgb(0x33, 0x39, 0x41),
    input: Rgb(0x0F, 0x12, 0x15),
    selection: Rgb(0x14, 0x5F, 0x55),
    selection_text: Rgb(0xE6, 0xFF, 0xFA),
};

/// Relative luminance (WCAG 2.x).
pub fn luminance(c: Rgb) -> f64 {
    let ch = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.040_45 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
}

/// Contrast ratio (1.0 to 21.0).
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_reference_values() {
        let white = Rgb(255, 255, 255);
        let black = Rgb(0, 0, 0);
        assert!((contrast(white, black) - 21.0).abs() < 1e-9);
        assert!((contrast(white, white) - 1.0).abs() < 1e-9);
    }

    /// WCAG AA: at least 4.5:1 for normal text, on every background it is drawn on.
    #[test]
    fn text_colours_meet_wcag_aa() {
        for p in [LIGHT, DARK] {
            for bg in [p.panel, p.card, p.input] {
                for fg in [p.text, p.weak, p.ok, p.warn, p.error, p.accent] {
                    let c = contrast(fg, bg);
                    assert!(c >= 4.5, "{fg:?} on {bg:?}: {c:.2}");
                }
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5);
            assert!(contrast(p.selection_text, p.selection) >= 4.5);
            assert!(contrast(p.text, p.selection) >= 4.5);
        }
    }

    /// Non-text UI (the accent as focus ring or input border): at least 3:1.
    #[test]
    fn accent_meets_non_text_contrast() {
        for p in [LIGHT, DARK] {
            assert!(contrast(p.accent, p.panel) >= 3.0);
            assert!(contrast(p.accent, p.input) >= 3.0);
        }
    }
}
