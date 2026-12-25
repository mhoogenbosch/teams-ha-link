//! Platform-independent parts of the window: the header with tabs and the Status view.
//! The Settings and About tabs stay in the Windows GUI because they act on the system, but
//! they are built from the same `theme` widgets.

use egui::{self, Color32, RichText};

use super::theme::{self, Callout, UNIT};
use crate::core::engine::{
    Feature, HomeState, LimitReason, MqttStatus, UiState, Warning, is_plaintext,
};
use crate::core::i18n::{Lang, T, audio_output_text, presence_text};
use crate::core::idle::IdleState;
use crate::core::screenshare::SharingState;
use crate::core::signals::Tri;
use crate::core::stats::Summary;
use crate::core::tls;

/// The window's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Status,
    Settings,
    About,
}

/// Short connection state for the header pill, in the tray-state colours.
pub fn mqtt_status(s: &MqttStatus, lang: Lang) -> (&'static str, Color32) {
    match s {
        MqttStatus::Connected => (T::MqttConnected.get(lang), theme::TRAY_CONNECTED),
        MqttStatus::Connecting => (T::MqttConnecting.get(lang), theme::TRAY_AMBER),
        MqttStatus::Disabled => (T::MqttDisabled.get(lang), theme::TRAY_GRAY),
        MqttStatus::NotConfigured => (T::MqttNotConfigured.get(lang), theme::TRAY_GRAY),
        MqttStatus::InvalidSettings => (T::MqttNotConfigured.get(lang), theme::TRAY_RED),
        MqttStatus::Away => (T::MqttAway.get(lang), theme::TRAY_GRAY),
        MqttStatus::Disconnected(_) => (T::MqttDisconnected.get(lang), theme::TRAY_RED),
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

/// Header: app icon and name, the MQTT pill on the right, then the tab buttons.
pub fn header(
    ui: &mut egui::Ui,
    logo: Option<&egui::TextureHandle>,
    tab: &mut Tab,
    mqtt: &MqttStatus,
    lang: Lang,
) {
    let p = theme::palette(ui);
    ui.horizontal(|ui| {
        if let Some(tex) = logo {
            ui.add(
                egui::Image::new((tex.id(), egui::vec2(UNIT * 4.0, UNIT * 4.0)))
                    .alt_text("Teams HA Link"),
            );
        }
        ui.label(
            RichText::new("Teams HA Link")
                .size(20.0)
                .strong()
                .color(p.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, color) = mqtt_status(mqtt, lang);
            theme::pill(ui, "MQTT", " ", text, color);
        });
    });
    ui.add_space(UNIT);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = UNIT / 2.0;
        for (t, label) in [
            (Tab::Status, T::TabStatus),
            (Tab::Settings, T::TabSettings),
            (Tab::About, T::TabAbout),
        ] {
            let selected = *tab == t;
            let text = RichText::new(label.get(lang));
            let text = if selected { text.strong() } else { text };
            if ui
                .add(
                    egui::Button::selectable(selected, text)
                        .min_size(egui::vec2(UNIT * 10.0, UNIT * 4.0)),
                )
                .clicked()
            {
                *tab = t;
            }
        }
    });
}

/// Callouts for a list of warnings. The plaintext warnings become one callout: the most
/// severe one in full, the others as a short list (#32).
pub fn warning_callouts(warnings: &[Warning], lang: Lang) -> Vec<(Callout, String)> {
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
        out.push((Callout::Warning, text));
    }
    for w in warnings.iter().filter(|w| !is_plaintext(w)) {
        out.push(match w {
            Warning::SelfSigned => (Callout::Warning, T::SelfSignedWarning.get(lang).to_owned()),
            Warning::RapidDisconnects => (
                Callout::Warning,
                T::RapidDisconnectsWarning.get(lang).to_owned(),
            ),
            Warning::TlsSetup(e) => (Callout::Error, format!("TLS: {e}")),
            Warning::DuplicateDeviceId => (
                Callout::Warning,
                T::DuplicateDeviceIdWarning.get(lang).to_owned(),
            ),
            Warning::CertChanged(fp) => (
                Callout::Error,
                format!(
                    "{}\n{} {}",
                    T::CertChangedWarning.get(lang),
                    T::CertNewFingerprint.get(lang),
                    tls::parse_fingerprint(fp)
                        .map(|f| tls::fingerprint_display(&f))
                        .unwrap_or_default()
                ),
            ),
            // Handled above.
            Warning::PlaintextPublic
            | Warning::PlaintextCredentials
            | Warning::PlaintextAnyNetwork => continue,
        });
    }
    out
}

/// The Status tab.
pub fn status_view(ui: &mut egui::Ui, u: &UiState, lang: Lang) {
    let pal = theme::palette(ui);
    let d = &u.derived;
    let word = |t: Tri, on: T, off: T| match t {
        Tri::On => on.get(lang),
        Tri::Off => off.get(lang),
        Tri::Unknown => T::Unknown.get(lang),
    };

    for (kind, text) in warning_callouts(&u.warnings, lang) {
        theme::callout(ui, kind, &text);
    }
    if let MqttStatus::Disconnected(reason) = &u.mqtt {
        theme::callout(
            ui,
            Callout::Error,
            &format!(
                "MQTT: {} ({})",
                T::MqttDisconnected.get(lang),
                truncate(reason, 120)
            ),
        );
    }
    if !u.warnings.is_empty() || matches!(u.mqtt, MqttStatus::Disconnected(_)) {
        ui.add_space(UNIT);
    }

    theme::card(ui, T::NowSection.get(lang), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(UNIT, UNIT);
            let sep = ": ";
            let pills: [(T, &str, Color32); 10] = [
                (
                    T::Teams,
                    word(d.teams_running, T::Running, T::NotRunning),
                    tri(d.teams_running, theme::TRAY_CONNECTED, theme::TRAY_GRAY),
                ),
                (
                    T::Presence,
                    presence_text(d.presence, lang),
                    theme::TRAY_GRAY,
                ),
                (
                    T::Meeting,
                    word(d.in_meeting, T::YesLower, T::NoLower),
                    tri(d.in_meeting, theme::TRAY_RED, theme::TRAY_GRAY),
                ),
                (
                    T::TeamsMic,
                    word(d.teams_mic_muted, T::Muted, T::Unmuted),
                    tri(d.teams_mic_muted, theme::TRAY_AMBER, theme::TRAY_CONNECTED),
                ),
                (
                    T::Video,
                    word(d.video_on, T::On, T::Off),
                    tri(d.video_on, theme::TRAY_RED, theme::TRAY_GRAY),
                ),
                (
                    T::Mic,
                    word(d.mic_in_use, T::InUse, T::NotInUse),
                    tri(d.mic_in_use, theme::TRAY_AMBER, theme::TRAY_GRAY),
                ),
                (
                    T::Camera,
                    word(d.camera_in_use, T::InUse, T::NotInUse),
                    tri(d.camera_in_use, theme::TRAY_AMBER, theme::TRAY_GRAY),
                ),
                (
                    T::SystemMic,
                    word(d.system_mic_muted, T::Muted, T::Unmuted),
                    tri(d.system_mic_muted, theme::TRAY_AMBER, theme::TRAY_CONNECTED),
                ),
                (
                    T::Locked,
                    word(d.session_locked, T::LockedState, T::UnlockedState),
                    tri(d.session_locked, theme::TRAY_GRAY, theme::TRAY_CONNECTED),
                ),
                (
                    T::AudioOutput,
                    audio_output_text(d.audio_output, lang),
                    theme::TRAY_GRAY,
                ),
            ];
            for (label, value, color) in pills {
                theme::pill(ui, label.get(lang), sep, value, color);
            }
            let (home_text, home_color) = match u.home {
                HomeState::AnyNetwork => (T::AnyNetwork.get(lang), theme::TRAY_GRAY),
                HomeState::Home => (T::AtHome.get(lang), theme::TRAY_CONNECTED),
                HomeState::Away => (T::Away.get(lang), theme::TRAY_AMBER),
                HomeState::Unknown => (T::Unknown.get(lang), theme::TRAY_GRAY),
            };
            theme::pill(ui, T::HomeNetwork.get(lang), sep, home_text, home_color);
            // Minutes since the last keyboard or mouse input (#5).
            let idle_text = match u.idle {
                IdleState::Off => T::Off.get(lang).to_owned(),
                IdleState::Unknown => T::Unknown.get(lang).to_owned(),
                IdleState::Minutes(m) => format!("{m} {}", T::MinutesShort.get(lang)),
            };
            theme::pill(ui, T::Idle.get(lang), sep, &idle_text, theme::TRAY_GRAY);
            // You share your screen in Teams (#3).
            let (sharing_text, sharing_color) = match u.sharing {
                SharingState::Off => (T::Off.get(lang), theme::TRAY_GRAY),
                SharingState::Detected(t) => (
                    word(t, T::Sharing, T::NotSharing),
                    tri(t, theme::TRAY_AMBER, theme::TRAY_GRAY),
                ),
            };
            theme::pill(
                ui,
                T::ScreenSharing.get(lang),
                sep,
                sharing_text,
                sharing_color,
            );
        });
    });

    let sum = &u.summary;
    let min = T::MinutesShort.get(lang);
    let mt = T::MeetingsWord.get(lang);
    theme::card(ui, T::Totals.get(lang), |ui| {
        theme::stat_tiles(ui, &stat_tiles(sum, lang));
        ui.add_space(UNIT);
        egui::Grid::new("totals")
            .num_columns(3)
            .spacing([UNIT * 3.0, UNIT])
            .show(ui, |ui| {
                for (label, minutes, meetings) in [
                    (
                        T::LastWeek,
                        sum.minutes_last_week,
                        u64::from(sum.meetings_last_week),
                    ),
                    (T::Total, sum.minutes_total, sum.meetings_total),
                ] {
                    ui.label(RichText::new(label.get(lang)).color(pal.weak));
                    ui.label(format!("{minutes} {min}"));
                    ui.label(format!("{meetings} {mt}"));
                    ui.end_row();
                }
            });
    });

    if !u.limitations.is_empty() {
        theme::card(ui, T::Limitations.get(lang), |ui| {
            for (f, r) in &u.limitations {
                theme::callout(ui, Callout::Info, &limitation_text(*f, r, lang));
            }
        });
    }
}

/// The Today, Yesterday and This week tiles: caption, minutes and number of meetings.
pub fn stat_tiles(sum: &Summary, lang: Lang) -> [(&'static str, String, String); 3] {
    let min = T::MinutesShort.get(lang);
    let mt = T::MeetingsWord.get(lang);
    [
        (T::Today, sum.minutes_today, sum.meetings_today),
        (T::Yesterday, sum.minutes_yesterday, sum.meetings_yesterday),
        (T::ThisWeek, sum.minutes_week, sum.meetings_week),
    ]
    .map(|(caption, minutes, meetings)| {
        (
            caption.get(lang),
            format!("{minutes} {min}"),
            format!("{meetings} {mt}"),
        )
    })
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

/// "Feature: reason" for the Limited functions card, translated. The raw error code stays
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

/// Colour for a three-state signal: `on`, `off`, or gray when unknown.
pub fn tri(t: Tri, on: Color32, off: Color32) -> Color32 {
    match t {
        Tri::On => on,
        Tri::Off => off,
        Tri::Unknown => theme::TRAY_GRAY,
    }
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
    fn every_stat_tile_shows_minutes_and_meetings() {
        let sum = Summary {
            minutes_today: 30,
            meetings_today: 2,
            minutes_yesterday: 45,
            meetings_yesterday: 3,
            minutes_week: 120,
            meetings_week: 7,
            ..Summary::default()
        };
        let tiles = stat_tiles(&sum, Lang::Nl);
        assert_eq!(
            tiles.map(|(c, m, n)| format!("{c}|{m}|{n}")),
            [
                "Vandaag|30 min|2 vergaderingen",
                "Gisteren|45 min|3 vergaderingen",
                "Deze week|120 min|7 vergaderingen",
            ]
        );
    }
}
