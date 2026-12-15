//! Exponential reconnect back-off: 1 s doubling to a 60 s cap, with jitter.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::Duration;

const BASE_MS: u64 = 1_000;
const CAP_MS: u64 = 60_000;

#[derive(Debug, Default)]
pub struct Backoff {
    attempt: u32,
}

/// A random number from the standard library's per-process random hasher keys; good enough
/// for jitter and avoids an extra dependency.
pub fn random_u64() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64),
    );
    h.finish()
}

impl Backoff {
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    /// Delay before the next attempt for a given random value. The delay is uniformly
    /// distributed over the upper half of the current window.
    pub fn next_with(&mut self, rnd: u64) -> Duration {
        let window = BASE_MS
            .saturating_mul(1u64 << self.attempt.min(16))
            .min(CAP_MS);
        self.attempt = self.attempt.saturating_add(1);
        let half = window / 2;
        Duration::from_millis(half + rnd % (half + 1))
    }

    pub fn next_delay(&mut self) -> Duration {
        self.next_with(random_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_and_caps() {
        let mut b = Backoff::default();
        let d0 = b.next_with(u64::MAX);
        assert!(d0 <= Duration::from_secs(1));
        assert!(d0 >= Duration::from_millis(500));
        let d1 = b.next_with(u64::MAX);
        assert!(d1 <= Duration::from_secs(2));
        for _ in 0..6 {
            b.next_with(0);
        }
        for _ in 0..40 {
            let d = b.next_with(random_u64());
            assert!(d <= Duration::from_secs(60));
            assert!(d >= Duration::from_secs(30));
        }
        b.reset();
        assert!(b.next_with(0) <= Duration::from_secs(1));
    }
}
