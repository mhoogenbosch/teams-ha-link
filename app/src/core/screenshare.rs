//! Screen sharing (#3): the `screen_sharing` binary sensor, and holding back the app's
//! toasts while you share your screen in Teams, so a doorbell snapshot does not show up in
//! a meeting. A best effort, not a guarantee: a share that just began can take up to about
//! 15 s to be seen, sharing from other apps is not seen, and an unknown state shows the
//! toast.
//!
//! **Where the signal comes from.** Windows has no public API that says "some app is
//! capturing the screen" (Windows Graphics Capture and Desktop Duplication tell only the
//! capturing app; the privacy `ConsentStore` has `graphicsCapture*` entries, but they hold
//! consent, and since build 26300 no usage times at all, #75). So the app reads what Teams
//! itself shows while you share: the **Stop sharing** button of the presenter toolbar
//! (Microsoft's support article "Present content in Microsoft Teams meetings"). The UI
//! Automation probe that already reads the mute button (`win/uia.rs`) also looks
//! for that button in the windows of the Teams process tree, during a call (Teams has an
//! open microphone, or the log says a call is on). Read-only: the app never sees the screen
//! image, only the label of a button.
//!
//! What it does not see: sharing from another app (Zoom, a browser, OBS, a screen
//! recorder), Teams in a browser, a projected or duplicated display (Win+P), and a Teams
//! window in a language other than English or Dutch (then the state is unknown).
//!
//! **Toasts.** While the screen is shared, toasts that Home Assistant sends (plain and
//! rich) are queued (setting `queue`, the default) or dropped (`drop`). A queued toast is
//! shown once sharing ends, but only while it is still current: a rich toast within its own
//! `timeout`, a plain toast within [`PLAIN_TTL`]. The queue holds at most [`QUEUE_MAX`]
//! toasts; a new one pushes the oldest out. A rich toast that is dropped, pushed out or
//! expires is answered `suppressed`, so Home Assistant never waits in vain. An unknown
//! sharing state does not hold toasts back (fail-open, see [`gate`]), except right after
//! sharing was seen in the same call: see [`Latch`].

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::presence::Presence;
use super::signals::Tri;

/// The entity key, also the setting that turns the detection on.
pub const SCREEN_SHARING: &str = "screen_sharing";

/// Toasts that can wait for the end of sharing at the same time.
pub const QUEUE_MAX: usize = 10;
/// How long a queued plain toast (it has no `timeout` of its own) stays current.
pub const PLAIN_TTL: Duration = Duration::from_secs(60);
/// How long a toast that arrives during a meeting waits for a fresh look at the Teams
/// window before it is shown: the UI Automation probe answers within 2 s, or counts as
/// slow ([`super::probe::UIA_TIMEOUT`]).
pub const CHECK_WAIT: Duration = Duration::from_secs(3);
/// Sharing that was seen counts as ended only after the Teams window said "not sharing"
/// for this long without a break, and in at least two looks in a row (see [`Latch`]).
/// One look that misses the button (a toolbar being redrawn, a label read wrong once)
/// thus never ends it, and neither does one look whose answer is reused between looks.
pub const OFF_CONFIRM: Duration = Duration::from_secs(5);
/// A queued rich toast with less time left than this is not shown any more, but answered
/// `suppressed` (the shortest `timeout` a rich toast may have).
pub const MIN_SHOWN: Duration = Duration::from_secs(super::richtoast::MIN_TIMEOUT_SECS);
/// How long after a rich toast appeared it can still be on the screen (Windows shows a
/// `duration="long"` toast for about 25 s, then it moves to the notification centre).
pub const RICH_ON_SCREEN: Duration = Duration::from_secs(25);
/// The same for a plain toast (`duration` short: about 7 s).
pub const PLAIN_ON_SCREEN: Duration = Duration::from_secs(7);

/// What happens to toasts from Home Assistant while the screen is shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharingToasts {
    /// Shown after sharing ends, while still current.
    #[default]
    Queue,
    /// Not shown at all; a rich toast is answered `suppressed` at once.
    Drop,
}

/// Labels of the button that ends your own screen share, lowercase, English and Dutch.
const STOP_LABELS: [&str; 6] = [
    "stop sharing",
    "stop presenting",
    "delen stoppen",
    "stoppen met delen",
    "presenteren stoppen",
    "stoppen met presenteren",
];

/// Whether a button label is Teams' "stop sharing" button: exactly one of the labels,
/// optionally followed by a shortcut hint in parentheses (as with the mute button), so
/// "Stop sharing system audio" or a chat message is not taken for it.
pub fn is_stop_sharing_label(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    STOP_LABELS.iter().any(|label| {
        n.strip_prefix(label)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(" (") || rest.starts_with('('))
    })
}

/// Which Teams windows one look could read (#125 review N12, N16).
#[derive(Debug)]
pub struct WindowReads<E> {
    /// Windows read to the end.
    pub read: u32,
    missed: bool,
    failed: Option<E>,
}

impl<E> Default for WindowReads<E> {
    fn default() -> Self {
        Self {
            read: 0,
            missed: false,
            failed: None,
        }
    }
}

impl<E> WindowReads<E> {
    /// Reads every window. One that cannot be read is skipped: the others still tell what
    /// they show. `still_there` is asked after a failure, see [`Self::miss`].
    pub fn of<W: Copy>(
        windows: impl IntoIterator<Item = W>,
        mut read: impl FnMut(W) -> Result<(), E>,
        still_there: impl Fn(W) -> bool,
    ) -> Self {
        let mut reads = Self::default();
        for window in windows {
            match read(window) {
                Ok(()) => reads.read += 1,
                Err(e) => reads.miss(still_there(window), e),
            }
        }
        reads
    }

    /// A window that could not be read. `still_there`: it is still visible after that. One
    /// that closed or hid meanwhile is no reason to call the look failed, but it can have been
    /// the presenter toolbar with the stop-sharing button, so it counts for
    /// [`Self::all_read`] all the same.
    pub fn miss(&mut self, still_there: bool, error: E) {
        self.missed = true;
        if still_there {
            self.failed = Some(error);
        }
    }

    /// Every window was read: only then a button that was not seen is not there.
    pub fn all_read(&self) -> bool {
        !self.missed
    }

    /// The error of a look that failed as a whole: no window could be read, and one that
    /// failed is still there.
    pub fn failure(self) -> Option<E> {
        self.failed.filter(|_| self.read == 0)
    }
}

/// What one look at the Teams windows says: `Some(true)` the stop-sharing button is there;
/// `Some(false)` it is not, while the meeting controls were found and understood (the
/// mute button's label was read, so the window is in a language we know) and every window
/// could be read (`all_read`: the button may be in the one that could not); `None` when
/// that cannot be said.
pub fn ui_sharing(
    stop_button_seen: bool,
    controls_understood: bool,
    all_read: bool,
) -> Option<bool> {
    if stop_button_seen {
        Some(true)
    } else if controls_understood && all_read {
        Some(false)
    } else {
        None
    }
}

/// Derives `screen_sharing` from Teams running, the meeting state, the presence and the
/// look at the Teams window (`ui`, see [`ui_sharing`]). Sharing needs a call: outside one
/// it is off, unknown while the meeting state is unknown.
pub fn derive(teams_running: Tri, in_meeting: Tri, presence: Presence, ui: Option<bool>) -> Tri {
    if teams_running == Tri::Off {
        return Tri::Off;
    }
    // Not a documented source: should a Teams log ever carry the presence `presenting`,
    // it is taken as sharing too.
    if ui == Some(true) || presence == Presence::Presenting {
        return Tri::On;
    }
    match in_meeting {
        Tri::Off => Tri::Off,
        Tri::On => ui.map_or(Tri::Unknown, Tri::from_bool),
        Tri::Unknown => Tri::Unknown,
    }
}

/// What to do with a toast now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Show,
    Hold,
    Drop,
}

/// The decision for a toast: shown unless the screen is known to be shared. **Fail-open**:
/// an unknown state shows it. Holding back on unknown would hold every toast whenever
/// Teams' window cannot be read (another language, a Teams update, a slow probe), also
/// when nobody shares; and outside a meeting the state is known to be off anyway.
pub fn gate(enabled: bool, sharing: Tri, mode: SharingToasts) -> Gate {
    match (enabled, sharing, mode) {
        (true, Tri::On, SharingToasts::Queue) => Gate::Hold,
        (true, Tri::On, SharingToasts::Drop) => Gate::Drop,
        _ => Gate::Show,
    }
}

/// Holds on to "sharing" within a call (#3 review K5). Once sharing was seen, the state
/// stays on until the Teams window has said "not sharing" for [`OFF_CONFIRM`] without a
/// break and in two looks in a row, or the call has been over for [`OFF_CONFIRM`] without
/// a break. An unknown reading in between (the window could not be read, the probe was
/// slow) keeps it on: in the middle of a share, unknown is most likely still sharing.
/// Before sharing was seen in a call, unknown stays unknown (fail-open). The result goes
/// to the sensor and to the toast decision alike; on is taken at once.
///
/// The end of the call is confirmed too (#107 point 7): the latch is fed the raw
/// `in_meeting` of every sample, not the debounced one, so one short "no call" blip would
/// otherwise end the share and release the held toasts while the share goes on. No look
/// is required for it: outside a call the window is not looked at.
///
/// A new call within [`OFF_CONFIRM`] after a call in which the screen was shared takes the
/// latch over (#112 point 2): the latch only sees "call" or "no call", so the start of a new
/// call looks the same as the end of such a blip. The state then stays on, and toasts stay
/// held, until the Teams window of the new call has said "not sharing" for [`OFF_CONFIRM`]
/// in two looks in a row (about 6 s with the 2 s look while an end waits), or, while the
/// window cannot be read, until the new call has been over for [`OFF_CONFIRM`]. Rare, and
/// on the safe side on purpose: a toast waits a few seconds longer, none shows during a
/// share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latch {
    latched: bool,
    /// Since when, and from which look, the window says "not sharing".
    off_since: Option<(Instant, u64)>,
    /// Since when there is no call, while sharing is latched.
    call_over_since: Option<Instant>,
}

impl Latch {
    /// The state for `reading` (from [`derive`]) with `in_meeting` at `now`; `look` counts
    /// the finished looks at the Teams window, so a reading from a new look can be told
    /// from the same answer read again.
    pub fn update(&mut self, reading: Tri, in_meeting: Tri, look: u64, now: Instant) -> Tri {
        if in_meeting != Tri::Off {
            self.call_over_since = None;
        }
        match reading {
            Tri::On => {
                self.latched = true;
                self.off_since = None;
                self.call_over_since = None;
                Tri::On
            }
            Tri::Off if !self.latched => Tri::Off,
            Tri::Off if in_meeting == Tri::Off => {
                // The call ended (or Teams stopped): no share can go on, once that holds
                // for `OFF_CONFIRM`. A blip back to a call (or to unknown) starts it over.
                let since = *self.call_over_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= OFF_CONFIRM {
                    self.reset();
                    Tri::Off
                } else {
                    Tri::On
                }
            }
            Tri::Off => {
                // Also the start of a new call right after a shared one: it inherits the
                // latch and ends it here (see the type's doc, #112 point 2).
                let (since, first) = *self.off_since.get_or_insert((now, look));
                if look != first && now.saturating_duration_since(since) >= OFF_CONFIRM {
                    self.reset();
                    Tri::Off
                } else {
                    Tri::On
                }
            }
            Tri::Unknown => {
                self.off_since = None;
                if self.latched { Tri::On } else { Tri::Unknown }
            }
        }
    }

    /// Sharing was seen and the window now says "not sharing", not yet confirmed: a fresh
    /// look is wanted.
    pub fn confirming(&self) -> bool {
        self.latched && self.off_since.is_some()
    }

    /// Forgets the share (detection turned off).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Toasts held back while the screen is shared, oldest first, each with the moment it is
/// no longer current.
#[derive(Debug)]
pub struct Held<T> {
    items: VecDeque<(T, Instant)>,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
        }
    }
}

impl<T> Held<T> {
    /// Queues `item` until `expires`. When the queue is full the oldest is pushed out and
    /// returned, so its sender can be told.
    pub fn push(&mut self, item: T, expires: Instant) -> Option<T> {
        let out = if self.items.len() >= QUEUE_MAX {
            self.items.pop_front().map(|(t, _)| t)
        } else {
            None
        };
        self.items.push_back((item, expires));
        out
    }

    /// Takes out the toasts that are no longer current.
    pub fn take_expired(&mut self, now: Instant) -> Vec<T> {
        let mut out = Vec::new();
        let mut keep = VecDeque::with_capacity(self.items.len());
        for (t, exp) in self.items.drain(..) {
            if now >= exp {
                out.push(t);
            } else {
                keep.push_back((t, exp));
            }
        }
        self.items = keep;
        out
    }

    /// Takes out every toast, oldest first, with its expiry.
    pub fn drain(&mut self) -> Vec<(T, Instant)> {
        self.items.drain(..).collect()
    }

    /// The oldest toast.
    pub fn front(&self) -> Option<&T> {
        self.items.front().map(|(t, _)| t)
    }

    /// Takes out the oldest toast with its expiry.
    pub fn pop_front(&mut self) -> Option<(T, Instant)> {
        self.items.pop_front()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter().map(|(t, _)| t)
    }
}

/// What the Sensors page shows for screen sharing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SharingState {
    /// The user turned the detection off.
    #[default]
    Off,
    /// The published value.
    Detected(Tri),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_sharing_labels() {
        for yes in [
            "Stop sharing",
            "Stop sharing (Ctrl+Shift+E)",
            "  stop presenting ",
            "Delen stoppen",
            "Stoppen met delen",
            "Presenteren stoppen",
        ] {
            assert!(is_stop_sharing_label(yes), "{yes}");
        }
        for no in [
            "Share",
            "Share (Ctrl+Shift+E)",
            "Delen",
            "Stop sharing system audio",
            "Stop sharing location with everyone",
            "Stop",
            "Mute",
            "Microfoon dempen",
            "Microfoon niet meer dempen",
            "",
            "Please stop sharing",
        ] {
            assert!(!is_stop_sharing_label(no), "{no}");
        }
    }

    #[test]
    fn what_one_look_says() {
        assert_eq!(ui_sharing(true, true, true), Some(true));
        assert_eq!(ui_sharing(true, false, true), Some(true));
        assert_eq!(ui_sharing(false, true, true), Some(false));
        assert_eq!(ui_sharing(false, false, true), None);
        // A window that could not be read may hold the button: never a certain "not sharing".
        assert_eq!(ui_sharing(false, true, false), None);
        assert_eq!(ui_sharing(true, true, false), Some(true));
    }

    #[test]
    fn a_window_that_cannot_be_read_is_skipped() {
        // Wherever it is in the list, the windows after it are read too.
        for bad in 0..3 {
            let mut read = Vec::new();
            let reads = WindowReads::of(
                0..3,
                |w| {
                    if w == bad {
                        return Err("busy");
                    }
                    read.push(w);
                    Ok(())
                },
                |_| true,
            );
            assert_eq!(read, (0..3).filter(|w| *w != bad).collect::<Vec<_>>());
            assert_eq!(reads.read, 2);
            assert!(!reads.all_read());
            assert_eq!(reads.failure(), None);
        }
        // None could be read: a failed look, unless they are all gone.
        for (gone, failure) in [(false, Some("busy")), (true, None)] {
            let reads = WindowReads::of([1, 2], |_| Err("busy"), |_| !gone);
            assert!(!reads.all_read());
            assert_eq!(reads.failure(), failure);
        }
        let none = WindowReads::of([0u8; 0], |_| Err("busy"), |_| true);
        assert!(none.all_read());
        assert_eq!(none.failure(), None);
    }

    #[test]
    fn a_window_that_hides_during_the_look_is_not_a_certain_no() {
        let all: WindowReads<&str> = WindowReads {
            read: 2,
            ..Default::default()
        };
        assert!(all.all_read());
        assert_eq!(all.failure(), None);
        // The presenter toolbar hid while it was read; the meeting window was fine.
        for still_there in [false, true] {
            let mut r = WindowReads {
                read: 1,
                ..Default::default()
            };
            r.miss(still_there, "gone");
            assert!(!r.all_read());
            assert_eq!(ui_sharing(false, true, r.all_read()), None);
            assert_eq!(ui_sharing(true, true, r.all_read()), Some(true));
            assert_eq!(r.failure(), None, "the other window was read");
        }
        // Nothing was read: a failed look only when the window is still there.
        let mut r = WindowReads::default();
        r.miss(false, "gone");
        assert!(!r.all_read());
        assert_eq!(r.failure(), None);
        let mut r = WindowReads::default();
        r.miss(true, "busy");
        r.miss(false, "gone");
        assert_eq!(r.failure(), Some("busy"));
    }

    #[test]
    fn derivation() {
        use Tri::{Off, On, Unknown};
        let p = Presence::Busy;
        // Teams not running: off whatever else.
        assert_eq!(derive(Off, On, Presence::Presenting, Some(true)), Off);
        // Outside a call: off; unknown meeting: unknown.
        assert_eq!(derive(On, Off, p, None), Off);
        assert_eq!(derive(On, Unknown, p, None), Unknown);
        assert_eq!(derive(Unknown, Unknown, p, None), Unknown);
        // In a call: what the window says, unknown when it says nothing.
        assert_eq!(derive(On, On, p, Some(true)), On);
        assert_eq!(derive(On, On, p, Some(false)), Off);
        assert_eq!(derive(On, On, p, None), Unknown);
        // The stop button or the presence `presenting` is enough.
        assert_eq!(derive(On, Unknown, p, Some(true)), On);
        assert_eq!(derive(On, On, Presence::Presenting, Some(false)), On);
        assert_eq!(derive(Unknown, Off, Presence::Presenting, None), On);
    }

    #[test]
    fn gate_is_fail_open() {
        use SharingToasts::{Drop, Queue};
        assert_eq!(gate(true, Tri::On, Queue), Gate::Hold);
        assert_eq!(gate(true, Tri::On, Drop), Gate::Drop);
        for mode in [Queue, Drop] {
            assert_eq!(gate(true, Tri::Off, mode), Gate::Show);
            assert_eq!(gate(true, Tri::Unknown, mode), Gate::Show, "fail-open");
            for s in [Tri::On, Tri::Off, Tri::Unknown] {
                assert_eq!(gate(false, s, mode), Gate::Show, "turned off");
            }
        }
    }

    /// #3 review K5a: once seen, sharing ends only after 5 s of "not sharing" without a
    /// break; one look that misses the button does not end it.
    #[test]
    fn the_latch_needs_a_confirmed_off() {
        use Tri::{Off, On, Unknown};
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut l = Latch::default();
        assert_eq!(l.update(Off, On, 1, t0), Off, "nothing seen yet");
        assert_eq!(l.update(On, On, 2, t0), On);
        assert_eq!(l.update(Off, On, 3, t0 + s(2)), On, "one off is not enough");
        assert_eq!(l.update(On, On, 4, t0 + s(4)), On);
        assert_eq!(l.update(Off, On, 5, t0 + s(6)), On);
        assert_eq!(l.update(Off, On, 6, t0 + s(10)), On, "4 s off");
        assert_eq!(l.update(Off, On, 7, t0 + s(11)), Off, "5 s off");
        assert_eq!(l.update(Off, On, 8, t0 + s(12)), Off);
        // One look, read again for a long time, is not two looks.
        assert_eq!(l.update(On, On, 30, t0 + s(13)), On);
        assert!(!l.confirming());
        assert_eq!(l.update(Off, On, 31, t0 + s(14)), On);
        assert!(l.confirming(), "a fresh look is wanted");
        assert_eq!(l.update(Off, On, 31, t0 + s(29)), On, "the same look");
        assert_eq!(l.update(Off, On, 32, t0 + s(30)), Off);
        assert!(!l.confirming());
        // The call ends: off once that held for 5 s (#107 point 7).
        assert_eq!(l.update(On, On, 9, t0 + s(20)), On);
        assert_eq!(l.update(Off, Off, 10, t0 + s(21)), On, "just ended");
        assert_eq!(l.update(Off, Off, 10, t0 + s(25)), On, "4 s");
        assert_eq!(l.update(Off, Off, 10, t0 + s(26)), Off, "5 s");
        assert_eq!(l.update(Unknown, Unknown, 11, t0 + s(27)), Unknown);
    }

    /// #107 point 7: a short "no call" blip of the raw `in_meeting` while sharing is
    /// latched does not end it; neither does a blip that comes back as unknown. A call
    /// that is really over ends it within `OFF_CONFIRM`, without any new look.
    #[test]
    fn a_blip_of_the_call_does_not_end_the_share() {
        use Tri::{Off, On, Unknown};
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut l = Latch::default();
        assert_eq!(l.update(On, On, 1, t0), On);
        // 4 s without a call, then the call is back (the window is not read yet).
        assert_eq!(l.update(Off, Off, 1, t0 + s(1)), On);
        assert_eq!(l.update(Off, Off, 1, t0 + s(5)), On);
        assert_eq!(l.update(Unknown, On, 1, t0 + s(6)), On, "back in the call");
        // A new blip starts its own 5 s, not counting the first one.
        assert_eq!(l.update(Off, Off, 1, t0 + s(7)), On);
        assert_eq!(l.update(Off, Off, 1, t0 + s(11)), On);
        assert_eq!(l.update(Unknown, Unknown, 1, t0 + s(12)), On, "unknown");
        assert_eq!(l.update(Off, Off, 1, t0 + s(13)), On);
        assert_eq!(l.update(Off, Off, 1, t0 + s(17)), On, "4 s");
        // Really over: off after 5 s, the same look all the while.
        assert_eq!(l.update(Off, Off, 1, t0 + s(18)), Off);
        assert!(!l.confirming());
        assert_eq!(l.update(Off, Off, 1, t0 + s(19)), Off);
    }

    /// #3 review K5b: unknown after sharing was seen in this call stays sharing, until a
    /// confirmed off or the end of the call; before that, unknown stays unknown.
    #[test]
    fn unknown_after_sharing_stays_sharing() {
        use Tri::{Off, On, Unknown};
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut l = Latch::default();
        assert_eq!(
            l.update(Unknown, On, 12, t0),
            Unknown,
            "fail-open before sharing"
        );
        assert_eq!(l.update(On, On, 13, t0 + s(1)), On);
        assert_eq!(l.update(Unknown, On, 14, t0 + s(2)), On);
        assert_eq!(
            l.update(Unknown, On, 15, t0 + s(600)),
            On,
            "for as long as it lasts"
        );
        // Off, unknown, off: the unknown breaks the off time.
        assert_eq!(l.update(Off, On, 16, t0 + s(601)), On);
        assert_eq!(l.update(Unknown, On, 17, t0 + s(604)), On);
        assert_eq!(l.update(Off, On, 18, t0 + s(605)), On);
        assert_eq!(l.update(Off, On, 19, t0 + s(609)), On);
        assert_eq!(l.update(Off, On, 20, t0 + s(610)), Off);
        assert_eq!(
            l.update(Unknown, On, 21, t0 + s(611)),
            Unknown,
            "released: fail-open"
        );
        l.update(On, On, 22, t0 + s(612));
        l.reset();
        assert_eq!(l.update(Unknown, On, 23, t0 + s(613)), Unknown);
    }

    #[test]
    fn the_queue_is_bounded_and_expires() {
        let t0 = Instant::now();
        let mut h = Held::default();
        for i in 0..QUEUE_MAX {
            assert_eq!(h.push(i, t0 + Duration::from_secs(10 + i as u64)), None);
        }
        assert_eq!(h.len(), QUEUE_MAX);
        // Full: the oldest goes out.
        assert_eq!(h.push(99, t0 + Duration::from_secs(100)), Some(0));
        assert_eq!(h.len(), QUEUE_MAX);
        assert_eq!(h.iter().next(), Some(&1));
        assert_eq!(h.front(), Some(&1));
        // Expiry: everything due at t0+12 s (items 1 and 2).
        assert_eq!(h.take_expired(t0 + Duration::from_secs(12)), vec![1, 2]);
        assert_eq!(h.len(), QUEUE_MAX - 2);
        assert_eq!(
            h.take_expired(t0 + Duration::from_secs(12)),
            Vec::<usize>::new()
        );
        let rest: Vec<usize> = h.drain().into_iter().map(|(t, _)| t).collect();
        assert_eq!(rest, vec![3, 4, 5, 6, 7, 8, 9, 99]);
        assert!(h.is_empty());
    }

    #[test]
    fn settings_values() {
        #[derive(Serialize, Deserialize)]
        struct W {
            m: SharingToasts,
        }
        assert_eq!(SharingToasts::default(), SharingToasts::Queue);
        assert_eq!(
            toml::to_string(&W {
                m: SharingToasts::Drop
            })
            .unwrap()
            .trim(),
            r#"m = "drop""#
        );
        let w: W = toml::from_str(r#"m = "queue""#).unwrap();
        assert_eq!(w.m, SharingToasts::Queue);
    }
}
