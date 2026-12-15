//! Teams presence values as published to Home Assistant.

/// Presence as published on the `presence` enum sensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Presence {
    Available,
    Busy,
    DoNotDisturb,
    Away,
    BeRightBack,
    InAMeeting,
    InACall,
    Presenting,
    Offline,
    Unknown,
}

impl Presence {
    /// All values, in the order used for the HA `options` list.
    pub const ALL: [Presence; 10] = [
        Presence::Available,
        Presence::Busy,
        Presence::DoNotDisturb,
        Presence::Away,
        Presence::BeRightBack,
        Presence::InAMeeting,
        Presence::InACall,
        Presence::Presenting,
        Presence::Offline,
        Presence::Unknown,
    ];

    /// The MQTT/HA state string.
    pub fn as_str(self) -> &'static str {
        match self {
            Presence::Available => "available",
            Presence::Busy => "busy",
            Presence::DoNotDisturb => "do_not_disturb",
            Presence::Away => "away",
            Presence::BeRightBack => "be_right_back",
            Presence::InAMeeting => "in_a_meeting",
            Presence::InACall => "in_a_call",
            Presence::Presenting => "presenting",
            Presence::Offline => "offline",
            Presence::Unknown => "unknown",
        }
    }

    /// Maps an availability token as written by Teams in its log to a presence.
    ///
    /// The tokens follow the availability vocabulary Teams uses (`Available`, `AvailableIdle`,
    /// `Away`, `BeRightBack`, `Busy`, `BusyIdle`, `DoNotDisturb`, `Offline`, `PresenceUnknown`)
    /// plus a few activity-style tokens in case a Teams version writes them. Returns `None` for
    /// tokens we do not know, so they are ignored instead of guessed.
    pub fn from_teams_token(token: &str) -> Option<Presence> {
        Some(match token {
            "Available" => Presence::Available,
            // Idle while available is shown by Teams as "Away".
            "AvailableIdle" | "Away" | "Inactive" => Presence::Away,
            "BeRightBack" => Presence::BeRightBack,
            // Idle while busy is still busy.
            "Busy" | "BusyIdle" => Presence::Busy,
            "DoNotDisturb" | "Focusing" | "UrgentInterruptionsOnly" => Presence::DoNotDisturb,
            "InAMeeting" => Presence::InAMeeting,
            "InACall" | "InAConferenceCall" | "OnThePhone" => Presence::InACall,
            "Presenting" => Presence::Presenting,
            "Offline" | "OffWork" | "AppearOffline" => Presence::Offline,
            "PresenceUnknown" | "Unknown" => Presence::Unknown,
            _ => return None,
        })
    }

    /// Combines the presence from the log with call evidence.
    ///
    /// Teams reports `Busy` while in a call or meeting; when we know a call is active we
    /// publish `in_a_meeting` instead, which is what automations usually look for. The log
    /// does not reliably tell a scheduled meeting from an ad-hoc call, so both map to
    /// `in_a_meeting`; `in_a_call` and `presenting` are only used when Teams says so itself.
    pub fn effective(base: Presence, in_call: bool) -> Presence {
        match (base, in_call) {
            (Presence::Busy, true) => Presence::InAMeeting,
            (other, _) => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_map() {
        assert_eq!(
            Presence::from_teams_token("Available"),
            Some(Presence::Available)
        );
        assert_eq!(
            Presence::from_teams_token("AvailableIdle"),
            Some(Presence::Away)
        );
        assert_eq!(Presence::from_teams_token("BusyIdle"), Some(Presence::Busy));
        assert_eq!(
            Presence::from_teams_token("DoNotDisturb"),
            Some(Presence::DoNotDisturb)
        );
        assert_eq!(
            Presence::from_teams_token("PresenceUnknown"),
            Some(Presence::Unknown)
        );
        assert_eq!(Presence::from_teams_token("Banana"), None);
        assert_eq!(Presence::from_teams_token(""), None);
    }

    #[test]
    fn effective_presence() {
        assert_eq!(
            Presence::effective(Presence::Busy, true),
            Presence::InAMeeting
        );
        assert_eq!(Presence::effective(Presence::Busy, false), Presence::Busy);
        assert_eq!(
            Presence::effective(Presence::DoNotDisturb, true),
            Presence::DoNotDisturb
        );
    }

    #[test]
    fn strings_unique() {
        let mut v: Vec<_> = Presence::ALL.iter().map(|p| p.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), Presence::ALL.len());
    }
}
