//! Microphone/camera usage from the privacy "ConsentStore" in HKCU (read-only). The fallback
//! when the documented sources (sensor activity monitor, audio sessions) do not work.
//!
//! On older builds each app that used the device has a subkey with `LastUsedTimeStart` and
//! `LastUsedTimeStop` (FILETIME as QWORD). Desktop apps live one level deeper, under
//! `NonPackaged`. Build 26300 lists the apps without those values (#75); the rules in
//! [`teams_ha_link::core::capture`] then return "no timestamps" instead of "not in use".

use teams_ha_link::core::capture::{ConsentEntry, ConsentReading, Usage, evaluate_consent};
use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

use super::util::{from_wide, map_win32, wide};

const BASE: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
/// Package family name of new Teams.
pub const TEAMS_PACKAGE: &str = "MSTeams_8wekyb3d8bbwe";

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by RegOpenKeyExW and is closed once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(parent: HKEY, sub: &str) -> Result<Key, PlatformError> {
    let w = wide(sub);
    let mut h = HKEY::default();
    // SAFETY: `w` is NUL-terminated and outlives the call; `h` receives the handle.
    let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(w.as_ptr()), Some(0), KEY_READ, &mut h) };
    if rc == ERROR_SUCCESS {
        Ok(Key(h))
    } else {
        Err(map_win32(rc))
    }
}

fn subkeys(k: &Key) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..4096u32 {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: buffer/length describe writable memory; optional outputs are omitted.
        let rc = unsafe {
            RegEnumKeyExW(
                k.0,
                i,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        out.push(from_wide(&buf[..len as usize]));
    }
    out
}

fn qword(k: &Key, sub: &str, name: &str) -> Option<u64> {
    let ws = wide(sub);
    let wn = wide(name);
    let mut v: u64 = 0;
    let mut size = std::mem::size_of::<u64>() as u32;
    // SAFETY: strings are NUL-terminated; the output buffer is a u64 with matching size.
    let rc = unsafe {
        RegGetValueW(
            k.0,
            PCWSTR(ws.as_ptr()),
            PCWSTR(wn.as_ptr()),
            RRF_RT_REG_QWORD,
            None,
            Some((&raw mut v).cast()),
            Some(&mut size),
        )
    };
    (rc == ERROR_SUCCESS).then_some(v)
}

fn entry(k: &Key, app: String, non_packaged: bool) -> ConsentEntry {
    ConsentEntry {
        start: qword(k, &app, "LastUsedTimeStart"),
        stop: qword(k, &app, "LastUsedTimeStop"),
        app,
        non_packaged,
    }
}

/// Reads usage for `capability` (`microphone` or `webcam`).
pub fn usage(capability: &str) -> Result<ConsentReading, PlatformError> {
    let root = match open(HKEY_CURRENT_USER, &format!(r"{BASE}\{capability}")) {
        Ok(k) => k,
        // No key: the device was never used.
        Err(e) if is_not_found(&e) => return Ok(ConsentReading::Known(Usage::default())),
        Err(e) => return Err(e),
    };
    let mut entries = Vec::new();
    for name in subkeys(&root) {
        if name == "NonPackaged" {
            match open(root.0, "NonPackaged") {
                Ok(np) => {
                    for app in subkeys(&np) {
                        entries.push(entry(&np, app, true));
                    }
                }
                Err(PlatformError::Other(_)) => {}
                Err(e) => return Err(e),
            }
        } else {
            entries.push(entry(&root, name, false));
        }
    }
    Ok(evaluate_consent(&entries, TEAMS_PACKAGE))
}

/// `true` when the error just means "no such key" (device never used).
fn is_not_found(e: &PlatformError) -> bool {
    matches!(e, PlatformError::Other(s) if *s == format!("0x{:08x}", ERROR_FILE_NOT_FOUND.to_hresult().0))
}
