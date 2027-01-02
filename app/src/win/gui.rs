//! The window (egui/eframe): a menu with Overview, Sensors, Notifications, Connection,
//! General and About. Also drives the tray icon.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui;
use teams_ha_link::core::backoff::random_u64;
use teams_ha_link::core::engine::{EngineCmd, SHUTDOWN_GUI_WAIT, Shared, UiState};
use teams_ha_link::core::files::atomic_write;
use teams_ha_link::core::graphics::OpenRequest;
use teams_ha_link::core::i18n::{Lang, T};
use teams_ha_link::core::install::{
    DeleteError, DownloadDeletion, InstallError, InstallEvent, InstallStep, RunRepair, Version,
    confirm_replace, install_progress, install_steps, run_repair,
};
use teams_ha_link::core::panicguard::CRASH_EXIT_CODE;
use teams_ha_link::core::settings::{ManagedEdits, Settings, Theme, to_hex};
use teams_ha_link::core::toast::ToastContent;
use teams_ha_link::core::update::EXIT_QUIT_FOR_UPDATE;
use teams_ha_link::core::{APP_VERSION, arch_name};
use teams_ha_link::ui::fields::{PasswordChange, PasswordEdit};
use teams_ha_link::ui::forms::{self, AboutAction, MAX_PASSWORD_CHARS, SaveState, SettingsFile};
use teams_ha_link::ui::sysfont;
use teams_ha_link::ui::theme::{self, Callout, UNIT};
use teams_ha_link::ui::views::{self, Section};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::MenuId;
use zeroize::Zeroizing;

use super::icons::APP_PNG_256;
use super::shell::{self, Link};
use super::tray::{Tray, TrayAction};
use super::update::{UpdateCmd, UpdateHandle, UpdateStatus};
use super::window::GuiWake;
use super::{autostart, dpapi, install, shortcut};

/// Messages from the tray/single-instance threads to the GUI.
#[derive(Debug)]
pub enum GuiMsg {
    Menu(MenuId),
    TrayLeftClick,
    Show,
    /// Log-off or shutdown: save pending settings edits, then answer on the channel.
    Flush(std::sync::mpsc::Sender<()>),
    /// The auto-updater started the new version (#2): save and quit so it can take over.
    QuitForUpdate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    ResetStats,
    RemoveData,
    /// Installing would replace a newer (or unknown) installed version (#38).
    ReplaceInstalled,
    /// Remove app data found older copies in the install folder (#44).
    RemoveDataLeftovers,
}

/// Auto-save delay for fields that do not affect the connection (theme, language, device
/// id, ...). Connection fields (host, port, path, user, password, CA file) are applied only
/// on Enter, when the field loses focus, or with Save, never halfway through typing (#28).
const AUTOSAVE_DELAY: Duration = Duration::from_millis(700);

/// How long a stop waits for Windows to take the notification about it.
const STOP_TOAST_WAIT: Duration = Duration::from_secs(2);

/// How long the save bar keeps saying "Saved".
const SAVED_SHOWN: Duration = Duration::from_secs(3);

/// Room for the longest password up front (4 bytes per character at most), so typing or
/// pasting never makes the `String` reallocate and leave unzeroed copies of earlier
/// contents behind (the buffer itself is zeroised on drop).
fn empty_password() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(MAX_PASSWORD_CHARS * 4))
}

pub struct GuiApp {
    shared: Arc<Shared>,
    updates: UpdateHandle,
    cmd: UnboundedSender<EngineCmd>,
    rx: Receiver<GuiMsg>,
    exe: PathBuf,
    data_dir: PathBuf,
    machine_name: String,
    settings: Settings,
    draft: Settings,
    password: Zeroizing<String>,
    /// Password-field edits since the last successful save (typed, or a pending clear).
    password_edit: PasswordEdit,
    edited_at: Option<Instant>,
    /// A connection text field has edits that are not applied yet.
    conn_pending: bool,
    save_state: SaveState,
    settings_file: SettingsFile,
    /// When the last save succeeded: the save bar says so for a moment.
    saved_at: Option<Instant>,
    section: Section,
    windows_dutch: bool,
    tray: Option<Tray>,
    autostart: bool,
    autostart_err: Option<String>,
    confirm: Option<Confirm>,
    mac_input: String,
    /// Text of the port field while it is being edited.
    port_text: String,
    logo: Option<egui::TextureHandle>,
    copied_at: Option<Instant>,
    applied_theme: Option<Theme>,
    start_hidden: bool,
    first_frame: bool,
    /// The downloaded copy that installed us, offered for deletion (#38).
    installed_from: Option<PathBuf>,
    /// This exe is the installed copy (checked once at start).
    is_installed: bool,
    /// Deleting the download failed; the offer stays so it can be tried again.
    download_err: Option<DeleteError>,
    install_err: Option<InstallError>,
    /// An install running on its worker thread (#54).
    installing: Option<Installing>,
    /// The current window's context; a rebuilt window (#131) has a new one.
    ctx: egui::Context,
    /// For the install worker to wake the window when a step starts.
    wake: GuiWake,
    /// The window is open, not hidden in the tray.
    shown: bool,
    /// The window was maximised before it was built again (#131). Maximising also activates
    /// a window, so it waits until the user goes to the window.
    maximize_on_focus: bool,
    /// The user asked for the window; a window built again meanwhile gets the focus (#139).
    open_request: OpenRequest,
    /// Question text for [`Confirm::ReplaceInstalled`] and [`Confirm::RemoveDataLeftovers`].
    replace_text: String,
    /// Older copies in the install folder, offered for removal after installing (#44).
    leftovers: Vec<PathBuf>,
    /// Older copies the user chose to remove, but could not be removed.
    leftovers_failed: Vec<PathBuf>,
    /// The "Start with Windows" entry points to a missing or another copy (#38).
    run_repair: RunRepair,
}

/// A running "Install for this user" (#54).
struct Installing {
    rx: Receiver<InstallEvent>,
    steps: Vec<InstallStep>,
    current: InstallStep,
}

pub struct GuiInit {
    pub shared: Arc<Shared>,
    pub cmd: UnboundedSender<EngineCmd>,
    pub rx: Receiver<GuiMsg>,
    pub exe: PathBuf,
    pub data_dir: PathBuf,
    pub machine_name: String,
    pub settings: Settings,
    pub windows_dutch: bool,
    pub start_hidden: bool,
    pub installed_from: Option<PathBuf>,
    pub updates: UpdateHandle,
    pub wake: GuiWake,
}

/// The window's own look and pictures, needed again for every new window.
fn dress(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    theme::install(ctx);
    load_system_fonts(ctx);
    eframe::icon_data::from_png_bytes(APP_PNG_256)
        .ok()
        .map(|icon| {
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
        })
}

/// Tells the user with a Windows notification that the app stops over a graphics problem
/// (#131). On a thread of its own, so a Windows that does not answer cannot hold up the stop.
fn notify_stopped(lang: Lang) {
    let content = ToastContent {
        title: None,
        message: T::StoppedGraphics.get(lang).to_owned(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("stop-toast".into())
        .spawn(move || {
            let _ = tx.send(super::toast::show(&content, random_u64()).map(drop));
        });
    match spawned.map(|_| rx.recv_timeout(STOP_TOAST_WAIT)) {
        Ok(Ok(Ok(()))) => tracing::info!("told the user with a notification that the app stops"),
        Ok(Ok(Err(e))) => tracing::warn!(error = %e, "could not show the stop notification"),
        Ok(Err(_)) => tracing::warn!("Windows did not take the stop notification in time"),
        Err(e) => tracing::warn!(error = %e, "could not show the stop notification"),
    }
}

/// A question or message followed by a list of files (#44).
fn with_list(text: &str, paths: &[PathBuf]) -> String {
    format!("{text}\n{}", path_list(paths))
}

/// One file per line, for questions that list files (#44).
fn path_list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| format!("• {}", p.display()))
        .collect::<Vec<_>>()
        .join("\n")
}

impl GuiApp {
    pub fn new(cc: &eframe::CreationContext<'_>, init: GuiInit) -> Self {
        let autostart = autostart::is_enabled(&init.exe);
        let is_installed = install::is_installed(&init.exe);
        let entry = autostart::entry_exe();
        let run_repair = run_repair(
            entry.as_deref(),
            &init.exe,
            is_installed,
            entry.as_ref().is_some_and(|e| e.is_file()),
        );
        if run_repair != RunRepair::None {
            tracing::warn!("the Start with Windows entry points to a missing or other copy");
        }
        // Only offer to delete a download that installed us while we are the installed copy.
        // Checked once here, not per frame: only a local absolute .exe path that exists, and
        // only while we are the installed copy.
        let installed_from = init.installed_from.filter(|p| {
            is_installed && teams_ha_link::core::install::valid_installed_from(p) && p.is_file()
        });
        // Just installed: offer to remove older copies placed in the install folder (#44).
        let leftovers = if installed_from.is_some() {
            install::find_leftovers(&init.exe, Version::parse(APP_VERSION))
        } else {
            Vec::new()
        };
        let lang = Lang::resolve(init.settings.language, init.windows_dutch);
        let tray = Tray::new(lang, autostart, init.settings.mqtt_enabled);
        let logo = dress(&cc.egui_ctx);
        Self {
            shared: init.shared,
            cmd: init.cmd,
            rx: init.rx,
            exe: init.exe,
            data_dir: init.data_dir,
            machine_name: init.machine_name,
            port_text: init.settings.broker_port.to_string(),
            draft: init.settings.clone(),
            settings: init.settings,
            password: empty_password(),
            password_edit: PasswordEdit::default(),
            edited_at: None,
            conn_pending: false,
            save_state: SaveState::Idle,
            settings_file: SettingsFile::default(),
            saved_at: None,
            section: Section::Overview,
            windows_dutch: init.windows_dutch,
            tray,
            autostart,
            autostart_err: None,
            confirm: None,
            mac_input: String::new(),
            logo,
            copied_at: None,
            applied_theme: None,
            start_hidden: init.start_hidden,
            first_frame: true,
            installed_from,
            updates: init.updates,
            is_installed,
            download_err: None,
            install_err: None,
            installing: None,
            ctx: cc.egui_ctx.clone(),
            wake: init.wake,
            shown: !init.start_hidden,
            maximize_on_focus: false,
            open_request: OpenRequest::default(),
            replace_text: String::new(),
            leftovers,
            leftovers_failed: Vec::new(),
            run_repair,
        }
    }

    fn lang(&self) -> Lang {
        Lang::resolve(self.settings.language, self.windows_dutch)
    }

    /// Moves the app to a new window, after the previous one lost its graphics device
    /// (#131). Everything else stays: the tray icon, the page and what was typed.
    pub fn attach(&mut self, cc: &eframe::CreationContext<'_>, shown: bool, maximized: bool) {
        self.logo = dress(&cc.egui_ctx);
        self.applied_theme = None;
        self.ctx = cc.egui_ctx.clone();
        self.start_hidden = !shown;
        self.shown = shown;
        self.maximize_on_focus = maximized;
        self.open_request.new_window();
        self.first_frame = true;
    }

    /// Whether the window is open, not hidden in the tray.
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Whether the window still has to be maximised, see [`Self::attach`].
    pub fn is_maximize_waiting(&self) -> bool {
        self.maximize_on_focus
    }

    /// Stops the app because its window cannot be built any more (#131): saves, tells the
    /// user, publishes offline and exits with the code of a crash.
    pub fn stop_without_window(&mut self) -> ! {
        self.flush_pending();
        notify_stopped(self.lang());
        self.quit_with(true, CRASH_EXIT_CODE);
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.shown = true;
        self.open_request.ask(Instant::now());
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn quit(&mut self, save: bool) -> ! {
        self.quit_with(save, 0)
    }

    /// Quits with `code`: 0 for the user's own Quit, [`EXIT_QUIT_FOR_UPDATE`] for a quit that
    /// hands over to an update, so the update watch can tell the two apart (#98).
    fn quit_with(&mut self, save: bool, code: i32) -> ! {
        // A launch from now on gives way without bringing up the window of a quitting app.
        super::single::stop_showing();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = self.cmd.send(EngineCmd::Shutdown {
            save,
            forget: false,
            done: tx,
        });
        let _ = rx.recv_timeout(SHUTDOWN_GUI_WAIT);
        // Remove the tray icon before exiting so no ghost icon stays behind.
        self.tray = None;
        tracing::info!("quit");
        std::process::exit(code);
    }

    fn toggle_autostart(&mut self, on: bool) {
        // Also covers the "Start with Windows" repair button (review L5).
        if self.installing.is_some() {
            return;
        }
        match autostart::set(&self.exe, on) {
            Ok(()) => {
                self.autostart = on;
                self.autostart_err = None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not change autostart");
                self.autostart_err = Some(e.to_string());
                self.autostart = autostart::is_enabled(&self.exe);
            }
        }
    }

    fn handle_action(&mut self, ctx: &egui::Context, a: TrayAction) {
        match a {
            TrayAction::Open => self.show_window(ctx),
            TrayAction::ToggleConnect => {
                self.settings.mqtt_enabled = !self.settings.mqtt_enabled;
                self.draft.mqtt_enabled = self.settings.mqtt_enabled;
                let _ = self
                    .cmd
                    .send(EngineCmd::SetMqttEnabled(self.settings.mqtt_enabled));
                self.write_settings();
            }
            // A running install sets autostart itself, from the state when it started
            // (review L5); the tray item is greyed out meanwhile.
            TrayAction::ToggleAutostart if self.installing.is_some() => {}
            TrayAction::ToggleAutostart => self.toggle_autostart(!self.autostart),
            TrayAction::InstallUpdate => self.updates.send(UpdateCmd::InstallNow),
            TrayAction::Quit => {
                // Save what was typed but not applied yet; an invalid draft is not saved.
                self.flush_pending();
                self.quit(true);
            }
        }
    }

    fn write_settings(&mut self) {
        let path = self.data_dir.join("settings.toml");
        let result = self
            .settings
            .to_toml()
            .map_err(|e| e.to_string())
            .and_then(|t| atomic_write(&path, t.as_bytes()).map_err(|e| e.to_string()));
        if let Err(e) = &result {
            tracing::warn!(error = %e, "settings could not be saved");
        }
        let state = self
            .settings_file
            .wrote(result, &self.save_state, self.conn_pending, || {
                let mut draft = self.draft.clone();
                draft.normalize();
                draft.can_be_saved()
            });
        if let Some(state) = state {
            self.save_state = state;
        }
    }

    /// Writes the settings again after a failed write, such as that of a learned
    /// fingerprint: nothing else would, as long as the draft is invalid.
    fn repair_settings_file(&mut self) {
        if self.settings_file.behind() {
            self.write_settings();
        }
    }

    /// Stores a certificate fingerprint the engine trusted on first use (#15), if it still
    /// belongs to the configured broker and nothing is pinned yet.
    fn adopt_learned_pin(&mut self, u: &UiState) {
        let Some(lp) = &u.learned_pin else {
            return;
        };
        if lp.store_in(&mut self.settings, &mut self.draft) {
            tracing::info!("saving the fingerprint of the broker certificate trusted on first use");
            self.write_settings();
        }
    }

    /// Stores the managed settings with the revision the engine gave them (#59 part 3): a
    /// change by Home Assistant, or the window's own edit. Only the engine hands out
    /// revisions.
    fn adopt_managed_change(&mut self, u: &UiState) {
        let Some(c) = &u.managed_change else {
            return;
        };
        if c.revision <= self.settings.settings_revision {
            return;
        }
        if c.by_home_assistant {
            tracing::info!(
                revision = c.revision,
                "saving settings changed by Home Assistant"
            );
        } else {
            tracing::info!(revision = c.revision, "saving managed settings");
        }
        // A field the user is still editing in the draft keeps the user's value; the next
        // save sends it to the engine as an edit (#72 review).
        if self.draft.ha_discovery == self.settings.ha_discovery {
            self.draft.ha_discovery = c.ha_discovery;
        }
        if self.draft.remote_settings == self.settings.remote_settings {
            self.draft.remote_settings = c.remote_settings;
        }
        self.draft.settings_revision = c.revision;
        self.settings.settings_revision = c.revision;
        self.settings.ha_discovery = c.ha_discovery;
        self.settings.remote_settings = c.remote_settings;
        self.write_settings();
    }

    /// Auto-save: validates the draft and, when valid, stores and applies it.
    fn try_save(&mut self) {
        self.edited_at = None;
        self.conn_pending = false;
        // A pin learned since the last frame goes along instead of an empty one.
        let u = self.shared.snapshot();
        self.adopt_learned_pin(&u);
        let mut draft = self.draft.clone();
        draft.normalize();
        draft.drop_pin_if_broker_changed(&self.settings);
        if !draft.can_be_saved() {
            self.repair_settings_file();
            self.save_state = self.settings_file.after_refusal();
            return;
        }
        // An emptied field leaves the stored password alone; only the button removes it.
        match self.password_edit.change(self.password.is_empty()) {
            PasswordChange::Keep => {}
            PasswordChange::Clear => draft.password_protected.clear(),
            PasswordChange::Set => match dpapi::protect(self.password.as_bytes()) {
                Ok(blob) => draft.password_protected = to_hex(&blob),
                Err(e) => {
                    tracing::error!(error = %e, "password could not be encrypted");
                    self.save_state = SaveState::Error(e.to_string());
                    return;
                }
            },
        }
        self.password = empty_password();
        self.password_edit.saved();
        // The managed settings the user changed here; the engine applies them on top of its
        // own and sends back the new revision (#72 review).
        let edits = ManagedEdits::between(&self.settings, &draft);
        if draft.update_mode != self.settings.update_mode {
            self.updates.send(UpdateCmd::SetMode(draft.update_mode));
        }
        self.draft = draft.clone();
        self.settings = draft;
        self.save_state = SaveState::Idle;
        self.write_settings();
        if !matches!(self.save_state, SaveState::Error(_)) {
            self.save_state = SaveState::Saved;
            self.saved_at = Some(Instant::now());
            self.ctx.request_repaint_after(SAVED_SHOWN);
        }
        if self.settings.cert_pin.is_empty() {
            // Forgotten here, or none yet. If the engine learned one for this broker just
            // now, it offers it again when it gets these settings.
            self.shared.forget_learned_pin();
        }
        let _ = self.cmd.send(EngineCmd::ApplySettings {
            settings: Box::new(self.settings.clone()),
            edits,
        });
    }

    /// Applies pending connection edits (window hidden, Connection left, Save clicked).
    fn commit_pending(&mut self) {
        if self.conn_pending {
            self.try_save();
        }
    }

    /// Before the app ends (Quit, log-off): saves pending connection edits and any auto-save
    /// that has not run yet. An invalid draft is not saved.
    fn flush_pending(&mut self) {
        // A change the engine made last (Home Assistant) is stored before the app ends.
        let u = self.shared.snapshot();
        self.adopt_managed_change(&u);
        // So is the certificate it trusted on first use, or the next start would trust the
        // first one again.
        self.adopt_learned_pin(&u);
        if self.conn_pending || self.edited_at.is_some() {
            self.try_save();
        }
        self.repair_settings_file();
    }

    fn edited(&mut self, ctx: &egui::Context) {
        self.edited_at = Some(Instant::now());
        ctx.request_repaint_after(AUTOSAVE_DELAY + Duration::from_millis(50));
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_theme == Some(self.settings.theme) {
            return;
        }
        let pref = match self.settings.theme {
            Theme::System => egui::ThemePreference::System,
            Theme::Light => egui::ThemePreference::Light,
            Theme::Dark => egui::ThemePreference::Dark,
        };
        ctx.set_theme(pref);
        self.applied_theme = Some(self.settings.theme);
    }

    fn diagnostics(&self, u: &UiState) -> String {
        let s = &self.settings;
        let d = &u.derived;
        let mut out = String::new();
        let _ = writeln!(out, "Teams HA Link {APP_VERSION} ({})", arch_name());
        let _ = writeln!(out, "Windows: {}", windows_version());
        let _ = writeln!(out, "UI language: {:?}", self.lang());
        let _ = writeln!(out, "MQTT status: {:?}", u.mqtt);
        let _ = writeln!(
            out,
            "Broker: {} port {} via {} (MQTT {:?}), self-signed allowed: {}, certificate pinned: {}, CA file set: {}, username set: {}, password set: {}",
            if s.broker_host.is_empty() {
                "(not set)"
            } else {
                "set"
            },
            s.broker_port,
            s.transport.label(),
            s.protocol,
            s.allow_self_signed,
            if s.cert_pin_damaged() {
                "damaged"
            } else if s.cert_pin.is_empty() {
                "false"
            } else {
                "true"
            },
            !s.ca_file.is_empty(),
            !s.username.is_empty(),
            !s.password_protected.is_empty()
        );
        let _ = writeln!(
            out,
            "Discovery prefix: {}\nDevice id: {}",
            s.discovery_prefix, u.device_id
        );
        let _ = writeln!(
            out,
            "Home network: {:?}, {} home MAC(s), {} current gateway(s)",
            u.home,
            s.home_gateway_macs.len(),
            u.gateways.len()
        );
        let _ = writeln!(out, "Teams log folder found: {}", u.teams_log_dir_found);
        let _ = writeln!(
            out,
            "Signals: teams={:?} presence={} meeting={:?} teams_mic_muted={:?} video={:?} mic={:?} camera={:?} system_mic_muted={:?} locked={:?}",
            d.teams_running,
            d.presence.as_str(),
            d.in_meeting,
            d.teams_mic_muted,
            d.video_on,
            d.mic_in_use,
            d.camera_in_use,
            d.system_mic_muted,
            d.session_locked
        );
        let _ = writeln!(
            out,
            "Stats: today {} min / {} meetings, week {} min, total {} min / {} meetings",
            u.summary.minutes_today,
            u.summary.meetings_today,
            u.summary.minutes_week,
            u.summary.minutes_total,
            u.summary.meetings_total
        );
        for (f, r) in &u.limitations {
            let _ = writeln!(out, "Limited: {} ({r:?})", f.name());
        }
        for w in &u.warnings {
            let _ = writeln!(out, "Warning: {w:?}");
        }
        out
    }

    // ---------------------------------------------------------------- tabs

    /// A settings page: the page itself lives in `ui::forms` (#31); this acts on what the
    /// user did there.
    fn settings_page(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let ctx = ui.ctx().clone();
        let section = self.section;
        let mut form = forms::SettingsForm {
            draft: &mut self.draft,
            password_stored: !self.settings.password_protected.is_empty(),
            password: &mut self.password,
            password_edit: &mut self.password_edit,
            port_text: &mut self.port_text,
            mac_input: &mut self.mac_input,
            conn_pending: &mut self.conn_pending,
            autostart: self.autostart,
            autostart_err: self.autostart_err.as_deref(),
            machine_name: &self.machine_name,
            installing: self.installing.is_some(),
            save_blocked: matches!(self.save_state, SaveState::Invalid | SaveState::Error(_)),
        };
        let out = match section {
            Section::Sensors => forms::sensors_page(ui, &mut form, u, lang),
            Section::Notifications => forms::notifications_page(ui, &mut form, lang),
            Section::Connection => forms::connection_page(ui, &mut form, u, lang),
            Section::General => forms::general_page(ui, &mut form, lang),
            Section::Overview | Section::About => return,
        };
        if out.pending {
            self.save_state = SaveState::Pending;
        }
        if out.clear_password {
            self.password = empty_password();
            self.password_edit.clear_requested();
        }
        if let Some(on) = out.autostart {
            self.toggle_autostart(on);
        }
        if out.refresh_network {
            let _ = self.cmd.send(EngineCmd::RefreshNetwork);
        }
        if out.reset_stats {
            self.confirm = Some(Confirm::ResetStats);
        }
        if out.remove_data {
            self.confirm = Some(Confirm::RemoveData);
        }
        if out.commit {
            self.try_save();
        } else if out.changed {
            self.edited(&ctx);
        }
    }

    fn about_page(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let progress = self.install_progress_text(lang);
        let update_status = self.updates.status();
        let update_text = update_status_text(update_status, lang);
        let install_err = self
            .install_err
            .as_ref()
            .map(|e| views::install_error_text(e, lang));
        let view = forms::AboutView {
            logo: self.logo.as_ref(),
            installed: self.is_installed,
            install_err: install_err.as_deref(),
            installing: progress
                .as_ref()
                .map(|(fraction, text)| forms::InstallProgressView {
                    fraction: *fraction,
                    text,
                }),
            copied: self
                .copied_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3)),
            can_check_updates: self.is_installed
                && !matches!(
                    update_status,
                    UpdateStatus::Checking | UpdateStatus::Installing(_)
                ),
            update_status: update_text.as_deref(),
            update_ready: update_status.ready().is_some(),
        };
        match forms::about_page(ui, &view, lang) {
            Some(AboutAction::Manual) => shell::open_link(match lang {
                Lang::En => Link::ManualEn,
                Lang::Nl => Link::ManualNl,
            }),
            Some(AboutAction::Repository) => shell::open_link(Link::Repository),
            Some(AboutAction::OpenLogFolder) => {
                shell::open_folder(&super::paths::logs_dir(&self.data_dir));
            }
            Some(AboutAction::CopyDiagnostics) => {
                ui.ctx().copy_text(self.diagnostics(u));
                self.copied_at = Some(Instant::now());
            }
            Some(AboutAction::Install) => self.install_now(false),
            Some(AboutAction::CheckForUpdates) => self.updates.send(UpdateCmd::CheckNow),
            Some(AboutAction::InstallUpdate) => self.updates.send(UpdateCmd::InstallNow),
            None => {}
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, lang: Lang) {
        let Some(c) = self.confirm else { return };
        let text = match c {
            Confirm::ResetStats => T::ResetStatsConfirm.get(lang),
            Confirm::RemoveData => T::RemoveDataConfirm.get(lang),
            Confirm::ReplaceInstalled | Confirm::RemoveDataLeftovers => self.replace_text.as_str(),
        };
        let (yes, no) = match c {
            Confirm::ReplaceInstalled => (T::Replace.get(lang), T::Cancel.get(lang)),
            Confirm::RemoveDataLeftovers => (T::Remove.get(lang), T::Keep.get(lang)),
            Confirm::ResetStats | Confirm::RemoveData => (T::Yes.get(lang), T::Cancel.get(lang)),
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(yes).clicked() {
                    answer = Some(true);
                }
                if ui.button(no).clicked() {
                    answer = Some(false);
                }
            });
        });
        // Remove app data cannot run while an install is still moving things (review L1).
        let blocked = self.installing.is_some()
            && matches!(c, Confirm::RemoveData | Confirm::RemoveDataLeftovers);
        if blocked && answer.is_some() {
            self.confirm = None;
            return;
        }
        match answer {
            Some(true) => {
                self.confirm = None;
                match c {
                    Confirm::ResetStats => {
                        let _ = self.cmd.send(EngineCmd::ResetStats);
                    }
                    Confirm::RemoveData => {
                        // Older copies in the install folder get their own question (#44).
                        // Removing the app: every copy, whatever its version.
                        let found = install::find_leftovers(&self.exe, None);
                        if found.is_empty() {
                            self.remove_app_data();
                        }
                        self.replace_text = with_list(T::LeftoversOffer.get(lang), &found);
                        self.leftovers = found;
                        self.confirm = Some(Confirm::RemoveDataLeftovers);
                    }
                    Confirm::RemoveDataLeftovers => {
                        let found = std::mem::take(&mut self.leftovers);
                        let _ = install::remove_leftovers(&found, &self.exe, None);
                        self.remove_app_data();
                    }
                    Confirm::ReplaceInstalled => self.install_now(true),
                }
            }
            // Keeping the older copies still removes the app data.
            Some(false) if c == Confirm::RemoveDataLeftovers => self.remove_app_data(),
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Copies this exe to the per-user install folder, moves the shortcut and the Run entry
    /// there and hands over to the installed copy (#38). Returns only on failure.
    fn install_now(&mut self, confirmed: bool) {
        // Replacing a newer or unreadable installed version needs a yes first.
        if !confirmed
            && let Some(copy) = install::installed_copy()
            && let Some(running) = Version::parse(APP_VERSION)
            && confirm_replace(running, copy.version)
        {
            let lang = self.lang();
            self.replace_text = match copy.version {
                Some(v) => T::ReplaceNewer
                    .get(lang)
                    .replacen("{}", &v.to_string(), 1)
                    .replacen("{}", &running.to_string(), 1),
                None => T::ReplaceUnknown
                    .get(lang)
                    .replacen("{}", &running.to_string(), 1),
            };
            self.confirm = Some(Confirm::ReplaceInstalled);
            return;
        }
        if self.installing.is_some() {
            return;
        }
        // Autostart was on (for this or another copy): it then starts the installed copy.
        let autostart_on = self.autostart || autostart::entry_exe().is_some();
        let steps = install_steps(autostart_on);
        self.install_err = None;
        self.installing = Some(Installing {
            rx: spawn_install(self.exe.clone(), autostart_on, self.wake.clone()),
            steps,
            current: InstallStep::Copy,
        });
    }

    /// Takes the install worker's news (#54): the next step, a failure (shown, and the
    /// buttons come back), or done, after which this copy quits for the installed one.
    fn poll_install(&mut self) {
        let Some(job) = self.installing.as_mut() else {
            return;
        };
        let mut done = false;
        loop {
            match job.rx.try_recv() {
                Ok(InstallEvent::Step(step)) => {
                    job.current = step;
                    done = step == InstallStep::Done;
                }
                Ok(InstallEvent::Failed(e)) => {
                    self.install_err = Some(e);
                    self.installing = None;
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if !done {
                        self.install_err = Some(InstallError::Stopped);
                        self.installing = None;
                        return;
                    }
                    break;
                }
            }
        }
        if done {
            self.flush_pending();
            self.quit(true);
        }
    }

    /// The progress of a running install, for the Overview and About pages.
    fn install_progress_text(&self, lang: Lang) -> Option<(f32, String)> {
        let job = self.installing.as_ref()?;
        let (n, total, fraction) = install_progress(&job.steps, job.current);
        let text = if job.current == InstallStep::Done {
            T::InstallDone.get(lang).to_owned()
        } else {
            T::InstallProgress
                .get(lang)
                .replacen("{}", &n.to_string(), 1)
                .replacen("{}", &total.to_string(), 1)
                .replacen("{}", job.current.label().get(lang), 1)
        };
        Some((fraction, text))
    }

    /// Offers on the Overview page (#38): install for this user, delete the download that
    /// installed us, and repair a "Start with Windows" entry that points elsewhere.
    fn install_callouts(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let mut shown = false;
        // Whether the file still exists was checked once at start; a file deleted by hand
        // in the meantime counts as deleted when the button is clicked.
        if let Some(from) = self.installed_from.clone() {
            theme::callout(
                ui,
                Callout::Info,
                &T::DeleteDownloadOffer
                    .get(lang)
                    .replace("{}", &from.display().to_string()),
            );
            if let Some(e) = &self.download_err {
                theme::callout(
                    ui,
                    Callout::Error,
                    &T::DeleteDownloadFailed
                        .get(lang)
                        .replace("{}", &views::delete_error_text(e, lang)),
                );
            }
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, T::DeleteDownload.get(lang)).clicked() {
                    match install::delete_download(&from, &self.exe) {
                        Ok(done) => {
                            if done == DownloadDeletion::Pending {
                                // Windows removes it once the program that has it open
                                // closes it; nothing left for the user to do.
                                tracing::info!(
                                    "the downloaded copy is marked for deletion; it goes once the program that has it open closes it"
                                );
                            }
                            self.installed_from = None;
                            self.download_err = None;
                        }
                        Err(e) => {
                            // Shown, and the offer stays so it can be tried again.
                            tracing::warn!(error = %e, "could not delete the downloaded copy");
                            self.download_err = Some(e);
                        }
                    }
                }
                if theme::secondary_button(ui, T::KeepDownload.get(lang)).clicked() {
                    self.installed_from = None;
                    self.download_err = None;
                }
            });
            shown = true;
        }
        if !self.leftovers.is_empty() {
            theme::callout(
                ui,
                Callout::Info,
                &with_list(T::LeftoversOffer.get(lang), &self.leftovers),
            );
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, T::Remove.get(lang)).clicked() {
                    let found = std::mem::take(&mut self.leftovers);
                    self.leftovers_failed =
                        install::remove_leftovers(&found, &self.exe, Version::parse(APP_VERSION));
                }
                if theme::secondary_button(ui, T::Keep.get(lang)).clicked() {
                    self.leftovers.clear();
                }
            });
            shown = true;
        }
        if !self.leftovers_failed.is_empty() {
            theme::callout(
                ui,
                Callout::Error,
                &with_list(T::LeftoversFailed.get(lang), &self.leftovers_failed),
            );
            shown = true;
        }
        if self.run_repair != RunRepair::None {
            let (key, path) = match &self.run_repair {
                RunRepair::Missing(p) => (T::RunRepairMissing, p.display().to_string()),
                RunRepair::OtherCopy(p) => (T::RunRepairOther, p.display().to_string()),
                RunRepair::None => (T::RunRepairOther, String::new()),
            };
            let text = key.get(lang).replace("{}", &path);
            theme::callout(ui, Callout::Warning, &text);
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, T::RunRepairFix.get(lang)).clicked() {
                    self.toggle_autostart(true);
                    if self.autostart {
                        self.run_repair = RunRepair::None;
                    }
                }
                if theme::secondary_button(ui, T::NotNow.get(lang)).clicked() {
                    self.run_repair = RunRepair::None;
                }
            });
            shown = true;
        }
        if !self.is_installed && self.settings.install_prompt {
            let dir = install::target()
                .and_then(|t| t.parent().map(|d| d.display().to_string()))
                .unwrap_or_default();
            theme::callout(
                ui,
                Callout::Info,
                &T::InstallOffer.get(lang).replace("{}", &dir),
            );
            if let Some((fraction, text)) = self.install_progress_text(lang) {
                forms::install_progress(
                    ui,
                    &forms::InstallProgressView {
                        fraction,
                        text: &text,
                    },
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, T::InstallButton.get(lang)).clicked() {
                        self.install_now(false);
                    }
                    if theme::secondary_button(ui, T::InstallDontAsk.get(lang)).clicked() {
                        self.settings.install_prompt = false;
                        self.draft.install_prompt = false;
                        self.write_settings();
                    }
                });
            }
            shown = true;
        }
        if let Some(e) = &self.install_err {
            theme::callout(
                ui,
                Callout::Error,
                &T::InstallFailed
                    .get(lang)
                    .replace("{}", &views::install_error_text(e, lang)),
            );
            shown = true;
        }
        if shown {
            ui.add_space(UNIT);
        }
    }

    fn remove_app_data(&mut self) -> ! {
        tracing::info!("removing app data at the user's request");
        let _ = autostart::set(&self.exe, false);
        shortcut::remove();
        let removal = install::remove_installed_copy(&self.exe);
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = self.cmd.send(EngineCmd::Shutdown {
            save: false,
            forget: true,
            done: tx,
        });
        // The engine waits for the clears within this limit and says what did not go out.
        let report = rx.recv_timeout(SHUTDOWN_GUI_WAIT).ok();
        self.tray = None;
        // Only our own fixed folder under %LOCALAPPDATA% is removed.
        if self.data_dir.ends_with("TeamsHaLink") {
            let _ = std::fs::remove_dir_all(&self.data_dir);
        }
        // The app quits right after this, and the logs are gone: tell the user directly
        // about a copy that is left behind (review L3).
        let lang = self.lang();
        let left = match removal {
            install::Removal::Done => None,
            install::Removal::LeftBehind(p) => Some(
                T::RemovedLeftBehind
                    .get(lang)
                    .replace("{}", &p.display().to_string()),
            ),
            install::Removal::Failed(p, e) => Some(
                T::RemovedFailed
                    .get(lang)
                    .replacen("{}", &p.display().to_string(), 1)
                    .replacen("{}", &e, 1),
            ),
        };
        let broker = match report {
            Some(r) if r.complete() => None,
            Some(r) => Some(
                T::RemovedNotCleared
                    .get(lang)
                    .replacen("{}", &r.unsent.to_string(), 1)
                    .replacen("{}", &r.planned.to_string(), 1),
            ),
            None => Some(T::RemovedClearUnknown.get(lang).to_owned()),
        };
        let text: Vec<String> = [left, broker].into_iter().flatten().collect();
        if !text.is_empty() {
            super::shell::message_box("Teams HA Link", &text.join("\n\n"));
        }
        super::single::stop_showing();
        std::process::exit(0);
    }
}

/// Windows version from the registry (read-only, HKLM read access is available to users).
fn windows_version() -> String {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;
    let read = |name: &str| {
        let k = super::util::wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let v = super::util::wide(name);
        let mut buf = vec![0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated strings, buffer size given in bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(k.as_ptr()),
                PCWSTR(v.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        (rc.is_ok()).then(|| super::util::from_wide(&buf))
    };
    format!(
        "{} build {}",
        read("DisplayVersion").unwrap_or_default(),
        read("CurrentBuild").unwrap_or_default()
    )
}

/// Calls `CoUninitialize` on drop when COM was initialised on this thread.
struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with the successful CoInitializeEx on this same thread.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// Runs "Install for this user" on its own thread so the window keeps drawing (#54). Each
/// step is reported before it starts and logged with its duration, so a slow step shows in
/// the log. Copying and starting the installed copy must work; the shortcut and autostart
/// are best effort, as before.
fn spawn_install(exe: PathBuf, autostart_on: bool, wake: GuiWake) -> Receiver<InstallEvent> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            // SAFETY: initialises COM for this thread only (the shortcut uses IShellLink),
            // apartment-threaded like the window thread.
            let init = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                )
            };
            if init.is_err() {
                tracing::warn!(error = %init, "COM could not be initialised for the install");
            }
            // Balances a successful CoInitializeEx (S_OK or S_FALSE) when the thread ends,
            // on every path out of this closure (review N1).
            let _com = ComGuard(init.is_ok());
            let send = |ev: InstallEvent| {
                let _ = tx.send(ev);
                wake.wake();
            };
            let all = Instant::now();
            let timed = |step: InstallStep, started: Instant| {
                tracing::info!(
                    step = ?step,
                    ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "install step finished"
                );
            };

            send(InstallEvent::Step(InstallStep::Copy));
            let t = Instant::now();
            let installed = match install::install(&exe) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(error = %e, "install for this user failed");
                    send(InstallEvent::Failed(e));
                    return;
                }
            };
            timed(InstallStep::Copy, t);

            // Start the installed copy first (it waits until we have exited); the shortcut
            // and the Run entry move only once it runs, so a failed start leaves them as
            // they were (review L2).
            send(InstallEvent::Step(InstallStep::Start));
            let t = Instant::now();
            if let Err(e) = install::relaunch(&installed, &exe) {
                tracing::warn!(error = %e, "could not start the installed copy");
                send(InstallEvent::Failed(e));
                return;
            }
            timed(InstallStep::Start, t);

            send(InstallEvent::Step(InstallStep::Shortcut));
            let t = Instant::now();
            if let Err(e) = shortcut::ensure(&installed) {
                tracing::warn!(error = %e, "could not point the Start-menu shortcut to the installed copy");
            }
            timed(InstallStep::Shortcut, t);

            if autostart_on {
                send(InstallEvent::Step(InstallStep::Autostart));
                let t = Instant::now();
                if let Err(e) = autostart::set(&installed, true) {
                    tracing::warn!(error = %e, "could not point autostart to the installed copy");
                }
                timed(InstallStep::Autostart, t);
            }
            tracing::info!(
                ms = u64::try_from(all.elapsed().as_millis()).unwrap_or(u64::MAX),
                "install for this user finished"
            );
            send(InstallEvent::Step(InstallStep::Done));
        });
    if let Err(e) = spawned {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(InstallEvent::Failed(InstallError::StartWorker(
            e.to_string(),
        )));
        return rx;
    }
    rx
}

impl eframe::App for GuiApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.open_request.next_frame();
        if self.first_frame {
            self.first_frame = false;
            if self.start_hidden {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            if self.open_request.is_waiting(Instant::now()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        if self.maximize_on_focus && ctx.input(|i| i.viewport().focused == Some(true)) {
            self.maximize_on_focus = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                GuiMsg::Show | GuiMsg::TrayLeftClick => self.show_window(ctx),
                GuiMsg::Flush(done) => {
                    self.flush_pending();
                    let _ = done.send(());
                }
                // The update watch may have undone the update while this copy was busy
                // (a menu or dialog was open for 2 minutes): then this copy stays, and a
                // launch that asked for the window in the meantime gets it now (#98).
                GuiMsg::QuitForUpdate if super::install::update_undone() => {
                    tracing::info!(
                        "the update was undone while this copy was busy (a menu or dialog was open); staying on this version"
                    );
                    if super::single::resume_showing() {
                        self.show_window(ctx);
                    }
                    self.updates.send(UpdateCmd::InstallUndone);
                }
                GuiMsg::QuitForUpdate => {
                    self.flush_pending();
                    self.quit_with(true, i32::from(EXIT_QUIT_FOR_UPDATE));
                }
                GuiMsg::Menu(id) => {
                    if let Some(a) = self.tray.as_ref().and_then(|t| t.action_for(&id)) {
                        self.handle_action(ctx, a);
                    }
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            // Closing the window hides it to the tray; Quit is in the tray menu.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.shown = false;
            self.open_request = OpenRequest::default();
            self.commit_pending();
        }
        self.poll_install();
        // A fingerprint learned on first use goes into the settings and the draft before an
        // auto-save, so that save cannot apply a draft without it (review L6).
        let u = self.shared.snapshot();
        self.adopt_learned_pin(&u);
        self.adopt_managed_change(&u);
        // Auto-save waits while a connection field is still being edited (#28).
        if !self.conn_pending
            && self
                .edited_at
                .is_some_and(|t| t.elapsed() >= AUTOSAVE_DELAY)
        {
            self.try_save();
        }
        self.apply_theme(ctx);
        let lang = self.lang();
        let wanted = self.settings.mqtt_enabled;
        let auto = self.autostart;
        let installing = self.installing.is_some();
        let ready = self.updates.status().ready().map(|v| v.to_string());
        if let Some(t) = self.tray.as_mut() {
            t.update(&u, lang, wanted, auto, !installing);
            t.set_ready_update(ready.as_deref(), lang);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.open_request.drawing();
        let u = self.shared.snapshot();
        let lang = self.lang();
        let ctx = ui.ctx().clone();
        let p = theme::palette(ui);
        let before = self.section;
        let side = ui.available_width() >= theme::SIDE_MENU_FROM;
        let info = views::MenuInfo {
            mqtt: &u.mqtt,
            host: &self.settings.broker_host,
            problems: views::issues(&u, lang).len(),
        };
        let menu_frame = egui::Frame::new()
            .fill(p.nav)
            .inner_margin(egui::Margin::same(8));
        if side {
            egui::Panel::left("menu-side")
                .resizable(false)
                .exact_size(theme::MENU_WIDTH)
                .frame(menu_frame)
                .show(ui, |ui| {
                    views::menu(ui, &mut self.section, &info, lang, true);
                });
        } else {
            egui::Panel::top("menu-top")
                .resizable(false)
                .frame(menu_frame)
                .show(ui, |ui| {
                    views::menu(ui, &mut self.section, &info, lang, false);
                });
        }
        let shown = forms::save_bar_shown(
            &self.save_state,
            self.saved_at.map(|t| t.elapsed()),
            SAVED_SHOWN,
        );
        let save_state = self.save_state.clone();
        let on_connection = self.section == Section::Connection;
        let mut go = None;
        let mut bar_action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.panel))
            .show(ui, |ui| {
                bar_action = theme::page_area(
                    ui,
                    |ui| match self.section {
                        Section::Overview => {
                            go = views::overview_top(ui, &u, lang);
                            self.install_callouts(ui, lang);
                            views::overview_stats(ui, &u, lang);
                        }
                        Section::About => self.about_page(ui, &u, lang),
                        _ => self.settings_page(ui, &u, lang),
                    },
                    shown.then_some(|ui: &mut egui::Ui| {
                        forms::action_bar(ui, &save_state, on_connection, lang)
                    }),
                )
                .flatten();
            });
        match bar_action {
            Some(forms::BarAction::Save) => self.try_save(),
            Some(forms::BarAction::ToConnection) => go = Some(Section::Connection),
            None => {}
        }
        if let Some(s) = go {
            self.section = s;
        }
        // Edits on Connection are applied when leaving it, never silently dropped (#28).
        if forms::commits_on_leaving(before, self.section) {
            self.commit_pending();
        }
        self.confirm_dialog(&ctx, lang);
    }
}

/// Puts Segoe UI, the Windows font, in front of the bundled fonts, and its semibold (or
/// bold) for titles, when the files are there and pass the check. Read from the Windows
/// Fonts folder at start, never bundled (licence); without them the bundled font stays.
fn load_system_fonts(ctx: &egui::Context) {
    let Some(dir) = super::paths::fonts_dir() else {
        tracing::info!("the Windows Fonts folder is unknown; using the bundled font");
        return;
    };
    let regular = sysfont::load(&dir, &["segoeui.ttf"]);
    let semibold = sysfont::load(&dir, &["seguisb.ttf", "segoeuib.ttf"]);
    theme::set_fonts(ctx, regular, semibold);
}

/// The updater's status as one line on the About page (#2).
fn update_status_text(s: UpdateStatus, lang: Lang) -> Option<String> {
    match s {
        UpdateStatus::Idle | UpdateStatus::NotInstalled => None,
        UpdateStatus::Checking => Some(T::UpdateChecking.get(lang).to_owned()),
        UpdateStatus::UpToDate => Some(T::UpdateUpToDate.get(lang).to_owned()),
        UpdateStatus::Failed => Some(T::UpdateFailed.get(lang).to_owned()),
        UpdateStatus::Waiting(v) | UpdateStatus::Installing(v) => {
            Some(T::UpdateWaiting.get(lang).replace("{}", &v.to_string()))
        }
        UpdateStatus::Asking(v) => Some(T::UpdateAvailable.get(lang).replace("{}", &v.to_string())),
        UpdateStatus::StillWaiting(v) => Some(
            T::UpdateStillWaiting
                .get(lang)
                .replace("{}", &v.to_string()),
        ),
        UpdateStatus::RolledBack(v) => {
            Some(T::UpdateRolledBack.get(lang).replace("{}", &v.to_string()))
        }
        UpdateStatus::NotQuit(v) => Some(T::UpdateNotQuit.get(lang).replace("{}", &v.to_string())),
    }
}
