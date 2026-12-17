//! The only programs the app ever launches: Explorer for its own log folder and the default
//! browser for the fixed repository/manual URLs (SPEC 7.4). Targets are never taken from MQTT.

use std::path::Path;

use teams_ha_link::core::files::folder_target;
use teams_ha_link::core::{MANUAL_URL_EN, MANUAL_URL_NL, REPO_URL};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::HSTRING;

/// Fixed links.
#[derive(Clone, Copy, Debug)]
pub enum Link {
    Repository,
    ManualEn,
    ManualNl,
}

fn shell_execute(verb: &HSTRING, target: &HSTRING) {
    // SAFETY: fixed verb on a fixed URL or our own folder; no parameters are passed.
    unsafe {
        let _ = ShellExecuteW(None, verb, target, None, None, SW_SHOWNORMAL);
    }
}

fn open(target: &HSTRING) {
    shell_execute(&HSTRING::from("open"), target);
}

pub fn open_link(l: Link) {
    let url = match l {
        Link::Repository => REPO_URL,
        Link::ManualEn => MANUAL_URL_EN,
        Link::ManualNl => MANUAL_URL_NL,
    };
    open(&HSTRING::from(url));
}

/// Opens our own log folder in Explorer. The `explore` verb plus a trailing backslash make
/// sure only a folder can be opened, never a program with the same name.
pub fn open_folder(dir: &Path) {
    if dir.is_dir() {
        let target = folder_target(dir.as_os_str());
        shell_execute(
            &HSTRING::from("explore"),
            &HSTRING::from(target.as_os_str()),
        );
    }
}

/// A plain information message box (used when the window is about to close).
pub fn message_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    // SAFETY: owned, NUL-terminated strings; no owner window.
    unsafe {
        let _ = MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
