//! The camera popup window (#101): borderless, always on top, in the bottom-right corner
//! of the primary display's work area, DPI-aware. It never takes the focus:
//! `WS_EX_NOACTIVATE`, shown with `SWP_NOACTIVATE`, and `MA_NOACTIVATE` on a click, so the
//! window the user is typing in keeps the keyboard. That also means Esc cannot reach it
//! (a global keyboard hook would be needed, which this app does not use, #5); a click
//! closes it. `WDA_EXCLUDEFROMCAPTURE` keeps it out of screen captures and shares made
//! with the Windows capture APIs, also from apps whose sharing the app cannot detect.
//!
//! It can have buttons below the picture (`popup_actions`). They are drawn here, not child
//! windows, so they cannot take the focus either. Which clicks count is decided in
//! [`popup::Clicks`]; this window only reports the outcome and never opens anything itself.
//!
//! A button can leave the popup open (`popup_keep_open`): it is off after its click and shows
//! what the engine says came of it. The window has no focus, so a screen reader hears that
//! through a UI Automation notification ([`announce`]).
//!
//! One thread owns the window and its message loop; the engine sends commands to it and
//! gets a click back as [`PlatformEvent::Popup`]. The picture lives only in that thread's
//! memory while the popup is open, and is dropped when it closes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use teams_ha_link::core::popup::{
    self, ButtonState, ButtonStatus, Click, Clicks, Layout, Outcome, PopupView, Rect,
};
use tokio::sync::mpsc::UnboundedSender;
use windows::UI::Shell::FocusSessionManager;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FW_SEMIBOLD, FillRect, FrameRect, GetMonitorInfoW, HALFTONE, HDC, HFONT,
    HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkMode, SetBrushOrgEx,
    SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    NotificationKind_ActionCompleted, NotificationProcessing_ImportantMostRecent,
    UiaClientsAreListening, UiaHostProviderFromHwnd, UiaRaiseNotificationEvent,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    HWND_MESSAGE, HWND_TOPMOST, IDC_HAND, KillTimer, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW,
    RegisterClassW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer, SetWindowDisplayAffinity,
    SetWindowPos, SetWindowTextW, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR,
    WINDOW_EX_STYLE, WM_APP, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BSTR, HSTRING, PCWSTR, w};

/// A command for the popup thread.
enum Cmd {
    Show(u64, Box<PopupView>),
    /// A newer picture for this popup.
    Update(u64, popup::PopupImage),
    /// What came of a clicked button of this popup.
    Button(u64, u8, ButtonStatus),
    Hide(u64),
}

/// Wakes the control window: commands are waiting.
const WM_COMMANDS: u32 = WM_APP + 1;
/// The window closes by itself this long after its timeout, should the engine's close not
/// arrive (the engine answers Home Assistant at the timeout, not this window).
const SAFETY_EXTRA: Duration = Duration::from_secs(10);
const SAFETY_TIMER: usize = 1;
/// Ends a button's question for a second click.
const CONFIRM_TIMER: usize = 2;
/// `WM_MOUSELEAVE` (commctrl.h), which the `windows` crate keeps in another feature.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Colours as `0x00BBGGRR`.
const BACKGROUND: COLORREF = COLORREF(
    (popup::BACKGROUND[2] as u32) << 16
        | (popup::BACKGROUND[1] as u32) << 8
        | popup::BACKGROUND[0] as u32,
);
const BORDER: COLORREF = COLORREF(0x0050_5050);
const TEXT: COLORREF = COLORREF(0x00FF_FFFF);
const BUTTON: COLORREF = COLORREF(0x003C_3C3C);
const BUTTON_HOVER: COLORREF = COLORREF(0x0050_5050);
/// A button that asks for its second click: dark orange, readable with white text.
const BUTTON_ASKING: COLORREF = COLORREF(0x0000_3B9D);

/// Clicked, and waiting for Home Assistant.
const BUTTON_BUSY: COLORREF = COLORREF(0x002A_2A2A);
/// Home Assistant's feedback: dark green and dark red, readable with white text. The label
/// says the same in words.
const BUTTON_DONE: COLORREF = COLORREF(0x003C_6E10);
const BUTTON_FAILED: COLORREF = COLORREF(0x002C_26A4);
const BUTTON_NO_ANSWER: COLORREF = COLORREF(0x0064_5A5A);

/// The popup on the screen, owned by the popup thread.
struct Open {
    serial: u64,
    hwnd: HWND,
    title: Option<Vec<u16>>,
    view: Box<PopupView>,
    layout: Layout,
    font: HFONT,
    /// For what does not fit on a button with `font`.
    small: HFONT,
    clicks: Clicks,
    /// Per button: what came of its click.
    status: Vec<Option<ButtonStatus>>,
    /// The button under the mouse.
    hover: Option<usize>,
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

    /// Puts a newer picture in popup `serial` if it is still open.
    pub fn update(&self, serial: u64, image: popup::PopupImage) {
        let _ = self.send(Cmd::Update(serial, image));
    }

    /// Shows what came of a clicked button of popup `serial` if it is still open.
    pub fn set_button(&self, serial: u64, button: u8, status: ButtonStatus) {
        let _ = self.send(Cmd::Button(serial, button, status));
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
                Some(Cmd::Update(serial, image)) => update(serial, image),
                Some(Cmd::Button(serial, button, status)) => set_button(serial, button, status),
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
    // SAFETY: the window and the fonts are ours; they are destroyed once, here.
    unsafe {
        let _ = DestroyWindow(open.hwnd);
        let _ = DeleteObject(HGDIOBJ(open.font.0));
        let _ = DeleteObject(HGDIOBJ(open.small.0));
    }
    // The picture goes with `open`.
    drop(open);
}

/// Replaces the picture of popup `serial`, when it is the open one, and has only the picture
/// drawn again. The clicks, the timers and the size stay as they are.
fn update(serial: u64, image: popup::PopupImage) {
    let Some((hwnd, area)) = STATE.with(|s| {
        let mut st = s.try_borrow_mut().ok()?;
        let o = st.as_mut()?.open.as_mut()?;
        (o.serial == serial).then(|| {
            o.view.image = image;
            (o.hwnd, o.layout.image)
        })
    }) else {
        return;
    };
    // SAFETY: our own window and a valid rectangle; only marks an area for WM_PAINT, and
    // without erasing it first.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), Some(&native(area)), false);
    }
}

/// Shows and speaks what came of a clicked button of popup `serial`, when it is the open one.
/// Never changes which clicks count: the button went off at its click.
fn set_button(serial: u64, button: u8, status: ButtonStatus) {
    let spoken = status.spoken.clone();
    let Some((hwnd, keep)) = STATE.with(|s| {
        let mut st = s.try_borrow_mut().ok()?;
        let o = st.as_mut()?.open.as_mut()?;
        if o.serial != serial || !o.clicks.used(usize::from(button)) {
            return None;
        }
        *o.status.get_mut(usize::from(button))? = Some(status);
        Some((o.hwnd, o.view.keep_open_time))
    }) else {
        return;
    };
    // The engine can keep it a little longer now, to be read.
    set_safety_timer(hwnd, keep);
    redraw_buttons(hwnd);
    announce(hwnd, &spoken);
}

/// Closes the window by itself [`SAFETY_EXTRA`] after `stay`; replaces an earlier time.
fn set_safety_timer(hwnd: HWND, stay: Duration) {
    let ms = u32::try_from((stay + SAFETY_EXTRA).as_millis()).unwrap_or(u32::MAX);
    // SAFETY: a timer on our own window, without a callback.
    unsafe {
        let _ = SetTimer(Some(hwnd), SAFETY_TIMER, ms, None);
    }
}

/// Tells screen readers `text`: a notification, as the window never has the focus, and the
/// window's name for who looks it up later. Call it without the state borrowed.
fn announce(hwnd: HWND, text: &str) {
    // SAFETY: our own window; the strings outlive the calls.
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
        if !UiaClientsAreListening().as_bool() {
            return;
        }
        let raised = UiaHostProviderFromHwnd(hwnd).and_then(|provider| {
            UiaRaiseNotificationEvent(
                &provider,
                NotificationKind_ActionCompleted,
                NotificationProcessing_ImportantMostRecent,
                &BSTR::from(text),
                &BSTR::from("TeamsHaLinkPopup"),
            )
        });
        if let Err(e) = raised {
            tracing::debug!(error = %e, "screen readers were not told about the popup button");
        }
    }
}

fn report(serial: u64, outcome: Outcome) {
    STATE.with(|s| {
        if let Ok(st) = s.try_borrow()
            && let Some(st) = st.as_ref()
        {
            let at = Instant::now();
            let _ = st.tx.send(PlatformEvent::Popup {
                serial,
                outcome,
                at,
            });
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

/// The popup's font at this size.
fn make_font(px: i32) -> HFONT {
    // SAFETY: plain values and a static name; the caller deletes the font.
    unsafe {
        CreateFontW(
            -px,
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
        )
    }
}

impl Open {
    fn new(serial: u64, hwnd: HWND, view: Box<PopupView>, layout: Layout) -> Self {
        Self {
            serial,
            hwnd,
            title: view.title.as_deref().map(|t| t.encode_utf16().collect()),
            font: make_font(layout.font_px),
            small: make_font((layout.font_px * 4 / 5).max(1)),
            clicks: Clicks::new(&view, Instant::now()),
            status: vec![None; view.buttons.len()],
            hover: None,
            view,
            layout,
        }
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
        view.buttons.len(),
    );
    let timeout = view.timeout;
    let w = layout.window;
    // SAFETY: creates, configures and shows our own window on this thread. No call
    // activates it: WS_EX_NOACTIVATE, SWP_NOACTIVATE, and no SetForegroundWindow.
    let made = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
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
    };
    let hwnd = match made {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(error = %e, "could not create the popup window");
            report(serial, Outcome::Failed);
            return;
        }
    };
    let made = Open::new(serial, hwnd, view, layout);
    STATE.with(|s| {
        if let Ok(mut st) = s.try_borrow_mut()
            && let Some(st) = st.as_mut()
        {
            st.open = Some(made);
        }
    });
    set_safety_timer(hwnd, timeout);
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

/// Runs `f` on the open popup if `hwnd` is its window.
fn with_open<R>(hwnd: HWND, f: impl FnOnce(&mut Open) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut st = s.try_borrow_mut().ok()?;
        let o = st.as_mut()?.open.as_mut()?;
        (o.hwnd == hwnd).then(|| f(o))
    })
}

/// The mouse position of a client-area mouse message: two signed 16-bit numbers.
fn point(lp: LPARAM) -> (i32, i32) {
    let word = |shift: u32| i32::from(((lp.0 >> shift) as u16).cast_signed());
    (word(0), word(16))
}

/// Has the buttons drawn again, not the picture.
fn redraw_buttons(hwnd: HWND) {
    let Some(rects) = with_open(hwnd, |o| o.layout.buttons.clone()) else {
        return;
    };
    for r in rects {
        // SAFETY: our own window and a valid rectangle; only marks an area for WM_PAINT.
        unsafe {
            let _ = InvalidateRect(Some(hwnd), Some(&native(r)), false);
        }
    }
}

fn native(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// The left button came up: a click for [`Clicks`] to judge.
fn on_release(hwnd: HWND, lp: LPARAM) {
    let (x, y) = point(lp);
    let Some((serial, click)) = with_open(hwnd, |o| {
        (
            o.serial,
            o.clicks.release(o.layout.target(x, y), Instant::now()),
        )
    }) else {
        return;
    };
    match click {
        Click::Nothing => {}
        Click::Repaint => {
            let ms = u32::try_from(popup::CONFIRM_TIME.as_millis()).unwrap_or(5000);
            // SAFETY: a timer on our own window, without a callback; the same id replaces an
            // earlier one, so every question gets its full time.
            unsafe {
                let _ = SetTimer(Some(hwnd), CONFIRM_TIMER, ms, None);
            }
            redraw_buttons(hwnd);
        }
        Click::Kept(button) => {
            // First the answer: Home Assistant can start.
            report(serial, Outcome::Button(button));
            let busy = with_open(hwnd, |o| {
                let b = o.view.buttons.get(usize::from(button))?;
                let busy = b.busy.as_deref()?;
                Some((format!("{}: {busy}", b.title), o.view.keep_open_time))
            });
            redraw_buttons(hwnd);
            if let Some(Some((spoken, keep))) = busy {
                set_safety_timer(hwnd, keep);
                announce(hwnd, &spoken);
            }
        }
        Click::Done(outcome) => {
            close_open(Some(serial));
            report(serial, outcome);
        }
    }
}

/// Follows the mouse, for the lighter colour of the button under it.
fn on_hover(hwnd: HWND, over: Option<(i32, i32)>) {
    let changed = with_open(hwnd, |o| {
        let hover = over.and_then(|(x, y)| match o.layout.target(x, y) {
            popup::Target::Button(b) => Some(b),
            popup::Target::Picture | popup::Target::Gap => None,
        });
        std::mem::replace(&mut o.hover, hover) != hover
    });
    if changed != Some(true) {
        return;
    }
    if over.is_some() {
        track_leave(hwnd);
    }
    redraw_buttons(hwnd);
}

/// Asks for one `WM_MOUSELEAVE` when the mouse leaves the popup.
fn track_leave(hwnd: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: u32::try_from(size_of::<TRACKMOUSEEVENT>()).unwrap_or(24),
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: a valid structure for our own window.
    unsafe {
        let _ = TrackMouseEvent(&mut t);
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // A click never activates it, so the active window keeps the focus.
        WM_MOUSEACTIVATE => return LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            with_open(hwnd, |o| {
                o.clicks.press(o.layout.target(x, y), Instant::now());
            });
            // A press that is dragged out and let go outside ends when the mouse leaves.
            track_leave(hwnd);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            on_release(hwnd, lp);
            return LRESULT(0);
        }
        // The other mouse buttons only close it.
        WM_RBUTTONUP | WM_MBUTTONUP => {
            if let Some(serial) = open_serial(hwnd) {
                close_open(Some(serial));
                report(serial, Outcome::Closed);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            on_hover(hwnd, Some(point(lp)));
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_open(hwnd, |o| o.clicks.leave());
            on_hover(hwnd, None);
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == CONFIRM_TIMER => {
            // SAFETY: stops the timer set in `on_release` on our own window.
            unsafe {
                let _ = KillTimer(Some(hwnd), CONFIRM_TIMER);
            }
            // The timer can be a few milliseconds early: ask again at the end of the time.
            let end = Instant::now() + Duration::from_millis(50);
            if with_open(hwnd, |o| o.clicks.expire(end)) == Some(true) {
                redraw_buttons(hwnd);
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

/// Draws the popup into memory first and copies the finished picture to the window, so a
/// redraw never flickers. Without memory for that it draws on the window itself.
fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: BeginPaint/EndPaint pair on our own window. The memory DC and its bitmap are
    // made here and deleted here, the bitmap after it is selected out of the DC again.
    unsafe {
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, client.right, client.bottom);
        if mem.is_invalid() || bmp.is_invalid() {
            draw(hdc, hwnd, &client, &client);
        } else {
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            let area = ps.rcPaint;
            draw(mem, hwnd, &client, &area);
            let _ = BitBlt(
                hdc,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                Some(mem),
                area.left,
                area.top,
                SRCCOPY,
            );
            SelectObject(mem, old);
        }
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

fn fill(hdc: HDC, r: &RECT, color: COLORREF) {
    // SAFETY: a brush made and deleted here, on a DC the caller owns.
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(hdc, r, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn frame(hdc: HDC, r: &RECT, color: COLORREF) {
    // SAFETY: as in `fill`.
    unsafe {
        let brush = CreateSolidBrush(color);
        FrameRect(hdc, r, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// One line of white text in `r`; what does not fit ends in an ellipsis.
fn text(hdc: HDC, font: HFONT, text: &[u16], r: Rect, align: DRAW_TEXT_FORMAT) {
    let mut text = text.to_vec();
    let mut rect = native(r);
    // SAFETY: our own font, selected out again; the text and the rectangle outlive the call.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, TEXT);
        DrawTextW(
            hdc,
            &mut text,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | align | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(hdc, old);
    }
}

/// The text on a button: on one line, or smaller and on two when it does not fit.
fn button_text(hdc: HDC, o: &Open, label: &str, r: Rect) {
    let label: Vec<u16> = label.encode_utf16().collect();
    let size = |font: HFONT, format: DRAW_TEXT_FORMAT| {
        let mut label = label.clone();
        let mut rect = native(r);
        // SAFETY: as in `text`; it only measures.
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            DrawTextW(
                hdc,
                &mut label,
                &mut rect,
                format | DT_CALCRECT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    };
    if size(o.font, DT_SINGLELINE).0 <= r.width() {
        return text(hdc, o.font, &label, r, DT_CENTER);
    }
    let (w, h) = size(o.small, DT_WORDBREAK);
    if w > r.width() || h > r.height() {
        return text(hdc, o.small, &label, r, DT_CENTER);
    }
    let mut label = label;
    let mut rect = native(r);
    rect.top += (r.height() - h) / 2;
    // SAFETY: as in `text`.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(o.small.0));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, TEXT);
        DrawTextW(
            hdc,
            &mut label,
            &mut rect,
            DT_WORDBREAK | DT_CENTER | DT_NOPREFIX,
        );
        SelectObject(hdc, old);
    }
}

/// Draws the popup on `hdc`; the picture only when `area` touches it.
fn draw(hdc: HDC, hwnd: HWND, client: &RECT, area: &RECT) {
    STATE.with(|s| {
        let Ok(st) = s.try_borrow() else {
            return;
        };
        let Some(o) = st.as_ref().and_then(|st| st.open.as_ref()) else {
            return;
        };
        if o.hwnd == hwnd {
            draw_open(hdc, o, client, area);
        }
    });
}

fn draw_open(hdc: HDC, o: &Open, client: &RECT, area: &RECT) {
    fill(hdc, client, BACKGROUND);
    if let (Some(title), Some(r)) = (o.title.as_ref(), o.layout.title) {
        text(hdc, o.font, title, r, DT_LEFT);
    }
    for (i, (b, r)) in o.view.buttons.iter().zip(&o.layout.buttons).enumerate() {
        let status = o.status.get(i).and_then(Option::as_ref);
        let (color, label) = match (status, &b.busy, &b.confirm) {
            (Some(s), _, _) => {
                let color = match s.state {
                    ButtonState::Done => BUTTON_DONE,
                    ButtonState::Failed => BUTTON_FAILED,
                    ButtonState::NoAnswer => BUTTON_NO_ANSWER,
                };
                (color, &s.label)
            }
            (None, Some(busy), _) if o.clicks.used(i) => (BUTTON_BUSY, busy),
            (None, _, Some(question)) if o.clicks.asking() == Some(i) => (BUTTON_ASKING, question),
            _ if o.hover == Some(i) => (BUTTON_HOVER, &b.title),
            _ => (BUTTON, &b.title),
        };
        let edge = native(*r);
        fill(hdc, &edge, color);
        frame(hdc, &edge, BORDER);
        // Some room between the text and the edge.
        let gap = r.height() / 5;
        let inner = Rect {
            left: r.left + gap,
            right: r.right - gap,
            ..*r
        };
        button_text(hdc, o, label, inner);
    }
    if area.top < o.layout.image.bottom {
        let img = &o.view.image;
        draw_picture(hdc, img, popup::fit(img.width, img.height, o.layout.image));
    }
    frame(hdc, client, BORDER);
}

fn draw_picture(hdc: HDC, img: &popup::PopupImage, d: Rect) {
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
    // SAFETY: the buffer holds exactly `sw` x `sh` 32-bit pixels (checked above) and outlives
    // the call.
    unsafe {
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

#[cfg(test)]
mod tests {
    use super::*;
    use teams_ha_link::core::i18n::{self, Lang};
    use teams_ha_link::core::popup::ButtonView;
    use tokio::sync::mpsc::UnboundedReceiver;
    use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateDIBSection, GdiFlush};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetForegroundWindow, GetWindowTextW, IsWindow, SetCursorPos,
    };

    fn view() -> PopupView {
        let (width, height) = (320, 180);
        PopupView {
            title: Some("Door".into()),
            image: popup::PopupImage {
                width,
                height,
                bgrx: vec![0x40; width * height * 4],
            },
            width: 480,
            timeout: Duration::from_secs(30),
            opens: true,
            buttons: vec![
                ButtonView {
                    title: "Talk".into(),
                    confirm: None,
                    busy: None,
                },
                ButtonView {
                    title: "Open".into(),
                    confirm: Some("Click again: Open".into()),
                    busy: None,
                },
            ],
            keep_open_time: Duration::from_secs(20),
        }
    }

    /// The popup on the screen, once there is one other than `not`.
    fn window(not: Option<HWND>) -> HWND {
        for _ in 0..200 {
            // SAFETY: looks a window up by the name of our own class.
            if let Ok(h) = unsafe { FindWindowW(w!("TeamsHaLinkPopup"), PCWSTR::null()) }
                && Some(h) != not
            {
                return h;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("no popup window");
    }

    /// A click in the middle of `r`, as Windows posts it.
    fn click(hwnd: HWND, r: Rect) {
        let (x, y) = (
            i32::midpoint(r.left, r.right),
            i32::midpoint(r.top, r.bottom),
        );
        let at = LPARAM(isize::try_from(y << 16 | x).unwrap());
        // The real mouse goes there too: a mouse elsewhere is reported as "left the popup",
        // which ends a press.
        let mut screen = POINT { x, y };
        // SAFETY: a valid point and our own window; moves the mouse of the test desktop.
        unsafe {
            let _ = ClientToScreen(hwnd, &mut screen);
            let _ = SetCursorPos(screen.x, screen.y);
        }
        std::thread::sleep(Duration::from_millis(50));
        for msg in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP] {
            // SAFETY: messages without pointers to our own window.
            unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), at) }.unwrap();
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    fn outcome(rx: &mut UnboundedReceiver<PlatformEvent>) -> Option<(u64, Outcome)> {
        match rx.try_recv() {
            Ok(PlatformEvent::Popup {
                serial, outcome, ..
            }) => Some((serial, outcome)),
            Ok(other) => panic!("unexpected {other:?}"),
            Err(_) => None,
        }
    }

    /// The real window: it takes no focus, ignores early clicks, asks for the second click,
    /// reports the button once and is gone after that. One test, as there is one popup.
    #[test]
    fn the_window_reports_real_clicks() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let host = PopupHost::start(tx).unwrap();
        let v = view();
        let (work, dpi) = primary_work_area();
        let l = popup::layout(320, 180, v.width, dpi, work, true, v.buttons.len());
        host.show(1, v.clone()).unwrap();
        let first = window(None);
        // SAFETY: a plain query.
        assert_ne!(unsafe { GetForegroundWindow() }, first);
        // Too early, wherever it is.
        click(first, l.buttons[0]);
        click(first, l.image);
        assert_eq!(outcome(&mut rx), None);
        std::thread::sleep(popup::CLICK_GUARD);
        // The button with a question: the first click only asks.
        click(first, l.buttons[1]);
        assert_eq!(outcome(&mut rx), None);
        // Newer pictures, also one of another shape or for another popup, change nothing
        // about the question or the buttons.
        let picture = |width: usize, height: usize| popup::PopupImage {
            width,
            height,
            bgrx: vec![0x80; width * height * 4],
        };
        host.update(1, picture(320, 180));
        host.update(7, picture(2, 2));
        host.update(1, picture(100, 100));
        std::thread::sleep(popup::CONFIRM_GUARD);
        click(first, l.buttons[1]);
        assert_eq!(outcome(&mut rx), Some((1, Outcome::Button(1))));
        assert_eq!(outcome(&mut rx), None);
        // SAFETY: a plain query.
        assert!(!unsafe { IsWindow(Some(first)) }.as_bool());
        // The next popup, and the picture.
        host.show(2, v).unwrap();
        let second = window(Some(first));
        std::thread::sleep(popup::CLICK_GUARD);
        click(second, l.image);
        assert_eq!(outcome(&mut rx), Some((2, Outcome::Clicked)));
        host.hide(2);
        // A button that leaves the popup open: it counts once, and shows what came of it.
        let mut v = view();
        v.buttons[1].busy = Some("Busy…".into());
        host.show(3, v).unwrap();
        let third = window(Some(second));
        std::thread::sleep(popup::CLICK_GUARD);
        click(third, l.buttons[1]);
        assert_eq!(outcome(&mut rx), None);
        std::thread::sleep(popup::CONFIRM_GUARD);
        click(third, l.buttons[1]);
        assert_eq!(outcome(&mut rx), Some((3, Outcome::Button(1))));
        assert_eq!(name(third), "Open: Busy…");
        for _ in 0..3 {
            click(third, l.buttons[1]);
        }
        let done = i18n::button_status("Open", Some((true, Some("Opened"))), Lang::En);
        // Not for a button that was not clicked, nor for another popup.
        host.set_button(3, 0, done.clone());
        host.set_button(2, 1, done.clone());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(name(third), "Open: Busy…");
        host.set_button(3, 1, done);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(name(third), "Open: Done. Opened");
        click(third, l.buttons[1]);
        assert_eq!(outcome(&mut rx), None);
        // SAFETY: a plain query.
        assert!(unsafe { IsWindow(Some(third)) }.as_bool());
        // SAFETY: a plain query.
        assert_ne!(unsafe { GetForegroundWindow() }, third);
        click(third, l.buttons[0]);
        assert_eq!(outcome(&mut rx), Some((3, Outcome::Button(0))));
        // SAFETY: a plain query.
        assert!(!unsafe { IsWindow(Some(third)) }.as_bool());
    }

    fn name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        // SAFETY: our own window and a buffer of the given length.
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap()])
    }

    /// Draws `o` in memory; the pixels are `0x00RRGGBB`.
    fn pixels(o: &Open) -> Vec<u32> {
        let (w, h) = (o.layout.window.width(), o.layout.window.height());
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap(),
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let all = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let len = usize::try_from(w * h).unwrap();
        let mut bits = std::ptr::null_mut();
        // SAFETY: a memory DC with a bitmap of our own; its `len` pixels are copied before
        // both are deleted.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            draw_open(dc, o, &all, &all);
            let _ = GdiFlush();
            let out = std::slice::from_raw_parts(bits.cast::<u32>(), len)
                .iter()
                .map(|p| p & 0x00FF_FFFF)
                .collect();
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
            out
        }
    }

    /// Draws every state of a button that leaves the popup open, in both languages, and checks
    /// its colour. With `THL_POPUP_SHOTS` set the pictures are written there, to look at.
    #[test]
    fn every_button_state_is_drawn() {
        let dir = std::env::var_os("THL_POPUP_SHOTS").map(std::path::PathBuf::from);
        let work = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        for (lang, code) in [(Lang::En, "en"), (Lang::Nl, "nl")] {
            let (title, titles, opened) = match lang {
                Lang::En => ("Front door", ["Open door", "Talk", "Ignore"], "Opened"),
                Lang::Nl => ("Voordeur", ["Deur openen", "Praten", "Negeren"], "Geopend"),
            };
            let states = [
                ("start", None, BUTTON),
                ("asking", None, BUTTON_ASKING),
                ("busy", None, BUTTON_BUSY),
                ("done", Some(Some((true, Some(opened)))), BUTTON_DONE),
                ("failed", Some(Some((false, None))), BUTTON_FAILED),
                ("no-answer", Some(None), BUTTON_NO_ANSWER),
                (
                    "longest",
                    Some(Some((
                        false,
                        Some("The lock did not answer in time, sorry!!"),
                    ))),
                    BUTTON_FAILED,
                ),
            ];
            for (dpi, n) in [(96, 3), (144, 2)] {
                for (state, feedback, color) in &states {
                    let mut shown = view();
                    shown.title = Some(title.into());
                    shown.image.bgrx = (0..180usize)
                        .flat_map(|y| (0..320usize).map(move |x| (x, y)))
                        .flat_map(|(x, y)| [(x / 2) as u8, 90, y as u8, 0])
                        .collect();
                    shown.buttons = titles[..n]
                        .iter()
                        .map(|t| ButtonView {
                            title: (*t).into(),
                            confirm: Some(i18n::click_again(t, lang)),
                            busy: Some(i18n::T::PopupBusy.get(lang).into()),
                        })
                        .collect();
                    let layout = popup::layout(320, 180, shown.width, dpi, work, true, n);
                    let button = layout.buttons[0];
                    let mut o = Open::new(1, HWND::default(), Box::new(shown), layout);
                    let first = Instant::now() + popup::CLICK_GUARD;
                    let clicks = match *state {
                        "start" => 0,
                        "asking" => 1,
                        _ => 2,
                    };
                    for c in 0..clicks {
                        let at = first + popup::CONFIRM_GUARD * c;
                        o.clicks.press(popup::Target::Button(0), at);
                        o.clicks.release(popup::Target::Button(0), at);
                    }
                    o.status[0] = feedback.map(|f| i18n::button_status(titles[0], f, lang));
                    let px = pixels(&o);
                    let width = usize::try_from(o.layout.window.width()).unwrap();
                    let at = usize::try_from(button.top + 2).unwrap() * width
                        + usize::try_from(button.left + 2).unwrap();
                    // COLORREF is 0x00BBGGRR.
                    assert_eq!(px[at].swap_bytes() >> 8, color.0, "{code} {state}");
                    if let Some(dir) = &dir {
                        std::fs::create_dir_all(dir).unwrap();
                        let file = std::fs::File::create(
                            dir.join(format!("{code}-{n}-buttons-{state}.png")),
                        )
                        .unwrap();
                        let height = px.len() / width;
                        let mut enc = png::Encoder::new(
                            file,
                            u32::try_from(width).unwrap(),
                            u32::try_from(height).unwrap(),
                        );
                        enc.set_color(png::ColorType::Rgb);
                        enc.set_depth(png::BitDepth::Eight);
                        let rgb: Vec<u8> = px
                            .iter()
                            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
                            .collect();
                        enc.write_header().unwrap().write_image_data(&rgb).unwrap();
                    }
                    // SAFETY: the fonts are ours and not used any more.
                    unsafe {
                        let _ = DeleteObject(HGDIOBJ(o.font.0));
                        let _ = DeleteObject(HGDIOBJ(o.small.0));
                    }
                }
            }
        }
    }
}
