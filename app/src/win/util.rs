//! Small helpers for Win32 strings and errors.

use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_ACCESS_DENIED, WIN32_ERROR};
use windows::core::HRESULT;

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 buffer (possibly NUL-terminated) to `String`.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Maps a COM/Win32 error to a platform error, recognising "access denied".
pub fn map_err(e: &windows::core::Error) -> PlatformError {
    map_hresult(e.code())
}

pub fn map_hresult(code: HRESULT) -> PlatformError {
    if code == E_ACCESSDENIED || code == ERROR_ACCESS_DENIED.to_hresult() {
        PlatformError::AccessDenied
    } else {
        PlatformError::Other(format!("0x{:08x}", code.0))
    }
}

pub fn map_win32(code: WIN32_ERROR) -> PlatformError {
    map_hresult(code.to_hresult())
}
