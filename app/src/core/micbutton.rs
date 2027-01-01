//! The microphone button in the Teams meeting window: what its label says, and a notice in
//! the log when it is not recognised during a call. Pure, so it is tested on every platform;
//! the UI Automation look itself is in `win/uia.rs`.
//!
//! The button *label* tells the current state: a label that offers to unmute means the
//! microphone is muted, a label that offers to mute means it is live. Only exact labels count
//! (optionally followed by a shortcut hint in parentheses), so buttons like "Mute all" or
//! "Microfoon dempen voor iedereen" are never taken for the microphone button.
//!
//! Known labels:
//! - English: `Unmute` / `Mute` (classic), and `Mute mic`, the name Microsoft's screen reader
//!   guide for the Teams desktop app gives the button ("Quick Start Guide: Using Microsoft
//!   Teams with a screen reader", support.microsoft.com). Its muted counterpart
//!   `Unmute mic` is not documented there and not measured: it is assumed, as the
//!   counterpart of the documented `Mute mic`.
//! - Dutch: `Dempen opheffen` / `Dempen`, and `Microfoon niet meer dempen` /
//!   `Microfoon dempen` (the new Teams, measured on a Dutch Teams in December 2026).

/// Labels that offer to unmute: the microphone is muted. Lowercase.
const MUTED_LABELS: [&str; 4] = [
    "unmute",
    "unmute mic",
    "dempen opheffen",
    "microfoon niet meer dempen",
];

/// Labels that offer to mute: the microphone is live. Lowercase.
const LIVE_LABELS: [&str; 4] = ["mute", "mute mic", "dempen", "microfoon dempen"];

/// Whether `n` (trimmed, lowercase) is exactly `label`, optionally followed by a shortcut
/// hint in parentheses.
pub(super) fn is_label(n: &str, label: &str) -> bool {
    n.strip_prefix(label)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(" (") || rest.starts_with('('))
}

/// Interprets a button label. `Some(true)` = muted, `Some(false)` = live, `None` = not the
/// microphone button (or a label we do not know).
pub fn muted_from_label(name: &str) -> Option<bool> {
    let n = name.trim().to_lowercase();
    // The unmute forms first: they are tested as whole labels anyway, but this keeps a
    // future label that starts with a mute form from being read the wrong way round.
    if MUTED_LABELS.iter().any(|l| is_label(&n, l)) {
        Some(true)
    } else if LIVE_LABELS.iter().any(|l| is_label(&n, l)) {
        Some(false)
    } else {
        None
    }
}

/// Decides when to write, once per call, that the microphone button was not recognised
/// while Teams windows were visible. Without that button the screen-sharing detection can
/// only say `unknown` (#3), so this line is what tells a hand test why. It carries counts
/// only, never a label or window title (they can hold names).
#[derive(Debug, Default)]
pub struct MicMissNotice {
    misses: u32,
    logged: bool,
}

impl MicMissNotice {
    /// Finished looks in a row, each with visible Teams windows and no recognised
    /// microphone button, before the line is written: the meeting window can take a few
    /// seconds to appear after joining.
    pub const MISSES: u32 = 3;

    /// One finished look during a call. `windows_seen`: visible Teams windows were looked
    /// at; `understood`: the microphone button was recognised. Returns `true` when the line
    /// is to be written now (at most once per call).
    pub fn look(&mut self, windows_seen: bool, understood: bool) -> bool {
        if understood {
            self.misses = 0;
            return false;
        }
        if !windows_seen {
            return false;
        }
        self.misses = self.misses.saturating_add(1);
        if self.misses >= Self::MISSES && !self.logged {
            self.logged = true;
            return true;
        }
        false
    }

    /// The call is over: the next call may write the line again.
    pub fn call_over(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_of_the_new_dutch_teams() {
        // Measured on 27-12-2026 in a Dutch new Teams meeting window.
        assert_eq!(muted_from_label("Microfoon dempen"), Some(false));
        assert_eq!(muted_from_label("Microfoon niet meer dempen"), Some(true));
        assert_eq!(
            muted_from_label("Microfoon dempen (Ctrl+Shift+M)"),
            Some(false)
        );
        assert_eq!(
            muted_from_label("Microfoon niet meer dempen (Ctrl+Shift+M)"),
            Some(true)
        );
        assert_eq!(
            muted_from_label("  microfoon NIET meer dempen "),
            Some(true)
        );
        assert_eq!(muted_from_label("MICROFOON DEMPEN"), Some(false));
    }

    #[test]
    fn older_labels_still_work() {
        assert_eq!(muted_from_label("Unmute (Ctrl+Shift+M)"), Some(true));
        assert_eq!(muted_from_label("Mute (Ctrl+Shift+M)"), Some(false));
        assert_eq!(muted_from_label("Dempen opheffen"), Some(true));
        assert_eq!(muted_from_label("Dempen"), Some(false));
        assert_eq!(muted_from_label("Mute mic"), Some(false));
        assert_eq!(muted_from_label("Mute mic (Ctrl+Shift+M)"), Some(false));
        // Assumed counterpart of the documented "Mute mic", not measured.
        assert_eq!(muted_from_label("Unmute mic"), Some(true));
        assert_eq!(muted_from_label("Unmute mic (Ctrl+Shift+M)"), Some(true));
        assert_eq!(muted_from_label(" UNMUTE MIC "), Some(true));
    }

    #[test]
    fn other_buttons_are_not_the_microphone() {
        for no in [
            "Camera",
            "Mute all",
            "Mute everyone",
            "Dempen voor iedereen",
            "Microfoon dempen voor iedereen",
            "Microfoon niet meer dempen voor iedereen",
            "Microfoon",
            "Microfoon dempen toestaan",
            "Mute mic for everyone",
            "Unmute mic for everyone",
            "Audio-opties openen",
            "Delen",
            "Delen stoppen",
            "",
        ] {
            assert_eq!(muted_from_label(no), None, "{no}");
        }
    }

    #[test]
    fn miss_notice_once_per_call() {
        let mut m = MicMissNotice::default();
        // No windows: nothing to judge.
        for _ in 0..10 {
            assert!(!m.look(false, false));
        }
        assert!(!m.look(true, false));
        assert!(!m.look(true, false));
        assert!(m.look(true, false));
        // Once per call.
        for _ in 0..10 {
            assert!(!m.look(true, false));
        }
        m.call_over();
        assert!(!m.look(true, false));
        assert!(!m.look(true, false));
        assert!(m.look(true, false));
    }

    #[test]
    fn miss_notice_needs_misses_in_a_row() {
        let mut m = MicMissNotice::default();
        assert!(!m.look(true, false));
        assert!(!m.look(true, false));
        // Recognised in between: starts over.
        assert!(!m.look(true, true));
        assert!(!m.look(true, false));
        assert!(!m.look(true, false));
        assert!(m.look(true, false));
    }
}
