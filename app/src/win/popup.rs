//! The camera popup window (#101): borderless, always on top, in the bottom-right corner
//! of the primary display's work area, DPI-aware. It never takes the focus:
//! `WS_EX_NOACTIVATE`, shown with `SWP_NOACTIVATE`, and `MA_NOACTIVATE` on a click, so the
//! window the user is typing in keeps the keyboard. That also means Esc cannot reach it
//! (a global keyboard hook would be needed, which this app does not use, #5); a click
//! closes it. `WDA_EXCLUDEFROMCAPTURE` keeps it out of screen captures and shares made
//! with the Windows capture APIs, also from apps whose sharing the app cannot detect.
//!
//! One thread owns the window and its message loop; the engine sends commands to it and
//! gets a click back as [`PlatformEvent::Popup`]. The picture lives only in that thread's
//! memory while the popup is open, and is dropped when it closes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use teams_ha_link::core::popup::{self, Layout, Outcome, PopupView, Rect};
use tokio::sync::mpsc::UnboundedSender;
use windows::UI::Shell::FocusSessionManager;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_SEMIBOLD,
    FillRect, FrameRect, GetMonitorInfoW, HALFTONE, HFONT, HGDIOBJ, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromPoint, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, SelectObject,
    SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
    SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    HWND_MESSAGE, HWND_TOPMOST, IDC_HAND, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW,
    RegisterClassW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer, SetWindowDisplayAffinity,
    SetWindowPos, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WINDOW_EX_STYLE, WM_APP,
    WM_ERASEBKGND, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// A command for the popup thread.
enum Cmd {
    Show(u64, Box<PopupView>),
    Hide(u64),
}

/// Wakes the control window: commands are waiting.
const WM_COMMANDS: u32 = WM_APP + 1;
/// The window closes by itself this long after its timeout, should the engine's close not
/// arrive (the engine answers Home Assistant at the timeout, not this window).
const SAFETY_EXTRA: Duration = Duration::from_secs(10);
const SAFETY_TIMER: usize = 1;
/// Colours as `0x00BBGGRR`.
const BACKGROUND: COLORREF = COLORREF(
    (popup::BACKGROUND[2] as u32) << 16
        | (popup::BACKGROUND[1] as u32) << 8
        | popup::BACKGROUND[0] as u32,
);
const BORDER: COLORREF = COLORREF(0x0050_5050);
const TEXT: COLORREF = COLORREF(0x00FF_FFFF);

/// The popup on the screen, owned by the popup thread.
struct Open {
    serial: u64,
    hwnd: HWND,
    title: Option<Vec<u16>>,
    view: Box<PopupView>,
    layout: Layout,
    font: HFONT,
}

struct State {
    tx: UnboundedSender<PlatformEvent>,
    rx: Receiver<Cmd>,
    open: Option<Open>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The engine's handle to the popup thread.
pub struct PopupHost {
    cmds: Sender<Cmd>,
    /// The control window (message-only), as a number: an `HWND` is not `Send`.
    ctrl: isize,
}

impl PopupHost {
    /// Starts the popup thread and waits until its control window exists.
    pub fn start(tx: UnboundedSender<PlatformEvent>) -> Result<Self, PlatformError> {
        let (cmds, rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<isize, PlatformError>>();
        std::thread::Builder::new()
            .name("popup-window".into())
            .spawn(move || run(tx, rx, &ready_tx))
            .map_err(|e| PlatformError::Other(format!("popup thread: {e}")))?;
        let ctrl = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| PlatformError::Other("popup thread did not start".into()))??;
        Ok(Self { cmds, ctrl })
    }

    fn send(&self, cmd: Cmd) -> Result<(), PlatformError> {
        self.cmds
            .send(cmd)
            .map_err(|_| PlatformError::Other("popup thread is gone".into()))?;
        // SAFETY: posts a message without pointers to our own control window; a window that
        // is gone only makes the call fail.
        unsafe {
            PostMessageW(
                Some(HWND(self.ctrl as *mut core::ffi::c_void)),
                WM_COMMANDS,
                WPARAM(0),
                LPARAM(0),
            )
        }
        .map_err(|e| super::util::map_err(&e))
    }

    /// Shows popup `serial` in place of the current one. A window that cannot be made is
    /// reported as [`Outcome::Failed`].
    pub fn show(&self, serial: u64, view: PopupView) -> Result<(), PlatformError> {
        self.send(Cmd::Show(serial, Box::new(view)))
    }

    /// Closes popup `serial` if it is still open.
    pub fn hide(&self, serial: u64) {
        let _ = self.send(Cmd::Hide(serial));
    }
}

fn run(
    tx: UnboundedSender<PlatformEvent>,
    rx: Receiver<Cmd>,
    ready: &Sender<Result<isize, PlatformError>>,
) {
    STATE.with(|s| *s.borrow_mut() = Some(State { tx, rx, open: None }));
    // SAFETY: standard class registration and window creation on this thread; the control
    // window is message-only, never shown, and lives as long as the process.
    let ctrl = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let ctl_class = w!("TeamsHaLinkPopupCtl");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ctrl_proc),
            hInstance: hinst.into(),
            lpszClassName: ctl_class,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("TeamsHaLinkPopup"),
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            ctl_class,
            w!("Teams HA Link popup"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
    };
    match ctrl {
        Ok(h) => {
            let _ = ready.send(Ok(h.0 as isize));
        }
        Err(e) => {
            let _ = ready.send(Err(super::util::map_err(&e)));
            return;
        }
    }
    let mut msg = MSG::default();
    // SAFETY: the standard message loop of this thread.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COMMANDS {
        loop {
            let cmd = STATE.with(|s| s.try_borrow().ok()?.as_ref()?.rx.try_recv().ok());
            match cmd {
                Some(Cmd::Show(serial, view)) => {
                    close_open(None);
                    open(serial, view);
                }
                Some(Cmd::Hide(serial)) => close_open(Some(serial)),
                None => break,
            }
        }
        return LRESULT(0);
    }
    // SAFETY: default handling for every other message.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Closes the open popup (only `serial`, when given). Takes it out of the state first, so
/// the messages `DestroyWindow` sends find no borrowed state.
fn close_open(serial: Option<u64>) {
    let Some(open) = STATE.with(|s| {
        let mut st = s.try_borrow_mut().ok()?;
        let st = st.as_mut()?;
        if serial.is_some_and(|x| st.open.as_ref().is_none_or(|o| o.serial != x)) {
            return None;
        }
        st.open.take()
    }) else {
        return;
    };
    // SAFETY: the window and the font are ours; both are destroyed once, here.
    unsafe {
        let _ = DestroyWindow(open.hwnd);
        let _ = DeleteObject(HGDIOBJ(open.font.0));
    }
    // The picture goes with `open`.
    drop(open);
}

fn report(serial: u64, outcome: Outcome) {
    STATE.with(|s| {
        if let Ok(st) = s.try_borrow()
            && let Some(st) = st.as_ref()
        {
            let _ = st.tx.send(PlatformEvent::Popup { serial, outcome });
        }
    });
}

/// The primary display's work area (without the taskbar) and its DPI.
fn primary_work_area() -> (Rect, u32) {
    // SAFETY: plain queries with valid out-pointers.
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(40),
            ..Default::default()
        };
        let work = if GetMonitorInfoW(mon, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            }
        };
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = 96;
        }
        (
            Rect {
                left: work.left,
                top: work.top,
                right: work.right,
                bottom: work.bottom,
            },
            dx,
        )
    }
}

fn open(serial: u64, view: Box<PopupView>) {
    let (work, dpi) = primary_work_area();
    let layout = popup::layout(
        view.image.width,
        view.image.height,
        view.width,
        dpi,
        work,
        view.title.is_some(),
    );
    let title = view
        .title
        .as_deref()
        .map(|t| t.encode_utf16().collect::<Vec<u16>>());
    let safety_ms = u32::try_from((view.timeout + SAFETY_EXTRA).as_millis()).unwrap_or(u32::MAX);
    let w = layout.window;
    // SAFETY: creates, configures and shows our own window on this thread. No call
    // activates it: WS_EX_NOACTIVATE, SWP_NOACTIVATE, and no SetForegroundWindow.
    let made = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let font = CreateFontW(
            -layout.font_px,
            0,
            0,
            0,
            i32::try_from(FW_SEMIBOLD.0).unwrap_or(600),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("TeamsHaLinkPopup"),
            PCWSTR::null(),
            WS_POPUP,
            w.left,
            w.top,
            w.width(),
            w.height(),
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map(|hwnd| (hwnd, font))
        .inspect_err(|_| {
            let _ = DeleteObject(HGDIOBJ(font.0));
        })
    };
    let (hwnd, font) = match made {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(error = %e, "could not create the popup window");
            report(serial, Outcome::Failed);
            return;
        }
    };
    STATE.with(|s| {
        if let Ok(mut st) = s.try_borrow_mut()
            && let Some(st) = st.as_mut()
        {
            st.open = Some(Open {
                serial,
                hwnd,
                title,
                view,
                layout,
                font,
            });
        }
    });
    // SAFETY: our own window. Without the capture exclusion (Windows before 10 2004)
    // WDA_MONITOR still makes captures show a black area instead of the picture (review
    // N2); if that fails too the popup stays as it is, and the share detection of #3
    // still applies.
    unsafe {
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err() {
            if SetWindowDisplayAffinity(hwnd, WDA_MONITOR).is_ok() {
                tracing::info!(
                    "the popup could not be left out of screen captures; captures show it black"
                );
            } else {
                tracing::info!("the popup could not be protected from screen captures");
            }
        }
        let _ = SetTimer(Some(hwnd), SAFETY_TIMER, safety_ms, None);
        if let Err(e) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            w.left,
            w.top,
            w.width(),
            w.height(),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        ) {
            tracing::warn!(error = %e, "could not show the popup window");
            close_open(Some(serial));
            report(serial, Outcome::Failed);
        }
    }
}

/// The serial of the open popup if `hwnd` is its window.
fn open_serial(hwnd: HWND) -> Option<u64> {
    STATE.with(|s| {
        let st = s.try_borrow().ok()?;
        let o = st.as_ref()?.open.as_ref()?;
        (o.hwnd == hwnd).then_some(o.serial)
    })
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // A click never activates it, so the active window keeps the focus.
        WM_MOUSEACTIVATE => return LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            if let Some(serial) = open_serial(hwnd) {
                close_open(Some(serial));
                report(serial, Outcome::Clicked);
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == SAFETY_TIMER => {
            if let Some(serial) = open_serial(hwnd) {
                close_open(Some(serial));
            }
            return LRESULT(0);
        }
        // WM_PAINT fills everything.
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: default handling for every other message.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: BeginPaint/EndPaint pair on our own window; every GDI object made here is
    // deleted here; the picture buffer outlives the StretchDIBits call (the state stays
    // borrowed, and only WM_ERASEBKGND, which borrows nothing, can come in between).
    unsafe {
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let bg = CreateSolidBrush(BACKGROUND);
        FillRect(hdc, &client, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        STATE.with(|s| {
            let Ok(st) = s.try_borrow() else {
                return;
            };
            let Some(o) = st.as_ref().and_then(|st| st.open.as_ref()) else {
                return;
            };
            if o.hwnd != hwnd {
                return;
            }
            if let (Some(title), Some(r)) = (o.title.as_ref(), o.layout.title) {
                let mut text = title.clone();
                let mut rect = RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                };
                let old = SelectObject(hdc, HGDIOBJ(o.font.0));
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, TEXT);
                DrawTextW(
                    hdc,
                    &mut text,
                    &mut rect,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(hdc, old);
            }
            let img = &o.view.image;
            let (Ok(sw), Ok(sh)) = (i32::try_from(img.width), i32::try_from(img.height)) else {
                return;
            };
            if img.bgrx.len() != img.width * img.height * 4 {
                return;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
                    biWidth: sw,
                    // Negative: rows top to bottom.
                    biHeight: -sh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let d = o.layout.image;
            SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            StretchDIBits(
                hdc,
                d.left,
                d.top,
                d.width(),
                d.height(),
                0,
                0,
                sw,
                sh,
                Some(img.bgrx.as_ptr().cast()),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        });
        let border = CreateSolidBrush(BORDER);
        FrameRect(hdc, &client, border);
        let _ = DeleteObject(HGDIOBJ(border.0));
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Whether Windows wants quiet now (#101): a Focus session (which turns Do not disturb on),
/// a full-screen app or game, presentation mode, or the screen saver / a locked or
/// switched-away session. `None` when neither source answers. A manual Do not disturb
/// without a Focus session has no public API and is not seen.
///
/// `QUNS_APP` ("a Windows Store app is running") does not count: on Windows 10 and 11 a
/// packaged app such as Settings or the new Teams runs in a window, and a full-screen one
/// already gives `QUNS_BUSY` (review K2). When it says quiet, the raw sources are logged
/// (no title or picture), so a popup that never shows can be traced to its source; for a
/// popup that is shown, [`log_shown`] logs them.
pub fn quiet() -> Option<bool> {
    let (state, focus) = sources();
    let busy = state.map(|s| {
        [
            QUNS_NOT_PRESENT,
            QUNS_BUSY,
            QUNS_RUNNING_D3D_FULL_SCREEN,
            QUNS_PRESENTATION_MODE,
        ]
        .contains(&s)
    });
    let quiet = match (busy, focus) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (None, None) => None,
        _ => Some(false),
    };
    if quiet == Some(true) {
        tracing::info!(
            notification_state = state.map(|s| s.0),
            focus_session = ?focus,
            "Windows wants quiet: no camera popup"
        );
    }
    quiet
}

/// Logs the raw sources once for every popup that is shown (#107 point 8), at info, so the
/// log file (info and up) has them: when Windows answers `QUNS_APP` while a Store app runs
/// in full screen, the popup appears and this line says why. Popups are rate limited, so
/// this is too. No title or picture.
pub fn log_shown() {
    let (state, focus) = sources();
    tracing::info!(
        notification_state = state.map(|s| s.0),
        focus_session = ?focus,
        "camera popup shown; Windows' notification state"
    );
}

/// Windows' notification state (`SHQueryUserNotificationState`) and whether a Focus
/// session is on; `None` for a source that does not answer (logged once).
fn sources() -> (Option<QUERY_USER_NOTIFICATION_STATE>, Option<bool>) {
    // SAFETY: a plain query without arguments.
    let state = match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => Some(state),
        Err(e) => {
            log_once(&QUNS_FAILED, || {
                tracing::warn!(error = %e, "Windows' notification state is not available");
            });
            None
        }
    };
    (state, focus_active())
}

static QUNS_FAILED: AtomicBool = AtomicBool::new(false);
static FOCUS_UNSEEN: AtomicBool = AtomicBool::new(false);

/// Runs `log` the first time only, so a source that never answers is logged once.
fn log_once(flag: &AtomicBool, log: impl FnOnce()) {
    if !flag.swap(true, Ordering::Relaxed) {
        log();
    }
}

/// A Focus session is on (Windows 11 24H2 and later; `None` before, or when it fails).
/// Why Focus is never seen is logged once (review K2).
fn focus_active() -> Option<bool> {
    let result = FocusSessionManager::IsSupported().and_then(|supported| {
        if supported {
            FocusSessionManager::GetDefault()?.IsFocusActive().map(Some)
        } else {
            Ok(None)
        }
    });
    match result {
        Ok(Some(active)) => Some(active),
        Ok(None) => {
            log_once(&FOCUS_UNSEEN, || {
                tracing::info!(
                    "Focus sessions cannot be read on this Windows (Windows 11 24H2 and later)"
                );
            });
            None
        }
        Err(e) => {
            log_once(&FOCUS_UNSEEN, || {
                tracing::warn!(error = %e, "could not read whether a Focus session is on");
            });
            None
        }
    }
}
