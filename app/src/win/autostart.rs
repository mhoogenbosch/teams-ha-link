//! "Start with Windows": a value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! This is the only persistence the app has, and only when the user ticks the box.

use std::path::Path;

use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::PCWSTR;

use super::util::{from_wide, map_win32, wide};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "TeamsHaLink";
/// Command-line flag used by the Run entry: start hidden in the tray.
pub const AUTOSTART_FLAG: &str = "--autostart";

fn command(exe: &Path) -> String {
    format!("\"{}\" {AUTOSTART_FLAG}", exe.display())
}

fn read() -> Option<String> {
    let k = wide(RUN_KEY);
    let v = wide(VALUE);
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: strings are NUL-terminated; the buffer size is given in bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(k.as_ptr()),
            PCWSTR(v.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    (rc == ERROR_SUCCESS).then(|| from_wide(&buf))
}

/// The exe the "Start with Windows" entry points to, if there is an entry.
pub fn entry_exe() -> Option<std::path::PathBuf> {
    read().and_then(|v| teams_ha_link::core::install::run_entry_exe(&v))
}

/// Whether autostart is on for this exe.
pub fn is_enabled(exe: &Path) -> bool {
    read().is_some_and(|v| v.eq_ignore_ascii_case(&command(exe)))
}

pub fn set(exe: &Path, on: bool) -> Result<(), PlatformError> {
    let k = wide(RUN_KEY);
    let v = wide(VALUE);
    let mut h = HKEY::default();
    // SAFETY: opening a key in the user's own hive with set-value access.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(k.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut h,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(map_win32(rc));
    }
    let rc = if on {
        let data = wide(&command(exe));
        // SAFETY: REG_SZ data as UTF-16 bytes including the terminating NUL.
        let bytes =
            unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
        // SAFETY: valid key handle and NUL-terminated value name.
        unsafe { RegSetValueExW(h, PCWSTR(v.as_ptr()), None, REG_SZ, Some(bytes)) }
    } else {
        // SAFETY: valid key handle and NUL-terminated value name.
        let rc = unsafe { RegDeleteValueW(h, PCWSTR(v.as_ptr())) };
        if rc == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
            ERROR_SUCCESS
        } else {
            rc
        }
    };
    // SAFETY: closes the handle opened above.
    unsafe {
        let _ = RegCloseKey(h);
    }
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(map_win32(rc))
    }
}
