//! Statistics backfill for the companion integration (#59, protocol 2 part 1).
//!
//! The app publishes its meeting time and meetings per UTC hour on the retained topic
//! `teamshalink/<device_id>/stats/hourly`, so Home Assistant can import them at the right
//! hour, also for days the PC was away from home. The companion can ask for a part again
//! on `teamshalink/<device_id>/stats/request` with `{"since": "<UTC hour>"}`.
//!
//! The payload:
//!
//! ```json
//! {"from": "2030-01-01T09:00:00Z", "to": "2030-01-15T09:00:00Z",
//!  "hours": [{"start": "2030-01-07T09:00:00Z", "minutes": 35, "meetings": 1}],
//!  "reset_at": "2030-01-02T12:00:00Z"}
//! ```
//!
//! * `from` (inclusive) and `to` (exclusive) are whole UTC hours. `to` is the start of the
//!   hour in progress: only finished hours are sent, so every hour in the message is final.
//! * `hours` lists only hours with meeting time or a meeting, oldest first. An hour in
//!   `from..to` that is not listed had none.
//! * `minutes` is rounded to the nearest minute, so the hours of a day add up to about the
//!   day's total instead of always a little less.
//! * `reset_at` is only there after the user reset the statistics.
//! * The whole window ([`HOURLY_DAYS`] days) always fits in one message of at most
//!   [`MAX_HOURLY_PAYLOAD`] bytes, so there are no chunks: a retained topic keeps only the
//!   last message, and chunks would overwrite each other.

use jiff::Timestamp;
use serde_json::json;

use super::stats::{HOURLY_DAYS, MS_PER_HOUR, Stats};

/// Upper bound of a `stats/hourly` payload (SPEC/#59: at most 32 KiB).
pub const MAX_HOURLY_PAYLOAD: usize = 32 * 1024;
/// Hours in the published window.
pub const WINDOW_HOURS: i64 = HOURLY_DAYS * 24;

/// The start of hour number `hour` (see [`super::stats::hour_of`]) as a timestamp.
pub fn hour_start(hour: i64) -> Option<Timestamp> {
    Timestamp::from_second(hour.checked_mul(3600)?).ok()
}

/// The window `[from, to)` to publish at hour `now_hour`: the last [`WINDOW_HOURS`] finished
/// hours, or from `since` on when the companion asked for less. A `since` before the window
/// is clamped to it; one after it gives an empty window.
pub fn window(now_hour: i64, since: Option<i64>) -> (i64, i64) {
    let to = now_hour;
    let oldest = to - WINDOW_HOURS;
    let from = since.map_or(oldest, |s| s.clamp(oldest, to));
    (from, to)
}

fn minutes(ms: u64) -> u64 {
    (ms.min(MS_PER_HOUR) + 30_000) / 60_000
}

/// The `stats/hourly` payload for the hours `from..to`.
pub fn hourly_payload(stats: &Stats, from: i64, to: i64) -> String {
    let ts = |h: i64| hour_start(h).map(|t| t.to_string());
    let hours: Vec<_> = stats
        .hours_between(from, to)
        .filter_map(|(h, s)| {
            Some(json!({
                "start": ts(h)?,
                "minutes": minutes(s.ms),
                "meetings": s.meetings,
            }))
        })
        .collect();
    let mut v = json!({
        "from": ts(from),
        "to": ts(to),
        "hours": hours,
    });
    if let Some(r) = stats.reset_at {
        v["reset_at"] = json!(r.to_string());
    }
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::super::stats::{DayStats, hour_of};
    use super::*;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn window_is_the_last_finished_hours() {
        let now = hour_of(ts("2030-01-15T09:30:00Z"));
        let (from, to) = window(now, None);
        assert_eq!(hour_start(to).unwrap(), ts("2030-01-15T09:00:00Z"));
        assert_eq!(hour_start(from).unwrap(), ts("2030-01-01T09:00:00Z"));
        // A request narrows the window, but never widens it or reaches into the future.
        assert_eq!(window(now, Some(now - 3)), (now - 3, now));
        assert_eq!(window(now, Some(0)), (from, to));
        assert_eq!(window(now, Some(now + 50)), (now, now));
        assert_eq!(window(now, Some(i64::MIN)), (from, to));
    }

    #[test]
    fn payload_layout() {
        let mut st = Stats::default();
        let h = hour_of(ts("2030-01-07T09:00:00Z"));
        st.hours.insert(
            h,
            DayStats {
                ms: 35 * 60_000 + 29_999,
                meetings: 1,
            },
        );
        st.hours.insert(
            h + 1,
            DayStats {
                ms: 59 * 60_000 + 30_000,
                meetings: 0,
            },
        );
        // Empty hours and hours outside the window are not listed.
        st.hours.insert(h + 2, DayStats::default());
        st.hours.insert(h + 9, DayStats { ms: 1, meetings: 1 });
        let v: serde_json::Value =
            serde_json::from_str(&hourly_payload(&st, h - 5, h + 5)).unwrap();
        assert_eq!(v["from"], "2030-01-07T04:00:00Z");
        assert_eq!(v["to"], "2030-01-07T14:00:00Z");
        assert_eq!(
            v["hours"],
            json!([
                {"start": "2030-01-07T09:00:00Z", "minutes": 35, "meetings": 1},
                {"start": "2030-01-07T10:00:00Z", "minutes": 60, "meetings": 0},
            ])
        );
        assert!(v.get("reset_at").is_none());
        assert_eq!(v.as_object().unwrap().len(), 3);
        st.reset_at = Some(ts("2030-01-02T12:00:00Z"));
        let v: serde_json::Value = serde_json::from_str(&hourly_payload(&st, h, h)).unwrap();
        assert_eq!(v["reset_at"], "2030-01-02T12:00:00Z");
        assert_eq!(v["hours"], json!([]));
    }

    /// Every hour of the window full, with the largest numbers possible: still one message
    /// within the limit.
    #[test]
    fn the_fullest_window_fits_in_one_message() {
        let mut st = Stats::default();
        let now = hour_of(ts("2099-12-31T23:30:00Z"));
        let (from, to) = window(now, None);
        for h in from..to {
            st.hours.insert(
                h,
                DayStats {
                    ms: MS_PER_HOUR,
                    meetings: 60,
                },
            );
        }
        st.reset_at = Some(ts("2099-12-31T23:59:59.999999999Z"));
        let p = hourly_payload(&st, from, to);
        let v: serde_json::Value = serde_json::from_str(&p).unwrap();
        assert_eq!(v["hours"].as_array().unwrap().len(), 336);
        assert!(p.len() <= MAX_HOURLY_PAYLOAD, "{} bytes", p.len());
    }
}
