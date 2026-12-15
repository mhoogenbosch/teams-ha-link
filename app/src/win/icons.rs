//! Embedded artwork (see `assets/`): tray icons per state and the app icon.

use teams_ha_link::core::ico::best_entry;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, LR_DEFAULTCOLOR, SM_CXSMICON,
};

pub const TRAY_IDLE: &[u8] = include_bytes!("../../../assets/tray/tray-idle.ico");
pub const TRAY_MEETING: &[u8] = include_bytes!("../../../assets/tray/tray-meeting.ico");
pub const TRAY_MUTED: &[u8] = include_bytes!("../../../assets/tray/tray-muted.ico");
pub const TRAY_DISCONNECTED: &[u8] = include_bytes!("../../../assets/tray/tray-disconnected.ico");
pub const APP_PNG_256: &[u8] = include_bytes!("../../../assets/icon/app-256.png");

/// Tray states, matching the artwork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Meeting,
    Muted,
    Disconnected,
}

impl TrayState {
    fn bytes(self) -> &'static [u8] {
        match self {
            TrayState::Idle => TRAY_IDLE,
            TrayState::Meeting => TRAY_MEETING,
            TrayState::Muted => TRAY_MUTED,
            TrayState::Disconnected => TRAY_DISCONNECTED,
        }
    }
}

/// Creates a tray icon for the state at the current small-icon size (DPI aware).
pub fn tray_icon(state: TrayState) -> Option<tray_icon::Icon> {
    // SAFETY: plain metric query.
    let size: i32 = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 48);
    let entry = best_entry(state.bytes(), size.unsigned_abs())?;
    // SAFETY: the entry data is a complete PNG/DIB icon image from our embedded ICO; the API
    // copies it into a new icon handle, which `tray_icon::Icon` owns and destroys.
    let hicon = unsafe {
        CreateIconFromResourceEx(entry.data, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR)
    }
    .ok()?;
    Some(tray_icon::Icon::from_handle(hicon.0 as isize))
}
