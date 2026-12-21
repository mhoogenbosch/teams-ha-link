//! Managed settings (#59 part 3): the one setting the companion integration may read and
//! change over MQTT, `ha_discovery` (#70).
//!
//! Outbound on `teamshalink/<device_id>/settings/state` (retained):
//!
//! ```json
//! {"revision": 4, "remote_allowed": true, "ha_discovery": true}
//! ```
//!
//! Inbound on `teamshalink/<device_id>/settings/set` (live only, at most
//! [`MAX_SETTINGS_SET`] bytes):
//!
//! ```json
//! {"revision": 4, "changes": {"ha_discovery": false}}
//! ```
//!
//! Outbound on `teamshalink/<device_id>/settings/result` (not retained):
//!
//! ```json
//! {"revision": 5, "ok": true, "errors": {}}
//! ```
//!
//! Only [`MANAGED_KEYS`] can be changed. Broker, credential, TLS and home-network settings
//! are not in the state and are refused like any other key (`not_allowed`). A valid request
//! is only applied after the user allows it on the PC (a toast with "Allow" / "Decline");
//! until then the answer is `pending`, afterwards `declined` or the applied result. It is
//! applied completely or not at all, and only while its `revision` is still the current one,
//! so the integration never overwrites a change it has not seen. `revision` in the result is
//! the current revision after the request.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, json};

use super::settings::Settings;

/// Maximum `settings/set` payload (#59: 4 KiB).
pub const MAX_SETTINGS_SET: usize = 4096;
/// The settings Home Assistant may change. The home networks are not among them, and their
/// MAC addresses never go to the broker (#72 review).
pub const MANAGED_KEYS: &[&str] = &["ha_discovery"];
/// At most this many keys in `changes`; more is refused as a whole.
const MAX_CHANGES: usize = 8;
/// An unknown key is named in the answer only if it looks like a setting name.
const MAX_KEY: usize = 32;

/// The retained `settings/state` payload: never broker, credential or TLS settings.
pub fn state_payload(s: &Settings) -> String {
    json!({
        "revision": s.settings_revision,
        "remote_allowed": s.remote_settings,
        "ha_discovery": s.ha_discovery,
    })
    .to_string()
}

/// The `settings/result` payload.
pub fn result_payload(revision: u64, errors: &BTreeMap<String, &'static str>) -> String {
    json!({"revision": revision, "ok": errors.is_empty(), "errors": errors}).to_string()
}

/// A `settings/result` payload for a refusal of the whole request, such as `pending`, `busy`,
/// `declined` or `remote_disabled`.
pub fn request_result(revision: u64, reason: &'static str) -> String {
    let mut errors = BTreeMap::new();
    errors.insert("request".to_owned(), reason);
    result_payload(revision, &errors)
}

/// A syntactically valid `settings/set` request; the values are checked by [`validate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetRequest {
    pub revision: u64,
    pub changes: Vec<(String, Value)>,
}

/// A request that could not be read. Holds its `revision` if that was readable, so the app
/// can still answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub revision: Option<u64>,
}

/// The keys of `changes` in their order, refusing duplicates (`serde_json` would keep the
/// last one silently).
struct Changes(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Changes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Changes;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of settings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Changes, A::Error> {
                let mut out: Vec<(String, Value)> = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, Value>()? {
                    if out.len() >= MAX_CHANGES {
                        return Err(serde::de::Error::custom("too many changes"));
                    }
                    if out.iter().any(|(seen, _)| *seen == k) {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    out.push((k, v));
                }
                Ok(Changes(out))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetJson {
    revision: u64,
    changes: Changes,
}

/// Parses a `settings/set` payload strictly (size checked by the caller).
pub fn parse(payload: &[u8]) -> Result<SetRequest, Unreadable> {
    match serde_json::from_slice::<SetJson>(payload) {
        Ok(j) => Ok(SetRequest {
            revision: j.revision,
            changes: j.changes.0,
        }),
        Err(_) => Err(Unreadable {
            revision: serde_json::from_slice::<Value>(payload)
                .ok()
                .and_then(|v| v.get("revision")?.as_u64()),
        }),
    }
}

/// A validated change, ready to confirm and apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub ha_discovery: Option<bool>,
}

impl Change {
    /// Whether applying it would change `s`.
    pub fn differs(&self, s: &Settings) -> bool {
        self.ha_discovery.is_some_and(|on| on != s.ha_discovery)
    }

    /// Applies the change; returns whether anything differs.
    pub fn apply(&self, s: &mut Settings) -> bool {
        let differs = self.differs(s);
        if let Some(on) = self.ha_discovery {
            s.ha_discovery = on;
        }
        differs
    }
}

fn is_key_like(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= MAX_KEY
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Checks a request against the current settings.
pub fn validate(req: &SetRequest, s: &Settings) -> Result<Change, BTreeMap<String, &'static str>> {
    let mut errors = BTreeMap::new();
    if !s.remote_settings {
        errors.insert("request".to_owned(), "remote_disabled");
        return Err(errors);
    }
    if req.revision != s.settings_revision {
        errors.insert("revision".to_owned(), "stale");
        return Err(errors);
    }
    if req.changes.is_empty() {
        errors.insert("changes".to_owned(), "empty");
        return Err(errors);
    }
    let mut change = Change::default();
    for (key, value) in &req.changes {
        match key.as_str() {
            "ha_discovery" => match value {
                Value::Bool(b) => change.ha_discovery = Some(*b),
                _ => {
                    errors.insert(key.clone(), "invalid");
                }
            },
            k if is_key_like(k) => {
                errors.insert(key.clone(), "not_allowed");
            }
            _ => {
                errors.clear();
                errors.insert("changes".to_owned(), "invalid");
                return Err(errors);
            }
        }
    }
    if errors.is_empty() {
        Ok(change)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            home_gateway_macs: vec!["aa:bb:cc:dd:ee:ff".into()],
            settings_revision: 4,
            ..Settings::default()
        }
    }

    fn req(json: &str) -> SetRequest {
        parse(json.as_bytes()).unwrap()
    }

    fn check(json: &str) -> Result<Change, BTreeMap<String, &'static str>> {
        validate(&req(json), &settings())
    }

    fn errs(pairs: &[(&str, &'static str)]) -> BTreeMap<String, &'static str> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn state_holds_only_managed_settings() {
        let mut s = settings();
        s.broker_host = "broker.example".into();
        s.username = "user".into();
        s.password_protected = "abcdef".into();
        s.cert_pin = "ab".repeat(32);
        s.ca_file = r"C:\ca.pem".into();
        let p = state_payload(&s);
        let v: Value = serde_json::from_str(&p).unwrap();
        assert_eq!(
            v,
            json!({"revision": 4, "remote_allowed": true, "ha_discovery": true})
        );
        // The home network's MAC address never goes to the broker.
        assert!(!p.contains("aa:bb"));
    }

    #[test]
    fn valid_change() {
        assert_eq!(
            check(r#"{"revision":4,"changes":{"ha_discovery":false}}"#),
            Ok(Change {
                ha_discovery: Some(false)
            })
        );
    }

    #[test]
    fn refused_changes() {
        assert_eq!(
            check(r#"{"revision":3,"changes":{"ha_discovery":false}}"#),
            Err(errs(&[("revision", "stale")]))
        );
        assert_eq!(
            check(r#"{"revision":4,"changes":{}}"#),
            Err(errs(&[("changes", "empty")]))
        );
        assert_eq!(
            check(r#"{"revision":4,"changes":{"ha_discovery":"false"}}"#),
            Err(errs(&[("ha_discovery", "invalid")]))
        );
        // Broker, credentials, TLS and the home networks are never manageable; one bad key
        // refuses everything.
        for key in [
            "home_gateways",
            "home_gateway_macs",
            "broker_host",
            "broker_port",
            "username",
            "password_protected",
            "allow_self_signed",
            "cert_pin",
            "ca_file",
            "transport",
            "remote_settings",
            "settings_revision",
            "device_id",
        ] {
            let j = format!(r#"{{"revision":4,"changes":{{"ha_discovery":false,"{key}":"x"}}}}"#);
            assert_eq!(check(&j), Err(errs(&[(key, "not_allowed")])), "{key}");
        }
        // A key that does not look like a setting is not echoed back.
        assert_eq!(
            check(r#"{"revision":4,"changes":{"<b>\u202e":1}}"#),
            Err(errs(&[("changes", "invalid")]))
        );
        let long = format!(r#"{{"revision":4,"changes":{{"{}":1}}}}"#, "a".repeat(33));
        assert_eq!(check(&long), Err(errs(&[("changes", "invalid")])));
    }

    #[test]
    fn remote_management_off_refuses_everything() {
        let s = Settings {
            remote_settings: false,
            ..settings()
        };
        assert_eq!(
            validate(
                &req(r#"{"revision":4,"changes":{"ha_discovery":false}}"#),
                &s
            ),
            Err(errs(&[("request", "remote_disabled")]))
        );
    }

    #[test]
    fn hostile_payloads() {
        for bad in [
            &b""[..],
            b"null",
            b"[]",
            b"{}",
            b"\xff\xfe",
            br#"{"revision":4}"#,
            br#"{"changes":{}}"#,
            br#"{"revision":-1,"changes":{}}"#,
            br#"{"revision":4.5,"changes":{}}"#,
            br#"{"revision":"4","changes":{}}"#,
            br#"{"revision":4,"changes":[]}"#,
            br#"{"revision":4,"changes":{},"extra":1}"#,
            br#"{"revision":4,"revision":5,"changes":{}}"#,
            br#"{"revision":4,"changes":{"ha_discovery":true,"ha_discovery":false}}"#,
            br#"{"revision":4,"changes":{"a":1,"b":1,"c":1,"d":1,"e":1,"f":1,"g":1,"h":1,"i":1}}"#,
            br#"{"revision":4,"changes":{"ha_discovery":false}"#,
        ] {
            assert!(parse(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        let deep = format!(
            r#"{{"revision":4,"changes":{{"ha_discovery":{}{}}}}}"#,
            "[".repeat(200),
            "]".repeat(200)
        );
        assert!(parse(deep.as_bytes()).is_err());
        // The revision is still read when it can be, so the app can answer.
        assert_eq!(
            parse(br#"{"revision":4,"changes":{},"extra":1}"#),
            Err(Unreadable { revision: Some(4) })
        );
        assert_eq!(parse(b"{}"), Err(Unreadable { revision: None }));
    }

    #[test]
    fn apply_reports_a_difference() {
        let mut s = settings();
        let same = Change {
            ha_discovery: Some(true),
        };
        assert!(!same.differs(&s));
        assert!(!same.apply(&mut s));
        let off = Change {
            ha_discovery: Some(false),
        };
        assert!(off.differs(&s));
        assert!(off.apply(&mut s));
        assert!(!s.ha_discovery);
    }

    #[test]
    fn result_layout() {
        let v: Value = serde_json::from_str(&result_payload(5, &BTreeMap::new())).unwrap();
        assert_eq!(v, json!({"revision": 5, "ok": true, "errors": {}}));
        let v: Value = serde_json::from_str(&request_result(4, "pending")).unwrap();
        assert_eq!(
            v,
            json!({"revision": 4, "ok": false, "errors": {"request": "pending"}})
        );
    }
}
