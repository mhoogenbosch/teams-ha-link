//! The window (egui/eframe): Status, Settings and About. Also drives the tray icon.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use teams_ha_link::core::engine::{
    EngineCmd, HomeState, LimitReason, MqttStatus, Shared, UiState, Warning, connection_warnings,
};
use teams_ha_link::core::files::atomic_write;
use teams_ha_link::core::i18n::{Lang, T, presence_text, problem_text};
use teams_ha_link::core::netgate::normalize_mac;
use teams_ha_link::core::settings::{
    Field, LanguagePref, Protocol, Settings, Theme, Transport, to_hex, valid_host,
};
use teams_ha_link::core::signals::Tri;
use teams_ha_link::core::{APP_VERSION, arch_name};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::MenuId;
use zeroize::Zeroizing;

use super::icons::APP_PNG_256;
use super::shell::{self, Link};
use super::tray::{Tray, TrayAction};
use super::{autostart, dpapi, shortcut};

/// Messages from the tray/single-instance threads to the GUI.
#[derive(Debug)]
pub enum GuiMsg {
    Menu(MenuId),
    TrayLeftClick,
    Show,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Status,
    Settings,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    ResetStats,
    RemoveData,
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

/// Room for a long password up front, so typing never makes the `String` reallocate and
/// leave unzeroed copies of earlier contents behind (the buffer itself is zeroised on drop).
fn empty_password() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(256))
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
    password_dirty: bool,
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
    logo: Option<egui::TextureHandle>,
    copied_at: Option<Instant>,
    applied_theme: Option<Theme>,
    start_hidden: bool,
    first_frame: bool,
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
}

fn tri_color(t: Tri, on: Color32, off: Color32) -> Color32 {
    match t {
        Tri::On => on,
        Tri::Off => off,
        Tri::Unknown => Color32::GRAY,
    }
}

const RED: Color32 = Color32::from_rgb(0xE5, 0x38, 0x3B);
const ORANGE: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
const GREEN: Color32 = Color32::from_rgb(0x2E, 0xA0, 0x43);
const NEUTRAL: Color32 = Color32::from_rgb(0x6B, 0x7A, 0x8A);

fn pill(ui: &mut egui::Ui, label: &str, value: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .stroke(egui::Stroke::new(1.0, color))
        .corner_radius(12.0)
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).strong());
                ui.label(value);
            });
        });
}

fn error_line(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(RED).small());
}

impl GuiApp {
    pub fn new(cc: &eframe::CreationContext<'_>, init: GuiInit) -> Self {
        let autostart = autostart::is_enabled(&init.exe);
        let lang = Lang::resolve(init.settings.language, init.windows_dutch);
        let tray = Tray::new(lang, autostart, init.settings.mqtt_enabled);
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
            draft: init.settings.clone(),
            settings: init.settings,
            password: empty_password(),
            password_dirty: false,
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
            TrayAction::Quit => self.quit(true),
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

    /// Auto-save: validates the draft and, when valid, stores and applies it.
    fn try_save(&mut self) {
        self.edited_at = None;
        self.conn_pending = false;
        let mut draft = self.draft.clone();
        draft.normalize();
        if !draft.blocking_errors().is_empty() {
            self.save_state = SaveState::Invalid;
            return;
        }
        if self.password_dirty {
            if self.password.is_empty() {
                draft.password_protected.clear();
            } else {
                match dpapi::protect(self.password.as_bytes()) {
                    Ok(blob) => draft.password_protected = to_hex(&blob),
                    Err(e) => {
                        tracing::error!(error = %e, "password could not be encrypted");
                        self.save_state = SaveState::Error(e.to_string());
                        return;
                    }
                }
            }
            self.password = empty_password();
            self.password_dirty = false;
        }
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
    /// loss (or the end of a drag, for the port) commits. Returns true to commit now.
    fn conn_field(&mut self, r: &egui::Response) -> bool {
        if r.changed() {
            self.conn_pending = true;
            self.save_state = SaveState::Pending;
        }
        self.conn_pending && (r.lost_focus() || r.drag_stopped())
    }

    /// Applies pending connection edits (window hidden, tab switched, Save clicked).
    fn commit_pending(&mut self) {
        if self.conn_pending {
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
            "Broker: {} port {} via {} (MQTT {:?}), self-signed allowed: {}, CA file set: {}, username set: {}, password set: {}",
            if s.broker_host.is_empty() {
                "(not set)"
            } else {
                "set"
            },
            s.broker_port,
            s.transport.label(),
            s.protocol,
            s.allow_self_signed,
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

    fn status_tab(ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let d = &u.derived;
        let onoff = |t: Tri, on: T, off: T| match t {
            Tri::On => on.get(lang),
            Tri::Off => off.get(lang),
            Tri::Unknown => T::Unknown.get(lang),
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            pill(
                ui,
                T::Teams.get(lang),
                onoff(d.teams_running, T::Running, T::NotRunning),
                tri_color(d.teams_running, GREEN, NEUTRAL),
            );
            pill(
                ui,
                T::Presence.get(lang),
                presence_text(d.presence, lang),
                NEUTRAL,
            );
            pill(
                ui,
                T::Meeting.get(lang),
                onoff(d.in_meeting, T::InMeeting, T::NotInMeeting),
                tri_color(d.in_meeting, RED, NEUTRAL),
            );
            pill(
                ui,
                T::TeamsMic.get(lang),
                onoff(d.teams_mic_muted, T::Muted, T::Unmuted),
                tri_color(d.teams_mic_muted, ORANGE, GREEN),
            );
            pill(
                ui,
                T::Video.get(lang),
                onoff(d.video_on, T::On, T::Off),
                tri_color(d.video_on, RED, NEUTRAL),
            );
            pill(
                ui,
                T::Mic.get(lang),
                onoff(d.mic_in_use, T::InUse, T::NotInUse),
                tri_color(d.mic_in_use, ORANGE, NEUTRAL),
            );
            pill(
                ui,
                T::Camera.get(lang),
                onoff(d.camera_in_use, T::InUse, T::NotInUse),
                tri_color(d.camera_in_use, ORANGE, NEUTRAL),
            );
            pill(
                ui,
                T::SystemMic.get(lang),
                onoff(d.system_mic_muted, T::Muted, T::Unmuted),
                tri_color(d.system_mic_muted, ORANGE, GREEN),
            );
            pill(
                ui,
                T::Locked.get(lang),
                onoff(d.session_locked, T::LockedState, T::UnlockedState),
                tri_color(d.session_locked, NEUTRAL, GREEN),
            );
            let (mqtt_text, mqtt_color) = mqtt_text(&u.mqtt, lang);
            pill(ui, T::Mqtt.get(lang), &mqtt_text, mqtt_color);
            let (home_text, home_color) = match u.home {
                HomeState::AnyNetwork => (T::AnyNetwork.get(lang), NEUTRAL),
                HomeState::Home => (T::AtHome.get(lang), GREEN),
                HomeState::Away => (T::Away.get(lang), ORANGE),
                HomeState::Unknown => (T::Unknown.get(lang), Color32::GRAY),
            };
            pill(ui, T::HomeNetwork.get(lang), home_text, home_color);
        });
        ui.add_space(12.0);
        ui.heading(T::Totals.get(lang));
        let s = &u.summary;
        let min = T::MinutesShort.get(lang);
        let mt = T::MeetingsWord.get(lang);
        egui::Grid::new("totals")
            .num_columns(3)
            .spacing([24.0, 4.0])
            .show(ui, |ui| {
                ui.label(T::Today.get(lang));
                ui.label(format!("{} {min}", s.minutes_today));
                ui.label(format!("{} {mt}", s.meetings_today));
                ui.end_row();
                ui.label(T::Yesterday.get(lang));
                ui.label(format!("{} {min}", s.minutes_yesterday));
                ui.label("");
                ui.end_row();
                ui.label(T::ThisWeek.get(lang));
                ui.label(format!("{} {min}", s.minutes_week));
                ui.label(format!("{} {mt}", s.meetings_week));
                ui.end_row();
                ui.label(T::LastWeek.get(lang));
                ui.label(format!("{} {min}", s.minutes_last_week));
                ui.label(format!("{} {mt}", s.meetings_last_week));
                ui.end_row();
                ui.label(T::Total.get(lang));
                ui.label(format!("{} {min}", s.minutes_total));
                ui.label(format!("{} {mt}", s.meetings_total));
                ui.end_row();
            });
        for w in &u.warnings {
            ui.add_space(8.0);
            let text = match w {
                Warning::SelfSigned => T::SelfSignedWarning.get(lang).to_owned(),
                Warning::PlaintextPublic => T::PlaintextWarning.get(lang).to_owned(),
                Warning::RapidDisconnects => T::RapidDisconnectsWarning.get(lang).to_owned(),
                Warning::PlaintextCredentials => {
                    T::PlaintextCredentialsWarning.get(lang).to_owned()
                }
                Warning::PlaintextAnyNetwork => T::PlaintextAnyNetworkWarning.get(lang).to_owned(),
                Warning::TlsSetup(e) => format!("TLS: {e}"),
            };
            ui.label(RichText::new(text).color(ORANGE));
        }
        if !u.limitations.is_empty() {
            ui.add_space(12.0);
            ui.heading(T::Limitations.get(lang));
            for (f, r) in &u.limitations {
                let reason = match r {
                    LimitReason::AccessDenied => match lang {
                        Lang::En => "access denied by Windows or a company policy".to_owned(),
                        Lang::Nl => "geen toegang (Windows of bedrijfsbeleid)".to_owned(),
                    },
                    LimitReason::Unavailable(e) => e.clone(),
                };
                ui.label(format!("• {}: {reason}", f.name()));
            }
        }
    }

    fn field_errors(&self, ui: &mut egui::Ui, field: Field, lang: Lang) {
        for e in self.draft.validate().iter().filter(|e| e.field == field) {
            error_line(ui, &problem_text(&e.problem, lang));
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        let ctx = ui.ctx().clone();
        let mut changed = false;
        // Connection settings to apply right away (Enter, focus loss, a discrete choice).
        let mut commit = false;

        ui.heading(T::BrokerSection.get(lang));
        egui::Grid::new("broker")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                let l = ui.label(T::Host.get(lang));
                ui.vertical(|ui| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.broker_host)
                                .hint_text("homeassistant.local")
                                .desired_width(260.0),
                        )
                        .labelled_by(l.id);
                    commit |= self.conn_field(&r);
                    if !self.draft.broker_host.is_empty() {
                        self.field_errors(ui, Field::Host, lang);
                    }
                });
                ui.end_row();

                let l = ui.label(T::Transport.get(lang));
                let before = self.draft.transport;
                egui::ComboBox::from_id_salt("transport")
                    .selected_text(self.draft.transport.label())
                    .show_ui(ui, |ui| {
                        for t in Transport::ALL {
                            commit |= ui
                                .selectable_value(&mut self.draft.transport, t, t.label())
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(l.id);
                if before != self.draft.transport && self.draft.broker_port == before.default_port()
                {
                    self.draft.broker_port = self.draft.transport.default_port();
                }
                ui.end_row();

                let l = ui.label(T::Port.get(lang));
                ui.vertical(|ui| {
                    let r = ui
                        .add(egui::DragValue::new(&mut self.draft.broker_port).range(1..=65535))
                        .labelled_by(l.id);
                    commit |= self.conn_field(&r);
                    self.field_errors(ui, Field::Port, lang);
                });
                ui.end_row();

                if self.draft.transport.is_websocket() {
                    let l = ui.label(T::WsPath.get(lang));
                    ui.vertical(|ui| {
                        let r = ui
                            .add(
                                egui::TextEdit::singleline(&mut self.draft.ws_path)
                                    .desired_width(160.0),
                            )
                            .labelled_by(l.id);
                        commit |= self.conn_field(&r);
                        self.field_errors(ui, Field::WsPath, lang);
                    });
                    ui.end_row();
                }

                let l = ui.label(T::Protocol.get(lang));
                egui::ComboBox::from_id_salt("protocol")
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
                    .labelled_by(l.id);
                ui.end_row();

                let l = ui.label(T::Username.get(lang));
                ui.vertical(|ui| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.username)
                                .desired_width(200.0),
                        )
                        .labelled_by(l.id);
                    commit |= self.conn_field(&r);
                    self.field_errors(ui, Field::Username, lang);
                });
                ui.end_row();

                let l = ui.label(T::Password.get(lang));
                ui.vertical(|ui| {
                    let pw: &mut String = &mut self.password;
                    let pw_id = ui.make_persistent_id("mqtt-password");
                    let pw_resp = ui
                        .add(
                            egui::TextEdit::singleline(pw)
                                .id(pw_id)
                                .password(true)
                                .desired_width(200.0),
                        )
                        .labelled_by(l.id);
                    let pw_changed = pw_resp.changed();
                    // egui keeps an undo history with copies of the text; never for a password.
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), pw_id) {
                        state.clear_undoer();
                        egui::TextEdit::store_state(ui.ctx(), pw_id, state);
                    }
                    if pw_changed {
                        self.password_dirty = true;
                    }
                    commit |= self.conn_field(&pw_resp);
                    if !self.settings.password_protected.is_empty() && !self.password_dirty {
                        ui.label(RichText::new(T::PasswordStored.get(lang)).small());
                        if ui.button(T::PasswordClear.get(lang)).clicked() {
                            self.password = empty_password();
                            self.password_dirty = true;
                            commit = true;
                        }
                    }
                });
                ui.end_row();

                if self.draft.transport.uses_tls() {
                    ui.label("");
                    ui.vertical(|ui| {
                        commit |= ui
                            .checkbox(
                                &mut self.draft.allow_self_signed,
                                T::AllowSelfSigned.get(lang),
                            )
                            .changed();
                        if self.draft.allow_self_signed {
                            ui.label(RichText::new(T::SelfSignedWarning.get(lang)).color(ORANGE));
                        }
                    });
                    ui.end_row();

                    let l = ui.label(T::CaFile.get(lang));
                    ui.vertical(|ui| {
                        let r = ui
                            .add(
                                egui::TextEdit::singleline(&mut self.draft.ca_file)
                                    .hint_text(r"C:\Users\me\ca.pem")
                                    .desired_width(300.0),
                            )
                            .labelled_by(l.id);
                        commit |= self.conn_field(&r);
                        self.field_errors(ui, Field::CaFile, lang);
                    });
                    ui.end_row();
                }
            });
        // Only for a host that is complete and valid: no warnings about a half-typed value.
        if valid_host(self.draft.broker_host.trim()) {
            for w in connection_warnings(&self.draft) {
                let text = match w {
                    Warning::PlaintextPublic => T::PlaintextWarning,
                    Warning::PlaintextCredentials => T::PlaintextCredentialsWarning,
                    Warning::PlaintextAnyNetwork => T::PlaintextAnyNetworkWarning,
                    // Shown next to its checkbox / on the Status tab.
                    Warning::SelfSigned | Warning::TlsSetup(_) | Warning::RapidDisconnects => {
                        continue;
                    }
                };
                ui.label(RichText::new(text.get(lang)).color(ORANGE));
            }
        }

        ui.add_space(10.0);
        ui.heading(T::HaSection.get(lang));
        egui::Grid::new("ha")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                let l = ui.label(T::DiscoveryPrefix.get(lang));
                ui.vertical(|ui| {
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.discovery_prefix)
                                .desired_width(200.0),
                        )
                        .labelled_by(l.id)
                        .changed();
                    self.field_errors(ui, Field::DiscoveryPrefix, lang);
                });
                ui.end_row();
                let l = ui.label(T::DeviceId.get(lang));
                ui.vertical(|ui| {
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.draft.device_id)
                                .hint_text(teams_ha_link::core::settings::sanitize_device_id(
                                    &self.machine_name,
                                ))
                                .desired_width(200.0),
                        )
                        .labelled_by(l.id)
                        .changed();
                    self.field_errors(ui, Field::DeviceId, lang);
                });
                ui.end_row();
            });

        ui.add_space(10.0);
        ui.heading(T::HomeSection.get(lang));
        ui.label(RichText::new(T::HomeHelp.get(lang)).small());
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
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.mac_input)
                    .hint_text("aa:bb:cc:dd:ee:ff")
                    .desired_width(160.0),
            );
            if ui.button(T::AddMac.get(lang)).clicked()
                && let Some(m) = normalize_mac(&self.mac_input)
            {
                if !self.draft.home_gateway_macs.contains(&m) {
                    self.draft.home_gateway_macs.push(m);
                    changed = true;
                }
                self.mac_input.clear();
            }
            if ui.button(T::UseCurrentNetwork.get(lang)).clicked() {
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

        ui.add_space(10.0);
        ui.heading(T::GeneralSection.get(lang));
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
        egui::Grid::new("general")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                let l = ui.label(T::Theme.get(lang));
                let theme_label = |t: Theme| match t {
                    Theme::System => T::ThemeSystem.get(lang),
                    Theme::Light => T::ThemeLight.get(lang),
                    Theme::Dark => T::ThemeDark.get(lang),
                };
                egui::ComboBox::from_id_salt("theme")
                    .selected_text(theme_label(self.draft.theme))
                    .show_ui(ui, |ui| {
                        for t in [Theme::System, Theme::Light, Theme::Dark] {
                            changed |= ui
                                .selectable_value(&mut self.draft.theme, t, theme_label(t))
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(l.id);
                ui.end_row();
                let l = ui.label(T::Language.get(lang));
                let lang_label = |p: LanguagePref| match p {
                    LanguagePref::System => T::LangSystem.get(lang),
                    LanguagePref::English => "English",
                    LanguagePref::Dutch => "Nederlands",
                };
                egui::ComboBox::from_id_salt("language")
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
                    .labelled_by(l.id);
                ui.end_row();
            });

        ui.add_space(10.0);
        ui.heading(T::DataSection.get(lang));
        ui.horizontal(|ui| {
            if ui.button(T::ResetStats.get(lang)).clicked() {
                self.confirm = Some(Confirm::ResetStats);
            }
            if ui.button(T::RemoveData.get(lang)).clicked() {
                self.confirm = Some(Confirm::RemoveData);
            }
        });

        ui.add_space(10.0);
        if ui.button(T::Save.get(lang)).clicked() {
            commit = true;
        }
        match &self.save_state {
            SaveState::Idle => {}
            SaveState::Pending => {
                ui.label(RichText::new(T::PendingApply.get(lang)).color(ORANGE));
            }
            SaveState::Saved => {
                ui.label(RichText::new(T::Saved.get(lang)).color(GREEN));
            }
            SaveState::Invalid => error_line(ui, T::NotSaved.get(lang)),
            SaveState::Error(e) => error_line(ui, e),
        }

        if commit {
            self.try_save();
        } else if changed {
            self.edited(&ctx);
        }
    }

    fn about_tab(&mut self, ui: &mut egui::Ui, u: &UiState, lang: Lang) {
        ui.horizontal(|ui| {
            if let Some(tex) = &self.logo {
                ui.add(
                    egui::Image::new((tex.id(), egui::vec2(96.0, 96.0))).alt_text("Teams HA Link"),
                );
            }
            ui.vertical(|ui| {
                ui.heading("Teams HA Link");
                ui.label(format!("{}: {APP_VERSION}", T::Version.get(lang)));
                ui.label(format!("{}: {}", T::Architecture.get(lang), arch_name()));
                ui.label(format!(
                    "{}: MIT © 2026 Martijn Hoogenbosch",
                    T::Licence.get(lang)
                ));
            });
        });
        ui.add_space(8.0);
        ui.label(T::NoAdmin.get(lang));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(T::Repository.get(lang)).clicked() {
                shell::open_link(Link::Repository);
            }
            if ui.button(T::Manual.get(lang)).clicked() {
                shell::open_link(match lang {
                    Lang::En => Link::ManualEn,
                    Lang::Nl => Link::ManualNl,
                });
            }
            if ui.button(T::OpenLogFolder.get(lang)).clicked() {
                shell::open_folder(&super::paths::logs_dir(&self.data_dir));
            }
            if ui.button(T::CopyDiagnostics.get(lang)).clicked() {
                ui.ctx().copy_text(self.diagnostics(u));
                self.copied_at = Some(Instant::now());
            }
        });
        if self
            .copied_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            ui.label(RichText::new(T::Copied.get(lang)).color(GREEN));
        }
        ui.add_space(12.0);
        ui.label(RichText::new(T::Disclaimer.get(lang)).small());
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, lang: Lang) {
        let Some(c) = self.confirm else { return };
        let text = match c {
            Confirm::ResetStats => T::ResetStatsConfirm.get(lang),
            Confirm::RemoveData => T::RemoveDataConfirm.get(lang),
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(T::Yes.get(lang)).clicked() {
                    answer = Some(true);
                }
                if ui.button(T::Cancel.get(lang)).clicked() {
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
                    Confirm::RemoveData => self.remove_app_data(),
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn remove_app_data(&mut self) -> ! {
        tracing::info!("removing app data at the user's request");
        let _ = autostart::set(&self.exe, false);
        shortcut::remove();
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

fn mqtt_text(s: &MqttStatus, lang: Lang) -> (String, Color32) {
    match s {
        MqttStatus::Connected => (T::MqttConnected.get(lang).to_owned(), GREEN),
        MqttStatus::Connecting => (T::MqttConnecting.get(lang).to_owned(), ORANGE),
        MqttStatus::Disabled => (T::MqttDisabled.get(lang).to_owned(), NEUTRAL),
        MqttStatus::NotConfigured => (T::MqttNotConfigured.get(lang).to_owned(), NEUTRAL),
        MqttStatus::InvalidSettings => (T::NotSaved.get(lang).to_owned(), RED),
        MqttStatus::Away => (T::MqttAway.get(lang).to_owned(), NEUTRAL),
        MqttStatus::Disconnected(reason) => (
            format!(
                "{} ({})",
                T::MqttDisconnected.get(lang),
                truncate(reason, 60)
            ),
            RED,
        ),
    }
}

fn truncate(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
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
        let before = self.tab;
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Status, T::TabStatus.get(lang));
                ui.selectable_value(&mut self.tab, Tab::Settings, T::TabSettings.get(lang));
                ui.selectable_value(&mut self.tab, Tab::About, T::TabAbout.get(lang));
            });
        });
        if before == Tab::Settings && self.tab != Tab::Settings {
            self.commit_pending();
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Status => Self::status_tab(ui, &u, lang),
                Tab::Settings => self.settings_tab(ui, &u, lang),
                Tab::About => self.about_tab(ui, &u, lang),
            });
        });
        self.confirm_dialog(&ctx, lang);
    }
}
