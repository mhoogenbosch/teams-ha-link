//! Debouncing of flapping inputs before they are published.

use std::time::{Duration, Instant};

/// Minimum time an input must be stable before it is published (SPEC: at least 2 s).
pub const DEBOUNCE: Duration = Duration::from_secs(2);

/// Holds the published (stable) value and a pending candidate.
#[derive(Clone, Debug)]
pub struct Debounced<T> {
    stable: T,
    pending: Option<(T, Instant)>,
    hold: Duration,
}

impl<T: Clone + PartialEq> Debounced<T> {
    pub fn new(initial: T, hold: Duration) -> Self {
        Self {
            stable: initial,
            pending: None,
            hold,
        }
    }

    /// The value that is currently published.
    pub fn get(&self) -> &T {
        &self.stable
    }

    /// Feeds a raw sample. Returns `true` when the stable value changed.
    pub fn update(&mut self, raw: T, now: Instant) -> bool {
        if raw == self.stable {
            self.pending = None;
            return false;
        }
        match &self.pending {
            Some((cand, since)) if *cand == raw => {
                if now.saturating_duration_since(*since) >= self.hold {
                    self.stable = raw;
                    self.pending = None;
                    return true;
                }
                false
            }
            _ => {
                self.pending = Some((raw, now));
                if self.hold.is_zero() {
                    if let Some((v, _)) = self.pending.take() {
                        self.stable = v;
                    }
                    return true;
                }
                false
            }
        }
    }

    /// Sets the stable value immediately (e.g. for values that come from the user's own
    /// command and must be confirmed without delay).
    pub fn force(&mut self, v: T) -> bool {
        self.pending = None;
        if self.stable == v {
            false
        } else {
            self.stable = v;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flapping_is_suppressed() {
        let t0 = Instant::now();
        let mut d = Debounced::new(false, DEBOUNCE);
        assert!(!d.update(true, t0));
        assert!(!d.update(false, t0 + Duration::from_millis(500)));
        assert!(!d.update(true, t0 + Duration::from_millis(1000)));
        assert!(!d.update(true, t0 + Duration::from_millis(2500)));
        assert!(!*d.get());
        assert!(d.update(true, t0 + Duration::from_millis(3000)));
        assert!(*d.get());
    }

    #[test]
    fn stable_change_after_hold() {
        let t0 = Instant::now();
        let mut d = Debounced::new(1, DEBOUNCE);
        assert!(!d.update(2, t0));
        assert!(d.update(2, t0 + DEBOUNCE));
        assert_eq!(*d.get(), 2);
        assert!(!d.update(2, t0 + DEBOUNCE * 3));
    }

    #[test]
    fn zero_hold_is_immediate() {
        let mut d = Debounced::new(1, Duration::ZERO);
        assert!(d.update(2, Instant::now()));
        assert_eq!(*d.get(), 2);
    }

    #[test]
    fn force_bypasses() {
        let mut d = Debounced::new(false, DEBOUNCE);
        d.update(true, Instant::now());
        assert!(d.force(true));
        assert!(!d.force(true));
    }
}
