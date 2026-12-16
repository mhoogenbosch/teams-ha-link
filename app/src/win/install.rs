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
    HANDOVER_FLAG, INSTALLED_EXE, INSTALLED_FROM_FLAG, Version, install_dir, installed_exe,
    same_path,
};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

use super::paths;

/// Largest exe we copy or compare (the app is about 12 MB).
const MAX_EXE: u64 = 64 * 1024 * 1024;
/// How long a freshly installed copy waits for the old one to exit.
const HANDOVER_WAIT_MS: u32 = 15_000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`.
pub fn target() -> Option<PathBuf> {
    paths::local_app_data().map(|l| installed_exe(&l))
}

/// True when `exe` is the installed copy.
pub fn is_installed(exe: &Path) -> bool {
    target().is_some_and(|t| same_path(&t, exe))
}

fn read_exe(path: &Path) -> Result<Vec<u8>, String> {
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    f.take(MAX_EXE + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > MAX_EXE {
        return Err("file too large".into());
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

/// The file version from an exe's version resource (`major.minor.patch`).
fn exe_version(path: &Path) -> Option<Version> {
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    use windows::core::{HSTRING, w};
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: NUL-terminated file name; the handle argument is optional.
    let size = unsafe { GetFileVersionInfoSizeW(&name, None) };
    if size == 0 || size > MAX_VERSION_INFO {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: the buffer is exactly `size` bytes, as the call requires.
    unsafe { GetFileVersionInfoW(&name, None, size, buf.as_mut_ptr().cast()) }.ok()?;
    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `buf` holds the version block filled above; on success `ptr` points inside it.
    let ok = unsafe { VerQueryValueW(buf.as_ptr().cast(), w!("\\"), &mut ptr, &mut len) };
    if !ok.as_bool() || ptr.is_null() || (len as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    // Read the fields from `buf` by offset instead of through the returned pointer: the
    // pointer only tells where in `buf` the block starts, and is checked to lie inside it.
    let off = (ptr as usize).checked_sub(buf.as_ptr() as usize)?;
    let block = buf.get(off..off.checked_add(size_of::<VS_FIXEDFILEINFO>())?)?;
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

/// Copies our own running image to the install folder and returns the installed path.
pub fn install(current_exe: &Path) -> Result<PathBuf, String> {
    let lad = paths::local_app_data().ok_or("local app data folder not found")?;
    let dir = install_dir(&lad);
    let programs = lad.join("Programs");
    if is_reparse_point(&programs) || is_reparse_point(&dir) {
        return Err("the install folder is a link; not installing".into());
    }
    fs::create_dir_all(&dir).map_err(|e| format!("create folder: {e}"))?;
    if is_reparse_point(&dir) {
        return Err("the install folder is a link; not installing".into());
    }
    let image = read_exe(current_exe).map_err(|e| format!("read own exe: {e}"))?;
    let hash = sha256(&image);
    let target = dir.join(INSTALLED_EXE);
    let tmp = dir.join(format!(
        "{INSTALLED_EXE}.{:08x}.tmp",
        random_u64() & 0xffff_ffff
    ));
    let written = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&image)?;
        f.sync_all()
    })();
    let verified = written
        .map_err(|e| format!("write copy: {e}"))
        .and_then(|()| {
            let back = read_exe(&tmp).map_err(|e| format!("read copy back: {e}"))?;
            if back.len() == image.len() && sha256(&back) == hash {
                Ok(())
            } else {
                Err("the copy does not match the running exe".into())
            }
        });
    if let Err(e) = verified {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("replace installed exe: {e}")
    })?;
    tracing::info!("installed for this user");
    Ok(target)
}

/// Starts the installed copy, which waits for this process to exit before it starts.
pub fn relaunch(installed: &Path, from: &Path) -> Result<(), String> {
    std::process::Command::new(installed)
        .arg(HANDOVER_FLAG)
        .arg(std::process::id().to_string())
        .arg(INSTALLED_FROM_FLAG)
        .arg(from)
        .current_dir(installed.parent().unwrap_or(installed))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("start installed copy: {e}"))
}

/// Waits (bounded) until the process that installed us has exited, so the single-instance
/// check sees it gone.
pub fn wait_for_handover(pid: u32) {
    // SAFETY: opens a process handle with SYNCHRONIZE only, waits on it with a timeout and
    // closes it.
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, HANDOVER_WAIT_MS);
            let _ = CloseHandle(h);
        }
    }
}

/// Deletes the downloaded copy that installed us, but only when it is not the installed
/// exe and its content is exactly our own image.
pub fn delete_download(path: &Path, current_exe: &Path) -> Result<(), String> {
    if is_installed(path) || same_path(path, current_exe) {
        return Err("that is the installed copy".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("not a plain file".into());
    }
    let theirs = read_exe(path)?;
    let ours = read_exe(current_exe)?;
    if theirs.len() != ours.len() || sha256(&theirs) != sha256(&ours) {
        return Err("the file differs from the installed app; not deleting it".into());
    }
    fs::remove_file(path).map_err(|e| e.to_string())?;
    tracing::info!("deleted the downloaded copy");
    Ok(())
}

/// For "Remove app data": removes the installed copy. A running exe cannot be deleted but
/// can be renamed, so when we are the installed copy we move ourselves to the temp folder
/// (cleaned up by Windows later) and then remove the empty install folder.
pub fn remove_installed_copy(current_exe: &Path) {
    let Some(target) = target() else { return };
    let Some(dir) = target.parent().map(Path::to_path_buf) else {
        return;
    };
    if is_reparse_point(&dir) {
        return;
    }
    if same_path(&target, current_exe) {
        let away = std::env::temp_dir().join(format!(
            "teams-ha-link-removed-{:08x}.exe",
            random_u64() & 0xffff_ffff
        ));
        if let Err(e) = fs::rename(&target, &away) {
            tracing::warn!(error = %e, "could not move the running installed copy away");
        }
    } else {
        let _ = fs::remove_file(&target);
    }
    // Leftover temporary copies from an interrupted install, then the folder if empty.
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(INSTALLED_EXE) && name.ends_with(".tmp") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let _ = fs::remove_dir(&dir);
}
