//! A hidden (never shown) top-level window on its own thread that receives session lock/unlock,
//! sleep/resume and log-off/shutdown notifications.

use std::sync::OnceLock;

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::RegisterSuspendResumeNotification;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK,
    WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSRegisterSessionNotification,
    WTSSessionInfoEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW,
    MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, RegisterClassW,
    TranslateMessage, WINDOW_EX_STYLE, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION,
    WM_WTSSESSION_CHANGE, WNDCLASSW, WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
    WTS_SESSION_UNLOCK,
};
use windows::core::w;

/// Asks Windows whether the current session is locked right now. `None` when that cannot be
/// determined; the signal then stays unknown until the first lock/unlock notification.
pub fn current_session_locked() -> Option<bool> {
    let mut buf = windows::core::PWSTR::null();
    let mut len = 0u32;
    // SAFETY: Windows allocates the buffer and reports its size; it is freed below.
    unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &raw mut buf,
            &raw mut len,
        )
        .ok()?;
    }
    if buf.is_null() {
        return None;
    }
    let result = if (len as usize) >= std::mem::size_of::<WTSINFOEXW>() {
        // SAFETY: the buffer holds at least one WTSINFOEXW (checked above); it is copied out
        // with an unaligned read, so the buffer's alignment does not matter.
        let info: WTSINFOEXW = unsafe { buf.0.cast::<WTSINFOEXW>().read_unaligned() };
        if info.Level == 1 {
            // SAFETY: Level 1 means the union holds WTSInfoExLevel1.
            let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
            match u32::try_from(flags) {
                Ok(WTS_SESSIONSTATE_LOCK) => Some(true),
                Ok(WTS_SESSIONSTATE_UNLOCK) => Some(false),
                _ => None,
            }
        } else {
            None
        }
    } else {
        None
    };
    // SAFETY: frees the buffer WTSQuerySessionInformationW allocated.
    unsafe { WTSFreeMemory(buf.0.cast()) };
    result
}

struct Hooks {
    tx: UnboundedSender<PlatformEvent>,
    on_end_session: Box<dyn Fn() + Send + Sync>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(h) = HOOKS.get() {
        match msg {
            WM_WTSSESSION_CHANGE => {
                let code = wp.0 as u32;
                if code == WTS_SESSION_LOCK {
                    let _ = h.tx.send(PlatformEvent::SessionLocked(true));
                } else if code == WTS_SESSION_UNLOCK {
                    let _ = h.tx.send(PlatformEvent::SessionLocked(false));
                } else if code == WTS_SESSION_LOGOFF {
                    (h.on_end_session)();
                }
            }
            WM_POWERBROADCAST => {
                let code = wp.0 as u32;
                if code == PBT_APMSUSPEND {
                    let _ = h.tx.send(PlatformEvent::Suspend);
                } else if code == PBT_APMRESUMEAUTOMATIC || code == PBT_APMRESUMESUSPEND {
                    let _ = h.tx.send(PlatformEvent::Resume);
                }
                return LRESULT(1);
            }
            WM_QUERYENDSESSION => return LRESULT(1),
            WM_ENDSESSION => {
                if wp.0 != 0 {
                    // Log-off or shutdown: publish offline and save before the process ends.
                    (h.on_end_session)();
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // SAFETY: default handling for every other message.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Starts the notification window thread. Reports features that could not be registered.
pub fn start(
    tx: UnboundedSender<PlatformEvent>,
    on_end_session: impl Fn() + Send + Sync + 'static,
) -> std::sync::mpsc::Receiver<Result<(), PlatformError>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let _ = HOOKS.set(Hooks {
        tx,
        on_end_session: Box::new(on_end_session),
    });
    std::thread::spawn(move || {
        // SAFETY: standard window class registration and creation on this thread; the window
        // is never shown and lives as long as the process.
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class = w!("TeamsHaLinkNotify");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Teams HA Link notifications"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst.into()),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(super::util::map_err(&e)));
                    return;
                }
            };
            let session = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION)
                .map_err(|e| super::util::map_err(&e));
            // Extra registration so Modern Standby transitions are delivered as well.
            let _ = RegisterSuspendResumeNotification(hwnd.into(), DEVICE_NOTIFY_WINDOW_HANDLE);
            let _ = ready_tx.send(session);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    ready_rx
}
