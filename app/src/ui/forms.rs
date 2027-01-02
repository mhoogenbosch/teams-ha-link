//! The pages with settings (Sensors, Notifications, Connection, General), the save bar and
//! the About page (#31). They live in the library, behind small state structs, so the
//! headless layout test draws the real code instead of a mock. The window (`win::gui`) owns
//! the state and acts on the returned outcome: saving, autostart, dialogs, opening links.

use egui::{Align, Layout, RichText};

use super::fields::{self, PasswordEdit};
use super::theme::{self, CONTROL_WIDTH, Callout, Icon, Rows, SWITCH_WIDTH, UNIT};
use super::views;
use crate::core::engine::{HomeState, MqttStatus, UiState, Warning, connection_warnings_for};
use crate::core::hapage::MAX_HA_URL;
use crate::core::i18n::{Lang, T, audio_output_text, presence_text, problem_text};
use crate::core::idle::IdleState;
use crate::core::netgate::{MAX_MAC_TEXT, normalize_mac};
use crate::core::screenshare::{SharingState, SharingToasts};
use crate::core::settings::{
    Field, LanguagePref, MAX_CA_PATH, MAX_DEVICE_ID, MAX_HOST, MAX_PATH, MAX_PREFIX, MAX_USER,
    Protocol, Settings, Theme, Transport, UpdateMode, sanitize_device_id, valid_host,
};
use crate::core::signals::Tri;
use crate::core::{APP_VERSION, arch_name};

/// Longest password the field accepts, in characters. Also caps pasted text (#30).
pub const MAX_PASSWORD_CHARS: usize = 256;

/// Width of the value column on the Sensors page (value and switch).
const VALUE_WIDTH: f32 = 230.0;

/// What the save bar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveState {
    Idle,
    /// Connection fields were edited but are not applied yet (#28).
    Pending,
    Saved,
    Invalid,
    /// Saving failed: what Windows said.
    Error(String),
}

/// Whether the settings file has what the app uses: remembers a failed write until one
/// succeeds.
#[derive(Debug, Default)]
pub struct SettingsFile {
    failed: Option<String>,
}

impl SettingsFile {
    /// Notes the outcome of a write, and returns what the save bar shows now instead of
    /// `shown`, if it must change. A write that worked ends the error of an earlier one, also
    /// when it was not a save by the user (a learned fingerprint, a change by Home Assistant);
    /// what the bar says then depends on the edits: `pending` ones on Connection that are not
    /// applied, and whether the draft `can_be_saved`.
    pub fn wrote(
        &mut self,
        result: Result<(), String>,
        shown: &SaveState,
        pending: bool,
        can_be_saved: impl FnOnce() -> bool,
    ) -> Option<SaveState> {
        let earlier = std::mem::replace(&mut self.failed, result.err());
        if let Some(e) = &self.failed {
            return Some(SaveState::Error(e.clone()));
        }
        // Another error, such as a password that could not be encrypted, is still true.
        let shows_it = matches!((shown, &earlier), (SaveState::Error(s), Some(e)) if s == e);
        shows_it.then(|| {
            if pending {
                SaveState::Pending
            } else if can_be_saved() {
                SaveState::Idle
            } else {
                SaveState::Invalid
            }
        })
    }

    /// The last write failed: the file lacks something, such as a fingerprint just learned.
    pub fn behind(&self) -> bool {
        self.failed.is_some()
    }

    /// What the save bar shows after a save was refused for an invalid field. A failed write
    /// that was not repaired in the meantime goes first, so "Try again" does not disappear;
    /// the field shows its own error.
    pub fn after_refusal(&self) -> SaveState {
        self.failed
            .clone()
            .map_or(SaveState::Invalid, SaveState::Error)
    }
}

/// Inline validation message under a field.
pub fn error_line(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette(ui);
    ui.add(egui::Label::new(theme::small(text).color(p.error)).wrap());
}

/// The state the settings pages edit or show. The window keeps it between frames.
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
    /// An install is running: Remove app data and the autostart switch are off, because
    /// the install still moves the shortcut and autostart (review L1, L5).
    pub installing: bool,
    /// The last save was refused (an invalid field) or failed: a switch that differs from
    /// what the app sends is then really not applied.
    pub save_blocked: bool,
}

/// What happened on a settings page during one frame.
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
    /// The "Start with Windows" switch was toggled to this value.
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
    fn has_error(&self, field: Field) -> bool {
        self.draft.validate().iter().any(|e| e.field == field)
    }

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

    /// The warning about a refused certificate, its fingerprint, and whether the user can
    /// trust it here (TLS with self-signed on, as before).
    fn refused_cert<'u>(&self, u: &'u UiState) -> Option<(&'u Warning, &'u str, bool)> {
        let can_trust = self.draft.transport.uses_tls() && self.draft.allow_self_signed;
        u.warnings
            .iter()
            .find_map(|w| Some((w, w.refused_certificate()?, can_trust)))
    }

    /// Whether to offer clearing a damaged fingerprint. Only while connected: then the
    /// broker's certificate passed the normal check, and there is no refused certificate to
    /// trust instead. Clearing means "trust the first certificate seen" again, so it is
    /// never offered while the certificate is unknown or was refused. Nor while a field is
    /// invalid: the save would be refused, and a later one would take the empty fingerprint
    /// along when the certificate may have been refused in the meantime.
    fn can_forget_pin(&self, u: &UiState) -> bool {
        self.draft.cert_pin_damaged()
            && u.mqtt == MqttStatus::Connected
            && self.refused_cert(u).is_none()
            && self.draft.transport.uses_tls()
            && self.draft.allow_self_signed
            && self.draft.can_be_saved()
    }

    /// The help under "Allow self-signed": the trusted fingerprint (or that none is trusted
    /// yet) and how to compare it.
    fn cert_pin_help(&self, lang: Lang) -> String {
        let pinned = if self.draft.cert_pin.is_empty() {
            T::CertNotPinnedYet.get(lang).to_owned()
        } else if self.draft.cert_pin_damaged() {
            T::CertPinUnreadable.get(lang).to_owned()
        } else {
            format!(
                "{} {}",
                T::CertPinned.get(lang),
                views::fingerprint_text(&self.draft.cert_pin)
            )
        };
        format!("{pinned}\n{}", T::CertPinHelp.get(lang))
    }
}

/// A value for a three-state signal: the word for on, off or unknown, and whether it is an
/// active state (shown stronger). Unknown is its own word, never "no".
fn tri_value(t: Tri, on: T, off: T, active: bool, lang: Lang) -> (String, bool) {
    match t {
        Tri::On => (on.get(lang).to_owned(), active),
        Tri::Off => (off.get(lang).to_owned(), false),
        Tri::Unknown => (T::Unknown.get(lang).to_owned(), false),
    }
}

/// One row on the Sensors page: the value Home Assistant gets, and the switch when the user
/// can turn the sensor off. `pending`: the switch differs from what the app sends now (not
/// applied yet). Returns true when the switch was toggled.
fn sensor(
    rows: &mut Rows,
    ui: &mut egui::Ui,
    label: &str,
    help: Option<&str>,
    (value, strong): (String, bool),
    switch: Option<(&mut bool, &str)>,
    pending: Option<&str>,
) -> bool {
    let mut changed = false;
    rows.row(ui, label, help, VALUE_WIDTH, |ui, label_id| {
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            if let Some((on, name)) = switch {
                changed = theme::toggle(ui, on, name).changed();
            } else {
                // Keep the values in one column with those that have a switch.
                ui.add_space(UNIT * 5.25);
            }
            // A screen reader says the row name with the value.
            theme::value(ui, &value, strong).labelled_by(label_id);
        });
        if let Some(p) = pending {
            let pal = theme::palette(ui);
            ui.add(egui::Label::new(theme::small(p).color(pal.warn)).wrap());
        }
    });
    changed
}

/// What a sensor row with a switch shows: the value the app sends now (`None`: not sent),
/// and whether to say "not applied yet": the switch differs from that while saving is
/// refused or failed (`blocked`). Never derived from the switch alone: the row tells what
/// Home Assistant really gets. Right after a successful save the engine needs a moment to
/// follow; that moment is not called "not applied" (#121 review point 5).
fn switched_value(
    sent: Option<(String, bool)>,
    switch_on: bool,
    blocked: bool,
    lang: Lang,
) -> ((String, bool), bool) {
    let pending = blocked && sent.is_some() != switch_on;
    let value = sent.unwrap_or_else(|| (T::NotSent.get(lang).to_owned(), false));
    (value, pending)
}

/// The Sensors page: per sensor the value Home Assistant gets now, with the switch next to
/// it where the user can turn it off. Off is "not sent". Then the limited functions.
pub fn sensors_page(
    ui: &mut egui::Ui,
    st: &mut SettingsForm<'_>,
    u: &UiState,
    lang: Lang,
) -> SettingsOutcome {
    let mut out = SettingsOutcome::default();
    let d = &u.derived;
    theme::page_header(ui, T::SensorsTitle.get(lang), Some(T::SensorsSub.get(lang)));
    // Compact rows: these are values, not fields (rows ~38 points high).
    ui.spacing_mut().item_spacing.y = 0.0;

    theme::group_title(ui, T::GroupTeams.get(lang));
    ui.add_space(UNIT / 2.0);
    let mut rows = Rows::new();
    for (label, value) in [
        (
            T::Teams,
            tri_value(d.teams_running, T::Running, T::NotRunning, false, lang),
        ),
        (
            T::Presence,
            (presence_text(d.presence, lang).to_owned(), false),
        ),
        (
            T::Meeting,
            tri_value(d.in_meeting, T::YesLower, T::NoLower, true, lang),
        ),
        (
            T::TeamsMic,
            tri_value(d.teams_mic_muted, T::Muted, T::Unmuted, true, lang),
        ),
        (T::Video, tri_value(d.video_on, T::On, T::Off, true, lang)),
    ] {
        sensor(&mut rows, ui, label.get(lang), None, value, None, None);
    }
    let not_applied = T::NotAppliedYet.get(lang);
    // You share your screen in Teams (#3): the switch turns the detection off.
    let sent = match u.sharing {
        SharingState::Detected(t) => Some(tri_value(t, T::Sharing, T::NotSharing, true, lang)),
        SharingState::Off => None,
    };
    let (sharing, pending) = switched_value(sent, st.draft.screen_sharing, st.save_blocked, lang);
    out.commit |= sensor(
        &mut rows,
        ui,
        T::ScreenSharing.get(lang),
        Some(T::ScreenSharingSensorHelp.get(lang)),
        sharing,
        Some((
            &mut st.draft.screen_sharing,
            T::ScreenSharingSetting.get(lang),
        )),
        pending.then_some(not_applied),
    );

    theme::group_title(ui, T::GroupPc.get(lang));
    ui.add_space(UNIT / 2.0);
    let mut rows = Rows::new();
    for (label, value) in [
        (
            T::Mic,
            tri_value(d.mic_in_use, T::InUse, T::NotInUse, true, lang),
        ),
        (
            T::Camera,
            tri_value(d.camera_in_use, T::InUse, T::NotInUse, true, lang),
        ),
        (
            T::SystemMic,
            tri_value(d.system_mic_muted, T::Muted, T::Unmuted, true, lang),
        ),
        (
            T::Locked,
            tri_value(
                d.session_locked,
                T::LockedState,
                T::UnlockedState,
                false,
                lang,
            ),
        ),
        (
            T::AudioOutput,
            (audio_output_text(d.audio_output, lang).to_owned(), false),
        ),
        // Displays and mains power (#6).
        (
            T::Displays,
            (
                d.displays
                    .count
                    .map_or_else(|| T::Unknown.get(lang).to_owned(), |n| n.to_string()),
                false,
            ),
        ),
        (
            T::ExternalDisplay,
            tri_value(
                d.displays.docked,
                T::DisplayConnected,
                T::DisplayNotConnected,
                false,
                lang,
            ),
        ),
        (
            T::Power,
            tri_value(d.on_ac_power, T::OnMains, T::OnBattery, false, lang),
        ),
    ] {
        sensor(&mut rows, ui, label.get(lang), None, value, None, None);
    }
    // The name of the sound device (#4), only when the user turns it on.
    let sent = u.audio_name_sent.then(|| {
        (
            u.audio_name.as_deref().map_or_else(
                || T::Unknown.get(lang).to_owned(),
                |n| views::truncate(n, 60),
            ),
            false,
        )
    });
    let (name, pending) = switched_value(sent, st.draft.audio_device_name, st.save_blocked, lang);
    out.commit |= sensor(
        &mut rows,
        ui,
        T::AudioDeviceNameRow.get(lang),
        Some(T::AudioDeviceNameHelp.get(lang)),
        name,
        Some((
            &mut st.draft.audio_device_name,
            T::AudioDeviceName.get(lang),
        )),
        pending.then_some(not_applied),
    );
    // Minutes since the last keyboard or mouse input (#5).
    let sent = match u.idle {
        IdleState::Minutes(m) => Some((format!("{m} {}", T::MinutesShort.get(lang)), false)),
        IdleState::Unknown => Some((T::Unknown.get(lang).to_owned(), false)),
        IdleState::Off => None,
    };
    let (idle, pending) = switched_value(sent, st.draft.idle_minutes, st.save_blocked, lang);
    out.commit |= sensor(
        &mut rows,
        ui,
        T::Idle.get(lang),
        Some(T::IdleMinutesHelp.get(lang)),
        idle,
        Some((&mut st.draft.idle_minutes, T::IdleMinutesSetting.get(lang))),
        pending.then_some(not_applied),
    );
    let home = match u.home {
        HomeState::AnyNetwork => T::AnyNetwork,
        HomeState::Home => T::AtHome,
        HomeState::Away => T::Away,
        HomeState::Unknown => T::Unknown,
    };
    sensor(
        &mut rows,
        ui,
        T::HomeNetwork.get(lang),
        None,
        (home.get(lang).to_owned(), false),
        None,
        None,
    );

    if !u.limitations.is_empty() {
        theme::group_title(ui, T::Limitations.get(lang));
        ui.add_space(UNIT / 2.0);
        for (f, r) in &u.limitations {
            theme::callout(ui, Callout::Info, &views::limitation_text(*f, r, lang));
        }
    }
    out
}

/// The Notifications page: what Home Assistant may show on this PC while you share your
/// screen and during a call.
pub fn notifications_page(
    ui: &mut egui::Ui,
    st: &mut SettingsForm<'_>,
    lang: Lang,
) -> SettingsOutcome {
    let mut out = SettingsOutcome::default();
    theme::page_header(
        ui,
        T::NavNotifications.get(lang),
        Some(T::NotifSub.get(lang)),
    );

    theme::group_title(ui, T::GroupWhileSharing.get(lang));
    theme::help(ui, T::WhileSharingHelp.get(lang));
    let mut rows = Rows::new();
    let sharing_label = |m: SharingToasts| match m {
        SharingToasts::Queue => T::SharingToastsQueue.get(lang),
        SharingToasts::Drop => T::SharingToastsDrop.get(lang),
    };
    let sharing_on = st.draft.screen_sharing;
    rows.row(
        ui,
        T::SharingToasts.get(lang),
        Some(T::SharingToastsHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
            ui.add_enabled_ui(sharing_on, |ui| {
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
            if !sharing_on {
                theme::help(ui, T::SharingOffHint.get(lang));
            }
        },
    );
    rows.row(
        ui,
        T::CameraPopups.get(lang),
        Some(T::PopupsWhileSharingHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, _| {
            let v = if sharing_on {
                T::NotShown
            } else {
                T::SharingNotDetected
            };
            theme::value(ui, v.get(lang), false);
        },
    );

    theme::group_title(ui, T::GroupDuringCall.get(lang));
    let mut rows = Rows::new();
    rows.row(
        ui,
        T::PopupInMeeting.get(lang),
        Some(T::PopupInMeetingHelp.get(lang)),
        SWITCH_WIDTH,
        |ui, _| {
            out.commit |= theme::toggle(
                ui,
                &mut st.draft.popup_in_meeting,
                T::PopupInMeeting.get(lang),
            )
            .changed();
        },
    );
    out
}

/// The Connection page: the broker, the home network and, folded under Advanced, the rare
/// options. Connection fields apply on Enter, on leaving the field or with Save (#28).
#[allow(clippy::too_many_lines)]
pub fn connection_page(
    ui: &mut egui::Ui,
    st: &mut SettingsForm<'_>,
    u: &UiState,
    lang: Lang,
) -> SettingsOutcome {
    let mut out = SettingsOutcome::default();
    theme::page_header(ui, T::NavConnection.get(lang), Some(T::ConnSub.get(lang)));

    if let Some((w, fp, can_trust)) = st.refused_cert(u)
        && let Some((title, mut text)) = views::refused_cert(w, lang)
    {
        if can_trust {
            // Deliberately not the accent-filled button: trusting needs a check first.
            if theme::problem(
                ui,
                Callout::Error,
                title.get(lang),
                &text,
                Some((T::CertTrustNew.get(lang), false)),
            ) {
                tracing::info!("the user trusted a refused broker certificate");
                fp.clone_into(&mut st.draft.cert_pin);
                out.commit = true;
            }
        } else {
            // The Overview page leads here: say why there is no button (#121 review N7).
            text.push('\n');
            text.push_str(T::CertTrustNeedsSelfSigned.get(lang));
            theme::problem(ui, Callout::Error, title.get(lang), &text, None);
        }
    }

    let mut rows = Rows::new();
    rows.row(ui, T::Host.get(lang), None, CONTROL_WIDTH, |ui, label| {
        let w = ui.available_width();
        let r = ui
            .add(
                theme::single_line(&mut st.draft.broker_host)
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

    rows.row(
        ui,
        T::Transport.get(lang),
        Some(T::TransportHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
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
        },
    );

    rows.row(
        ui,
        T::Port.get(lang),
        Some(T::PortHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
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
                    theme::single_line(st.port_text)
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
        },
    );

    if st.draft.transport.is_websocket() {
        rows.row(ui, T::WsPath.get(lang), None, CONTROL_WIDTH, |ui, label| {
            let w = ui.available_width();
            let r = ui
                .add(
                    theme::single_line(&mut st.draft.ws_path)
                        .char_limit(MAX_PATH)
                        .desired_width(w),
                )
                .labelled_by(label);
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            st.field_errors(ui, Field::WsPath, lang);
        });
    }

    rows.row(
        ui,
        T::Username.get(lang),
        None,
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
            let r = ui
                .add(
                    theme::single_line(&mut st.draft.username)
                        .char_limit(MAX_USER)
                        .desired_width(w),
                )
                .labelled_by(label);
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            st.field_errors(ui, Field::Username, lang);
        },
    );

    rows.row(
        ui,
        T::Password.get(lang),
        None,
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
            let stored = st.password_stored && st.password.is_empty();
            let pw_id = ui.make_persistent_id("mqtt-password");
            let mut edit = theme::single_line(st.password)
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
            let pal = theme::palette(ui);
            if stored
                && !st.password_edit.clear_pending()
                && ui
                    .add(egui::Button::new(
                        RichText::new(T::PasswordClear.get(lang))
                            .small()
                            .color(pal.error),
                    ))
                    .clicked()
            {
                out.clear_password = true;
                out.commit = true;
            }
        },
    );

    // Only for a host that is complete and valid: no warnings about a half-typed value.
    if valid_host(st.draft.broker_host.trim()) {
        let resolved_private = u.private_broker.as_deref() == Some(st.draft.broker_host.trim());
        // TLS problems, rapid drops and certificate changes are on the Overview page.
        let warnings = connection_warnings_for(st.draft, resolved_private);
        if !warnings.is_empty() {
            ui.add_space(UNIT);
        }
        for (kind, text) in views::warning_callouts(&warnings, lang) {
            theme::callout(ui, kind, &text);
        }
    }

    theme::group_title(ui, T::HaUrlSection.get(lang));
    let mut rows = Rows::new();
    rows.row(
        ui,
        T::HaUrlLabel.get(lang),
        Some(T::HaUrlHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
            let r = ui
                .add(
                    theme::single_line(&mut st.draft.ha_url)
                        .hint_text("https://ha.example.com:8123")
                        .char_limit(MAX_HA_URL)
                        .desired_width(w),
                )
                .labelled_by(label);
            let c = st.conn_field(&r, &mut out);
            out.commit |= c;
            st.field_errors(ui, Field::HaUrl, lang);
        },
    );
    rows.row(
        ui,
        T::HaOpenInApp.get(lang),
        Some(T::HaOpenInAppHelp.get(lang)),
        SWITCH_WIDTH,
        |ui, _| {
            out.commit |=
                theme::toggle(ui, &mut st.draft.ha_open_in_app, T::HaOpenInApp.get(lang)).changed();
        },
    );

    theme::group_title(ui, T::HomeSection.get(lang));
    theme::help(ui, T::HomeHelp.get(lang));
    let mut remove = None;
    let mut rows = Rows::new();
    let pal = theme::palette(ui);
    for (i, m) in st.draft.home_gateway_macs.iter().enumerate() {
        rows.row(ui, m, None, CONTROL_WIDTH, |ui, _| {
            if theme::secondary_button_colored(ui, T::Remove.get(lang), pal.error).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        st.draft.home_gateway_macs.remove(i);
        out.changed = true;
    }
    ui.add_space(UNIT / 2.0);
    ui.horizontal_wrapped(|ui| {
        ui.add(
            theme::single_line(st.mac_input)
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

    ui.add_space(UNIT * 1.5);
    // Open while a field in it needs fixing, so an error is never hidden.
    let advanced_error = [Field::CaFile, Field::DeviceId, Field::DiscoveryPrefix]
        .iter()
        .any(|f| st.has_error(*f));
    let mut header = egui::CollapsingHeader::new(
        RichText::new(T::Advanced.get(lang))
            .size(16.0)
            .family(theme::strong_family())
            .color(pal.text),
    )
    .id_salt("advanced")
    // A damaged fingerprint is explained, and can be cleared, in here.
    .default_open(st.draft.cert_pin_damaged());
    if advanced_error {
        header = header.open(Some(true));
    }
    header.show_unindented(ui, |ui| {
        ui.add_space(UNIT / 2.0);
        let mut rows = Rows::new();
        if st.draft.transport.uses_tls() {
            let help = st.draft.allow_self_signed.then(|| st.cert_pin_help(lang));
            rows.row(
                ui,
                T::AllowSelfSigned.get(lang),
                help.as_deref(),
                SWITCH_WIDTH,
                |ui, _| {
                    out.commit |= theme::toggle(
                        ui,
                        &mut st.draft.allow_self_signed,
                        T::AllowSelfSigned.get(lang),
                    )
                    .changed();
                },
            );
            if st.can_forget_pin(u) {
                rows.row(
                    ui,
                    T::CertPinForget.get(lang),
                    Some(T::CertPinForgetHelp.get(lang)),
                    CONTROL_WIDTH,
                    |ui, _| {
                        let p = theme::palette(ui);
                        let text = T::CertPinForgetButton.get(lang);
                        if theme::secondary_button_colored(ui, text, p.error).clicked() {
                            tracing::info!("the user cleared the damaged certificate fingerprint");
                            st.draft.cert_pin.clear();
                            out.commit = true;
                        }
                    },
                );
            }
            rows.row(
                ui,
                T::CaFile.get(lang),
                Some(T::CaFileHelp.get(lang)),
                CONTROL_WIDTH,
                |ui, label| {
                    let w = ui.available_width();
                    let r = ui
                        .add(
                            theme::single_line(&mut st.draft.ca_file)
                                .hint_text(r"C:\Users\me\ca.pem")
                                .char_limit(MAX_CA_PATH)
                                .desired_width(w),
                        )
                        .labelled_by(label);
                    let c = st.conn_field(&r, &mut out);
                    out.commit |= c;
                    st.field_errors(ui, Field::CaFile, lang);
                },
            );
        }
        rows.row(
            ui,
            T::Protocol.get(lang),
            Some(T::ProtocolHelp.get(lang)),
            CONTROL_WIDTH,
            |ui, label| {
                let w = ui.available_width();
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
            },
        );
        rows.row(
            ui,
            T::DeviceId.get(lang),
            Some(T::DeviceIdHelp.get(lang)),
            CONTROL_WIDTH,
            |ui, label| {
                let w = ui.available_width();
                out.changed |= ui
                    .add(
                        theme::single_line(&mut st.draft.device_id)
                            .hint_text(sanitize_device_id(st.machine_name))
                            .char_limit(MAX_DEVICE_ID)
                            .desired_width(w),
                    )
                    .labelled_by(label)
                    .changed();
                st.field_errors(ui, Field::DeviceId, lang);
            },
        );
        rows.row(
            ui,
            T::DiscoveryPrefix.get(lang),
            Some(T::PrefixHelp.get(lang)),
            CONTROL_WIDTH,
            |ui, label| {
                let w = ui.available_width();
                out.changed |= ui
                    .add(
                        theme::single_line(&mut st.draft.discovery_prefix)
                            .char_limit(MAX_PREFIX)
                            .desired_width(w),
                    )
                    .labelled_by(label)
                    .changed();
                st.field_errors(ui, Field::DiscoveryPrefix, lang);
            },
        );
        for (value, label, help) in [
            (
                &mut st.draft.ha_discovery,
                T::HaDiscovery,
                T::HaDiscoveryHelp,
            ),
            (
                &mut st.draft.remote_settings,
                T::RemoteSettings,
                T::RemoteSettingsHelp,
            ),
        ] {
            rows.row(
                ui,
                label.get(lang),
                Some(help.get(lang)),
                SWITCH_WIDTH,
                |ui, _| {
                    out.commit |= theme::toggle(ui, value, label.get(lang)).changed();
                },
            );
        }
    });
    out
}

/// The General page: start with Windows, updates, theme, language, and the data.
pub fn general_page(ui: &mut egui::Ui, st: &mut SettingsForm<'_>, lang: Lang) -> SettingsOutcome {
    let mut out = SettingsOutcome::default();
    let p = theme::palette(ui);
    theme::page_header(ui, T::GeneralSection.get(lang), None);
    let mut rows = Rows::new();
    // Wide enough for an error under the switch.
    let width = if st.autostart_err.is_some() {
        CONTROL_WIDTH
    } else {
        SWITCH_WIDTH
    };
    rows.row(ui, T::StartWithWindows.get(lang), None, width, |ui, _| {
        let mut auto = st.autostart;
        if ui
            .add_enabled_ui(!st.installing, |ui| {
                theme::toggle(ui, &mut auto, T::StartWithWindows.get(lang))
            })
            .inner
            .changed()
        {
            out.autostart = Some(auto);
        }
        if let Some(e) = st.autostart_err {
            error_line(ui, e);
        }
    });
    let update_label = |m: UpdateMode| match m {
        UpdateMode::Auto => T::UpdateModeAuto.get(lang),
        UpdateMode::Ask => T::UpdateModeAsk.get(lang),
        UpdateMode::Off => T::UpdateModeOff.get(lang),
    };
    rows.row(
        ui,
        T::UpdateMode.get(lang),
        Some(T::UpdateModeHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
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
        },
    );
    let theme_label = |t: Theme| match t {
        Theme::System => T::ThemeSystem.get(lang),
        Theme::Light => T::ThemeLight.get(lang),
        Theme::Dark => T::ThemeDark.get(lang),
    };
    rows.row(ui, T::Theme.get(lang), None, CONTROL_WIDTH, |ui, label| {
        let w = ui.available_width();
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
    rows.row(
        ui,
        T::Language.get(lang),
        None,
        CONTROL_WIDTH,
        |ui, label| {
            let w = ui.available_width();
            egui::ComboBox::from_id_salt("language")
                .width(w)
                .selected_text(lang_label(st.draft.language))
                .show_ui(ui, |ui| {
                    for l in [
                        LanguagePref::System,
                        LanguagePref::Dutch,
                        LanguagePref::English,
                    ] {
                        out.changed |= ui
                            .selectable_value(&mut st.draft.language, l, lang_label(l))
                            .changed();
                    }
                })
                .response
                .labelled_by(label);
        },
    );

    theme::group_title(ui, T::DataSection.get(lang));
    let mut rows = Rows::new();
    rows.row(ui, T::StatsRow.get(lang), None, CONTROL_WIDTH, |ui, _| {
        if theme::secondary_button(ui, T::ResetStats.get(lang)).clicked() {
            out.reset_stats = true;
        }
    });
    let installing = st.installing;
    rows.row(
        ui,
        T::AppDataRow.get(lang),
        Some(T::RemoveDataHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, _| {
            ui.add_enabled_ui(!installing, |ui| {
                if theme::secondary_button_colored(ui, T::RemoveData.get(lang), p.error).clicked() {
                    out.remove_data = true;
                }
            });
        },
    );
    out.without_install_conflicts(st.installing)
}

/// A button clicked in the save bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarAction {
    Save,
    /// The fields to fix are under Connection.
    ToConnection,
}

/// Whether the save bar shows: only while there is something to tell. Edits not applied
/// yet, a save that failed, or for `shown_for` after a save that worked.
pub fn save_bar_shown(
    state: &SaveState,
    since_saved: Option<std::time::Duration>,
    shown_for: std::time::Duration,
) -> bool {
    match state {
        SaveState::Idle => false,
        SaveState::Pending | SaveState::Invalid | SaveState::Error(_) => true,
        SaveState::Saved => since_saved.is_some_and(|t| t < shown_for),
    }
}

/// Pending edits on Connection are applied when the user leaves it, never dropped (#28).
pub fn commits_on_leaving(before: views::Section, now: views::Section) -> bool {
    before == views::Section::Connection && now != views::Section::Connection
}

/// The button in the save bar and its text: only one that does something now. Saving with a
/// field that needs fixing is refused, so on Connection there is none (fixing the field
/// saves by itself). Only a field that shows on Connection can block saving (one hidden by
/// the transport is not checked), so elsewhere the button leads there.
pub fn bar_button(state: &SaveState, on_connection: bool) -> Option<(BarAction, T)> {
    match state {
        SaveState::Pending => Some((BarAction::Save, T::Save)),
        SaveState::Error(_) => Some((BarAction::Save, T::TryAgain)),
        SaveState::Invalid if !on_connection => Some((BarAction::ToConnection, T::OvToConnection)),
        SaveState::Idle | SaveState::Saved | SaveState::Invalid => None,
    }
}

/// The text in the save bar: at most two lines, the height the bar keeps free for it. Of a
/// longer one (an error from Windows) the rest shows on hover and with the keyboard focus,
/// which only such a text takes; a screen reader always gets all of it.
fn bar_text(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        color,
        ui.available_width(),
    );
    job.wrap.max_rows = 2;
    let elided = ui.fonts_mut(|f| f.layout_job(job.clone())).elided;
    let mut label = egui::Label::new(job).wrap();
    if elided {
        label = label.sense(egui::Sense::focusable_noninteractive());
    }
    // On hover the label shows the whole text by itself.
    let r = ui.add(label);
    if elided && r.has_focus() && !r.hovered() {
        r.show_tooltip_text(text);
    }
}

/// The save bar: save state on the left, [`bar_button`] on the right.
pub fn action_bar(
    ui: &mut egui::Ui,
    state: &SaveState,
    on_connection: bool,
    lang: Lang,
) -> Option<BarAction> {
    let p = theme::palette(ui);
    let mut action = None;
    let elsewhere = *state == SaveState::Invalid && !on_connection;
    let row = egui::vec2(ui.available_width(), theme::save_bar_row_height(ui));
    ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_height(row.y);
        if let Some((a, text)) = bar_button(state, on_connection) {
            let text = text.get(lang);
            let r = match a {
                BarAction::Save => theme::primary_button(ui, text),
                BarAction::ToConnection => theme::secondary_button(ui, text),
            };
            if r.clicked() {
                action = Some(a);
            }
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let (icon, text, color) = match state {
                SaveState::Idle => (None, String::new(), p.weak),
                SaveState::Pending => (
                    Some(Icon::Info),
                    T::PendingApply.get(lang).to_owned(),
                    p.warn,
                ),
                SaveState::Saved => (Some(Icon::Ok), T::Saved.get(lang).to_owned(), p.ok),
                SaveState::Invalid if elsewhere => (
                    Some(Icon::Error),
                    T::NotSavedConnection.get(lang).to_owned(),
                    p.error,
                ),
                SaveState::Invalid => {
                    (Some(Icon::Error), T::NotSaved.get(lang).to_owned(), p.error)
                }
                SaveState::Error(e) => (
                    Some(Icon::Error),
                    T::SaveFailed.get(lang).replace("{}", e),
                    p.error,
                ),
            };
            if let Some(i) = icon {
                theme::icon(ui, i, color);
            }
            bar_text(ui, &text, color);
        });
    });
    action
}

/// What the About page shows besides the fixed texts.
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

/// A button clicked on the About page.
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

/// The About page.
pub fn about_page(ui: &mut egui::Ui, v: &AboutView<'_>, lang: Lang) -> Option<AboutAction> {
    let p = theme::palette(ui);
    let mut action = None;
    ui.horizontal_top(|ui| {
        if let Some(tex) = v.logo {
            ui.add(
                egui::Image::new((tex.id(), egui::vec2(UNIT * 6.0, UNIT * 6.0)))
                    .alt_text("Teams HA Link"),
            );
        }
        ui.vertical(|ui| {
            theme::page_header(
                ui,
                &format!("Teams HA Link {APP_VERSION}"),
                Some(T::NoAdmin.get(lang)),
            );
        });
    });
    let mut rows = Rows::new();
    rows.row(
        ui,
        T::Architecture.get(lang),
        None,
        CONTROL_WIDTH,
        |ui, _| {
            theme::value(ui, arch_name(), false);
        },
    );
    rows.row(
        ui,
        T::UpdateMode.get(lang),
        v.update_status,
        CONTROL_WIDTH,
        |ui, _| {
            if v.update_ready && theme::primary_button(ui, T::InstallUpdateNow.get(lang)).clicked()
            {
                action = Some(AboutAction::InstallUpdate);
            }
            if v.can_check_updates
                && theme::secondary_button(ui, T::CheckForUpdates.get(lang)).clicked()
            {
                action = Some(AboutAction::CheckForUpdates);
            }
            if !v.installed
                && v.installing.is_none()
                && theme::secondary_button(ui, T::InstallButton.get(lang)).clicked()
            {
                action = Some(AboutAction::Install);
            }
        },
    );
    if let Some(progress) = &v.installing {
        ui.add_space(UNIT / 2.0);
        install_progress(ui, progress);
    }
    if let Some(e) = v.install_err {
        ui.add_space(UNIT / 2.0);
        theme::callout(
            ui,
            Callout::Error,
            &T::InstallFailed.get(lang).replace("{}", e),
        );
    }
    rows.row(
        ui,
        T::HelpGroup.get(lang),
        Some(T::DiagnosticsHelp.get(lang)),
        CONTROL_WIDTH,
        |ui, _| {
            if theme::secondary_button(ui, T::CopyDiagnostics.get(lang)).clicked() {
                action = Some(AboutAction::CopyDiagnostics);
            }
            if theme::secondary_button(ui, T::OpenLogFolder.get(lang)).clicked() {
                action = Some(AboutAction::OpenLogFolder);
            }
            if v.copied {
                ui.horizontal(|ui| {
                    theme::icon(ui, Icon::Ok, p.ok);
                    ui.add(egui::Label::new(RichText::new(T::Copied.get(lang)).color(p.ok)).wrap());
                });
            }
        },
    );
    rows.row(ui, T::ReadMore.get(lang), None, CONTROL_WIDTH, |ui, _| {
        if theme::secondary_button(ui, T::Manual.get(lang)).clicked() {
            action = Some(AboutAction::Manual);
        }
        if theme::secondary_button(ui, T::Repository.get(lang)).clicked() {
            action = Some(AboutAction::Repository);
        }
    });
    rows.row(
        ui,
        T::Licence.get(lang),
        Some(T::Disclaimer.get(lang)),
        CONTROL_WIDTH,
        |ui, _| {
            theme::value(ui, "MIT © 2026 Martijn Hoogenbosch", false);
        },
    );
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

    /// The row tells what Home Assistant really gets, not what the switch says (#121
    /// review B1): a switch turned off while saving is blocked still shows the value that
    /// goes out, marked as not applied yet; and the other way round. Only a refused or
    /// failed save is "not applied yet".
    #[test]
    fn a_switch_row_follows_what_is_sent() {
        let sent = || Some(("3 min".to_owned(), false));
        assert_eq!(
            switched_value(sent(), false, true, Lang::Nl),
            (("3 min".to_owned(), false), true)
        );
        assert_eq!(
            switched_value(sent(), true, true, Lang::Nl),
            (("3 min".to_owned(), false), false)
        );
        assert_eq!(
            switched_value(None, true, true, Lang::Nl),
            (("niet gestuurd".to_owned(), false), true)
        );
        assert_eq!(
            switched_value(None, false, true, Lang::En),
            (("not sent".to_owned(), false), false)
        );
        // Saved, the engine not yet caught up: the value it sends, no "not applied" flash.
        assert_eq!(
            switched_value(sent(), false, false, Lang::Nl),
            (("3 min".to_owned(), false), false)
        );
    }

    /// A learned fingerprint could not be written and the draft is invalid: the error stays
    /// until a write succeeds, and only then the bar is about the field.
    #[test]
    fn a_refused_save_does_not_hide_a_failed_write() {
        let mut file = SettingsFile::default();
        assert!(!file.behind());
        assert_eq!(file.after_refusal(), SaveState::Invalid);
        for _ in 0..2 {
            assert_eq!(
                file.wrote(Err("disk full".into()), &SaveState::Idle, false, || true),
                Some(SaveState::Error("disk full".into()))
            );
            assert!(file.behind());
            assert_eq!(file.after_refusal(), SaveState::Error("disk full".into()));
        }
        for on_connection in [true, false] {
            assert_eq!(
                bar_button(&file.after_refusal(), on_connection),
                Some((BarAction::Save, T::TryAgain))
            );
        }
        file.wrote(Ok(()), &SaveState::Idle, false, || true);
        assert!(!file.behind());
        assert_eq!(file.after_refusal(), SaveState::Invalid);
    }

    /// Later a write works that is no save by the user: nothing else would take the error
    /// away.
    #[test]
    fn a_write_that_works_ends_the_error_of_an_earlier_one() {
        let error = SaveState::Error("disk full".into());
        let after = |shown: &SaveState, pending, valid| {
            let mut file = SettingsFile::default();
            file.wrote(Err("disk full".into()), &SaveState::Idle, false, || true);
            file.wrote(Ok(()), shown, pending, || valid)
        };
        assert_eq!(after(&error, false, true), Some(SaveState::Idle));
        assert_eq!(after(&error, false, false), Some(SaveState::Invalid));
        for valid in [true, false] {
            assert_eq!(after(&error, true, valid), Some(SaveState::Pending));
        }
        // What the bar says about something else stays.
        let other = SaveState::Error("no key".into());
        for shown in [
            SaveState::Idle,
            SaveState::Pending,
            SaveState::Saved,
            SaveState::Invalid,
            other.clone(),
        ] {
            assert_eq!(after(&shown, false, true), None, "{shown:?}");
        }
        // And without an earlier failed write there is nothing to end.
        let mut file = SettingsFile::default();
        assert_eq!(file.wrote(Ok(()), &other, false, || true), None);
    }

    #[test]
    fn the_save_bar_shows_only_with_something_to_tell() {
        use std::time::Duration;
        let shown = Duration::from_secs(3);
        let s = |state: SaveState, since: Option<u64>| {
            save_bar_shown(&state, since.map(Duration::from_secs), shown)
        };
        assert!(!s(SaveState::Idle, None));
        assert!(s(SaveState::Pending, None));
        assert!(s(SaveState::Invalid, None));
        assert!(s(SaveState::Error("disk full".into()), None));
        assert!(s(SaveState::Saved, Some(1)));
        assert!(!s(SaveState::Saved, Some(3)));
        assert!(!s(SaveState::Saved, None));
    }

    #[test]
    fn the_save_bar_has_only_a_button_that_does_something() {
        let failed = SaveState::Error("disk full".into());
        for on_connection in [true, false] {
            let b = |state: &SaveState| bar_button(state, on_connection);
            assert_eq!(b(&SaveState::Idle), None);
            assert_eq!(b(&SaveState::Saved), None);
            assert_eq!(b(&SaveState::Pending), Some((BarAction::Save, T::Save)));
            assert_eq!(b(&failed), Some((BarAction::Save, T::TryAgain)));
        }
        assert_eq!(bar_button(&SaveState::Invalid, true), None);
        assert_eq!(
            bar_button(&SaveState::Invalid, false),
            Some((BarAction::ToConnection, T::OvToConnection))
        );
    }

    #[test]
    fn leaving_connection_applies_its_edits() {
        use views::Section;
        for s in Section::ALL {
            assert_eq!(
                commits_on_leaving(Section::Connection, s),
                s != Section::Connection
            );
            if s != Section::Connection {
                assert!(!commits_on_leaving(s, Section::Connection));
                assert!(!commits_on_leaving(s, s));
            }
        }
    }

    #[test]
    fn unknown_is_its_own_value() {
        assert_eq!(
            tri_value(Tri::Unknown, T::YesLower, T::NoLower, true, Lang::Nl),
            ("onbekend".to_owned(), false)
        );
        assert_eq!(
            tri_value(Tri::Off, T::YesLower, T::NoLower, true, Lang::Nl),
            ("nee".to_owned(), false)
        );
        assert_eq!(
            tri_value(Tri::On, T::YesLower, T::NoLower, true, Lang::Nl),
            ("ja".to_owned(), true)
        );
    }
}
