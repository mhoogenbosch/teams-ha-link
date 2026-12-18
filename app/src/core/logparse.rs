//! Extracts state from Teams' own local log lines.
//!
//! # Patterns we rely on (new Teams, observed on a real machine, described neutrally)
//!
//! Each log line starts with an ISO-8601 timestamp, a thread id and a level in angle brackets,
//! followed by a component name and a message. We only look at four kinds of messages and
//! only extract a single word or number from each; the rest of the line is discarded at once.
//!
//! 1. **Presence**: a message from the cross-cloud user-data module that reports a received
//!    *user presence action*. It contains the marker `UserPresenceAction:` followed by a small
//!    record with an `availability: <Token>` field. `<Token>` is an availability word such as
//!    `Available`, `Busy`, `Away`, `BusyIdle`, `DoNotDisturb` or `PresenceUnknown`.
//! 2. **Call started**: a message from the call tracker of the form
//!    `TeamsCallTracker: Call became active: <id> (total: <n>)`, where `<n>` is the number of
//!    active calls.
//! 3. **Call ended**: `TeamsCallTracker: Call ended: <id> (remaining: <n>)`.
//! 4. **Microphone mute inside the call**: either a message containing
//!    `NotifyCallMuteStateChanged` with a `muteState: true|false` field, or one containing
//!    `reportMuteStateChange for callId:` with a `mute state:true|false` field.
//!
//! Every marker must sit at a fixed position: at the very start of the message, right after
//! the line header (timestamp, thread id, level) and, where Teams writes one, the component
//! name (`native_modules::UserDataCrossCloudModule: Received Action: ` for presence,
//! `CallInfo: ` or `HfpVoipCallCoordinatorImpl: ` for mute). A marker that only appears
//! somewhere later in a line (for example inside quoted text or a URL) is ignored.
//!
//! Call/meeting ids, URLs, names and every other part of a line are never stored.

use super::presence::Presence;

/// Lines longer than this are ignored (Teams writes some very long diagnostic lines; none of
/// the lines we need comes close).
pub const MAX_LINE_LEN: usize = 8 * 1024;

/// One fact extracted from a log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogEvent {
    /// Teams reported this availability.
    Availability(Presence),
    /// A call became active; `active` calls are active now.
    CallStarted { active: u32 },
    /// A call ended; `remaining` calls are still active.
    CallEnded { remaining: u32 },
    /// Mute state inside the current call.
    CallMuted(bool),
}

const PRESENCE_MARKER: &str =
    "native_modules::UserDataCrossCloudModule: Received Action: UserPresenceAction:";
const AVAILABILITY_FIELD: &str = "availability: ";
const CALL_ACTIVE_MARKER: &str = "TeamsCallTracker: Call became active:";
const CALL_ACTIVE_COUNT: &str = "(total: ";
const CALL_ENDED_MARKER: &str = "TeamsCallTracker: Call ended:";
const CALL_ENDED_COUNT: &str = "(remaining: ";
const MUTE_MARKERS_A: [&str; 2] = [
    "CallInfo: NotifyCallMuteStateChanged",
    "HfpVoipCallCoordinatorImpl: NotifyCallMuteStateChanged",
];
const MUTE_FIELD_A: &str = "muteState: ";
const MUTE_MARKER_B: &str = "HfpVoipCallCoordinatorImpl: reportMuteStateChange for callId:";
const MUTE_FIELD_B: &str = "mute state:";

/// Splits a log line into its timestamp and message: the header is
/// `<timestamp> 0x<thread> <LEVEL>` followed by spaces. `None` when the line does not start
/// with such a header.
fn header(line: &str) -> Option<(&str, &str)> {
    let (ts, rest) = line.split_once(' ')?;
    if !ts.starts_with(|c: char| c.is_ascii_digit()) || !ts.contains('T') {
        return None;
    }
    let (thread, rest) = rest.split_once(' ')?;
    if !thread.starts_with("0x") {
        return None;
    }
    let (level, rest) = rest.split_once(' ')?;
    if !(level.starts_with('<') && level.ends_with('>')) {
        return None;
    }
    Some((ts, rest.trim_start_matches(' ')))
}

/// Returns the message part of a log line (see [`header`]).
fn message(line: &str) -> Option<&str> {
    header(line).map(|(_, msg)| msg)
}

/// The time in a line's header (ISO 8601 with offset, as Teams writes it), or `None` when
/// the line has no valid header. Only this time is kept for the log health (#7); the rest of
/// the line is never stored.
pub fn line_timestamp(line: &str) -> Option<jiff::Timestamp> {
    if line.len() > MAX_LINE_LEN {
        return None;
    }
    header(line)?.0.parse().ok()
}

/// Parses one log line. Returns `None` for every line that is not one of the known patterns.
pub fn parse_line(line: &str) -> Option<LogEvent> {
    if line.len() > MAX_LINE_LEN {
        return None;
    }
    let msg = message(line)?;
    if let Some(rest) = msg.strip_prefix(PRESENCE_MARKER) {
        let token = word_after(rest, AVAILABILITY_FIELD)?;
        return Presence::from_teams_token(token).map(LogEvent::Availability);
    }
    if let Some(rest) = msg.strip_prefix(CALL_ACTIVE_MARKER) {
        let active = number_after(rest, CALL_ACTIVE_COUNT).unwrap_or(1);
        return Some(LogEvent::CallStarted { active });
    }
    if let Some(rest) = msg.strip_prefix(CALL_ENDED_MARKER) {
        let remaining = number_after(rest, CALL_ENDED_COUNT).unwrap_or(0);
        return Some(LogEvent::CallEnded { remaining });
    }
    for marker in MUTE_MARKERS_A {
        if let Some(rest) = msg.strip_prefix(marker) {
            return bool_after(rest, MUTE_FIELD_A).map(LogEvent::CallMuted);
        }
    }
    if let Some(rest) = msg.strip_prefix(MUTE_MARKER_B) {
        return bool_after(rest, MUTE_FIELD_B).map(LogEvent::CallMuted);
    }
    None
}

/// Returns the ASCII-alphabetic word directly after `field` in `s`.
fn word_after<'a>(s: &'a str, field: &str) -> Option<&'a str> {
    let start = s.find(field)? + field.len();
    let rest = &s[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    if end == 0 || end > 40 {
        return None;
    }
    Some(&rest[..end])
}

fn number_after(s: &str, field: &str) -> Option<u32> {
    let start = s.find(field)? + field.len();
    let rest = &s[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 || end > 4 {
        return None;
    }
    rest[..end].parse().ok()
}

fn bool_after(s: &str, field: &str) -> Option<bool> {
    let start = s.find(field)? + field.len();
    let rest = s[start..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// State folded from a stream of log events. Holds only derived values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogState {
    /// Last availability Teams reported, if any.
    pub availability: Option<Presence>,
    /// Number of active calls according to the log.
    pub active_calls: u32,
    /// Last mute state inside a call, if reported since the call started.
    pub call_muted: Option<bool>,
}

impl LogState {
    /// Applies one event.
    pub fn apply(&mut self, ev: LogEvent) {
        match ev {
            LogEvent::Availability(p) => self.availability = Some(p),
            LogEvent::CallStarted { active } => {
                if self.active_calls == 0 {
                    // A new call starts unmuted until Teams says otherwise.
                    self.call_muted = None;
                }
                self.active_calls = active.max(1);
            }
            LogEvent::CallEnded { remaining } => {
                self.active_calls = remaining;
                if remaining == 0 {
                    self.call_muted = None;
                }
            }
            LogEvent::CallMuted(m) => {
                if self.active_calls > 0 {
                    self.call_muted = Some(m);
                }
            }
        }
    }

    /// Forgets call state, e.g. when Teams stopped or the audio evidence says the call is over
    /// although the end line was missed.
    pub fn clear_call(&mut self) {
        self.active_calls = 0;
        self.call_muted = None;
    }

    /// True when the log says a call is active.
    pub fn in_call(&self) -> bool {
        self.active_calls > 0
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! Synthetic log lines. They only mimic the structure of real lines; every id, URL and
    //! value here is made up.

    pub const PRESENCE_AVAILABLE: &str = "2030-01-02T09:00:00.000001+01:00 0x00001111 <INFO> native_modules::UserDataCrossCloudModule: Received Action: UserPresenceAction: {cloud_context: https://example.invalid, availability: Available}";
    pub const PRESENCE_BUSY: &str = "2030-01-02T09:05:00.000001+01:00 0x00001111 <INFO> native_modules::UserDataCrossCloudModule: Received Action: UserPresenceAction: {cloud_context: https://example.invalid, availability: Busy}";
    pub const PRESENCE_AWAY_IDLE: &str = "2030-01-02T09:06:00.000001+01:00 0x00001111 <INFO> native_modules::UserDataCrossCloudModule: Received Action: UserPresenceAction: {cloud_context: https://example.invalid, availability: AvailableIdle}";
    pub const GLOBAL_STATE_NOISE: &str = "2030-01-02T09:00:00.000001+01:00 0x00001111 <INFO> native_modules::UserDataCrossCloudModule: BroadcastGlobalState: New Global State Event: { availability: Busy, unread notification count: 3 }";
    pub const CALL_ACTIVE: &str = "2030-01-02T10:00:00.000001+01:00 0x00002222 <INFO> TeamsCallTracker: Call became active: 00000000-1111-2222-3333-444444444444 (total: 1)";
    pub const CALL_ENDED: &str = "2030-01-02T10:30:00.000001+01:00 0x00002222 <INFO> TeamsCallTracker: Call ended: 00000000-1111-2222-3333-444444444444 (remaining: 0)";
    pub const MUTE_TRUE_A: &str = "2030-01-02T10:01:00.000001+01:00 0x00002222 <DBG>  CallInfo: NotifyCallMuteStateChanged causeId: 00000000-aaaa-bbbb-cccc-dddddddddddd, muteState: true";
    pub const MUTE_FALSE_B: &str = "2030-01-02T10:02:00.000001+01:00 0x00002222 <INFO> HfpVoipCallCoordinatorImpl: reportMuteStateChange for callId: 00000000-aaaa-bbbb-cccc-dddddddddddd mute state:false";
    pub const MUTE_NOISE: &str = "2030-01-02T10:02:00.000001+01:00 0x00002222 <INFO> HfpVoipCallCoordinatorImpl: NotifyCallMuteStateChanged callId: 00000000-aaaa-bbbb-cccc-ddddddddddddmore";
    pub const UNRELATED: &str =
        "2030-01-02T10:02:00.000001+01:00 0x00002222 <INFO> Window: something unrelated happened";
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn parses_presence() {
        assert_eq!(
            parse_line(PRESENCE_AVAILABLE),
            Some(LogEvent::Availability(Presence::Available))
        );
        assert_eq!(
            parse_line(PRESENCE_BUSY),
            Some(LogEvent::Availability(Presence::Busy))
        );
        assert_eq!(
            parse_line(PRESENCE_AWAY_IDLE),
            Some(LogEvent::Availability(Presence::Away))
        );
    }

    #[test]
    fn ignores_noise() {
        assert_eq!(parse_line(GLOBAL_STATE_NOISE), None);
        assert_eq!(parse_line(UNRELATED), None);
        assert_eq!(parse_line(MUTE_NOISE), None);
        assert_eq!(parse_line(""), None);
        let long = "x".repeat(MAX_LINE_LEN + 1) + PRESENCE_BUSY;
        assert_eq!(parse_line(&long), None);
    }

    #[test]
    fn markers_must_be_at_the_start_of_the_message() {
        // The same markers later in a line (e.g. inside text or a URL) do not count.
        let fake_presence = "2030-01-02T09:00:00.000001+01:00 0x00001111 <INFO> Chat: preview \"native_modules::UserDataCrossCloudModule: Received Action: UserPresenceAction: {availability: Busy}\"";
        assert_eq!(parse_line(fake_presence), None);
        let fake_call = "2030-01-02T10:00:00.000001+01:00 0x00002222 <INFO> Link: https://example.invalid/?q=TeamsCallTracker: Call became active: x (total: 1)";
        assert_eq!(parse_line(fake_call), None);
        let fake_mute = "2030-01-02T10:01:00.000001+01:00 0x00002222 <DBG>  Other: CallInfo: NotifyCallMuteStateChanged muteState: true";
        assert_eq!(parse_line(fake_mute), None);
        // A line without a proper header is ignored, even if it starts with a marker.
        assert_eq!(
            parse_line("TeamsCallTracker: Call became active: x (total: 1)"),
            None
        );
        // The known positions still work, with either spacing after the level.
        assert_eq!(
            parse_line(&CALL_ACTIVE.replace("<INFO> ", "<DBG>  ")),
            Some(LogEvent::CallStarted { active: 1 })
        );
        let mute_hfp = MUTE_TRUE_A.replace("CallInfo:", "HfpVoipCallCoordinatorImpl:");
        assert_eq!(parse_line(&mute_hfp), Some(LogEvent::CallMuted(true)));
    }

    #[test]
    fn line_timestamp_is_read_from_the_header_only() {
        let ts = line_timestamp(PRESENCE_BUSY).unwrap();
        assert_eq!(ts.to_string(), "2030-01-02T08:05:00.000001Z");
        assert_eq!(
            line_timestamp(UNRELATED).map(jiff::Timestamp::as_second),
            Some(1_893_574_920)
        );
        // No header, or a header whose time is not a time: none.
        assert_eq!(line_timestamp("plain text without a header"), None);
        assert_eq!(line_timestamp("2030-01-02Tlater 0x1 <INFO> x"), None);
        assert_eq!(line_timestamp(""), None);
    }

    #[test]
    fn ignores_unknown_token() {
        let l = PRESENCE_BUSY.replace("Busy", "SomethingNew");
        assert_eq!(parse_line(&l), None);
    }

    #[test]
    fn parses_calls_and_mute() {
        assert_eq!(
            parse_line(CALL_ACTIVE),
            Some(LogEvent::CallStarted { active: 1 })
        );
        assert_eq!(
            parse_line(CALL_ENDED),
            Some(LogEvent::CallEnded { remaining: 0 })
        );
        assert_eq!(parse_line(MUTE_TRUE_A), Some(LogEvent::CallMuted(true)));
        assert_eq!(parse_line(MUTE_FALSE_B), Some(LogEvent::CallMuted(false)));
    }

    #[test]
    fn folds_state() {
        let mut s = LogState::default();
        for l in [PRESENCE_AVAILABLE, CALL_ACTIVE, MUTE_TRUE_A, PRESENCE_BUSY] {
            s.apply(parse_line(l).unwrap());
        }
        assert!(s.in_call());
        assert_eq!(s.call_muted, Some(true));
        assert_eq!(s.availability, Some(Presence::Busy));
        s.apply(parse_line(CALL_ENDED).unwrap());
        assert!(!s.in_call());
        assert_eq!(s.call_muted, None);
        // Mute outside a call is ignored.
        s.apply(parse_line(MUTE_TRUE_A).unwrap());
        assert_eq!(s.call_muted, None);
    }
}
