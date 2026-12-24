//! Start-up: single instance, paths, logging, panic hook, threads, GUI.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use eframe::egui;
use teams_ha_link::core::backoff::random_u64;
use teams_ha_link::core::engine::{
    Engine, EngineCmd, EngineConfig, Feature, PlatformEvent, Shared, UpdateRequester,
};
use teams_ha_link::core::files::{
    Loaded, STALE_TMP_AGE, atomic_write, load_or_default, remove_stale_tmp,
};
use teams_ha_link::core::settings::Settings;
use teams_ha_link::core::stats::Stats;
use teams_ha_link::core::{APP_VERSION, arch_name, logging};
use teams_ha_link::ui::theme;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::HSTRING;

use super::gui::{GuiApp, GuiInit, GuiMsg};
use super::platform::WinPlatform;
use super::single::{Acquire, acquire};
use super::{AUMID, autostart, msgwin, network, paths, shortcut};

fn windows_ui_is_dutch() -> bool {
    // SAFETY: plain query without arguments.
    let lang = unsafe { GetUserDefaultUILanguage() };
    (lang & 0x3ff) == 0x13 // LANG_DUTCH
}

/// Work area of the primary monitor (screen minus taskbar) in logical points, before any
/// window exists. The manifest makes the process per-monitor DPI aware, so the rectangle is
/// in physical pixels and is divided by the system DPI. Works for standard users.
fn work_area_points() -> Option<egui::Vec2> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut r = RECT::default();
    // SAFETY: SPI_GETWORKAREA writes one RECT into the buffer passed; it lives on the stack
    // for the whole call.
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut r).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .ok()?;
    // SAFETY: plain query without arguments.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 {
        return None;
    }
    let scale = dpi as f32 / 96.0;
    let size = egui::vec2(
        (r.right - r.left) as f32 / scale,
        (r.bottom - r.top) as f32 / scale,
    );
    (size.x > 0.0 && size.y > 0.0).then_some(size)
}

fn stamp() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y%m%d-%H%M%S")
        .to_string()
}

fn load_settings(data: &Path) -> Settings {
    let mut s = read_settings(data);
    let new_suffix = s.ensure_client_id_suffix(random_u64());
    let new_installation = s.ensure_installation_id(random_u64());
    if new_suffix || new_installation {
        match s.to_toml() {
            Ok(t) => {
                if let Err(e) = atomic_write(&data.join("settings.toml"), t.as_bytes()) {
                    tracing::warn!(error = %e, "could not save the new MQTT client id or installation id");
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not serialise settings"),
        }
    }
    s
}

fn read_settings(data: &Path) -> Settings {
    match load_or_default(
        &data.join("settings.toml"),
        Settings::from_toml,
        Settings::default,
        &stamp(),
    ) {
        Loaded::Corrupt(s, backup) => {
            tracing::warn!(backup = ?backup, "settings file was corrupt; defaults used and the old file backed up");
            s
        }
        other => other.into_inner(),
    }
}

fn load_stats(data: &Path) -> Stats {
    let mut st = match load_or_default(
        &data.join("stats.json"),
        Stats::from_json,
        Stats::default,
        &stamp(),
    ) {
        Loaded::Corrupt(s, backup) => {
            tracing::warn!(backup = ?backup, "statistics file was corrupt; started fresh and backed up the old file");
            s
        }
        other => other.into_inner(),
    };
    if st.recover_after_load() {
        tracing::info!(
            "a meeting was running when the app stopped; counted up to the last checkpoint"
        );
    }
    st
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        // The payload is a programmer error message; no user data flows into panics.
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        tracing::error!(location = %loc, message = %msg, "crash: the app stops (Home Assistant marks it offline via the Last Will)");
        std::process::exit(2);
    }));
}

struct EngineStart {
    cfg: EngineConfig,
    shared: Arc<Shared>,
    settings: Settings,
    stats: Stats,
    plat_tx: UnboundedSender<PlatformEvent>,
    plat_rx: tokio::sync::mpsc::UnboundedReceiver<PlatformEvent>,
    cmd_rx: tokio::sync::mpsc::UnboundedReceiver<EngineCmd>,
    session_events_ok: bool,
    /// Home Assistant's update requests go here (#94); `None` without an updater.
    update_requests: Option<UpdateRequester>,
}

fn spawn_engine(s: EngineStart) {
    let EngineStart {
        cfg,
        shared,
        settings,
        stats,
        plat_tx,
        plat_rx,
        cmd_rx,
        session_events_ok,
        update_requests,
    } = s;
    let spawned = std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || {
            // For an update's start report: the engine runs until this guard drops, also
            // on a panic (#93 review).
            struct Running;
            impl Drop for Running {
                fn drop(&mut self) {
                    super::update::note_engine_running(false);
                }
            }
            super::update::note_engine_running(true);
            let _running = Running;
            // SAFETY: initialises COM (multithreaded) for this thread only.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let mut platform = WinPlatform::new(plat_tx);
            if !session_events_ok {
                platform.limit(
                    Feature::SessionEvents,
                    &teams_ha_link::core::engine::PlatformError::Other(
                        "lock/sleep notifications unavailable".into(),
                    ),
                );
            }
            // Shared with the tests (#28: a runtime without I/O panicked on the first connect).
            let rt = match teams_ha_link::core::runtime::engine_runtime() {
                Ok(rt) => rt,
                Err(e) => {
                    tracing::error!(error = %e, "could not start the engine runtime");
                    return;
                }
            };
            rt.block_on(async move {
                let (mut engine, mqtt_rx) = Engine::new(cfg, platform, shared, settings, stats);
                if let Some(requests) = update_requests {
                    engine = engine.with_update_requests(requests);
                }
                engine.run(cmd_rx, plat_rx, mqtt_rx).await;
            });
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "could not start the engine thread");
    }
}

/// Restricts DLL loading for the rest of the process to System32 (DLL-planting protection;
/// complements `/DEPENDENTLOADFLAG` for DLLs that are loaded later at run time).
fn restrict_dll_search() {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: plain call with a constant flag; affects only this process. It cannot fail on
    // supported Windows versions, and logging is not set up yet, so the result is ignored.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}

pub fn main() -> ExitCode {
    restrict_dll_search();
    // Before anything can rename this exe (an update): which file this process runs from.
    super::install::remember_own_exe();
    let start_hidden = std::env::args().any(|a| a == autostart::AUTOSTART_FLAG);
    let launch = teams_ha_link::core::install::parse_args(std::env::args().skip(1));
    // Started from the previous exe to watch the start of an update (#93 review M-1): no
    // window, no single-instance lock.
    if let Some((old_pid, version)) = launch.watch {
        return super::update::watch_update(old_pid, version);
    }
    // Started by the copy that just installed us: let it exit first (#38).
    let handover = launch
        .handover_pid
        .and_then(super::install::wait_for_handover);

    // Started by an update's watch with `--confirm-start`: finding another copy running is
    // not a failed start, so say so with its own exit code (#93 review L-B).
    let already_running = if launch.confirm.is_some() {
        ExitCode::from(teams_ha_link::core::update::EXIT_ALREADY_RUNNING)
    } else {
        ExitCode::SUCCESS
    };
    // The update watch's own start asks the copy that installed the update for its window
    // too: it is marked for the time of each ask only, so that copy does not open its window
    // for it later, but does for a launch by the user (#102 review B1, N1).
    let acquire_marked = || {
        let _mark = launch
            .confirm
            .as_ref()
            .and(launch.handover_pid)
            .and_then(super::single::mark_update_start);
        acquire()
    };
    let mut handover_retried = false;
    let instance = match acquire_marked() {
        Acquire::First(i) => i,
        // The copy that installed us is still quitting (a slow shortcut, Autostart or
        // engine stop): wait longer for it, then try again, so the handover never ends
        // with no copy running (#56).
        Acquire::AlreadyRunning
            if handover
                .as_ref()
                .is_some_and(|h| h.wait_for_exit(super::install::HANDOVER_EXTRA_WAIT_MS)) =>
        {
            handover_retried = true;
            match acquire_marked() {
                Acquire::First(i) => i,
                Acquire::AlreadyRunning => return already_running,
            }
        }
        // The copy that installed us still runs after the extra wait (it hangs): say so,
        // because logging has not started and the user would otherwise see nothing happen
        // (#56 review L6).
        // Under an update's watch, which reports it to the next run instead.
        Acquire::AlreadyRunning if launch.confirm.is_some() => return already_running,
        Acquire::AlreadyRunning if handover.is_some() => {
            let lang = if windows_ui_is_dutch() {
                teams_ha_link::core::i18n::Lang::Nl
            } else {
                teams_ha_link::core::i18n::Lang::En
            };
            super::shell::message_box(
                "Teams HA Link",
                teams_ha_link::core::i18n::T::HandoverFailed.get(lang),
            );
            return ExitCode::FAILURE;
        }
        // The running instance answered and shows its window.
        Acquire::AlreadyRunning => return ExitCode::SUCCESS,
    };
    drop(handover);
    // Held for the whole process: the window closure below only borrows it. (Moved into
    // that closure, it was dropped once the window existed, and a second launch no longer
    // found this one.)
    let instance = instance.keep_for_process();

    let Some(data_dir) = paths::data_dir() else {
        return ExitCode::FAILURE;
    };
    if std::fs::create_dir_all(&data_dir).is_err() {
        return ExitCode::FAILURE;
    }
    let _log = logging::init(&paths::logs_dir(&data_dir));
    install_panic_hook();
    tracing::info!(
        version = APP_VERSION,
        arch = arch_name(),
        "Teams HA Link starting"
    );
    if super::install::tidy_after_update() == super::install::Tidied::Recovered {
        tracing::warn!(
            "an update was interrupted; put the previous version back as the installed copy"
        );
    }
    if handover_retried {
        tracing::info!(
            "the copy that installed this one took longer than usual to quit; started after waiting for it"
        );
    }
    tracing::info!(
        decided_by = instance.decided_by(),
        "single instance: this is the first instance"
    );
    if let Some(reason) = instance.namespace_error() {
        tracing::warn!(
            reason,
            "the private namespace for the single-instance check is not available; using the session-wide names instead"
        );
    }
    if instance.squatted() {
        tracing::warn!(
            "another process holds the single-instance lock but does not answer; starting anyway without the single-instance check"
        );
    }
    if instance.events_squatted() {
        tracing::warn!(
            "a process at a lower integrity level created the single-instance events first; not using them, so a second launch will not find this one"
        );
    }

    // SAFETY: COM apartment for the GUI thread (shell links); winit uses OLE on this thread
    // too, which is compatible with an STA.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // SAFETY: sets this process's AppUserModelID (for toasts and taskbar grouping).
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(AUMID)) };

    let exe: PathBuf = std::env::current_exe().unwrap_or_default();
    // When an installed copy exists and this is another copy (a download), the shortcut
    // keeps pointing to the installed one; the AppUserModelID is the same either way (#38).
    let shortcut_exe = super::install::target()
        .filter(|t| t.is_file())
        .unwrap_or_else(|| exe.clone());
    if let Err(e) = shortcut::ensure(&shortcut_exe) {
        tracing::warn!(error = %e, "Start-menu shortcut could not be created; toasts may not appear");
    }

    let stale = remove_stale_tmp(&data_dir, &["settings.toml", "stats.json"], STALE_TMP_AGE);
    if stale > 0 {
        tracing::info!(
            count = stale,
            "removed temporary files left behind by an interrupted save"
        );
    }
    let settings = load_settings(&data_dir);
    let stats = load_stats(&data_dir);
    let machine_name = paths::machine_name();
    let shared = Arc::new(Shared::default());

    let (plat_tx, plat_rx) = unbounded_channel();
    let (cmd_tx, cmd_rx) = unbounded_channel::<EngineCmd>();

    let (gui_tx, gui_rx) = std::sync::mpsc::channel::<GuiMsg>();
    // Set once the window exists; lets the log-off handler wake the GUI thread.
    let gui_ctx: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());

    // Log-off/shutdown: save pending settings edits, publish offline and save statistics
    // before the process ends.
    let end_cmd = cmd_tx.clone();
    let (end_gui, end_ctx) = (gui_tx.clone(), gui_ctx.clone());
    let ready = msgwin::start(plat_tx.clone(), move || {
        if let Some(ctx) = end_ctx.get() {
            let (tx, rx) = std::sync::mpsc::channel();
            if end_gui.send(GuiMsg::Flush(tx)).is_ok() {
                ctx.request_repaint();
                // Bounded: a busy or stuck GUI thread must not hold up the log-off.
                let _ = rx.recv_timeout(Duration::from_secs(1));
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = end_cmd.send(EngineCmd::Shutdown {
            save: true,
            forget: false,
            done: tx,
        });
        let _ = rx.recv_timeout(Duration::from_secs(3));
    });
    let session_events_ok = matches!(ready.recv_timeout(Duration::from_secs(3)), Ok(Ok(())));
    // Ask for the current lock state instead of assuming one: unknown is not "unlocked".
    if let Some(locked) = msgwin::current_session_locked() {
        let _ = plat_tx.send(PlatformEvent::SessionLocked(locked));
    } else {
        tracing::info!("session lock state unknown until the next lock or unlock");
    }
    if let Err(e) = network::watch_routes(plat_tx.clone()) {
        tracing::warn!(error = %e, "network change notifications unavailable; checking every 30 s");
    }

    // The auto-updater (#2) and, after an update, the one toast that says so. Started
    // before the engine, which hands it Home Assistant's update requests (#94).
    let lang = teams_ha_link::core::i18n::Lang::resolve(settings.language, windows_ui_is_dutch());
    if launch.updated {
        let text = teams_ha_link::core::i18n::T::UpdateInstalled
            .get(lang)
            .replace("{}", teams_ha_link::core::APP_VERSION);
        tracing::info!(
            version = teams_ha_link::core::APP_VERSION,
            "started after an update"
        );
        let content = teams_ha_link::core::toast::ToastContent {
            title: None,
            message: text,
        };
        // Under an update's watch the toast waits until the start is confirmed (nit).
        if let Some(token) = launch.confirm.clone() {
            super::update::expect_start_confirmation(token, Some(content));
        } else if let Err(e) = super::toast::show(&content, random_u64()) {
            tracing::warn!(error = %e, "could not show the update toast");
        }
    } else if let Some(token) = launch.confirm.clone() {
        super::update::expect_start_confirmation(token, None);
    }
    let (quit_gui, quit_ctx, changed_ctx) = (gui_tx.clone(), gui_ctx.clone(), gui_ctx.clone());
    let answer_cmd = cmd_tx.clone();
    let updates = super::update::spawn(super::update::UpdaterInit {
        data_dir: data_dir.clone(),
        current_exe: exe.clone(),
        mode: settings.update_mode,
        lang,
        shared: shared.clone(),
        quit: Box::new(move || {
            // From here the new version takes over: a launch in the meantime (the new
            // version itself, or the user) does not bring this window up.
            super::single::stop_showing();
            let _ = quit_gui.send(GuiMsg::QuitForUpdate);
            if let Some(c) = quit_ctx.get() {
                c.request_repaint();
            }
        }),
        changed: Box::new(move || {
            if let Some(c) = changed_ctx.get() {
                c.request_repaint();
            }
        }),
        answer: Box::new(move |a| {
            let _ = answer_cmd.send(EngineCmd::UpdateAnswer(a));
        }),
    });

    let cfg = EngineConfig {
        data_dir: data_dir.clone(),
        machine_name: machine_name.clone(),
        teams_log_dir: paths::teams_log_dir(),
        windows_dutch: windows_ui_is_dutch(),
    };
    spawn_engine(EngineStart {
        cfg,
        shared: shared.clone(),
        settings: settings.clone(),
        stats,
        plat_tx,
        plat_rx,
        cmd_rx,
        session_events_ok,
        update_requests: updates.requester(),
    });

    let icon = eframe::icon_data::from_png_bytes(super::icons::APP_PNG_256).ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Teams HA Link")
        // Logical points (scaled by Windows DPI): room for the label column plus inputs,
        // shrunk to fit small screens such as 1280x800 (#34).
        .with_inner_size(theme::initial_window_size(work_area_points()))
        .with_min_inner_size(theme::WINDOW_MIN_SIZE)
        .with_visible(!start_hidden);
    if let Some(i) = icon {
        viewport = viewport.with_icon(Arc::new(i));
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let windows_dutch = windows_ui_is_dutch();
    let result = eframe::run_native(
        "Teams HA Link",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let _ = gui_ctx.set(ctx.clone());
            // The event loop runs: enough for an update's start report, which must not wait
            // for a painted frame (a locked session may paint none).
            super::update::note_gui_running();
            // Repaint (and run `logic`) whenever the engine changed something, also while
            // the window is hidden, so the tray stays current.
            let c1 = ctx.clone();
            shared.add_notifier(Box::new(move || c1.request_repaint()));
            let (c2, t2) = (ctx.clone(), gui_tx.clone());
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    let _ = t2.send(GuiMsg::TrayLeftClick);
                    c2.request_repaint();
                }
            }));
            let (c3, t3) = (ctx.clone(), gui_tx.clone());
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let _ = t3.send(GuiMsg::Menu(e.id));
                c3.request_repaint();
            })));
            let (c4, t4) = (ctx.clone(), gui_tx.clone());
            instance.listen(move || {
                let _ = t4.send(GuiMsg::Show);
                c4.request_repaint();
            });
            Ok(Box::new(GuiApp::new(
                cc,
                GuiInit {
                    shared,
                    cmd: cmd_tx,
                    rx: gui_rx,
                    exe,
                    data_dir,
                    machine_name,
                    settings,
                    windows_dutch,
                    start_hidden,
                    installed_from: launch.installed_from,
                    updates,
                },
            )))
        }),
    );
    if let Err(e) = result {
        tracing::error!(error = %e, "window could not be created");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
