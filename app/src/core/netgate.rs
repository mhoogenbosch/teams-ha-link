//! Home-network gating (SPEC section 5): pure helpers.

use std::net::IpAddr;

/// Longest MAC address text the window accepts: "aa-bb-cc-dd-ee-ff" (17 characters) plus
/// room for whitespace around a pasted value, which `normalize_mac` trims.
pub const MAX_MAC_TEXT: usize = 32;

/// Normalises a MAC address to lowercase `aa:bb:cc:dd:ee:ff`. Accepts `:`/`-` separators or
/// none. Rejects all-zero and broadcast addresses.
pub fn normalize_mac(s: &str) -> Option<String> {
    let hex: String = s
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-'))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let lower = hex.to_ascii_lowercase();
    if lower == "000000000000" || lower == "ffffffffffff" {
        return None;
    }
    let parts: Vec<&str> = (0..6).filter_map(|i| lower.get(i * 2..i * 2 + 2)).collect();
    Some(parts.join(":"))
}

/// Formats raw MAC bytes.
pub fn format_mac(bytes: &[u8]) -> Option<String> {
    if bytes.len() != 6 {
        return None;
    }
    normalize_mac(
        &bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// True when the app may connect: the list is empty, or any current default-gateway MAC is
/// in the list.
pub fn is_home(current_gateways: &[String], home_list: &[String]) -> bool {
    if home_list.is_empty() {
        return true;
    }
    current_gateways.iter().any(|g| {
        normalize_mac(g).is_some_and(|g| {
            home_list
                .iter()
                .any(|h| normalize_mac(h) == Some(g.clone()))
        })
    })
}

/// True for addresses where plaintext MQTT is tolerable without a warning: loopback, private,
/// link-local, CGNAT (often used by overlay VPNs) and unique-local IPv6.
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Heuristic for host names: single-label names and local suffixes count as private.
pub fn is_private_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = h.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    let lower = h.to_ascii_lowercase();
    !lower.contains('.')
        || [
            ".local",
            ".lan",
            ".home.arpa",
            ".internal",
            ".localdomain",
            ".home",
        ]
        .iter()
        .any(|s| lower.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_normalisation() {
        assert_eq!(
            normalize_mac("AA-BB-CC-00-11-22").as_deref(),
            Some("aa:bb:cc:00:11:22")
        );
        assert_eq!(
            normalize_mac("aabbcc001122").as_deref(),
            Some("aa:bb:cc:00:11:22")
        );
        assert!(normalize_mac("aa:bb:cc:00:11").is_none());
        assert!(normalize_mac("gg:bb:cc:00:11:22").is_none());
        assert!(normalize_mac("00:00:00:00:00:00").is_none());
        assert!(normalize_mac("ff:ff:ff:ff:ff:ff").is_none());
        assert_eq!(
            format_mac(&[1, 2, 3, 4, 5, 0xab]).as_deref(),
            Some("01:02:03:04:05:ab")
        );
        assert!(format_mac(&[1, 2]).is_none());
    }

    #[test]
    fn gating() {
        let home = vec!["aa:bb:cc:00:11:22".to_owned()];
        assert!(is_home(&[], &[]));
        assert!(!is_home(&[], &home));
        assert!(is_home(
            &["11:11:11:11:11:11".into(), "AA-BB-CC-00-11-22".into()],
            &home
        ));
        assert!(!is_home(&["11:11:11:11:11:11".into()], &home));
    }

    #[test]
    fn private_hosts() {
        assert!(is_private_host("192.168.1.2"));
        assert!(is_private_host("10.0.0.1"));
        assert!(is_private_host("100.101.102.103"));
        assert!(is_private_host("fd12::1"));
        assert!(is_private_host("[fe80::1]"));
        assert!(is_private_host("homeassistant"));
        assert!(is_private_host("ha.local"));
        assert!(!is_private_host("8.8.8.8"));
        assert!(!is_private_host("mqtt.example.com"));
        assert!(!is_private_host("2001:db8::1"));
    }
}
