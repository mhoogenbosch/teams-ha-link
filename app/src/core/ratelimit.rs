//! Rate limits for inbound commands (all inbound MQTT is untrusted, SPEC section 7.3).
//!
//! Pure and clock-injected, so they are tested without real time passing.

use std::time::{Duration, Instant};

/// Token bucket: holds at most `burst` tokens and gains one every `every`.
#[derive(Clone, Debug)]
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

    /// Update requests from the companion (#94): bursts of up to 3, then one per 10
    /// minutes. A request can start a check against GitHub's API (60 requests an hour per
    /// address without a token), so this stays far below that.
    pub const fn update_requests() -> Self {
        Self::new(3, Duration::from_secs(10 * 60))
    }

    /// `rate_limited` answers on `update/result` (#94): one per 2 s, bursts of up to 5.
    /// Beyond that a request is dropped without an answer.
    pub const fn update_answers() -> Self {
        Self::new(5, Duration::from_secs(2))
    }

    /// Microphone commands: two per second.
    pub const fn mic_commands() -> Self {
        Self::new(2, Duration::from_millis(500))
    }

    /// Pre-limit in the connection task for `toast/rich` and `toast/send`, each on its own
    /// (#81): bursts of up to 10, then one per second. Twice as loose as
    /// [`TokenBucket::toasts`], so in normal use the engine decides (and answers
    /// `suppressed`); only a flood is cut off here, before any parsing.
    pub const fn pre_toasts() -> Self {
        Self::new(10, Duration::from_secs(1))
    }

    /// Pictures for the open popup (`popup/update`): two per second, bursts of up to 3. The
    /// companion sends about one per second. More are dropped without an answer.
    pub const fn popup_updates() -> Self {
        Self::new(3, Duration::from_millis(500))
    }

    /// Pre-limit in the connection task for `popup/update`: twice as loose as
    /// [`TokenBucket::popup_updates`].
    pub const fn pre_popup_updates() -> Self {
        Self::new(6, Duration::from_millis(250))
    }

    /// Pre-limit in the connection task for `popup/feedback`: bursts of up to 6, then one per
    /// second. A popup takes at most one per button.
    pub const fn pre_popup_feedback() -> Self {
        Self::new(6, Duration::from_secs(1))
    }

    /// Pre-limit in the connection task for `settings/set` (#81): bursts of up to 6, then one
    /// per 5 s. Twice as loose as [`TokenBucket::settings_requests`].
    pub const fn pre_settings() -> Self {
        Self::new(6, Duration::from_secs(5))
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

/// What the connection task does with one inbound message (see [`PreLimiter::admit`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    /// Hand it to the engine.
    Pass,
    /// Drop it without parsing. `dropped` counts this topic's drops on this connection;
    /// `log` says whether this one should be logged.
    Dropped { dropped: u64, log: bool },
}

/// Cheap per-topic pre-limit in the MQTT connection task (#81). Excess command messages are
/// dropped before they are copied, parsed or reach the engine, so a flood of large rich
/// toasts cannot keep the engine thread busy. Topics without a bucket always pass. The
/// engine's own limits stay in force behind it and decide in normal use.
#[derive(Debug)]
pub struct PreLimiter {
    topics: Vec<(String, TokenBucket, u64)>,
    log: LogThrottle,
}

impl PreLimiter {
    pub fn new(limits: Vec<(String, TokenBucket)>) -> Self {
        Self {
            topics: limits.into_iter().map(|(t, b)| (t, b, 0)).collect(),
            log: LogThrottle::inbound(),
        }
    }

    /// Takes a token for `topic`, if it has a bucket.
    pub fn admit(&mut self, topic: &str, now: Instant) -> Admit {
        let Some((_, bucket, dropped)) = self.topics.iter_mut().find(|(t, _, _)| t == topic) else {
            return Admit::Pass;
        };
        if bucket.try_take(now) {
            return Admit::Pass;
        }
        *dropped = dropped.saturating_add(1);
        Admit::Dropped {
            dropped: *dropped,
            log: self.log.note(now),
        }
    }

    /// Whether `topic` has a bucket.
    pub fn covers(&self, topic: &str) -> bool {
        self.topics.iter().any(|(t, _, _)| t == topic)
    }

    /// See [`LogThrottle::take_summary`].
    pub fn take_summary(&mut self, now: Instant) -> Option<u64> {
        self.log.take_summary(now)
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

    /// #81: the pre-limit must never be stricter than the engine's limit behind it, so in
    /// normal use the engine decides and answers.
    #[test]
    fn pre_limits_are_looser_than_the_engine_limits() {
        for (pre, engine) in [
            (TokenBucket::pre_toasts(), TokenBucket::toasts()),
            (
                TokenBucket::pre_settings(),
                TokenBucket::settings_requests(),
            ),
        ] {
            assert!(pre.burst >= 2 * engine.burst, "{pre:?} vs {engine:?}");
            assert!(pre.every * 2 <= engine.every, "{pre:?} vs {engine:?}");
        }
    }

    fn limiter() -> PreLimiter {
        PreLimiter::new(vec![
            ("p/toast/rich".into(), TokenBucket::pre_toasts()),
            ("p/settings/set".into(), TokenBucket::pre_settings()),
        ])
    }

    #[test]
    fn pre_limit_allows_a_burst_and_drops_the_excess() {
        let mut l = limiter();
        let t0 = Instant::now();
        for _ in 0..10 {
            assert_eq!(l.admit("p/toast/rich", t0), Admit::Pass);
        }
        assert_eq!(
            l.admit("p/toast/rich", t0),
            Admit::Dropped {
                dropped: 1,
                log: true
            }
        );
        assert_eq!(
            l.admit("p/toast/rich", t0),
            Admit::Dropped {
                dropped: 2,
                log: true
            }
        );
        assert_eq!(
            l.admit("p/toast/rich", t0),
            Admit::Dropped {
                dropped: 3,
                log: false
            }
        );
        // Each topic has its own bucket; topics without one always pass.
        for _ in 0..6 {
            assert_eq!(l.admit("p/settings/set", t0), Admit::Pass);
        }
        assert!(matches!(
            l.admit("p/settings/set", t0),
            Admit::Dropped { dropped: 1, .. }
        ));
        for _ in 0..1000 {
            assert_eq!(l.admit("p/stats/request", t0), Admit::Pass);
        }
        assert!(l.covers("p/toast/rich"));
        assert!(!l.covers("p/stats/request"));
    }

    #[test]
    fn pre_limit_refills_over_time() {
        let mut l = limiter();
        let t0 = Instant::now();
        while l.admit("p/toast/rich", t0) == Admit::Pass {}
        assert_ne!(l.admit("p/toast/rich", t0 + ms(999)), Admit::Pass);
        assert_eq!(l.admit("p/toast/rich", t0 + ms(1000)), Admit::Pass);
        assert_ne!(l.admit("p/toast/rich", t0 + ms(1500)), Admit::Pass);
        // A flood at 100 per second for 10 s gets through only one per second.
        let mut passed = 0;
        for i in 0..1000 {
            if l.admit("p/toast/rich", t0 + ms(2000 + i * 10)) == Admit::Pass {
                passed += 1;
            }
        }
        assert!((10..=11).contains(&passed), "{passed}");
        // A long pause refills up to the burst only.
        let later = t0 + Duration::from_secs(3600);
        for _ in 0..10 {
            assert_eq!(l.admit("p/toast/rich", later), Admit::Pass);
        }
        assert_ne!(l.admit("p/toast/rich", later), Admit::Pass);
    }

    #[test]
    fn pre_limit_summarises_unlogged_drops() {
        let mut l = limiter();
        let t0 = Instant::now();
        let logged = (0..110)
            .filter(|_| {
                matches!(
                    l.admit("p/toast/rich", t0),
                    Admit::Dropped { log: true, .. }
                )
            })
            .count();
        // 10 pass, 100 dropped: the 1st, 2nd, 4th, ..., 64th drop are logged.
        assert_eq!(logged, 7);
        assert_eq!(l.take_summary(t0 + Duration::from_secs(59)), None);
        assert_eq!(l.take_summary(t0 + Duration::from_secs(60)), Some(93));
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
