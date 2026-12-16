//! Bookkeeping for a slow probe that runs on its own worker thread (the UI Automation probe
//! of the Teams window). The engine never waits for it: it starts a request, keeps sampling,
//! and picks up the answer later. A request that takes longer than the timeout keeps the
//! previous answer for a while (so a slow probe does not make the value flap, #18), then
//! counts as "unknown". No new request is started until the stuck one returns. An answer
//! that belongs to a call that has ended is thrown away ([`ProbeSlot::discard`]).

use std::time::{Duration, Instant};

/// How long the UI Automation probe may take before its answer counts as unknown.
pub const UIA_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a timed-out probe may keep the previous answer before it counts as unknown.
pub const UIA_KEEP_ON_TIMEOUT: Duration = Duration::from_secs(30);

/// What the engine sees when it looks at the probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeStatus<T> {
    /// Nothing requested.
    Idle,
    /// Requested, still within the timeout.
    Pending,
    /// Requested and not answered within the timeout: keep the previous answer.
    TimedOut,
    /// Still not answered after [`ProbeSlot`]'s keep time: treat as unknown.
    Stuck,
    /// An answer arrived.
    Done(T),
}

/// Shared between the engine (begin/poll) and the worker (finish).
#[derive(Debug)]
pub struct ProbeSlot<T> {
    timeout: Duration,
    keep: Duration,
    busy_since: Option<Instant>,
    result: Option<T>,
    /// The request in flight was started before [`ProbeSlot::discard`]: drop its answer.
    stale_in_flight: bool,
}

impl<T> ProbeSlot<T> {
    /// `timeout`: when a request counts as slow; `keep`: how long a slow request may keep
    /// the previous answer.
    pub const fn new(timeout: Duration, keep: Duration) -> Self {
        Self {
            timeout,
            keep,
            busy_since: None,
            result: None,
            stale_in_flight: false,
        }
    }

    /// Forgets any answer, including the one of a request still in flight (the call it was
    /// for has ended).
    pub fn discard(&mut self) {
        self.result = None;
        self.stale_in_flight = self.busy_since.is_some();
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
        if std::mem::take(&mut self.stale_in_flight) {
            return;
        }
        self.result = Some(result);
    }

    pub fn poll(&mut self, now: Instant) -> ProbeStatus<T> {
        if let Some(r) = self.result.take() {
            return ProbeStatus::Done(r);
        }
        match self.busy_since {
            Some(t) if now.saturating_duration_since(t) >= self.keep => ProbeStatus::Stuck,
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
        let mut s = ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT);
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
        let mut s: ProbeSlot<Option<bool>> = ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT);
        let t0 = Instant::now();
        assert!(s.begin(t0));
        assert_eq!(s.poll(t0 + UIA_TIMEOUT), ProbeStatus::TimedOut);
        assert!(!s.begin(t0 + Duration::from_secs(10)));
        assert_eq!(s.poll(t0 + Duration::from_secs(10)), ProbeStatus::TimedOut);
        assert_eq!(s.poll(t0 + UIA_KEEP_ON_TIMEOUT), ProbeStatus::Stuck);
        // When the worker finally returns, things continue normally.
        s.finish(None);
        assert_eq!(
            s.poll(t0 + Duration::from_secs(31)),
            ProbeStatus::Done(None)
        );
        assert!(s.begin(t0 + Duration::from_secs(31)));
    }

    /// #18: an answer for a call that has ended never reaches the next call.
    #[test]
    fn discarded_answers_are_dropped() {
        let mut s = ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT);
        let t0 = Instant::now();
        // Answer already there when the call ends.
        assert!(s.begin(t0));
        s.finish(Some(true));
        s.discard();
        assert_eq!(s.poll(t0), ProbeStatus::Idle);
        // Answer still in flight when the call ends.
        assert!(s.begin(t0));
        s.discard();
        s.finish(Some(true));
        assert_eq!(s.poll(t0), ProbeStatus::Idle);
        // The next request is answered normally.
        assert!(s.begin(t0));
        s.finish(Some(false));
        assert_eq!(s.poll(t0), ProbeStatus::Done(Some(false)));
    }

    #[test]
    fn cancel_frees_the_slot() {
        let mut s: ProbeSlot<()> = ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT);
        let t0 = Instant::now();
        assert!(s.begin(t0));
        s.cancel();
        assert_eq!(s.poll(t0), ProbeStatus::Idle);
        assert!(s.begin(t0));
    }
}
