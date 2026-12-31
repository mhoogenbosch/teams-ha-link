//! Platform-independent parts of the window: the menu with the connection state, the
//! Overview page (state, problems, meeting time) and the list of problems. The pages with
//! settings live in `forms`.

use egui::{self, Color32, RichText};

use super::theme::{self, Callout, Palette, UNIT};
use crate::core::engine::{Feature, LimitReason, MqttStatus, UiState, Warning, is_plaintext};
use crate::core::i18n::{Lang, T};
use crate::core::install::{DeleteError, InstallError};
use crate::core::mqtt::REFUSED;
use crate::core::screenshare::SharingState;
use crate::core::signals::Tri;
use crate::core::stats::Summary;
use crate::core::tls;
use crate::core::tls::TlsError;

/// The parts of the window, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Overview,
    Sensors,
    Notifications,
    Connection,
    General,
    About,
}

impl Section {
    pub const ALL: [Section; 6] = [
        Section::Overview,
        Section::Sensors,
        Section::Notifications,
        Section::Connection,
        Section::General,
        Section::About,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Section::Overview => T::NavOverview,
            Section::Sensors => T::NavSensors,
            Section::Notifications => T::NavNotifications,
            Section::Connection => T::NavConnection,
            Section::General => T::GeneralSection,
            Section::About => T::NavAbout,
        }
        .get(lang)
    }
}

/// Connection state for the menu: text and the colour of its dot. The text carries the
/// meaning; the colour only repeats it.
pub fn mqtt_status(s: &MqttStatus, lang: Lang, p: &Palette) -> (&'static str, Color32) {
    match s {
        MqttStatus::Connected => (T::MqttConnected.get(lang), p.accent),
        MqttStatus::Connecting => (T::MqttConnecting.get(lang), p.warn),
        MqttStatus::Disabled => (T::MqttDisabled.get(lang), p.off),
        MqttStatus::NotConfigured => (T::MqttNotConfigured.get(lang), p.off),
        MqttStatus::InvalidSettings => (T::MqttNotConfigured.get(lang), p.error),
        MqttStatus::Away => (T::MqttAway.get(lang), p.off),
        MqttStatus::Disconnected(_) => (T::MqttDisconnected.get(lang), p.error),
    }
}

/// Shortens `s` to `n` characters, with an ellipsis when it was longer.
pub fn truncate(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// `s` with its first letter in upper case.
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// What the menu shows besides the items.
#[derive(Clone, Copy, Debug)]
pub struct MenuInfo<'a> {
    pub mqtt: &'a MqttStatus,
    /// The saved broker host, under the connection state.
    pub host: &'a str,
    /// Problems on the Overview page, as a count on its item.
    pub problems: usize,
}

/// The menu: a column with the connection state at the bottom (`side`), or for a narrow
/// window a bar of items with the connection state on the line under it.
pub fn menu(ui: &mut egui::Ui, section: &mut Section, info: &MenuInfo<'_>, lang: Lang, side: bool) {
    let items = |ui: &mut egui::Ui, section: &mut Section, width: Option<f32>| {
        for s in Section::ALL {
            let badge = if s == Section::Overview {
                info.problems
            } else {
                0
            };
            let name = if badge > 0 {
                format!(
                    "{}, {}",
                    s.label(lang),
                    T::NavProblems.get(lang).replace("{}", &badge.to_string())
                )
            } else {
                s.label(lang).to_owned()
            };
            if theme::nav_item(ui, s.label(lang), *section == s, badge, width, &name).clicked() {
                *section = s;
            }
        }
    };
    if side {
        ui.spacing_mut().item_spacing.y = UNIT / 2.0;
        let w = ui.available_width();
        items(ui, section, Some(w));
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            connection_state(ui, info, lang, true);
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(UNIT / 2.0, UNIT / 2.0);
            items(ui, section, None);
        });
        connection_state(ui, info, lang, false);
    }
}

/// The connection state: a dot, the state and the broker host. In the column on two lines,
/// in the bar on one.
fn connection_state(ui: &mut egui::Ui, info: &MenuInfo<'_>, lang: Lang, column: bool) {
    let p = theme::palette(ui);
    let (text, color) = mqtt_status(info.mqtt, lang, &p);
    let text = capitalize(text);
    let dot = |ui: &mut egui::Ui| {
        let size = ui.text_style_height(&egui::TextStyle::Body);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size * 0.7, size), egui::Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), size * 0.25, color);
    };
    let host = truncate(info.host, 60);
    if column {
        // bottom_up: the host first, so it ends up under the state.
        if !host.is_empty() {
            ui.horizontal(|ui| {
                // Under the state text, past the dot.
                ui.add_space(ui.text_style_height(&egui::TextStyle::Body) * 0.7 + UNIT / 2.0);
                ui.add(egui::Label::new(RichText::new(host).small().color(p.weak)).wrap());
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = UNIT / 2.0;
            dot(ui);
            ui.add(egui::Label::new(RichText::new(text).strong().color(p.text)).wrap());
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = UNIT / 2.0;
            dot(ui);
            ui.label(RichText::new(text).strong().color(p.text));
            if !host.is_empty() {
                ui.label(RichText::new(host).color(p.weak));
            }
        });
    }
}

/// Callouts for a list of warnings. The plaintext warnings become one callout: the most
/// severe one in full, the others as a short list (#32).
pub fn warning_callouts(warnings: &[Warning], lang: Lang) -> Vec<(Callout, String)> {
    issues_for(warnings, lang)
        .into_iter()
        .map(|i| (i.kind, i.text))
        .collect()
}

/// One problem on the Overview page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub kind: Callout,
    pub title: &'static str,
    pub text: String,
    /// The button text and where it leads.
    pub button: Option<(&'static str, Section)>,
}

/// A SHA-256 fingerprint in hex, as shown (`AB:CD:…`).
pub fn fingerprint_text(hex: &str) -> String {
    tls::parse_fingerprint(hex)
        .map(|f| tls::fingerprint_display(&f))
        .unwrap_or_default()
}

/// Title and text for a refused certificate: why, and its fingerprint. `None` for other
/// warnings.
pub fn refused_cert(w: &Warning, lang: Lang) -> Option<(T, String)> {
    let (title, why, label) = match w {
        Warning::CertChanged(_) => (
            T::PrCertChanged,
            T::CertChangedWarning,
            T::CertNewFingerprint,
        ),
        // Nothing to compare with, so it may well be the same certificate as before.
        Warning::CertPinDamaged(_) => (
            T::PrCertPinDamaged,
            T::CertPinDamagedWarning,
            T::CertBrokerFingerprint,
        ),
        _ => return None,
    };
    let text = format!(
        "{}\n{} {}",
        why.get(lang),
        label.get(lang),
        fingerprint_text(w.refused_certificate()?)
    );
    Some((title, text))
}

/// Why TLS could not be set up, in the user's language; a text from Windows or the TLS
/// library stays as it came.
pub fn tls_text(e: &TlsError, lang: Lang) -> String {
    let with = |t: T, detail: &str| t.get(lang).replace("{}", detail);
    match e {
        TlsError::NoRoots => T::TlsNoRoots.get(lang).to_owned(),
        TlsError::CaFileUnreadable(d) => with(T::TlsCaUnreadable, d),
        TlsError::CaFileTooLarge => T::TlsCaTooLarge.get(lang).to_owned(),
        TlsError::CaFileNoCertificates => T::TlsCaNoCertificates.get(lang).to_owned(),
        TlsError::CaFileInvalid(d) => with(T::TlsCaInvalid, d),
        TlsError::Rustls(d) => with(T::TlsRefused, d),
    }
}

/// Why installing stopped, in the user's language; a text from Windows stays as it came.
pub fn install_error_text(e: &InstallError, lang: Lang) -> String {
    let with = |t: T, detail: &str| t.get(lang).replace("{}", detail);
    let plain = |t: T| t.get(lang).to_owned();
    match e {
        InstallError::NoAppDataFolder => plain(T::InstNoAppData),
        InstallError::FolderIsLink => plain(T::InstFolderIsLink),
        InstallError::ReadOwnExe(d) => with(T::InstReadOwnExe, d),
        InstallError::OwnExeTooLarge => plain(T::InstOwnExeTooLarge),
        InstallError::CreateFolder(d) => with(T::InstCreateFolder, d),
        InstallError::WriteCopy(d) => with(T::InstWriteCopy, d),
        InstallError::ReadCopyBack(d) => with(T::InstReadCopyBack, d),
        InstallError::CopyTooLarge => plain(T::InstCopyTooLarge),
        InstallError::CopyDiffers => plain(T::InstCopyDiffers),
        InstallError::MarkUpdate(d) => with(T::InstMarkUpdate, d),
        InstallError::RollbackNotPlain => plain(T::InstRollbackNotPlain),
        InstallError::RemoveOldRollback(d) => with(T::InstRemoveOldRollback, d),
        InstallError::KeepPrevious(d) => with(T::InstKeepPrevious, d),
        InstallError::ReplaceExe(d) => with(T::InstReplaceExe, d),
        InstallError::StartInstalledCopy(d) => with(T::InstStartCopy, d),
        InstallError::StartWorker(d) => with(T::InstStartWorker, d),
        InstallError::Stopped => plain(T::InstStopped),
    }
}

/// Why deleting the download did not work, in the user's language; a text from Windows
/// stays as it came.
pub fn delete_error_text(e: &DeleteError, lang: Lang) -> String {
    let with = |t: T, detail: &str| t.get(lang).replace("{}", detail);
    let plain = |t: T| t.get(lang).to_owned();
    match e {
        DeleteError::InstalledCopy => plain(T::DelInstalledCopy),
        DeleteError::ReadOwnExe(d) => with(T::DelReadOwnExe, d),
        DeleteError::OwnExeTooLarge => plain(T::DelOwnExeTooLarge),
        DeleteError::Open(d) => with(T::DelOpen, d),
        DeleteError::Inspect(d) => with(T::DelInspect, d),
        DeleteError::NotPlainFile => plain(T::DelNotPlainFile),
        DeleteError::Differs => plain(T::DelDiffers),
        DeleteError::Delete(d) => with(T::DelDelete, d),
        DeleteError::InUse(last) => with(T::DelInUse, last.detail().unwrap_or("")),
    }
}

/// Why the connection dropped: a refusal by the broker in the user's language with the
/// broker's code; other reasons come from the network or MQTT library and stay as they are.
fn disconnect_text(reason: &str, lang: Lang) -> String {
    match reason.strip_prefix(REFUSED) {
        Some(code) => T::PrRefused.get(lang).replace("{}", &truncate(code, 60)),
        None => format!("MQTT: {}", truncate(reason, 120)),
    }
}

fn issues_for(warnings: &[Warning], lang: Lang) -> Vec<Issue> {
    let to_conn = Some((T::OvToConnection.get(lang), Section::Connection));
    let mut out = Vec::new();
    let mut plain: Vec<&Warning> = warnings.iter().filter(|w| is_plaintext(w)).collect();
    // Most severe first.
    plain.sort_by_key(|w| match w {
        Warning::PlaintextPublic => 0,
        Warning::PlaintextCredentials => 1,
        _ => 2,
    });
    if let Some((first, rest)) = plain.split_first() {
        let full = match first {
            Warning::PlaintextPublic => T::PlaintextWarning,
            Warning::PlaintextCredentials => T::PlaintextCredentialsWarning,
            _ => T::PlaintextAnyNetworkWarning,
        };
        let mut text = full.get(lang).to_owned();
        if !rest.is_empty() {
            text.push('\n');
            text.push_str(T::PlaintextAlso.get(lang));
            for w in rest {
                let short = match w {
                    Warning::PlaintextPublic => T::PlaintextPublicShort,
                    Warning::PlaintextCredentials => T::PlaintextCredentialsShort,
                    _ => T::PlaintextAnyNetworkShort,
                };
                text.push_str("\n• ");
                text.push_str(short.get(lang));
            }
        }
        out.push(Issue {
            kind: Callout::Warning,
            title: T::PrPlaintext.get(lang),
            text,
            button: to_conn,
        });
    }
    for w in warnings.iter().filter(|w| !is_plaintext(w)) {
        let (kind, title, text, button) = match w {
            Warning::SelfSigned => (
                Callout::Warning,
                T::PrSelfSigned,
                T::SelfSignedWarning.get(lang).to_owned(),
                to_conn,
            ),
            Warning::RapidDisconnects => (
                Callout::Warning,
                T::PrRapid,
                T::RapidDisconnectsWarning.get(lang).to_owned(),
                None,
            ),
            Warning::TlsSetup(e) => (Callout::Error, T::PrTls, tls_text(e, lang), to_conn),
            Warning::DuplicateDeviceId => (
                Callout::Warning,
                T::PrDuplicate,
                T::DuplicateDeviceIdWarning.get(lang).to_owned(),
                to_conn,
            ),
            Warning::CertChanged(_) | Warning::CertPinDamaged(_) => {
                let Some((title, text)) = refused_cert(w, lang) else {
                    continue;
                };
                let button = Some((T::PrViewCertificate.get(lang), Section::Connection));
                (Callout::Error, title, text, button)
            }
            // Handled above.
            Warning::PlaintextPublic
            | Warning::PlaintextCredentials
            | Warning::PlaintextAnyNetwork => continue,
        };
        out.push(Issue {
            kind,
            title: title.get(lang),
            text,
            button,
        });
    }
    out
}

/// Every problem the Overview page shows (and the menu counts): the connection first, then
/// the warnings.
pub fn issues(u: &UiState, lang: Lang) -> Vec<Issue> {
    let to_conn = Some((T::OvToConnection.get(lang), Section::Connection));
    // A changed certificate or a failed TLS setup already says that there is no
    // connection, and why.
    let explained = u
        .warnings
        .iter()
        .any(|w| w.refused_certificate().is_some() || matches!(w, Warning::TlsSetup(_)));
    let mut out = Vec::new();
    match &u.mqtt {
        MqttStatus::Disconnected(reason) if !explained => out.push(Issue {
            kind: Callout::Error,
            title: T::PrNoConnection.get(lang),
            text: disconnect_text(reason, lang),
            button: to_conn,
        }),
        MqttStatus::InvalidSettings => out.push(Issue {
            kind: Callout::Error,
            title: T::PrInvalidSettings.get(lang),
            text: T::PrInvalidSettingsText.get(lang).to_owned(),
            button: to_conn,
        }),
        _ => {}
    }
    out.extend(issues_for(&u.warnings, lang));
    // Errors before warnings; otherwise in the order above.
    out.sort_by_key(|i| match i.kind {
        Callout::Error => 0,
        Callout::Warning => 1,
        Callout::Info => 2,
    });
    out
}

/// The headline and the line under it (microphone, camera and screen, only in a meeting).
fn headline(u: &UiState, lang: Lang) -> (&'static str, Option<String>) {
    let d = &u.derived;
    if u.mqtt == MqttStatus::NotConfigured {
        return (
            T::OvFirstStart.get(lang),
            Some(T::OvFirstStartSub.get(lang).to_owned()),
        );
    }
    if d.teams_running == Tri::Off {
        return (
            T::OvTeamsNotRunning.get(lang),
            Some(T::OvTeamsNotRunningSub.get(lang).to_owned()),
        );
    }
    if d.teams_running == Tri::Unknown && d.in_meeting == Tri::Unknown {
        return (
            T::OvNothingKnown.get(lang),
            Some(T::OvNothingKnownSub.get(lang).to_owned()),
        );
    }
    let title = match d.in_meeting {
        Tri::On => T::OvInMeeting,
        Tri::Off => T::OvNotInMeeting,
        Tri::Unknown => T::OvMeetingUnknown,
    }
    .get(lang);
    // Microphone, camera and screen only matter during a meeting (#121 review N2).
    if d.in_meeting != Tri::On {
        return (title, None);
    }
    let pick = |t: Tri, on: T, off: T, unknown: T| match t {
        Tri::On => on.get(lang),
        Tri::Off => off.get(lang),
        Tri::Unknown => unknown.get(lang),
    };
    let mut parts = vec![
        pick(
            d.teams_mic_muted,
            T::OvMicMuted,
            T::OvMicOn,
            T::OvMicUnknown,
        ),
        pick(d.video_on, T::OvCamOn, T::OvCamOff, T::OvCamUnknown),
    ];
    // Only when the user lets the app look for screen sharing (#3).
    if let SharingState::Detected(t) = u.sharing {
        parts.push(pick(
            t,
            T::OvScreenShared,
            T::OvScreenNotShared,
            T::OvScreenUnknown,
        ));
    }
    (title, Some(format!("{}.", capitalize(&parts.join(", ")))))
}

/// The top of the Overview page: one sentence about the state with microphone, camera and
/// screen under it, then a block per problem. Returns the section a button leads to.
pub fn overview_top(ui: &mut egui::Ui, u: &UiState, lang: Lang) -> Option<Section> {
    let mut go = None;
    let (title, sub) = headline(u, lang);
    theme::page_header(ui, title, sub.as_deref());
    if u.mqtt == MqttStatus::NotConfigured {
        if theme::primary_button(ui, T::OvToConnection.get(lang)).clicked() {
            go = Some(Section::Connection);
        }
        ui.add_space(UNIT * 1.5);
    }
    for i in issues(u, lang) {
        let button = i.button.map(|(b, _)| (b, true));
        if theme::problem(ui, i.kind, i.title, &i.text, button) {
            go = i.button.map(|(_, s)| s);
        }
    }
    go
}

/// Minutes as "50 min", "4 h 10" or "4 h".
pub fn duration_text(minutes: u64, lang: Lang) -> String {
    let (h, m) = (minutes / 60, minutes % 60);
    let hs = T::HoursShort.get(lang);
    match (h, m) {
        (0, m) => format!("{m} {}", T::MinutesShort.get(lang)),
        (h, 0) => format!("{h} {hs}"),
        (h, m) => format!("{h} {hs} {m}"),
    }
}

/// The rows under the bars: period, meeting time and number of meetings.
pub fn totals(sum: &Summary, lang: Lang) -> [(&'static str, String, String); 5] {
    let mt = T::MeetingsWord.get(lang);
    [
        (T::Today, sum.minutes_today, u64::from(sum.meetings_today)),
        (
            T::Yesterday,
            sum.minutes_yesterday,
            u64::from(sum.meetings_yesterday),
        ),
        (T::ThisWeek, sum.minutes_week, u64::from(sum.meetings_week)),
        (
            T::LastWeek,
            sum.minutes_last_week,
            u64::from(sum.meetings_last_week),
        ),
        (T::Total, sum.minutes_total, sum.meetings_total),
    ]
    .map(|(caption, minutes, meetings)| {
        (
            caption.get(lang),
            duration_text(minutes, lang),
            format!("{meetings} {mt}"),
        )
    })
}

/// Meeting time on the Overview page: a bar per day for the last 14 days (today last),
/// then the totals. Before the first meeting a sentence instead of empty bars.
pub fn overview_stats(ui: &mut egui::Ui, u: &UiState, lang: Lang) {
    let p = theme::palette(ui);
    let sum = &u.summary;
    theme::group_title(ui, T::Totals.get(lang));
    let empty = sum.minutes_total == 0 && sum.history.iter().all(|h| h.minutes == 0);
    if empty {
        ui.add(egui::Label::new(RichText::new(T::NoStatsYet.get(lang)).color(p.weak)).wrap());
        return;
    }
    if !sum.history.is_empty() {
        let values: Vec<u64> = sum.history.iter().map(|h| h.minutes).collect();
        let tips: Vec<String> = sum
            .history
            .iter()
            .map(|h| {
                format!(
                    "{}: {}, {} {}",
                    h.date,
                    duration_text(h.minutes, lang),
                    h.meetings,
                    T::MeetingsWord.get(lang)
                )
            })
            .collect();
        ui.add_space(UNIT / 2.0);
        theme::bars(ui, &values, &tips, T::Totals.get(lang));
        ui.horizontal(|ui| {
            let ago = T::DaysAgo
                .get(lang)
                .replace("{}", &(sum.history.len() - 1).to_string());
            ui.label(RichText::new(ago).small().color(p.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(T::TodayLower.get(lang)).small().color(p.weak));
            });
        });
        ui.add_space(UNIT);
    }
    egui::Grid::new("totals")
        .num_columns(3)
        .spacing([UNIT * 3.0, UNIT / 2.0])
        .show(ui, |ui| {
            for (caption, time, meetings) in totals(sum, lang) {
                ui.label(RichText::new(caption).color(p.weak));
                ui.label(RichText::new(time).strong().color(p.text));
                ui.label(RichText::new(meetings).color(p.weak));
                ui.end_row();
            }
        });
}

/// Translated name of a feature.
pub fn feature_text(f: Feature, lang: Lang) -> &'static str {
    match f {
        Feature::TeamsLogs => T::FeatTeamsLogs,
        Feature::ProcessList => T::FeatProcessList,
        Feature::AudioSessions => T::FeatAudioSessions,
        Feature::SystemMic => T::FeatSystemMic,
        Feature::PrivacyRegistry => T::FeatPrivacyRegistry,
        Feature::UiAutomation => T::FeatUiAutomation,
        Feature::Toasts => T::FeatToasts,
        Feature::NetworkInfo => T::FeatNetworkInfo,
        Feature::SessionEvents => T::FeatSessionEvents,
        Feature::Autostart => T::FeatAutostart,
        Feature::Shortcut => T::FeatShortcut,
    }
    .get(lang)
}

/// "Feature: reason" for the Limited functions list, translated. The raw error code stays
/// in the log and the diagnostics.
pub fn limitation_text(f: Feature, r: &LimitReason, lang: Lang) -> String {
    let reason = match r {
        LimitReason::AccessDenied => T::ReasonNoAccess,
        LimitReason::NotFound(_) => match f {
            Feature::SystemMic => T::ReasonNoMicrophone,
            Feature::AudioSessions => T::ReasonNoAudioDevice,
            _ => T::ReasonNotFound,
        },
        LimitReason::Unavailable(_) => T::ReasonNotAvailable,
    };
    format!("{}: {}", feature_text(f, lang), reason.get(lang))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::engine::PlatformError;

    /// #32: the three plaintext warnings become one callout, most severe first.
    #[test]
    fn plaintext_warnings_are_combined() {
        let w = [
            Warning::PlaintextAnyNetwork,
            Warning::RapidDisconnects,
            Warning::PlaintextCredentials,
            Warning::PlaintextPublic,
        ];
        let c = warning_callouts(&w, Lang::En);
        assert_eq!(c.len(), 2);
        assert!(c[0].1.starts_with(T::PlaintextWarning.get(Lang::En)));
        assert!(c[0].1.contains(T::PlaintextCredentialsShort.get(Lang::En)));
        assert!(c[0].1.contains(T::PlaintextAnyNetworkShort.get(Lang::En)));
        assert_eq!(c[1].1, T::RapidDisconnectsWarning.get(Lang::En));
        let single = warning_callouts(&[Warning::PlaintextCredentials], Lang::Nl);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].1, T::PlaintextCredentialsWarning.get(Lang::Nl));
    }

    /// Every warning and every connection problem is on the Overview page, with a title;
    /// a changed certificate does not also count as "no connection".
    #[test]
    fn every_problem_is_listed_once() {
        let mut u = UiState {
            mqtt: MqttStatus::Disconnected("connection refused".into()),
            warnings: vec![
                Warning::SelfSigned,
                Warning::RapidDisconnects,
                Warning::DuplicateDeviceId,
                Warning::PlaintextCredentials,
            ],
            ..UiState::default()
        };
        let list = issues(&u, Lang::Nl);
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].title, T::PrNoConnection.get(Lang::Nl));
        assert!(list[0].text.contains("connection refused"));
        u.warnings.push(Warning::CertChanged("ab".repeat(32)));
        let list = issues(&u, Lang::Nl);
        assert_eq!(list.len(), 5);
        let cert = list
            .iter()
            .find(|i| i.title == T::PrCertChanged.get(Lang::Nl))
            .unwrap();
        assert!(cert.text.contains("AB:AB"));
        assert!(cert.text.contains(T::CertNewFingerprint.get(Lang::Nl)));
        assert_eq!(cert.button.unwrap().1, Section::Connection);
        // A damaged saved fingerprint has its own explanation, with the broker's one.
        u.warnings.pop();
        u.warnings.push(Warning::CertPinDamaged("cd".repeat(32)));
        let list = issues(&u, Lang::Nl);
        assert_eq!(list.len(), 5);
        let cert = list
            .iter()
            .find(|i| i.title == T::PrCertPinDamaged.get(Lang::Nl))
            .unwrap();
        assert!(cert.text.contains("beschadigd") && cert.text.contains("CD:CD"));
        assert!(cert.text.contains(T::CertBrokerFingerprint.get(Lang::Nl)));
        assert!(!cert.text.contains(T::CertNewFingerprint.get(Lang::Nl)));
        assert_eq!(cert.button.unwrap().1, Section::Connection);
        u.mqtt = MqttStatus::InvalidSettings;
        u.warnings.clear();
        assert_eq!(
            issues(&u, Lang::En)[0].title,
            T::PrInvalidSettings.get(Lang::En)
        );
    }

    /// The app's own words in a problem are translated; a text from Windows, the TLS library
    /// or the broker stays as it came. A failed TLS setup does not also count as "no
    /// connection" (#121 review point 2).
    #[test]
    fn problem_texts_are_translated() {
        let os = "Het systeem kan het opgegeven bestand niet vinden. (os error 2)";
        let u = UiState {
            mqtt: MqttStatus::Disconnected("TLS".into()),
            warnings: vec![Warning::TlsSetup(TlsError::CaFileUnreadable(os.into()))],
            ..UiState::default()
        };
        let list = issues(&u, Lang::Nl);
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].text,
            format!("Het CA-bestand kon niet worden gelezen: {os}")
        );
        for e in [
            TlsError::NoRoots,
            TlsError::CaFileUnreadable("x".into()),
            TlsError::CaFileTooLarge,
            TlsError::CaFileNoCertificates,
            TlsError::CaFileInvalid("x".into()),
            TlsError::Rustls("x".into()),
        ] {
            assert_ne!(tls_text(&e, Lang::Nl), tls_text(&e, Lang::En), "{e:?}");
            assert!(!tls_text(&e, Lang::Nl).contains("{}"));
        }
        assert_eq!(
            disconnect_text(&format!("{REFUSED}NotAuthorized"), Lang::Nl),
            "De broker weigerde de verbinding (NotAuthorized)."
        );
        assert_eq!(
            disconnect_text("I/O: Connection refused (os error 111)", Lang::Nl),
            "MQTT: I/O: Connection refused (os error 111)"
        );
    }

    /// Install and delete failures are said in the user's language with the Windows text
    /// after it, never with the English words of the log (#122 point 2).
    #[test]
    fn install_texts_are_translated() {
        let os = "Toegang geweigerd. (os error 5)";
        assert_eq!(
            install_error_text(&InstallError::CreateFolder(os.into()), Lang::Nl),
            format!("de installatiemap kon niet worden gemaakt ({os})")
        );
        let in_use = DeleteError::InUse(Box::new(DeleteError::Delete(os.into())));
        assert_eq!(
            delete_error_text(&in_use, Lang::Nl),
            format!("het bestand is nog in gebruik ({os})")
        );
        let d = || "x".to_owned();
        let installs = [
            InstallError::NoAppDataFolder,
            InstallError::FolderIsLink,
            InstallError::ReadOwnExe(d()),
            InstallError::OwnExeTooLarge,
            InstallError::CreateFolder(d()),
            InstallError::WriteCopy(d()),
            InstallError::ReadCopyBack(d()),
            InstallError::CopyTooLarge,
            InstallError::CopyDiffers,
            InstallError::MarkUpdate(d()),
            InstallError::RollbackNotPlain,
            InstallError::RemoveOldRollback(d()),
            InstallError::KeepPrevious(d()),
            InstallError::ReplaceExe(d()),
            InstallError::StartInstalledCopy(d()),
            InstallError::StartWorker(d()),
            InstallError::Stopped,
        ];
        for e in &installs {
            let (nl, en) = (
                install_error_text(e, Lang::Nl),
                install_error_text(e, Lang::En),
            );
            assert_ne!(nl, en, "{e:?}");
            assert!(!nl.contains("{}") && !nl.contains(&e.to_string()), "{e:?}");
        }
        let deletes = [
            DeleteError::InstalledCopy,
            DeleteError::ReadOwnExe(d()),
            DeleteError::OwnExeTooLarge,
            DeleteError::Open(d()),
            DeleteError::Inspect(d()),
            DeleteError::NotPlainFile,
            DeleteError::Differs,
            DeleteError::Delete(d()),
            DeleteError::InUse(Box::new(DeleteError::Open(d()))),
        ];
        for e in &deletes {
            let (nl, en) = (
                delete_error_text(e, Lang::Nl),
                delete_error_text(e, Lang::En),
            );
            assert_ne!(nl, en, "{e:?}");
            assert!(!nl.contains("{}"), "{e:?}");
        }
    }

    /// Unknown is never said as "no": every unknown part gets its own word.
    #[test]
    fn headline_tells_unknown_apart() {
        let mut u = UiState {
            mqtt: MqttStatus::Connected,
            ..UiState::default()
        };
        assert_eq!(headline(&u, Lang::Nl).0, "Nog niets bekend");
        u.derived.teams_running = Tri::Off;
        assert_eq!(headline(&u, Lang::Nl).0, "Teams draait niet");
        u.derived.teams_running = Tri::On;
        let (title, sub) = headline(&u, Lang::Nl);
        assert_eq!(title, "Niet bekend of je in een vergadering zit");
        assert_eq!(sub, None);
        u.derived.in_meeting = Tri::On;
        assert_eq!(
            headline(&u, Lang::Nl).1.unwrap(),
            "Microfoon onbekend, camera onbekend."
        );
        u.derived.teams_mic_muted = Tri::On;
        u.derived.video_on = Tri::Off;
        u.sharing = SharingState::Detected(Tri::Off);
        let (title, sub) = headline(&u, Lang::Nl);
        assert_eq!(title, "Je zit in een vergadering");
        assert_eq!(
            sub.unwrap(),
            "Microfoon gedempt, camera uit, scherm niet gedeeld."
        );
        u.mqtt = MqttStatus::NotConfigured;
        assert_eq!(
            headline(&u, Lang::En).0,
            "Not connected to Home Assistant yet"
        );
    }

    #[test]
    fn limitations_are_translated_without_raw_codes() {
        let no_mic = PlatformError::Other("0x80070490".into()).reason();
        assert_eq!(no_mic, LimitReason::NotFound("0x80070490".into()));
        assert_eq!(
            limitation_text(Feature::SystemMic, &no_mic, Lang::Nl),
            "Systeemmicrofoon: geen microfoon gevonden"
        );
        assert_eq!(
            limitation_text(Feature::SystemMic, &no_mic, Lang::En),
            "System microphone: no microphone found"
        );
        let denied = PlatformError::AccessDenied.reason();
        assert_eq!(
            limitation_text(Feature::Toasts, &denied, Lang::Nl),
            "Meldingen: geen toegang (Windows of bedrijfsbeleid)"
        );
        let other = PlatformError::Other("0x80004005".into()).reason();
        assert_eq!(
            limitation_text(Feature::NetworkInfo, &other, Lang::En),
            "Network information: not available"
        );
        let reasons = [
            denied,
            no_mic,
            other,
            LimitReason::Unavailable("UI Automation thread: failed".into()),
        ];
        for lang in [Lang::En, Lang::Nl] {
            for f in Feature::ALL {
                for r in &reasons {
                    let t = limitation_text(f, r, lang);
                    assert!(!t.contains("0x") && !t.contains("thread"), "{t}");
                    if lang == Lang::Nl {
                        assert_ne!(feature_text(f, lang), f.name(), "{f:?} not translated");
                    }
                }
            }
        }
    }

    #[test]
    fn every_total_shows_time_and_meetings() {
        let sum = Summary {
            minutes_today: 30,
            meetings_today: 2,
            minutes_yesterday: 45,
            meetings_yesterday: 3,
            minutes_week: 250,
            meetings_week: 7,
            minutes_last_week: 120,
            meetings_last_week: 4,
            minutes_total: 12345,
            meetings_total: 310,
            ..Summary::default()
        };
        assert_eq!(
            totals(&sum, Lang::Nl).map(|(c, m, n)| format!("{c}|{m}|{n}")),
            [
                "Vandaag|30 min|2 vergaderingen",
                "Gisteren|45 min|3 vergaderingen",
                "Deze week|4 u 10|7 vergaderingen",
                "Vorige week|2 u|4 vergaderingen",
                "Totaal|205 u 45|310 vergaderingen",
            ]
        );
        assert_eq!(duration_text(61, Lang::En), "1 h 1");
    }
}
