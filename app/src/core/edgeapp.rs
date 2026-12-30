//! Home Assistant installed as an app in Microsoft Edge (a web app): which one belongs to a
//! page, and how it is started (setting `ha_open_in_app`, SPEC 7.4).
//!
//! Edge installs a web app for this user as a Windows package. That package declares an app
//! extension ([`EXTENSION`]) whose description says what Edge needs to start it:
//!
//! `parameters?--app-id=<id> --ip-edge-aumid=<Edge>;profile-directory?<profile>;start-url?<address>`
//!
//! Neither this text nor the command line below is documented by Microsoft as far as we know;
//! both were measured with Edge 159 on Windows 11. So everything here is strict, and whatever
//! does not fit ends in the browser, like without the setting.
//!
//! Nothing from MQTT chooses the program, the profile or the app: those come from Windows,
//! and only for a web app whose start address has the origin (scheme, host and port) of the
//! address the user set on this PC. The page is a [`HaPage`], checked before it gets here.
//!
//! The description does not prove who wrote it: any installed package, also a sandboxed one,
//! can declare the same extension, and naming Edge in it is just text. A package that knows
//! the user's address can choose the Edge profile and the app id, or be the second candidate
//! that sends the page to the browser. It cannot choose another program, more arguments or
//! another address. There is no check of the signature: the package Edge made on the measured
//! PC has `SignatureKind` `None`, so the real app would be refused.

use std::fmt;
use std::path::{Path, PathBuf};

use super::hapage::HaPage;

/// The app extension in the package of every web app that Edge installs.
pub const EXTENSION: &str = "com.ms.webapp.internals.4";

/// Longest description that is read, in bytes.
const MAX_DESCRIPTION: usize = 8 * 1024;

/// The parts of the description. Each must be there exactly once, so that nothing inside an
/// address can pass for another part.
const PARAMETERS: &str = "parameters?";
const APP_ID: &str = "--app-id=";
const EDGE: &str = "--ip-edge-aumid=";
const PROFILE: &str = ";profile-directory?";
const START_URL: &str = ";start-url?";

/// What the description of an app of Edge itself says. Not Beta, Dev or Canary: those are
/// other programs with other profiles.
const EDGE_STABLE: &str = "Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe!MSEDGE";

/// A web app in one profile of Edge. Only [`find`] makes one, after every check. No `Debug`:
/// it must not end up in the log.
#[derive(Clone, PartialEq, Eq)]
struct WebApp {
    profile: String,
    app_id: String,
}

/// Why the page did not open in the app. Shown in the log, so without any address, path or id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotOpened {
    LookupFailed,
    NotFound,
    Ambiguous,
    NoEdge,
    /// With the Windows error code, if there is one.
    StartFailed(Option<i32>),
}

impl fmt::Display for NotOpened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LookupFailed => f.write_str("Windows did not list the web apps"),
            Self::NotFound => f.write_str("no web app in Edge for this Home Assistant"),
            Self::Ambiguous => f.write_str("more than one web app in Edge for this Home Assistant"),
            Self::NoEdge => f.write_str("Edge is not installed"),
            Self::StartFailed(Some(code)) => {
                write!(f, "Edge could not be started (os error {code})")
            }
            Self::StartFailed(None) => f.write_str("Edge could not be started"),
        }
    }
}

/// An app id of Chromium: 32 letters, `a` to `p`.
fn valid_app_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// A profile folder as Edge names them: `Default` or `Profile <number>`.
fn valid_profile(name: &str) -> bool {
    name == "Default"
        || name.strip_prefix("Profile ").is_some_and(|n| {
            (1..=4).contains(&n.len())
                && n.bytes().all(|b| b.is_ascii_digit())
                && !n.starts_with('0')
        })
}

/// Reads one description; `None` unless it describes a web app of Edge with the page's
/// origin and everything in it passes.
fn parse(description: &str, page: &HaPage) -> Option<WebApp> {
    if description.len() > MAX_DESCRIPTION
        || [PARAMETERS, APP_ID, EDGE, PROFILE, START_URL]
            .iter()
            .any(|part| description.matches(part).count() != 1)
    {
        return None;
    }
    let (rest, start_url) = description.split_once(START_URL)?;
    let (parameters, profile) = rest.split_once(PROFILE)?;
    let parameters = parameters.strip_prefix(PARAMETERS)?;
    let value = |name| parameters.split(' ').find_map(|p| p.strip_prefix(name));
    let app_id = value(APP_ID)?;
    (value(EDGE)? == EDGE_STABLE
        && valid_app_id(app_id)
        && valid_profile(profile)
        && page.same_origin(start_url))
    .then(|| WebApp {
        profile: profile.to_owned(),
        app_id: app_id.to_owned(),
    })
}

/// The one web app for `page`. When Windows lists more than one that fits, they cannot be told
/// apart, so none is started. (An app installed in two profiles may be listed once, for one
/// of them: measured with Edge 159.)
fn find(page: &HaPage, descriptions: &[String]) -> Result<WebApp, NotOpened> {
    let mut found: Option<WebApp> = None;
    for app in descriptions.iter().filter_map(|d| parse(d, page)) {
        match &found {
            Some(other) if *other != app => return Err(NotOpened::Ambiguous),
            _ => found = Some(app),
        }
    }
    found.ok_or(NotOpened::NotFound)
}

/// The arguments for Edge: always these three, each beginning with a fixed switch. The last
/// is what Edge uses for the items in an app's jump list; it opens a new window of the app on
/// that page. A [`HaPage`] has no spaces or quotes, so it stays inside its own argument.
fn arguments(app: &WebApp, page: &HaPage) -> [String; 3] {
    [
        format!("--profile-directory={}", app.profile),
        format!("--app-id={}", app.app_id),
        format!("--app-launch-url-for-shortcuts-menu-item={}", page.as_str()),
    ]
}

/// Opens `page` in the app. `descriptions` lists the [`EXTENSION`]s of this user now, `edge`
/// finds Edge, and `start` starts it with exactly these arguments. On an error nothing was
/// started, and the caller opens the browser.
pub fn open(
    page: &HaPage,
    descriptions: impl FnOnce() -> Option<Vec<String>>,
    edge: impl FnOnce() -> Option<PathBuf>,
    start: impl FnOnce(&Path, &[String]) -> std::io::Result<()>,
) -> Result<(), NotOpened> {
    let app = find(page, &descriptions().ok_or(NotOpened::LookupFailed)?)?;
    let exe = edge().ok_or(NotOpened::NoEdge)?;
    start(&exe, &arguments(&app, page)).map_err(|e| NotOpened::StartFailed(e.raw_os_error()))
}

#[cfg(test)]
mod tests {
    use super::super::hapage;
    use super::*;

    const ID: &str = "abcdefghijklmnopabcdefghijklmnop";
    const OTHER_ID: &str = "ponmlkjihgfedcbaponmlkjihgfedcba";

    fn page() -> HaPage {
        hapage::page("https://ha.example.com", "/lovelace/door?a=1&b=2#pop-up").unwrap()
    }

    fn description(id: &str, profile: &str, start_url: &str) -> String {
        format!(
            "parameters?--app-id={id} --ip-edge-aumid={EDGE_STABLE};\
             profile-directory?{profile};start-url?{start_url}"
        )
    }

    fn found(descriptions: &[String]) -> Result<(String, String), NotOpened> {
        find(&page(), descriptions).map(|a| (a.profile, a.app_id))
    }

    #[test]
    fn reads_what_edge_writes() {
        for profile in ["Default", "Profile 1", "Profile 12"] {
            let d = description(ID, profile, "https://ha.example.com/?homescreen=1");
            assert_eq!(found(&[d]), Ok((profile.into(), ID.into())));
        }
        // More parameters, as an app from the Store has them; `;` inside the start address.
        let d = description(ID, "Default", "https://ha.example.com/?a;b").replace(
            ";profile",
            " --display-mode=standalone --windows-store-app;profile",
        );
        assert_eq!(found(&[d]), Ok(("Default".into(), ID.into())));
    }

    #[test]
    fn only_the_same_origin() {
        for (base, start_url, same) in [
            ("https://ha.example.com", "https://ha.example.com", true),
            (
                "https://ha.example.com",
                "https://HA.example.com:443/x",
                true,
            ),
            (
                "https://ha.example.com:8123",
                "https://ha.example.com:8123/",
                true,
            ),
            ("http://192.0.2.7:8123", "http://192.0.2.7:8123/", true),
            ("https://ha.example.com", "http://ha.example.com/", false),
            (
                "https://ha.example.com",
                "https://ha.example.com:8123/",
                false,
            ),
            (
                "https://ha.example.com:8123",
                "https://ha.example.com/",
                false,
            ),
            (
                "https://ha.example.com",
                "https://ha.example.com.other.example/",
                false,
            ),
            (
                "https://ha.example.com",
                "https://other.example/ha.example.com",
                false,
            ),
            (
                "https://ha.example.com",
                "https://ha.example.com@other.example/",
                false,
            ),
            (
                "https://ha.example.com",
                "https://user@ha.example.com/",
                false,
            ),
            ("https://ha.example.com", "ha.example.com", false),
            ("https://ha.example.com", "", false),
        ] {
            let page = hapage::page(base, "/x").unwrap();
            let r = find(&page, &[description(ID, "Default", start_url)]);
            assert_eq!(r.is_ok(), same, "{base} {start_url}");
        }
    }

    #[test]
    fn wrong_ids_and_profiles_are_refused() {
        let url = "https://ha.example.com/";
        let long = format!("{ID}a");
        let upper = ID.to_uppercase();
        for id in [
            "",
            &ID[1..],
            &long,
            &upper,
            "abcdefghijklmnopabcdefghijklmnoq",
            "abcdefghijklmnopabcdefghijklmno1",
            "abcdefghijklmnopabcdefghijklmno\"",
        ] {
            assert_eq!(
                found(&[description(id, "Default", url)]),
                Err(NotOpened::NotFound),
                "{id}"
            );
        }
        for profile in [
            "",
            "default",
            "Profile",
            "Profile ",
            "Profile 0",
            "Profile 01",
            "Profile 12345",
            "Profile +1",
            "Profile 1 ",
            "Profile 1\" --other",
            "Profile 1 --other",
            "Profile \u{661}",
            "Guest Profile",
            "..",
            "..\\Default",
            "C:\\x",
        ] {
            assert_eq!(
                found(&[description(ID, profile, url)]),
                Err(NotOpened::NotFound),
                "{profile}"
            );
        }
    }

    #[test]
    fn other_texts_are_refused() {
        let good = description(ID, "Default", "https://ha.example.com/");
        assert!(found(std::slice::from_ref(&good)).is_ok());
        for bad in [
            String::new(),
            "x".into(),
            // A part missing, or there twice.
            good.replace("parameters?", ""),
            good.replace(";profile-directory?Default", ""),
            good.replace(";start-url?https://ha.example.com/", ""),
            good.replace("--app-id=", "--other="),
            good.replace(" --ip-edge-aumid=", " --other="),
            format!("{good};profile-directory?Default"),
            format!("{good};start-url?https://ha.example.com/"),
            good.replace(" --ip", &format!(" --app-id={OTHER_ID} --ip")),
            // Another order.
            good.replace("parameters?", "x;parameters?"),
            // Another channel of Edge.
            good.replace("Edge.Stable", "Edge.Beta"),
            format!("{good}{}", "a".repeat(MAX_DESCRIPTION)),
        ] {
            assert_eq!(
                found(std::slice::from_ref(&bad)),
                Err(NotOpened::NotFound),
                "{bad:.200}"
            );
        }
    }

    #[test]
    fn two_apps_are_ambiguous() {
        let url = "https://ha.example.com/";
        let one = description(ID, "Default", url);
        let other_site = description(OTHER_ID, "Default", "https://other.example/");
        assert_eq!(found(&[]), Err(NotOpened::NotFound));
        assert!(found(&[other_site.clone(), one.clone(), "x".into()]).is_ok());
        // Listed twice, still one app.
        assert!(found(&[one.clone(), one.clone()]).is_ok());
        for second in [
            description(ID, "Profile 1", url),
            description(OTHER_ID, "Default", url),
        ] {
            assert_eq!(
                found(&[one.clone(), other_site.clone(), second]),
                Err(NotOpened::Ambiguous)
            );
        }
    }

    #[test]
    fn starts_edge_with_three_arguments() {
        let mut started = None;
        let r = open(
            &page(),
            || {
                Some(vec![description(
                    ID,
                    "Profile 1",
                    "https://ha.example.com/",
                )])
            },
            || Some(PathBuf::from("edge")),
            |exe, args| {
                started = Some((exe.to_owned(), args.to_vec()));
                Ok(())
            },
        );
        assert_eq!(r, Ok(()));
        let (exe, args) = started.unwrap();
        assert_eq!(exe, PathBuf::from("edge"));
        assert_eq!(
            args,
            [
                "--profile-directory=Profile 1",
                "--app-id=abcdefghijklmnopabcdefghijklmnop",
                "--app-launch-url-for-shortcuts-menu-item=\
                 https://ha.example.com/lovelace/door?a=1&b=2#pop-up",
            ]
        );
    }

    /// Whatever goes wrong is an error, so that the caller opens the browser; Edge is only
    /// started when everything else is right.
    #[test]
    fn everything_else_falls_back() {
        let app = || Some(vec![description(ID, "Default", "https://ha.example.com/")]);
        let edge = || Some(PathBuf::from("edge"));
        let never = |_: &Path, _: &[String]| -> std::io::Result<()> { panic!("started") };
        assert_eq!(
            open(&page(), || None, edge, never),
            Err(NotOpened::LookupFailed)
        );
        assert_eq!(
            open(&page(), || Some(Vec::new()), edge, never),
            Err(NotOpened::NotFound)
        );
        assert_eq!(open(&page(), app, || None, never), Err(NotOpened::NoEdge));
        assert_eq!(
            open(&page(), app, edge, |_, _| {
                Err(std::io::Error::from_raw_os_error(5))
            }),
            Err(NotOpened::StartFailed(Some(5)))
        );
    }
}
