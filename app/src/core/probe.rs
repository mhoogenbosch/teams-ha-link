//! Bookkeeping for a slow probe that runs on its own worker thread (the UI Automation probe
//! of the Teams window). The engine never waits for it: it starts a request, keeps sampling,
//! and picks up the answer later. A request that takes longer than the timeout counts as
//! "unknown", and no new request is started until the stuck one returns.

use std::time::{Duration, Instant};

/// How long the UI Automation probe may take before its answer counts as unknown.
pub const UIA_TIMEOUT: Duration = Duration::from_secs(2);

/// What the engine sees when it looks at the probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeStatus<T> {
    /// Nothing requested.
    Idle,
    /// Requested, still within the timeout.
    Pending,
    /// Requested and not answered within the timeout: treat as unknown.
    TimedOut,
    /// An answer arrived.
    Done(T),
}

/// Shared between the engine (begin/poll) and the worker (finish).
#[derive(Debug)]
pub struct ProbeSlot<T> {
    timeout: Duration,
    busy_since: Option<Instant>,
    result: Option<T>,
}

impl<T> ProbeSlot<T> {
    pub const fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            busy_since: None,
            result: None,
        }
    }

    /// Marks a request as started. Returns `false` (start nothing) while one is still busy.
    pub fn begin(&mut self, now: Instant) -> bool {
        if self.busy_since.is_some() {
            return false;
        }
        self.busy_since = Some(now);
        true
    }

    /// Undoes [`ProbeSlot::begin`] when the request could not be handed to the worker.
    pub fn cancel(&mut self) {
        self.busy_since = None;
    }

    /// Called by the worker with its answer.
    pub fn finish(&mut self, result: T) {
        self.busy_since = None;
        self.result = Some(result);
    }

    pub fn poll(&mut self, now: Instant) -> ProbeStatus<T> {
        if let Some(r) = self.result.take() {
            return ProbeStatus::Done(r);
        }
        match self.busy_since {
            Some(t) if now.saturating_duration_since(t) >= self.timeout => ProbeStatus::TimedOut,
            Some(_) => ProbeStatus::Pending,
            None => ProbeStatus::Idle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_within_timeout() {
        let mut s = ProbeSlot::new(UIA_TIMEOUT);
        let t0 = Instant::now();
        assert_eq!(s.poll(t0), ProbeStatus::Idle);
        assert!(s.begin(t0));
        assert!(!s.begin(t0), "only one request at a time");
        assert_eq!(
            s.poll(t0 + Duration::from_millis(500)),
            ProbeStatus::Pending
        );
        s.finish(Some(true));
        assert_eq!(
            s.poll(t0 + Duration::from_secs(1)),
            ProbeStatus::Done(Some(true))
        );
        assert_eq!(s.poll(t0 + Duration::from_secs(1)), ProbeStatus::Idle);
    }

    #[test]
    fn stuck_probe_times_out_and_blocks_new_requests() {
        let mut s: ProbeSlot<Option<bool>> = ProbeSlot::new(UIA_TIMEOUT);
        let t0 = Instant::now();
        assert!(s.begin(t0));
        assert_eq!(s.poll(t0 + UIA_TIMEOUT), ProbeStatus::TimedOut);
        assert!(!s.begin(t0 + Duration::from_secs(10)));
        assert_eq!(s.poll(t0 + Duration::from_secs(10)), ProbeStatus::TimedOut);
        // When the worker finally returns, things continue normally.
        s.finish(None);
        assert_eq!(
            s.poll(t0 + Duration::from_secs(11)),
            ProbeStatus::Done(None)
        );
        assert!(s.begin(t0 + Duration::from_secs(11)));
    }

    #[test]
    fn cancel_frees_the_slot() {
        let mut s: ProbeSlot<()> = ProbeSlot::new(UIA_TIMEOUT);
        let t0 = Instant::now();
        assert!(s.begin(t0));
        s.cancel();
        assert_eq!(s.poll(t0), ProbeStatus::Idle);
        assert!(s.begin(t0));
    }
}
