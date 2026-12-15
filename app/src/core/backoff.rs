//! Exponential reconnect back-off: 1 s doubling to a 60 s cap, with jitter, plus the
//! reconnect policy that decides when the back-off may start over.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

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

/// A connection must stay up this long before the back-off starts over. Resetting on every
/// CONNACK would turn a broker that accepts and then drops us into a reconnect storm.
pub const STABLE_AFTER: Duration = Duration::from_secs(45);
/// A drop this soon after a CONNACK counts as a "quick drop".
pub const QUICK_DROP: Duration = Duration::from_secs(10);
/// This many quick drops in a row means something makes the broker or the client close the
/// session right after connecting: typically another client with our client id (the broker
/// kicks the older session) or an oversized retained message on a subscribed topic.
pub const RAPID_DROPS: u32 = 3;
/// Minimum wait between attempts while connections keep dropping right after connecting.
pub const RAPID_DROPS_DELAY: Duration = Duration::from_secs(300);

/// What to do after a connection error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retry {
    pub delay: Duration,
    /// Repeated drops right after connecting (cause unknown; see [`RAPID_DROPS`]).
    pub rapid_drops: bool,
}

/// Reconnect state machine. Pure, so it is tested without a broker.
#[derive(Debug, Default)]
pub struct ReconnectPolicy {
    backoff: Backoff,
    connected_at: Option<Instant>,
    quick_drops: u32,
}

impl ReconnectPolicy {
    /// The broker accepted the connection at `now`.
    pub fn on_connack(&mut self, now: Instant) {
        self.connected_at = Some(now);
    }

    /// The connection failed or dropped at `now`; `rnd` is the jitter source.
    pub fn on_error(&mut self, now: Instant, rnd: u64) -> Retry {
        if let Some(since) = self.connected_at.take() {
            let up = now.saturating_duration_since(since);
            if up >= STABLE_AFTER {
                self.backoff.reset();
                self.quick_drops = 0;
            } else if up < QUICK_DROP {
                self.quick_drops = self.quick_drops.saturating_add(1);
            }
        }
        let mut delay = self.backoff.next_with(rnd);
        let rapid_drops = self.quick_drops >= RAPID_DROPS;
        if rapid_drops {
            delay = delay.max(RAPID_DROPS_DELAY + Duration::from_millis(rnd % 30_000));
        }
        Retry { delay, rapid_drops }
    }

    pub fn rapid_drops_suspected(&self) -> bool {
        self.quick_drops >= RAPID_DROPS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn connack_alone_does_not_reset_backoff() {
        let mut p = ReconnectPolicy::default();
        let t0 = Instant::now();
        // Grow the back-off with plain connection failures.
        for i in 0..6 {
            p.on_error(t0 + secs(i), u64::MAX);
        }
        // Accepted, but dropped again after 20 s (not stable, not quick).
        p.on_connack(t0 + secs(100));
        let r = p.on_error(t0 + secs(120), u64::MAX);
        assert!(
            r.delay >= secs(30),
            "back-off must keep growing: {:?}",
            r.delay
        );
        assert!(!r.rapid_drops);
    }

    #[test]
    fn stable_connection_resets_backoff() {
        let mut p = ReconnectPolicy::default();
        let t0 = Instant::now();
        for i in 0..6 {
            p.on_error(t0 + secs(i), u64::MAX);
        }
        p.on_connack(t0 + secs(100));
        let r = p.on_error(t0 + secs(100) + STABLE_AFTER, u64::MAX);
        assert!(r.delay <= secs(1), "{:?}", r.delay);
    }

    #[test]
    fn repeated_quick_drops_flag_rapid_drops_and_back_off_hard() {
        let mut p = ReconnectPolicy::default();
        let mut t = Instant::now();
        let mut last = None;
        for _ in 0..RAPID_DROPS {
            p.on_connack(t);
            t += secs(2);
            last = Some(p.on_error(t, 0));
            t += secs(1);
        }
        let r = last.unwrap();
        assert!(r.rapid_drops);
        assert!(r.delay >= RAPID_DROPS_DELAY);
        assert!(p.rapid_drops_suspected());
        // A stable connection clears the suspicion.
        p.on_connack(t);
        let r = p.on_error(t + STABLE_AFTER, 0);
        assert!(!r.rapid_drops);
        assert!(!p.rapid_drops_suspected());
    }

    #[test]
    fn failures_without_connack_are_not_quick_drops() {
        let mut p = ReconnectPolicy::default();
        let t0 = Instant::now();
        for i in 0..10 {
            assert!(!p.on_error(t0 + secs(i), 0).rapid_drops);
        }
    }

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
