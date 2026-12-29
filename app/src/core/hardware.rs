//! Displays and mains power (#6): the rules, without Windows calls (`win/hardware.rs`).
//!
//! Only counts and kinds: never the name, serial number or resolution of a display.
//! What Windows does not say stays unknown; it is never turned into "off" or 0.

use std::time::{Duration, Instant};

use super::signals::Tri;

/// The active displays of this PC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Displays {
    /// How many displays show a picture; a duplicated picture on two displays counts as two.
    /// `None` = not known.
    pub count: Option<u32>,
    /// At least one of them is an external, wired display.
    pub docked: Tri,
}

impl Displays {
    /// MQTT payload of `display_count` (`None` = unknown for Home Assistant).
    pub fn count_payload(self) -> String {
        self.count
            .map_or_else(|| "None".to_owned(), |n| n.to_string())
    }
}

/// Keeps the last reading while the session is locked. Windows refuses to list the displays
/// to a program without access to the current desktop, so a reading can fail for as long as
/// the lock screen is there; the displays did not change because of that. When the desktop's
/// own number of monitors changes meanwhile, they did (undocked behind the lock screen): then
/// the last reading is no longer true and the value is unknown.
#[derive(Debug, Default)]
pub struct DisplayHold {
    /// The last reading that worked, with the number of monitors at that time.
    good: Option<(Displays, i32)>,
    /// Since when readings fail in a session that is not locked.
    failing: Option<Instant>,
}

impl DisplayHold {
    /// A reading that fails outside the lock screen for this long ends the last good one. Not
    /// at once: the first failure can come in just before the app hears of the lock.
    pub const FORGET: Duration = Duration::from_secs(5);

    /// The value to use for `read` (`count` is `None` when the reading failed): a reading that
    /// works always counts, also while locked; a failed one is the last good one while the
    /// session is locked and `monitors` (`SM_CMONITORS`) stays the same, and otherwise unknown.
    pub fn apply(&mut self, read: Displays, monitors: i32, locked: Tri, now: Instant) -> Displays {
        if read.count.is_some() {
            self.good = Some((read, monitors));
            self.failing = None;
            return read;
        }
        // For good: a number that changes back says nothing about which displays there are.
        if self.good.is_some_and(|(_, then)| then != monitors) {
            self.good = None;
        }
        if locked == Tri::On {
            self.failing = None;
            return self.good.map(|(d, _)| d).unwrap_or_default();
        }
        let since = *self.failing.get_or_insert(now);
        if now.saturating_duration_since(since) >= Self::FORGET {
            self.good = None;
        }
        read
    }
}

/// How a display is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// The built-in panel of a laptop or tablet.
    BuiltIn,
    /// A cable: HDMI, `DisplayPort`, USB-C, DVI, VGA, or a USB display adapter or dock.
    Wired,
    /// No cable to a display: Miracast, or a virtual display made by software.
    Unwired,
    /// Windows gives no or a new kind.
    Unknown,
}

impl Link {
    /// From `DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`.
    pub fn from_output_technology(v: i32) -> Self {
        match v {
            // INTERNAL (0x80000000), LVDS, DISPLAYPORT_EMBEDDED, UDI_EMBEDDED.
            i32::MIN | 6 | 11 | 13 => Link::BuiltIn,
            // HD15 (VGA), S-video, composite, component, DVI, HDMI; D_JPN, SDI,
            // DISPLAYPORT_EXTERNAL; UDI_EXTERNAL; SDTVDONGLE; INDIRECT_WIRED (USB display
            // adapters); DISPLAYPORT_USB_TUNNEL.
            0..=5 | 8..=10 | 12 | 14 | 16 | 18 => Link::Wired,
            // MIRACAST, INDIRECT_VIRTUAL.
            15 | 17 => Link::Unwired,
            // OTHER (-1) and anything a newer Windows adds.
            _ => Link::Unknown,
        }
    }
}

/// One active path as Windows lists it: the display (graphics adapter and target id) and
/// how it is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveDisplay {
    pub adapter: (u32, i32),
    pub target: u32,
    pub link: Link,
}

/// The published values for the active displays Windows lists. An empty list is a real 0:
/// a PC without a display, or a closed laptop.
pub fn displays(active: &[ActiveDisplay]) -> Displays {
    // A display can be listed once per source; count each display once.
    let ids: std::collections::HashSet<_> = active.iter().map(|d| (d.adapter, d.target)).collect();
    let docked = if active.iter().any(|d| d.link == Link::Wired) {
        Tri::On
    } else if active.iter().any(|d| d.link == Link::Unknown) {
        Tri::Unknown
    } else {
        Tri::Off
    };
    Displays {
        count: u32::try_from(ids.len()).ok(),
        docked,
    }
}

/// Whether the PC runs on mains power, from `SYSTEM_POWER_STATUS`.
///
/// `ac_line` (`ACLineStatus`): 0 = battery, 1 = mains, 255 = unknown. `battery` (`BatteryFlag`):
/// 128 = no system battery, 255 = unknown. A PC without a battery that runs is on mains power,
/// whatever `ac_line` says.
pub fn on_ac_power(ac_line: u8, battery: u8) -> Tri {
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    if battery != UNKNOWN && battery & NO_BATTERY != 0 {
        return Tri::On;
    }
    match ac_line {
        0 => Tri::Off,
        1 => Tri::On,
        _ => Tri::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(target: u32, technology: i32) -> ActiveDisplay {
        ActiveDisplay {
            adapter: (1, 0),
            target,
            link: Link::from_output_technology(technology),
        }
    }

    const PANEL: i32 = i32::MIN;
    const HDMI: i32 = 5;
    const MIRACAST: i32 = 15;
    const USB_ADAPTER: i32 = 16;
    const VIRTUAL: i32 = 17;
    const USB_C: i32 = 18;

    #[test]
    fn output_technologies() {
        for t in [PANEL, 6, 11, 13] {
            assert_eq!(Link::from_output_technology(t), Link::BuiltIn, "{t}");
        }
        for t in [0, 1, 2, 3, 4, HDMI, 8, 9, 10, 12, 14, USB_ADAPTER, USB_C] {
            assert_eq!(Link::from_output_technology(t), Link::Wired, "{t}");
        }
        for t in [MIRACAST, VIRTUAL] {
            assert_eq!(Link::from_output_technology(t), Link::Unwired, "{t}");
        }
        for t in [-1, 7, 19, 999, i32::MAX] {
            assert_eq!(Link::from_output_technology(t), Link::Unknown, "{t}");
        }
    }

    #[test]
    fn counts_displays_and_finds_an_external_one() {
        let d = |a: &[ActiveDisplay]| {
            let d = displays(a);
            (d.count, d.docked)
        };
        assert_eq!(d(&[on(1, PANEL)]), (Some(1), Tri::Off));
        assert_eq!(d(&[on(1, PANEL), on(2, HDMI)]), (Some(2), Tri::On));
        // A closed laptop on a dock.
        assert_eq!(d(&[on(2, USB_C), on(3, USB_ADAPTER)]), (Some(2), Tri::On));
        // Projected wirelessly, or a virtual display: counted, but not docked.
        assert_eq!(
            d(&[on(1, PANEL), on(2, MIRACAST), on(3, VIRTUAL)]),
            (Some(3), Tri::Off)
        );
        // The same display listed twice; the same target id on another graphics card.
        assert_eq!(d(&[on(2, HDMI), on(2, HDMI)]).0, Some(1));
        let other = ActiveDisplay {
            adapter: (2, 0),
            ..on(2, HDMI)
        };
        assert_eq!(d(&[on(2, HDMI), other]).0, Some(2));
        // No display at all is a real answer.
        assert_eq!(d(&[]), (Some(0), Tri::Off));
    }

    #[test]
    fn an_unknown_kind_is_not_off() {
        assert_eq!(displays(&[on(1, PANEL), on(2, 999)]).docked, Tri::Unknown);
        // A certain external display decides.
        assert_eq!(displays(&[on(1, -1), on(2, HDMI)]).docked, Tri::On);
    }

    #[test]
    fn unknown_displays() {
        let d = Displays::default();
        assert_eq!(d.count_payload(), "None");
        assert_eq!(d.docked, Tri::Unknown);
        assert_eq!(displays(&[]).count_payload(), "0");
    }

    #[test]
    fn a_failed_reading_while_locked_keeps_the_last() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let desk = displays(&[on(1, PANEL), on(2, HDMI)]);
        let alone = displays(&[on(1, PANEL)]);
        let failed = Displays::default();
        let mut h = DisplayHold::default();
        // Nothing read yet: unknown, also while locked.
        assert_eq!(h.apply(failed, 2, Tri::On, s(0)), failed);
        assert_eq!(h.apply(desk, 2, Tri::Off, s(1)), desk);
        // The failure can come in just before the lock.
        assert_eq!(h.apply(failed, 2, Tri::Off, s(2)), failed);
        assert_eq!(h.apply(failed, 2, Tri::On, s(4)), desk);
        assert_eq!(h.apply(failed, 2, Tri::On, s(9999)), desk);
        // A reading that works counts, also while locked.
        assert_eq!(h.apply(alone, 2, Tri::On, s(10_000)), alone);
        assert_eq!(h.apply(failed, 2, Tri::On, s(10_001)), alone);
        // Unlocked: the reading itself again.
        assert_eq!(h.apply(failed, 2, Tri::Off, s(10_002)), failed);
        assert_eq!(h.apply(desk, 2, Tri::Off, s(10_004)), desk);
        // Not readable for longer without a lock (Remote Desktop), and then locked: the old
        // value is not brought back.
        assert_eq!(h.apply(failed, 2, Tri::Off, s(10_010)), failed);
        assert_eq!(h.apply(failed, 2, Tri::Unknown, s(10_015)), failed);
        assert_eq!(h.apply(failed, 2, Tri::On, s(10_020)), failed);
    }

    #[test]
    fn undocking_behind_the_lock_screen_ends_the_last_reading() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let desk = displays(&[on(1, PANEL), on(2, HDMI)]);
        let failed = Displays::default();
        let mut h = DisplayHold::default();
        assert_eq!(h.apply(desk, 2, Tri::Off, s(0)), desk);
        assert_eq!(h.apply(failed, 2, Tri::On, s(2)), desk);
        assert_eq!(h.apply(failed, 1, Tri::On, s(4)), failed);
        // Another display on, perhaps at another desk: still not known.
        assert_eq!(h.apply(failed, 2, Tri::On, s(6)), failed);
        // Until a reading works.
        assert_eq!(h.apply(desk, 2, Tri::Off, s(8)), desk);
        assert_eq!(h.apply(failed, 2, Tri::On, s(10)), desk);
        // Undocked together with the first failed reading, just before the lock.
        assert_eq!(h.apply(failed, 1, Tri::Off, s(12)), failed);
        assert_eq!(h.apply(failed, 1, Tri::On, s(13)), failed);
    }

    #[test]
    fn mains_power() {
        // Laptop: plugged in (charging, high) and on battery.
        assert_eq!(on_ac_power(1, 8 | 1), Tri::On);
        assert_eq!(on_ac_power(0, 1), Tri::Off);
        // A desktop has no battery, also when Windows does not know the line status.
        assert_eq!(on_ac_power(1, 128), Tri::On);
        assert_eq!(on_ac_power(255, 128), Tri::On);
        // Unknown stays unknown.
        assert_eq!(on_ac_power(255, 255), Tri::Unknown);
        assert_eq!(on_ac_power(255, 1), Tri::Unknown);
        assert_eq!(on_ac_power(7, 1), Tri::Unknown);
        assert_eq!(on_ac_power(1, 255), Tri::On);
        assert_eq!(on_ac_power(0, 255), Tri::Off);
    }
}
