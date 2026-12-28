//! Minutes since the last keyboard, mouse, touch or pen input (#5), published as the `idle_minutes`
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
/// wraps after about 49.7 days, so a longer idle time cannot be told apart; the last
/// minute before the wrap reads as 0 (see [`minutes_between`]), so the maximum is 71581.
pub const MAX_MINUTES: u32 = (u32::MAX - MS_PER_MINUTE) / MS_PER_MINUTE;

/// Whole minutes (rounded down) between the last input (`last_input`, the `dwTime` of
/// `LASTINPUTINFO`) and now (`now`, `GetTickCount`). Both are the same 32-bit millisecond
/// counter, which wraps after about 49.7 days: the wrapping subtraction gives the right
/// distance across the wrap. `now` must be read after `last_input`.
///
/// Should `last_input` still be a little after `now` (an input between the two reads, or
/// a tick count that Windows updates per timer interrupt), the wrapping distance would be
/// almost 2^32 ms and give ~71582 minutes while the user types. A distance within one
/// minute of the wrap is therefore taken as 0: that costs only the last minute of the
/// 49.7 days (#108 review K1).
pub fn minutes_between(last_input: u32, now: u32) -> u32 {
    let distance = now.wrapping_sub(last_input);
    if distance > u32::MAX - MS_PER_MINUTE {
        return 0;
    }
    distance / MS_PER_MINUTE
}

/// The retained state payload: the number of minutes, or `None` (unknown in Home
/// Assistant) when the time of the last input cannot be read. Never an old value.
pub fn payload(minutes: Option<u32>) -> String {
    minutes.map_or_else(|| "None".to_owned(), |m| m.to_string())
}

/// What the Sensors page shows for the sensor.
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
        // Input 30 s before the counter wraps, now 90 s after: 2 minutes, not ~71581.
        let last = u32::MAX - 29_999;
        assert_eq!(minutes_between(last, 90_000), 2);
        assert_eq!(minutes_between(u32::MAX, 0), 0);
        assert_eq!(minutes_between(u32::MAX - 59_999, 0), 1);
        // The longest distance that still counts.
        assert_eq!(minutes_between(0, u32::MAX - 60_000), MAX_MINUTES);
        assert_eq!(MAX_MINUTES, 71_581);
    }

    /// #108 review K1: the last input a little *after* now (read between the two calls)
    /// is 0, never ~71582.
    #[test]
    fn input_just_after_now_is_zero() {
        assert_eq!(minutes_between(1_000, 999), 0);
        assert_eq!(minutes_between(60_000, 1), 0);
        assert_eq!(minutes_between(5, u32::MAX - 10), 0, "across the wrap");
        // Up to a minute ahead is 0; a distance of exactly a minute short of the wrap
        // still counts.
        assert_eq!(minutes_between(60_000, 0), 0);
        assert_eq!(minutes_between(60_001, 0), MAX_MINUTES);
        for last in [0, 1, 12_345, u32::MAX] {
            for ahead in [1, 16, 59_999] {
                assert_eq!(
                    minutes_between(last, last.wrapping_sub(ahead)),
                    0,
                    "{last} {ahead}"
                );
            }
        }
    }

    #[test]
    fn payloads() {
        assert_eq!(payload(Some(0)), "0");
        assert_eq!(payload(Some(17)), "17");
        assert_eq!(payload(None), "None");
    }
}
