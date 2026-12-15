//! Microphone/camera usage from the privacy "ConsentStore" in HKCU (read-only).
//!
//! Each app that used the device has a subkey with `LastUsedTimeStart` and
//! `LastUsedTimeStop` (FILETIME as QWORD). The device is in use while start > 0 and stop == 0.
//! Desktop apps live one level deeper, under `NonPackaged`.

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

/// Usage of one capability.
#[derive(Debug, Default, Clone, Copy)]
pub struct Usage {
    pub any: bool,
    pub teams: bool,
}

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

fn in_use(k: &Key, sub: &str) -> bool {
    let start = qword(k, sub, "LastUsedTimeStart").unwrap_or(0);
    let stop = qword(k, sub, "LastUsedTimeStop").unwrap_or(1);
    start > 0 && stop == 0
}

/// Reads usage for `capability` (`microphone` or `webcam`).
pub fn usage(capability: &str) -> Result<Usage, PlatformError> {
    let root = open(HKEY_CURRENT_USER, &format!(r"{BASE}\{capability}"))?;
    let mut u = Usage::default();
    for name in subkeys(&root) {
        if name == "NonPackaged" {
            match open(root.0, "NonPackaged") {
                Ok(np) => {
                    for app in subkeys(&np) {
                        if in_use(&np, &app) {
                            u.any = true;
                        }
                    }
                }
                Err(PlatformError::Other(_)) => {}
                Err(e) => return Err(e),
            }
        } else if in_use(&root, &name) {
            u.any = true;
            if name.eq_ignore_ascii_case(TEAMS_PACKAGE) {
                u.teams = true;
            }
        }
    }
    Ok(u)
}

/// `true` when the error just means "no such key" (device never used).
pub fn is_not_found(e: &PlatformError) -> bool {
    matches!(e, PlatformError::Other(s) if *s == format!("0x{:08x}", ERROR_FILE_NOT_FOUND.to_hresult().0))
}
