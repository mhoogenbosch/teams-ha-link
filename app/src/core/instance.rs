//! Single-instance helpers that do not need Windows: judging the integrity label of the
//! running instance's answer event (#47), and of events that existed before the first
//! instance made them (#52), and the names and security descriptor of the private
//! namespace the objects live in.
//!
//! Windows gives every process and kernel object an integrity level. An object without a
//! label counts as medium; a process below medium (for example a sandboxed one at Low)
//! labels the objects it creates with its own, lower level. A second launch only believes
//! an answer from an event at least at its own level, capped at medium: an elevated launch
//! still trusts a normal instance, whose objects carry no label.

/// Integrity level RIDs (the last part of an `S-1-16-…` SID).
pub const UNTRUSTED_RID: u32 = 0x0000;
/// Low integrity, for example a sandboxed process.
pub const LOW_RID: u32 = 0x1000;
/// Medium integrity: a normal process, and every object without a label.
pub const MEDIUM_RID: u32 = 0x2000;
/// Medium-plus integrity.
pub const MEDIUM_PLUS_RID: u32 = 0x2100;
/// High integrity: an elevated process.
pub const HIGH_RID: u32 = 0x3000;
/// System integrity.
pub const SYSTEM_RID: u32 = 0x4000;

/// The integrity RID of a SID in string form: `S-1-16-<rid>` or one of the SDDL aliases.
/// Anything else is `None`.
pub fn sid_integrity_rid(sid: &str) -> Option<u32> {
    match sid {
        "LW" => Some(LOW_RID),
        "ME" => Some(MEDIUM_RID),
        "MP" => Some(MEDIUM_PLUS_RID),
        "HI" => Some(HIGH_RID),
        "SI" => Some(SYSTEM_RID),
        _ => {
            let rid = sid.strip_prefix("S-1-16-")?;
            if rid.is_empty() || !rid.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            rid.parse().ok()
        }
    }
}

/// The integrity level of an object, from the label part (`S:…`) of its security
/// descriptor in SDDL. No mandatory-label ACE means medium. A label that cannot be read
/// counts as untrusted, so a strange label never earns trust.
pub fn object_integrity_rid(sddl: &str) -> u32 {
    let Some(start) = sddl.find("(ML;") else {
        return MEDIUM_RID;
    };
    let ace = &sddl[start + 1..];
    let Some(end) = ace.find(')') else {
        return UNTRUSTED_RID;
    };
    // type;flags;rights;object guid;inherited object guid;account sid
    let fields: Vec<&str> = ace[..end].split(';').collect();
    match fields.as_slice() {
        [_, _, _, _, _, sid] => sid_integrity_rid(sid).unwrap_or(UNTRUSTED_RID),
        _ => UNTRUSTED_RID,
    }
}

/// Whether an answer event at `object_rid` may be believed by a launch at `own_rid`
/// (`None` when the own level cannot be read: then medium is assumed).
pub fn answer_trusted(object_rid: u32, own_rid: Option<u32>) -> bool {
    object_rid >= own_rid.unwrap_or(MEDIUM_RID).min(MEDIUM_RID)
}

/// Whether the first instance may use one of its named events (#52). A new event is its
/// own. An event that already existed was made by someone else first: it is only used when
/// its label (`sddl`, `None` when unreadable) is at least the instance's own level, capped
/// at medium, the same rule a second launch applies to the answer. Otherwise a process at
/// a lower level made it and could answer or consume the signals in the app's place.
pub fn existing_event_usable(created_new: bool, sddl: Option<&str>, own_rid: Option<u32>) -> bool {
    created_new || sddl.is_some_and(|s| answer_trusted(object_integrity_rid(s), own_rid))
}

/// The alias of the private namespace. Objects in it are named `TeamsHaLink\<name>`.
pub const NAMESPACE_ALIAS: &str = "TeamsHaLink";

/// The names of the single-instance objects: the mutex, the `Show` event a second launch
/// signals, and the `ShowAck` event the running instance answers on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Names {
    pub mutex: &'static str,
    pub show: &'static str,
    pub ack: &'static str,
}

/// Inside the private namespace (since the namespace change): only processes of this user
/// at medium integrity or higher can create the namespace, and only this user can open it.
pub const NAMESPACED: Names = Names {
    mutex: "TeamsHaLink\\Instance",
    show: "TeamsHaLink\\Show",
    ack: "TeamsHaLink\\ShowAck",
};

/// The session-wide names used up to v0.2.x, and as the fallback when the namespace is not
/// available. Every instance also holds and answers these, so an older version still finds
/// a newer one, and a newer one finds an older one.
pub const SESSION_WIDE: Names = Names {
    mutex: "Local\\TeamsHaLink.Instance",
    show: "Local\\TeamsHaLink.Show",
    ack: "Local\\TeamsHaLink.ShowAck",
};

/// The boundary descriptor's name. It carries the session id: private namespaces are not
/// tied to a session, and the single-instance check stays per session as with `Local\`.
pub fn boundary_name(session: u32) -> String {
    format!("TeamsHaLink.Boundary.{session}")
}

/// Whether `sid` is a SID in string form: `S-1-`, the identifier authority (decimal), and
/// one to fifteen sub-authorities (decimal, at most 32 bits each). It is only a syntax
/// check, not a check that the SID is a user's: the SID comes from our own token. This
/// covers local and domain accounts (`S-1-5-21-…`) as well as Entra ID accounts
/// (`S-1-12-1-…`). Anything else is refused before it goes into an SDDL string.
pub fn is_valid_sid_string(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    let digits = |p: &str, max: usize| {
        !p.is_empty() && p.len() <= max && p.bytes().all(|b| b.is_ascii_digit())
    };
    let [authority, subs @ ..] = parts.as_slice() else {
        return false;
    };
    // The authority is 48 bits; Windows writes it in decimal below 2^32, which is all that
    // user accounts use.
    digits(authority, 10)
        && authority.parse::<u64>().is_ok_and(|a| a < 1 << 32)
        && (1..=15).contains(&subs.len())
        && subs
            .iter()
            .all(|p| digits(p, 10) && p.parse::<u32>().is_ok())
}

/// The security descriptor of the private namespace, as SDDL: only this user may open it
/// (protected DACL, no inherited entries), and its label is medium with no-write-up,
/// no-read-up and no-execute-up, so a process below medium can neither open it nor create
/// objects in it.
pub fn namespace_sddl(user_sid: &str) -> Option<String> {
    is_valid_sid_string(user_sid).then(|| format!("D:P(A;;GA;;;{user_sid})S:(ML;;NWNRNX;;;ME)"))
}

/// The name of the marker a start with `--confirm-start` (the update watch's own start of
/// the new version) holds while it asks the running copy for its window (#102 review B1):
/// session-wide, after the PID of the copy that installed the update, which is the copy
/// that is asked. Only that copy looks for it, so a start by the user is told apart from the
/// watch's start.
pub fn update_start_marker(old_pid: u32) -> String {
    format!("Local\\TeamsHaLink-update-start-{old_pid}")
}

/// Whether a launch that asked for the window while this copy was quitting must open the
/// window once the quit is called off (#98, #102 review B1): only when it is known not to be
/// the update watch's start (`update_start`: whether the marker of
/// [`update_start_marker`] exists; `None` when that could not be told).
pub fn show_missed(quitting: bool, update_start: Option<bool>) -> bool {
    quitting && update_start == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_created_events_need_a_trusted_label() {
        // Our own new event: always.
        assert!(existing_event_usable(true, None, Some(MEDIUM_RID)));
        // Made first by a normal process of the same user (no label): inside the trust
        // boundary, used.
        assert!(existing_event_usable(false, Some(""), Some(MEDIUM_RID)));
        assert!(existing_event_usable(false, Some("S:"), Some(HIGH_RID)));
        // Made first by a sandboxed process (#52): not used.
        assert!(!existing_event_usable(
            false,
            Some("S:(ML;;NW;;;LW)"),
            Some(MEDIUM_RID)
        ));
        assert!(!existing_event_usable(
            false,
            Some("S:(ML;;NW;;;S-1-16-4096)"),
            None
        ));
        // A label that cannot be read is not trusted.
        assert!(!existing_event_usable(false, None, Some(MEDIUM_RID)));
        assert!(!existing_event_usable(
            false,
            Some("S:(ML;;NW;;;XX)"),
            Some(MEDIUM_RID)
        ));
        // A low instance may use a low event.
        assert!(existing_event_usable(
            false,
            Some("S:(ML;;NW;;;LW)"),
            Some(LOW_RID)
        ));
    }

    #[test]
    fn sid_strings() {
        assert_eq!(sid_integrity_rid("S-1-16-8192"), Some(MEDIUM_RID));
        assert_eq!(sid_integrity_rid("S-1-16-4096"), Some(LOW_RID));
        assert_eq!(sid_integrity_rid("S-1-16-0"), Some(UNTRUSTED_RID));
        assert_eq!(sid_integrity_rid("LW"), Some(LOW_RID));
        assert_eq!(sid_integrity_rid("HI"), Some(HIGH_RID));
        assert_eq!(sid_integrity_rid("S-1-5-32-544"), None);
        assert_eq!(sid_integrity_rid("S-1-16-"), None);
        assert_eq!(sid_integrity_rid("S-1-16--1"), None);
        assert_eq!(sid_integrity_rid("S-1-16-99999999999"), None);
    }

    #[test]
    fn object_labels() {
        assert_eq!(object_integrity_rid(""), MEDIUM_RID);
        assert_eq!(object_integrity_rid("S:"), MEDIUM_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NW;;;LW)"), LOW_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NW;;;S-1-16-4096)"), LOW_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NWNR;;;HI)"), HIGH_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NW;;;S-1-16-0)"), UNTRUSTED_RID);
        // Unreadable labels are not trusted.
        assert_eq!(object_integrity_rid("S:(ML;;NW;;;XX)"), UNTRUSTED_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NW;;LW)"), UNTRUSTED_RID);
        assert_eq!(object_integrity_rid("S:(ML;;NW;;;LW"), UNTRUSTED_RID);
    }

    #[test]
    fn only_answers_at_the_launch_level_count() {
        // A normal launch: a normal instance yes, a sandboxed squatter no.
        assert!(answer_trusted(MEDIUM_RID, Some(MEDIUM_RID)));
        assert!(!answer_trusted(LOW_RID, Some(MEDIUM_RID)));
        assert!(!answer_trusted(UNTRUSTED_RID, Some(MEDIUM_RID)));
        // An elevated launch still trusts a normal instance (unlabelled objects).
        assert!(answer_trusted(MEDIUM_RID, Some(HIGH_RID)));
        assert!(!answer_trusted(LOW_RID, Some(HIGH_RID)));
        // A low launch trusts low and up.
        assert!(answer_trusted(LOW_RID, Some(LOW_RID)));
        assert!(!answer_trusted(UNTRUSTED_RID, Some(LOW_RID)));
        // Own level unknown: medium is assumed.
        assert!(answer_trusted(MEDIUM_RID, None));
        assert!(!answer_trusted(LOW_RID, None));
    }

    #[test]
    fn namespace_names_and_descriptor() {
        assert_eq!(boundary_name(1), "TeamsHaLink.Boundary.1");
        assert_ne!(boundary_name(1), boundary_name(2));
        for n in [NAMESPACED.mutex, NAMESPACED.show, NAMESPACED.ack] {
            assert!(n.starts_with(&format!("{NAMESPACE_ALIAS}\\")), "{n}");
        }
        // The names up to v0.2.x must not change: older versions look for exactly these.
        assert_eq!(SESSION_WIDE.mutex, "Local\\TeamsHaLink.Instance");
        assert_eq!(SESSION_WIDE.show, "Local\\TeamsHaLink.Show");
        assert_eq!(SESSION_WIDE.ack, "Local\\TeamsHaLink.ShowAck");

        let sid = "S-1-5-21-1004336348-1177238915-682003330-512";
        assert_eq!(
            namespace_sddl(sid).as_deref(),
            Some("D:P(A;;GA;;;S-1-5-21-1004336348-1177238915-682003330-512)S:(ML;;NWNRNX;;;ME)")
        );
        // Local, domain and Entra ID accounts (#95 review H1).
        for good in [
            sid,
            "S-1-5-21-3623811015-3361044348-30300820-1013",
            "S-1-12-1-1234567890-1234567890-1234567890-1234567890",
            "S-1-12-1-4294967295-1-2-3",
            "S-1-5-18",
        ] {
            assert!(is_valid_sid_string(good), "{good}");
            assert!(namespace_sddl(good).is_some(), "{good}");
        }
        // Nothing but a SID in string form gets into the descriptor.
        for bad in [
            "",
            "S-1-",
            "S-1-5",
            "S-1-5-",
            "S-1-5-21-",
            "S-1-5-21--1",
            "S-2-5-21-1",
            "s-1-5-21-1",
            "WD",
            "S-1-5-21)(A;;GA;;;WD",
            "S-1-12-1-1)(A;;GA;;;WD)",
            "S-1-5-21-1 ",
            "S-1-5-21-12345678901",
            "S-1-12-1-4294967296",
            "S-1-0x10000-1",
            "S-1-4294967296-1",
            "S-1-+5-1",
        ] {
            assert_eq!(namespace_sddl(bad), None, "{bad:?}");
        }
        assert!(!is_valid_sid_string(&format!("S-1-5{}", "-1".repeat(16))));
        assert!(is_valid_sid_string(&format!("S-1-5{}", "-1".repeat(15))));
    }

    /// Only a launch known not to be the update watch's own start opens the window after a
    /// called-off quit (#102 review B1); when it cannot be told, the window stays closed.
    #[test]
    fn only_a_real_launch_is_remembered_while_quitting() {
        assert!(show_missed(true, Some(false)));
        assert!(!show_missed(true, Some(true)));
        assert!(!show_missed(true, None));
        for marker in [Some(false), Some(true), None] {
            assert!(
                !show_missed(false, marker),
                "not quitting: shown at once instead"
            );
        }
        assert_eq!(
            update_start_marker(4321),
            "Local\\TeamsHaLink-update-start-4321"
        );
    }
}
