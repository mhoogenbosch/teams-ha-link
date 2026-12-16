//! The window (egui/eframe): Status, Settings and About. Also drives the tray icon.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use teams_ha_link::core::engine::{EngineCmd, Shared, UiState, Warning, connection_warnings_for};
use teams_ha_link::core::files::atomic_write;
use teams_ha_link::core::i18n::{Lang, T, problem_text};
use teams_ha_link::core::install::{RunRepair, Version, confirm_replace, run_repair};
use teams_ha_link::core::netgate::{MAX_MAC_TEXT, normalize_mac};
use teams_ha_link::core::settings::{
    Field, LanguagePref, MAX_CA_PATH, MAX_DEVICE_ID, MAX_HOST, MAX_PATH, MAX_PREFIX, MAX_USER,
    Protocol, Settings, Theme, Transport, to_hex, valid_host,
};
use teams_ha_link::core::tls;
use teams_ha_link::core::{APP_VERSION, arch_name};
use teams_ha_link::ui::fields::{self, PasswordChange, PasswordEdit};
use teams_ha_link::ui::theme::{self, Callout, Form, Icon, UNIT};
use teams_ha_link::ui::views::{self, Tab};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::MenuId;
use zeroize::Zeroizing;

use super::icons::APP_PNG_256;
use super::shell::{self, Link};
use super::tray::{Tray, TrayAction};
use super::{autostart, dpapi, install, shortcut};

/// Messages from the tray/single-instance threads to the GUI.
#[derive(Debug)]
pub enum GuiMsg {
    Menu(MenuId),
    TrayLeftClick,
    Show,
    /// Log-off or shutdown: save pending settings edits, then answer on the channel.
    Flush(std::sync::mpsc::Sender<()>),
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

enum SaveState {
    Idle,
    /// Connection fields were edited but are not applied yet (#28).
    Pending,
    Saved,
    Invalid,
    Error(String),
}

/// Auto-save delay for fields that do not affect the connection (theme, language, device
/// id, ...). Connection fields (host, port, path, user, password, CA file) are applied only
/// on Enter, when the field loses focus, or with Save, never halfway through typing (#28).
const AUTOSAVE_DELAY: Duration = Duration::from_millis(700);

/// Longest password the field accepts, in characters. Also caps pasted text (#30).
const MAX_PASSWORD_CHARS: usize = 256;

/// Room for the longest password up front (4 bytes per character at most), so typing or
/// pasting never makes the `String` reallocate and leave unzeroed copies of earlier
/// contents behind (the buffer itself is zeroised on drop).
fn empty_password() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(MAX_PASSWORD_CHARS * 4))
}

pub struct GuiApp {
    shared: Arc<Shared>,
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
    tab: Tab,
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
    install_err: Option<String>,
    /// Question text for [`Confirm::ReplaceInstalled`] and [`Confirm::RemoveDataLeftovers`].
    replace_text: String,
    /// Older copies in the install folder, offered for removal after installing (#44).
    leftovers: Vec<PathBuf>,
    /// Older copies the user chose to remove, but could not be removed.
    leftovers_failed: Vec<PathBuf>,
    /// The "Start with Windows" entry points to a missing or another copy (#38).
    run_repair: RunRepair,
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

/// Inline validation message under a field.
fn error_line(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette(ui);
    ui.label(RichText::new(text).small().color(p.error));
}

impl GuiApp {
    pub fn new(cc: &eframe::CreationContext<'_>, init: GuiInit) -> Self {
        let autostart = autostart::is_enabled(&init.exe);
        let entry = autostart::entry_exe();
        let run_repair = run_repair(
            entry.as_deref(),
            &init.exe,
            install::is_installed(&init.exe),
            entry.as_ref().is_some_and(|e| e.is_file()),
        );
        if run_repair != RunRepair::None {
            tracing::warn!("the Start with Windows entry points to a missing or other copy");
        }
        // Only offer to delete a download that installed us while we are the installed copy.
        let installed_from = init
            .installed_from
            .filter(|_| install::is_installed(&init.exe));
        // Just installed: offer to remove older copies placed in the install folder (#44).
        let leftovers = if installed_from.is_some() {
            install::find_leftovers(&init.exe)
        } else {
            Vec::new()
        };
        let lang = Lang::resolve(init.settings.language, init.windows_dutch);
        let tray = Tray::new(lang, autostart, init.settings.mqtt_enabled);
        theme::install(&cc.egui_ctx);
        let logo = eframe::icon_data::from_png_bytes(APP_PNG_256)
            .ok()
            .map(|icon| {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                cc.egui_ctx
                    .load_texture("logo", img, egui::TextureOptions::LINEAR)
            });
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
            tab: Tab::Status,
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
            install_err: None,
            replace_text: String::new(),
            leftovers,
            leftovers_failed: Vec::new(),
            run_repair,
        }
    }

    fn lang(&self) -> Lang {
        Lang::resolve(self.settings.language, self.windows_dutch)
    }

    fn show_window(ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn quit(&mut self, save: bool) -> ! {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = self.cmd.send(EngineCmd::Shutdown { save, done: tx });
        let _ = rx.recv_timeout(Duration::from_secs(3));
        // Remove the tray icon before exiting so no ghost icon stays behind.
        self.tray = None;
        tracing::info!("quit");
        std::process::exit(0);
    }

    fn toggle_autostart(&mut self, on: bool) {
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
            TrayAction::Open => Self::show_window(ctx),
            TrayAction::ToggleConnect => {
                self.settings.mqtt_enabled = !self.settings.mqtt_enabled;
                self.draft.mqtt_enabled = self.settings.mqtt_enabled;
                let _ = self
                    .cmd
                    .send(EngineCmd::SetMqttEnabled(self.settings.mqtt_enabled));
                self.write_settings();
            }
            TrayAction::ToggleAutostart => self.toggle_autostart(!self.autostart),
            TrayAction::Quit => {
                // Save what was typed but not applied yet; an invalid draft is not saved.
                self.flush_pending();
                self.quit(true);
            }
        }
    }

    fn write_settings(&mut self) {
        match self.settings.to_toml() {
            Ok(t) => {
                if let Err(e) = atomic_write(&self.data_dir.join("settings.toml"), t.as_bytes()) {
                    tracing::warn!(error = %e, "settings could not be saved");
                    self.save_state = SaveState::Error(e.to_string());
                }
            }
            Err(e) => self.save_state = SaveState::Error(e.to_string()),
        }
    }

    /// Stores a certificate fingerprint the engine trusted on first use (#15), if it still
    /// belongs to the configured broker and nothing is pinned yet.
    fn adopt_learned_pin(&mut self, u: &UiState) {
        let Some(lp) = &u.learned_pin else {
            return;
        };
        let s = &self.settings;
        if !s.allow_self_signed
            || !s.cert_pin.is_empty()
            || lp.broker_host != s.broker_host
            || lp.broker_port != s.broker_port
            || lp.transport != s.transport
        {
            return;
        }
        tracing::info!("saving the fingerprint of the broker certificate trusted on first use");
        self.settings.cert_pin.clone_from(&lp.fingerprint);
        self.draft.cert_pin.clone_from(&lp.fingerprint);
        self.write_settings();
    }

    /// The trusted fingerprint under "Allow self-signed", and the button to trust a changed
    /// certificate. Returns true when the draft must be applied.
    fn cert_pin_rows(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) -> bool {
        let shown = |hex: &str| {
            tls::parse_fingerprint(hex)
                .map(|f| tls::fingerprint_display(&f))
                .unwrap_or_default()
        };
        if self.draft.cert_pin.is_empty() {
            theme::help(ui, T::CertNotPinnedYet.get(lang));
        } else {
            theme::help(
                ui,
                &format!(
                    "{} {}",
                    T::CertPinned.get(lang),
                    shown(&self.draft.cert_pin)
                ),
            );
        }
        theme::help(ui, T::CertPinHelp.get(lang));
        let changed = u.warnings.iter().find_map(|w| match w {
            Warning::CertChanged(fp) => Some(fp.clone()),
            _ => None,
        });
        if let Some(fp) = changed {
            theme::callout(
                ui,
                Callout::Error,
                &format!(
                    "{}\n{} {}",
                    T::CertChangedWarning.get(lang),
                    T::CertNewFingerprint.get(lang),
                    shown(&fp)
                ),
            );
            if ui.button(T::CertTrustNew.get(lang)).clicked() {
                tracing::info!("the user trusted a changed broker certificate");
                self.draft.cert_pin = fp;
                return true;
            }
        }
        false
    }

    /// Auto-save: validates the draft and, when valid, stores and applies it.
    fn try_save(&mut self) {
        self.edited_at = None;
        self.conn_pending = false;
        let mut draft = self.draft.clone();
        draft.normalize();
        draft.drop_pin_if_broker_changed(&self.settings);
        if !draft.blocking_errors().is_empty() {
            self.save_state = SaveState::Invalid;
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
        self.draft = draft.clone();
        self.settings = draft;
        self.save_state = SaveState::Idle;
        self.write_settings();
        if !matches!(self.save_state, SaveState::Error(_)) {
            self.save_state = SaveState::Saved;
        }
        let _ = self
            .cmd
            .send(EngineCmd::ApplySettings(Box::new(self.settings.clone())));
    }

    /// Bookkeeping for a connection text field: edits only mark it pending; Enter or focus
    /// loss commits. Returns true to commit now.
    fn conn_field(&mut self, r: &egui::Response) -> bool {
        if r.changed() {
            self.conn_pending = true;
            self.save_state = SaveState::Pending;
        }
        fields::commits(r, self.conn_pending)
    }

    /// Applies pending connection edits (window hidden, tab switched, Save clicked).
    fn commit_pending(&mut self) {
        if self.conn_pending {
            self.try_save();
        }
    }

    /// Before the app ends (Quit, log-off): saves pending connection edits and any auto-save
    /// that has not run yet. An invalid draft is not saved.
    fn flush_pending(&mut self) {
        if self.conn_pending || self.edited_at.is_some() {
            self.try_save();
        }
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
            !s.cert_pin.is_empty(),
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

    fn field_errors(&self, ui: &mut egui::Ui, field: Field, lang: Lang) {
        for e in self.draft.validate().iter().filter(|e| e.field == field) {
            error_line(ui, &problem_text(&e.problem, lang));
        }
    }

    /// The Settings tab, as cards. The Save button and the save state live in the bottom
    /// bar (`action_bar`), so they stay visible while the content scrolls.
    #[allow(clippy::too_many_lines)]
    fn settings_tab(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let ctx = ui.ctx().clone();
        let mut changed = false;
        // Connection settings to apply right away (Enter, focus loss, a discrete choice).
        let mut commit = false;
        // One label column for every card, sized to the longest label.
        let labels = [
            T::Host.get(lang),
            T::Transport.get(lang),
            T::Port.get(lang),
            T::WsPath.get(lang),
            T::Protocol.get(lang),
            T::Username.get(lang),
            T::Password.get(lang),
            T::CaFile.get(lang),
            T::DiscoveryPrefix.get(lang),
            T::DeviceId.get(lang),
            T::Theme.get(lang),
            T::Language.get(lang),
        ];

        theme::card(ui, T::BrokerSection.get(lang), |ui| {
            theme::help(ui, T::ConnectionHelp.get(lang));
            ui.add_space(UNIT / 2.0);
            let form = Form::new(ui, &labels);
            let w = form.input_width();

            form.row(ui, T::Host.get(lang), |ui, label| {
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.draft.broker_host)
                            .hint_text("homeassistant.local")
                            .char_limit(MAX_HOST)
                            .desired_width(w),
                    )
                    .labelled_by(label);
                commit |= self.conn_field(&r);
                if self.draft.broker_host.is_empty() {
                    theme::help(ui, T::HostHelp.get(lang));
                } else {
                    self.field_errors(ui, Field::Host, lang);
                }
            });

            form.row(ui, T::Transport.get(lang), |ui, label| {
                let before = self.draft.transport;
                egui::ComboBox::from_id_salt("transport")
                    .width(w)
                    .selected_text(self.draft.transport.label())
                    .show_ui(ui, |ui| {
                        for t in Transport::ALL {
                            commit |= ui
                                .selectable_value(&mut self.draft.transport, t, t.label())
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label);
                if before != self.draft.transport && self.draft.broker_port == before.default_port()
                {
                    self.draft.broker_port = self.draft.transport.default_port();
                }
                theme::help(ui, T::TransportHelp.get(lang));
            });

            form.row(ui, T::Port.get(lang), |ui, label| {
                // A plain text field (left-aligned like the others), digits only.
                let port_id = ui.make_persistent_id("mqtt-port");
                if !ui.memory(|m| m.has_focus(port_id)) {
                    self.port_text = if self.draft.broker_port == 0 {
                        String::new()
                    } else {
                        self.draft.broker_port.to_string()
                    };
                }
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.port_text)
                            .id(port_id)
                            .char_limit(5)
                            .desired_width(w),
                    )
                    .labelled_by(label);
                if r.changed() {
                    self.port_text.retain(|c| c.is_ascii_digit());
                    self.draft.broker_port = self.port_text.parse().unwrap_or(0);
                }
                commit |= self.conn_field(&r);
                self.field_errors(ui, Field::Port, lang);
                theme::help(ui, T::PortHelp.get(lang));
            });

            if self.draft.transport.is_websocket() {
                form.row(ui, T::WsPath.get(lang), |ui, label| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.ws_path)
                                .char_limit(MAX_PATH)
                                .desired_width(w),
                        )
                        .labelled_by(label);
                    commit |= self.conn_field(&r);
                    self.field_errors(ui, Field::WsPath, lang);
                });
            }

            form.row(ui, T::Protocol.get(lang), |ui, label| {
                egui::ComboBox::from_id_salt("protocol")
                    .width(w)
                    .selected_text(match self.draft.protocol {
                        Protocol::V311 => "3.1.1",
                        Protocol::V5 => "5",
                    })
                    .show_ui(ui, |ui| {
                        commit |= ui
                            .selectable_value(&mut self.draft.protocol, Protocol::V5, "5")
                            .changed();
                        commit |= ui
                            .selectable_value(&mut self.draft.protocol, Protocol::V311, "3.1.1")
                            .changed();
                    })
                    .response
                    .labelled_by(label);
                theme::help(ui, T::ProtocolHelp.get(lang));
            });

            form.row(ui, T::Username.get(lang), |ui, label| {
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.draft.username)
                            .char_limit(MAX_USER)
                            .desired_width(w),
                    )
                    .labelled_by(label);
                commit |= self.conn_field(&r);
                self.field_errors(ui, Field::Username, lang);
            });

            form.row(ui, T::Password.get(lang), |ui, label| {
                let stored =
                    !self.settings.password_protected.is_empty() && self.password.is_empty();
                let pw: &mut String = &mut self.password;
                let pw_id = ui.make_persistent_id("mqtt-password");
                let mut edit = egui::TextEdit::singleline(pw)
                    .id(pw_id)
                    // Paste works (#30); egui never copies or cuts out of a password field.
                    .password(true)
                    .char_limit(MAX_PASSWORD_CHARS)
                    .desired_width(w);
                if self.password_edit.clear_pending() {
                    edit = edit.hint_text(T::PasswordClearPending.get(lang));
                } else if stored {
                    edit = edit.hint_text(T::PasswordSavedHint.get(lang));
                }
                let pw_resp = ui.add(edit).labelled_by(label);
                // egui keeps an undo history with copies of the text; never for a password.
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), pw_id) {
                    state.clear_undoer();
                    egui::TextEdit::store_state(ui.ctx(), pw_id, state);
                }
                if pw_resp.changed() {
                    self.password_edit.edited();
                }
                commit |= self.conn_field(&pw_resp);
                if stored
                    && !self.password_edit.clear_pending()
                    && ui.small_button(T::PasswordClear.get(lang)).clicked()
                {
                    self.password = empty_password();
                    self.password_edit.clear_requested();
                    commit = true;
                }
            });

            if self.draft.transport.uses_tls() {
                form.row(ui, "", |ui, _| {
                    commit |= ui
                        .checkbox(
                            &mut self.draft.allow_self_signed,
                            T::AllowSelfSigned.get(lang),
                        )
                        .changed();
                    if self.draft.allow_self_signed {
                        commit |= self.cert_pin_rows(ui, u, lang);
                    }
                });
                form.row(ui, T::CaFile.get(lang), |ui, label| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.ca_file)
                                .hint_text(r"C:\Users\me\ca.pem")
                                .char_limit(MAX_CA_PATH)
                                .desired_width(w),
                        )
                        .labelled_by(label);
                    commit |= self.conn_field(&r);
                    self.field_errors(ui, Field::CaFile, lang);
                    theme::help(ui, T::CaFileHelp.get(lang));
                });
            }

            // Only for a host that is complete and valid: no warnings about a half-typed value.
            if valid_host(self.draft.broker_host.trim()) {
                let resolved_private =
                    u.private_broker.as_deref() == Some(self.draft.broker_host.trim());
                // TLS problems, rapid drops and certificate changes are shown on the Status tab.
                let warnings = connection_warnings_for(&self.draft, resolved_private);
                for (kind, text) in views::warning_callouts(&warnings, lang) {
                    theme::callout(ui, kind, &text);
                }
            }
        });

        theme::card(ui, T::HaSection.get(lang), |ui| {
            let form = Form::new(ui, &labels);
            let w = form.input_width();
            form.row(ui, T::DiscoveryPrefix.get(lang), |ui, label| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut self.draft.discovery_prefix)
                            .char_limit(MAX_PREFIX)
                            .desired_width(w),
                    )
                    .labelled_by(label)
                    .changed();
                self.field_errors(ui, Field::DiscoveryPrefix, lang);
                theme::help(ui, T::PrefixHelp.get(lang));
            });
            form.row(ui, T::DeviceId.get(lang), |ui, label| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut self.draft.device_id)
                            .hint_text(teams_ha_link::core::settings::sanitize_device_id(
                                &self.machine_name,
                            ))
                            .char_limit(MAX_DEVICE_ID)
                            .desired_width(w),
                    )
                    .labelled_by(label)
                    .changed();
                self.field_errors(ui, Field::DeviceId, lang);
                theme::help(ui, T::DeviceIdHelp.get(lang));
            });
        });

        theme::card(ui, T::HomeSection.get(lang), |ui| {
            theme::help(ui, T::HomeHelp.get(lang));
            let mut remove = None;
            for (i, m) in self.draft.home_gateway_macs.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(m);
                    if ui.small_button(T::Remove.get(lang)).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                self.draft.home_gateway_macs.remove(i);
                changed = true;
            }
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.mac_input)
                        .hint_text("aa:bb:cc:dd:ee:ff")
                        .char_limit(MAX_MAC_TEXT)
                        .desired_width((UNIT * 22.0).min(ui.available_width())),
                );
                if theme::secondary_button(ui, T::AddMac.get(lang)).clicked()
                    && let Some(m) = normalize_mac(&self.mac_input)
                {
                    if !self.draft.home_gateway_macs.contains(&m) {
                        self.draft.home_gateway_macs.push(m);
                        changed = true;
                    }
                    self.mac_input.clear();
                }
                if theme::secondary_button(ui, T::UseCurrentNetwork.get(lang)).clicked() {
                    let _ = self.cmd.send(EngineCmd::RefreshNetwork);
                    for g in &u.gateways {
                        if !self.draft.home_gateway_macs.contains(g) {
                            self.draft.home_gateway_macs.push(g.clone());
                            changed = true;
                        }
                    }
                }
            });
            if !self.mac_input.is_empty() && normalize_mac(&self.mac_input).is_none() {
                error_line(ui, &format!("{} {}", T::ProbMac.get(lang), self.mac_input));
            }
            self.field_errors(ui, Field::GatewayMacs, lang);
        });

        theme::card(ui, T::GeneralSection.get(lang), |ui| {
            let form = Form::new(ui, &labels);
            let w = form.input_width();
            form.row(ui, "", |ui, _| {
                let mut auto = self.autostart;
                if ui
                    .checkbox(&mut auto, T::StartWithWindows.get(lang))
                    .changed()
                {
                    self.toggle_autostart(auto);
                }
                if let Some(e) = &self.autostart_err {
                    error_line(ui, e);
                }
            });
            let theme_label = |t: Theme| match t {
                Theme::System => T::ThemeSystem.get(lang),
                Theme::Light => T::ThemeLight.get(lang),
                Theme::Dark => T::ThemeDark.get(lang),
            };
            form.row(ui, T::Theme.get(lang), |ui, label| {
                egui::ComboBox::from_id_salt("theme")
                    .width(w)
                    .selected_text(theme_label(self.draft.theme))
                    .show_ui(ui, |ui| {
                        for t in [Theme::System, Theme::Light, Theme::Dark] {
                            changed |= ui
                                .selectable_value(&mut self.draft.theme, t, theme_label(t))
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label);
            });
            let lang_label = |p: LanguagePref| match p {
                LanguagePref::System => T::LangSystem.get(lang),
                LanguagePref::English => "English",
                LanguagePref::Dutch => "Nederlands",
            };
            form.row(ui, T::Language.get(lang), |ui, label| {
                egui::ComboBox::from_id_salt("language")
                    .width(w)
                    .selected_text(lang_label(self.draft.language))
                    .show_ui(ui, |ui| {
                        for p in [
                            LanguagePref::System,
                            LanguagePref::English,
                            LanguagePref::Dutch,
                        ] {
                            changed |= ui
                                .selectable_value(&mut self.draft.language, p, lang_label(p))
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label);
            });
        });

        theme::card(ui, T::DataSection.get(lang), |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::secondary_button(ui, T::ResetStats.get(lang)).clicked() {
                    self.confirm = Some(Confirm::ResetStats);
                }
                let p = theme::palette(ui);
                if theme::secondary_button_colored(ui, T::RemoveData.get(lang), p.error).clicked() {
                    self.confirm = Some(Confirm::RemoveData);
                }
            });
        });

        if commit {
            self.try_save();
        } else if changed {
            self.edited(&ctx);
        }
    }

    /// Bottom bar of the Settings tab: save state on the left, the primary Save on the right.
    fn action_bar(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let p = theme::palette(ui);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, T::Save.get(lang)).clicked() {
                    self.try_save();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let (icon, text, color) = match &self.save_state {
                        SaveState::Idle => (None, String::new(), p.weak),
                        SaveState::Pending => (
                            Some(Icon::Info),
                            T::PendingApply.get(lang).to_owned(),
                            p.warn,
                        ),
                        SaveState::Saved => (Some(Icon::Ok), T::Saved.get(lang).to_owned(), p.ok),
                        SaveState::Invalid => {
                            (Some(Icon::Error), T::NotSaved.get(lang).to_owned(), p.error)
                        }
                        SaveState::Error(e) => (Some(Icon::Error), e.clone(), p.error),
                    };
                    if let Some(i) = icon {
                        theme::icon(ui, i, color);
                    }
                    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
                });
            });
        });
    }

    fn about_tab(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let p = theme::palette(ui);
        theme::card(ui, "Teams HA Link", |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = &self.logo {
                    ui.add(
                        egui::Image::new((tex.id(), egui::vec2(UNIT * 10.0, UNIT * 10.0)))
                            .alt_text("Teams HA Link"),
                    );
                }
                ui.vertical(|ui| {
                    egui::Grid::new("about")
                        .num_columns(2)
                        .spacing([UNIT * 2.0, UNIT / 2.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new(T::Version.get(lang)).color(p.weak));
                            ui.label(APP_VERSION);
                            ui.end_row();
                            ui.label(RichText::new(T::Architecture.get(lang)).color(p.weak));
                            ui.label(arch_name());
                            ui.end_row();
                            ui.label(RichText::new(T::Licence.get(lang)).color(p.weak));
                            ui.label("MIT © 2026 Martijn Hoogenbosch");
                            ui.end_row();
                        });
                    ui.add_space(UNIT / 2.0);
                    theme::callout(ui, Callout::Info, T::NoAdmin.get(lang));
                });
            });
            ui.add_space(UNIT);
            ui.horizontal_wrapped(|ui| {
                if theme::secondary_button(ui, T::Manual.get(lang)).clicked() {
                    shell::open_link(match lang {
                        Lang::En => Link::ManualEn,
                        Lang::Nl => Link::ManualNl,
                    });
                }
                if theme::secondary_button(ui, T::Repository.get(lang)).clicked() {
                    shell::open_link(Link::Repository);
                }
                if theme::secondary_button(ui, T::OpenLogFolder.get(lang)).clicked() {
                    shell::open_folder(&super::paths::logs_dir(&self.data_dir));
                }
                if theme::secondary_button(ui, T::CopyDiagnostics.get(lang)).clicked() {
                    ui.ctx().copy_text(self.diagnostics(u));
                    self.copied_at = Some(Instant::now());
                }
                if !install::is_installed(&self.exe)
                    && theme::secondary_button(ui, T::InstallButton.get(lang)).clicked()
                {
                    self.install_now(false);
                }
            });
            if let Some(e) = &self.install_err {
                theme::callout(
                    ui,
                    Callout::Error,
                    &T::InstallFailed.get(lang).replace("{}", e),
                );
            }
            if self
                .copied_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
            {
                ui.horizontal(|ui| {
                    theme::icon(ui, Icon::Ok, p.ok);
                    ui.label(RichText::new(T::Copied.get(lang)).color(p.ok));
                });
            }
        });
        theme::help(ui, T::Disclaimer.get(lang));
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
        match answer {
            Some(true) => {
                self.confirm = None;
                match c {
                    Confirm::ResetStats => {
                        let _ = self.cmd.send(EngineCmd::ResetStats);
                    }
                    Confirm::RemoveData => {
                        // Older copies in the install folder get their own question (#44).
                        let found = install::find_leftovers(&self.exe);
                        if found.is_empty() {
                            self.remove_app_data();
                        }
                        self.replace_text = with_list(T::LeftoversOffer.get(lang), &found);
                        self.leftovers = found;
                        self.confirm = Some(Confirm::RemoveDataLeftovers);
                    }
                    Confirm::RemoveDataLeftovers => {
                        let found = std::mem::take(&mut self.leftovers);
                        let _ = install::remove_leftovers(&found, &self.exe);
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
        let installed = match install::install(&self.exe) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "install for this user failed");
                self.install_err = Some(e);
                return;
            }
        };
        if let Err(e) = shortcut::ensure(&installed) {
            tracing::warn!(error = %e, "could not point the Start-menu shortcut to the installed copy");
        }
        // Autostart was on (for this or another copy): it now starts the installed copy.
        if (self.autostart || autostart::entry_exe().is_some())
            && let Err(e) = autostart::set(&installed, true)
        {
            tracing::warn!(error = %e, "could not point autostart to the installed copy");
        }
        if let Err(e) = install::relaunch(&installed, &self.exe) {
            tracing::warn!(error = %e, "could not start the installed copy");
            self.install_err = Some(e);
            return;
        }
        self.flush_pending();
        self.quit(true);
    }

    /// Offers on the Status tab (#38): install for this user, delete the download that
    /// installed us, and repair a "Start with Windows" entry that points elsewhere.
    fn install_callouts(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let mut shown = false;
        if let Some(from) = self.installed_from.clone() {
            if from.is_file() {
                theme::callout(
                    ui,
                    Callout::Info,
                    &T::DeleteDownloadOffer
                        .get(lang)
                        .replace("{}", &from.display().to_string()),
                );
                ui.horizontal_wrapped(|ui| {
                    if theme::primary_button(ui, T::DeleteDownload.get(lang)).clicked() {
                        match install::delete_download(&from, &self.exe) {
                            Ok(()) => self.installed_from = None,
                            Err(e) => {
                                tracing::warn!(error = %e, "could not delete the downloaded copy");
                                self.install_err = Some(e);
                                self.installed_from = None;
                            }
                        }
                    }
                    if theme::secondary_button(ui, T::KeepDownload.get(lang)).clicked() {
                        self.installed_from = None;
                    }
                });
                shown = true;
            } else {
                self.installed_from = None;
            }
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
                    self.leftovers_failed = install::remove_leftovers(&found, &self.exe);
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
        if !install::is_installed(&self.exe) && self.settings.install_prompt {
            let dir = install::target()
                .and_then(|t| t.parent().map(|d| d.display().to_string()))
                .unwrap_or_default();
            theme::callout(
                ui,
                Callout::Info,
                &T::InstallOffer.get(lang).replace("{}", &dir),
            );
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
            shown = true;
        }
        if let Some(e) = &self.install_err {
            theme::callout(
                ui,
                Callout::Error,
                &T::InstallFailed.get(lang).replace("{}", e),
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
        install::remove_installed_copy(&self.exe);
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = self.cmd.send(EngineCmd::Shutdown {
            save: false,
            done: tx,
        });
        let _ = rx.recv_timeout(Duration::from_secs(3));
        self.tray = None;
        // Only our own fixed folder under %LOCALAPPDATA% is removed.
        if self.data_dir.ends_with("TeamsHaLink") {
            let _ = std::fs::remove_dir_all(&self.data_dir);
        }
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

impl eframe::App for GuiApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.first_frame {
            self.first_frame = false;
            if self.start_hidden {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                GuiMsg::Show | GuiMsg::TrayLeftClick => Self::show_window(ctx),
                GuiMsg::Flush(done) => {
                    self.flush_pending();
                    let _ = done.send(());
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
            self.commit_pending();
        }
        // Auto-save waits while a connection field is still being edited (#28).
        if !self.conn_pending
            && self
                .edited_at
                .is_some_and(|t| t.elapsed() >= AUTOSAVE_DELAY)
        {
            self.try_save();
        }
        self.apply_theme(ctx);
        let u = self.shared.snapshot();
        self.adopt_learned_pin(&u);
        let lang = self.lang();
        let wanted = self.settings.mqtt_enabled;
        let auto = self.autostart;
        if let Some(t) = self.tray.as_mut() {
            t.update(&u, lang, wanted, auto);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let u = self.shared.snapshot();
        let lang = self.lang();
        let ctx = ui.ctx().clone();
        let p = theme::palette(ui);
        let before = self.tab;
        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .inner_margin(egui::Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| {
                views::header(ui, self.logo.as_ref(), &mut self.tab, &u.mqtt, lang);
            });
        if before == Tab::Settings && self.tab != Tab::Settings {
            self.commit_pending();
        }
        if self.tab == Tab::Settings {
            egui::Panel::bottom("actions")
                .frame(
                    egui::Frame::new()
                        .fill(p.card)
                        .inner_margin(egui::Margin::symmetric(16, 10)),
                )
                .show(ui, |ui| self.action_bar(ui, lang));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // Never wider than the window (set_max_width can also widen).
                        ui.set_max_width(theme::content_width(ui));
                        match self.tab {
                            Tab::Status => {
                                self.install_callouts(ui, lang);
                                views::status_view(ui, &u, lang);
                            }
                            Tab::Settings => self.settings_tab(ui, &u, lang),
                            Tab::About => self.about_tab(ui, &u, lang),
                        }
                    });
            });
        self.confirm_dialog(&ctx, lang);
    }
}
