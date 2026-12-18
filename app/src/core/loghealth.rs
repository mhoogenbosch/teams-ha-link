//! Teams log health (#7): can the app still read Teams' own log?
//!
//! Teams writes many lines a minute while it runs, every one starting with a header
//! (`<timestamp> 0x<thread> <LEVEL>`). On a test machine a log file of about 12 000 lines
//! covered one to two hours and held four to nineteen presence updates. The thresholds
//! below follow from that and leave a wide margin:
//!
//! * `not_found`: no Teams log folder, or no `MSTeams_*.log` file in it.
//! * `unknown_format`: the last [`FORMAT_WINDOW`] lines read all lack a header we
//!   recognise, or, while no line the parser understands (presence, call or mute) has been
//!   seen since Teams started, [`LINES_WITHOUT_EVENT`] lines with a header went by. Once one
//!   such line was seen, a quiet Teams (idle overnight, presence unchanged) never counts as
//!   an unknown format; only the header check applies. Both point to a Teams update that
//!   changed the log. The state is only reported after it held for
//!   [`UNKNOWN_FORMAT_HOLD`], so one long multi-line dump without headers does not flip it.
//! * `stale`: Teams runs, but no new line with a header was read for [`STALE_AFTER`]. Only
//!   judged while Teams runs: a closed Teams writes nothing, and that is not a fault. The
//!   wait starts again when Teams starts and after the PC resumes from sleep.
//! * `ok`: none of the above.
//!
//! The state names are part of the MQTT interface (the companion integration builds a repair
//! on them), so they never change.
//!
//! Nothing here holds line content: only counters and the timestamp of the last line with a
//! header. That timestamp is what `teams_log_last_valid` publishes; a raw line never leaves
//! the parser, because Teams logs contain company data.

use std::collections::VecDeque;
use std::time::Duration;

use jiff::Timestamp;

/// How many recent lines the header check looks at.
pub const FORMAT_WINDOW: usize = 200;
/// Lines with a header but none the parser understands, since Teams started and before any
/// line it did understand, before the format counts as unknown.
pub const LINES_WITHOUT_EVENT: u64 = 30_000;
/// How long the format must look unknown before `unknown_format` is reported.
pub const UNKNOWN_FORMAT_HOLD: Duration = Duration::from_secs(5 * 60);
/// How long a running Teams may write nothing we can read before the log counts as stale.
pub const STALE_AFTER: Duration = Duration::from_secs(60 * 60);

/// The published health states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogHealth {
    Ok,
    Stale,
    UnknownFormat,
    NotFound,
}

impl LogHealth {
    /// Every state, in the order of the discovery `options`.
    pub const ALL: [LogHealth; 4] = [
        LogHealth::Ok,
        LogHealth::Stale,
        LogHealth::UnknownFormat,
        LogHealth::NotFound,
    ];

    /// The MQTT payload. Stable: never rename.
    pub fn as_str(self) -> &'static str {
        match self {
            LogHealth::Ok => "ok",
            LogHealth::Stale => "stale",
            LogHealth::UnknownFormat => "unknown_format",
            LogHealth::NotFound => "not_found",
        }
    }
}

/// Counters fed with every complete, non-empty line read from the Teams log.
#[derive(Clone, Debug, Default)]
pub struct LineHealth {
    /// Whether each of the last [`FORMAT_WINDOW`] lines had a header.
    recent: VecDeque<bool>,
    recent_valid: usize,
    lines_since_event: u64,
    /// A line the parser understands was seen since Teams started (or since the app did).
    event_seen: bool,
    valid_lines: u64,
    last_valid: Option<Timestamp>,
}

impl LineHealth {
    /// Records one line: `timestamp` is its header's time (`None` without a valid header),
    /// `event` whether the parser understood it.
    pub fn record(&mut self, timestamp: Option<Timestamp>, event: bool) {
        let valid = timestamp.is_some();
        if self.recent.len() == FORMAT_WINDOW && self.recent.pop_front() == Some(true) {
            self.recent_valid -= 1;
        }
        self.recent.push_back(valid);
        if valid {
            self.recent_valid += 1;
            self.valid_lines = self.valid_lines.saturating_add(1);
            self.last_valid = timestamp;
            if event {
                self.lines_since_event = 0;
                self.event_seen = true;
            } else {
                self.lines_since_event = self.lines_since_event.saturating_add(1);
            }
        }
    }

    /// Teams (re)started: it must show a line the parser understands again.
    pub fn teams_started(&mut self) {
        self.event_seen = false;
        self.lines_since_event = 0;
    }

    /// The log no longer looks like the format this version understands.
    pub fn format_unknown(&self) -> bool {
        (self.recent.len() == FORMAT_WINDOW && self.recent_valid == 0)
            || (!self.event_seen && self.lines_since_event >= LINES_WITHOUT_EVENT)
    }

    /// Lines with a valid header read so far; grows whenever Teams writes.
    pub fn valid_lines(&self) -> u64 {
        self.valid_lines
    }

    /// The timestamp of the last line with a valid header.
    pub fn last_valid(&self) -> Option<Timestamp> {
        self.last_valid
    }
}

/// Decides the health. `unknown_for` is how long [`LineHealth::format_unknown`] has held
/// (`None` when it does not). `quiet_for` is how long no new valid line was read, counted
/// from the latest of: the last valid line read, Teams starting, the PC resuming. `None` when
/// Teams does not run (or that is unknown): freshness is then not judged.
pub fn assess(
    files_found: bool,
    unknown_for: Option<Duration>,
    quiet_for: Option<Duration>,
) -> LogHealth {
    if !files_found {
        LogHealth::NotFound
    } else if unknown_for.is_some_and(|u| u >= UNKNOWN_FORMAT_HOLD) {
        LogHealth::UnknownFormat
    } else if quiet_for.is_some_and(|q| q >= STALE_AFTER) {
        LogHealth::Stale
    } else {
        LogHealth::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TS: Option<Timestamp> = Some(Timestamp::UNIX_EPOCH);

    #[test]
    fn state_names_are_stable() {
        let names: Vec<&str> = LogHealth::ALL.iter().map(|h| h.as_str()).collect();
        assert_eq!(names, ["ok", "stale", "unknown_format", "not_found"]);
    }

    /// How long the format looked unknown, as the engine would pass it.
    fn held(h: &LineHealth) -> Option<Duration> {
        h.format_unknown().then_some(UNKNOWN_FORMAT_HOLD)
    }

    #[test]
    fn no_files_is_not_found() {
        assert_eq!(assess(false, None, None), LogHealth::NotFound);
        assert_eq!(
            assess(false, Some(UNKNOWN_FORMAT_HOLD), Some(STALE_AFTER)),
            LogHealth::NotFound
        );
    }

    #[test]
    fn lines_without_a_header_mean_an_unknown_format() {
        let mut h = LineHealth::default();
        for _ in 0..FORMAT_WINDOW - 1 {
            h.record(None, false);
        }
        // Not enough lines yet to judge.
        assert!(!h.format_unknown());
        h.record(None, false);
        assert!(h.format_unknown());
        assert_eq!(assess(true, held(&h), None), LogHealth::UnknownFormat);
        // One recognised line in the window is enough: a few odd lines are normal.
        h.record(TS, false);
        assert!(!h.format_unknown());
        assert_eq!(h.last_valid(), TS);
    }

    #[test]
    fn unknown_format_must_hold_for_a_while() {
        // A long multi-line dump: briefly no headers at all.
        let just_under = UNKNOWN_FORMAT_HOLD
            .checked_sub(Duration::from_secs(1))
            .unwrap();
        assert_eq!(assess(true, Some(just_under), None), LogHealth::Ok);
        assert_eq!(
            assess(true, Some(UNKNOWN_FORMAT_HOLD), None),
            LogHealth::UnknownFormat
        );
    }

    #[test]
    fn no_known_line_since_teams_started_means_an_unknown_format() {
        let mut h = LineHealth::default();
        for _ in 0..LINES_WITHOUT_EVENT - 1 {
            h.record(TS, false);
        }
        assert!(!h.format_unknown());
        h.record(TS, false);
        assert!(h.format_unknown());
        assert_eq!(assess(true, held(&h), None), LogHealth::UnknownFormat);
        h.record(TS, true);
        assert!(!h.format_unknown());
        assert_eq!(h.valid_lines(), LINES_WITHOUT_EVENT + 1);
    }

    #[test]
    fn a_long_idle_run_after_a_known_line_stays_ok() {
        let mut h = LineHealth::default();
        h.record(TS, true);
        // Idle overnight: many lines, presence unchanged, nothing the parser needs.
        for _ in 0..LINES_WITHOUT_EVENT * 3 {
            h.record(TS, false);
        }
        assert!(!h.format_unknown());
        // Teams restarts: it has to show a known line again.
        h.teams_started();
        for _ in 0..LINES_WITHOUT_EVENT {
            h.record(TS, false);
        }
        assert!(h.format_unknown());
    }

    #[test]
    fn stale_only_while_teams_runs() {
        let just_under = STALE_AFTER.checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(assess(true, None, Some(just_under)), LogHealth::Ok);
        assert_eq!(assess(true, None, Some(STALE_AFTER)), LogHealth::Stale);
        // Teams closed (or unknown): a quiet log is normal.
        assert_eq!(assess(true, None, None), LogHealth::Ok);
    }
}
