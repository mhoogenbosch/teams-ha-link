//! Single instance: a named mutex in the session namespace, plus a named event that a second
//! launch signals to bring the existing window to the front.

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::PCWSTR;

use super::util::wide;

const MUTEX_NAME: &str = "Local\\TeamsHaLink.Instance";
const EVENT_NAME: &str = "Local\\TeamsHaLink.Show";

/// Held for the life of the first instance.
pub struct Instance {
    _mutex: HANDLE,
    event: HANDLE,
}

// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Instance {}
// SAFETY: as above; the handle is only waited on.
unsafe impl Sync for Instance {}

pub enum Acquire {
    First(Instance),
    AlreadyRunning,
}

pub fn acquire() -> Acquire {
    let m = wide(MUTEX_NAME);
    let e = wide(EVENT_NAME);
    // SAFETY: creating named kernel objects with default security in the session namespace.
    unsafe {
        let mutex = CreateMutexW(None, true, PCWSTR(m.as_ptr()));
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        let Ok(mutex) = mutex else {
            // Cannot tell: behave as the first instance rather than refusing to start.
            return Acquire::First(Instance {
                _mutex: HANDLE::default(),
                event: HANDLE::default(),
            });
        };
        if already {
            let _ = CloseHandle(mutex);
            return Acquire::AlreadyRunning;
        }
        let event = CreateEventW(None, false, false, PCWSTR(e.as_ptr())).unwrap_or_default();
        Acquire::First(Instance {
            _mutex: mutex,
            event,
        })
    }
}

/// Asks the running instance to show its window.
pub fn signal_existing() {
    let e = wide(EVENT_NAME);
    // SAFETY: opens and signals a named event, then closes the handle.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(e.as_ptr())) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
}

impl Instance {
    /// Spawns a thread that calls `on_show` whenever another launch signals us.
    pub fn listen(&self, on_show: impl Fn() + Send + 'static) {
        if self.event.is_invalid() {
            return;
        }
        let ev = self.event.0 as usize;
        std::thread::spawn(move || {
            let h = HANDLE(ev as *mut _);
            loop {
                // SAFETY: waits on an event handle owned by `Instance`, which lives as long
                // as the process.
                let r = unsafe { WaitForSingleObject(h, INFINITE) };
                if r.0 != 0 {
                    break;
                }
                on_show();
            }
        });
    }
}
