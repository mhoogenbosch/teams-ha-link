//! Home Assistant asks the app to look for an update (#94, protocol 2 capability
//! `update_install`).
//!
//! Inbound on `teamshalink/<device_id>/update/install` (live only, at most
//! [`MAX_UPDATE_REQUEST`] bytes):
//!
//! ```json
//! {"id": "<request id>"}
//! ```
//!
//! Outbound on `teamshalink/<device_id>/update/result` (not retained):
//!
//! ```json
//! {"id": "<request id>", "result": "waiting", "reason": null, "version": "0.3.0"}
//! ```
//!
//! The request carries nothing but its id: no URL, path, file or version. The app always
//! asks GitHub itself and downloads and verifies exactly as its own automatic check does;
//! the request can only make that check happen now. What follows depends on the app's
//! `update_mode`, which MQTT cannot change ([`super::update::Updater`]):
//!
//! * `auto`: the check runs now; a verified update still waits for a quiet moment (never
//!   during a meeting or call), answered `waiting`.
//! * `ask`: the check runs now; a verified update shows the Install/Later question on the
//!   PC, answered `asked`. Only the user's Install installs.
//! * `off`: refused, answered `disabled`.
//!
//! Every request gets one final answer; a request that starts a check first gets
//! `checking`. See [`RemoteResult`] for all answers.

use serde::Deserialize;
use serde_json::json;

use super::install::Version;
use super::richtoast::valid_id;

/// Maximum `update/install` payload. `{"id": "<64 characters>"}` is 75 bytes.
pub const MAX_UPDATE_REQUEST: usize = 256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestJson {
    id: String,
}

/// Parses `{"id": "<1-64 of A-Z a-z 0-9 _ ->"}`, nothing else. `None` for anything else:
/// such a request is ignored without an answer.
pub fn parse(payload: &[u8]) -> Option<String> {
    if payload.len() > MAX_UPDATE_REQUEST {
        return None;
    }
    let j: RequestJson = serde_json::from_slice(payload).ok()?;
    valid_id(&j.id).then_some(j.id)
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A check, download, verification or install is running right now.
    Busy,
    /// Too many requests: try again later.
    RateLimited,
    /// This copy does not update itself (not the installed copy, or the updater did not
    /// start).
    NotAvailable,
    /// The newest version failed verification or did not start earlier in this session; it
    /// is not tried again until the app restarts (a manual check on the PC may).
    VersionRefused,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::RateLimited => "rate_limited",
            Self::NotAvailable => "not_available",
            Self::VersionRefused => "version_refused",
        }
    }
}

/// What became of a request handed to the updater ([`super::engine::UpdateRequester`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handover {
    /// The updater has it and answers it.
    Passed,
    /// The updater is checking, downloading, verifying or installing right now, or an
    /// earlier request has not had its answer yet: the request is not queued but answered
    /// `refused`/`busy` at once (#103 review B1, #104).
    Busy,
    /// The updater is gone: answered `refused`/`not_available`.
    Gone,
}

/// What happened to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteResult {
    /// Accepted: the check runs now. Not final, another answer follows.
    Checking,
    /// No newer version.
    UpToDate,
    /// `ask`: the Install/Later question for this version is shown on the PC.
    Asked(Version),
    /// `auto`: this version is downloaded and verified and installs at the first quiet
    /// moment.
    Waiting(Version),
    /// The check, download or verification failed.
    Failed,
    /// `update_mode` is `off`.
    Disabled,
    Refused(Refusal),
}

impl RemoteResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::UpToDate => "up_to_date",
            Self::Asked(_) => "asked",
            Self::Waiting(_) => "waiting",
            Self::Failed => "failed",
            Self::Disabled => "disabled",
            Self::Refused(_) => "refused",
        }
    }

    /// False only for `checking`: another answer follows.
    pub fn is_final(self) -> bool {
        self != Self::Checking
    }
}

/// One answer on `update/result`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAnswer {
    pub id: String,
    pub result: RemoteResult,
}

impl RemoteAnswer {
    pub fn new(id: impl Into<String>, result: RemoteResult) -> Self {
        Self {
            id: id.into(),
            result,
        }
    }

    /// The `update/result` payload: `reason` only with `refused`, `version` only with
    /// `asked` and `waiting`, otherwise `null`.
    pub fn payload(&self) -> String {
        let reason = match self.result {
            RemoteResult::Refused(r) => Some(r.as_str()),
            _ => None,
        };
        let version = match self.result {
            RemoteResult::Asked(v) | RemoteResult::Waiting(v) => Some(v.to_string()),
            _ => None,
        };
        json!({
            "id": self.id,
            "result": self.result.as_str(),
            "reason": reason,
            "version": version,
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_exact() {
        assert_eq!(parse(br#"{"id":"a1"}"#), Some("a1".into()));
        assert_eq!(
            parse(br#"{"id":"0123456789abcdef0123456789abcdef"}"#),
            Some("0123456789abcdef0123456789abcdef".into())
        );
        let max = format!(r#"{{"id":"{}"}}"#, "a".repeat(64));
        assert_eq!(parse(max.as_bytes()), Some("a".repeat(64)));
        for bad in [
            &br#"{"id":""}"#[..],
            br#"{"id":"a b"}"#,
            br#"{"id":"a/b"}"#,
            br#"{"id":"a\u202Eb"}"#,
            br#"{"id":1}"#,
            br#"{"id":null}"#,
            br#"{"id":["a"]}"#,
            br#"{"id":"a","url":"https://evil.example/x.exe"}"#,
            br#"{"id":"a","version":"9.9.9"}"#,
            br#"{"id":"a","path":"C:\\x.exe"}"#,
            br#"{"id":"a","id":"b"}"#,
            br"{}",
            b"[]",
            b"null",
            b"",
            b"install",
            b"\xff\xfe",
            br#"{"id":"a""#,
        ] {
            assert_eq!(parse(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        let long = format!(r#"{{"id":"{}"}}"#, "a".repeat(65));
        assert_eq!(parse(long.as_bytes()), None);
        let big = format!(r#"{{"id":"a","pad":"{}"}}"#, "x".repeat(MAX_UPDATE_REQUEST));
        assert_eq!(parse(big.as_bytes()), None);
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert_eq!(parse(deep.as_bytes()), None);
    }

    #[test]
    fn answers() {
        let v = Version(0, 3, 0);
        let p = |r| -> serde_json::Value {
            serde_json::from_str(&RemoteAnswer::new("x1", r).payload()).unwrap()
        };
        assert_eq!(
            p(RemoteResult::Waiting(v)),
            json!({"id": "x1", "result": "waiting", "reason": null, "version": "0.3.0"})
        );
        assert_eq!(
            p(RemoteResult::Asked(v)),
            json!({"id": "x1", "result": "asked", "reason": null, "version": "0.3.0"})
        );
        assert_eq!(
            p(RemoteResult::Refused(Refusal::Busy)),
            json!({"id": "x1", "result": "refused", "reason": "busy", "version": null})
        );
        for (r, s) in [
            (RemoteResult::Checking, "checking"),
            (RemoteResult::UpToDate, "up_to_date"),
            (RemoteResult::Failed, "failed"),
            (RemoteResult::Disabled, "disabled"),
        ] {
            assert_eq!(
                p(r),
                json!({"id": "x1", "result": s, "reason": null, "version": null})
            );
        }
        for (r, s) in [
            (Refusal::RateLimited, "rate_limited"),
            (Refusal::NotAvailable, "not_available"),
            (Refusal::VersionRefused, "version_refused"),
        ] {
            assert_eq!(p(RemoteResult::Refused(r))["reason"], s);
        }
        assert!(!RemoteResult::Checking.is_final());
        assert!(RemoteResult::UpToDate.is_final());
    }
}
