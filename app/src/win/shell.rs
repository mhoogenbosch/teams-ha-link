//! The only programs the app ever launches: Explorer for its own log folder and the default
//! browser for the fixed repository/manual URLs and, after a click in a camera popup, for a
//! page of the user's own Home Assistant (SPEC 7.4); with the setting `ha_open_in_app` that
//! page goes to Edge, in the Home Assistant app ([`super::edgeapp`]). An address is never
//! taken from MQTT: a message can only name a path below the address the user set on this PC
//! ([`teams_ha_link::core::hapage`]).

use std::path::Path;

use teams_ha_link::core::files::folder_target;
use teams_ha_link::core::hapage::HaPage;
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
    // SAFETY: fixed verb on a fixed URL, a checked page of the user's Home Assistant or our
    // own folder; no parameters are passed.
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

/// Opens a page of the user's own Home Assistant in the default browser, or with `in_app` in
/// the Home Assistant app in Edge; when that does not work, the browser after all. A
/// [`HaPage`] only exists after every check, and starts with `http://` or `https://`, so
/// Windows always takes it as a web address. On a thread of its own: starting a browser can
/// take seconds, and the engine must not wait for it.
pub fn open_page(page: &HaPage, in_app: bool) {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    let page = page.clone();
    let spawned = std::thread::Builder::new()
        .name("open-page".into())
        .spawn(move || {
            // The click gave this app the right to put a window in front (it received the
            // last input); it passes that on, so a browser that already runs can use it.
            // Without it Windows may only let its taskbar button flash. `ASFW_ANY`, because
            // the app does not know which process will show the page: the browser that starts
            // here often hands the address to one that already runs. Windows takes the right
            // back at the user's next input.
            // SAFETY: no pointers. Failing only means the browser may stay behind.
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            // Before the COM set-up below: the lookup waits, which does not belong on a
            // single-threaded apartment. After a slow lookup the right to come to the front may
            // be gone (the user clicked or typed meanwhile); the page then opens behind.
            if in_app {
                match super::edgeapp::open(&page) {
                    Ok(()) => {
                        tracing::info!("started Edge for the Home Assistant app");
                        return;
                    }
                    Err(why) => {
                        tracing::warn!(%why, "Home Assistant app not opened; using the browser");
                    }
                }
            }
            // SAFETY: COM for this thread only, as ShellExecuteW wants it; undone below when
            // it was set up here.
            let com =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            open(&HSTRING::from(page.as_str()));
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start the browser");
    }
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
