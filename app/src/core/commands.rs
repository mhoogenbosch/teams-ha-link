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
//!   A camera popup can name a page of the user's own Home Assistant, which only a click
//!   by the user opens ([`super::hapage`]).
//! * A statistics request (#59) is exactly `{"since": "<whole UTC hour>"}` and at most
//!   [`MAX_STATS_REQUEST`] bytes.
//! * A rich toast (#59) on `toast/rich` may be up to
//!   [`MAX_RICH_TOAST_PAYLOAD`](super::richtoast::MAX_RICH_TOAST_PAYLOAD); see
//!   [`super::richtoast`]. Every other topic keeps [`MAX_PAYLOAD`].
//! * A managed-settings change (#59) on `settings/set` may be up to
//!   [`MAX_SETTINGS_SET`](super::managed::MAX_SETTINGS_SET); see [`super::managed`].
//! * `toast/rich`, `toast/send` and `settings/set` also have a pre-limit in the connection
//!   task ([`pre_limits`], #81): a flood is dropped there before it is parsed.
//! * A camera popup (#101) on `popup/show` may be up to
//!   [`MAX_POPUP_PAYLOAD`](super::popup::MAX_POPUP_PAYLOAD) and has a pre-limit like
//!   `toast/rich`; see [`super::popup`].
//! * An update request (#94) on `update/install` is exactly `{"id": "<request id>"}` and at
//!   most [`MAX_UPDATE_REQUEST`](super::updaterequest::MAX_UPDATE_REQUEST) bytes; see
//!   [`super::updaterequest`]. It carries no URL, path, file or version.

use serde::Deserialize;

use super::discovery::Topics;
use super::managed;
use super::popup::{
    self, Feedback, MAX_FEEDBACK_PAYLOAD, MAX_POPUP_PAYLOAD, MAX_UPDATE_PAYLOAD, PopupRequest,
    PopupUpdate,
};
use super::ratelimit::TokenBucket;
use super::richtoast::{self, MAX_RICH_TOAST_PAYLOAD, RichToast};
use super::toast::ToastContent;
use super::updaterequest;

/// Maximum inbound payload (SPEC: 2 KiB).
pub const MAX_PAYLOAD: usize = 2048;
/// Maximum `stats/request` payload (#59).
pub const MAX_STATS_REQUEST: usize = 256;
const MAX_TITLE_CHARS: usize = 120;
const MAX_MESSAGE_CHARS: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inbound {
    SetSystemMicMuted(bool),
    Toast(ToastContent),
    /// A rich toast with image and buttons (#59).
    RichToast(Box<RichToast>),
    /// A refused rich toast with a valid id: answered with `invalid` (#59).
    RichToastRefused {
        id: String,
    },
    HaStatus {
        online: bool,
    },
    /// The retained `info` of this device id, possibly from another PC (#19). `None` when it
    /// carries no (valid) installation id, e.g. an older version or a cleared topic.
    Info {
        installation: Option<String>,
    },
    /// The companion asks for the hourly statistics from this hour on (#59). The hour
    /// number is the Unix time of its start divided by 3600.
    StatsRequest {
        since_hour: i64,
    },
    /// The companion changes managed settings (#59 part 3); values not yet checked.
    SettingsSet(managed::SetRequest),
    /// An unreadable `settings/set` whose revision was readable: answered with an error.
    SettingsRefused {
        revision: u64,
    },
    /// Home Assistant asks to look for an update now (#94).
    UpdateInstall {
        id: String,
    },
    /// A camera popup (#101).
    Popup(Box<PopupRequest>),
    /// A newer picture for the open popup (`popup_refresh`).
    PopupUpdate(PopupUpdate),
    /// What came of a button that left the popup open (`popup_keep_open`).
    PopupFeedback(Feedback),
    /// A refused popup with a valid id: answered with `invalid` (#101).
    PopupRefused {
        id: String,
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
struct StatsRequestJson {
    since: String,
}

/// Parses `{"since": "<timestamp>"}`: an RFC 3339 timestamp on a whole hour.
fn parse_stats_request(payload: &[u8]) -> Result<Inbound, Reject> {
    if payload.len() > MAX_STATS_REQUEST {
        return Err(Reject::TooLarge);
    }
    let j: StatsRequestJson = serde_json::from_slice(payload).map_err(|_| Reject::BadPayload)?;
    if j.since.len() > 40 {
        return Err(Reject::BadPayload);
    }
    let since: jiff::Timestamp = j.since.parse().map_err(|_| Reject::BadPayload)?;
    if since.subsec_nanosecond() != 0 || since.as_second().rem_euclid(3600) != 0 {
        return Err(Reject::BadPayload);
    }
    Ok(Inbound::StatsRequest {
        since_hour: since.as_second().div_euclid(3600),
    })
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
pub(crate) fn clean(s: &str, max_chars: usize) -> String {
    let filtered: String = s
        .chars()
        .filter(|c| *c == '\n' || !(c.is_control() || is_bidi_control(*c)))
        .take(max_chars)
        .collect();
    filtered.trim().to_owned()
}

/// Topics that accept more than [`MAX_PAYLOAD`], with their own limit (#59). The connection
/// task drops anything larger before it reaches the engine.
pub fn payload_limits(topics: &Topics) -> Vec<(String, usize)> {
    vec![
        (topics.toast_rich(), MAX_RICH_TOAST_PAYLOAD),
        (topics.settings_set(), managed::MAX_SETTINGS_SET),
        (topics.popup_show(), MAX_POPUP_PAYLOAD),
        (topics.popup_update(), MAX_UPDATE_PAYLOAD),
        (topics.popup_feedback(), MAX_FEEDBACK_PAYLOAD),
    ]
}

/// Command topics with a pre-limit in the connection task (#81): excess messages are dropped
/// there before they are parsed, without an answer. The engine's own limits stay in force.
pub fn pre_limits(topics: &Topics) -> Vec<(String, TokenBucket)> {
    vec![
        (topics.toast_rich(), TokenBucket::pre_toasts()),
        (topics.toast_command(), TokenBucket::pre_toasts()),
        (topics.settings_set(), TokenBucket::pre_settings()),
        (topics.popup_show(), TokenBucket::pre_toasts()),
        (topics.popup_update(), TokenBucket::pre_popup_updates()),
        (topics.popup_feedback(), TokenBucket::pre_popup_feedback()),
    ]
}

/// The payload limit of `topic`.
pub fn payload_limit(limits: &[(String, usize)], topic: &str) -> usize {
    limits
        .iter()
        .find(|(t, _)| t == topic)
        .map_or(MAX_PAYLOAD, |(_, l)| *l)
}

/// Parses one inbound message, taking the MQTT retain flag into account.
pub fn parse_message(
    topics: &Topics,
    topic: &str,
    payload: &[u8],
    retained: bool,
) -> Result<Inbound, Reject> {
    if retained
        && (topic == topics.mic_mute_command()
            || topic == topics.toast_command()
            || topic == topics.stats_request()
            || topic == topics.toast_rich()
            || topic == topics.settings_set()
            || topic == topics.update_install()
            || topic == topics.popup_show()
            || topic == topics.popup_update()
            || topic == topics.popup_feedback())
    {
        return Err(Reject::Retained);
    }
    parse(topics, topic, payload)
}

/// Parses one inbound payload (retain flag already checked).
pub fn parse(topics: &Topics, topic: &str, payload: &[u8]) -> Result<Inbound, Reject> {
    if payload.len() > payload_limit(&payload_limits(topics), topic) {
        return Err(Reject::TooLarge);
    }
    if topic == topics.toast_rich() {
        return match richtoast::parse(payload, clean, MAX_TITLE_CHARS, MAX_MESSAGE_CHARS) {
            Ok(t) => Ok(Inbound::RichToast(Box::new(t))),
            Err(richtoast::Refused { id: Some(id) }) => Ok(Inbound::RichToastRefused { id }),
            Err(richtoast::Refused { id: None }) => Err(Reject::BadPayload),
        };
    }
    if topic == topics.popup_show() {
        return match popup::parse(payload, clean) {
            Ok(r) => Ok(Inbound::Popup(Box::new(r))),
            Err(popup::Refused { id: Some(id) }) => Ok(Inbound::PopupRefused { id }),
            Err(popup::Refused { id: None }) => Err(Reject::BadPayload),
        };
    }
    if topic == topics.popup_update() {
        return popup::parse_update(payload)
            .map(Inbound::PopupUpdate)
            .ok_or(Reject::BadPayload);
    }
    if topic == topics.popup_feedback() {
        return popup::parse_feedback(payload, clean)
            .map(Inbound::PopupFeedback)
            .ok_or(Reject::BadPayload);
    }
    if topic == topics.settings_set() {
        return match managed::parse(payload) {
            Ok(r) => Ok(Inbound::SettingsSet(r)),
            Err(managed::Unreadable {
                revision: Some(revision),
            }) => Ok(Inbound::SettingsRefused { revision }),
            Err(managed::Unreadable { revision: None }) => Err(Reject::BadPayload),
        };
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
    if topic == topics.stats_request() {
        return parse_stats_request(payload);
    }
    if topic == topics.update_install() {
        return updaterequest::parse(payload)
            .map(|id| Inbound::UpdateInstall { id })
            .ok_or(Reject::BadPayload);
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

    /// #59: a statistics request is exact; anything else is ignored.
    #[test]
    fn stats_request() {
        let t = t();
        let topic = t.stats_request();
        let p = |b: &[u8]| parse_message(&t, &topic, b, false);
        let hour = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_second() / 3600;
        assert_eq!(
            p(br#"{"since":"2030-01-07T09:00:00Z"}"#),
            Ok(Inbound::StatsRequest {
                since_hour: hour("2030-01-07T09:00:00Z")
            })
        );
        // Another offset on a whole UTC hour is fine; a half-hour zone is not a whole hour.
        assert_eq!(
            p(br#"{"since":"2030-01-07T10:00:00+01:00"}"#),
            Ok(Inbound::StatsRequest {
                since_hour: hour("2030-01-07T09:00:00Z")
            })
        );
        assert_eq!(
            p(br#"{"since":"1970-01-01T00:00:00Z"}"#),
            Ok(Inbound::StatsRequest { since_hour: 0 })
        );
        for bad in [
            &br#"{"since":"2030-01-07T10:00:00+05:30"}"#[..],
            br#"{"since":"2030-01-07T09:30:00Z"}"#,
            br#"{"since":"2030-01-07T09:00:00.5Z"}"#,
            br#"{"since":"2030-01-07"}"#,
            br#"{"since":"yesterday"}"#,
            br#"{"since":1893999600}"#,
            br#"{"since":null}"#,
            br#"{"since":["2030-01-07T09:00:00Z"]}"#,
            br#"{"since":"2030-01-07T09:00:00Z","all":true}"#,
            br#"{"since":"2030-01-07T09:00:00Z","since":"2030-01-08T09:00:00Z"}"#,
            b"{}",
            b"[]",
            b"",
            b"null",
            b"\xff\xfe",
            br#"{"since":"2030-01-07T09:00:00Z""#,
            br#"{"since":"99999-01-07T09:00:00Z"}"#,
            br#"{"since":"2030-01-07T09:00:00[Europe/Amsterdam]"}"#,
        ] {
            assert_eq!(
                p(bad),
                Err(Reject::BadPayload),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let long = format!(
            r#"{{"since":"2030-01-07T09:00:00Z","pad":"{}"}}"#,
            "a".repeat(300)
        );
        assert_eq!(p(long.as_bytes()), Err(Reject::TooLarge));
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert_eq!(p(deep.as_bytes()), Err(Reject::TooLarge));
        // Only a live request counts.
        assert_eq!(
            parse_message(&t, &topic, br#"{"since":"2030-01-07T09:00:00Z"}"#, true),
            Err(Reject::Retained)
        );
    }

    /// #59 part 3: `settings/set` is live only, at most 4 KiB, and answered when its
    /// revision can be read.
    #[test]
    fn settings_set_topic() {
        let t = t();
        let topic = t.settings_set();
        assert_eq!(topic, "teamshalink/pc/settings/set");
        let limits = payload_limits(&t);
        assert_eq!(payload_limit(&limits, &topic), managed::MAX_SETTINGS_SET);
        let ok = br#"{"revision":2,"changes":{"ha_discovery":false}}"#;
        match parse(&t, &topic, ok) {
            Ok(Inbound::SettingsSet(r)) => {
                assert_eq!(r.revision, 2);
                assert_eq!(r.changes.len(), 1);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(parse_message(&t, &topic, ok, true), Err(Reject::Retained));
        assert_eq!(
            parse(&t, &topic, br#"{"revision":2,"changes":{},"x":1}"#),
            Ok(Inbound::SettingsRefused { revision: 2 })
        );
        assert_eq!(parse(&t, &topic, b"nonsense"), Err(Reject::BadPayload));
        let big = format!(
            r#"{{"revision":2,"changes":{{"ha_discovery":false}},"pad":"{}"}}"#,
            "a".repeat(managed::MAX_SETTINGS_SET)
        );
        assert_eq!(parse(&t, &topic, big.as_bytes()), Err(Reject::TooLarge));
    }

    /// #59: the rich toast has its own, larger limit; every other topic keeps 2 KiB.
    #[test]
    fn rich_toast_topic_and_limits() {
        let t = t();
        let topic = t.toast_rich();
        assert_eq!(topic, "teamshalink/pc/toast/rich");
        let limits = payload_limits(&t);
        assert_eq!(payload_limit(&limits, &topic), MAX_RICH_TOAST_PAYLOAD);
        assert_eq!(payload_limit(&limits, &t.toast_command()), MAX_PAYLOAD);
        assert_eq!(
            payload_limit(&limits, "teamshalink/other/toast/rich"),
            MAX_PAYLOAD
        );
        match parse(&t, &topic, br#"{"id":"a1","message":"hi"}"#) {
            Ok(Inbound::RichToast(r)) => assert_eq!(r.id, "a1"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse(&t, &topic, br#"{"id":"a1","message":"hi","exec":"x"}"#),
            Ok(Inbound::RichToastRefused { id: "a1".into() })
        );
        assert_eq!(parse(&t, &topic, b"hi"), Err(Reject::BadPayload));
        assert_eq!(
            parse_message(&t, &topic, br#"{"id":"a1","message":"hi"}"#, true),
            Err(Reject::Retained)
        );
        // A big payload is fine on the rich topic, not on the plain one.
        let big = format!(r#"{{"id":"a1","message":"{}"}}"#, "x".repeat(10_000));
        assert!(matches!(
            parse(&t, &topic, big.as_bytes()),
            Ok(Inbound::RichToast(_))
        ));
        assert_eq!(
            parse(&t, &t.toast_command(), big.as_bytes()),
            Err(Reject::TooLarge)
        );
        let huge = vec![b'a'; MAX_RICH_TOAST_PAYLOAD + 1];
        assert_eq!(parse(&t, &topic, &huge), Err(Reject::TooLarge));
        // The text is cleaned like a plain toast's.
        match parse(&t, &topic, br#"{"id":"a","message":"x\u202Ey"}"#) {
            Ok(Inbound::RichToast(r)) => assert_eq!(r.content.message, "xy"),
            other => panic!("{other:?}"),
        }
    }

    /// #94: an update request is live only and exact; nothing in it is a URL or a file.
    #[test]
    fn popup_feedback_topic() {
        let t = t();
        let topic = t.popup_feedback();
        let ok = br#"{"id":"a","button":"open","ok":true,"text":"Opened"}"#;
        assert!(matches!(
            parse_message(&t, &topic, ok, false),
            Ok(Inbound::PopupFeedback(f)) if f.id == "a" && f.button == "open" && f.ok
        ));
        // A message that waited on the broker never says that a door opened.
        assert_eq!(parse_message(&t, &topic, ok, true), Err(Reject::Retained));
        assert_eq!(
            parse_message(&t, &topic, &[b' '; MAX_FEEDBACK_PAYLOAD + 1], false),
            Err(Reject::TooLarge)
        );
        assert!(pre_limits(&t).iter().any(|(x, _)| *x == topic));
        assert!(t.subscriptions().contains(&topic));
    }

    #[test]
    fn popup_update_topic() {
        let t = t();
        let topic = t.popup_update();
        assert_eq!(topic, "teamshalink/pc/popup/update");
        let png = crate::core::toastimage::tests::png_of(2, 2, png::ColorType::Rgb);
        let ok = format!(
            r#"{{"id":"a","image":"{}"}}"#,
            crate::core::toastimage::tests::b64(&png)
        );
        assert!(matches!(
            parse_message(&t, &topic, ok.as_bytes(), false),
            Ok(Inbound::PopupUpdate(u)) if u.id == "a" && u.image == png
        ));
        // A picture that waited on the broker is never shown.
        assert_eq!(
            parse_message(&t, &topic, ok.as_bytes(), true),
            Err(Reject::Retained)
        );
        assert_eq!(
            parse_message(&t, &topic, b"{}", false),
            Err(Reject::BadPayload)
        );
        assert_eq!(
            parse_message(&t, &topic, &vec![b' '; MAX_UPDATE_PAYLOAD + 1], false),
            Err(Reject::TooLarge)
        );
        assert!(pre_limits(&t).iter().any(|(x, _)| *x == topic));
        assert!(t.subscriptions().contains(&topic));
    }

    #[test]
    fn popup_show_topic() {
        let t = t();
        let topic = t.popup_show();
        assert_eq!(topic, "teamshalink/pc/popup/show");
        assert_eq!(t.popup_result(), "teamshalink/pc/popup/result");
        assert!(t.subscriptions().contains(&topic));
        let img = super::super::toastimage::tests::b64(&super::super::toastimage::tests::png_of(
            2,
            2,
            png::ColorType::Rgb,
        ));
        let ok = format!(r#"{{"id":"p1","title":"Door\u202e","image":"{img}","width":400}}"#);
        match parse_message(&t, &topic, ok.as_bytes(), false) {
            Ok(Inbound::Popup(r)) => {
                assert_eq!((r.id.as_str(), r.width), ("p1", 400));
                // Bidi controls are cleaned out of the title like in a toast.
                assert_eq!(r.title.as_deref(), Some("Door"));
            }
            other => panic!("{other:?}"),
        }
        // A live command only.
        assert_eq!(
            parse_message(&t, &topic, ok.as_bytes(), true),
            Err(Reject::Retained)
        );
        assert_eq!(
            parse_message(&t, &topic, br#"{"id":"p1","image":"x","width":20}"#, false),
            Ok(Inbound::PopupRefused { id: "p1".into() })
        );
        assert_eq!(
            parse_message(&t, &topic, b"{}", false),
            Err(Reject::BadPayload)
        );
        // Its own payload limit, above the 2 KiB of other topics and the toast's 512 KiB,
        // and a pre-limit in the connection task.
        let limits = payload_limits(&t);
        assert_eq!(payload_limit(&limits, &topic), MAX_POPUP_PAYLOAD);
        const { assert!(MAX_POPUP_PAYLOAD > MAX_RICH_TOAST_PAYLOAD) };
        let big = vec![b' '; MAX_POPUP_PAYLOAD + 1];
        assert_eq!(parse(&t, &topic, &big), Err(Reject::TooLarge));
        assert!(pre_limits(&t).iter().any(|(x, _)| *x == topic));
    }

    #[test]
    fn update_install_topic() {
        let t = t();
        let topic = t.update_install();
        assert_eq!(topic, "teamshalink/pc/update/install");
        assert!(t.subscriptions().contains(&topic));
        assert_eq!(
            parse_message(&t, &topic, br#"{"id":"r1"}"#, false),
            Ok(Inbound::UpdateInstall { id: "r1".into() })
        );
        assert_eq!(
            parse_message(&t, &topic, br#"{"id":"r1"}"#, true),
            Err(Reject::Retained)
        );
        for bad in [
            &br#"{"id":"r1","url":"https://evil.example/a.exe"}"#[..],
            br#"{"id":"r1","version":"9.9.9"}"#,
            br#"{"id":"../x"}"#,
            b"ON",
            b"",
        ] {
            assert_eq!(parse(&t, &topic, bad), Err(Reject::BadPayload));
        }
        // Over the 2 KiB topic limit: refused before it is read.
        let big = vec![b' '; MAX_PAYLOAD + 1];
        assert_eq!(parse(&t, &topic, &big), Err(Reject::TooLarge));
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
