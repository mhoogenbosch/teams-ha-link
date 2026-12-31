//! The app's panic hook, and the two places where a panic does not stop the app: checking a
//! received picture (a toast image or a camera popup), and drawing the window after its
//! graphics device was lost ([`run_window`], #131). A panic is a programmer error, so
//! the hook logs a crash note and ends the app with exit code 2 (Home Assistant marks it
//! offline through the Last Will, and the updater reads code 2 as a crash). A picture,
//! though, comes from outside; a bug in the PNG or JPEG decoder that one picture triggers
//! must cost that picture, not the app.
//!
//! The hook runs before the stack unwinds, on the thread that panicked, so a
//! `catch_unwind` alone never gets the chance: the hook would already have ended the app.
//! [`refuse_panics`] therefore marks its thread while it runs; the hook lets exactly one
//! panic in that window unwind back to it, and treats everything else as before. A second
//! panic before the first one is caught (a `Drop` that panics while unwinding, which Rust
//! would turn into an abort) ends the app with code 2 as well. The mark is reset however
//! [`refuse_panics`] ends, so code after it on the same thread stops the app again.
//!
//! [`run_window`] marks the window thread in the same way, but the hook lets a panic there
//! through only when the graphics device is lost and the panic comes from the graphics crates.

// With `panic = "abort"` no panic unwinds, so a picture would stop the app again.
#[cfg(panic = "abort")]
compile_error!(
    "core::panicguard needs panic = \"unwind\": a decoder panic must unwind to the picture check"
);

use std::cell::Cell;
use std::panic::UnwindSafe;

use super::graphics;

/// Exit code of a crash.
pub const CRASH_EXIT_CODE: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Every panic stops the app.
    Off,
    /// Inside [`refuse_panics`]: the next panic unwinds back to it.
    Armed,
    /// Inside [`run_window`]: a panic of the graphics crates unwinds back to it, but only
    /// while the graphics device is lost.
    Window,
    /// That panic is unwinding; another one now stops the app.
    Unwinding,
}

/// What the hook does with a panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// Log a crash note and end the app.
    Crash,
    /// Unwind to [`refuse_panics`].
    RefusePicture,
    /// Unwind to [`run_window`].
    GraphicsLost,
}

/// The rule of the hook, for a panic at `file` on a thread in `state`.
fn verdict(state: State, graphics_lost: bool, file: &str) -> Verdict {
    match state {
        State::Armed => Verdict::RefusePicture,
        State::Window if graphics_lost && graphics::is_graphics_source(file) => {
            Verdict::GraphicsLost
        }
        State::Off | State::Window | State::Unwinding => Verdict::Crash,
    }
}

thread_local! {
    static STATE: Cell<State> = const { Cell::new(State::Off) };
    /// What the hook calls after it let a panic of [`run_window`] through.
    static NUDGE: Cell<Option<fn()>> = const { Cell::new(None) };
}

/// Runs `f` with this thread in `state`, and catches the panic the hook lets through.
fn guarded<T>(state: State, f: impl FnOnce() -> T + UnwindSafe) -> Option<T> {
    /// Puts back the state from before, also when this frame unwinds.
    struct Restore(State);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = STATE.try_with(|s| s.set(self.0));
        }
    }
    let _restore = Restore(STATE.with(|s| s.replace(state)));
    std::panic::catch_unwind(f).ok()
}

/// Runs `check` and returns `None` when it panics, with this thread marked so the app's
/// hook lets that panic unwind back here instead of ending the app. Only for checking a
/// received picture; the caller logs the refusal, without picture data.
pub fn refuse_panics<T>(check: impl FnOnce() -> T + UnwindSafe) -> Option<T> {
    guarded(State::Armed, check)
}

/// Runs the window's event loop. `None` when it ended with a panic of the graphics crates
/// while the graphics device was lost ([`graphics::is_lost`]); the hook has logged that
/// panic. Any other panic in `run` ends the app, as everywhere.
///
/// The hook calls `nudge` on this thread when it lets the panic through: winit holds a panic
/// back until its next window message, which may be long in coming for a hidden window.
pub fn run_window<T>(nudge: fn(), run: impl FnOnce() -> T + UnwindSafe) -> Option<T> {
    NUDGE.set(Some(nudge));
    let result = guarded(State::Window, run);
    NUDGE.set(None);
    result
}

/// Decides about a panic at `file` on this thread, and marks a panic that may unwind.
fn judge(file: &str) -> Verdict {
    STATE
        .try_with(|s| {
            let v = verdict(s.get(), graphics::is_lost(), file);
            if v != Verdict::Crash {
                s.set(State::Unwinding);
            }
            v
        })
        .unwrap_or(Verdict::Crash)
}

/// Installs the app's panic hook: a panic while a picture is checked ([`refuse_panics`])
/// is logged as a warning and unwinds; a panic of the window over a lost graphics device
/// ([`run_window`]) is logged as an error and unwinds; any other panic logs a crash note and
/// exits with [`CRASH_EXIT_CODE`].
pub fn install_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let verdict = judge(info.location().map_or("", std::panic::Location::file));
        if verdict == Verdict::RefusePicture {
            // Only the code location: the message could carry values from the picture.
            tracing::warn!(location = %loc, "a picture check panicked; only that picture is refused");
            return;
        }
        // The payload is a programmer error message; no user data flows into panics.
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        if verdict == Verdict::GraphicsLost {
            tracing::error!(location = %loc, message = %msg, "the window stopped: its graphics device was lost (Windows probably restarted the graphics driver)");
            if let Ok(Some(nudge)) = NUDGE.try_with(Cell::get) {
                nudge();
            }
            return;
        }
        tracing::error!(location = %loc, message = %msg, "crash: the app stops (Home Assistant marks it offline via the Last Will)");
        std::process::exit(CRASH_EXIT_CODE);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the hook (the test process has the default one): a panic is caught, the
    /// state is back to off afterwards, also when nested.
    #[test]
    fn the_mark_is_reset_however_it_ends() {
        assert_eq!(refuse_panics(|| 7), Some(7));
        assert_eq!(STATE.with(Cell::get), State::Off);
        assert_eq!(
            refuse_panics(|| -> u8 { panic!("test: decoder bug") }),
            None
        );
        assert_eq!(STATE.with(Cell::get), State::Off);
        let outer = refuse_panics(|| {
            let inner = refuse_panics(|| -> u8 { panic!("test: inner") });
            (inner, STATE.with(Cell::get))
        });
        assert_eq!(outer, Some((None, State::Armed)));
        assert_eq!(STATE.with(Cell::get), State::Off);
    }

    /// Only a panic of the graphics crates, on the window thread, while the device is lost.
    #[test]
    fn the_window_survives_only_a_lost_graphics_device() {
        let egui_wgpu = r"egui-wgpu-0.38.1\src\renderer.rs";
        let own = r"app\src\win\gui.rs";
        assert_eq!(
            verdict(State::Window, true, egui_wgpu),
            Verdict::GraphicsLost
        );
        for (state, lost, file) in [
            // The same panic with a working device is a bug.
            (State::Window, false, egui_wgpu),
            // Our own code, also while the device is lost.
            (State::Window, true, own),
            (State::Window, true, ""),
            // Another thread, and a second panic while the first unwinds.
            (State::Off, true, egui_wgpu),
            (State::Unwinding, true, egui_wgpu),
            (State::Unwinding, true, own),
        ] {
            assert_eq!(
                verdict(state, lost, file),
                Verdict::Crash,
                "{state:?} {lost} {file}"
            );
        }
        // The picture check does not look at the device.
        for lost in [false, true] {
            assert_eq!(verdict(State::Armed, lost, own), Verdict::RefusePicture);
        }
    }
}
