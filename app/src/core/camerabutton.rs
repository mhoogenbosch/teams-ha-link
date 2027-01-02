//! The camera button in the Teams meeting window (#125): what its label says, so `video_on`
//! is right with a virtual camera too. Then another program holds the physical camera and
//! Teams opens the virtual one, which Windows may not report as camera use by Teams. Pure, so
//! it is tested on every platform; the UI Automation look itself is in `win/uia.rs`.
//!
//! Like the microphone button (`core/micbutton.rs`) the label offers the opposite of the
//! current state: "Turn camera off" means the camera is on. Only exact labels count
//! (optionally followed by a shortcut hint in parentheses).
//!
//! Known labels:
//! - Dutch: `Camera uitschakelen` / `Camera inschakelen`, measured in the new Teams desktop app
//!   on 01-01-2027, without a shortcut hint.
//! - English: `Turn camera off` / `Turn camera on`, **not measured in the desktop app**.
//!   Microsoft's guide "Use a screen reader to join a meeting in Microsoft Teams"
//!   (support.microsoft.com) gives them for Teams *on the web* only; for the desktop app it
//!   names just the shortcut.
//!
//! A label that is not in the lists changes nothing: `video_on` then follows the camera signal,
//! as before. The automation id of the button (`video-button` in that measurement) is not used:
//! it does not say on or off, and asking for it would only lose a button with another id.
//!
//! The button only adds an "on" to that signal (`core/signals.rs`); its "off" never overrules
//! a camera that Teams uses according to Windows.

use super::micbutton::is_label;
use super::signals::Tri;

/// Labels that offer to turn the camera off: it is on. Lowercase.
const ON_LABELS: [&str; 2] = ["turn camera off", "camera uitschakelen"];
/// Labels that offer to turn the camera on: it is off. Lowercase.
const OFF_LABELS: [&str; 2] = ["turn camera on", "camera inschakelen"];

/// Interprets a button label. `Some(true)` = the camera is on, `Some(false)` = off, `None` =
/// not the camera button (or a label we do not know).
pub fn camera_from_label(name: &str) -> Option<bool> {
    let n = name.trim().to_lowercase();
    if ON_LABELS.iter().any(|l| is_label(&n, l)) {
        Some(true)
    } else if OFF_LABELS.iter().any(|l| is_label(&n, l)) {
        Some(false)
    } else {
        None
    }
}

/// The camera buttons seen in one look at all Teams windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CameraSeen {
    on: bool,
    off: bool,
}

impl CameraSeen {
    pub fn add(&mut self, label: &str) {
        match camera_from_label(label) {
            Some(true) => self.on = true,
            Some(false) => self.off = true,
            None => {}
        }
    }

    /// A camera button was recognised, whatever it said.
    pub fn any(self) -> bool {
        self.on || self.off
    }

    /// `None` without a camera button, and when two windows contradict each other (a second
    /// meeting on hold or one you are about to join, for example): never a guess, the camera
    /// signal then says it alone.
    pub fn state(self) -> Option<bool> {
        match (self.on, self.off) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        }
    }
}

/// Keeps the last answer of the window during a call, and drops it when the camera signal
/// of Teams changes: the window is only looked at every 15 seconds, so an answer from before
/// that change would hold back a camera that was just turned on or off.
#[derive(Debug, Default)]
pub struct CameraWatch {
    signal: Option<Tri>,
    value: Option<bool>,
    /// The next answer may come from a look that began before the change.
    drop_next: bool,
}

impl CameraWatch {
    /// One sample in a call. `signal`: Teams uses a camera according to Windows. `answer`: a
    /// look that finished, with what it said. Returns whether to ask for a new look now; tell
    /// [`Self::asked`] whether that one could start.
    pub fn sample(&mut self, signal: Tri, answer: Option<Option<bool>>) -> bool {
        let changed = self.signal.replace(signal).is_some_and(|s| s != signal);
        if changed {
            self.value = None;
        }
        let Some(state) = answer else {
            return changed;
        };
        if std::mem::take(&mut self.drop_next) || changed {
            return true;
        }
        self.value = state;
        false
    }

    /// Whether the look [`Self::sample`] asked for has started; if not, an older one is still
    /// on its way and its answer does not count.
    pub fn asked(&mut self, started: bool) {
        self.drop_next = !started;
    }

    /// The window cannot be read.
    pub fn unknown(&mut self) {
        self.value = None;
    }

    /// The call is over.
    pub fn call_over(&mut self) {
        *self = Self::default();
    }

    /// What the window says: `Some(true)` = the camera is on in the meeting.
    pub fn value(&self) -> Option<bool> {
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Measured on 01-01-2027 in a Dutch new Teams desktop app, in the meeting window.
    #[test]
    fn measured_labels() {
        assert_eq!(camera_from_label("Camera uitschakelen"), Some(true));
        assert_eq!(camera_from_label("Camera inschakelen"), Some(false));
        // The microphone button next to it.
        assert_eq!(camera_from_label("Microfoon dempen"), None);
    }

    /// Synthetic: the English labels come from Microsoft's guide for Teams on the web, and no
    /// shortcut hint was there in the measurement.
    #[test]
    fn documented_labels() {
        for (label, state) in [
            ("Turn camera off", Some(true)),
            ("Turn camera on", Some(false)),
            ("Camera uitschakelen (Ctrl+Shift+O)", Some(true)),
            ("Turn camera off (Ctrl+Shift+O)", Some(true)),
            ("  CAMERA inschakelen (Ctrl+Shift+O) ", Some(false)),
        ] {
            assert_eq!(camera_from_label(label), state, "{label}");
        }
    }

    #[test]
    fn other_buttons_are_not_the_camera() {
        for no in [
            "",
            "Camera",
            "Turn camera",
            "Turn camera off for everyone",
            "Turn camera on for Example Person",
            "Camera uitschakelen voor iedereen",
            "Camera-opties openen",
            "Unmute mic",
            "Microfoon dempen",
            "Stop sharing",
        ] {
            assert_eq!(camera_from_label(no), None, "{no}");
        }
    }

    #[test]
    fn windows_that_contradict_say_nothing() {
        let seen = |labels: &[&str]| {
            let mut s = CameraSeen::default();
            for l in labels {
                s.add(l);
            }
            s.state()
        };
        assert_eq!(seen(&[]), None);
        assert_eq!(seen(&["Mute", "Turn camera off"]), Some(true));
        // Measured on 01-01-2027: the minimised meeting window and its small floating window
        // are there at the same time, each with its own camera and microphone button.
        let window = ["Microfoon dempen", "Camera uitschakelen"];
        assert_eq!(seen(&[window, window].concat()), Some(true));
        // The same with the camera off (not measured with two windows).
        assert_eq!(
            seen(&["Camera inschakelen", "Camera inschakelen"]),
            Some(false)
        );
        // A second meeting on hold, or one that you are about to join.
        assert_eq!(seen(&["Turn camera on", "Turn camera off"]), None);
    }

    /// Only the first is a label to report in the log.
    #[test]
    fn no_button_is_not_the_same_as_two_that_contradict() {
        let mut s = CameraSeen::default();
        s.add("Mute");
        assert!(!s.any());
        s.add("Turn camera on");
        assert!(s.any());
        s.add("Turn camera off");
        assert!(s.any());
        assert_eq!(s.state(), None);
    }

    #[test]
    fn keeps_the_answer_until_the_next() {
        let mut w = CameraWatch::default();
        assert!(!w.sample(Tri::Off, None));
        assert_eq!(w.value(), None);
        assert!(!w.sample(Tri::Off, Some(Some(true))));
        assert!(!w.sample(Tri::Off, None));
        assert_eq!(w.value(), Some(true));
        // A look without a recognised button.
        assert!(!w.sample(Tri::Off, Some(None)));
        assert_eq!(w.value(), None);
        w.sample(Tri::Off, Some(Some(true)));
        w.unknown();
        assert_eq!(w.value(), None);
    }

    /// Turning a normal camera on is seen as fast as before, not up to 15 seconds later.
    #[test]
    fn a_change_of_the_camera_signal_drops_the_old_answer() {
        let mut w = CameraWatch::default();
        w.sample(Tri::Off, Some(Some(false)));
        assert!(w.sample(Tri::On, None));
        assert_eq!(w.value(), None);
        // A look was still on its way: its answer is from before the change.
        w.asked(false);
        assert!(w.sample(Tri::On, Some(Some(false))));
        assert_eq!(w.value(), None);
        w.asked(true);
        assert!(!w.sample(Tri::On, Some(Some(true))));
        assert_eq!(w.value(), Some(true));
        // An answer that comes in with the change itself is old as well.
        assert!(w.sample(Tri::Off, Some(Some(true))));
        assert_eq!(w.value(), None);
        w.asked(true);
        assert!(!w.sample(Tri::Off, Some(Some(false))));
        assert_eq!(w.value(), Some(false));
        // A new call starts clean.
        w.call_over();
        assert_eq!(w.value(), None);
        assert!(!w.sample(Tri::On, None));
    }
}
