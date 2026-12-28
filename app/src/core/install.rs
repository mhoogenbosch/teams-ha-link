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
/// Command-line flag: the auto-updater installed us (#2); show one toast saying so.
pub const UPDATED_FLAG: &str = "--updated";
/// The exe an update replaced, kept in the install folder for a manual rollback (#2). The
/// next update replaces it.
pub const PREVIOUS_EXE: &str = "teams-ha-link.previous.exe";
/// A new exe that did not start and could not be deleted during the rollback; deleted at
/// the next start (#93 review).
pub const FAILED_EXE: &str = "teams-ha-link.failed.exe";
/// Exists in the install folder from moving the installed exe aside until the new one is
/// in place, so the next start can tell an interrupted update from a deleted exe.
pub const UPDATING_MARKER: &str = "teams-ha-link.updating";
/// `--watch-update <pid> <version>`: started from the previous exe by the copy that just
/// installed an update; starts the new version and waits until it reports it has started,
/// else puts the previous version back (#93 review M-1).
pub const WATCH_FLAG: &str = "--watch-update";
/// `--confirm-start <token>`: the new version reports a complete start through the event
/// named after the token (see `core::update::start_event_name`).
pub const CONFIRM_FLAG: &str = "--confirm-start";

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

/// Whether an `--installed-from` path may be offered for deletion: a local absolute path
/// with a drive letter (`C:\...`), no network or device path, no `..`, and an `.exe` name.
/// Checked once at start (review nit).
pub fn valid_installed_from(p: &Path) -> bool {
    let Some(s) = p.to_str() else {
        return false;
    };
    let b = s.as_bytes();
    let drive =
        b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    drive
        && !s.split(['\\', '/']).any(|c| c == "..")
        && file_name(p).is_some_and(|n| {
            n.rsplit_once('.')
                .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("exe"))
        })
}

/// Values taken from the command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub handover_pid: Option<u32>,
    pub installed_from: Option<PathBuf>,
    /// Started by the auto-updater (#2).
    pub updated: bool,
    /// Watch the start of an update: the PID of the copy that installed it and its version.
    pub watch: Option<(u32, Version)>,
    /// Report a complete start under this token (16 lowercase hex digits).
    pub confirm: Option<String>,
}

/// A token for [`CONFIRM_FLAG`]: exactly 16 lowercase hex digits.
pub fn is_confirm_token(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Parses the install-related flags; everything else is ignored.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> LaunchArgs {
    let mut out = LaunchArgs::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == HANDOVER_FLAG {
            out.handover_pid = it.next().and_then(|p| p.parse().ok());
        } else if a == UPDATED_FLAG {
            out.updated = true;
        } else if a == WATCH_FLAG {
            let pid = it.next().and_then(|p| p.parse().ok());
            let version = it.next().and_then(|v| Version::parse(&v));
            out.watch = pid.zip(version);
        } else if a == CONFIRM_FLAG {
            out.confirm = it.next().filter(|t| is_confirm_token(t));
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

/// `ProductName` and `FileDescription` in our version resource (#44).
pub const PRODUCT_NAME: &str = "Teams HA Link";

/// Whether a file name in the install folder looks like another copy of the app:
/// `teams-ha-link*.exe` (any case), but not the installed exe itself (#44).
pub fn is_leftover_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("teams-ha-link")
        && lower
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        && !lower.eq_ignore_ascii_case(INSTALLED_EXE)
        && !lower.eq_ignore_ascii_case(PREVIOUS_EXE)
        && !lower.eq_ignore_ascii_case(FAILED_EXE)
        && !lower.contains(['/', '\\', ':'])
}

/// The last path component, splitting on both `\\` and `/` (also in tests on Linux).
fn file_name(p: &Path) -> Option<&str> {
    p.to_str()?
        .rsplit(['\\', '/'])
        .next()
        .filter(|n| !n.is_empty())
}

/// An exe found in the install folder, with what was read about it.
#[derive(Clone, Debug, Default)]
pub struct FoundExe {
    pub path: PathBuf,
    /// A regular file, not a link or folder.
    pub plain_file: bool,
    pub product_name: Option<String>,
    pub file_description: Option<String>,
    /// The file version from the version resource, when readable.
    pub version: Option<Version>,
    pub running: bool,
}

/// Whether `path` is the image of a running process. `known` are full image paths of
/// running processes; `unknown_names` are exe names of processes whose path could not be
/// read, which count as running for every file with that name.
pub fn is_running(path: &Path, known: &[PathBuf], unknown_names: &[String]) -> bool {
    known.iter().any(|k| same_path(k, path))
        || file_name(path).is_some_and(|n| unknown_names.iter().any(|u| u.eq_ignore_ascii_case(n)))
}

/// Older copies of the app that may be offered for removal (#44): a plain
/// `teams-ha-link*.exe` file (not the installed exe) whose version resource says
/// Teams HA Link in both `ProductName` and `FileDescription`, that is not the running exe
/// and is not running. Everything else is left alone.
///
/// `newest`: after an install only copies at most this version count as older; a newer copy
/// or one without a readable version is not offered (review, #49). `None` (Remove app data)
/// takes every copy, whatever its version.
pub fn select_leftovers(
    found: &[FoundExe],
    current_exe: &Path,
    newest: Option<Version>,
) -> Vec<PathBuf> {
    found
        .iter()
        .filter(|f| {
            file_name(&f.path).is_some_and(is_leftover_name)
                && f.plain_file
                && f.product_name.as_deref() == Some(PRODUCT_NAME)
                && f.file_description.as_deref() == Some(PRODUCT_NAME)
                && !f.running
                && !same_path(&f.path, current_exe)
                && newest.is_none_or(|max| f.version.is_some_and(|v| v <= max))
        })
        .map(|f| f.path.clone())
        .collect()
}

/// Smallest valid version block: the `VS_VERSIONINFO` header (`wLength`, `wValueLength`,
/// `wType`) plus the key `VS_VERSION_INFO` with its terminating NUL, in UTF-16.
pub const VERSION_HEADER_LEN: usize = 6 + 16 * 2;

/// Whether a version block read from a file is safe to hand to `VerQueryValueW`: its root
/// length (`wLength`, the first 16-bit value) lies between the header size and the size of
/// the buffer (review L4).
pub fn version_block_ok(buf: &[u8]) -> bool {
    let [lo, hi, ..] = *buf else {
        return false;
    };
    let len = usize::from(u16::from_le_bytes([lo, hi]));
    (VERSION_HEADER_LEN..=buf.len()).contains(&len)
}

/// Whether `name` is a temporary copy written by an install: `teams-ha-link.exe.<hex>.tmp`.
/// One is left behind when the app quits during the copy step (review L2).
pub fn is_install_tmp_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower
        .strip_prefix(INSTALLED_EXE)
        .and_then(|r| r.strip_prefix('.'))
        .and_then(|r| r.strip_suffix(".tmp"))
        .is_some_and(|hex| {
            (1..=16).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Name for a running installed copy that is moved aside inside the install folder when it
/// cannot be moved to the temp folder (another volume). It matches `teams-ha-link*.exe`, so
/// the next install offers it as an older copy to remove (#44, review L3).
pub fn removed_name(rnd: u64) -> String {
    format!("teams-ha-link.removed-{:08x}.exe", rnd & 0xffff_ffff)
}

/// Whether a Windows error from deleting the downloaded copy is worth another try: access
/// denied (an image that is still running, a delete still pending) or a sharing or lock
/// violation (a scanner has it open). Everything else is reported at once.
pub fn transient_delete_error(code: Option<i32>) -> bool {
    matches!(code, Some(5 | 32 | 33))
}

/// A 64-bit file index (`nFileIndexHigh`/`nFileIndexLow`) as a 128-bit file id, laid out
/// like `FILE_ID_128` on little-endian Windows.
pub fn file_index_id(high: u32, low: u32) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&((u64::from(high) << 32) | u64::from(low)).to_le_bytes());
    id
}

/// Whether a file id identifies a file. Some network and FAT-like file systems report 0
/// (#56); then the paths are compared as text instead.
pub fn file_id_known(id: &[u8; 16]) -> bool {
    id.iter().any(|b| *b != 0)
}

/// Whether the process found under the handover PID can be the copy that started us: it
/// must have been created before us. A later process got the PID after the installer had
/// already exited, so there is nothing to wait for (review, #49). Times are Windows
/// FILETIME values (100 ns since 1601).
pub fn handover_process_plausible(its_creation: u64, our_creation: u64) -> bool {
    its_creation <= our_creation
}

/// Whether the image under the handover PID can be a copy of this app: an `.exe` whose
/// file name starts with `teams-ha-link` (any case), such as the installed copy or a
/// download like `teams-ha-link-x64 (1).exe`. Another program that got the PID is not
/// waited for (#56 review N1).
pub fn handover_image_plausible(image: &str) -> bool {
    let name = image
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(image)
        .to_ascii_lowercase();
    name.starts_with("teams-ha-link")
        && std::path::Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// One step of "Install for this user" (#54), in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStep {
    /// Copy our image to the install folder, write it to disk and read it back.
    Copy,
    /// Start the installed copy (it waits until this copy has exited).
    Start,
    /// Point the Start-menu shortcut to the installed copy.
    Shortcut,
    /// Point "Start with Windows" to the installed copy (only when it was on).
    Autostart,
    /// Everything ran; this copy quits.
    Done,
}

impl InstallStep {
    /// The text shown for this step.
    pub fn label(self) -> super::i18n::T {
        use super::i18n::T;
        match self {
            Self::Copy => T::InstallStepCopy,
            Self::Start => T::InstallStepStart,
            Self::Shortcut => T::InstallStepShortcut,
            Self::Autostart => T::InstallStepAutostart,
            Self::Done => T::InstallDone,
        }
    }
}

/// What the install worker reports to the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallEvent {
    /// This step starts now ([`InstallStep::Done`]: everything ran).
    Step(InstallStep),
    /// The install stopped; the reason is shown.
    Failed(InstallError),
}

/// Why installing for this user, or installing an update, stopped. The window says the kind
/// in the user's language and shows the text from Windows as it is; the log uses the
/// English `Display`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    NoAppDataFolder,
    /// The install folder (or `Programs`) is a link; the app does not install through it.
    FolderIsLink,
    /// Our own exe could not be read; the text is from Windows.
    ReadOwnExe(String),
    /// Our own exe is larger than the app ever is.
    OwnExeTooLarge,
    CreateFolder(String),
    WriteCopy(String),
    ReadCopyBack(String),
    /// The copy read back is larger than the app ever is.
    CopyTooLarge,
    /// The copy read back differs from the running exe.
    CopyDiffers,
    MarkUpdate(String),
    /// The rollback copy is not a plain file; the update does not replace it.
    RollbackNotPlain,
    RemoveOldRollback(String),
    KeepPrevious(String),
    ReplaceExe(String),
    StartInstalledCopy(String),
    /// The install worker could not be started.
    StartWorker(String),
    /// The install worker ended without saying it was done.
    Stopped,
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAppDataFolder => write!(f, "local app data folder not found"),
            Self::FolderIsLink => write!(f, "the install folder is a link; not installing"),
            Self::ReadOwnExe(e) => write!(f, "read own exe: {e}"),
            Self::OwnExeTooLarge => write!(f, "read own exe: file too large"),
            Self::CreateFolder(e) => write!(f, "create folder: {e}"),
            Self::WriteCopy(e) => write!(f, "write copy: {e}"),
            Self::ReadCopyBack(e) => write!(f, "read copy back: {e}"),
            Self::CopyTooLarge => write!(f, "read copy back: file too large"),
            Self::CopyDiffers => write!(f, "the copy does not match the running exe"),
            Self::MarkUpdate(e) => write!(f, "mark the update: {e}"),
            Self::RollbackNotPlain => {
                write!(f, "the rollback copy is not a plain file; not updating")
            }
            Self::RemoveOldRollback(e) => write!(f, "remove the old rollback copy: {e}"),
            Self::KeepPrevious(e) => write!(f, "keep the previous exe: {e}"),
            Self::ReplaceExe(e) => write!(f, "replace installed exe: {e}"),
            Self::StartInstalledCopy(e) => write!(f, "start installed copy: {e}"),
            Self::StartWorker(e) => write!(f, "start the install: {e}"),
            Self::Stopped => write!(f, "the install stopped unexpectedly"),
        }
    }
}

/// Why deleting the downloaded copy did not work. Shown like [`InstallError`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteError {
    /// The path is the installed copy (or our own exe); it is never deleted.
    InstalledCopy,
    /// Our own exe could not be read to compare with; the text is from Windows.
    ReadOwnExe(String),
    OwnExeTooLarge,
    Open(String),
    /// The opened file could not be inspected or read; the text is from Windows.
    Inspect(String),
    NotPlainFile,
    /// Its content is not our own image; it is not deleted.
    Differs,
    Delete(String),
    /// Still in use after the last try; the last `Open` or `Delete` failure.
    InUse(Box<DeleteError>),
}

impl DeleteError {
    /// The text from Windows in it, if any.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::ReadOwnExe(e) | Self::Open(e) | Self::Inspect(e) | Self::Delete(e) => Some(e),
            Self::InUse(inner) => inner.detail(),
            _ => None,
        }
    }
}

impl std::fmt::Display for DeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InstalledCopy => write!(f, "that is the installed copy"),
            Self::ReadOwnExe(e) | Self::Inspect(e) => write!(f, "{e}"),
            Self::OwnExeTooLarge => write!(f, "file too large"),
            Self::Open(e) => write!(f, "open: {e}"),
            Self::NotPlainFile => write!(f, "not a plain file"),
            Self::Differs => write!(
                f,
                "the file differs from the installed app; not deleting it"
            ),
            Self::Delete(e) => write!(f, "delete: {e}"),
            Self::InUse(last) => write!(f, "the file is still in use ({last})"),
        }
    }
}

/// The steps that run, in order (without [`InstallStep::Done`]).
pub fn install_steps(autostart_on: bool) -> Vec<InstallStep> {
    let mut v = vec![InstallStep::Copy, InstallStep::Start, InstallStep::Shortcut];
    if autostart_on {
        v.push(InstallStep::Autostart);
    }
    v
}

/// For the progress bar: the 1-based number of `current`, the number of steps, and the
/// part already done when `current` starts. [`InstallStep::Done`] (or a step not in the
/// list) counts as all done.
pub fn install_progress(steps: &[InstallStep], current: InstallStep) -> (usize, usize, f32) {
    let total = steps.len();
    match steps.iter().position(|s| *s == current) {
        Some(i) if total > 0 => (i + 1, total, i as f32 / total as f32),
        _ => (total, total, 1.0),
    }
}

/// How deleting the download ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadDeletion {
    /// The name is gone.
    Deleted,
    /// Marked for deletion, but another program still has the file open: Windows removes
    /// it when that program closes it. Not "in use" in the sense of "try again".
    Pending,
}

/// The result after the last try: a file that was marked for deletion is pending, not
/// still in use (review, #49).
pub fn download_retry_outcome(
    marked: bool,
    last: DeleteError,
) -> Result<DownloadDeletion, DeleteError> {
    if marked {
        Ok(DownloadDeletion::Pending)
    } else {
        Err(DeleteError::InUse(Box::new(last)))
    }
}

/// Whether a Windows error from the POSIX-semantics delete means the file system does not
/// offer it (FAT32, exFAT, many network drives): invalid parameter or not supported. Then
/// the plain delete-on-close disposition is tried on the same handle.
pub fn posix_delete_unsupported(code: Option<i32>) -> bool {
    matches!(code, Some(50 | 87))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_block_root_length_is_checked() {
        let block = |len: u16, size: usize| {
            let mut b = vec![0u8; size];
            b[..2].copy_from_slice(&len.to_le_bytes());
            b
        };
        assert!(version_block_ok(&block(100, 100)));
        assert!(version_block_ok(&block(100, 200)));
        assert!(version_block_ok(&block(38, 38)));
        // Longer than the buffer, or shorter than the header: refused.
        assert!(!version_block_ok(&block(101, 100)));
        assert!(!version_block_ok(&block(37, 100)));
        assert!(!version_block_ok(&block(0, 100)));
        assert!(!version_block_ok(&[]));
        assert!(!version_block_ok(&[1]));
    }

    #[test]
    fn moved_aside_copy_is_offered_later() {
        let n = removed_name(0x1234_5678_9abc);
        assert_eq!(n, "teams-ha-link.removed-56789abc.exe");
        assert!(is_leftover_name(&n));
    }

    #[test]
    fn installed_from_must_be_a_local_absolute_exe_path() {
        let ok = |s: &str| valid_installed_from(Path::new(s));
        assert!(ok(r"C:\Users\a\Downloads\teams-ha-link-x64.exe"));
        assert!(ok(r"d:/tools/Teams-HA-Link.EXE"));
        assert!(!ok(r"\\server\share\teams-ha-link.exe"));
        assert!(!ok(r"\\?\C:\x\teams-ha-link.exe"));
        assert!(!ok(r"Downloads\teams-ha-link.exe"));
        assert!(!ok(r"C:teams-ha-link.exe"));
        assert!(!ok(r"C:\Users\a\..\b\teams-ha-link.exe"));
        assert!(!ok(r"C:\Users\a\Downloads\notes.txt"));
        assert!(!ok(r"C:\Users\a\Downloads\.exe"));
        assert!(!ok(""));
    }

    #[test]
    fn delete_errors_worth_retrying() {
        assert!(transient_delete_error(Some(5)));
        assert!(transient_delete_error(Some(32)));
        assert!(transient_delete_error(Some(33)));
        assert!(!transient_delete_error(Some(2)));
        assert!(!transient_delete_error(None));
    }

    #[test]
    fn install_tmp_names() {
        assert!(is_install_tmp_name("teams-ha-link.exe.0a1b2c3d.tmp"));
        assert!(is_install_tmp_name("TEAMS-HA-LINK.EXE.0A1B2C3D.TMP"));
        assert!(is_install_tmp_name("teams-ha-link.exe.f.tmp"));
        // Not ours, or not a temporary copy: never touched.
        assert!(!is_install_tmp_name("teams-ha-link.exe"));
        assert!(!is_install_tmp_name("teams-ha-link.exe.tmp"));
        assert!(!is_install_tmp_name("teams-ha-link.exe..tmp"));
        assert!(!is_install_tmp_name("teams-ha-link.exe.xyz.tmp"));
        assert!(!is_install_tmp_name("teams-ha-link.exe.0a1b2c3d.tmp.exe"));
        assert!(!is_install_tmp_name(
            "teams-ha-link.exe.0a1b2c3d0a1b2c3d0.tmp"
        ));
        assert!(!is_install_tmp_name("other.exe.0a1b2c3d.tmp"));
        assert!(!is_install_tmp_name("teams-ha-link-x64.exe.0a1b2c3d.tmp"));
    }

    #[test]
    fn install_steps_and_progress() {
        use InstallStep::{Autostart, Copy, Done, Shortcut, Start};
        assert_eq!(install_steps(false), vec![Copy, Start, Shortcut]);
        assert_eq!(install_steps(true), vec![Copy, Start, Shortcut, Autostart]);
        let steps = install_steps(true);
        assert_eq!(install_progress(&steps, Copy), (1, 4, 0.0));
        assert_eq!(install_progress(&steps, Shortcut), (3, 4, 0.5));
        assert_eq!(install_progress(&steps, Autostart), (4, 4, 0.75));
        assert_eq!(install_progress(&steps, Done), (4, 4, 1.0));
        // Autostart was off: that step is not in the list, and never shows.
        assert_eq!(
            install_progress(&install_steps(false), Autostart),
            (3, 3, 1.0)
        );
        assert_eq!(install_progress(&[], Copy), (0, 0, 1.0));
        // Every step has its own text.
        let labels: Vec<_> = [Copy, Start, Shortcut, Autostart, Done]
            .iter()
            .map(|s| s.label())
            .collect();
        for (i, a) in labels.iter().enumerate() {
            assert!(!labels[i + 1..].contains(a));
        }
    }

    #[test]
    fn a_zero_file_id_is_unknown() {
        assert!(!file_id_known(&[0; 16]));
        assert!(!file_id_known(&file_index_id(0, 0)));
        assert!(file_id_known(&file_index_id(0, 1)));
        assert!(file_id_known(&file_index_id(1, 0)));
        let mut refs = [0u8; 16];
        refs[15] = 1; // only the high half, as a 128-bit ReFS id can be
        assert!(file_id_known(&refs));
        assert_ne!(file_index_id(1, 0), file_index_id(0, 1));
    }

    #[test]
    fn handover_image_must_be_this_app() {
        assert!(handover_image_plausible(
            r"C:\Users\u\AppData\Local\Programs\TeamsHaLink\teams-ha-link.exe"
        ));
        assert!(handover_image_plausible(
            r"C:\Users\u\Downloads\Teams-HA-Link-x64 (1).EXE"
        ));
        assert!(!handover_image_plausible(
            r"C:\Windows\System32\notepad.exe"
        ));
        assert!(!handover_image_plausible(r"C:\teams-ha-link\other.exe"));
        assert!(!handover_image_plausible(r"C:\x\teams-ha-link.txt"));
    }

    #[test]
    fn a_reused_handover_pid_is_not_waited_for() {
        // The installer started before us: wait for it.
        assert!(handover_process_plausible(100, 200));
        assert!(handover_process_plausible(200, 200));
        // Created after us: the PID was reused by another process.
        assert!(!handover_process_plausible(201, 200));
    }

    #[test]
    fn a_file_marked_for_deletion_is_pending_not_in_use() {
        let busy = || DeleteError::Open("sharing violation".into());
        assert_eq!(
            download_retry_outcome(true, busy()),
            Ok(DownloadDeletion::Pending)
        );
        let e = download_retry_outcome(false, busy()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "the file is still in use (open: sharing violation)"
        );
        assert_eq!(e.detail(), Some("sharing violation"));
    }

    #[test]
    fn posix_delete_falls_back_only_when_unsupported() {
        assert!(posix_delete_unsupported(Some(50)));
        assert!(posix_delete_unsupported(Some(87)));
        // A busy or refused file is not a reason to try the other disposition.
        assert!(!posix_delete_unsupported(Some(5)));
        assert!(!posix_delete_unsupported(Some(32)));
        assert!(!posix_delete_unsupported(Some(2)));
        assert!(!posix_delete_unsupported(None));
        // The two classifications never overlap.
        for c in 0..2000 {
            assert!(!(posix_delete_unsupported(Some(c)) && transient_delete_error(Some(c))));
        }
    }

    fn app_exe(path: &str) -> FoundExe {
        FoundExe {
            path: PathBuf::from(path),
            plain_file: true,
            product_name: Some(PRODUCT_NAME.into()),
            file_description: Some(PRODUCT_NAME.into()),
            version: Some(Version(0, 1, 0)),
            running: false,
        }
    }

    #[test]
    fn leftover_names() {
        assert!(is_leftover_name("teams-ha-link-x64.exe"));
        assert!(is_leftover_name("Teams-HA-Link-arm64.EXE"));
        assert!(is_leftover_name("teams-ha-link (1).exe"));
        assert!(!is_leftover_name("teams-ha-link.exe"));
        assert!(!is_leftover_name("TEAMS-HA-LINK.EXE"));
        // The rollback copy the updater keeps (#2) is not a leftover.
        assert!(!is_leftover_name("teams-ha-link.previous.exe"));
        assert!(!is_leftover_name("teams-ha-link-x64.exe.tmp"));
        assert!(!is_leftover_name("teams-ha-link-x64.dll"));
        assert!(!is_leftover_name("other.exe"));
        assert!(!is_leftover_name("my-teams-ha-link.exe"));
    }

    #[test]
    fn leftover_selection() {
        let dir = r"C:\L\Programs\TeamsHaLink\";
        let current = PathBuf::from(format!("{dir}teams-ha-link.exe"));
        let old = app_exe(&format!("{dir}teams-ha-link-x64.exe"));
        let installed = app_exe(&format!("{dir}teams-ha-link.exe"));
        let running = FoundExe {
            running: true,
            ..app_exe(&format!("{dir}teams-ha-link-arm64.exe"))
        };
        let foreign = FoundExe {
            product_name: Some("Something Else".into()),
            ..app_exe(&format!("{dir}teams-ha-link-tool.exe"))
        };
        let no_resource = FoundExe {
            product_name: None,
            file_description: None,
            ..app_exe(&format!("{dir}teams-ha-link-old.exe"))
        };
        let half = FoundExe {
            file_description: Some("Other".into()),
            ..app_exe(&format!("{dir}teams-ha-link-half.exe"))
        };
        let link = FoundExe {
            plain_file: false,
            ..app_exe(&format!("{dir}teams-ha-link-link.exe"))
        };
        let other_name = app_exe(&format!("{dir}renamed.exe"));
        let found = [
            old.clone(),
            installed,
            running,
            foreign,
            no_resource,
            half,
            link,
            other_name,
        ];
        assert_eq!(
            select_leftovers(&found, &current, None),
            vec![old.path.clone()]
        );
        // The running exe itself is never offered, whatever its name.
        assert_eq!(
            select_leftovers(std::slice::from_ref(&old), &old.path, None),
            Vec::<PathBuf>::new()
        );
        assert_eq!(select_leftovers(&[], &current, None), Vec::<PathBuf>::new());
    }

    #[test]
    fn after_an_install_only_older_copies_are_offered() {
        let dir = r"C:\Users\a\AppData\Local\Programs\TeamsHaLink\";
        let current = PathBuf::from(format!("{dir}{INSTALLED_EXE}"));
        let ours = Version(0, 1, 2);
        let older = app_exe(&format!("{dir}teams-ha-link-old.exe"));
        let same = FoundExe {
            version: Some(ours),
            ..app_exe(&format!("{dir}teams-ha-link-same.exe"))
        };
        let newer = FoundExe {
            version: Some(Version(0, 2, 0)),
            ..app_exe(&format!("{dir}teams-ha-link-new.exe"))
        };
        let unknown = FoundExe {
            version: None,
            ..app_exe(&format!("{dir}teams-ha-link-unknown.exe"))
        };
        let found = [older.clone(), same.clone(), newer.clone(), unknown.clone()];
        assert_eq!(
            select_leftovers(&found, &current, Some(ours)),
            vec![older.path.clone(), same.path.clone()]
        );
        // Remove app data takes every copy.
        assert_eq!(
            select_leftovers(&found, &current, None),
            vec![older.path, same.path, newer.path, unknown.path]
        );
    }

    #[test]
    fn running_detection() {
        let p = Path::new(r"C:\L\Programs\TeamsHaLink\teams-ha-link-x64.exe");
        assert!(is_running(
            p,
            &[PathBuf::from(
                r"c:/l/programs/teamshalink/TEAMS-HA-LINK-X64.EXE"
            )],
            &[]
        ));
        assert!(!is_running(
            p,
            &[PathBuf::from(r"C:\Other\teams-ha-link-x64.exe")],
            &[]
        ));
        // A process with this exe name whose path could not be read counts as running.
        assert!(is_running(p, &[], &["Teams-HA-Link-x64.exe".to_owned()]));
        assert!(!is_running(p, &[], &["teams-ha-link.exe".to_owned()]));
    }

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
        assert!(!a.updated);
        let u = parse_args([HANDOVER_FLAG, "7", UPDATED_FLAG].map(String::from));
        assert_eq!(u.handover_pid, Some(7));
        assert!(u.updated);
        assert_eq!(u.installed_from, None);
        assert_eq!(u.watch, None);
        assert_eq!(u.confirm, None);
        // The update watch and the start confirmation (#93 review M-1).
        let w = parse_args([WATCH_FLAG, "42", "0.3.1"].map(String::from));
        assert_eq!(w.watch, Some((42, Version(0, 3, 1))));
        assert_eq!(
            parse_args([WATCH_FLAG, "42", "v0.3"].map(String::from)).watch,
            None
        );
        assert_eq!(
            parse_args([WATCH_FLAG, "x", "0.3.1"].map(String::from)).watch,
            None
        );
        let c = parse_args(
            [
                HANDOVER_FLAG,
                "7",
                UPDATED_FLAG,
                CONFIRM_FLAG,
                "0123456789abcdef",
            ]
            .map(String::from),
        );
        assert_eq!(c.confirm.as_deref(), Some("0123456789abcdef"));
        for bad in [
            "0123456789ABCDEF",
            "0123456789abcde",
            "0123456789abcdef0",
            "../x",
            "",
        ] {
            assert_eq!(
                parse_args([CONFIRM_FLAG, bad].map(String::from)).confirm,
                None,
                "{bad}"
            );
        }
        assert!(!is_leftover_name(FAILED_EXE));
    }
}
