//! The window lost its graphics device (#131): Windows restarted the graphics driver (an
//! update, or a driver that hung), or the graphics memory ran out. egui-wgpu has no way back
//! from that and panics at the next frame, also while the window is hidden in the tray
//! (eframe paints it then too). Only the window is broken: the engine (Teams, MQTT) has its
//! own thread. So the window thread catches exactly that panic
//! ([`crate::core::panicguard::run_window`]) and builds the window again.
//!
//! This module holds what does not need Windows: whether the device is lost, which panics
//! belong to it, how often the window may be built again and where, and which errors of the
//! graphics crates go to the app's log.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::popup::Rect;

/// The device of the window is lost and no new one exists yet.
static LOST: AtomicBool = AtomicBool::new(false);

/// wgpu reported the window's device as lost.
pub fn note_lost() {
    LOST.store(true, Ordering::SeqCst);
}

/// The window has a new device.
pub fn note_restored() {
    LOST.store(false, Ordering::SeqCst);
}

/// Whether the window's device is lost.
pub fn is_lost() -> bool {
    LOST.load(Ordering::SeqCst)
}

/// Whether the user's request to open the window has been carried out. A window that comes
/// back after a loss does not take the focus, except when the device was lost before the
/// window the user asked for could be drawn (#139), and then only for
/// [`OPEN_REQUEST_TIME`]: after that the user has gone on with something else.
#[derive(Debug, Default)]
pub struct OpenRequest {
    asked: Option<Instant>,
    drawn: bool,
}

/// So long a request for the window may still give it the focus. A normal rebuild takes about
/// [`REBUILD_WAIT`]; with failed attempts it can take more than half a minute.
pub const OPEN_REQUEST_TIME: Duration = Duration::from_secs(10);

impl OpenRequest {
    /// The user asked for the window (tray icon, or starting the app again).
    pub fn ask(&mut self, now: Instant) {
        *self = Self {
            asked: Some(now),
            drawn: false,
        };
    }

    /// The window is being drawn; if that fails, no next frame follows in this window.
    pub fn drawing(&mut self) {
        self.drawn = true;
    }

    /// A frame begins, so the one before did not fail.
    pub fn next_frame(&mut self) {
        if self.drawn {
            *self = Self::default();
        }
    }

    /// A new window replaces the lost one, whose last frame failed.
    pub fn new_window(&mut self) {
        self.drawn = false;
    }

    /// Whether the new window takes the focus.
    pub fn is_waiting(&self, now: Instant) -> bool {
        self.asked
            .is_some_and(|t| now.saturating_duration_since(t) < OPEN_REQUEST_TIME)
    }
}

/// Whether a panic at this source file comes from the graphics stack: egui-wgpu, the wgpu
/// crates or DX12's memory allocator. The crate folder decides (`egui-wgpu-0.38.1`), so the
/// place of the registry, which a release build maps to another name, does not matter.
pub fn is_graphics_source(file: &str) -> bool {
    file.split(['/', '\\']).any(|part| {
        ["egui-wgpu-", "wgpu-", "gpu-allocator-"]
            .iter()
            .any(|name| part.starts_with(name))
    })
}

/// So many losses within [`LOSS_PERIOD`] are recovered from; the next one stops the app.
pub const MAX_LOSSES: usize = 5;
/// See [`MAX_LOSSES`].
pub const LOSS_PERIOD: Duration = Duration::from_secs(10 * 60);
/// Pause before the window is built again: a restarting driver needs a moment.
pub const REBUILD_WAIT: Duration = Duration::from_secs(2);
/// Pauses after each failed attempt to build it. When they are used up the app stops.
pub const RETRY_WAITS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(10),
    Duration::from_secs(10),
];

/// What the window thread does after a loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Wait this long, then build the window again.
    Rebuild(Duration),
    /// The device was lost more than [`MAX_LOSSES`] times within [`LOSS_PERIOD`].
    TooManyLosses,
    /// The window could not be built again, also not after all [`RETRY_WAITS`].
    CannotRebuild,
}

/// Counts losses and failed attempts, so a broken driver cannot keep the app busy for ever.
/// Lives in memory only: the app never starts itself again, so there is no new process that
/// would have to know the count.
#[derive(Debug, Default)]
pub struct Recovery {
    losses: Vec<Instant>,
    failures: usize,
}

impl Recovery {
    /// A working window lost its device.
    pub fn lost(&mut self, now: Instant) -> Next {
        self.failures = 0;
        self.losses
            .retain(|t| now.saturating_duration_since(*t) < LOSS_PERIOD);
        if self.losses.len() >= MAX_LOSSES {
            return Next::TooManyLosses;
        }
        self.losses.push(now);
        Next::Rebuild(REBUILD_WAIT)
    }

    /// The window could not be built again.
    pub fn failed(&mut self) -> Next {
        let wait = RETRY_WAITS.get(self.failures);
        self.failures += 1;
        wait.map_or(Next::CannotRebuild, |w| Next::Rebuild(*w))
    }
}

/// Whether an error with this `log` target goes to the app's log: the window library and the
/// graphics crates under it. They name the failed call with its Windows error code, which is
/// the only trace of why a device was lost.
pub fn is_graphics_log(target: &str) -> bool {
    let krate = target.split("::").next().unwrap_or_default();
    ["eframe", "egui_wgpu", "wgpu_core", "wgpu_hal"].contains(&krate)
}

/// So many different errors are logged per [`ERROR_LOG_PERIOD`].
pub const ERROR_LOG_LINES: usize = 10;
/// See [`ERROR_LOG_LINES`].
pub const ERROR_LOG_PERIOD: Duration = Duration::from_secs(60);
/// The longest error text that is logged, in characters.
pub const ERROR_LOG_CHARS: usize = 300;

/// Keeps errors that return every frame from filling the log: each text once per period, and
/// no more than [`ERROR_LOG_LINES`] texts.
#[derive(Debug, Default)]
pub struct ErrorLog {
    since: Option<Instant>,
    seen: Vec<String>,
    skipped: usize,
}

impl ErrorLog {
    pub const fn new() -> Self {
        Self {
            since: None,
            seen: Vec::new(),
            skipped: 0,
        }
    }

    /// The text to log and how many errors were skipped in the period before, or `None` to
    /// skip this one.
    pub fn admit(&mut self, now: Instant, text: &str) -> Option<(String, usize)> {
        let text: String = text.chars().take(ERROR_LOG_CHARS).collect();
        let mut skipped = 0;
        if self
            .since
            .is_none_or(|s| now.saturating_duration_since(s) >= ERROR_LOG_PERIOD)
        {
            self.since = Some(now);
            self.seen.clear();
            skipped = std::mem::take(&mut self.skipped);
        }
        if self.seen.len() >= ERROR_LOG_LINES || self.seen.contains(&text) {
            self.skipped += 1;
            return None;
        }
        self.seen.push(text.clone());
        Some((text, skipped))
    }
}

/// So much of the title bar must be on a screen to call a window reachable, in pixels.
const GRIP: (i32, i32) = (100, 16);
/// The part of the window looked at for that: about the height of a title bar.
const TITLE_STRIP: i32 = 32;

/// The strip along the top of a window by which the user can move it.
pub fn title_strip(window: Rect) -> Rect {
    Rect {
        bottom: window.top + TITLE_STRIP,
        ..window
    }
}

/// Where a window that was at `old` goes: the same place, or the middle of the `primary` work
/// area when its title bar is no longer on a screen. `nearest` is the work area of the screen
/// that shows most of its [`title_strip`], `None` when no screen does.
pub fn window_place(old: Rect, nearest: Option<Rect>, primary: Rect) -> Rect {
    let strip = title_strip(old);
    let reachable = nearest.is_some_and(|a| {
        strip.right.min(a.right) - strip.left.max(a.left) >= GRIP.0
            && strip.bottom.min(a.bottom) - strip.top.max(a.top) >= GRIP.1
    });
    if reachable {
        return old;
    }
    let (w, h) = (
        old.width().min(primary.width()),
        old.height().min(primary.height()),
    );
    let left = primary.left + (primary.width() - w) / 2;
    let top = primary.top + (primary.height() - h) / 2;
    Rect {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_window_returns_to_its_place_while_that_is_on_a_screen() {
        let primary = rect(0, 0, 1920, 1040);
        // A second screen on the left, and one above.
        let left = rect(-2560, -200, 0, 1200);
        for (old, screen) in [
            (rect(100, 80, 820, 760), primary),
            (rect(-2000, 100, -1000, 900), left),
            // Snapped: the invisible border sticks out.
            (rect(-7, 0, 967, 1047), primary),
            // Mostly off the screen, with enough of the title bar left.
            (rect(1800, 900, 2520, 1580), primary),
        ] {
            assert_eq!(window_place(old, Some(screen), primary), old);
        }
    }

    #[test]
    fn a_window_out_of_reach_goes_to_the_middle_of_the_primary_screen() {
        let primary = rect(0, 0, 1920, 1040);
        let centred = rect(600, 180, 1320, 860);
        // The second screen is gone.
        assert_eq!(
            window_place(rect(-2000, 100, -1280, 780), None, primary),
            centred
        );
        // Only a corner, or only the part below the title bar, is on the screen.
        for old in [rect(1850, 500, 2570, 1180), rect(300, -40, 1020, 640)] {
            assert_eq!(window_place(old, Some(primary), primary), centred);
        }
        // Larger than the primary screen.
        assert_eq!(
            window_place(rect(-3000, 0, -500, 1400), None, primary),
            primary
        );
        // A work area that does not start at 0.
        assert_eq!(
            window_place(rect(5000, 0, 5720, 680), None, rect(0, 40, 1920, 1080)),
            rect(600, 220, 1320, 900)
        );
    }

    #[test]
    fn only_errors_of_the_window_and_graphics_crates_are_logged() {
        for t in [
            "wgpu_hal::auxil::dxgi::result",
            "wgpu_core::present",
            "egui_wgpu::winit",
            "eframe::native::run",
            "eframe",
        ] {
            assert!(is_graphics_log(t), "{t}");
        }
        for t in ["", "wgpu_hal_other", "rustls::client", "app::wgpu_hal"] {
            assert!(!is_graphics_log(t), "{t}");
        }
    }

    #[test]
    fn repeated_errors_do_not_fill_the_log() {
        let t0 = Instant::now();
        let mut log = ErrorLog::new();
        assert_eq!(log.admit(t0, "a"), Some(("a".into(), 0)));
        for _ in 0..1000 {
            assert_eq!(log.admit(t0, "a"), None);
        }
        // Texts that differ each time are limited too.
        let written = (0..1000)
            .filter(|n| log.admit(t0, &format!("error {n}")).is_some())
            .count();
        assert_eq!(written, ERROR_LOG_LINES - 1);
        let skipped = 1000 + 1000 - written;
        let next = t0 + ERROR_LOG_PERIOD;
        assert_eq!(log.admit(next, "a"), Some(("a".into(), skipped)));
        assert_eq!(log.admit(next, "b"), Some(("b".into(), 0)));
        // Long texts are cut, on a character.
        let long = "é".repeat(ERROR_LOG_CHARS + 5);
        let (text, _) = log.admit(next, &long).unwrap();
        assert_eq!(text.chars().count(), ERROR_LOG_CHARS);
    }

    #[test]
    fn a_new_window_takes_the_focus_only_for_a_request_that_was_not_drawn() {
        let t0 = Instant::now();
        // One frame of a window; the device is lost while it is drawn, or not.
        let frame = |r: &mut OpenRequest, asked: bool, lost: bool| {
            r.next_frame();
            if asked {
                r.ask(t0);
            }
            r.drawing();
            if lost {
                r.new_window();
            }
        };
        let mut r = OpenRequest::default();
        frame(&mut r, false, true);
        assert!(!r.is_waiting(t0), "nobody asked");
        // Drawing the frame of the request fails, and so does the first of the next window.
        frame(&mut r, true, true);
        assert!(r.is_waiting(t0));
        frame(&mut r, false, true);
        assert!(r.is_waiting(t0));
        // That one is drawn: a later loss leaves the focus alone.
        frame(&mut r, false, false);
        frame(&mut r, false, true);
        assert!(!r.is_waiting(t0));
        // A minimised window handles the request without drawing; the next frame then fails.
        r.next_frame();
        r.ask(t0);
        frame(&mut r, false, true);
        assert!(r.is_waiting(t0));
        // Rebuilding took several attempts: the user has gone on by now.
        let last = t0 + OPEN_REQUEST_TIME;
        assert!(r.is_waiting(last.checked_sub(Duration::from_millis(1)).unwrap()));
        assert!(!r.is_waiting(last));
        // Asking again counts from then.
        r.ask(last);
        assert!(r.is_waiting(last));
    }

    /// The update watch puts the previous version back when the new one ends before it
    /// confirmed its start. The app must not get there by giving up on the graphics driver:
    /// even with every window lost at once, the confirmation comes well before (#139).
    #[test]
    fn an_update_is_confirmed_before_the_app_gives_up() {
        use crate::core::update::START_CONFIRM_DELAY;
        let start = Instant::now();
        let mut r = Recovery::default();
        let mut at = start;
        while let Next::Rebuild(wait) = r.lost(at) {
            at += wait;
        }
        assert!(at - start >= START_CONFIRM_DELAY + Duration::from_secs(3));
        let mut r = Recovery::default();
        let mut waited = Duration::ZERO;
        let mut next = r.lost(start);
        while let Next::Rebuild(wait) = next {
            waited += wait;
            next = r.failed();
        }
        assert!(waited >= START_CONFIRM_DELAY + Duration::from_secs(3));
    }

    #[test]
    fn only_the_graphics_crates_count() {
        for file in [
            // As in the report of #131.
            r"egui-wgpu-0.38.1\src\renderer.rs",
            r"C:\Users\x\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\egui-wgpu-0.38.1\src\winit.rs",
            // As the release workflow maps it.
            r"/cargo-registry\index.crates.io-1949cf8c6b5b557f\wgpu-30.0.2\src\backend\wgpu_core.rs",
            "/root/.cargo/registry/src/x/wgpu-core-30.0.2/src/device/queue.rs",
            "/root/.cargo/registry/src/x/wgpu-hal-30.0.2/src/dx12/device.rs",
            "/root/.cargo/registry/src/x/gpu-allocator-0.28.0/src/d3d12/mod.rs",
        ] {
            assert!(is_graphics_source(file), "{file}");
        }
        for file in [
            "",
            r"app\src\win\gui.rs",
            "/build/app/src/core/graphics.rs",
            "/x/egui-0.38.1/src/context.rs",
            "/x/eframe-0.38.1/src/native/run.rs",
            "/x/my-wgpu-tool/src/main.rs",
        ] {
            assert!(!is_graphics_source(file), "{file}");
        }
    }

    #[test]
    fn losses_are_limited_per_period() {
        let start = Instant::now();
        let mut r = Recovery::default();
        for n in 0..MAX_LOSSES {
            let at = start + Duration::from_secs(n as u64);
            assert_eq!(r.lost(at), Next::Rebuild(REBUILD_WAIT), "loss {n}");
        }
        let last = start + LOSS_PERIOD.checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(r.lost(last), Next::TooManyLosses);
        // A refused loss does not make the period longer: one place is free once the oldest
        // loss is past it, and only one.
        assert_eq!(r.lost(start + LOSS_PERIOD), Next::Rebuild(REBUILD_WAIT));
        assert_eq!(r.lost(start + LOSS_PERIOD), Next::TooManyLosses);
    }

    #[test]
    fn a_driver_that_is_lost_for_ever_ends_within_a_bounded_time() {
        let mut now = Instant::now();
        let start = now;
        let mut r = Recovery::default();
        let mut rebuilds = 0;
        while let Next::Rebuild(wait) = r.lost(now) {
            rebuilds += 1;
            now += wait;
        }
        assert_eq!(rebuilds, MAX_LOSSES);
        assert!(now - start < Duration::from_secs(60));
    }

    #[test]
    fn failed_attempts_are_limited_and_start_over_after_a_new_loss() {
        let now = Instant::now();
        let mut r = Recovery::default();
        assert_eq!(r.lost(now), Next::Rebuild(REBUILD_WAIT));
        for w in RETRY_WAITS {
            assert_eq!(r.failed(), Next::Rebuild(w));
        }
        assert_eq!(r.failed(), Next::CannotRebuild);
        assert_eq!(r.failed(), Next::CannotRebuild);
        assert_eq!(r.lost(now), Next::Rebuild(REBUILD_WAIT));
        assert_eq!(r.failed(), Next::Rebuild(RETRY_WAITS[0]));
    }
}
