//! Minutes since the last keyboard or mouse input in this Windows session (#5), from
//! `GetLastInputInfo`: only the time of the last input event, which Windows keeps anyway.
//! No hooks, no raw input: the app never sees which key or button it was.

use teams_ha_link::core::idle;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

/// Whole minutes since the last input, or `None` when Windows does not say.
pub fn idle_minutes() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).ok()?,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid, writable LASTINPUTINFO with `cbSize` set.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return None;
    }
    // Read after the last input time, so `now` is never before it (except across the
    // 49.7-day wrap, which the wrapping subtraction handles).
    // SAFETY: no arguments, cannot fail.
    let now = unsafe { GetTickCount() };
    Some(idle::minutes_between(info.dwTime, now))
}
