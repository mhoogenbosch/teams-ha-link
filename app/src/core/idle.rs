//! Minutes since the last keyboard or mouse input (#5), published as the `idle_minutes`
//! sensor: a plain at-the-desk signal for Home Assistant.
//!
//! The value comes from `GetLastInputInfo`, which Windows keeps for the session anyway: the
//! tick count of the last input event. The app installs no hooks and never sees which key
//! or button it was, only *when* the last one happened. It is per Windows session, so
//! input in another session (for example over RDP into another account) does not count,
//! and input that a tool injects into this session (a mouse jiggler, a remote-control app)
//! counts like your own.
//!
//! The user can turn the sensor off (setting `idle_minutes`, on by default): then the app
//! reads nothing, the entity key leaves `features`, the discovery config and the retained
//! state are cleared.

/// Milliseconds in a minute.
const MS_PER_MINUTE: u32 = 60_000;

/// The highest value this sensor can have: `GetTickCount` is 32 bits of milliseconds and
/// wraps after about 49.7 days, so a longer idle time cannot be told apart (71582).
pub const MAX_MINUTES: u32 = u32::MAX / MS_PER_MINUTE;

/// Whole minutes (rounded down) between the last input (`last_input`, the `dwTime` of
/// `LASTINPUTINFO`) and now (`now`, `GetTickCount`). Both are the same 32-bit millisecond
/// counter, which wraps after about 49.7 days: the wrapping subtraction gives the right
/// distance across the wrap. `now` must be read after `last_input`.
pub fn minutes_between(last_input: u32, now: u32) -> u32 {
    now.wrapping_sub(last_input) / MS_PER_MINUTE
}

/// The retained state payload: the number of minutes, or `None` (unknown in Home
/// Assistant) when the time of the last input cannot be read. Never an old value.
pub fn payload(minutes: Option<u32>) -> String {
    minutes.map_or_else(|| "None".to_owned(), |m| m.to_string())
}

/// What the Status tab shows for the sensor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IdleState {
    /// The user turned the sensor off: nothing is read.
    #[default]
    Off,
    /// The time of the last input cannot be read.
    Unknown,
    /// Whole minutes since the last input.
    Minutes(u32),
}

impl IdleState {
    /// The state for a reading (`None`: the sensor is off; `Some(None)`: unreadable).
    pub fn of(reading: Option<Option<u32>>) -> Self {
        match reading {
            None => IdleState::Off,
            Some(None) => IdleState::Unknown,
            Some(Some(m)) => IdleState::Minutes(m),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_are_rounded_down() {
        assert_eq!(minutes_between(1_000, 1_000), 0);
        assert_eq!(minutes_between(1_000, 60_999), 0);
        assert_eq!(minutes_between(1_000, 61_000), 1);
        assert_eq!(minutes_between(0, 10 * 60_000 - 1), 9);
        assert_eq!(minutes_between(0, 10 * 60_000), 10);
    }

    #[test]
    fn the_tick_count_wraps() {
        // Input 30 s before the counter wraps, now 90 s after: 2 minutes, not ~71582.
        let last = u32::MAX - 29_999;
        assert_eq!(minutes_between(last, 90_000), 2);
        assert_eq!(minutes_between(u32::MAX, 0), 0);
        assert_eq!(minutes_between(u32::MAX - 59_999, 0), 1);
        // The longest distance the counter can hold.
        assert_eq!(minutes_between(1, 0), MAX_MINUTES);
        assert_eq!(MAX_MINUTES, 71_582);
    }

    #[test]
    fn payloads() {
        assert_eq!(payload(Some(0)), "0");
        assert_eq!(payload(Some(17)), "17");
        assert_eq!(payload(None), "None");
    }
}
