//! The Settings form, its bottom bar and the About tab (#31). They live in the library,
//! behind small state structs, so the headless layout test draws the real code instead of a
//! mock. The window (`win::gui`) owns the state and acts on the returned outcome: saving,
//! autostart, dialogs, opening links.

use egui::RichText;

use super::fields::{self, PasswordEdit};
use super::theme::{self, Callout, Form, Icon, UNIT};
use super::views;
use crate::core::engine::{UiState, Warning, connection_warnings_for};
use crate::core::i18n::{Lang, T, problem_text};
use crate::core::netgate::{MAX_MAC_TEXT, normalize_mac};
use crate::core::screenshare::SharingToasts;
use crate::core::settings::{
    Field, LanguagePref, MAX_CA_PATH, MAX_DEVICE_ID, MAX_HOST, MAX_PATH, MAX_PREFIX, MAX_USER,
    Protocol, Settings, Theme, Transport, UpdateMode, sanitize_device_id, valid_host,
};
use crate::core::tls;
use crate::core::{APP_VERSION, arch_name};

/// Longest password the field accepts, in characters. Also caps pasted text (#30).
pub const MAX_PASSWORD_CHARS: usize = 256;

/// What the bottom bar of the Settings tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveState {
    Idle,
    /// Connection fields were edited but are not applied yet (#28).
    Pending,
    Saved,
    Invalid,
    Error(String),
}

/// Inline validation message under a field.
pub fn error_line(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette(ui);
    ui.label(RichText::new(text).small().color(p.error));
}

/// The state the Settings form edits or shows. The window keeps it between frames.
pub struct SettingsForm<'a> {
    pub draft: &'a mut Settings,
    /// A password is stored (encrypted) in the saved settings.
    pub password_stored: bool,
    /// The password field. The window owns the zeroising buffer.
    pub password: &'a mut String,
    pub password_edit: &'a mut PasswordEdit,
    /// Text of the port field while it is being edited.
    pub port_text: &'a mut String,
    pub mac_input: &'a mut String,
    /// A connection text field has edits that are not applied yet.
    pub conn_pending: &'a mut bool,
    pub autostart: bool,
    pub autostart_err: Option<&'a str>,
    pub machine_name: &'a str,
    /// An install is running: Remove app data and the autostart checkbox are off, because
    /// the install still moves the shortcut and autostart (review L1, L5).
    pub installing: bool,
}

/// What happened in the Settings form during one frame.
#[derive(Debug, Default)]
pub struct SettingsOutcome {
    /// Apply the draft now (Enter, focus loss, a discrete choice).
    pub commit: bool,
    /// A non-connection field changed: auto-save after a short delay.
    pub changed: bool,
    /// A connection field was edited but is not applied yet.
    pub pending: bool,
    /// "Remove" next to the stored password.
    pub clear_password: bool,
    /// The "Start with Windows" checkbox was toggled to this value.
    pub autostart: Option<bool>,
    /// "Use current network" was clicked (the gateways in `UiState` were added).
    pub refresh_network: bool,
    pub reset_stats: bool,
    pub remove_data: bool,
}

impl SettingsOutcome {
    /// Drops the actions that conflict with a running install: Remove app data (the
    /// install would put the shortcut and autostart back afterwards, and the installed copy
    /// could not be removed while it starts) and an autostart change (the install sets
    /// autostart from the state when it was started). Review L1, L5.
    #[must_use]
    pub fn without_install_conflicts(mut self, installing: bool) -> Self {
        if installing {
            self.remove_data = false;
            self.autostart = None;
        }
        self
    }
}

impl SettingsForm<'_> {
    fn field_errors(&self, ui: &mut egui::Ui, field: Field, lang: Lang) {
        for e in self.draft.validate().iter().filter(|e| e.field == field) {
            error_line(ui, &problem_text(&e.problem, lang));
        }
    }

    /// Bookkeeping for a connection text field: edits only mark it pending; Enter or focus
    /// loss commits. Returns true to commit now.
    fn conn_field(&mut self, r: &egui::Response, out: &mut SettingsOutcome) -> bool {
        if r.changed() {
            *self.conn_pending = true;
            out.pending = true;
        }
        fields::commits(r, *self.conn_pending)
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
}

/// The Settings tab, as cards. The Save button and the save state live in the bottom bar
/// ([`action_bar`]), so they stay visible while the content scrolls.
#[allow(clippy::too_many_lines)]
pub fn settings_form(
    ui: &mut egui::Ui,
    st: &mut SettingsForm<'_>,
    u: &UiState,
    lang: Lang,
) -> SettingsOutcome {
    let mut out = SettingsOutcome::default();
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
                    egui::TextEdit::singleline(&mut st.draft.broker_host)
                        .hint_text("homeassistant.local")
                        .char_limit(MAX_HOST)
                        .desired_width(w),
                )
                .labelled_by(label);
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            if st.draft.broker_host.is_empty() {
                theme::help(ui, T::HostHelp.get(lang));
            } else {
                st.field_errors(ui, Field::Host, lang);
            }
        });

        form.row(ui, T::Transport.get(lang), |ui, label| {
            let before = st.draft.transport;
            egui::ComboBox::from_id_salt("transport")
                .width(w)
                .selected_text(st.draft.transport.label())
                .show_ui(ui, |ui| {
                    for t in Transport::ALL {
                        out.commit |= ui
                            .selectable_value(&mut st.draft.transport, t, t.label())
                            .changed();
                    }
                })
                .response
                .labelled_by(label);
            if before != st.draft.transport && st.draft.broker_port == before.default_port() {
                st.draft.broker_port = st.draft.transport.default_port();
            }
            theme::help(ui, T::TransportHelp.get(lang));
        });

        form.row(ui, T::Port.get(lang), |ui, label| {
            // A plain text field (left-aligned like the others), digits only.
            let port_id = ui.make_persistent_id("mqtt-port");
            if !ui.memory(|m| m.has_focus(port_id)) {
                *st.port_text = if st.draft.broker_port == 0 {
                    String::new()
                } else {
                    st.draft.broker_port.to_string()
                };
            }
            let r = ui
                .add(
                    egui::TextEdit::singleline(st.port_text)
                        .id(port_id)
                        .char_limit(5)
                        .desired_width(w),
                )
                .labelled_by(label);
            if r.changed() {
                st.port_text.retain(|c| c.is_ascii_digit());
                st.draft.broker_port = st.port_text.parse().unwrap_or(0);
            }
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            st.field_errors(ui, Field::Port, lang);
            theme::help(ui, T::PortHelp.get(lang));
        });

        if st.draft.transport.is_websocket() {
            form.row(ui, T::WsPath.get(lang), |ui, label| {
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut st.draft.ws_path)
                            .char_limit(MAX_PATH)
                            .desired_width(w),
                    )
                    .labelled_by(label);
                let c = st.conn_field(&r, &mut out);
                out.commit |= c;
                st.field_errors(ui, Field::WsPath, lang);
            });
        }

        form.row(ui, T::Protocol.get(lang), |ui, label| {
            egui::ComboBox::from_id_salt("protocol")
                .width(w)
                .selected_text(match st.draft.protocol {
                    Protocol::V311 => "3.1.1",
                    Protocol::V5 => "5",
                })
                .show_ui(ui, |ui| {
                    out.commit |= ui
                        .selectable_value(&mut st.draft.protocol, Protocol::V5, "5")
                        .changed();
                    out.commit |= ui
                        .selectable_value(&mut st.draft.protocol, Protocol::V311, "3.1.1")
                        .changed();
                })
                .response
                .labelled_by(label);
            theme::help(ui, T::ProtocolHelp.get(lang));
        });

        form.row(ui, T::Username.get(lang), |ui, label| {
            let r = ui
                .add(
                    egui::TextEdit::singleline(&mut st.draft.username)
                        .char_limit(MAX_USER)
                        .desired_width(w),
                )
                .labelled_by(label);
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            st.field_errors(ui, Field::Username, lang);
        });

        form.row(ui, T::Password.get(lang), |ui, label| {
            let stored = st.password_stored && st.password.is_empty();
            let pw_id = ui.make_persistent_id("mqtt-password");
            let mut edit = egui::TextEdit::singleline(st.password)
                .id(pw_id)
                // Paste works (#30); egui never copies or cuts out of a password field.
                .password(true)
                .char_limit(MAX_PASSWORD_CHARS)
                .desired_width(w);
            if st.password_edit.clear_pending() {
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
                st.password_edit.edited();
            }
            let c = st.conn_field(&pw_resp, &mut out);
            out.commit |= c;
            if stored
                && !st.password_edit.clear_pending()
                && ui.small_button(T::PasswordClear.get(lang)).clicked()
            {
                out.clear_password = true;
                out.commit = true;
            }
        });

        if st.draft.transport.uses_tls() {
            form.row(ui, "", |ui, _| {
                out.commit |= ui
                    .checkbox(
                        &mut st.draft.allow_self_signed,
                        T::AllowSelfSigned.get(lang),
                    )
                    .changed();
                if st.draft.allow_self_signed {
                    out.commit |= st.cert_pin_rows(ui, u, lang);
                }
            });
            form.row(ui, T::CaFile.get(lang), |ui, label| {
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut st.draft.ca_file)
                            .hint_text(r"C:\Users\me\ca.pem")
                            .char_limit(MAX_CA_PATH)
                            .desired_width(w),
                    )
                    .labelled_by(label);
                let c = st.conn_field(&r, &mut out);
                out.commit |= c;
                st.field_errors(ui, Field::CaFile, lang);
                theme::help(ui, T::CaFileHelp.get(lang));
            });
        }

        // Only for a host that is complete and valid: no warnings about a half-typed value.
        if valid_host(st.draft.broker_host.trim()) {
            let resolved_private = u.private_broker.as_deref() == Some(st.draft.broker_host.trim());
            // TLS problems, rapid drops and certificate changes are shown on the Status tab.
            let warnings = connection_warnings_for(st.draft, resolved_private);
            for (kind, text) in views::warning_callouts(&warnings, lang) {
                theme::callout(ui, kind, &text);
            }
        }
    });

    theme::card(ui, T::HaSection.get(lang), |ui| {
        let form = Form::new(ui, &labels);
        let w = form.input_width();
        form.row(ui, T::DiscoveryPrefix.get(lang), |ui, label| {
            out.changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut st.draft.discovery_prefix)
                        .char_limit(MAX_PREFIX)
                        .desired_width(w),
                )
                .labelled_by(label)
                .changed();
            st.field_errors(ui, Field::DiscoveryPrefix, lang);
            theme::help(ui, T::PrefixHelp.get(lang));
        });
        form.row(ui, T::DeviceId.get(lang), |ui, label| {
            out.changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut st.draft.device_id)
                        .hint_text(sanitize_device_id(st.machine_name))
                        .char_limit(MAX_DEVICE_ID)
                        .desired_width(w),
                )
                .labelled_by(label)
                .changed();
            st.field_errors(ui, Field::DeviceId, lang);
            theme::help(ui, T::DeviceIdHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(&mut st.draft.ha_discovery, T::HaDiscovery.get(lang))
                .changed();
            theme::help(ui, T::HaDiscoveryHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(&mut st.draft.remote_settings, T::RemoteSettings.get(lang))
                .changed();
            theme::help(ui, T::RemoteSettingsHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(
                    &mut st.draft.audio_device_name,
                    T::AudioDeviceName.get(lang),
                )
                .changed();
            theme::help(ui, T::AudioDeviceNameHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(&mut st.draft.idle_minutes, T::IdleMinutesSetting.get(lang))
                .changed();
            theme::help(ui, T::IdleMinutesHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(
                    &mut st.draft.screen_sharing,
                    T::ScreenSharingSetting.get(lang),
                )
                .changed();
            theme::help(ui, T::ScreenSharingHelp.get(lang));
        });
        let sharing_label = |m: SharingToasts| match m {
            SharingToasts::Queue => T::SharingToastsQueue.get(lang),
            SharingToasts::Drop => T::SharingToastsDrop.get(lang),
        };
        form.row(ui, T::SharingToasts.get(lang), |ui, label| {
            ui.add_enabled_ui(st.draft.screen_sharing, |ui| {
                egui::ComboBox::from_id_salt("sharing_toasts")
                    .width(w)
                    .selected_text(sharing_label(st.draft.sharing_toasts))
                    .show_ui(ui, |ui| {
                        for m in [SharingToasts::Queue, SharingToasts::Drop] {
                            out.commit |= ui
                                .selectable_value(&mut st.draft.sharing_toasts, m, sharing_label(m))
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label);
            });
            theme::help(ui, T::SharingToastsHelp.get(lang));
        });
        form.row(ui, "", |ui, _| {
            out.commit |= ui
                .checkbox(&mut st.draft.popup_in_meeting, T::PopupInMeeting.get(lang))
                .changed();
            theme::help(ui, T::PopupInMeetingHelp.get(lang));
        });
    });

    theme::card(ui, T::HomeSection.get(lang), |ui| {
        theme::help(ui, T::HomeHelp.get(lang));
        let mut remove = None;
        for (i, m) in st.draft.home_gateway_macs.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.monospace(m);
                if ui.small_button(T::Remove.get(lang)).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            st.draft.home_gateway_macs.remove(i);
            out.changed = true;
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(st.mac_input)
                    .hint_text("aa:bb:cc:dd:ee:ff")
                    .char_limit(MAX_MAC_TEXT)
                    .desired_width((UNIT * 22.0).min(ui.available_width())),
            );
            if theme::secondary_button(ui, T::AddMac.get(lang)).clicked()
                && let Some(m) = normalize_mac(st.mac_input)
            {
                if !st.draft.home_gateway_macs.contains(&m) {
                    st.draft.home_gateway_macs.push(m);
                    out.changed = true;
                }
                st.mac_input.clear();
            }
            if theme::secondary_button(ui, T::UseCurrentNetwork.get(lang)).clicked() {
                out.refresh_network = true;
                for g in &u.gateways {
                    if !st.draft.home_gateway_macs.contains(g) {
                        st.draft.home_gateway_macs.push(g.clone());
                        out.changed = true;
                    }
                }
            }
        });
        if !st.mac_input.is_empty() && normalize_mac(st.mac_input).is_none() {
            error_line(ui, &format!("{} {}", T::ProbMac.get(lang), st.mac_input));
        }
        st.field_errors(ui, Field::GatewayMacs, lang);
    });

    theme::card(ui, T::GeneralSection.get(lang), |ui| {
        let form = Form::new(ui, &labels);
        let w = form.input_width();
        form.row(ui, "", |ui, _| {
            let mut auto = st.autostart;
            if ui
                .add_enabled(
                    !st.installing,
                    egui::Checkbox::new(&mut auto, T::StartWithWindows.get(lang)),
                )
                .changed()
            {
                out.autostart = Some(auto);
            }
            if let Some(e) = st.autostart_err {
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
                .selected_text(theme_label(st.draft.theme))
                .show_ui(ui, |ui| {
                    for t in [Theme::System, Theme::Light, Theme::Dark] {
                        out.changed |= ui
                            .selectable_value(&mut st.draft.theme, t, theme_label(t))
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
                .selected_text(lang_label(st.draft.language))
                .show_ui(ui, |ui| {
                    for p in [
                        LanguagePref::System,
                        LanguagePref::English,
                        LanguagePref::Dutch,
                    ] {
                        out.changed |= ui
                            .selectable_value(&mut st.draft.language, p, lang_label(p))
                            .changed();
                    }
                })
                .response
                .labelled_by(label);
        });
        let update_label = |m: UpdateMode| match m {
            UpdateMode::Auto => T::UpdateModeAuto.get(lang),
            UpdateMode::Ask => T::UpdateModeAsk.get(lang),
            UpdateMode::Off => T::UpdateModeOff.get(lang),
        };
        form.row(ui, T::UpdateMode.get(lang), |ui, label| {
            egui::ComboBox::from_id_salt("update_mode")
                .width(w)
                .selected_text(update_label(st.draft.update_mode))
                .show_ui(ui, |ui| {
                    for m in [UpdateMode::Auto, UpdateMode::Ask, UpdateMode::Off] {
                        out.changed |= ui
                            .selectable_value(&mut st.draft.update_mode, m, update_label(m))
                            .changed();
                    }
                })
                .response
                .labelled_by(label);
            theme::help(ui, T::UpdateModeHelp.get(lang));
        });
    });

    theme::card(ui, T::DataSection.get(lang), |ui| {
        ui.horizontal_wrapped(|ui| {
            if theme::secondary_button(ui, T::ResetStats.get(lang)).clicked() {
                out.reset_stats = true;
            }
            let p = theme::palette(ui);
            let installing = st.installing;
            ui.add_enabled_ui(!installing, |ui| {
                if theme::secondary_button_colored(ui, T::RemoveData.get(lang), p.error).clicked() {
                    out.remove_data = true;
                }
            });
        });
    });

    out.without_install_conflicts(st.installing)
}

/// Bottom bar of the Settings tab: save state on the left, the primary Save on the right.
/// Returns true when Save was clicked.
pub fn action_bar(ui: &mut egui::Ui, state: &SaveState, lang: Lang) -> bool {
    let p = theme::palette(ui);
    let mut save = false;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            save = theme::primary_button(ui, T::Save.get(lang)).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (icon, text, color) = match state {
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
    save
}

/// What the About tab shows besides the fixed texts.
pub struct AboutView<'a> {
    pub logo: Option<&'a egui::TextureHandle>,
    /// This copy is the installed one (no install button).
    pub installed: bool,
    pub install_err: Option<&'a str>,
    /// An install is running (#54): its progress replaces the install button.
    pub installing: Option<InstallProgressView<'a>>,
    /// "Copied" confirmation after Copy diagnostics.
    pub copied: bool,
    /// The updater (#2): offer "Check for updates" (only on the installed copy).
    pub can_check_updates: bool,
    /// What the updater is doing, already in the right language.
    pub update_status: Option<&'a str>,
    /// A verified update is ready: show "Install now".
    pub update_ready: bool,
}

/// A running install, as shown in the window (#54).
#[derive(Clone, Copy, Debug)]
pub struct InstallProgressView<'a> {
    /// Part done, 0.0 to 1.0.
    pub fraction: f32,
    /// The current step, already in the right language.
    pub text: &'a str,
}

/// The install progress: a bar with the current step under it. No buttons; the install
/// cannot be cancelled halfway.
pub fn install_progress(ui: &mut egui::Ui, v: &InstallProgressView<'_>) {
    ui.add(
        egui::ProgressBar::new(v.fraction.clamp(0.0, 1.0))
            .desired_width(ui.available_width())
            .animate(v.fraction < 1.0),
    );
    ui.add(egui::Label::new(v.text).wrap());
}

/// A button clicked on the About tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AboutAction {
    Manual,
    Repository,
    OpenLogFolder,
    CopyDiagnostics,
    Install,
    CheckForUpdates,
    /// Install the ready update now (#93).
    InstallUpdate,
}

/// The About tab.
pub fn about_tab(ui: &mut egui::Ui, v: &AboutView<'_>, lang: Lang) -> Option<AboutAction> {
    let p = theme::palette(ui);
    let mut action = None;
    theme::card(ui, "Teams HA Link", |ui| {
        ui.horizontal(|ui| {
            if let Some(tex) = v.logo {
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
            for (a, text) in [
                (AboutAction::Manual, T::Manual),
                (AboutAction::Repository, T::Repository),
                (AboutAction::OpenLogFolder, T::OpenLogFolder),
                (AboutAction::CopyDiagnostics, T::CopyDiagnostics),
            ] {
                if theme::secondary_button(ui, text.get(lang)).clicked() {
                    action = Some(a);
                }
            }
            if !v.installed
                && v.installing.is_none()
                && theme::secondary_button(ui, T::InstallButton.get(lang)).clicked()
            {
                action = Some(AboutAction::Install);
            }
            if v.can_check_updates
                && theme::secondary_button(ui, T::CheckForUpdates.get(lang)).clicked()
            {
                action = Some(AboutAction::CheckForUpdates);
            }
        });
        if let Some(text) = v.update_status {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(RichText::new(text).color(p.weak)).wrap());
                if v.update_ready
                    && theme::primary_button(ui, T::InstallUpdateNow.get(lang)).clicked()
                {
                    action = Some(AboutAction::InstallUpdate);
                }
            });
        }
        if let Some(progress) = &v.installing {
            ui.add_space(UNIT / 2.0);
            install_progress(ui, progress);
        }
        if let Some(e) = v.install_err {
            theme::callout(
                ui,
                Callout::Error,
                &T::InstallFailed.get(lang).replace("{}", e),
            );
        }
        if v.copied {
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Ok, p.ok);
                ui.label(RichText::new(T::Copied.get(lang)).color(p.ok));
            });
        }
    });
    theme::help(ui, T::Disclaimer.get(lang));
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_install_blocks_remove_data_and_autostart() {
        let clicked = || SettingsOutcome {
            remove_data: true,
            autostart: Some(false),
            reset_stats: true,
            commit: true,
            ..SettingsOutcome::default()
        };
        let out = clicked().without_install_conflicts(true);
        assert!(!out.remove_data);
        assert_eq!(out.autostart, None);
        // Other actions are not touched.
        assert!(out.reset_stats && out.commit);
        let out = clicked().without_install_conflicts(false);
        assert!(out.remove_data);
        assert_eq!(out.autostart, Some(false));
    }
}
