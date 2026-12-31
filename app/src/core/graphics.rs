//! The window lost its graphics device (#131): Windows restarted the graphics driver (an
//! update, or a driver that hung), or the graphics memory ran out. egui-wgpu has no way back
//! from that and panics at the next frame, also while the window is hidden in the tray
//! (eframe paints it then too). Only the window is broken: the engine (Teams, MQTT) has its
//! own thread. So the window thread catches exactly that panic
//! ([`crate::core::panicguard::run_window`]) and builds the window again.
//!
//! This module holds what does not need Windows: whether the device is lost, which panics
//! belong to it, and how often the window may be built again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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

#[cfg(test)]
mod tests {
    use super::*;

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
