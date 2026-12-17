//! Parsing of inbound MQTT messages. Everything inbound is untrusted.
//!
//! * Payloads larger than [`MAX_PAYLOAD`] are rejected.
//! * The switch accepts exactly `ON` or `OFF`.
//! * HA status accepts exactly `online` or `offline`.
//! * Retained messages on our command topics are ignored: a command must be a live request,
//!   never something the broker replays at every reconnect. HA's retained birth message on
//!   `<prefix>/status` is still accepted.
//! * A toast is plain text or JSON `{"title": "...", "message": "..."}`; it only ever becomes
//!   escaped text in a toast. Nothing inbound can start a process or open a path or URL.

use serde::Deserialize;

use super::discovery::Topics;
use super::toast::ToastContent;

/// Maximum inbound payload (SPEC: 2 KiB).
pub const MAX_PAYLOAD: usize = 2048;
const MAX_TITLE_CHARS: usize = 120;
const MAX_MESSAGE_CHARS: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inbound {
    SetSystemMicMuted(bool),
    Toast(ToastContent),
    HaStatus {
        online: bool,
    },
    /// The retained `info` of this device id, possibly from another PC (#19). `None` when it
    /// carries no (valid) installation id, e.g. an older version or a cleared topic.
    Info {
        installation: Option<String>,
    },
}

/// Why a message was ignored. Contains no payload content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    UnknownTopic,
    TooLarge,
    NotUtf8,
    BadPayload,
    Empty,
    Retained,
}

impl Reject {
    pub fn as_str(self) -> &'static str {
        match self {
            Reject::UnknownTopic => "unknown topic",
            Reject::TooLarge => "payload too large",
            Reject::NotUtf8 => "payload not UTF-8",
            Reject::BadPayload => "unexpected payload",
            Reject::Empty => "empty payload",
            Reject::Retained => "retained message on a command topic",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToastJson {
    #[serde(default)]
    title: Option<String>,
    message: String,
}

/// Bidirectional-text control characters. They can make a toast display text in a
/// different order than it was sent (e.g. to disguise a file name or a URL).
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
    )
}

/// Removes control and bidi-control characters (except newlines), trims and limits the
/// length.
fn clean(s: &str, max_chars: usize) -> String {
    let filtered: String = s
        .chars()
        .filter(|c| *c == '\n' || !(c.is_control() || is_bidi_control(*c)))
        .take(max_chars)
        .collect();
    filtered.trim().to_owned()
}

/// Parses one inbound message, taking the MQTT retain flag into account.
pub fn parse_message(
    topics: &Topics,
    topic: &str,
    payload: &[u8],
    retained: bool,
) -> Result<Inbound, Reject> {
    if retained && (topic == topics.mic_mute_command() || topic == topics.toast_command()) {
        return Err(Reject::Retained);
    }
    parse(topics, topic, payload)
}

/// Parses one inbound payload (retain flag already checked).
pub fn parse(topics: &Topics, topic: &str, payload: &[u8]) -> Result<Inbound, Reject> {
    if payload.len() > MAX_PAYLOAD {
        return Err(Reject::TooLarge);
    }
    if topic == topics.mic_mute_command() {
        return match payload {
            b"ON" => Ok(Inbound::SetSystemMicMuted(true)),
            b"OFF" => Ok(Inbound::SetSystemMicMuted(false)),
            _ => Err(Reject::BadPayload),
        };
    }
    if topic == topics.ha_status() {
        return match payload {
            b"online" => Ok(Inbound::HaStatus { online: true }),
            b"offline" => Ok(Inbound::HaStatus { online: false }),
            _ => Err(Reject::BadPayload),
        };
    }
    if topic == topics.info() {
        let installation = serde_json::from_slice::<serde_json::Value>(payload)
            .ok()
            .and_then(|v| v.get("installation")?.as_str().map(str::to_owned))
            .filter(|id| super::settings::valid_installation_id(id));
        return Ok(Inbound::Info { installation });
    }
    if topic == topics.toast_command() {
        let text = std::str::from_utf8(payload).map_err(|_| Reject::NotUtf8)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(Reject::Empty);
        }
        let content = if trimmed.starts_with('{') {
            let j: ToastJson = serde_json::from_str(trimmed).map_err(|_| Reject::BadPayload)?;
            ToastContent {
                title: j
                    .title
                    .map(|t| clean(&t, MAX_TITLE_CHARS))
                    .filter(|t| !t.is_empty()),
                message: clean(&j.message, MAX_MESSAGE_CHARS),
            }
        } else {
            ToastContent {
                title: None,
                message: clean(trimmed, MAX_MESSAGE_CHARS),
            }
        };
        if content.message.is_empty() {
            return Err(Reject::Empty);
        }
        return Ok(Inbound::Toast(content));
    }
    Err(Reject::UnknownTopic)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Topics {
        Topics::new("pc", "homeassistant")
    }

    /// #19: the installation id is read from our own info topic, strictly.
    #[test]
    fn info_installation_id() {
        let t = Topics::new("pc", "homeassistant");
        let p = |b: &[u8]| parse_message(&t, &t.info(), b, true);
        assert_eq!(
            p(br#"{"installation":"0123456789abcdef","version":"0.1.1"}"#),
            Ok(Inbound::Info {
                installation: Some("0123456789abcdef".into())
            })
        );
        assert_eq!(
            p(br#"{"version":"0.1.0"}"#),
            Ok(Inbound::Info { installation: None })
        );
        assert_eq!(p(b""), Ok(Inbound::Info { installation: None }));
        assert_eq!(
            p(br#"{"installation":"<script>"}"#),
            Ok(Inbound::Info { installation: None })
        );
    }

    #[test]
    fn switch_exact() {
        let t = t();
        let topic = t.mic_mute_command();
        assert_eq!(
            parse(&t, &topic, b"ON"),
            Ok(Inbound::SetSystemMicMuted(true))
        );
        assert_eq!(
            parse(&t, &topic, b"OFF"),
            Ok(Inbound::SetSystemMicMuted(false))
        );
        for bad in [&b"on"[..], b"ON ", b" OFF", b"1", b"true", b"", b"ON\n"] {
            assert_eq!(parse(&t, &topic, bad), Err(Reject::BadPayload));
        }
    }

    #[test]
    fn toast_text_loses_bidi_and_control_characters() {
        let t = t();
        let payload = "pay\u{202E}fdp.exe\u{2066}x\u{2069}\u{200F}\u{0007}\u{001B}[31m ok\nline 2";
        match parse(&t, &t.toast_command(), payload.as_bytes()) {
            Ok(Inbound::Toast(c)) => assert_eq!(c.message, "payfdp.exex[31m ok\nline 2"),
            other => panic!("{other:?}"),
        }
        let json = "{\"title\": \"a\u{202B}b\\u0001c\", \"message\": \"m\"}";
        match parse(&t, &t.toast_command(), json.as_bytes()) {
            Ok(Inbound::Toast(c)) => assert_eq!(c.title.as_deref(), Some("abc")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn retained_commands_are_ignored() {
        let t = t();
        assert_eq!(
            parse_message(&t, &t.mic_mute_command(), b"ON", true),
            Err(Reject::Retained)
        );
        assert_eq!(
            parse_message(&t, &t.toast_command(), b"hello", true),
            Err(Reject::Retained)
        );
        assert_eq!(
            parse_message(&t, &t.mic_mute_command(), b"ON", false),
            Ok(Inbound::SetSystemMicMuted(true))
        );
        // HA's birth message is retained and must still work.
        assert_eq!(
            parse_message(&t, "homeassistant/status", b"online", true),
            Ok(Inbound::HaStatus { online: true })
        );
    }

    #[test]
    fn ha_status() {
        let t = t();
        assert_eq!(
            parse(&t, "homeassistant/status", b"online"),
            Ok(Inbound::HaStatus { online: true })
        );
        assert_eq!(
            parse(&t, "homeassistant/status", b"Online"),
            Err(Reject::BadPayload)
        );
    }

    #[test]
    fn toast_plain_and_json() {
        let t = t();
        let topic = t.toast_command();
        assert_eq!(
            parse(&t, &topic, b"Dinner is ready"),
            Ok(Inbound::Toast(ToastContent {
                title: None,
                message: "Dinner is ready".into()
            }))
        );
        assert_eq!(
            parse(&t, &topic, br#"{"title":"Door","message":"Someone rang"}"#),
            Ok(Inbound::Toast(ToastContent {
                title: Some("Door".into()),
                message: "Someone rang".into()
            }))
        );
        assert_eq!(
            parse(&t, &topic, br#"{"message":"x","launch":"calc.exe"}"#),
            Err(Reject::BadPayload)
        );
        assert_eq!(
            parse(&t, &topic, br#"{"title":"x"}"#),
            Err(Reject::BadPayload)
        );
        assert_eq!(parse(&t, &topic, b"   "), Err(Reject::Empty));
        assert_eq!(parse(&t, &topic, &[0xff, 0xfe]), Err(Reject::NotUtf8));
        assert_eq!(
            parse(&t, &topic, "a\u{0}b\u{1b}[31mc".as_bytes()),
            Ok(Inbound::Toast(ToastContent {
                title: None,
                message: "ab[31mc".into()
            }))
        );
    }

    #[test]
    fn limits() {
        let t = t();
        let big = vec![b'a'; MAX_PAYLOAD + 1];
        assert_eq!(parse(&t, &t.toast_command(), &big), Err(Reject::TooLarge));
        let ok = vec![b'a'; MAX_PAYLOAD];
        match parse(&t, &t.toast_command(), &ok) {
            Ok(Inbound::Toast(c)) => assert_eq!(c.message.chars().count(), 1000),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse(&t, "teamshalink/pc/other", b"ON"),
            Err(Reject::UnknownTopic)
        );
    }
}
