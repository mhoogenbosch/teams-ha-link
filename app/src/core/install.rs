//! "Install for this user" (#38): pure helpers. The Windows side (copying, shortcut, Run
//! entry, relaunch) lives in `win::install`.
//!
//! The installed copy lives in `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`, the
//! standard per-user program folder (no administrator rights). It is also the fixed place
//! a future updater replaces.

use std::path::{Path, PathBuf};

/// Folder under `%LOCALAPPDATA%\Programs`.
pub const INSTALL_FOLDER: &str = "TeamsHaLink";
/// File name of the installed exe (the same for x64 and ARM64).
pub const INSTALLED_EXE: &str = "teams-ha-link.exe";
/// Command-line flag: wait for the process with this id to end before starting (handover
/// from the copy that just installed us).
pub const HANDOVER_FLAG: &str = "--handover";
/// Command-line flag: the path of the copy that installed us, offered for deletion.
pub const INSTALLED_FROM_FLAG: &str = "--installed-from";

/// `<local app data>\Programs\TeamsHaLink`.
pub fn install_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("Programs").join(INSTALL_FOLDER)
}

/// `<local app data>\Programs\TeamsHaLink\teams-ha-link.exe`.
pub fn installed_exe(local_app_data: &Path) -> PathBuf {
    install_dir(local_app_data).join(INSTALLED_EXE)
}

/// Windows paths compare case-insensitively; `/` and `\` are the same.
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// The exe path in a Run entry written by the app: `"C:\...\x.exe" --autostart`.
pub fn run_entry_exe(value: &str) -> Option<PathBuf> {
    let v = value.trim();
    let path = if let Some(rest) = v.strip_prefix('"') {
        rest.split_once('"')?.0
    } else {
        v.split_whitespace().next()?
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// What to do about an existing "Start with Windows" entry at start-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunRepair {
    /// Nothing to do.
    None,
    /// The entry points to an exe that no longer exists.
    Missing(PathBuf),
    /// The installed copy runs, but the entry points to another copy.
    OtherCopy(PathBuf),
}

/// Decides whether to offer repairing the Run entry. A copy outside the install folder
/// never asks to take over an entry that points to an existing exe, so running a download
/// once does not steal autostart from the installed copy.
pub fn run_repair(
    entry_exe: Option<&Path>,
    current_exe: &Path,
    current_is_installed: bool,
    entry_exists: bool,
) -> RunRepair {
    let Some(entry) = entry_exe else {
        return RunRepair::None;
    };
    if same_path(entry, current_exe) {
        return RunRepair::None;
    }
    if !entry_exists {
        return RunRepair::Missing(entry.to_path_buf());
    }
    if current_is_installed {
        return RunRepair::OtherCopy(entry.to_path_buf());
    }
    RunRepair::None
}

/// Values taken from the command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub handover_pid: Option<u32>,
    pub installed_from: Option<PathBuf>,
}

/// Parses the install-related flags; everything else is ignored.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> LaunchArgs {
    let mut out = LaunchArgs::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == HANDOVER_FLAG {
            out.handover_pid = it.next().and_then(|p| p.parse().ok());
        } else if a == INSTALLED_FROM_FLAG {
            out.installed_from = it
                .next()
                .filter(|p| !p.is_empty() && p.len() <= 1024)
                .map(PathBuf::from);
        }
    }
    out
}

/// A program version as `major.minor.patch` (pre-release and build parts are ignored, as
/// in the exe's version resource).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u16, pub u16, pub u16);

impl Version {
    /// Parses `1.2.3`, `1.2.3-beta.1` or `1.2.3+build`; `None` when it is not a version.
    pub fn parse(s: &str) -> Option<Self> {
        let core = s.split(['-', '+']).next()?;
        let mut it = core.split('.').map(|p| p.parse::<u16>().ok());
        let v = Self(it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(v)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Whether installing this copy over an existing installed copy must be confirmed: when
/// the installed version is newer, or unknown (unreadable). Same or older: no question.
pub fn confirm_replace(running: Version, installed: Option<Version>) -> bool {
    installed.is_none_or(|i| i > running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert_eq!(Version::parse("0.1.1"), Some(Version(0, 1, 1)));
        assert_eq!(Version::parse("1.20.3-beta.1"), Some(Version(1, 20, 3)));
        assert_eq!(Version::parse("1.2.3+abc"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("a.b.c"), None);
        assert_eq!(Version::parse(""), None);
        assert_eq!(Version(0, 10, 2).to_string(), "0.10.2");
    }

    #[test]
    fn replace_needs_confirmation_only_for_newer_or_unknown() {
        let running = Version(0, 1, 1);
        // Installed copy is newer: ask (minor and patch compared numerically, not as text).
        assert!(confirm_replace(running, Some(Version(0, 1, 2))));
        assert!(confirm_replace(running, Some(Version(0, 2, 0))));
        assert!(confirm_replace(Version(0, 9, 0), Some(Version(0, 10, 0))));
        // Unknown version: ask.
        assert!(confirm_replace(running, None));
        // Same or older: no question.
        assert!(!confirm_replace(running, Some(Version(0, 1, 1))));
        assert!(!confirm_replace(running, Some(Version(0, 1, 0))));
        assert!(!confirm_replace(Version(1, 0, 0), Some(Version(0, 99, 99))));
    }

    #[test]
    fn paths() {
        let lad = Path::new(r"C:\Users\a\AppData\Local");
        assert_eq!(
            installed_exe(lad),
            Path::new(r"C:\Users\a\AppData\Local")
                .join("Programs")
                .join("TeamsHaLink")
                .join("teams-ha-link.exe")
        );
        assert!(same_path(
            Path::new(r"C:\Users\A\appdata\x.EXE"),
            Path::new("c:/users/a/AppData/x.exe")
        ));
        assert!(!same_path(
            Path::new(r"C:\a\x.exe"),
            Path::new(r"C:\b\x.exe")
        ));
    }

    #[test]
    fn run_entry_parsing() {
        assert_eq!(
            run_entry_exe(r#""C:\Program Files\x\a.exe" --autostart"#),
            Some(PathBuf::from(r"C:\Program Files\x\a.exe"))
        );
        assert_eq!(
            run_entry_exe(r"C:\x\a.exe --autostart"),
            Some(PathBuf::from(r"C:\x\a.exe"))
        );
        assert_eq!(run_entry_exe(r#""unterminated"#), None);
        assert_eq!(run_entry_exe("  "), None);
    }

    #[test]
    fn run_repair_rules() {
        let inst = Path::new(r"C:\L\Programs\TeamsHaLink\teams-ha-link.exe");
        let dl = Path::new(r"C:\Users\a\Downloads\teams-ha-link-x64.exe");
        // Entry points here, or there is none.
        assert_eq!(run_repair(None, inst, true, false), RunRepair::None);
        assert_eq!(run_repair(Some(inst), inst, true, true), RunRepair::None);
        // Missing target: always offered.
        assert_eq!(
            run_repair(Some(dl), inst, true, false),
            RunRepair::Missing(dl.to_path_buf())
        );
        assert_eq!(
            run_repair(Some(inst), dl, false, false),
            RunRepair::Missing(inst.to_path_buf())
        );
        // The installed copy takes over from another existing copy ...
        assert_eq!(
            run_repair(Some(dl), inst, true, true),
            RunRepair::OtherCopy(dl.to_path_buf())
        );
        // ... but a download never takes over from the installed copy.
        assert_eq!(run_repair(Some(inst), dl, false, true), RunRepair::None);
    }

    #[test]
    fn args() {
        let a = parse_args(
            [
                "--autostart",
                HANDOVER_FLAG,
                "1234",
                INSTALLED_FROM_FLAG,
                r"C:\Users\a\Downloads\x.exe",
            ]
            .map(String::from),
        );
        assert_eq!(a.handover_pid, Some(1234));
        assert_eq!(
            a.installed_from,
            Some(PathBuf::from(r"C:\Users\a\Downloads\x.exe"))
        );
        assert_eq!(
            parse_args([HANDOVER_FLAG.to_owned()]),
            LaunchArgs::default()
        );
        assert_eq!(
            parse_args([HANDOVER_FLAG, "abc"].map(String::from)).handover_pid,
            None
        );
    }
}
