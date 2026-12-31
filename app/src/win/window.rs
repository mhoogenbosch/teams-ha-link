//! Runs the window's event loop, and builds the window again when its graphics device is
//! lost (#131): Windows restarts the graphics driver, and egui-wgpu then panics. The engine
//! (Teams, MQTT, notifications, camera popups), the tray icon and the settings being edited
//! live outside the window, so they stay. Which panic counts and how often this may happen
//! is decided in `core::panicguard` and `core::graphics`.

use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use eframe::{egui, wgpu};
use teams_ha_link::core::graphics::{self, Next, Recovery};
use teams_ha_link::core::panicguard;
use teams_ha_link::ui::theme;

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

/// Puts an empty message in this thread's queue, so winit's loop goes round and passes on a
/// panic it caught outside a window message (a hidden window is painted there).
fn nudge_event_loop() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL};
    // SAFETY: posts a message without pointers to the calling thread itself.
    let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0)) };
}

/// Runs the window until the app ends. `first` runs once, when the first window exists.
pub fn run(
    init: GuiInit,
    wake: &GuiWake,
    work_area: impl Fn() -> Option<egui::Vec2>,
    first: impl FnOnce(),
) -> ExitCode {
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
        let mut built = false;
        let ended = panicguard::run_window(
            nudge_event_loop,
            AssertUnwindSafe(|| {
                eframe::run_native(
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
                        built = true;
                        cc.egui_ctx.request_repaint();
                        Ok(Box::new(Hosted(hosted)))
                    }),
                )
            }),
        );
        match ended {
            Some(Ok(())) => return ExitCode::SUCCESS,
            Some(Err(e)) => tracing::error!(error = %e, "window could not be created"),
            // The panic hook has logged the panic.
            None => {}
        }
        // Without an app this was the first window: nothing to go back to.
        let Some(app) = &app else {
            return ExitCode::FAILURE;
        };
        let next = if built {
            state = app.borrow().window_state();
            recovery.lost(Instant::now())
        } else {
            recovery.failed()
        };
        match next {
            Next::Rebuild(wait) => {
                tracing::warn!(
                    wait_s = wait.as_secs(),
                    shown = state.shown,
                    "window: building it again; Teams and MQTT keep running"
                );
                std::thread::sleep(wait);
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
                let r = panicguard::run_window(|| {}, || draw_after(remove_device));
                println!("THL caught: {}, lost: {}", r.is_none(), graphics::is_lost());
                graphics::note_restored();
                let r = panicguard::run_window(|| {}, || draw_after(|_| {}));
                println!("THL next device draws: {}", r.is_some());
            }
            // The same loss without the guard: what happened before #131 was fixed.
            "unguarded" => {
                draw_after(remove_device);
                println!("THL not reached");
            }
            "own-panic" => {
                let _ = panicguard::run_window(
                    || {},
                    || {
                        graphics::note_lost();
                        panic!("test: our own bug while the device is lost");
                    },
                );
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
