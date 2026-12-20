//! Offline-proof meeting statistics (SPEC section 3a).
//!
//! * Time is measured with a monotonic clock by the caller and handed in as an elapsed
//!   [`Duration`]; the local wall-clock time is only used to decide which local *date* the
//!   time belongs to. Clock changes (DST, manual changes, time-zone changes) therefore never
//!   create or lose minutes.
//! * Every interval is split at local midnight, so a meeting spanning midnight lands on both
//!   days.
//! * A per-day history of 400 days is kept, plus lifetime counters that only go down on an
//!   explicit reset.
//! * The running meeting is checkpointed (the caller saves at least every 60 s), so a crash
//!   loses at most one minute.
//! * For the statistics backfill (#59), the same time is also kept per UTC hour for the last
//!   [`HOURLY_DAYS`] days. A meeting counts in the hour in which it reaches [`MIN_MEETING`].

use std::collections::BTreeMap;
use std::time::Duration;

use jiff::Timestamp;
use jiff::ToSpan;
use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};

/// Days of history kept in `stats.json`.
pub const HISTORY_DAYS: i64 = 400;
/// Days included in the `history` attribute.
pub const ATTRIBUTE_DAYS: i64 = 14;
/// A meeting shorter than this does not count as a meeting (its minutes do count).
pub const MIN_MEETING: Duration = Duration::from_secs(60);
/// An interval longer than this between two ticks is treated as a gap (sleep, hang) and not
/// credited to a running meeting.
pub const MAX_TICK: Duration = Duration::from_secs(120);
/// Up to this many minutes, `minutes_since_last_meeting` counts per minute (#8).
pub const SINCE_FINE_UNTIL: u64 = 60;
/// Beyond [`SINCE_FINE_UNTIL`], it is rounded down to this many minutes.
pub const SINCE_COARSE_STEP: u64 = 5;
/// How often the running meeting is checkpointed to disk.
pub const CHECKPOINT_EVERY: Duration = Duration::from_secs(60);
/// Days of hourly totals kept for the statistics backfill (#59).
pub const HOURLY_DAYS: i64 = 14;
/// Hours of hourly totals kept: [`HOURLY_DAYS`] whole days plus the hour in progress.
pub const HOURS_KEPT: i64 = HOURLY_DAYS * 24 + 1;
/// Milliseconds in an hour.
pub const MS_PER_HOUR: u64 = 3_600_000;

const FILE_VERSION: u32 = 1;
const MS_PER_DAY: u64 = 86_400_000;
/// The longest local day: 25 hours, when the clocks go back at the end of daylight saving
/// time. Loaded values are clamped to this, not to 24 hours (#20).
const MAX_DAY_MS: u64 = 25 * 3_600_000;

/// Totals for one local date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayStats {
    /// Milliseconds in meetings.
    pub ms: u64,
    /// Meetings (of at least [`MIN_MEETING`]) started on this date.
    pub meetings: u32,
}

/// The meeting that is going on right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// Local date the meeting started on.
    pub start_date: Date,
    /// Milliseconds so far (monotonic).
    pub ms: u64,
    /// Whether it has already been counted as a meeting.
    pub counted: bool,
    /// Wall-clock time the meeting was last seen running (checkpointed with it), so the end
    /// of a meeting cut short by a crash is still known (#8).
    #[serde(default, deserialize_with = "lenient_timestamp")]
    pub last_seen: Option<Timestamp>,
}

/// Persistent statistics (`stats.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    #[serde(default = "file_version")]
    pub version: u32,
    #[serde(default)]
    pub days: BTreeMap<Date, DayStats>,
    /// Lifetime milliseconds in meetings since the last reset.
    #[serde(default)]
    pub total_ms: u64,
    /// Lifetime number of meetings since the last reset.
    #[serde(default)]
    pub total_meetings: u64,
    /// Running meeting, checkpointed.
    #[serde(default)]
    pub running: Option<Running>,
    /// Wall-clock time the last counted meeting ended, for `minutes_since_last_meeting` (#8).
    /// Kept across restarts and statistics resets.
    #[serde(default, deserialize_with = "lenient_timestamp")]
    pub last_meeting_end: Option<Timestamp>,
    /// Meeting time and meetings per UTC hour, for the statistics backfill (#59). The key is
    /// the hour number: the Unix time of the hour's start divided by 3600. Only the last
    /// [`HOURS_KEPT`] hours are kept.
    #[serde(default)]
    pub hours: BTreeMap<i64, DayStats>,
    /// When the user last reset the statistics (#59), so Home Assistant can start a new
    /// series for the imported hours.
    #[serde(default, deserialize_with = "lenient_timestamp")]
    pub reset_at: Option<Timestamp>,
}

/// A timestamp from `stats.json`; a damaged or out-of-range value drops only this field
/// (`None`), never the totals in the same file.
fn lenient_timestamp<'de, D>(d: D) -> Result<Option<Timestamp>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).ok())
}

fn file_version() -> u32 {
    FILE_VERSION
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            days: BTreeMap::new(),
            total_ms: 0,
            total_meetings: 0,
            running: None,
            last_meeting_end: None,
            hours: BTreeMap::new(),
            reset_at: None,
        }
    }
}

/// The number of the UTC hour that holds `t` (Unix time divided by 3600, rounded down).
pub fn hour_of(t: Timestamp) -> i64 {
    t.as_second().div_euclid(3600)
}

/// The meeting timing sensors (#8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// Minutes in the current meeting; 0 when not in a meeting.
    pub current_meeting_minutes: u64,
    /// Minutes since the last counted meeting ended; 0 during a meeting; `None` before the
    /// first meeting ever seen (unknown).
    pub minutes_since_last_meeting: Option<u64>,
}

/// One entry of the `history` attribute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HistoryEntry {
    pub date: String,
    pub minutes: u64,
    pub meetings: u32,
}

/// The published numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub minutes_today: u64,
    pub meetings_today: u32,
    pub minutes_yesterday: u64,
    pub meetings_yesterday: u32,
    pub minutes_week: u64,
    pub meetings_week: u32,
    pub minutes_last_week: u64,
    pub meetings_last_week: u32,
    pub minutes_total: u64,
    pub meetings_total: u64,
    /// Oldest first, the last [`ATTRIBUTE_DAYS`] days including today.
    pub history: Vec<HistoryEntry>,
}

fn ms_to_minutes(ms: u64) -> u64 {
    ms / 60_000
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Monday of the ISO week containing `d`.
pub fn week_start(d: Date) -> Date {
    days_before(d, i64::from(d.weekday().to_monday_zero_offset()))
}

/// `d` minus `n` days, clamped to the supported calendar range.
fn days_before(d: Date, n: i64) -> Date {
    d.saturating_sub(n.days())
}

impl Stats {
    /// Parses `stats.json`. Invalid data is an error (the caller backs the file up and starts
    /// with defaults).
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        let mut st: Stats = serde_json::from_str(s)?;
        st.version = FILE_VERSION;
        st.sanitize();
        Ok(st)
    }

    /// Clamps values from a loaded (possibly edited or damaged) file to what is possible:
    /// at most the longest local day (25 h) of meeting time per day, at most one counted
    /// meeting per minute,
    /// and no more days of history than we keep.
    fn sanitize(&mut self) {
        let max_meetings_per_day =
            u32::try_from(MAX_DAY_MS / duration_ms(MIN_MEETING)).unwrap_or(u32::MAX);
        for d in self.days.values_mut() {
            d.ms = d.ms.min(MAX_DAY_MS);
            d.meetings = d.meetings.min(max_meetings_per_day);
        }
        let keep = usize::try_from(HISTORY_DAYS).unwrap_or(usize::MAX);
        while self.days.len() > keep {
            self.days.pop_first();
        }
        let max_meetings_per_hour =
            u32::try_from(MS_PER_HOUR / duration_ms(MIN_MEETING)).unwrap_or(u32::MAX);
        for h in self.hours.values_mut() {
            h.ms = h.ms.min(MS_PER_HOUR);
            h.meetings = h.meetings.min(max_meetings_per_hour);
        }
        let keep_hours = usize::try_from(HOURS_KEPT).unwrap_or(usize::MAX);
        while self.hours.len() > keep_hours {
            self.hours.pop_first();
        }
        if let Some(r) = self.running.as_mut() {
            r.ms = r.ms.min(MAX_DAY_MS);
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Called once after loading. A running meeting in the file means the app stopped
    /// (crash, power loss, quit) during a meeting. Its time up to the last checkpoint has
    /// already been credited, so it is simply closed.
    pub fn recover_after_load(&mut self) -> bool {
        let Some(r) = self.running.take() else {
            return false;
        };
        // It ended somewhere after its last checkpoint; that is the best known end.
        if r.counted
            && let Some(seen) = r.last_seen
        {
            self.last_meeting_end = Some(self.last_meeting_end.map_or(seen, |e| e.max(seen)));
        }
        true
    }

    /// The wall-clock time the running meeting was last seen, if any.
    pub fn last_seen(&self) -> Option<Timestamp> {
        self.running.as_ref().and_then(|r| r.last_seen)
    }

    /// Notes the wall-clock time while a meeting runs (#8). Saved with the next checkpoint.
    pub fn note_wall_time(&mut self, now: Timestamp) {
        if let Some(r) = self.running.as_mut() {
            r.last_seen = Some(now);
        }
    }

    /// Notes that the running meeting ends now. Only a counted meeting (at least
    /// [`MIN_MEETING`]) sets the end, so a brief blip does not restart a break (#8). Call it
    /// before [`Stats::set_in_meeting`] with `false`.
    pub fn record_meeting_end(&mut self, now: Timestamp) {
        if self.running.as_ref().is_some_and(|r| r.counted) {
            self.last_meeting_end = Some(now);
        }
    }

    /// The meeting timing sensors (#8) at wall-clock time `now`.
    ///
    /// A meeting only counts once it lasted [`MIN_MEETING`]: before that, the time since the
    /// last meeting keeps running, so a blip does not show 55 → 0 → 55. Beyond
    /// [`SINCE_FINE_UNTIL`] minutes, the time since the last meeting is rounded down to
    /// [`SINCE_COARSE_STEP`] minutes, so it changes (and is published) less often at night.
    pub fn timing(&self, now: Timestamp) -> Timing {
        let current = self.running.as_ref().map_or(0, |r| ms_to_minutes(r.ms));
        let since = if self.running.as_ref().is_some_and(|r| r.counted) {
            Some(0)
        } else {
            self.last_meeting_end.map(|end| {
                // A clock set back can put the end in the future: 0, never negative.
                let m = u64::try_from(now.duration_since(end).as_secs()).unwrap_or(0) / 60;
                if m > SINCE_FINE_UNTIL {
                    m - m % SINCE_COARSE_STEP
                } else {
                    m
                }
            })
        };
        Timing {
            current_meeting_minutes: current,
            minutes_since_last_meeting: since,
        }
    }

    /// True while a meeting is being timed.
    pub fn in_meeting(&self) -> bool {
        self.running.is_some()
    }

    /// Credits `elapsed` (monotonic) ending at local time `now` to the running meeting, if
    /// any. Returns `true` when a published number may have changed. The hourly totals are
    /// left alone; see [`Stats::advance_at`].
    pub fn advance(&mut self, elapsed: Duration, now: DateTime) -> bool {
        self.advance_inner(elapsed, now, None)
    }

    /// Like [`Stats::advance`], and also credits the time to the UTC hours ending at
    /// `utc_now`, for the statistics backfill (#59).
    pub fn advance_at(&mut self, elapsed: Duration, now: DateTime, utc_now: Timestamp) -> bool {
        self.advance_inner(elapsed, now, Some(utc_now))
    }

    fn advance_inner(
        &mut self,
        elapsed: Duration,
        now: DateTime,
        utc_now: Option<Timestamp>,
    ) -> bool {
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        if elapsed.is_zero() || elapsed > MAX_TICK {
            return false;
        }
        let ms = duration_ms(elapsed);
        running.ms = running.ms.saturating_add(ms);
        let mut newly_counted = None;
        if !running.counted && running.ms >= duration_ms(MIN_MEETING) {
            running.counted = true;
            newly_counted = Some(running.start_date);
        }
        // Split the interval [now - elapsed, now] over local dates, walking backwards from
        // `now`: first the part since today's midnight, then whole earlier days.
        let mut remaining = ms;
        let mut date = now.date();
        let t = now.time();
        let since_midnight = ((i64::from(t.hour()) * 60 + i64::from(t.minute())) * 60
            + i64::from(t.second()))
            * 1000
            + i64::from(t.millisecond());
        let mut available = u64::try_from(since_midnight).unwrap_or(0);
        loop {
            let part = remaining.min(available);
            if part > 0 {
                let entry = self.days.entry(date).or_default();
                entry.ms = entry.ms.saturating_add(part);
            }
            remaining -= part;
            if remaining == 0 {
                break;
            }
            let Ok(prev) = date.yesterday() else { break };
            date = prev;
            available = MS_PER_DAY;
        }
        self.total_ms = self.total_ms.saturating_add(ms);
        if let Some(d) = newly_counted {
            let e = self.days.entry(d).or_default();
            e.meetings = e.meetings.saturating_add(1);
            self.total_meetings = self.total_meetings.saturating_add(1);
        }
        if let Some(utc) = utc_now {
            self.credit_hours(ms, utc, newly_counted.is_some());
        }
        self.prune(now.date());
        true
    }

    /// Splits `ms` ending at `utc` over UTC hours, walking backwards like the days, and
    /// counts a newly counted meeting in the hour of `utc` (#59).
    fn credit_hours(&mut self, ms: u64, utc: Timestamp, newly_counted: bool) {
        let now_ms = utc.as_millisecond();
        let hour_ms = i64::try_from(MS_PER_HOUR).unwrap_or(i64::MAX);
        let mut hour = now_ms.div_euclid(hour_ms);
        let mut available = u64::try_from(now_ms.rem_euclid(hour_ms)).unwrap_or(0);
        let mut remaining = ms;
        // `ms` is at most MAX_TICK, so this touches two hours at most.
        loop {
            let part = remaining.min(available);
            if part > 0 {
                let entry = self.hours.entry(hour).or_default();
                entry.ms = entry.ms.saturating_add(part).min(MS_PER_HOUR);
            }
            remaining -= part;
            if remaining == 0 {
                break;
            }
            hour -= 1;
            available = MS_PER_HOUR;
        }
        let current = now_ms.div_euclid(hour_ms);
        if newly_counted {
            let e = self.hours.entry(current).or_default();
            e.meetings = e.meetings.saturating_add(1);
        }
        self.hours.retain(|h, _| *h > current - HOURS_KEPT);
    }

    /// Meeting time and meetings per UTC hour for the hours `from..to` (hour numbers, see
    /// [`hour_of`]) that have any, oldest first (#59).
    pub fn hours_between(&self, from: i64, to: i64) -> impl Iterator<Item = (i64, DayStats)> + '_ {
        self.hours
            .range(from..to.max(from))
            .map(|(h, s)| (*h, *s))
            .filter(|(_, s)| s.ms > 0 || s.meetings > 0)
    }

    /// Starts or ends a meeting. Returns `true` when something changed.
    pub fn set_in_meeting(&mut self, on: bool, now: DateTime) -> bool {
        match (on, self.running.is_some()) {
            (true, false) => {
                self.running = Some(Running {
                    start_date: now.date(),
                    ms: 0,
                    counted: false,
                    last_seen: None,
                });
                true
            }
            (false, true) => {
                self.running = None;
                true
            }
            _ => false,
        }
    }

    /// Clears everything. The only way totals ever go down. `now` is kept as the moment of
    /// the reset, for the statistics backfill (#59).
    pub fn reset(&mut self, now: Timestamp) {
        let running = self.running.as_ref().map(|r| Running {
            start_date: r.start_date,
            ms: 0,
            counted: false,
            last_seen: r.last_seen,
        });
        let last_meeting_end = self.last_meeting_end;
        *self = Stats::default();
        self.running = running;
        self.last_meeting_end = last_meeting_end;
        self.reset_at = Some(now);
    }

    fn prune(&mut self, today: Date) {
        let cutoff = days_before(today, HISTORY_DAYS);
        self.days.retain(|d, _| *d > cutoff);
    }

    fn sum(&self, from: Date, to: Date) -> (u64, u32) {
        self.days
            .range(from..=to)
            .fold((0u64, 0u32), |(ms, n), (_, d)| {
                (ms.saturating_add(d.ms), n.saturating_add(d.meetings))
            })
    }

    /// Computes the published numbers for local date `today`.
    pub fn summary(&self, today: Date) -> Summary {
        let day = |d: Date| self.days.get(&d).copied().unwrap_or_default();
        let t = day(today);
        let yesterday = today.yesterday().map(day).unwrap_or_default();
        let ws = week_start(today);
        let (week_ms, week_n) = self.sum(ws, today);
        let lws = days_before(ws, 7);
        let lwe = days_before(ws, 1);
        let (lw_ms, lw_n) = self.sum(lws, lwe);
        let history = (0..ATTRIBUTE_DAYS)
            .rev()
            .map(|back| days_before(today, back))
            .map(|d| {
                let s = day(d);
                HistoryEntry {
                    date: d.to_string(),
                    minutes: ms_to_minutes(s.ms),
                    meetings: s.meetings,
                }
            })
            .collect();
        Summary {
            minutes_today: ms_to_minutes(t.ms),
            meetings_today: t.meetings,
            minutes_yesterday: ms_to_minutes(yesterday.ms),
            meetings_yesterday: yesterday.meetings,
            minutes_week: ms_to_minutes(week_ms),
            meetings_week: week_n,
            minutes_last_week: ms_to_minutes(lw_ms),
            meetings_last_week: lw_n,
            minutes_total: ms_to_minutes(self.total_ms),
            meetings_total: self.total_meetings,
            history,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> DateTime {
        s.parse().unwrap()
    }
    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    /// #8: minutes in the current meeting and since the last one.
    #[test]
    fn meeting_timing() {
        let mut st = Stats::default();
        let t0 = ts("2030-01-07T09:00:00Z");
        // Before any meeting: 0 and unknown.
        assert_eq!(
            st.timing(t0),
            Timing {
                current_meeting_minutes: 0,
                minutes_since_last_meeting: None
            }
        );
        st.set_in_meeting(true, dt("2030-01-07T10:00"));
        st.advance(Duration::from_secs(90), dt("2030-01-07T10:01:30"));
        st.advance(Duration::from_secs(90), dt("2030-01-07T10:03"));
        assert_eq!(
            st.timing(t0),
            Timing {
                current_meeting_minutes: 3,
                minutes_since_last_meeting: Some(0)
            }
        );
        let end = ts("2030-01-07T09:03:00Z");
        st.record_meeting_end(end);
        st.set_in_meeting(false, dt("2030-01-07T10:03"));
        let later = ts("2030-01-07T09:20:30Z");
        assert_eq!(
            st.timing(later),
            Timing {
                current_meeting_minutes: 0,
                minutes_since_last_meeting: Some(17)
            }
        );
        // A clock set back: 0, never negative.
        assert_eq!(st.timing(t0).minutes_since_last_meeting, Some(0));

        // A blip under a minute does not restart the break.
        st.set_in_meeting(true, dt("2030-01-07T10:30"));
        st.advance(Duration::from_secs(20), dt("2030-01-07T10:30:20"));
        st.record_meeting_end(ts("2030-01-07T09:30:20Z"));
        st.set_in_meeting(false, dt("2030-01-07T10:30:20"));
        assert_eq!(st.last_meeting_end, Some(end));

        // Kept across a reload and a statistics reset.
        let mut back = Stats::from_json(&st.to_json().unwrap()).unwrap();
        assert_eq!(back.last_meeting_end, Some(end));
        back.reset(ts("2030-01-08T00:00:00Z"));
        assert_eq!(back.last_meeting_end, Some(end));
        assert_eq!(back.total_meetings, 0);
    }

    /// #8 review M2: a blip under a minute does not reset the time since the last meeting,
    /// and before the first meeting it stays unknown. N7: coarse beyond an hour.
    #[test]
    fn timing_ignores_blips_and_coarsens_after_an_hour() {
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-01-07T10:00"));
        st.advance(Duration::from_secs(30), dt("2030-01-07T10:00:30"));
        let now = ts("2030-01-07T09:00:30Z");
        assert_eq!(st.timing(now).minutes_since_last_meeting, None);
        st.set_in_meeting(false, dt("2030-01-07T10:00:30"));

        st.last_meeting_end = Some(ts("2030-01-07T08:05:00Z"));
        st.set_in_meeting(true, dt("2030-01-07T10:00"));
        st.advance(Duration::from_secs(30), dt("2030-01-07T10:00:30"));
        assert_eq!(st.timing(now).minutes_since_last_meeting, Some(55));
        st.advance(Duration::from_secs(30), dt("2030-01-07T10:01"));
        assert_eq!(st.timing(now).minutes_since_last_meeting, Some(0));
        st.set_in_meeting(false, dt("2030-01-07T10:01"));

        let end = ts("2030-01-07T08:00:00Z");
        st.last_meeting_end = Some(end);
        let at = |m: i64| st.timing(end + jiff::SignedDuration::from_mins(m));
        assert_eq!(at(59).minutes_since_last_meeting, Some(59));
        assert_eq!(at(60).minutes_since_last_meeting, Some(60));
        assert_eq!(at(61).minutes_since_last_meeting, Some(60));
        assert_eq!(at(64).minutes_since_last_meeting, Some(60));
        assert_eq!(at(65).minutes_since_last_meeting, Some(65));
        assert_eq!(at(127).minutes_since_last_meeting, Some(125));
    }

    /// #8 review N6: a damaged timestamp drops only that field.
    #[test]
    fn a_damaged_timestamp_keeps_the_totals() {
        let st = Stats::from_json(
            r#"{"version": 1, "total_ms": 120000, "total_meetings": 2,
                "last_meeting_end": "not a time",
                "running": {"start_date": "2030-01-07", "ms": 1, "counted": false, "last_seen": 99999999999999999}}"#,
        )
        .unwrap();
        assert_eq!(st.total_meetings, 2);
        assert_eq!(st.total_ms, 120_000);
        assert_eq!(st.last_meeting_end, None);
        assert_eq!(st.running.as_ref().unwrap().last_seen, None);
    }

    /// #8: a meeting cut short by a crash ended at its last checkpoint.
    #[test]
    fn crash_during_a_meeting_keeps_its_last_seen_time_as_the_end() {
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-01-07T10:00"));
        st.advance(Duration::from_secs(90), dt("2030-01-07T10:01:30"));
        let seen = ts("2030-01-07T09:01:30Z");
        st.note_wall_time(seen);
        let mut back = Stats::from_json(&st.to_json().unwrap()).unwrap();
        assert!(back.recover_after_load());
        assert_eq!(back.last_meeting_end, Some(seen));
        // An older file without the new fields still loads.
        let old = Stats::from_json(r#"{"version": 1, "running": {"start_date": "2030-01-07", "ms": 90000, "counted": true}}"#).unwrap();
        assert_eq!(old.last_meeting_end, None);
        assert_eq!(old.running.as_ref().unwrap().last_seen, None);
    }

    /// #20: a 25-hour day (end of daylight saving time) survives a reload.
    #[test]
    fn a_25_hour_day_survives_a_reload() {
        let mut st = Stats::default();
        st.days.insert(
            d("2030-10-27"),
            DayStats {
                ms: MAX_DAY_MS,
                meetings: 1,
            },
        );
        let back = Stats::from_json(&st.to_json().unwrap()).unwrap();
        assert_eq!(back.days[&d("2030-10-27")].ms, 25 * 3_600_000);
    }

    #[test]
    fn loaded_values_are_clamped_and_sums_saturate() {
        let json = r#"{
            "version": 1,
            "days": {
                "2030-01-07": {"ms": 18446744073709551615, "meetings": 4294967295},
                "2030-01-08": {"ms": 18446744073709551615, "meetings": 4294967295}
            },
            "total_ms": 18446744073709551615,
            "total_meetings": 18446744073709551615,
            "running": {"start_date": "2030-01-08", "ms": 18446744073709551615, "counted": false}
        }"#;
        let mut st = Stats::from_json(json).unwrap();
        assert_eq!(st.days[&d("2030-01-07")].ms, MAX_DAY_MS);
        assert_eq!(st.days[&d("2030-01-07")].meetings, 1500);
        assert_eq!(st.running.as_ref().unwrap().ms, MAX_DAY_MS);
        let s = st.summary(d("2030-01-08"));
        assert_eq!(s.minutes_week, 2 * 1500);
        assert_eq!(s.meetings_week, 2 * 1500);
        // Totals saturate instead of overflowing.
        st.advance(Duration::from_secs(60), dt("2030-01-08 12:00:00"));
        assert_eq!(st.total_ms, u64::MAX);
        assert_eq!(st.total_meetings, u64::MAX);
        // Too much history is trimmed to the newest days.
        let mut many = Stats::default();
        let start = d("2020-01-01");
        for i in 0..(HISTORY_DAYS + 50) {
            many.days.insert(
                start.saturating_add(i.days()),
                DayStats { ms: 1, meetings: 0 },
            );
        }
        let back = Stats::from_json(&many.to_json().unwrap()).unwrap();
        assert_eq!(back.days.len(), usize::try_from(HISTORY_DAYS).unwrap());
        assert!(!back.days.contains_key(&start));
    }

    /// Simulates a meeting from `start` lasting `secs`, ticking every 10 s.
    fn meeting(st: &mut Stats, start: DateTime, secs: i64) {
        st.set_in_meeting(true, start);
        let mut t = start;
        let mut left = secs;
        while left > 0 {
            let step = left.min(10);
            t += step.seconds();
            st.advance(Duration::from_secs(step as u64), t);
            left -= step;
        }
        st.set_in_meeting(false, t);
    }

    #[test]
    fn counts_minutes_and_meetings() {
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-02 10:00:00"), 30 * 60);
        meeting(&mut st, dt("2030-01-02 11:00:00"), 30); // too short to count
        let s = st.summary(d("2030-01-02"));
        assert_eq!(s.minutes_today, 30);
        assert_eq!(s.meetings_today, 1);
        assert_eq!(s.minutes_total, 30);
        assert_eq!(s.meetings_total, 1);
        assert_eq!(st.total_ms, 30 * 60_000 + 30_000);
    }

    #[test]
    fn midnight_split() {
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-02 23:50:00"), 20 * 60);
        let jan2 = st.days[&d("2030-01-02")];
        let jan3 = st.days[&d("2030-01-03")];
        assert_eq!(jan2.ms, 10 * 60_000);
        assert_eq!(jan3.ms, 10 * 60_000);
        // Counted on the start day.
        assert_eq!(jan2.meetings, 1);
        assert_eq!(jan3.meetings, 0);
        let s = st.summary(d("2030-01-03"));
        assert_eq!(s.minutes_today, 10);
        assert_eq!(s.minutes_yesterday, 10);
    }

    #[test]
    fn single_tick_across_midnight() {
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-01-02 23:59:00"));
        st.advance(Duration::from_secs(90), dt("2030-01-03 00:00:30"));
        assert_eq!(st.days[&d("2030-01-02")].ms, 60_000);
        assert_eq!(st.days[&d("2030-01-03")].ms, 30_000);
        assert_eq!(st.total_ms, 90_000);
    }

    #[test]
    fn week_rollover_after_sleep() {
        let mut st = Stats::default();
        // Thursday 2030-01-03 .. a meeting, then the PC sleeps until the next Tuesday.
        meeting(&mut st, dt("2030-01-03 09:00:00"), 60 * 60);
        // Long gap: one huge tick is not credited.
        st.set_in_meeting(true, dt("2030-01-03 10:00:00"));
        assert!(!st.advance(
            Duration::from_secs(5 * 24 * 3600),
            dt("2030-01-08 08:00:00")
        ));
        st.set_in_meeting(false, dt("2030-01-08 08:00:00"));
        let s = st.summary(d("2030-01-08")); // Tuesday of the next ISO week
        assert_eq!(s.minutes_today, 0);
        assert_eq!(s.minutes_week, 0);
        assert_eq!(s.minutes_last_week, 60);
        assert_eq!(s.meetings_last_week, 1);
        assert_eq!(s.minutes_total, 60);
    }

    #[test]
    fn dst_change_does_not_create_or_lose_minutes() {
        let mut st = Stats::default();
        // Autumn: clock goes back from 03:00 to 02:00 during a meeting.
        st.set_in_meeting(true, dt("2030-10-27 02:50:00"));
        for i in 1..=10 {
            st.advance(
                Duration::from_secs(60),
                dt("2030-10-27 02:50:00") + i.minutes(),
            );
        }
        // Wall clock jumps back an hour, but only 60 s elapsed on the monotonic clock.
        for i in 1..=10 {
            st.advance(
                Duration::from_secs(60),
                dt("2030-10-27 02:00:00") + i.minutes(),
            );
        }
        st.set_in_meeting(false, dt("2030-10-27 02:10:00"));
        assert_eq!(st.summary(d("2030-10-27")).minutes_today, 20);
        // Spring: clock jumps forward an hour.
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-03-31 01:55:00"));
        for i in 1..=5 {
            st.advance(
                Duration::from_secs(60),
                dt("2030-03-31 01:55:00") + i.minutes(),
            );
        }
        // The wall clock jumps from 02:00 to 03:00; the monotonic clock does not.
        for i in 1..=5 {
            st.advance(
                Duration::from_secs(60),
                dt("2030-03-31 03:00:00") + i.minutes(),
            );
        }
        st.set_in_meeting(false, dt("2030-03-31 03:05:00"));
        assert_eq!(st.summary(d("2030-03-31")).minutes_today, 10);
    }

    #[test]
    fn crash_recovery_from_checkpoint() {
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-01-02 10:00:00"));
        let mut t = dt("2030-01-02 10:00:00");
        for _ in 0..6 {
            t += 10.seconds();
            st.advance(Duration::from_secs(10), t);
        }
        // Checkpoint written here.
        let saved = st.to_json().unwrap();
        // More time passes, then the app crashes before the next checkpoint.
        st.advance(Duration::from_secs(50), t + 50.seconds());

        let mut loaded = Stats::from_json(&saved).unwrap();
        assert!(loaded.running.is_some());
        assert!(loaded.recover_after_load());
        assert!(loaded.running.is_none());
        let s = loaded.summary(d("2030-01-02"));
        assert_eq!(s.minutes_today, 1);
        assert_eq!(s.meetings_today, 1);
        assert_eq!(s.meetings_total, 1);
    }

    #[test]
    fn offline_days_show_up_in_yesterday_and_last_week() {
        // Counting does not depend on MQTT at all: meetings on days that HA never saw are
        // in the history and appear as yesterday / last week afterwards.
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-07 09:00:00"), 45 * 60); // Monday
        meeting(&mut st, dt("2030-01-11 14:00:00"), 15 * 60); // Friday
        let s = st.summary(d("2030-01-12"));
        assert_eq!(s.minutes_yesterday, 15);
        assert_eq!(s.minutes_week, 60);
        let s = st.summary(d("2030-01-14")); // next Monday
        assert_eq!(s.minutes_last_week, 60);
        assert_eq!(s.meetings_last_week, 2);
        assert_eq!(s.minutes_week, 0);
        assert_eq!(s.history.len(), 14);
        assert_eq!(s.history.last().unwrap().date, "2030-01-14");
        assert!(
            s.history
                .iter()
                .any(|h| h.date == "2030-01-07" && h.minutes == 45)
        );
    }

    #[test]
    fn history_is_pruned() {
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-02 10:00:00"), 120);
        meeting(&mut st, dt("2031-03-01 10:00:00"), 120);
        assert!(!st.days.contains_key(&d("2030-01-02")));
        // Lifetime counters are not pruned.
        assert_eq!(st.total_meetings, 2);
    }

    #[test]
    fn totals_never_decrease_except_reset() {
        let mut st = Stats::default();
        let mut last = 0;
        let mut t = dt("2030-01-02 23:00:00");
        st.set_in_meeting(true, t);
        for _ in 0..1000 {
            t += 7.seconds();
            st.advance(Duration::from_secs(7), t);
            let now = st.summary(t.date()).minutes_total;
            assert!(now >= last);
            last = now;
        }
        st.reset(Timestamp::UNIX_EPOCH);
        assert_eq!(st.summary(t.date()).minutes_total, 0);
        assert!(st.days.is_empty());
        // A meeting that is going on keeps being timed after the reset.
        assert!(st.in_meeting());
    }

    #[test]
    fn json_roundtrip_and_garbage() {
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-02 10:00:00"), 120);
        let j = st.to_json().unwrap();
        assert_eq!(Stats::from_json(&j).unwrap(), st);
        assert!(Stats::from_json("{not json").is_err());
        assert!(Stats::from_json(r#"{"days": 5}"#).is_err());
        assert_eq!(Stats::from_json("{}").unwrap(), Stats::default());
    }

    #[test]
    fn week_start_is_monday() {
        assert_eq!(week_start(d("2030-01-06")), d("2029-12-31")); // Sunday
        assert_eq!(week_start(d("2030-01-07")), d("2030-01-07")); // Monday
    }

    /// #59: the meeting time is split over UTC hours and a meeting counts in the hour in
    /// which it reaches a minute.
    #[test]
    fn hourly_totals_split_at_the_hour() {
        let mut st = Stats::default();
        let local = dt("2030-01-07T10:59:00");
        let utc = ts("2030-01-07T09:59:00Z");
        st.set_in_meeting(true, local);
        // 30 s before 10:00 UTC, then 90 s across the hour (one tick of 90 s).
        st.advance_at(
            Duration::from_secs(30),
            dt("2030-01-07T10:59:30"),
            ts("2030-01-07T09:59:30Z"),
        );
        st.advance_at(
            Duration::from_secs(90),
            dt("2030-01-07T11:01:00"),
            ts("2030-01-07T10:01:00Z"),
        );
        let h9 = hour_of(utc);
        let h10 = h9 + 1;
        assert_eq!(st.hours[&h9].ms, 60_000);
        assert_eq!(st.hours[&h10].ms, 60_000);
        // It reached a minute in the 10:00 hour.
        assert_eq!(st.hours[&h9].meetings, 0);
        assert_eq!(st.hours[&h10].meetings, 1);
        let listed: Vec<_> = st.hours_between(h9, h10 + 1).collect();
        assert_eq!(listed.len(), 2);
        assert_eq!(st.hours_between(h10, h10).count(), 0);
        assert_eq!(st.hours_between(h10, h9).count(), 0);
        // The daily totals are the same as without hours.
        assert_eq!(st.total_ms, 120_000);
        // Plain `advance` does not touch the hours.
        st.advance(Duration::from_secs(60), dt("2030-01-07T11:02:00"));
        assert_eq!(st.hours[&h10].ms, 60_000);
    }

    #[test]
    fn hourly_totals_are_pruned_clamped_and_survive_a_reload() {
        let mut st = Stats::default();
        st.set_in_meeting(true, dt("2030-01-01T09:00"));
        let mut utc = ts("2030-01-01T08:30:00Z");
        let mut local = dt("2030-01-01T09:00");
        // 20 days, a minute every hour.
        for _ in 0..(20 * 24) {
            utc += 1.hour();
            local += 1.hour();
            st.advance_at(Duration::from_secs(60), local, utc);
        }
        assert_eq!(st.hours.len(), usize::try_from(HOURS_KEPT).unwrap());
        assert!(st.hours.keys().all(|h| *h > hour_of(utc) - HOURS_KEPT));
        let back = Stats::from_json(&st.to_json().unwrap()).unwrap();
        assert_eq!(back.hours, st.hours);
        // A hand-edited file cannot hold more than an hour per hour or too many hours.
        let mut many = serde_json::Map::new();
        for h in 0..1000 {
            many.insert(
                h.to_string(),
                serde_json::json!({"ms": u64::MAX, "meetings": u32::MAX}),
            );
        }
        let j = serde_json::json!({ "hours": many }).to_string();
        let st = Stats::from_json(&j).unwrap();
        assert_eq!(st.hours.len(), usize::try_from(HOURS_KEPT).unwrap());
        assert!(
            st.hours
                .values()
                .all(|h| h.ms == MS_PER_HOUR && h.meetings == 60)
        );
        assert_eq!(st.hours.keys().next_back(), Some(&999));
        // Garbage in the hours is an error like garbage elsewhere (the file is backed up).
        assert!(Stats::from_json(r#"{"hours": {"x": {"ms": 1, "meetings": 0}}}"#).is_err());
        assert!(Stats::from_json(r#"{"hours": 5}"#).is_err());
        // A damaged reset time drops only that field.
        let st = Stats::from_json(r#"{"total_ms": 5, "reset_at": "yesterday"}"#).unwrap();
        assert_eq!((st.total_ms, st.reset_at), (5, None));
    }

    #[test]
    fn reset_clears_the_hours_and_remembers_when() {
        let mut st = Stats::default();
        meeting(&mut st, dt("2030-01-02 10:00:00"), 120);
        st.hours.insert(5, DayStats { ms: 1, meetings: 1 });
        let when = ts("2030-01-02T12:00:00Z");
        st.reset(when);
        assert!(st.hours.is_empty());
        assert_eq!(st.reset_at, Some(when));
        let back = Stats::from_json(&st.to_json().unwrap()).unwrap();
        assert_eq!(back.reset_at, Some(when));
    }
}
