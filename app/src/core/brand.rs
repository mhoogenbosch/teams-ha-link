//! Brand and window colours, platform-independent so their contrast is tested on every
//! platform. The window theme (`ui::theme`) turns these into egui colours.
//!
//! Brand colours come from `assets/icon/app.svg`: teal `#19C3A8` and deep blue `#0B5C8C`.
//! Teal is too light for text on white (about 2.2:1), so the light theme uses deep blue as
//! its accent and the dark theme uses teal. Red (`error`) is only for problems and for
//! removing things.

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub const TEAL: Rgb = Rgb(0x19, 0xC3, 0xA8);
pub const DEEP_BLUE: Rgb = Rgb(0x0B, 0x5C, 0x8C);

/// Theme-dependent colours.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// The menu column (or the menu bar in a narrow window).
    pub nav: Rgb,
    /// Neutral marks: the meeting-time bars and an off switch.
    pub off: Rgb,
    /// Links, the primary button, focus, selection, switches that are on, active values.
    pub accent: Rgb,
    /// Text on top of `accent`.
    pub on_accent: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    /// Only for problems and for removing things.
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
    nav: Rgb(0xE3, 0xEC, 0xF1),
    off: Rgb(0x6F, 0x83, 0x8F),
    accent: DEEP_BLUE,
    on_accent: Rgb(0xFF, 0xFF, 0xFF),
    ok: Rgb(0x16, 0x70, 0x2F),
    warn: Rgb(0x8A, 0x4B, 0x00),
    error: Rgb(0xB4, 0x23, 0x18),
    weak: Rgb(0x4F, 0x64, 0x72),
    text: Rgb(0x14, 0x25, 0x2F),
    panel: Rgb(0xF7, 0xFA, 0xFB),
    card: Rgb(0xFF, 0xFF, 0xFF),
    card_stroke: Rgb(0xCD, 0xDA, 0xE1),
    input: Rgb(0xFF, 0xFF, 0xFF),
    selection: Rgb(0xBF, 0xE0, 0xF0),
    selection_text: DEEP_BLUE,
};

pub const DARK: Palette = Palette {
    nav: Rgb(0x0B, 0x18, 0x21),
    off: Rgb(0x6F, 0x85, 0x93),
    accent: TEAL,
    on_accent: Rgb(0x06, 0x20, 0x1C),
    ok: Rgb(0x3F, 0xB9, 0x50),
    warn: Rgb(0xF0, 0xB4, 0x29),
    error: Rgb(0xFF, 0x8A, 0x80),
    weak: Rgb(0x9D, 0xB0, 0xBC),
    text: Rgb(0xE4, 0xED, 0xF2),
    panel: Rgb(0x10, 0x20, 0x2B),
    card: Rgb(0x18, 0x2C, 0x39),
    card_stroke: Rgb(0x25, 0x40, 0x4F),
    input: Rgb(0x18, 0x2C, 0x39),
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

    /// WCAG AA: at least 4.5:1 for normal text, on every background it is drawn on, in the
    /// light and the dark theme.
    #[test]
    fn text_colours_meet_wcag_aa() {
        for p in [LIGHT, DARK] {
            for bg in [p.nav, p.panel, p.card, p.input] {
                for fg in [p.text, p.weak, p.ok, p.warn, p.error, p.accent] {
                    let c = contrast(fg, bg);
                    assert!(c >= 4.5, "{fg:?} on {bg:?}: {c:.2}");
                }
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5);
            // The problem count in the menu: panel-coloured digits on the error colour.
            assert!(contrast(p.panel, p.error) >= 4.5);
            assert!(contrast(p.selection_text, p.selection) >= 4.5);
            assert!(contrast(p.text, p.selection) >= 4.5);
        }
    }

    /// Non-text UI (the accent as focus ring, switch or input border; the bars and an off
    /// switch): at least 3:1 on every background it is drawn on.
    #[test]
    fn marks_meet_non_text_contrast() {
        for p in [LIGHT, DARK] {
            for bg in [p.nav, p.panel, p.card, p.input] {
                for fg in [p.accent, p.off] {
                    let c = contrast(fg, bg);
                    assert!(c >= 3.0, "{fg:?} on {bg:?}: {c:.2}");
                }
            }
        }
    }
}
