//! Pages of the user's own Home Assistant that a camera popup may open (`popup_actions`).
//!
//! The rule of SPEC 7.4: nothing received over MQTT is ever opened by itself. Home Assistant
//! sends a *path* only ([`valid_path`]); the address it belongs to is the setting `ha_url`,
//! which the user types on this PC. It never comes from MQTT and never goes to the broker.
//! Only a click by the user joins the two ([`page`]), and the joined address is parsed again
//! and must have the origin (scheme, host and port) of the setting. An empty setting opens
//! nothing.
//!
//! The path is held to a short list of plain characters instead of the full URL grammar:
//! enough for dashboards, views, `?more-info-entity-id=…` and `#pop-up` links, and nothing
//! that a browser, Windows or a command line could read in another way (no `%`, `\`, quotes,
//! spaces, `@`, control or non-ASCII characters, no second slash, no `.` or `..` step).
//! The parts of Home Assistant known to hand out access, or to prepare a change from a link
//! (import a blueprint, add a repository or an integration), are refused as well
//! ([`REFUSED_ROOTS`]), and so is another address inside the query or the fragment. That list
//! follows Home Assistant as it is now; a custom panel can do anything with its link.

use super::settings::valid_host;

/// Longest path, in bytes. A dashboard path is well under 100.
pub const MAX_PAGE_PATH: usize = 256;
/// Longest Home Assistant address: scheme, the longest host name, a port and a slash.
pub const MAX_HA_URL: usize = 270;

/// First path steps that are not dashboards. The companion integration has the same list.
/// * `auth`: the OAuth pages; a link there can ask the user to give another site access.
/// * `api`: the API and webhooks.
/// * `config`: the settings, with links that fill in a dialog (import a blueprint, add an
///   integration, a repository of apps). Developer tools live here too, as `config/tools`.
/// * `hassio` and `developer-tools`: where older versions of Home Assistant have those.
/// * `marketplace` and `hacs`: links that add or install a repository.
///
/// The "My Home Assistant" links are refused by [`MY_REDIRECT`].
const REFUSED_ROOTS: [&str; 7] = [
    "auth",
    "api",
    "config",
    "hassio",
    "developer-tools",
    "marketplace",
    "hacs",
];

/// The step of "My Home Assistant" links, at the root or inside a panel
/// (`/marketplace/_my_redirect/…`). Refused at every place.
const MY_REDIRECT: &str = "_my_redirect";

/// An address that may be opened. Only [`page`] makes one, so holding one means it passed
/// every check here.
#[derive(Clone, PartialEq, Eq)]
pub struct HaPage(String);

impl HaPage {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the address `url` has the origin (scheme, host and port) of this page, which
    /// is that of the setting `ha_url`.
    pub fn same_origin(&self, url: &str) -> bool {
        split_origin(&self.0)
            .zip(split_origin(url))
            .is_some_and(|((own, _), (other, _))| own.same(&other))
    }
}

/// Never prints the address (it must not end up in the log).
impl std::fmt::Debug for HaPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HaPage(..)")
    }
}

/// Scheme, host and port: what "the same site" means to a browser.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    https: bool,
    /// Lowercase; an IPv6 address in brackets.
    host: String,
    port: u16,
}

impl Origin {
    fn default_port(https: bool) -> u16 {
        if https { 443 } else { 80 }
    }

    /// Whether both are the same site, also when an IPv6 address is written in another way.
    fn same(&self, other: &Self) -> bool {
        let ipv6 = |o: &Self| {
            let inner = o.host.strip_prefix('[')?.strip_suffix(']')?;
            inner.parse::<std::net::Ipv6Addr>().ok()
        };
        let same_host =
            self.host == other.host || ipv6(self).is_some_and(|ip| ipv6(other) == Some(ip));
        self.https == other.https && self.port == other.port && same_host
    }

    /// The origin as text, without a slash at the end.
    fn text(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        if self.port == Self::default_port(self.https) {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// Splits an absolute `http` or `https` address into its origin and the rest (from the first
/// `/`, `?` or `#`). `None` for anything else, also with a user name or password in it.
fn split_origin(url: &str) -> Option<(Origin, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // The port is after the last colon, but not inside an IPv6 address.
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => (host, Some(port)),
        _ => (authority, None),
    };
    // An IPv6 address needs its brackets here; without them it cannot be told from a port.
    if !valid_host(host) || (host.contains(':') && !host.starts_with('[')) {
        return None;
    }
    let port = match port {
        None => Origin::default_port(https),
        Some(p) if p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) => {
            p.parse().ok().filter(|p| *p != 0)?
        }
        Some(_) => return None,
    };
    Some((
        Origin {
            https,
            host: host.to_ascii_lowercase(),
            port,
        },
        tail,
    ))
}

/// The origin of a Home Assistant address as the user types it: `http(s)://host[:port]`,
/// with at most one slash at the end. Home Assistant always lives at the root of its host, so
/// a path, query or fragment is a mistake.
fn base_origin(url: &str) -> Option<Origin> {
    if url.len() > MAX_HA_URL {
        return None;
    }
    let (origin, tail) = split_origin(url)?;
    (tail.is_empty() || tail == "/").then_some(origin)
}

/// Whether `url` can be the setting `ha_url` (which may also be empty: open nothing).
pub fn valid_base(url: &str) -> bool {
    base_origin(url).is_some()
}

/// Whether `path` names a page below the Home Assistant address, see the module text.
pub fn valid_path(path: &str) -> bool {
    if path.len() > MAX_PAGE_PATH {
        return false;
    }
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let (steps, tail) = path.split_at(end);
    let Some(below_root) = steps.strip_prefix('/') else {
        return false;
    };
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
    if !steps.bytes().all(|b| plain(b) || b == b'/')
        // `//` would start another host.
        || steps.contains("//")
        || steps.split('/').any(|s| s == "." || s == "..")
    {
        return false;
    }
    let root = below_root.split('/').next().unwrap_or_default();
    if REFUSED_ROOTS.iter().any(|r| root.eq_ignore_ascii_case(r))
        || steps
            .split('/')
            .any(|s| s.eq_ignore_ascii_case(MY_REDIRECT))
    {
        return false;
    }
    let (query, fragment) = tail.split_once('#').unwrap_or((tail, ""));
    let query = query.strip_prefix('?').unwrap_or(query);
    let extra = |b: u8| plain(b) || matches!(b, b'=' | b'&' | b':' | b',' | b'+' | b'/');
    query.bytes().chain(fragment.bytes()).all(extra)
        // No other address inside it (`next=https://…`, `next=//…`).
        && !tail.contains("//")
        // The frontend finishes a sign-in with this.
        && !query.to_ascii_lowercase().contains("auth_callback")
}

/// The page to open for `path` on the user's own Home Assistant, or `None` when the setting
/// is empty or either part does not pass. The joined address is parsed again: its origin must
/// be that of the setting, and what comes after it must be the path.
pub fn page(base: &str, path: &str) -> Option<HaPage> {
    let origin = base_origin(base)?;
    if !valid_path(path) {
        return None;
    }
    let url = format!("{}{path}", origin.text());
    let (joined, tail) = split_origin(&url)?;
    (joined == origin && tail == path).then_some(HaPage(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://ha.example.com";

    #[test]
    fn addresses_a_user_types() {
        for (typed, opened) in [
            ("https://ha.example.com", "https://ha.example.com/x"),
            ("https://ha.example.com/", "https://ha.example.com/x"),
            ("HTTPS://HA.Example.com", "https://ha.example.com/x"),
            ("https://ha.example.com:443", "https://ha.example.com/x"),
            (
                "https://ha.example.com:8443",
                "https://ha.example.com:8443/x",
            ),
            (
                "http://homeassistant.local:8123",
                "http://homeassistant.local:8123/x",
            ),
            ("http://192.0.2.7:8123/", "http://192.0.2.7:8123/x"),
            ("http://[2001:db8::1]:8123", "http://[2001:db8::1]:8123/x"),
            ("http://[2001:db8::1]", "http://[2001:db8::1]/x"),
        ] {
            assert!(valid_base(typed), "{typed}");
            assert_eq!(page(typed, "/x").unwrap().as_str(), opened, "{typed}");
        }
    }

    #[test]
    fn one_ipv6_address_in_two_spellings() {
        for typed in ["http://[2001:db8::1]:8123", "http://[2001:DB8:0:0::1]:8123"] {
            let p = page(typed, "/x").unwrap();
            // The page keeps the address as it was typed (in lowercase).
            assert_eq!(p.as_str(), format!("{}/x", typed.to_lowercase()));
            assert!(p.same_origin("http://[2001:db8::1]:8123/"), "{typed}");
            assert!(p.same_origin("http://[2001:DB8:0:0::1]:8123"), "{typed}");
            for other in [
                "http://[2001:db8::2]:8123/",
                "http://[2001:db8::1]/",
                "https://[2001:db8::1]:8123/",
                "http://ha.example.com:8123/",
            ] {
                assert!(!p.same_origin(other), "{typed} {other}");
            }
        }
    }

    #[test]
    fn addresses_that_are_refused() {
        for bad in [
            "",
            "ha.example.com",
            "ha.example.com:8123",
            "//ha.example.com",
            "https:/ha.example.com",
            "https:ha.example.com",
            "https://",
            "https:///",
            "https://:8123",
            "https://ha.example.com/lovelace",
            "https://ha.example.com//",
            "https://ha.example.com/?a",
            "https://ha.example.com?a",
            "https://ha.example.com#a",
            "https://user@ha.example.com",
            "https://user:pw@ha.example.com",
            "https://ha.example.com:",
            "https://ha.example.com:0",
            "https://ha.example.com:65536",
            "https://ha.example.com:99999999999",
            "https://ha.example.com:+80",
            "https://ha.example.com:80:80",
            "https://ha.example.com\\@other.example",
            "https://ha example.com",
            "https://ha.example.com\n",
            "https://ha.example.com\0",
            "https://h\u{e4}.example",
            "https://\u{ff48}a.example",
            "https://%68a.example.com",
            // Shortened IPv4 addresses and bare IPv6.
            "http://127.1",
            "http://0x7f000001",
            "http://2001:db8::1",
            "http://[2001:db8::1",
            "http://[2001:db8::1]x",
            "http://[other.example]",
            // Other schemes.
            "file:///C:/folder/file.txt",
            "file://server/share",
            "some-app://ha.example.com",
            "ftp://ha.example.com",
            "homeassistant://navigate/lovelace",
            " https://ha.example.com",
            "https://ha.example.com ",
        ] {
            assert!(!valid_base(bad), "{bad:?}");
            assert_eq!(page(bad, "/lovelace/0"), None, "{bad:?}");
        }
        let long = format!("https://{}example", "a.".repeat(200));
        assert!(!valid_base(&long));
    }

    #[test]
    fn paths_of_dashboards() {
        for ok in [
            "/",
            "/lovelace",
            "/lovelace/0",
            "/dashboard-door/front_door",
            "/lovelace/door?kiosk",
            "/lovelace/door?more-info-entity-id=camera.front_door",
            "/lovelace/door?a=1&b=2#pop-up",
            "/lovelace/door#pop-up-door",
            "/authors/list",
            "/configuration/door",
            "/history?entity_id=binary_sensor.door&start_date=2026-01-01T10:00:00",
            // The refused words further on are just words.
            "/lovelace/api",
            "/lovelace/auth",
            "/lovelace/config",
        ] {
            assert!(valid_path(ok), "{ok}");
            assert_eq!(page(BASE, ok).unwrap().as_str(), format!("{BASE}{ok}"));
        }
        let longest = format!("/{}", "a".repeat(MAX_PAGE_PATH - 1));
        assert!(valid_path(&longest));
        assert!(!valid_path(&format!("{longest}a")));
    }

    /// What a hostile message on the broker could try: leave the user's own Home Assistant,
    /// reach a program or a file, or slip something past the checks.
    #[test]
    fn hostile_paths_are_refused() {
        for bad in [
            "",
            "lovelace",
            "?a",
            "#a",
            // Other hosts.
            "//other.example",
            "//other.example/lovelace",
            "///other.example",
            "/\\other.example",
            "\\\\other.example\\share",
            "/\t/other.example",
            "/\n/other.example",
            "/lovelace//other.example",
            "@other.example/",
            ".other.example/",
            ":pw@other.example/",
            ":8080/",
            "/@other.example",
            // Full addresses, other schemes, files.
            "https://other.example/",
            "http://other.example",
            "some-app:open",
            "file:///C:/folder/file.txt",
            "C:\\folder\\file.txt",
            " /lovelace",
            // Steps up, also hidden.
            "/..",
            "/../x",
            "/lovelace/../auth/authorize",
            "/./auth/authorize",
            "/lovelace/.",
            "/%2e%2e/auth",
            "/%2f%2fother.example",
            "/lovelace%00",
            "/lovelace%0d%0aX:y",
            // Characters a command line or a browser reads in its own way.
            "/lovelace/a b",
            "/lovelace\"x",
            "/lovelace\" https://other.example \"",
            "/lovelace'x",
            "/lovelace<x>",
            "/lovelace|x",
            "/lovelace;x",
            "/lovelace^x",
            "/lovelace`x`",
            "/lovelace{x}",
            "/lovelace$x",
            "/lovelace*",
            "/lovelace(x)",
            "/lovelace\\x",
            "/lovelace\u{0}",
            "/lovelace\u{7f}",
            "/lovelace\u{202e}x",
            "/lovelace/\u{e9}",
            "/lovelace\u{ff0f}\u{ff0f}other.example",
            "/lovelace?x=%22",
            "/lovelace?x=a b",
            "/lovelace?x=\"",
            "/lovelace?a?b",
            "/lovelace#a#b",
            "/lovelace?next=https://other.example/@x",
            // Links that hand out access or start something.
            "/auth/authorize?client_id=https://other.example",
            "/AUTH/authorize",
            "/auth",
            "/auth?x",
            "/auth#x",
            "/api/webhook/abc",
            "/api",
            "/_my_redirect/blueprint_import",
            "/lovelace/_my_redirect/x",
            "/config",
            "/Config/dashboard",
            "/config/blueprint/dashboard/import?blueprint_url=https://other.example/x.yaml",
            "/config/integrations/dashboard/add?domain=x",
            "/config/apps/available?repository_url=x",
            "/config/tools/action",
            "/hassio/store?repository_url=https://other.example/x",
            "/developer-tools/service",
            "/marketplace/_my_redirect/marketplace_repository?owner=x&repository=y",
            "/hacs/repository?owner=x&repository=y",
            // Another address inside the query or the fragment.
            "/lovelace?next=https://other.example",
            "/lovelace?next=//other.example",
            "/lovelace#https://other.example",
            "/lovelace?a=1#x=other://y",
            "/?auth_callback=1&code=x&state=y",
            "/lovelace?AUTH_CALLBACK=1",
        ] {
            assert!(!valid_path(bad), "{bad:?}");
            assert_eq!(page(BASE, bad), None, "{bad:?}");
        }
    }

    /// Whatever characters come in: a page that is opened starts with the user's own address
    /// and one slash, and holds only plain characters.
    #[test]
    fn no_input_leaves_the_origin() {
        let alphabet: Vec<char> = "/\\.:@?#%&=a0-\"' \t\n\u{0}\u{202e}[]".chars().collect();
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as usize
        };
        let mut opened = 0;
        for _ in 0..200_000 {
            let mut path = String::from("/");
            for _ in 0..next() % 7 {
                path.push(alphabet[next() % alphabet.len()]);
            }
            if let Some(p) = page("https://ha.example.com:8123", &path) {
                opened += 1;
                let rest = p.as_str().strip_prefix("https://ha.example.com:8123/");
                assert!(rest.is_some_and(|r| !r.starts_with('/')), "{path:?}");
                assert!(
                    p.as_str().bytes().all(|b| b.is_ascii_graphic()
                        && !matches!(b, b'"' | b'\'' | b'\\' | b'%' | b'@')),
                    "{path:?}"
                );
            }
        }
        assert!(opened > 100, "the accepting side must be reached too");
    }

    #[test]
    fn debug_output_holds_no_address() {
        let p = page(BASE, "/lovelace/door").unwrap();
        assert_eq!(format!("{p:?}"), "HaPage(..)");
    }
}
