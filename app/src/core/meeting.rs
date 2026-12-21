//! The optional `meeting` topic (#59 part 4): a retained summary of the meeting you are in,
//! for richer Assist answers ("how long has Martijn been in a meeting?").
//!
//! `teamshalink/<device_id>/meeting`, retained:
//!
//! ```json
//! {"since": "2030-01-07T09:02:13Z", "camera": true, "muted": false}
//! ```
//!
//! while in a meeting, and an empty payload (which removes the retained message) when not.
//! `camera` and `muted` are `null` while Teams does not show them. Nothing else about the
//! meeting is published: no title, no participants.

use jiff::{SignedDuration, Timestamp};
use serde_json::json;

use super::signals::Tri;

/// When the meeting started: `now` minus the time it has been running, on a whole second.
/// The running time comes from the monotonic meeting clock in the statistics, so the start
/// includes the debounce delay. After a restart of the app during a meeting, the meeting
/// starts again, like the "current meeting minutes" sensor.
pub fn since(now: Timestamp, running_ms: u64) -> Timestamp {
    let ms = i64::try_from(running_ms).unwrap_or(i64::MAX);
    let t = now
        .checked_sub(SignedDuration::from_millis(ms))
        .unwrap_or(Timestamp::UNIX_EPOCH);
    Timestamp::from_second(t.as_second()).unwrap_or(t)
}

fn flag(t: Tri) -> serde_json::Value {
    match t {
        Tri::On => true.into(),
        Tri::Off => false.into(),
        Tri::Unknown => serde_json::Value::Null,
    }
}

/// The payload: the summary in a meeting, empty outside one.
pub fn payload(since: Option<Timestamp>, camera: Tri, muted: Tri) -> String {
    since.map_or_else(String::new, |s| {
        json!({"since": s.to_string(), "camera": flag(camera), "muted": flag(muted)}).to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn since_is_a_whole_second_before_now() {
        assert_eq!(
            since(ts("2030-01-07T09:05:00.700Z"), 180_400),
            ts("2030-01-07T09:02:00Z")
        );
        assert_eq!(
            since(ts("2030-01-07T09:05:00Z"), 0),
            ts("2030-01-07T09:05:00Z")
        );
        // Nonsense running time: never before 1970, never a panic.
        assert_eq!(
            since(ts("2030-01-07T09:05:00Z"), u64::MAX),
            Timestamp::UNIX_EPOCH
        );
    }

    #[test]
    fn layout() {
        let p = payload(Some(ts("2030-01-07T09:02:13Z")), Tri::On, Tri::Off);
        let v: serde_json::Value = serde_json::from_str(&p).unwrap();
        assert_eq!(
            v,
            json!({"since": "2030-01-07T09:02:13Z", "camera": true, "muted": false})
        );
        let p = payload(Some(ts("2030-01-07T09:02:13Z")), Tri::Unknown, Tri::Unknown);
        let v: serde_json::Value = serde_json::from_str(&p).unwrap();
        assert_eq!(
            v,
            json!({"since": "2030-01-07T09:02:13Z", "camera": null, "muted": null})
        );
        assert_eq!(payload(None, Tri::On, Tri::On), "");
    }
}
