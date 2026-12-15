//! The only programs the app ever launches: Explorer for its own log folder and the default
//! browser for the fixed repository/manual URLs (SPEC 7.4). Targets are never taken from MQTT.

use std::path::Path;

use teams_ha_link::core::{MANUAL_URL_EN, MANUAL_URL_NL, REPO_URL};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

/// Fixed links.
#[derive(Clone, Copy, Debug)]
pub enum Link {
    Repository,
    ManualEn,
    ManualNl,
}

fn open(target: &HSTRING) {
    // SAFETY: "open" verb on a fixed URL or our own folder; no parameters are passed.
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), target, None, None, SW_SHOWNORMAL);
    }
}

pub fn open_link(l: Link) {
    let url = match l {
        Link::Repository => REPO_URL,
        Link::ManualEn => MANUAL_URL_EN,
        Link::ManualNl => MANUAL_URL_NL,
    };
    open(&HSTRING::from(url));
}

/// Opens our own log folder in Explorer.
pub fn open_folder(dir: &Path) {
    if dir.is_dir() {
        open(&HSTRING::from(dir.as_os_str()));
    }
}
