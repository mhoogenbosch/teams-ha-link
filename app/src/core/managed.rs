//! Managed settings (#59 part 3): the few settings the companion integration may read and
//! change over MQTT.
//!
//! Outbound on `teamshalink/<device_id>/settings/state` (retained):
//!
//! ```json
//! {"revision": 4, "remote_allowed": true, "ha_discovery": true,
//!  "home_gateways": ["aa:bb:cc:dd:ee:ff"]}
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
//! Only [`MANAGED_KEYS`] can be changed. Broker, credential and TLS settings are not in the
//! state and are refused like any other unknown key. A request is applied completely or not
//! at all, and only when its `revision` is the current one, so the integration never
//! overwrites a change it has not seen. `revision` in the result is the current revision
//! after the request.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, json};

use super::netgate::{self, normalize_mac};
use super::settings::{MAX_MACS, Settings};

/// Maximum `settings/set` payload (#59: 4 KiB).
pub const MAX_SETTINGS_SET: usize = 4096;
/// The settings Home Assistant may change.
pub const MANAGED_KEYS: &[&str] = &["ha_discovery", "home_gateways"];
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
        "home_gateways": s.home_gateway_macs,
    })
    .to_string()
}

/// The `settings/result` payload.
pub fn result_payload(revision: u64, errors: &BTreeMap<String, &'static str>) -> String {
    json!({"revision": revision, "ok": errors.is_empty(), "errors": errors}).to_string()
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

/// A validated change, ready to apply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub ha_discovery: Option<bool>,
    pub home_gateways: Option<Vec<String>>,
}

impl Change {
    /// Applies the change; returns whether anything differs.
    pub fn apply(&self, s: &mut Settings) -> bool {
        let before = s.clone();
        if let Some(on) = self.ha_discovery {
            s.ha_discovery = on;
        }
        if let Some(g) = &self.home_gateways {
            s.home_gateway_macs.clone_from(g);
        }
        s.managed_differs(&before)
    }
}

fn is_key_like(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= MAX_KEY
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Checks a request against the current settings. `current_gateways` are the gateways the
/// PC sees now: a new home list must still contain one of them, or the app would drop the
/// very connection Home Assistant needs to undo the change.
pub fn validate(
    req: &SetRequest,
    s: &Settings,
    current_gateways: &[String],
) -> Result<Change, BTreeMap<String, &'static str>> {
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
            "home_gateways" => match gateways(value) {
                Ok(list) if !netgate::is_home(current_gateways, &list) => {
                    errors.insert(key.clone(), "would_disconnect");
                }
                Ok(list) => change.home_gateways = Some(list),
                Err(reason) => {
                    errors.insert(key.clone(), reason);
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

/// A home-network list from Home Assistant: 1 to [`MAX_MACS`] valid MAC addresses,
/// normalised and without duplicates. An empty list (connect on every network) is refused.
fn gateways(v: &Value) -> Result<Vec<String>, &'static str> {
    let Value::Array(items) = v else {
        return Err("invalid");
    };
    if items.is_empty() {
        return Err("empty");
    }
    if items.len() > MAX_MACS {
        return Err("too_many");
    }
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let mac = item.as_str().and_then(normalize_mac).ok_or("invalid")?;
        if !out.contains(&mac) {
            out.push(mac);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "aa:bb:cc:dd:ee:ff";

    fn settings() -> Settings {
        Settings {
            home_gateway_macs: vec![HOME.into()],
            settings_revision: 4,
            ..Settings::default()
        }
    }

    fn here() -> Vec<String> {
        vec![HOME.into()]
    }

    fn req(json: &str) -> SetRequest {
        parse(json.as_bytes()).unwrap()
    }

    fn check(json: &str) -> Result<Change, BTreeMap<String, &'static str>> {
        validate(&req(json), &settings(), &here())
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
        let v: Value = serde_json::from_str(&state_payload(&s)).unwrap();
        assert_eq!(
            v,
            json!({"revision": 4, "remote_allowed": true, "ha_discovery": true,
                   "home_gateways": [HOME]})
        );
    }

    #[test]
    fn valid_changes() {
        assert_eq!(
            check(r#"{"revision":4,"changes":{"ha_discovery":false}}"#),
            Ok(Change {
                ha_discovery: Some(false),
                home_gateways: None
            })
        );
        // Normalised, duplicates removed, the current gateway still in the list.
        assert_eq!(
            check(
                r#"{"revision":4,"changes":{"home_gateways":["AA-BB-CC-DD-EE-FF","11:22:33:44:55:66","aa:bb:cc:dd:ee:ff"]}}"#
            ),
            Ok(Change {
                ha_discovery: None,
                home_gateways: Some(vec![HOME.into(), "11:22:33:44:55:66".into()])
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
        assert_eq!(
            check(r#"{"revision":4,"changes":{"home_gateways":[]}}"#),
            Err(errs(&[("home_gateways", "empty")]))
        );
        assert_eq!(
            check(r#"{"revision":4,"changes":{"home_gateways":["11:22:33:44:55:66"]}}"#),
            Err(errs(&[("home_gateways", "would_disconnect")]))
        );
        assert_eq!(
            check(r#"{"revision":4,"changes":{"home_gateways":["zz"]}}"#),
            Err(errs(&[("home_gateways", "invalid")]))
        );
        assert_eq!(
            check(r#"{"revision":4,"changes":{"home_gateways":"aa:bb:cc:dd:ee:ff"}}"#),
            Err(errs(&[("home_gateways", "invalid")]))
        );
        let many: Vec<String> = (0..=MAX_MACS)
            .map(|i| format!("aa:bb:cc:dd:ee:{i:02x}"))
            .collect();
        let j = json!({"revision": 4, "changes": {"home_gateways": many}}).to_string();
        assert_eq!(check(&j), Err(errs(&[("home_gateways", "too_many")])));
        // Broker, credentials and TLS are never manageable; one bad key refuses everything.
        for key in [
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
                &s,
                &here()
            ),
            Err(errs(&[("request", "remote_disabled")]))
        );
    }

    #[test]
    fn unknown_gateway_refuses_a_new_list() {
        assert_eq!(
            validate(
                &req(r#"{"revision":4,"changes":{"home_gateways":["aa:bb:cc:dd:ee:ff"]}}"#),
                &settings(),
                &[]
            ),
            Err(errs(&[("home_gateways", "would_disconnect")]))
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
        let c = Change {
            ha_discovery: Some(true),
            home_gateways: None,
        };
        assert!(!c.apply(&mut s));
        let c = Change {
            ha_discovery: Some(false),
            home_gateways: None,
        };
        assert!(c.apply(&mut s));
        assert!(!s.ha_discovery);
    }

    #[test]
    fn result_layout() {
        let v: Value = serde_json::from_str(&result_payload(5, &BTreeMap::new())).unwrap();
        assert_eq!(v, json!({"revision": 5, "ok": true, "errors": {}}));
        let v: Value =
            serde_json::from_str(&result_payload(4, &errs(&[("revision", "stale")]))).unwrap();
        assert_eq!(
            v,
            json!({"revision": 4, "ok": false, "errors": {"revision": "stale"}})
        );
    }
}
