//! Per-user Start-menu shortcut carrying the AppUserModelID (required for toasts from an
//! unpackaged app). Lives in the user's own Start-menu folder; no admin rights needed.

use std::path::{Path, PathBuf};

use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
use windows::core::{HSTRING, Interface, PCWSTR};

use super::AUMID;
use super::util::{from_wide, map_err};

pub const SHORTCUT_NAME: &str = "Teams HA Link.lnk";

pub fn shortcut_path() -> Option<PathBuf> {
    super::paths::start_menu_programs().map(|p| p.join(SHORTCUT_NAME))
}

fn current_target(link: &IShellLinkW, path: &Path) -> Option<String> {
    let pf: IPersistFile = link.cast().ok()?;
    // SAFETY: COM calls on valid interfaces with a NUL-terminated path and a sized buffer.
    unsafe {
        pf.Load(&HSTRING::from(path.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
        Some(from_wide(&buf))
    }
}

/// Creates the shortcut, or updates it when the exe moved. Must run on a COM thread.
pub fn ensure(exe: &Path) -> Result<(), PlatformError> {
    let Some(path) = shortcut_path() else {
        return Err(PlatformError::Other("Start menu folder not found".into()));
    };
    // SAFETY: COM activation on a COM-initialised thread.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| map_err(&e))?;
    let exe_s = exe.to_string_lossy().to_string();
    if path.exists() && current_target(&link, &path).is_some_and(|t| t.eq_ignore_ascii_case(&exe_s))
    {
        return Ok(());
    }
    // SAFETY: COM calls on valid interfaces with owned, NUL-terminated strings.
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| map_err(&e))?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))
            .map_err(|e| map_err(&e))?;
        link.SetDescription(&HSTRING::from("Teams HA Link"))
            .map_err(|e| map_err(&e))?;
        if let Some(dir) = exe.parent() {
            let _ = link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()));
        }
        let store: IPropertyStore = link.cast().map_err(|e| map_err(&e))?;
        let value = PROPVARIANT::from(AUMID);
        store
            .SetValue(&PKEY_AppUserModel_ID, &value)
            .map_err(|e| map_err(&e))?;
        store.Commit().map_err(|e| map_err(&e))?;
        let pf: IPersistFile = link.cast().map_err(|e| map_err(&e))?;
        pf.Save(&HSTRING::from(path.as_os_str()), true)
            .map_err(|e| map_err(&e))?;
    }
    let _ = PCWSTR::null();
    Ok(())
}

/// Removes the shortcut (used by "Remove app data").
pub fn remove() {
    if let Some(p) = shortcut_path() {
        let _ = std::fs::remove_file(p);
    }
}
