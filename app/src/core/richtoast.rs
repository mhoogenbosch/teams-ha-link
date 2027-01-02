//! Rich toasts: a toast with an image and up to three buttons, whose outcome goes back to
//! Home Assistant (#59 part 2, #1).
//!
//! Inbound on `teamshalink/<device_id>/toast/rich` (live only, at most
//! [`MAX_RICH_TOAST_PAYLOAD`] bytes):
//!
//! ```json
//! {"id": "3f2b…", "title": "Doorbell", "message": "Someone is at the door",
//!  "image": "<base64 PNG or JPEG>", "buttons": [{"id": "open", "title": "Open door"}],
//!  "timeout": 30}
//! ```
//!
//! Outbound on `teamshalink/<device_id>/toast/result` (not retained):
//!
//! ```json
//! {"id": "3f2b…", "button": "open", "reason": "clicked", "elapsed_ms": 4210}
//! ```
//!
//! * `id`: 1–64 of `A-Z a-z 0-9 _ -`; only used to match the answer, never shown.
//! * `title` (optional) and `message` (required) are cleaned like a plain toast.
//! * `buttons`: at most 3, each `id` of 1–32 `a-z 0-9 _`, unique, and a `title` of 1–40
//!   characters. A click sends only the button id back: nothing runs on the PC.
//! * `timeout`: whole seconds, 5–300, default 30. The toast then disappears and the answer
//!   is `timeout`.
//! * `reason`: `clicked` (a button, or the toast itself with `button` null), `dismissed` (the
//!   user closed it), `timeout`, `suppressed` (not shown: notifications are off, too many
//!   toasts, or Windows refused it), `duplicate` (a toast with this `id` is still waiting; that
//!   one answers later, so the companion ignores this answer) or `invalid` (the request had a
//!   valid `id` but was refused, for example an image that is not a PNG or JPEG).
//! * `elapsed_ms`: only with `clicked`. How long after the request came in the user clicked,
//!   so the companion can refuse a click that was stuck on the network ([`click_payload`]).
//! * Answers without a toast (`suppressed`, `duplicate`, `invalid`) are rate limited, so a
//!   flood of bad requests cannot make the app flood `toast/result`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::toast::ToastContent;
use super::toastimage;

/// Maximum `toast/rich` payload: the image plus its JSON (#59, SPEC: 512 KiB).
pub const MAX_RICH_TOAST_PAYLOAD: usize = 512 * 1024;
/// Rich toasts that can wait for an answer at the same time.
pub const MAX_PENDING: usize = 5;
pub const MAX_BUTTONS: usize = 3;
const MAX_ID: usize = 64;
const MAX_BUTTON_ID: usize = 32;
pub const MAX_BUTTON_TITLE_CHARS: usize = 40;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const MIN_TIMEOUT_SECS: u64 = 5;
pub const MAX_TIMEOUT_SECS: u64 = 300;

/// One button: its id goes back to Home Assistant, its title is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub id: String,
    pub title: String,
}

/// A validated rich toast request. The image is still the received file; it is decoded and
/// re-encoded with [`toastimage::sanitize`] before it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichToast {
    pub id: String,
    pub content: ToastContent,
    pub image: Option<Vec<u8>>,
    pub buttons: Vec<Button>,
    pub timeout: Duration,
    /// When the request came in. It stays the same while the toast is held back during
    /// screen sharing or its image is checked: all of that is no delay of the click.
    pub received: Instant,
}

/// Why a rich toast ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Clicked,
    Dismissed,
    Timeout,
    Suppressed,
    Invalid,
    /// A toast with the same `id` is still waiting (#71 review).
    Duplicate,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Clicked => "clicked",
            Reason::Dismissed => "dismissed",
            Reason::Timeout => "timeout",
            Reason::Suppressed => "suppressed",
            Reason::Invalid => "invalid",
            Reason::Duplicate => "duplicate",
        }
    }
}

/// What Windows reported about a shown rich toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Clicked: the button index, or `None` for the toast itself.
    Activated(Option<u8>),
    /// Closed by the user.
    Dismissed,
    /// Windows could not show it.
    Failed,
}

/// A rich toast refused by [`parse`]. `id` is set when the request had a valid id, so the
/// companion can be told (`invalid`) instead of waiting for its timeout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonJson {
    id: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RichJson {
    id: String,
    #[serde(default)]
    title: Option<String>,
    message: String,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    buttons: Vec<ButtonJson>,
    #[serde(default)]
    timeout: Option<u64>,
}

/// True for a valid request id: 1–64 of `A-Z a-z 0-9 _ -`.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(super) fn valid_button_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_BUTTON_ID
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Parses a `toast/rich` payload (size already checked by the caller). `clean` is the text
/// cleaner of plain toasts (control and bidi characters out, length capped).
pub fn parse(
    payload: &[u8],
    clean: impl Fn(&str, usize) -> String,
    max_title: usize,
    max_message: usize,
) -> Result<RichToast, Refused> {
    if payload.len() > MAX_RICH_TOAST_PAYLOAD {
        return Err(Refused { id: None });
    }
    // First only the id, loosely, so a refused request can still be answered.
    let value: serde_json::Value =
        serde_json::from_slice(payload).map_err(|_| Refused { id: None })?;
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| valid_id(s))
        .map(str::to_owned);
    let refused = || Refused { id: id.clone() };
    let j: RichJson = serde_json::from_value(value).map_err(|_| refused())?;
    if !valid_id(&j.id) {
        return Err(refused());
    }
    let title = j
        .title
        .map(|t| clean(&t, max_title))
        .filter(|t| !t.is_empty());
    let message = clean(&j.message, max_message);
    if message.is_empty() {
        return Err(refused());
    }
    if j.buttons.len() > MAX_BUTTONS {
        return Err(refused());
    }
    let mut buttons: Vec<Button> = Vec::with_capacity(j.buttons.len());
    for b in j.buttons {
        let title = clean(&b.title, MAX_BUTTON_TITLE_CHARS).replace('\n', " ");
        if !valid_button_id(&b.id) || title.is_empty() || buttons.iter().any(|x| x.id == b.id) {
            return Err(refused());
        }
        buttons.push(Button { id: b.id, title });
    }
    let timeout = match j.timeout {
        None => DEFAULT_TIMEOUT,
        Some(s) if (MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&s) => Duration::from_secs(s),
        Some(_) => return Err(refused()),
    };
    let image = match j.image {
        None => None,
        Some(b64) => Some(toastimage::decode_base64(&b64).map_err(|_| refused())?),
    };
    Ok(RichToast {
        id: j.id,
        content: ToastContent { title, message },
        image,
        buttons,
        timeout,
        received: Instant::now(),
    })
}

/// A time as the whole milliseconds of `elapsed_ms`, for a toast and a camera popup.
pub(super) fn whole_ms(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// The `toast/result` payload of a click, `elapsed` after the request came in: on a button,
/// or on the toast itself. `elapsed_ms` has the same meaning as in
/// [`popup::click_payload`](super::popup::click_payload): what the companion measures between
/// sending the request and getting the click, minus this, is how long both were on their way.
pub fn click_payload(id: &str, button: Option<&str>, elapsed: Duration) -> String {
    json!({
        "id": id,
        "button": button,
        "reason": Reason::Clicked.as_str(),
        "elapsed_ms": whole_ms(elapsed),
    })
    .to_string()
}

/// The `toast/result` payload of a toast that ended without a click.
pub fn result_payload(id: &str, reason: Reason) -> String {
    json!({ "id": id, "button": null, "reason": reason.as_str() }).to_string()
}

/// The `arguments` of the toast itself and of button `i`. Fixed strings: the button ids
/// from MQTT never reach Windows, only their index.
pub const BODY_ARGUMENT: &str = "thl;body";
pub fn button_argument(i: usize) -> String {
    format!("thl;button;{i}")
}

/// Reads the activation arguments back: `Some(None)` for the toast itself, `Some(Some(i))`
/// for button `i`, `None` for anything else.
pub fn parse_activation(args: &str) -> Option<Option<u8>> {
    if args == BODY_ARGUMENT {
        return Some(None);
    }
    let i: u8 = args.strip_prefix("thl;button;")?.parse().ok()?;
    (usize::from(i) < MAX_BUTTONS && args == button_argument(usize::from(i))).then_some(Some(i))
}

/// A shown rich toast waiting for its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: String,
    pub buttons: Vec<String>,
    /// [`RichToast::received`].
    pub received: Instant,
    pub deadline: Instant,
    /// The PNG written for it, removed when it ends.
    pub image: Option<std::path::PathBuf>,
}

/// The rich toasts waiting for an outcome, by serial number.
#[derive(Debug, Default)]
pub struct Tracker {
    next: u64,
    pending: BTreeMap<u64, Pending>,
}

impl Tracker {
    /// A fresh serial number for the next toast.
    pub fn next_serial(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        self.next
    }

    pub fn is_full(&self) -> bool {
        self.pending.len() >= MAX_PENDING
    }

    /// When the request with this id came in.
    #[cfg(test)]
    pub fn received(&self, id: &str) -> Option<Instant> {
        Some(self.pending.values().find(|p| p.id == id)?.received)
    }

    /// Whether a toast with this request id is still waiting.
    pub fn has_id(&self, id: &str) -> bool {
        self.pending.values().any(|p| p.id == id)
    }

    pub fn insert(&mut self, serial: u64, p: Pending) {
        self.pending.insert(serial, p);
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Ends toast `serial` with what Windows reported `at` that moment. Returns it with the
    /// answer for Home Assistant, or `None` when it already ended (a late or repeated event).
    pub fn finish(
        &mut self,
        serial: u64,
        outcome: Outcome,
        at: Instant,
    ) -> Option<(Pending, String)> {
        let p = self.pending.remove(&serial)?;
        let payload = match outcome {
            Outcome::Activated(i) => {
                // An index we never gave out counts as a click on the toast itself.
                let button = i.and_then(|i| p.buttons.get(usize::from(i)));
                let elapsed = at.saturating_duration_since(p.received);
                click_payload(&p.id, button.map(String::as_str), elapsed)
            }
            Outcome::Dismissed => result_payload(&p.id, Reason::Dismissed),
            Outcome::Failed => result_payload(&p.id, Reason::Suppressed),
        };
        Some((p, payload))
    }

    /// Removes the toasts whose time is up, with their `timeout` answer.
    pub fn expire(&mut self, now: Instant) -> Vec<(u64, Pending, String)> {
        let due: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| now >= p.deadline)
            .map(|(s, _)| *s)
            .collect();
        due.into_iter()
            .filter_map(|s| {
                let p = self.pending.remove(&s)?;
                let payload = result_payload(&p.id, Reason::Timeout);
                Some((s, p, payload))
            })
            .collect()
    }

    /// Removes every waiting toast (shutdown, Remove app data).
    pub fn drain(&mut self) -> Vec<(u64, Pending)> {
        std::mem::take(&mut self.pending).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::toastimage::tests::{b64, png_of};
    use super::*;

    fn clean(s: &str, max: usize) -> String {
        s.chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .take(max)
            .collect::<String>()
            .trim()
            .to_owned()
    }

    fn p(payload: &str) -> Result<RichToast, Refused> {
        parse(payload.as_bytes(), clean, 120, 1000)
    }

    #[test]
    fn full_request() {
        let img = b64(&png_of(2, 2, png::ColorType::Rgb));
        let t = p(&format!(
            r#"{{"id":"3f2b-9A_x","title":"Door","message":"Someone rang","image":"{img}",
                "buttons":[{{"id":"open","title":"Open door"}},{{"id":"ignore","title":"Ignore"}}],
                "timeout":60}}"#
        ))
        .unwrap();
        assert_eq!(t.id, "3f2b-9A_x");
        assert_eq!(t.content.title.as_deref(), Some("Door"));
        assert_eq!(t.content.message, "Someone rang");
        assert!(t.image.as_ref().unwrap().starts_with(b"\x89PNG"));
        assert_eq!(t.buttons.len(), 2);
        assert_eq!(
            t.buttons[0],
            Button {
                id: "open".into(),
                title: "Open door".into()
            }
        );
        assert_eq!(t.timeout, Duration::from_secs(60));
    }

    #[test]
    fn minimal_request_gets_defaults() {
        let t = p(r#"{"id":"a","message":"m"}"#).unwrap();
        assert_eq!(t.content.title, None);
        assert!(t.image.is_none() && t.buttons.is_empty());
        assert_eq!(t.timeout, DEFAULT_TIMEOUT);
        // Explicit nulls and empty lists are the same as leaving them out.
        let t =
            p(r#"{"id":"a","message":"m","title":null,"image":null,"buttons":[],"timeout":null}"#)
                .unwrap();
        assert_eq!(t.timeout, DEFAULT_TIMEOUT);
    }

    #[test]
    fn refused_requests_say_their_id_when_it_is_valid() {
        let with_id = Refused {
            id: Some("x1".into()),
        };
        let without = Refused { id: None };
        for (payload, want) in [
            // Unknown fields, at the top and in a button.
            (r#"{"id":"x1","message":"m","launch":"calc.exe"}"#, &with_id),
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"a","title":"A","url":"http://x"}]}"#,
                &with_id,
            ),
            // Bad buttons: too many, bad id, duplicate, empty title, wrong type.
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"a","title":"A"},{"id":"b","title":"B"},{"id":"c","title":"C"},{"id":"d","title":"D"}]}"#,
                &with_id,
            ),
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"Open","title":"A"}]}"#,
                &with_id,
            ),
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"a;b","title":"A"}]}"#,
                &with_id,
            ),
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"a","title":"A"},{"id":"a","title":"B"}]}"#,
                &with_id,
            ),
            (
                r#"{"id":"x1","message":"m","buttons":[{"id":"a","title":"  "}]}"#,
                &with_id,
            ),
            (
                r#"{"id":"x1","message":"m","buttons":{"id":"a","title":"A"}}"#,
                &with_id,
            ),
            // Timeout out of range or not a whole number.
            (r#"{"id":"x1","message":"m","timeout":4}"#, &with_id),
            (r#"{"id":"x1","message":"m","timeout":301}"#, &with_id),
            (r#"{"id":"x1","message":"m","timeout":-1}"#, &with_id),
            (r#"{"id":"x1","message":"m","timeout":30.5}"#, &with_id),
            (r#"{"id":"x1","message":"m","timeout":"30"}"#, &with_id),
            // Image that is no base64.
            (
                r#"{"id":"x1","message":"m","image":"not base64!"}"#,
                &with_id,
            ),
            (r#"{"id":"x1","message":"m","image":42}"#, &with_id),
            // No or empty message.
            (r#"{"id":"x1"}"#, &with_id),
            (r#"{"id":"x1","message":" \u0007 "}"#, &with_id),
            // No usable id.
            (r#"{"message":"m"}"#, &without),
            (r#"{"id":"","message":"m"}"#, &without),
            (r#"{"id":"a b","message":"m"}"#, &without),
            (r#"{"id":"../x","message":"m"}"#, &without),
            (r#"{"id":5,"message":"m"}"#, &without),
            ("[1,2]", &without),
            ("not json", &without),
            ("", &without),
        ] {
            assert_eq!(&p(payload).unwrap_err(), want, "{payload}");
        }
        let long_id = format!(r#"{{"id":"{}","message":"m"}}"#, "a".repeat(65));
        assert_eq!(p(&long_id).unwrap_err(), without);
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert_eq!(p(&deep).unwrap_err(), without);
        let big = vec![b' '; MAX_RICH_TOAST_PAYLOAD + 1];
        assert_eq!(parse(&big, clean, 120, 1000).unwrap_err(), without);
    }

    #[test]
    fn text_is_cleaned_and_capped() {
        let t = p(&format!(
            r#"{{"id":"a","title":"{}","message":"x\u0007y","buttons":[{{"id":"a","title":"{}"}}]}}"#,
            "t".repeat(500),
            "b\\nc".repeat(30)
        ))
        .unwrap();
        assert_eq!(t.content.title.unwrap().chars().count(), 120);
        assert_eq!(t.content.message, "xy");
        assert_eq!(t.buttons[0].title.chars().count(), 40);
        assert!(!t.buttons[0].title.contains('\n'));
    }

    #[test]
    fn activation_arguments_round_trip() {
        assert_eq!(parse_activation(BODY_ARGUMENT), Some(None));
        for i in 0..MAX_BUTTONS {
            assert_eq!(parse_activation(&button_argument(i)), Some(Some(i as u8)));
        }
        for bad in [
            "",
            "thl;button;3",
            "thl;button;01",
            "thl;button;-1",
            "thl;button;",
            "x",
            "thl;button;255",
        ] {
            assert_eq!(parse_activation(bad), None, "{bad}");
        }
    }

    #[test]
    fn tracker_answers_once() {
        let mut tr = Tracker::default();
        let now = Instant::now();
        let s1 = tr.next_serial();
        tr.insert(
            s1,
            Pending {
                id: "a".into(),
                buttons: vec!["open".into(), "ignore".into()],
                received: now,
                deadline: now + DEFAULT_TIMEOUT,
                image: None,
            },
        );
        assert!(tr.has_id("a") && !tr.has_id("b"));
        let (_, payload) = tr
            .finish(
                s1,
                Outcome::Activated(Some(1)),
                now + Duration::from_millis(4210),
            )
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            v,
            json!({"id": "a", "button": "ignore", "reason": "clicked", "elapsed_ms": 4210})
        );
        // A second event for the same toast is ignored.
        assert!(tr.finish(s1, Outcome::Dismissed, now).is_none());
        // Other outcomes.
        for (outcome, want) in [
            (
                Outcome::Activated(None),
                json!({"id": "b", "button": null, "reason": "clicked", "elapsed_ms": 0}),
            ),
            (
                Outcome::Activated(Some(2)),
                json!({"id": "b", "button": null, "reason": "clicked", "elapsed_ms": 0}),
            ),
            (
                Outcome::Dismissed,
                json!({"id": "b", "button": null, "reason": "dismissed"}),
            ),
            (
                Outcome::Failed,
                json!({"id": "b", "button": null, "reason": "suppressed"}),
            ),
        ] {
            let s = tr.next_serial();
            tr.insert(
                s,
                Pending {
                    id: "b".into(),
                    buttons: vec!["x".into()],
                    received: now,
                    deadline: now,
                    image: None,
                },
            );
            let (_, payload) = tr.finish(s, outcome, now).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
                want
            );
        }
    }

    #[test]
    fn tracker_times_out_and_is_bounded() {
        let mut tr = Tracker::default();
        let now = Instant::now();
        for i in 0..MAX_PENDING {
            let s = tr.next_serial();
            tr.insert(
                s,
                Pending {
                    id: format!("t{i}"),
                    buttons: vec![],
                    received: now,
                    deadline: now + Duration::from_secs(i as u64),
                    image: None,
                },
            );
        }
        assert!(tr.is_full());
        let gone = tr.expire(now + Duration::from_millis(1500));
        assert_eq!(gone.len(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&gone[0].2).unwrap(),
            json!({"id": "t0", "button": null, "reason": "timeout"})
        );
        assert!(!tr.is_full());
        assert_eq!(tr.drain().len(), MAX_PENDING - 2);
        assert!(tr.is_empty());
    }

    #[test]
    fn reasons_are_the_documented_strings() {
        let all = [
            Reason::Clicked,
            Reason::Dismissed,
            Reason::Timeout,
            Reason::Suppressed,
            Reason::Invalid,
            Reason::Duplicate,
        ];
        let names: Vec<_> = all.iter().map(|r| r.as_str()).collect();
        assert_eq!(
            names,
            [
                "clicked",
                "dismissed",
                "timeout",
                "suppressed",
                "invalid",
                "duplicate"
            ]
        );
        let v: serde_json::Value =
            serde_json::from_str(&result_payload("i", Reason::Invalid)).unwrap();
        assert_eq!(v, json!({"id": "i", "button": null, "reason": "invalid"}));
    }
}
