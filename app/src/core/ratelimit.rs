//! Rate limits for inbound commands (all inbound MQTT is untrusted, SPEC section 7.3).
//!
//! Pure and clock-injected, so they are tested without real time passing.

use std::time::{Duration, Instant};

/// Token bucket: holds at most `burst` tokens and gains one every `every`.
#[derive(Debug)]
pub struct TokenBucket {
    burst: u32,
    every: Duration,
    tokens: u32,
    last_refill: Option<Instant>,
}

impl TokenBucket {
    pub const fn new(burst: u32, every: Duration) -> Self {
        Self {
            burst,
            every,
            tokens: burst,
            last_refill: None,
        }
    }

    /// Toasts: one per 2 s, bursts of up to 5.
    pub const fn toasts() -> Self {
        Self::new(5, Duration::from_secs(2))
    }

    /// Answers on `toast/result` that no shown toast backs (`suppressed`, `duplicate`,
    /// `invalid`): one per 2 s, bursts of up to 5 (#71 review).
    pub const fn toast_answers() -> Self {
        Self::new(5, Duration::from_secs(2))
    }

    /// Statistics requests from the companion (#59): one per 10 s, bursts of up to 3.
    pub const fn stats_requests() -> Self {
        Self::new(3, Duration::from_secs(10))
    }

    /// Managed-settings changes from the companion (#59 part 3): one per 10 s, bursts of 3.
    pub const fn settings_requests() -> Self {
        Self::new(3, Duration::from_secs(10))
    }

    /// Microphone commands: two per second.
    pub const fn mic_commands() -> Self {
        Self::new(2, Duration::from_millis(500))
    }

    fn refill(&mut self, now: Instant) {
        let Some(last) = self.last_refill else {
            self.last_refill = Some(now);
            return;
        };
        if self.tokens >= self.burst {
            // A full bucket does not save up time.
            self.last_refill = Some(now);
            return;
        }
        let every_ms = self.every.as_millis().max(1);
        let gained = now.saturating_duration_since(last).as_millis() / every_ms;
        if gained == 0 {
            return;
        }
        let gained_u32 = u32::try_from(gained).unwrap_or(u32::MAX);
        self.tokens = self.tokens.saturating_add(gained_u32).min(self.burst);
        // Keep the remainder so the long-run rate is exact.
        let used = self.every.saturating_mul(gained_u32);
        self.last_refill = Some(last + used);
    }

    /// Takes a token if one is available.
    pub fn try_take(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }
}

/// Runs an action at most once per `min_interval`; requests in between are merged into a
/// single run when the interval has passed.
#[derive(Debug)]
pub struct Coalescer {
    min_interval: Duration,
    last_run: Option<Instant>,
    pending: bool,
}

impl Coalescer {
    pub const fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_run: None,
            pending: false,
        }
    }

    /// Full republish after Home Assistant comes online: at most once per 10 s.
    pub const fn republish() -> Self {
        Self::new(Duration::from_secs(10))
    }

    fn due(&self, now: Instant) -> bool {
        self.last_run
            .is_none_or(|t| now.saturating_duration_since(t) >= self.min_interval)
    }

    /// Asks for a run. Returns `true` when the caller should run now; otherwise one run is
    /// remembered for later (see [`Coalescer::poll`]).
    pub fn request(&mut self, now: Instant) -> bool {
        if self.due(now) {
            self.last_run = Some(now);
            self.pending = false;
            true
        } else {
            self.pending = true;
            false
        }
    }

    /// Call regularly: returns `true` when a remembered run is due now.
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.pending && self.due(now) {
            self.last_run = Some(now);
            self.pending = false;
            true
        } else {
            false
        }
    }

    /// Records a run that happened for another reason (e.g. a fresh connection).
    pub fn note_run(&mut self, now: Instant) {
        self.last_run = Some(now);
        self.pending = false;
    }
}

/// Keeps a flood of identical warnings from rotating the log files away: within each window
/// only the 1st, 2nd, 4th, 8th, ... occurrence is logged, and at the end of the window one
/// summary line reports how many were not logged.
#[derive(Debug)]
pub struct LogThrottle {
    window: Duration,
    window_start: Option<Instant>,
    count: u64,
    suppressed: u64,
}

impl LogThrottle {
    pub const fn new(window: Duration) -> Self {
        Self {
            window,
            window_start: None,
            count: 0,
            suppressed: 0,
        }
    }

    /// Ignored inbound MQTT messages: summary once a minute.
    pub const fn inbound() -> Self {
        Self::new(Duration::from_secs(60))
    }

    /// Records one occurrence. Returns `true` when this one should be logged.
    pub fn note(&mut self, now: Instant) -> bool {
        if self.window_start.is_none() {
            self.window_start = Some(now);
        }
        self.count = self.count.saturating_add(1);
        if self.count.is_power_of_two() {
            true
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
            false
        }
    }

    /// Call regularly. When the window has passed, starts a new one and returns how many
    /// occurrences were not logged in it (`None` when there were none).
    pub fn take_summary(&mut self, now: Instant) -> Option<u64> {
        let start = self.window_start?;
        if now.saturating_duration_since(start) < self.window {
            return None;
        }
        let suppressed = self.suppressed;
        self.window_start = None;
        self.count = 0;
        self.suppressed = 0;
        (suppressed > 0).then_some(suppressed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn toast_bucket_allows_burst_then_one_per_two_seconds() {
        let mut b = TokenBucket::toasts();
        let t0 = Instant::now();
        for _ in 0..5 {
            assert!(b.try_take(t0));
        }
        assert!(!b.try_take(t0));
        assert!(!b.try_take(t0 + ms(1999)));
        assert!(b.try_take(t0 + ms(2000)));
        assert!(!b.try_take(t0 + ms(2500)));
        assert!(b.try_take(t0 + ms(4000)));
        // A long pause refills only up to the burst size.
        let later = t0 + Duration::from_secs(3600);
        for _ in 0..5 {
            assert!(b.try_take(later));
        }
        assert!(!b.try_take(later));
    }

    #[test]
    fn mic_bucket_two_per_second() {
        let mut b = TokenBucket::mic_commands();
        let t0 = Instant::now();
        assert!(b.try_take(t0));
        assert!(b.try_take(t0));
        assert!(!b.try_take(t0 + ms(100)));
        assert!(b.try_take(t0 + ms(500)));
        assert!(!b.try_take(t0 + ms(600)));
        let mut allowed = 0;
        for i in 0..100 {
            if b.try_take(t0 + ms(1000 + i * 100)) {
                allowed += 1;
            }
        }
        // 10 s at 2/s, plus at most the burst.
        assert!((20..=22).contains(&allowed), "{allowed}");
    }

    #[test]
    fn log_throttle_logs_powers_of_two_and_summarises() {
        let mut l = LogThrottle::inbound();
        let t0 = Instant::now();
        let logged: Vec<u64> = (1..=1000u64).filter(|_| l.note(t0)).collect::<Vec<_>>();
        assert_eq!(logged.len(), 10); // 1, 2, 4, ..., 512
        assert_eq!(l.take_summary(t0 + Duration::from_secs(59)), None);
        assert_eq!(l.take_summary(t0 + Duration::from_secs(60)), Some(990));
        // A new window starts from scratch.
        let t1 = t0 + Duration::from_secs(61);
        assert!(l.note(t1));
        assert!(l.note(t1));
        assert_eq!(l.take_summary(t1 + Duration::from_secs(60)), None);
        assert_eq!(l.take_summary(t1 + Duration::from_secs(120)), None);
    }

    #[test]
    fn republish_is_coalesced() {
        let mut c = Coalescer::republish();
        let t0 = Instant::now();
        assert!(c.request(t0));
        assert!(!c.request(t0 + ms(100)));
        assert!(!c.request(t0 + ms(200)));
        assert!(!c.poll(t0 + ms(9_999)));
        assert!(c.poll(t0 + ms(10_000)));
        // Only one run for the three requests.
        assert!(!c.poll(t0 + ms(20_000)));
        // A run for another reason restarts the interval and clears a pending one.
        assert!(!c.request(t0 + ms(15_000)));
        c.note_run(t0 + ms(16_000));
        assert!(!c.poll(t0 + ms(30_000)));
        assert!(c.request(t0 + ms(30_000)));
    }
}
