//! "Install for this user" (#38): copies the running exe to
//! `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`, points the shortcut and the Run
//! entry there, and hands over to the new copy. No administrator rights are needed.
//!
//! Security:
//! * Only our own running image is copied, through a new temporary file (created
//!   exclusively) that is read back and compared (size and SHA-256) before it replaces the
//!   installed exe.
//! * The install folder and its parent must not be links (reparse points), so the copy
//!   cannot be redirected elsewhere.
//! * After the handover nothing is started from the download folder; the downloaded copy
//!   is only deleted on request, and only when it is byte-for-byte our own image.

use std::fs;
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use teams_ha_link::core::backoff::random_u64;
use teams_ha_link::core::install::{
    CONFIRM_FLAG, DeleteError, DownloadDeletion, FAILED_EXE, FoundExe, HANDOVER_FLAG,
    INSTALLED_EXE, INSTALLED_FROM_FLAG, InstallError, PREVIOUS_EXE, UPDATED_FLAG, UPDATING_MARKER,
    Version, WATCH_FLAG, download_retry_outcome, file_id_known, file_index_id,
    handover_image_plausible, handover_process_plausible, install_dir, installed_exe,
    is_install_tmp_name, is_leftover_name, is_running, posix_delete_unsupported, removed_name,
    same_path, select_leftovers, transient_delete_error, version_block_ok,
};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use super::paths;

/// Largest exe we copy or compare (the app is about 12 MB).
const MAX_EXE: u64 = 64 * 1024 * 1024;
/// How long a freshly installed copy waits for the old one to exit.
const HANDOVER_WAIT_MS: u32 = 15_000;
/// How much longer it waits when the old copy still answers the single-instance check
/// after that: a slow shortcut, Autostart or engine stop must not leave no copy running
/// (#56).
pub const HANDOVER_EXTRA_WAIT_MS: u32 = 90_000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`.
pub fn target() -> Option<PathBuf> {
    paths::local_app_data().map(|l| installed_exe(&l))
}

/// True when `exe` is the installed copy.
pub fn is_installed(exe: &Path) -> bool {
    target().is_some_and(|t| same_file(&t, exe))
}

/// The identity of this process's exe, taken at the very start, before an update renames
/// it (#93 review L-A).
static OWN_EXE: std::sync::OnceLock<Option<(u64, [u8; 16])>> = std::sync::OnceLock::new();

/// Remembers which file this process runs from. Call first thing in `main`.
pub fn remember_own_exe() {
    let _ = OWN_EXE.get_or_init(|| std::env::current_exe().ok().and_then(|p| file_id(&p)));
}

/// Whether `path` is the file this process runs from (by file identity; false when
/// either is unknown).
fn is_own_exe(path: &Path) -> bool {
    match (OWN_EXE.get().copied().flatten(), file_id(path)) {
        (Some(own), Some(id)) => own == id,
        _ => false,
    }
}

/// Whether two paths name the same file. By file identity (volume serial number and file
/// id) when both can be opened and report a usable id, so a short 8.3 name, a `\\?\`
/// prefix or a hard link is recognised; otherwise by text (review, #49).
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (file_id(a), file_id(b)) {
        (Some(x), Some(y)) => x == y,
        _ => same_path(a, b),
    }
}

/// The identity of a file: its volume serial number and 128-bit file id (`FILE_ID_INFO`,
/// so ReFS ids fit), or the 64-bit file index where that is not available. A zero id means
/// the file system has no stable id (some network and FAT-like ones): unknown (#56).
fn file_id(path: &Path) -> Option<(u64, [u8; 16])> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    // No access rights: enough to read metadata, and it never blocks other programs.
    let f = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .ok()?;
    let handle = HANDLE(f.as_raw_handle());
    let mut info = FILE_ID_INFO::default();
    // SAFETY: a valid handle owned by `f`, and a writable FILE_ID_INFO of the given size.
    let ex = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    let id = if ex.is_ok() {
        (info.VolumeSerialNumber, info.FileId.Identifier)
    } else {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: a valid handle owned by `f` and a writable information struct.
        unsafe { GetFileInformationByHandle(handle, &raw mut info) }.ok()?;
        (
            u64::from(info.dwVolumeSerialNumber),
            file_index_id(info.nFileIndexHigh, info.nFileIndexLow),
        )
    };
    file_id_known(&id.1).then_some(id)
}

/// Why [`read_exe`] failed: the text from Windows, or larger than the app ever is.
enum ExeRead {
    Io(String),
    TooLarge,
}

fn read_exe(path: &Path) -> Result<Vec<u8>, ExeRead> {
    let f = fs::File::open(path).map_err(|e| ExeRead::Io(e.to_string()))?;
    let mut buf = Vec::new();
    f.take(MAX_EXE + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ExeRead::Io(e.to_string()))?;
    if buf.len() as u64 > MAX_EXE {
        return Err(ExeRead::TooLarge);
    }
    Ok(buf)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    teams_ha_link::core::tls::fingerprint(data)
}

fn is_reparse_point(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Largest version resource we read; ours is well under 2 KB.
const MAX_VERSION_INFO: u32 = 64 * 1024;
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;

/// An existing installed copy.
pub struct InstalledCopy {
    /// `None` when its version resource cannot be read.
    pub version: Option<Version>,
}

/// The installed copy, if there is one.
pub fn installed_copy() -> Option<InstalledCopy> {
    let t = target()?;
    t.is_file().then(|| InstalledCopy {
        version: exe_version(&t),
    })
}

/// An exe's version resource, read as data (nothing is loaded or run).
fn version_block(path: &Path) -> Option<Vec<u8>> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW};
    use windows::core::HSTRING;
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: NUL-terminated file name; the handle argument is optional.
    let size = unsafe { GetFileVersionInfoSizeW(&name, None) };
    if size == 0 || size > MAX_VERSION_INFO {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: the buffer is exactly `size` bytes, as the call requires.
    unsafe { GetFileVersionInfoW(&name, None, size, buf.as_mut_ptr().cast()) }.ok()?;
    // VerQueryValueW walks the block by its own lengths: refuse a block whose root length
    // does not fit the buffer (review L4).
    version_block_ok(&buf).then_some(buf)
}

/// Looks up `sub` in a version block and returns the bytes of the value, taken from `buf`
/// by offset: the pointer Windows returns only tells where in `buf` the value starts, and
/// is checked to lie inside it.
fn query<'a>(buf: &'a [u8], sub: &str, unit: usize) -> Option<&'a [u8]> {
    use windows::Win32::Storage::FileSystem::VerQueryValueW;
    use windows::core::HSTRING;
    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `buf` holds a version block from GetFileVersionInfoW; the sub-block name is
    // NUL-terminated.
    let ok =
        unsafe { VerQueryValueW(buf.as_ptr().cast(), &HSTRING::from(sub), &mut ptr, &mut len) };
    if !ok.as_bool() || ptr.is_null() {
        return None;
    }
    let off = (ptr as usize).checked_sub(buf.as_ptr() as usize)?;
    buf.get(off..off.checked_add((len as usize).checked_mul(unit)?)?)
}

/// The file version from a version block (`major.minor.patch`).
fn fixed_version(buf: &[u8]) -> Option<Version> {
    use windows::Win32::Storage::FileSystem::VS_FIXEDFILEINFO;
    let block = query(buf, "\\", 1)?;
    let block = block.get(..size_of::<VS_FIXEDFILEINFO>())?;
    let field = |i: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            block.get(i * 4..i * 4 + 4)?.try_into().ok()?,
        ))
    };
    // VS_FIXEDFILEINFO: dwSignature, dwStrucVersion, dwFileVersionMS, dwFileVersionLS, ...
    if field(0)? != VS_FFI_SIGNATURE {
        return None;
    }
    let (ms, ls) = (field(2)?, field(3)?);
    let hi = |v: u32| (v >> 16) as u16;
    let lo = |v: u32| (v & 0xffff) as u16;
    Some(Version(hi(ms), lo(ms), hi(ls)))
}

/// A string from the en-US / Unicode block we build with (`040904B0`).
fn version_string(buf: &[u8], key: &str) -> Option<String> {
    let bytes = query(buf, &format!("\\StringFileInfo\\040904B0\\{key}"), 2)?;
    let wide: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&c| c != 0)
        .collect();
    String::from_utf16(&wide).ok()
}

/// The file version from an exe's version resource.
pub fn exe_version(path: &Path) -> Option<Version> {
    fixed_version(&version_block(path)?)
}

/// The product name from an exe's version resource (#93 review L1).
pub fn exe_product_name(path: &Path) -> Option<String> {
    version_string(&version_block(path)?, "ProductName")
}

/// Older copies of the app in the install folder that may be offered for removal (#44).
/// Only `teams-ha-link*.exe` files whose version resource says Teams HA Link, that are not
/// the running exe and not running; see `core::install::select_leftovers` for `newest`.
pub fn find_leftovers(current_exe: &Path, newest: Option<Version>) -> Vec<PathBuf> {
    let Some(dir) = target().and_then(|t| t.parent().map(Path::to_path_buf)) else {
        return Vec::new();
    };
    if is_reparse_point(&dir) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let names: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_leftover_name))
        .map(|e| e.path())
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let (known, unknown) = super::process::running_images(is_leftover_name);
    let found: Vec<FoundExe> = names
        .into_iter()
        .take(32)
        .map(|path| {
            let plain_file = fs::symlink_metadata(&path).is_ok_and(|m| {
                m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            });
            let block = if plain_file {
                version_block(&path)
            } else {
                None
            };
            FoundExe {
                product_name: block
                    .as_deref()
                    .and_then(|b| version_string(b, "ProductName")),
                file_description: block
                    .as_deref()
                    .and_then(|b| version_string(b, "FileDescription")),
                version: block.as_deref().and_then(fixed_version),
                running: is_running(&path, &known, &unknown),
                plain_file,
                path,
            }
        })
        .collect();
    select_leftovers(&found, current_exe, newest)
}

/// Removes the older copies the user agreed to, checking each again right before. Returns
/// the files that could not be removed.
pub fn remove_leftovers(
    paths: &[PathBuf],
    current_exe: &Path,
    newest: Option<Version>,
) -> Vec<PathBuf> {
    let still = find_leftovers(current_exe, newest);
    let mut failed = Vec::new();
    for p in paths {
        if !still.iter().any(|s| same_path(s, p)) {
            continue;
        }
        match fs::remove_file(p) {
            Ok(()) => tracing::info!("removed an older copy from the install folder"),
            Err(e) => {
                tracing::warn!(error = %e, "could not remove an older copy");
                failed.push(p.clone());
            }
        }
    }
    failed
}

/// Copies our own running image to the install folder and returns the installed path.
pub fn install(current_exe: &Path) -> Result<PathBuf, InstallError> {
    let t = std::time::Instant::now();
    let image = read_exe(current_exe).map_err(|e| match e {
        ExeRead::Io(e) => InstallError::ReadOwnExe(e),
        ExeRead::TooLarge => InstallError::OwnExeTooLarge,
    })?;
    let read_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
    install_image(&image, read_ms, false)
}

/// Installs a verified update (#2): the same copy, read-back and rename as [`install`],
/// but the running installed exe is first renamed to [`PREVIOUS_EXE`] (Windows lets a
/// running exe be renamed, not replaced), which stays for a manual rollback. Returns the
/// installed path.
pub fn install_update(image: &[u8]) -> Result<PathBuf, InstallError> {
    install_image(image, 0, true)
}

fn install_image(image: &[u8], read_ms: u64, keep_previous: bool) -> Result<PathBuf, InstallError> {
    let lad = paths::local_app_data().ok_or(InstallError::NoAppDataFolder)?;
    let dir = install_dir(&lad);
    let programs = lad.join("Programs");
    if is_reparse_point(&programs) || is_reparse_point(&dir) {
        return Err(InstallError::FolderIsLink);
    }
    fs::create_dir_all(&dir).map_err(|e| InstallError::CreateFolder(e.to_string()))?;
    if is_reparse_point(&dir) {
        return Err(InstallError::FolderIsLink);
    }
    remove_stale_tmps(&dir);
    // Each part is timed: a slow one shows in the log (#54). Writing a new exe and reading
    // it back are where a virus scanner usually scans it.
    let ms = |t: std::time::Instant| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
    let hash = sha256(image);
    let target = dir.join(INSTALLED_EXE);
    let tmp = dir.join(format!(
        "{INSTALLED_EXE}.{:08x}.tmp",
        random_u64() & 0xffff_ffff
    ));
    let t = std::time::Instant::now();
    let written = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(image)?;
        f.sync_all()
    })();
    let write_ms = ms(t);
    let t = std::time::Instant::now();
    let verified = written
        .map_err(|e| InstallError::WriteCopy(e.to_string()))
        .and_then(|()| {
            let back = read_exe(&tmp).map_err(|e| match e {
                ExeRead::Io(e) => InstallError::ReadCopyBack(e),
                ExeRead::TooLarge => InstallError::CopyTooLarge,
            })?;
            if back.len() == image.len() && sha256(&back) == hash {
                Ok(())
            } else {
                Err(InstallError::CopyDiffers)
            }
        });
    let verify_ms = ms(t);
    if let Err(e) = verified {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let t = std::time::Instant::now();
    let previous = dir.join(PREVIOUS_EXE);
    let marker = dir.join(UPDATING_MARKER);
    let moved = keep_previous && target.exists();
    // Marks the window in which the installed exe is missing, so the next start knows an
    // update was interrupted (and not that the user deleted the exe).
    if moved && let Err(e) = fs::write(&marker, b"") {
        let _ = fs::remove_file(&tmp);
        return Err(InstallError::MarkUpdate(e.to_string()));
    }
    if moved && let Err(e) = move_to_previous(&target, &previous) {
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&marker);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        // Put the running exe back under its own name, so nothing changed.
        if moved && let Err(back) = fs::rename(&previous, &target) {
            tracing::warn!(error = %back, "could not move the previous exe back");
        } else {
            let _ = fs::remove_file(&marker);
        }
        return Err(InstallError::ReplaceExe(e.to_string()));
    }
    if moved {
        let _ = fs::remove_file(&marker);
    }
    tracing::info!(
        bytes = image.len(),
        read_ms,
        write_ms,
        verify_ms,
        rename_ms = ms(t),
        "installed for this user"
    );
    Ok(target)
}

/// Renames the installed exe (which may be running) to [`PREVIOUS_EXE`], replacing an older
/// rollback copy. Only a plain file is replaced, never a link.
fn move_to_previous(target: &Path, previous: &Path) -> Result<(), InstallError> {
    if let Ok(m) = fs::symlink_metadata(previous) {
        if !m.is_file() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(InstallError::RollbackNotPlain);
        }
        fs::remove_file(previous).map_err(|e| InstallError::RemoveOldRollback(e.to_string()))?;
    }
    fs::rename(target, previous).map_err(|e| InstallError::KeepPrevious(e.to_string()))
}

/// Starts the updated installed copy (#2); it waits for this process to exit and then
/// shows one toast that it was updated. With a token it reports a complete start through
/// the event named after it (#93 review M-1).
pub fn relaunch_update(
    installed: &Path,
    old_pid: u32,
    token: Option<&str>,
) -> Result<std::process::Child, String> {
    let mut cmd = std::process::Command::new(installed);
    // In the tray, like a start with Windows: an update never opens the window.
    cmd.arg(super::autostart::AUTOSTART_FLAG)
        .arg(HANDOVER_FLAG)
        .arg(old_pid.to_string())
        .arg(UPDATED_FLAG);
    if let Some(t) = token {
        cmd.arg(CONFIRM_FLAG).arg(t);
    }
    cmd.current_dir(installed.parent().unwrap_or(installed))
        .spawn()
        .map_err(|e| format!("start the updated copy: {e}"))
}

/// Starts the watch of an update from the previous exe (this version), which outlives
/// this process (#93 review M-1). Returns `Err` when it could not be started.
pub fn start_update_watch(version: Version) -> Result<(), String> {
    let dir = install_folder().ok_or("install folder not found")?;
    let previous = dir.join(PREVIOUS_EXE);
    // The previous exe must be this very program (renamed by the install), so a watch is
    // never started from an older copy that does not know it (#93 review L-A).
    if !is_plain_file(&previous) || !is_own_exe(&previous) {
        return Err("the previous exe is not this program".into());
    }
    std::process::Command::new(&previous)
        .arg(WATCH_FLAG)
        .arg(std::process::id().to_string())
        .arg(version.to_string())
        .current_dir(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("start the update watch: {e}"))
}

/// The watch's own check (#93 review L-A): it runs from [`PREVIOUS_EXE`] in the install
/// folder, and `old_pid`, if it still runs, runs from that folder too. Returns the folder
/// and the old process, opened once: the handle that was checked is the one the watch waits
/// on, so the PID cannot be reused in between (#93 review L4). `None` when it has quit.
pub fn watch_context(old_pid: u32) -> Result<(PathBuf, Option<Handover>), &'static str> {
    let dir = install_folder().ok_or("install folder not found")?;
    if !is_own_exe(&dir.join(PREVIOUS_EXE)) {
        return Err("not started as the previous exe of the install folder");
    }
    // SAFETY: SYNCHRONIZE and limited query rights only; closed by `Handover`'s Drop.
    let opened = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            old_pid,
        )
    };
    let Ok(h) = opened else {
        // Not running any more: it has already quit, which is what the watch waits for.
        return Ok((dir, None));
    };
    let process = Handover(h);
    let image = image_name(process.0).ok_or("the old process cannot be read")?;
    let folder = Path::new(&image)
        .parent()
        .ok_or("the old process has no folder")?;
    if !same_file(folder, &dir) {
        return Err("the old process does not run from the install folder");
    }
    Ok((dir, Some(process)))
}

/// After a rollback: starts the installed exe (the previous version again) in the tray,
/// after `old_pid` (the copy that installed the update) has quit. When there is no
/// installed exe (the rollback failed half-way), the previous exe is started instead, so
/// there is always a copy running (#93 review L-C).
pub fn start_after_rollback(old_pid: u32) -> Result<(), String> {
    let dir = install_folder().ok_or("install folder not found")?;
    let target = [dir.join(INSTALLED_EXE), dir.join(PREVIOUS_EXE)]
        .into_iter()
        .find(|p| is_plain_file(p))
        .ok_or("no exe to start")?;
    std::process::Command::new(&target)
        .arg(super::autostart::AUTOSTART_FLAG)
        .arg(HANDOVER_FLAG)
        .arg(old_pid.to_string())
        .current_dir(target.parent().unwrap_or(&target))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("start the previous version: {e}"))
}

/// Whether the installed exe is this program's own file again (#98): the update this copy
/// installed was undone by the watch (the previous exe, which is this file, was renamed
/// back) while this copy was too busy to quit. Then it must not quit for that update.
pub fn update_undone() -> bool {
    target().is_some_and(|t| is_plain_file(&t) && is_own_exe(&t))
}

/// The install folder, when it is not a link.
fn install_folder() -> Option<PathBuf> {
    let dir = target()?.parent()?.to_path_buf();
    (!is_reparse_point(&dir)).then_some(dir)
}

/// Puts the previous exe back after the updated copy did not start (#93 review M-1, M2):
/// the new installed exe is deleted, or when Windows still holds it, renamed to
/// [`FAILED_EXE`] (deleted at the next start); then [`PREVIOUS_EXE`] is renamed back to
/// the installed name.
pub fn roll_back_update() -> Result<(), String> {
    roll_back_in(&install_folder().ok_or("install folder not found")?)
}

fn roll_back_in(dir: &Path) -> Result<(), String> {
    if is_reparse_point(dir) {
        return Err("the install folder is a link; not rolling back".into());
    }
    let target = dir.join(INSTALLED_EXE);
    let previous = dir.join(PREVIOUS_EXE);
    if !is_plain_file(&previous) {
        return Err("there is no previous exe to go back to".into());
    }
    // The new copy has just exited; Windows may hold the file for a moment longer.
    let mut tries = 0;
    loop {
        match fs::remove_file(&target) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) if tries >= 20 => {
                // Still held (a virus scanner, a hung process): move it aside instead.
                let failed = dir.join(FAILED_EXE);
                if is_plain_file(&failed) {
                    let _ = fs::remove_file(&failed);
                }
                fs::rename(&target, &failed)
                    .map_err(|e2| format!("remove the new exe: {e}; move it aside: {e2}"))?;
                break;
            }
            Err(_) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    fs::rename(&previous, &target).map_err(|e| format!("put the previous exe back: {e}"))?;
    let _ = fs::remove_file(dir.join(UPDATING_MARKER));
    Ok(())
}

/// What the start found after an update.
#[derive(Debug, PartialEq, Eq)]
pub enum Tidied {
    Nothing,
    /// An update was interrupted while the installed exe was missing; the previous exe
    /// was put back.
    Recovered,
}

/// At startup (#93 review L2): when an update was interrupted between moving the installed
/// exe aside and putting the new one in place, the installed exe is missing while
/// [`PREVIOUS_EXE`] and the [`UPDATING_MARKER`] exist; the previous exe is renamed back.
/// This only runs when some copy of the app is started: the shortcut and Autostart point
/// at the missing exe. A deleted exe without the marker is left alone. Also deletes a
/// [`FAILED_EXE`] left by a rollback, and a stale marker.
pub fn tidy_after_update() -> Tidied {
    let Some(dir) = install_folder() else {
        return Tidied::Nothing;
    };
    match tidy_in(&dir) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "could not put the previous exe back after an interrupted update");
            Tidied::Nothing
        }
    }
}

fn tidy_in(dir: &Path) -> Result<Tidied, String> {
    if !dir.is_dir() || is_reparse_point(dir) {
        return Ok(Tidied::Nothing);
    }
    let failed = dir.join(FAILED_EXE);
    if is_plain_file(&failed) && fs::remove_file(&failed).is_ok() {
        tracing::info!("removed an updated exe that did not start");
    }
    let target = dir.join(INSTALLED_EXE);
    let previous = dir.join(PREVIOUS_EXE);
    let marker = dir.join(UPDATING_MARKER);
    if !is_plain_file(&marker) {
        return Ok(Tidied::Nothing);
    }
    if fs::symlink_metadata(&target).is_ok() || !is_plain_file(&previous) {
        // The update finished (or cannot be undone): the marker is stale.
        let _ = fs::remove_file(&marker);
        return Ok(Tidied::Nothing);
    }
    fs::rename(&previous, &target).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&marker);
    Ok(Tidied::Recovered)
}

/// A regular file, not a link or folder; the link itself is checked, not its target.
fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

/// Removes temporary copies an interrupted install left in the install folder (review L2):
/// only plain files named `teams-ha-link.exe.<hex>.tmp`, never links or folders, and
/// without following any link.
fn remove_stale_tmps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if !name.to_str().is_some_and(is_install_tmp_name) {
            continue;
        }
        let path = e.path();
        let plain = fs::symlink_metadata(&path)
            .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
        if plain {
            match fs::remove_file(&path) {
                Ok(()) => tracing::info!("removed a temporary copy left by an earlier install"),
                Err(e) => {
                    tracing::warn!(error = %e, "could not remove a temporary copy left by an earlier install");
                }
            }
        }
    }
}

/// Starts the installed copy, which waits for this process to exit before it starts.
pub fn relaunch(installed: &Path, from: &Path) -> Result<(), InstallError> {
    std::process::Command::new(installed)
        .arg(HANDOVER_FLAG)
        .arg(std::process::id().to_string())
        .arg(INSTALLED_FROM_FLAG)
        .arg(from)
        .current_dir(installed.parent().unwrap_or(installed))
        .spawn()
        .map(|_| ())
        .map_err(|e| InstallError::StartInstalledCopy(e.to_string()))
}

/// The process that installed us, kept open so it can be waited on again (#56).
pub struct Handover(HANDLE);

impl Handover {
    /// The process handle (SYNCHRONIZE), valid while this value lives.
    pub fn handle(&self) -> HANDLE {
        self.0
    }

    /// Waits up to `ms` for the process to exit. True when it has exited.
    pub fn wait_for_exit(&self, ms: u32) -> bool {
        // SAFETY: waits on a process handle with SYNCHRONIZE rights that we own.
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }

    /// The exit code of the process once it has exited; `None` while it runs or when it
    /// cannot be read. Needs the limited query right the handle is opened with.
    pub fn exit_code(&self) -> Option<u32> {
        use windows::Win32::System::Threading::GetExitCodeProcess;
        if !self.wait_for_exit(0) {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: a process handle with PROCESS_QUERY_LIMITED_INFORMATION that we own, and
        // a writable u32.
        unsafe { GetExitCodeProcess(self.0, &raw mut code) }.ok()?;
        Some(code)
    }
}

impl Drop for Handover {
    fn drop(&mut self) {
        // SAFETY: closes the process handle we own, once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Waits (bounded) until the process that installed us has exited, so the single-instance
/// check sees it gone. A PID can be reused once its process has exited, so a process that
/// was created after us is not waited for (review, #49). Returns the process when it is
/// the plausible installer, so the caller can wait longer if it is still running.
pub fn wait_for_handover(pid: u32) -> Option<Handover> {
    // SAFETY: opens a process handle with SYNCHRONIZE and limited query rights only, and
    // reads its times; the handle is closed by `Handover`'s Drop.
    let h = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
    }
    .ok()?;
    let process = Handover(h);
    // SAFETY: the pseudo handle of the current process needs no closing.
    let ours = creation_time(unsafe { GetCurrentProcess() });
    let plausible = match (creation_time(h), ours) {
        (Some(its), Some(ours)) => handover_process_plausible(its, ours),
        // Cannot tell: the wait is bounded, so waiting is the safe side.
        _ => true,
    };
    if !plausible {
        tracing::info!("the handover PID belongs to a newer process; not waiting");
        return None;
    }
    // Cannot read the image name: the wait is bounded, so waiting is the safe side.
    if image_name(h).is_some_and(|name| !handover_image_plausible(&name)) {
        tracing::info!("the handover PID belongs to another program; not waiting");
        return None;
    }
    process.wait_for_exit(HANDOVER_WAIT_MS);
    Some(process)
}

/// The full path of a process's image, if it can be read.
fn image_name(process: HANDLE) -> Option<String> {
    use windows::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: a process handle with limited query rights, a writable buffer and its length
    // in characters; `len` is updated to the characters written.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &raw mut len,
        )
    }
    .ok()?;
    buf.truncate(len as usize);
    Some(String::from_utf16_lossy(&buf))
}

/// A process's creation time as a FILETIME value.
fn creation_time(process: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: a process handle with query rights (or the current-process pseudo handle)
    // and four writable FILETIMEs.
    unsafe {
        GetProcessTimes(
            process,
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .ok()?;
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// How often, and how far apart, deleting the download is tried while the file is in use
/// (the copy that installed us may still be exiting, or a virus scanner has it open).
const DELETE_TRIES: u32 = 8;
const DELETE_RETRY: std::time::Duration = std::time::Duration::from_millis(250);

enum DeleteFailure {
    /// In use: worth another try.
    Busy(DeleteError),
    /// Marked for deletion, but the name is still there because another program has the
    /// file open. Opening it again would only fail with "access denied".
    Pending,
    Refused(DeleteError),
}

/// Deletes the downloaded copy that installed us, but only when it is not the installed
/// exe and its content is exactly our own image. Retries while the file is in use and
/// checks afterwards that the name is really gone; every failure is returned, never
/// swallowed.
pub fn delete_download(path: &Path, current_exe: &Path) -> Result<DownloadDeletion, DeleteError> {
    if is_installed(path) || same_file(path, current_exe) {
        return Err(DeleteError::InstalledCopy);
    }
    let ours = read_exe(current_exe).map_err(|e| match e {
        ExeRead::Io(e) => DeleteError::ReadOwnExe(e),
        ExeRead::TooLarge => DeleteError::OwnExeTooLarge,
    })?;
    let our_hash = sha256(&ours);
    // Only read when every try was in use; then a try has set it.
    let mut last = DeleteError::Delete(String::new());
    let mut marked = false;
    for attempt in 0..DELETE_TRIES {
        if attempt > 0 {
            std::thread::sleep(DELETE_RETRY);
        }
        if marked {
            // Already marked: only wait for the other program to let go.
            if fs::symlink_metadata(path).is_err() {
                tracing::info!(attempt, "deleted the downloaded copy");
                return Ok(DownloadDeletion::Deleted);
            }
            continue;
        }
        match delete_if_same(path, ours.len(), &our_hash) {
            Ok(()) => {
                tracing::info!(attempt, "deleted the downloaded copy");
                return Ok(DownloadDeletion::Deleted);
            }
            Err(DeleteFailure::Refused(e)) => return Err(e),
            Err(DeleteFailure::Busy(e)) => last = e,
            Err(DeleteFailure::Pending) => marked = true,
        }
    }
    download_retry_outcome(marked, last)
}

/// One attempt: opens the file without following links, with sharing that keeps others
/// from writing to it, compares its content through that same handle and marks it for
/// deletion on the handle, so the file that was checked is the file that is deleted.
fn delete_if_same(path: &Path, len: usize, hash: &[u8; 32]) -> Result<(), DeleteFailure> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
        FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FileDispositionInfo, FileDispositionInfoEx, SetFileInformationByHandle,
    };
    const GENERIC_READ: u32 = 0x8000_0000;
    let busy_or_refused = |e: &std::io::Error, what: fn(String) -> DeleteError| {
        if transient_delete_error(e.raw_os_error()) {
            DeleteFailure::Busy(what(e.to_string()))
        } else {
            DeleteFailure::Refused(what(e.to_string()))
        }
    };
    let file = match fs::OpenOptions::new()
        .read(true)
        .access_mode(GENERIC_READ | DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    {
        Ok(f) => f,
        // Already gone (deleted by hand, or a pending delete finished): nothing to do.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(busy_or_refused(&e, DeleteError::Open)),
    };
    let meta = file
        .metadata()
        .map_err(|e| DeleteFailure::Refused(DeleteError::Inspect(e.to_string())))?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(DeleteFailure::Refused(DeleteError::NotPlainFile));
    }
    let mut theirs = Vec::new();
    (&file)
        .take(MAX_EXE + 1)
        .read_to_end(&mut theirs)
        .map_err(|e| DeleteFailure::Refused(DeleteError::Inspect(e.to_string())))?;
    if theirs.len() != len || &sha256(&theirs) != hash {
        return Err(DeleteFailure::Refused(DeleteError::Differs));
    }
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // SAFETY: a valid handle owned by `file` (opened with DELETE access) and a correctly
    // sized FILE_DISPOSITION_INFO_EX. POSIX semantics remove the name right away, even
    // while another program (a scanner, Explorer) still has the file open.
    let set = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            std::ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    let set = match set {
        Err(e) if posix_delete_unsupported(Some(e.code().0 & 0xffff)) => {
            // FAT32, exFAT and many network drives do not offer POSIX semantics (review
            // N2): fall back to the plain delete-on-close disposition on the same handle.
            let plain = FILE_DISPOSITION_INFO {
                DeleteFile: u8::from(true),
            };
            // SAFETY: the same valid handle with DELETE access and a correctly sized
            // FILE_DISPOSITION_INFO. The name goes when the last handle closes.
            unsafe {
                SetFileInformationByHandle(
                    HANDLE(file.as_raw_handle()),
                    FileDispositionInfo,
                    std::ptr::from_ref(&plain).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            }
        }
        other => other,
    };
    drop(file);
    if let Err(e) = set {
        let io = std::io::Error::from_raw_os_error(e.code().0 & 0xffff);
        return Err(busy_or_refused(&io, DeleteError::Delete));
    }
    // Check that the name is really gone, not merely "delete pending".
    if fs::symlink_metadata(path).is_ok() {
        return Err(DeleteFailure::Pending);
    }
    Ok(())
}

/// What happened to the installed copy on "Remove app data".
pub enum Removal {
    /// Removed, moved to the temp folder, or there was none.
    Done,
    /// The running copy could only be moved aside inside the install folder; the user has
    /// to delete it after the app has closed.
    LeftBehind(PathBuf),
    /// It could not be removed or moved at all.
    Failed(PathBuf, String),
}

/// For "Remove app data": removes the installed copy. A running exe cannot be deleted but
/// can be renamed, so when we are the installed copy we move ourselves to the temp folder.
/// When that fails (the temp folder is on another volume, where a rename is not possible)
/// we rename ourselves inside the install folder instead and report it (review L3).
pub fn remove_installed_copy(current_exe: &Path) -> Removal {
    let Some(target) = target() else {
        return Removal::Done;
    };
    let Some(dir) = target.parent().map(Path::to_path_buf) else {
        return Removal::Done;
    };
    if is_reparse_point(&dir) {
        return Removal::Done;
    }
    let mut result = Removal::Done;
    if same_file(&target, current_exe) {
        let away = std::env::temp_dir().join(format!(
            "teams-ha-link-removed-{:08x}.exe",
            random_u64() & 0xffff_ffff
        ));
        if let Err(e) = fs::rename(&target, &away) {
            tracing::warn!(error = %e, "could not move the running installed copy to the temp folder");
            let aside = dir.join(removed_name(random_u64()));
            result = match fs::rename(&target, &aside) {
                Ok(()) => Removal::LeftBehind(aside),
                Err(e2) => Removal::Failed(target.clone(), e2.to_string()),
            };
        }
    } else if target.exists()
        && let Err(e) = fs::remove_file(&target)
    {
        result = Removal::Failed(target.clone(), e.to_string());
    }
    // The rollback copy of an update (#2) and what an update leaves behind go too.
    for name in [PREVIOUS_EXE, FAILED_EXE, UPDATING_MARKER] {
        let path = dir.join(name);
        if is_plain_file(&path)
            && !same_file(&path, current_exe)
            && let Err(e) = fs::remove_file(&path)
        {
            tracing::warn!(error = %e, file = name, "could not remove a file of an update");
        }
    }
    // Leftover temporary copies from an interrupted install, then the folder if empty.
    remove_stale_tmps(&dir);
    let _ = fs::remove_dir(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn same_file_goes_by_identity_not_text() {
        let dir = std::env::temp_dir().join(format!("thl-same-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.exe");
        let b = dir.join("b.exe");
        let link = dir.join("link.exe");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        fs::hard_link(&a, &link).unwrap();
        // Another spelling of the same file.
        let upper = PathBuf::from(a.to_string_lossy().to_uppercase());
        let verbatim = PathBuf::from(format!(r"\\?\{}", a.display()));
        assert!(same_file(&a, &upper));
        assert!(same_file(&a, &verbatim));
        // A hard link is the same file under another name; text comparison misses it.
        assert!(!same_path(&a, &link));
        assert!(same_file(&a, &link));
        // A different file is not, and a missing one falls back to text.
        assert!(!same_file(&a, &b));
        let missing = dir.join("missing.exe");
        assert!(same_file(&missing, &dir.join("MISSING.exe")));
        assert!(!same_file(&missing, &a));
        let _ = fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("thl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_interrupted_update_is_recovered_at_startup() {
        let dir = scratch("recover");
        let target = dir.join(INSTALLED_EXE);
        let previous = dir.join(PREVIOUS_EXE);
        let marker = dir.join(UPDATING_MARKER);
        // Nothing to do: no marker.
        assert_eq!(tidy_in(&dir), Ok(Tidied::Nothing));
        // A deleted exe without the marker is not brought back (L-2).
        fs::write(&previous, b"old").unwrap();
        assert_eq!(tidy_in(&dir), Ok(Tidied::Nothing));
        assert!(!target.exists());
        // Marker and installed exe both there: the update finished, the marker goes.
        fs::write(&target, b"new").unwrap();
        fs::write(&marker, b"").unwrap();
        assert_eq!(tidy_in(&dir), Ok(Tidied::Nothing));
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!marker.exists());
        // Interrupted: the installed exe is missing, the previous one comes back.
        fs::remove_file(&target).unwrap();
        fs::write(&marker, b"").unwrap();
        assert_eq!(tidy_in(&dir), Ok(Tidied::Recovered));
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!previous.exists());
        assert!(!marker.exists());
        // A folder under the previous name is not moved.
        fs::remove_file(&target).unwrap();
        fs::create_dir(&previous).unwrap();
        fs::write(&marker, b"").unwrap();
        assert_eq!(tidy_in(&dir), Ok(Tidied::Nothing));
        assert!(!target.exists());
        // A failed exe left by a rollback is deleted.
        fs::write(dir.join(FAILED_EXE), b"bad").unwrap();
        tidy_in(&dir).unwrap();
        assert!(!dir.join(FAILED_EXE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_handover_rolls_back_to_the_previous_exe() {
        let dir = scratch("rollback");
        let target = dir.join(INSTALLED_EXE);
        let previous = dir.join(PREVIOUS_EXE);
        assert!(roll_back_in(&dir).is_err());
        fs::write(&target, b"new").unwrap();
        assert!(roll_back_in(&dir).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        fs::write(&previous, b"old").unwrap();
        assert_eq!(roll_back_in(&dir), Ok(()));
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!previous.exists());

        // L-1: a new exe that can be neither deleted nor renamed (held without delete
        // sharing) makes the rollback fail without losing the previous exe; once it is
        // free, the rollback works. (A running exe, which can be renamed but not deleted,
        // takes the rename-aside path; that needs a running image and is not tested here.)
        fs::write(&previous, b"old2").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1) // FILE_SHARE_READ only
            .open(&target)
            .unwrap();
        let r = roll_back_in(&dir);
        drop(held);
        // Without delete sharing neither delete nor rename works: the rollback reports it
        // and leaves the previous exe where it is.
        assert!(r.is_err());
        assert!(previous.exists());
        assert_eq!(roll_back_in(&dir), Ok(()));
        assert_eq!(fs::read(&target).unwrap(), b"old2");
        let _ = fs::remove_dir_all(&dir);
    }
}
