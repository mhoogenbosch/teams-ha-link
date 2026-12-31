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
use std::time::Instant;

use eframe::{EframeWinitApplication, UserEvent, egui, wgpu};
use teams_ha_link::core::graphics::{self, Next, Recovery};
use teams_ha_link::core::panicguard;
use teams_ha_link::ui::theme;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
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

/// How the window looked, to build it again in the same state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowState {
    /// Open, not hidden in the tray.
    pub shown: bool,
    pub focused: bool,
    pub maximized: bool,
    /// The content size in points; `None` until known.
    pub size: Option<egui::Vec2>,
}

/// The app behind the current window. Kept outside eframe, which drops its own app together
/// with a lost window.
struct Hosted(Rc<RefCell<GuiApp>>);

impl eframe::App for Hosted {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.borrow_mut().logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.0.borrow_mut().ui(ui, frame);
    }
}

fn options(state: WindowState, work_area: Option<egui::Vec2>) -> eframe::NativeOptions {
    let normal = theme::initial_window_size(work_area);
    let size = match state.size {
        Some(s) if !state.maximized => work_area
            .map_or(s, |a| s.min(a))
            .max(theme::WINDOW_MIN_SIZE),
        _ => normal,
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Teams HA Link")
        // Logical points (scaled by Windows DPI): room for the label column plus inputs,
        // shrunk to fit small screens such as 1280x800 (#34).
        .with_inner_size(size)
        .with_min_inner_size(theme::WINDOW_MIN_SIZE)
        .with_maximized(state.maximized)
        // A window that comes back must not take the focus from what the user is doing.
        .with_active(state.focused)
        .with_visible(state.shown);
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

/// wgpu tells when the device is lost, always before egui-wgpu panics over it. The device
/// that is dropped with a window reports `Destroyed`, which is not a loss.
fn watch_device(cc: &eframe::CreationContext<'_>, wake: &GuiWake) {
    let Some(rs) = &cc.wgpu_render_state else {
        return;
    };
    let info = rs.adapter.get_info();
    tracing::info!(adapter = %info.name, kind = ?info.device_type, "window: graphics device ready");
    // First, so a loss from here on is not wiped out.
    graphics::note_restored();
    rs.device
        .set_device_lost_callback(|reason, message| note_device_lost(reason, &message));
    #[cfg(feature = "graphics-loss-test")]
    loss_test::schedule(&rs.device, wake);
    #[cfg(not(feature = "graphics-loss-test"))]
    let _ = wake;
}

fn note_device_lost(reason: wgpu::DeviceLostReason, message: &str) {
    if reason == wgpu::DeviceLostReason::Unknown {
        graphics::note_lost();
        tracing::warn!(message, "window: the graphics device is lost");
    }
}

/// eframe's window. Passes every event on to it, and ends the event loop in the normal way
/// when the graphics device turns out to be lost. The panic is caught here and never reaches
/// winit: winit holds a panic back until its next window message and drops a message
/// meanwhile, after which the next window would miss events.
struct Shell<'a> {
    eframe: Option<EframeWinitApplication<'a>>,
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

/// eframe says why it ends the event loop (no graphics adapter, no window) only through the
/// `log` crate. Only its errors go to the app's log.
struct EframeErrors;

impl log::Log for EframeErrors {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() == log::Level::Error && m.target().starts_with("eframe")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            tracing::error!(message = %record.args(), "window");
        }
    }

    fn flush(&self) {}
}

/// Runs the window until the app ends. `first` runs once, when the first window exists.
pub fn run(
    init: GuiInit,
    wake: &GuiWake,
    work_area: impl Fn() -> Option<egui::Vec2>,
    first: impl FnOnce(),
) -> ExitCode {
    if log::set_logger(&EframeErrors).is_ok() {
        log::set_max_level(log::LevelFilter::Error);
    }
    let mut event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %e, "window could not be created");
            return ExitCode::FAILURE;
        }
    };
    let mut state = WindowState {
        shown: !init.start_hidden,
        focused: true,
        maximized: false,
        size: None,
    };
    let mut start = Some((init, first));
    let mut app: Option<Rc<RefCell<GuiApp>>> = None;
    let mut recovery = Recovery::default();
    loop {
        // Whether this round got a working window; else it was a failed attempt.
        let built = Cell::new(false);
        let mut shell = Shell {
            eframe: Some(eframe::create_native(
                "Teams HA Link",
                options(state, work_area()),
                Box::new(|cc| {
                    watch_device(cc, wake);
                    wake.set(&cc.egui_ctx);
                    let hosted = if let Some(app) = &app {
                        app.borrow_mut().attach(cc, state.shown);
                        tracing::info!("window: built again after the lost graphics device");
                        app.clone()
                    } else {
                        let (init, first) = start.take().ok_or("the window has no app")?;
                        first();
                        let new = Rc::new(RefCell::new(GuiApp::new(cc, init)));
                        app = Some(new.clone());
                        new
                    };
                    built.set(true);
                    cc.egui_ctx.request_repaint();
                    Ok(Box::new(Hosted(hosted)))
                }),
                &event_loop,
            )),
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
            state = app.borrow().window_state();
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
                    shown = state.shown,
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
/// `THL_TEST_GRAPHICS_LOSS` windows lose their device a few seconds after they are built.
#[cfg(feature = "graphics-loss-test")]
mod loss_test {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    static DONE: AtomicUsize = AtomicUsize::new(0);

    pub fn schedule(device: &eframe::wgpu::Device, wake: &super::GuiWake) {
        let wanted = std::env::var("THL_TEST_GRAPHICS_LOSS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if DONE.fetch_add(1, Ordering::Relaxed) >= wanted {
            return;
        }
        let (device, wake) = (device.clone(), wake.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            super::remove_device(&device);
            // A frame, also when nothing changes: the loss shows only then.
            wake.wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui_wgpu;

    /// One frame through egui-wgpu on a real DX12 device (a software one is enough), after
    /// `lose` did something to it.
    fn draw_after(lose: impl FnOnce(&wgpu::Device)) {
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
        device.set_device_lost_callback(|reason, message| note_device_lost(reason, &message));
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
        for scenario in ["unguarded", "own-panic"] {
            let (code, text) = run(scenario);
            assert_eq!(
                code,
                Some(panicguard::CRASH_EXIT_CODE),
                "{scenario}: {text}"
            );
        }
    }
}
