//! Runs the window's event loop, and builds the window again when its graphics device is
//! lost (#131): Windows restarts the graphics driver, and egui-wgpu then panics. The engine
//! (Teams, MQTT, notifications, camera popups), the tray icon and the settings being edited
//! live outside the window, so they stay. Which panic counts and how often this may happen
//! is decided in `core::panicguard` and `core::graphics`.

use std::cell::{Cell, RefCell};
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromRect,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUI_INMOVESIZE, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetGUIThreadInfo, GetWindowLongW,
    GetWindowPlacement, GetWindowRect, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SWP_NOACTIVATE,
    SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE, WINDOW_STYLE, WINDOWPLACEMENT,
    WPF_RESTORETOMAXIMIZED,
};

use eframe::{EframeWinitApplication, UserEvent, egui, wgpu};
use teams_ha_link::core::graphics::{self, ErrorLog, Next, Recovery};
use teams_ha_link::core::panicguard;
use teams_ha_link::core::place::{self, Display, Place, PlaceMemory};
use teams_ha_link::core::popup::Rect;
use teams_ha_link::ui::theme;
use windows::core::BOOL;
use windows_of_wgpu::Win32::Graphics::Direct3D12::ID3D12Device;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winit::window::WindowId;

use super::gui::{GuiApp, GuiInit};

/// Wakes the window from any thread, whichever window that is now: a rebuilt window has a
/// new egui context.
#[derive(Clone, Default)]
pub struct GuiWake(Arc<Mutex<Option<egui::Context>>>);

impl GuiWake {
    fn set(&self, ctx: &egui::Context) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctx.clone());
    }

    /// Makes the window run its logic soon. `false` before the first window exists.
    pub fn wake(&self) -> bool {
        // Cloned first: egui calls back into the event loop while it handles this.
        let ctx = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(ctx) = ctx else { return false };
        ctx.request_repaint();
        true
    }
}

fn from_win(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// The app's own window. Only used on the window thread, while that window exists.
fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<HWND> {
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The screens as they are now.
fn displays() -> Vec<Display> {
    unsafe extern "system" fn add(
        monitor: HMONITOR,
        _: HDC,
        area: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        let (mut dpi, mut same) = (0, 0);
        // SAFETY: Windows gives a valid area, and `list` is the vector below, which nothing
        // else uses during the call. The query writes two numbers; a stale handle is an error.
        unsafe {
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut same);
            (*(list.0 as *mut Vec<Display>)).push(Display {
                area: from_win(*area),
                dpi,
            });
        }
        true.into()
    }
    let mut list: Vec<Display> = Vec::new();
    // SAFETY: `add` runs only during this call, on this thread.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    place::in_order(list)
}

/// Whether the user is dragging the window or its border now. Not seen when Windows shows only
/// an outline during a drag: the window then moves once, after it.
fn is_dragging() -> bool {
    let mut info = GUITHREADINFO {
        cbSize: u32::try_from(size_of::<GUITHREADINFO>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: asks about this thread, and writes one structure of the size given in it.
    unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &raw mut info) }.is_ok()
        && info.flags.contains(GUI_INMOVESIZE)
}

/// The scale of the window's screen, and the size of its title bar and borders at that scale.
fn scale_and_frame(hwnd: HWND) -> Option<(u32, (i32, i32))> {
    let mut r = RECT::default();
    // SAFETY: queries about a window, and a calculation that writes one RECT.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        #[expect(clippy::cast_sign_loss, reason = "the styles are bit masks")]
        let style = |index| GetWindowLongW(hwnd, index) as u32;
        AdjustWindowRectExForDpi(
            &raw mut r,
            WINDOW_STYLE(style(GWL_STYLE)),
            false,
            WINDOW_EX_STYLE(style(GWL_EXSTYLE)),
            dpi,
        )
        .ok()?;
        (dpi > 0).then(|| (dpi, (r.right - r.left, r.bottom - r.top)))
    }
}

/// Where the window is, and whether it is neither minimised nor maximised.
fn read_place(hwnd: HWND) -> Option<(Place, bool)> {
    let mut p = WINDOWPLACEMENT {
        length: u32::try_from(size_of::<WINDOWPLACEMENT>()).ok()?,
        ..Default::default()
    };
    // SAFETY: writes one structure of the length given in it; a stale handle gives an error.
    unsafe { GetWindowPlacement(hwnd, &raw mut p) }.ok()?;
    let command = i32::try_from(p.showCmd).ok()?;
    let maximized = command == SW_SHOWMAXIMIZED.0
        || (command == SW_SHOWMINIMIZED.0 && p.flags.contains(WPF_RESTORETOMAXIMIZED));
    let normal = !maximized && command != SW_SHOWMINIMIZED.0;
    let rect = if normal {
        // Unlike the placement this is also right for a window snapped to a side.
        let mut r = RECT::default();
        // SAFETY: writes one RECT; a stale handle gives an error.
        unsafe { GetWindowRect(hwnd, &raw mut r) }.ok()?;
        r
    } else {
        // Relative to the work area, so off by a taskbar at the top or left; close enough.
        p.rcNormalPosition
    };
    let (dpi, frame) = scale_and_frame(hwnd)?;
    Some((Place::new(from_win(rect), frame, dpi, maximized), normal))
}

fn work_area_of(monitor: HMONITOR) -> Option<Rect> {
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
        ..Default::default()
    };
    // SAFETY: writes one structure of the size given in it; no monitor gives `false`.
    unsafe { GetMonitorInfoW(monitor, &raw mut info) }
        .as_bool()
        .then(|| from_win(info.rcWork))
}

/// Puts the window where it was before the loss, also on a second screen; in the middle of
/// the primary screen when that place is gone.
fn restore_place(hwnd: HWND, place: Place) {
    let min = theme::WINDOW_MIN_SIZE;
    // Twice: the first call can take the window to a screen with another scale, where the
    // same size in points is another one in pixels.
    for _ in 0..2 {
        let Some((dpi, frame)) = scale_and_frame(hwnd) else {
            return;
        };
        let old = place.window(frame, dpi, (min.x.into(), min.y.into()));
        let strip = graphics::title_strip(old);
        let strip = RECT {
            left: strip.left,
            top: strip.top,
            right: strip.right,
            bottom: strip.bottom,
        };
        // SAFETY: plain queries.
        let (nearest, primary) = unsafe {
            (
                MonitorFromRect(&raw const strip, MONITOR_DEFAULTTONULL),
                MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
            )
        };
        let Some(primary) = work_area_of(primary) else {
            return;
        };
        let to = graphics::window_place(old, work_area_of(nearest), primary);
        // SAFETY: the app's own window, on its own thread.
        let moved = unsafe {
            SetWindowPos(
                hwnd,
                None,
                to.left,
                to.top,
                to.width(),
                to.height(),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        if let Err(e) = moved {
            tracing::warn!(error = %e, "window: its old place could not be set");
            return;
        }
    }
}

/// The app behind the current window. Kept outside eframe, which drops its own app together
/// with a lost window.
struct Hosted {
    app: Rc<RefCell<GuiApp>>,
    hwnd: Option<HWND>,
    places: Rc<RefCell<PlaceMemory>>,
    /// The scale for which the smallest size of the window was set.
    scale: Option<f32>,
}

impl Hosted {
    /// Keeps the window right when the scale or the displays change.
    fn follow_displays(&mut self, ctx: &egui::Context) {
        let scale = ctx.input(|i| i.viewport().native_pixels_per_point);
        let waiting = self.places.borrow().is_waiting(Instant::now());
        if waiting {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if !waiting && self.scale == scale {
            return;
        }
        let Some(hwnd) = self.hwnd else { return };
        // A minimised or maximised window keeps its size; it gets its turn later.
        if !read_place(hwnd).is_some_and(|(_, normal)| normal) {
            return;
        }
        if self.scale != scale {
            // eframe turns the smallest size into pixels once, when it builds the window.
            self.scale = scale;
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                theme::WINDOW_MIN_SIZE / ctx.zoom_factor(),
            ));
        }
        let place = self.places.borrow_mut().due(Instant::now(), &displays());
        if let Some(place) = place {
            restore_place(hwnd, place);
            tracing::info!("window: the displays are back, and so is its old place");
        }
    }
}

impl eframe::App for Hosted {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(feature = "graphics-loss-test")]
        loss_test::run_if_due(ctx, frame);
        self.follow_displays(ctx);
        self.app.borrow_mut().logic(ctx, frame);
        #[cfg(feature = "graphics-loss-test")]
        loss_test::run_if_opened(frame, self.app.borrow().is_shown());
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.borrow_mut().ui(ui, frame);
    }
}

/// `again`: this window replaces a lost one.
fn options(shown: bool, again: bool, work_area: Option<egui::Vec2>) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Teams HA Link")
        // Logical points (scaled by Windows DPI): room for the label column plus inputs,
        // shrunk to fit small screens such as 1280x800 (#34).
        .with_inner_size(theme::initial_window_size(work_area))
        .with_min_inner_size(theme::WINDOW_MIN_SIZE)
        // A window that comes back must never take the focus from what the user is doing.
        .with_active(!again)
        .with_visible(shown);
    if let Ok(i) = eframe::icon_data::from_png_bytes(super::icons::APP_PNG_256) {
        viewport = viewport.with_icon(Arc::new(i));
    }
    eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    }
}

/// Watches the device of a new window. `had_gpu` is whether the window before this one had a
/// real graphics adapter.
fn watch_device(cc: &eframe::CreationContext<'_>, wake: &GuiWake, had_gpu: &Cell<bool>) {
    let Some(rs) = &cc.wgpu_render_state else {
        return;
    };
    let info = rs.adapter.get_info();
    tracing::info!(adapter = %info.name, kind = ?info.device_type, "window: graphics device ready");
    let gpu = info.device_type != wgpu::DeviceType::Cpu;
    if had_gpu.replace(gpu) && !gpu {
        tracing::warn!(
            "window: now drawn without the graphics card, which was not available; restart the app to use it again"
        );
    }
    // First, so a loss from here on is not wiped out.
    graphics::note_restored();
    watch_loss(&rs.instance, &rs.device);
    #[cfg(feature = "graphics-loss-test")]
    loss_test::schedule(wake);
    #[cfg(not(feature = "graphics-loss-test"))]
    let _ = wake;
}

/// Windows' own device behind a wgpu device, to ask why it was removed.
///
/// The code of a device is partly in `d3d12.dll`, which wgpu loads itself and unloads with its
/// last handle. wgpu lets go of that handle before it drops an error handler, so a device that
/// only the handler holds is released into an unloaded DLL: a crash in `D3D12Core.dll` while
/// the lost window is cleaned up (v0.7.0 on a real graphics card). Hence the instance: it
/// keeps the DLL loaded, and the order of the fields releases the device first.
struct WatchedDevice {
    raw: Option<ID3D12Device>,
    _keeps_d3d12_loaded: wgpu::Instance,
}

/// Notes the loss of `device`, which wgpu tells in two ways. Mostly it reports the loss. But
/// a call that fails without wgpu seeing why (giving the window another size, #139) comes
/// back as an ordinary error, on which wgpu panics by default; so ask Windows then. After a
/// loss nothing has to stop here: the next frame fails, and that ends only the window.
fn watch_loss(instance: &wgpu::Instance, device: &wgpu::Device) {
    // Taken once: asking wgpu for it takes locks of wgpu, and a handle to wgpu's device would
    // keep that alive for ever.
    // SAFETY: only used to ask why the device was removed, and released before the DLL goes.
    let raw = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }.map(|d| d.raw_device().clone());
    let watched = Arc::new(WatchedDevice {
        raw,
        _keeps_d3d12_loaded: instance.clone(),
    });
    // Weak: wgpu's instance owns this callback, so it must not hold the instance in turn.
    let of_loss = Arc::downgrade(&watched);
    device.set_device_lost_callback(move |why, message| {
        // `Destroyed`: dropped together with its window, which is not a loss.
        if why == wgpu::DeviceLostReason::Unknown {
            let watched = of_loss.upgrade();
            let raw = watched.as_ref().and_then(|w| w.raw.as_ref());
            note_device_lost(removed_reason(raw).as_deref(), &message);
        }
    });
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        let reason = removed_reason(watched.raw.as_ref());
        if reason.is_some() || graphics::is_lost() {
            note_device_lost(reason.as_deref(), &error.to_string());
        } else {
            // The device works, so this is a bug: stop, as wgpu does by default.
            panic!("wgpu error: {error}");
        }
    }));
}

/// Why Windows removed the device, with the error code; `None` while it works.
fn removed_reason(device: Option<&ID3D12Device>) -> Option<String> {
    // SAFETY: a query on a device that this reference keeps alive, allowed on any thread.
    let reason = unsafe { device?.GetDeviceRemovedReason() };
    reason.err().map(|e| e.to_string())
}

fn note_device_lost(reason: Option<&str>, message: &str) {
    // Later errors of the same device say nothing new.
    if !graphics::is_lost() {
        graphics::note_lost();
        // Without a reason of Windows wgpu gave the device up, e.g. out of graphics memory.
        let reason = reason.unwrap_or("none from Windows");
        tracing::warn!(reason, message, "window: the graphics device is lost");
    }
}

/// eframe's window. Passes every event on to it, and ends the event loop in the normal way
/// when the graphics device turns out to be lost. The panic is caught here and never reaches
/// winit: winit holds a panic back until its next window message and drops a message
/// meanwhile, after which the next window would miss events.
struct Shell<'a> {
    eframe: Option<EframeWinitApplication<'a>>,
    hwnd: &'a Cell<Option<HWND>>,
    places: &'a RefCell<PlaceMemory>,
}

fn note_place(hwnd: Option<HWND>, places: &RefCell<PlaceMemory>) {
    if let Some((place, _)) = hwnd.and_then(read_place) {
        places
            .borrow_mut()
            .moved(Instant::now(), place, displays(), is_dragging());
    }
}

impl<'a> Shell<'a> {
    fn pass(
        &mut self,
        event_loop: &ActiveEventLoop,
        handle: impl FnOnce(&mut EframeWinitApplication<'a>),
    ) {
        let Some(eframe) = &mut self.eframe else {
            return;
        };
        if panicguard::run_window(AssertUnwindSafe(|| handle(eframe))).is_none() {
            self.hwnd.set(None);
            let broken = self.eframe.take();
            let _ = panicguard::run_window(AssertUnwindSafe(|| drop(broken)));
            event_loop.exit();
        }
    }
}

impl ApplicationHandler<UserEvent> for Shell<'_> {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.pass(event_loop, |e| e.new_events(event_loop, cause));
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.pass(event_loop, |e| e.resumed(event_loop));
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.pass(event_loop, |e| e.user_event(event_loop, event));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // Before eframe draws, which is where a loss shows.
        if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            note_place(self.hwnd.get(), self.places);
        }
        #[cfg(feature = "graphics-loss-test")]
        if matches!(event, WindowEvent::Resized(_)) {
            loss_test::run_at_resize();
        }
        self.pass(event_loop, |e| e.window_event(event_loop, id, event));
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.pass(event_loop, |e| e.device_event(event_loop, id, event));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.pass(event_loop, |e| e.about_to_wait(event_loop));
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.pass(event_loop, |e| e.suspended(event_loop));
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.pass(event_loop, |e| e.exiting(event_loop));
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.pass(event_loop, |e| e.memory_warning(event_loop));
    }
}

/// The event loop without a window until a moment: Windows can remove the lost window, and
/// the tray icon keeps answering (what the user picks there waits for the new window).
struct Pause(Instant);

impl ApplicationHandler<UserEvent> for Pause {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if Instant::now() >= self.0 {
            event_loop.exit();
        } else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.0));
        }
    }
}

/// eframe and wgpu say why something failed (no graphics adapter, no window, the Windows
/// error code behind a lost device) only through the `log` crate. Their errors go to the
/// app's log, limited by [`ErrorLog`]. They hold names of Windows and graphics calls, error
/// codes and at most the adapter's properties; no text of the user, paths or messages.
struct GraphicsErrors(Mutex<ErrorLog>);

static GRAPHICS_ERRORS: GraphicsErrors = GraphicsErrors(Mutex::new(ErrorLog::new()));

impl log::Log for GraphicsErrors {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() == log::Level::Error && graphics::is_graphics_log(m.target())
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let text = record.args().to_string();
        let admitted = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(Instant::now(), &text);
        if let Some((error, skipped)) = admitted {
            tracing::error!(
                source = record.target(),
                error,
                skipped,
                "window: graphics error"
            );
        }
    }

    fn flush(&self) {}
}

/// Runs the window until the app ends. `first` runs once, when the first window exists.
pub fn run(
    init: GuiInit,
    wake: &GuiWake,
    work_area: Option<egui::Vec2>,
    first: impl FnOnce(),
) -> ExitCode {
    if log::set_logger(&GRAPHICS_ERRORS).is_ok() {
        log::set_max_level(log::LevelFilter::Error);
    }
    let mut event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %e, "window could not be created");
            return ExitCode::FAILURE;
        }
    };
    let mut shown = !init.start_hidden;
    let places = Rc::new(RefCell::new(PlaceMemory::default()));
    let mut place: Option<Place> = None;
    let had_gpu = Cell::new(false);
    let mut start = Some((init, first));
    let mut app: Option<Rc<RefCell<GuiApp>>> = None;
    let mut recovery = Recovery::default();
    loop {
        // Whether this round got a working window; else it was a failed attempt.
        let built = Cell::new(false);
        let hwnd = Cell::new(None);
        let mut shell = Shell {
            eframe: Some(eframe::create_native(
                "Teams HA Link",
                options(shown, app.is_some(), work_area),
                Box::new(|cc| {
                    watch_device(cc, wake, &had_gpu);
                    hwnd.set(hwnd_of(cc));
                    wake.set(&cc.egui_ctx);
                    let hosted = if let Some(app) = &app {
                        let maximized = place.is_some_and(|p| p.maximized);
                        app.borrow_mut().attach(cc, shown, maximized);
                        if let (Some(hwnd), Some(p)) = (hwnd.get(), place) {
                            restore_place(hwnd, p);
                        }
                        places.borrow_mut().rebuilt(Instant::now(), &displays());
                        tracing::info!("window: built again after the lost graphics device");
                        app.clone()
                    } else {
                        let (init, first) = start.take().ok_or("the window has no app")?;
                        first();
                        let new = Rc::new(RefCell::new(GuiApp::new(cc, init)));
                        app = Some(new.clone());
                        new
                    };
                    note_place(hwnd.get(), &places);
                    built.set(true);
                    cc.egui_ctx.request_repaint();
                    Ok(Box::new(Hosted {
                        app: hosted,
                        hwnd: hwnd.get(),
                        places: places.clone(),
                        scale: None,
                    }))
                }),
                &event_loop,
            )),
            hwnd: &hwnd,
            places: &places,
        };
        if let Err(e) = event_loop.run_app_on_demand(&mut shell) {
            tracing::error!(error = %e, "the event loop of the window stopped");
        }
        drop(shell);
        // Without an app this was the first window: nothing to go back to.
        let Some(app) = &app else {
            tracing::error!("window could not be created");
            return ExitCode::FAILURE;
        };
        let next = if !built.get() {
            recovery.failed()
        } else if graphics::is_lost() {
            shown = app.borrow().is_shown();
            let lost_place = places.borrow_mut().lost(Instant::now());
            if let Some(mut p) = lost_place {
                p.maximized |= app.borrow().is_maximize_waiting();
                place = Some(p);
            }
            recovery.lost(Instant::now())
        } else {
            // Quit ends the process itself, so this is an error eframe has just reported.
            tracing::error!("the window ended by itself; the app stops");
            return ExitCode::FAILURE;
        };
        match next {
            Next::Rebuild(wait) => {
                tracing::warn!(
                    wait_s = wait.as_secs(),
                    shown,
                    "window: building it again; Teams and MQTT keep running"
                );
                let mut pause = Pause(Instant::now() + wait);
                if let Err(e) = event_loop.run_app_on_demand(&mut pause) {
                    tracing::warn!(error = %e, "window: the pause ended early");
                }
            }
            Next::TooManyLosses => {
                tracing::error!(
                    limit = graphics::MAX_LOSSES,
                    minutes = graphics::LOSS_PERIOD.as_secs() / 60,
                    "the app stops: the graphics device was lost too often; check the graphics driver and start the app again"
                );
                app.borrow_mut().stop_without_window();
            }
            Next::CannotRebuild => {
                tracing::error!(
                    "the app stops: the window could not be built again after the graphics device was lost; start the app again"
                );
                app.borrow_mut().stop_without_window();
            }
        }
    }
}

/// Removes the device from under wgpu, as Windows does when the graphics driver restarts:
/// every later call on it answers `DXGI_ERROR_DEVICE_REMOVED`. For tests only.
#[cfg(any(test, feature = "graphics-loss-test"))]
fn remove_device(device: &wgpu::Device) {
    use windows_of_wgpu::Win32::Graphics::Direct3D12::ID3D12Device5;
    use windows_of_wgpu::core::Interface as _;
    // SAFETY: the device is only borrowed for this call and not destroyed by hand;
    // `RemoveDevice` may be called at any time and from any thread.
    let removed = unsafe {
        device
            .as_hal::<wgpu::hal::api::Dx12>()
            .and_then(|d| d.raw_device().cast::<ID3D12Device5>().ok())
            .map(|d| d.RemoveDevice())
    };
    tracing::warn!(done = removed.is_some(), "TEST: graphics device removed");
}

/// Test builds only (`--features graphics-loss-test`, never a release): the first
/// `THL_TEST_GRAPHICS_LOSS` windows lose their device `THL_TEST_GRAPHICS_LOSS_AFTER` seconds
/// (3 without it) after they are built. With `THL_TEST_GRAPHICS_LOSS_AT=resize` the window
/// then changes its size and loses its device while the graphics crates handle that; with
/// `show` it loses it in the frame in which the user opens the window from the tray.
#[cfg(feature = "graphics-loss-test")]
mod loss_test {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    use eframe::{egui, wgpu};
    use windows_of_wgpu::Win32::Graphics::Direct3D12::{
        D3D12_FENCE_FLAG_NONE, ID3D12CommandQueue, ID3D12Device, ID3D12Fence,
    };

    thread_local! {
        static WINDOWS: Cell<usize> = const { Cell::new(0) };
        static DUE: Cell<Option<Instant>> = const { Cell::new(None) };
        static AT_RESIZE: Cell<Option<(wgpu::Device, wgpu::Queue)>> = const { Cell::new(None) };
    }

    fn number(name: &str) -> Option<usize> {
        std::env::var(name).ok()?.parse().ok()
    }

    fn is_at(moment: &str) -> bool {
        std::env::var("THL_TEST_GRAPHICS_LOSS_AT").is_ok_and(|v| v == moment)
    }

    /// For every new window.
    pub fn schedule(wake: &super::GuiWake) {
        let wanted = number("THL_TEST_GRAPHICS_LOSS").unwrap_or(0);
        if WINDOWS.replace(WINDOWS.get() + 1) >= wanted {
            return;
        }
        let after = number("THL_TEST_GRAPHICS_LOSS_AFTER").unwrap_or(3);
        let after = Duration::from_secs(after as u64);
        DUE.set(Some(Instant::now() + after));
        let wake = wake.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            wake.wake();
        });
    }

    /// Before a frame.
    pub fn run_if_due(ctx: &egui::Context, frame: &eframe::Frame) {
        if is_at("show") || DUE.get().is_none_or(|t| Instant::now() < t) {
            return;
        }
        DUE.set(None);
        let Some(rs) = frame.wgpu_render_state() else {
            return;
        };
        if is_at("resize") {
            AT_RESIZE.set(Some((rs.device.clone(), rs.queue.clone())));
            let size = ctx.input(|i| i.content_rect().size()) + egui::vec2(24.0, 16.0);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            return;
        }
        remove(&rs.device, &rs.queue);
        // A frame, also when nothing changes: the loss shows only then.
        ctx.request_repaint();
    }

    /// In a frame, after the app handled what the user asked for and before it is drawn.
    pub fn run_if_opened(frame: &eframe::Frame, shown: bool) {
        if is_at("show")
            && shown
            && DUE.take().is_some()
            && let Some(rs) = frame.wgpu_render_state()
        {
            remove(&rs.device, &rs.queue);
        }
    }

    /// Before eframe hears that the window has another size. wgpu then checks the device,
    /// waits until its queue is empty and gives the surface its new size. The loss must come
    /// during that wait, so the queue is held up until the device is removed.
    pub fn run_at_resize() {
        let Some((device, queue)) = AT_RESIZE.take() else {
            return;
        };
        finish_frame(&device, &queue);
        // SAFETY: the device is not destroyed by hand. The fence lives until the device is
        // removed, which ends the wait for it.
        let fence = unsafe {
            device
                .as_hal::<wgpu::hal::api::Dx12>()
                .and_then(|d| hold_up(d.raw_device(), d.raw_queue()).ok())
        };
        tracing::warn!(done = fence.is_some(), "TEST: graphics queue held up");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            super::remove_device(&device);
            drop(fence);
        });
    }

    /// Makes `queue` wait for a fence that nobody signals.
    ///
    /// # Safety
    /// The fence must be kept until the device is removed.
    unsafe fn hold_up(
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
    ) -> windows_of_wgpu::core::Result<ID3D12Fence> {
        // SAFETY: plain calls on a device and its own queue.
        unsafe {
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            queue.Wait(&fence, 1)?;
            Ok(fence)
        }
    }

    /// Removing a device tells wgpu that all its work is done, so wgpu frees the memory of a
    /// frame that is still being drawn. A real graphics card has stopped by then, but the
    /// software renderer of a CI runner draws on with threads of this process and crashes.
    /// So only on the thread that draws, and after the last frame is done.
    fn remove(device: &wgpu::Device, queue: &wgpu::Queue) {
        finish_frame(device, queue);
        super::remove_device(device);
    }

    fn finish_frame(device: &wgpu::Device, queue: &wgpu::Queue) {
        // An empty submission comes after the last frame was presented.
        queue.submit([]);
        if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
            tracing::warn!(error = %e, "TEST: the last frame did not finish");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui_wgpu;

    /// A real DX12 device (a software one is enough), watched like the window's.
    fn watched_device() -> (wgpu::Device, wgpu::Queue) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(desc);
        let (device, queue) = rt.block_on(async {
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
                .expect("a DX12 adapter");
            adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .expect("a DX12 device")
        });
        watch_loss(&instance, &device);
        (device, queue)
    }

    /// Says when Windows destroys a device, which is when its last reference goes: a COM object
    /// without functions, which the device releases then.
    mod device_end {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicU32, Ordering};

        use eframe::wgpu;
        use windows_of_wgpu::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface as _};

        #[repr(C)]
        struct Probe {
            vtable: &'static IUnknown_Vtbl,
        }

        static PROBE: Probe = Probe {
            vtable: &IUnknown_Vtbl {
                QueryInterface: query,
                AddRef: add_ref,
                Release: release,
            },
        };
        static REFS: AtomicU32 = AtomicU32::new(1);

        unsafe extern "system" fn query(
            _: *mut c_void,
            _: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT {
            // SAFETY: the caller gives a place for the answer.
            unsafe { out.write(std::ptr::null_mut()) };
            HRESULT(0x8000_4002_u32.cast_signed()) // E_NOINTERFACE
        }

        unsafe extern "system" fn add_ref(_: *mut c_void) -> u32 {
            REFS.fetch_add(1, Ordering::SeqCst) + 1
        }

        unsafe extern "system" fn release(_: *mut c_void) -> u32 {
            let left = REFS.fetch_sub(1, Ordering::SeqCst) - 1;
            if left == 0 {
                println!("THL device destroyed");
            }
            left
        }

        pub fn report(device: &wgpu::Device) {
            // SAFETY: `PROBE` lives for ever and starts with its table of functions; its one
            // reference goes to `probe`, and the device takes its own.
            unsafe {
                let probe = IUnknown::from_raw((&raw const PROBE).cast_mut().cast());
                device
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .expect("a DX12 device")
                    .raw_device()
                    .SetPrivateDataInterface(&GUID::from_u128(0x131_139), &probe)
                    .expect("attach the probe");
            }
        }
    }

    /// Says when wgpu's last handle goes; it unloads `d3d12.dll` right after. It needs the log
    /// text "Global::drop" of wgpu-core, so the test can fail after an update of wgpu.
    struct WgpuEnd;

    impl log::Log for WgpuEnd {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            if record.args().as_str() == Some("Global::drop") {
                println!("THL wgpu unloads d3d12.dll");
            }
        }

        fn flush(&self) {}
    }

    /// A call that wgpu refuses with an ordinary error, whatever state the device is in.
    fn cause_error(device: &wgpu::Device) {
        let _ = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
    }

    /// One frame through egui-wgpu, after `lose` did something to its device.
    fn draw_after(lose: impl FnOnce(&wgpu::Device)) {
        let (device, queue) = watched_device();
        let mut renderer = egui_wgpu::Renderer::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            egui_wgpu::RendererOptions::default(),
        );
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("a frame");
        });
        out.textures_delta.clear();
        let jobs = ctx.tessellate(out.shapes, 1.0);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        lose(&device);
        renderer.update_buffers(
            &device,
            &queue,
            &mut encoder,
            &jobs,
            &egui_wgpu::ScreenDescriptor {
                size_in_pixels: [320, 240],
                pixels_per_point: 1.0,
            },
        );
    }

    /// The child half of [`a_removed_device_ends_only_the_window`].
    #[test]
    fn graphics_loss_child() {
        let Ok(scenario) = std::env::var("THL_GRAPHICS_CHILD") else {
            return;
        };
        panicguard::install_hook();
        match scenario.as_str() {
            "removed" => {
                let r = panicguard::run_window(|| draw_after(remove_device));
                println!("THL caught: {}, lost: {}", r.is_none(), graphics::is_lost());
                graphics::note_restored();
                let r = panicguard::run_window(|| draw_after(|_| {}));
                println!("THL next device draws: {}", r.is_some());
            }
            // The first call that fails gives an error instead of the news of the loss (#139).
            "error-of-a-removed-device" => {
                let r = panicguard::run_window(|| {
                    let (device, _queue) = watched_device();
                    remove_device(&device);
                    assert!(!graphics::is_lost());
                    cause_error(&device);
                    cause_error(&device);
                });
                println!("THL caught: {}, lost: {}", r.is_none(), graphics::is_lost());
            }
            "error-of-a-working-device" => {
                let _ = panicguard::run_window(|| cause_error(&watched_device().0));
                println!("THL not reached");
            }
            // The same loss without the guard: what happened before #131 was fixed.
            "unguarded" => {
                draw_after(remove_device);
                println!("THL not reached");
            }
            "own-panic" => {
                let _ = panicguard::run_window(|| {
                    graphics::note_lost();
                    panic!("test: our own bug while the device is lost");
                });
                println!("THL not reached");
            }
            // The last handles on wgpu go, as when the lost window is cleaned up.
            "teardown" => {
                log::set_logger(&WgpuEnd).expect("no other logger");
                log::set_max_level(log::LevelFilter::Trace);
                let (device, queue) = watched_device();
                device_end::report(&device);
                remove_device(&device);
                cause_error(&device);
                drop(queue);
                println!("THL last handle");
                drop(device);
            }
            other => panic!("unknown scenario {other}"),
        }
    }

    /// With the app's real panic hook, in a process of its own: a removed DX12 device makes
    /// egui-wgpu panic as in the report of #131, and only that panic is caught.
    #[test]
    fn a_removed_device_ends_only_the_window() {
        let run = |scenario: &str| {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "win::window::tests::graphics_loss_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("THL_GRAPHICS_CHILD", scenario)
                .output()
                .expect("start the test binary");
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!text.contains("THL not reached"), "{scenario}: {text}");
            (out.status.code(), text)
        };
        let (code, text) = run("removed");
        assert_eq!(code, Some(0), "{text}");
        assert!(text.contains("THL caught: true, lost: true"), "{text}");
        assert!(text.contains("THL next device draws: true"), "{text}");
        let (code, text) = run("error-of-a-removed-device");
        assert_eq!(code, Some(0), "{text}");
        assert!(text.contains("THL caught: false, lost: true"), "{text}");
        // Released after that, a device crashes in the unloaded DLL. Not so on a CI runner,
        // where something else keeps the DLL loaded, so look at the order.
        let (code, text) = run("teardown");
        assert_eq!(code, Some(0), "{text}");
        let order: Vec<_> = text.lines().filter_map(|l| l.split_once("THL ")).collect();
        let order: Vec<_> = order.iter().map(|(_, event)| *event).collect();
        assert_eq!(
            order,
            ["last handle", "device destroyed", "wgpu unloads d3d12.dll"],
            "{text}"
        );
        for scenario in ["error-of-a-working-device", "unguarded", "own-panic"] {
            let (code, text) = run(scenario);
            assert_eq!(
                code,
                Some(panicguard::CRASH_EXIT_CODE),
                "{scenario}: {text}"
            );
        }
    }
}
