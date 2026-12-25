//! Where the sound of calls goes (#4): the kind of the default **communications** playback
//! device, published as the `audio_output` enum sensor, with the device's name as an
//! attribute.
//!
//! Lets Home Assistant lower the room's speakers only when the meeting audio comes from
//! the PC's speakers, and leave them alone with a headset on. The kind comes from the
//! endpoint's form factor (Core Audio, `PKEY_AudioEndpoint_FormFactor`), never from audio
//! data: the app reads no sound at all.
//!
//! The device name (`PKEY_Device_FriendlyName`, for example "Headset (Jabra Evolve2 65)")
//! is hardware information the user can see in Windows. It goes out only as the attribute
//! `device_name`, only while the setting `audio_device_name` is on (off by default), cleaned by
//! [`sanitize_name`] (no control or formatting characters, at most [`NAME_MAX_CHARS`]).

use serde_json::json;

/// The published kinds. The state names are part of the MQTT interface (automations and
/// the companion integration use them), so they never change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AudioOutput {
    /// Headset, headphones or a handset: the sound stays at the user's ears.
    Headset,
    /// Speakers, also a monitor's or TV's over HDMI or DP: the sound is in the
    /// room. (A headphone jack on such a monitor cannot be told apart; it counts as
    /// speakers too.)
    Speakers,
    /// Another kind of device (line out, S/PDIF, a remote or network device, a form factor
    /// Windows does not know).
    Other,
    /// No communications playback device, or its kind cannot be read.
    #[default]
    Unknown,
}

impl AudioOutput {
    /// Every state, in the order of the discovery `options`.
    pub const ALL: [AudioOutput; 4] = [
        AudioOutput::Headset,
        AudioOutput::Speakers,
        AudioOutput::Other,
        AudioOutput::Unknown,
    ];

    /// The MQTT/HA state string.
    pub fn as_str(self) -> &'static str {
        match self {
            AudioOutput::Headset => "headset",
            AudioOutput::Speakers => "speakers",
            AudioOutput::Other => "other",
            AudioOutput::Unknown => "unknown",
        }
    }

    /// The kind of an endpoint with this `EndpointFormFactor` value (`None`: not readable).
    ///
    /// Values from `mmdeviceapi.h`: `RemoteNetworkDevice` 0, `Speakers` 1, `LineLevel` 2,
    /// `Headphones` 3, `Microphone` 4, `Headset` 5, `Handset` 6,
    /// `UnknownDigitalPassthrough` 7, `SPDIF` 8, `DigitalAudioDisplayDevice` 9,
    /// `UnknownFormFactor` 10. `DigitalAudioDisplayDevice` (a monitor or TV over HDMI or
    /// DP) plays in the room, so it is `speakers`; Windows cannot tell its
    /// headphone jack apart. Anything else (a newer Windows) is `other`.
    pub fn from_form_factor(form_factor: Option<u32>) -> Self {
        match form_factor {
            None => AudioOutput::Unknown,
            Some(1 | 9) => AudioOutput::Speakers,
            Some(3 | 5 | 6) => AudioOutput::Headset,
            Some(_) => AudioOutput::Other,
        }
    }
}

/// The longest device name that is published, in characters.
pub const NAME_MAX_CHARS: usize = 64;

/// The device name as it may be published: control and formatting characters (such as
/// bidirectional overrides) removed, runs of white space made one space, trimmed and cut to
/// [`NAME_MAX_CHARS`] characters. `None` when nothing is left.
pub fn sanitize_name(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_format(c) {
            continue;
        }
        let needed = if space { 2 } else { 1 };
        if count + needed > NAME_MAX_CHARS {
            break;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
        count += needed;
    }
    (!out.is_empty()).then_some(out)
}

/// Unicode format characters (category Cf) that change how text is shown without being
/// visible: bidirectional marks and overrides, zero-width characters, the BOM, tags.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// The retained `audio_output/attributes` payload: `{"device_name": "<name>"}`, or `null`
/// when the name is unknown or the user turned publishing it off.
pub fn attributes_payload(name: Option<&str>) -> String {
    json!({ "device_name": name }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_factors_map_to_kinds() {
        assert_eq!(AudioOutput::from_form_factor(None), AudioOutput::Unknown);
        // 9: a monitor or TV over HDMI/DisplayPort plays in the room.
        for speakers in [1, 9] {
            assert_eq!(
                AudioOutput::from_form_factor(Some(speakers)),
                AudioOutput::Speakers,
                "{speakers}"
            );
        }
        for headset in [3, 5, 6] {
            assert_eq!(
                AudioOutput::from_form_factor(Some(headset)),
                AudioOutput::Headset,
                "{headset}"
            );
        }
        for other in [0, 2, 4, 7, 8, 10, 11, u32::MAX] {
            assert_eq!(
                AudioOutput::from_form_factor(Some(other)),
                AudioOutput::Other,
                "{other}"
            );
        }
    }

    #[test]
    fn state_names_are_stable() {
        let names: Vec<&str> = AudioOutput::ALL.iter().map(|o| o.as_str()).collect();
        assert_eq!(names, ["headset", "speakers", "other", "unknown"]);
        assert_eq!(AudioOutput::default(), AudioOutput::Unknown);
    }

    #[test]
    fn names_are_cleaned_and_limited() {
        assert_eq!(
            sanitize_name("Headset (Jabra Evolve2 65)").as_deref(),
            Some("Headset (Jabra Evolve2 65)")
        );
        assert_eq!(
            sanitize_name("  Speakers \t\r\n(Realtek(R)   Audio) ").as_deref(),
            Some("Speakers (Realtek(R) Audio)")
        );
        assert_eq!(
            sanitize_name("Ear\u{202E}buds\u{0007}\u{200B}").as_deref(),
            Some("Earbuds")
        );
        assert_eq!(sanitize_name(""), None);
        assert_eq!(sanitize_name(" \u{200F}\n "), None);
        let long = "é".repeat(100);
        let cut = sanitize_name(&long).unwrap();
        assert_eq!(cut.chars().count(), NAME_MAX_CHARS);
        // A space is never the last character after cutting.
        let spaced = format!("{} b", "a".repeat(NAME_MAX_CHARS - 1));
        assert_eq!(
            sanitize_name(&spaced).unwrap(),
            "a".repeat(NAME_MAX_CHARS - 1)
        );
    }

    #[test]
    fn attributes_payload_layout() {
        assert_eq!(
            attributes_payload(Some("Headset \"A\"")),
            r#"{"device_name":"Headset \"A\""}"#
        );
        assert_eq!(attributes_payload(None), r#"{"device_name":null}"#);
    }
}
