//! Headless layout tests for the window, plus an optional PNG render.
//!
//! The window is built the same way as on Windows (menu, save bar, scrolling content) with
//! the real code of every page, in light and dark, in English and Dutch, at the start size
//! (720x680, menu on the left) and the minimum size (520x440, menu on top), and at both
//! widths tall enough that nothing scrolls out of view (widgets outside the visible part
//! are not painted). Besides the normal state: problems, the first start, Teams not
//! running, unsaved connection edits and a running install. The tests fail when anything
//! is drawn past the right edge.
//!
//! Set `TEAMSHALINK_UI_PNG=<dir>` to also write PNG renders (a small software rasteriser of
//! egui's own triangles) to look at the result without a Windows machine.

// Test-only code: a tiny rasteriser with short math names.
#![allow(clippy::many_single_char_names, clippy::field_reassign_with_default)]

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{Context, Pos2, RawInput, Rect, TextStyle, TextureId, Vec2, ViewportId};

use super::fields::PasswordEdit;
use super::forms::{self, SaveState};
use super::theme;
use super::views::{self, Section};
use crate::core::engine::{Feature, HomeState, LimitReason, MqttStatus, UiState, Warning};
use crate::core::i18n::{Lang, T};
use crate::core::idle::IdleState;
use crate::core::install::InstallError;
use crate::core::presence::Presence;
use crate::core::screenshare::SharingState;
use crate::core::settings::{Settings, Transport};
use crate::core::signals::Tri;
use crate::core::stats::HistoryEntry;
use crate::core::tls::TlsError;

/// A window size in logical points with its scale factor.
#[derive(Clone, Copy, Debug)]
struct Screen {
    name: &'static str,
    points: Vec2,
    ppp: f32,
}

const START: Screen = Screen {
    name: "720x680",
    points: theme::WINDOW_SIZE,
    ppp: 1.0,
};
const MIN: Screen = Screen {
    name: "520x440",
    points: theme::WINDOW_MIN_SIZE,
    ppp: 1.0,
};
/// The start width, tall enough to show every part of every page.
const START_TALL: Screen = Screen {
    name: "720-tall",
    points: Vec2::new(720.0, 2000.0),
    ppp: 1.0,
};
/// The minimum width, tall enough to show every part of every page.
const MIN_TALL: Screen = Screen {
    name: "520-tall",
    points: Vec2::new(520.0, 2400.0),
    ppp: 1.0,
};
/// The minimum size at 200 %: the narrowest window with the largest text in pixels.
const MIN_200: Screen = Screen {
    name: "520x440-200pct",
    points: theme::WINDOW_MIN_SIZE,
    ppp: 2.0,
};
/// A 1080 px wide screen at 150 %: the start size in points, drawn with 1.5 pixels each.
const HIDPI: Screen = Screen {
    name: "720x667-150pct",
    points: Vec2::new(720.0, 667.0),
    ppp: 1.5,
};

#[test]
fn start_size_fits_the_work_area() {
    // 1280x800 at 100 %, taskbar 48: the window plus title bar and frame fit.
    let s = theme::initial_window_size(Some(Vec2::new(1280.0, 752.0)));
    assert!(s.y + 40.0 + 2.0 * 24.0 <= 752.0, "{s:?}");
    assert!(s.x <= theme::WINDOW_SIZE.x && s.y >= theme::WINDOW_MIN_SIZE.y);
    // Large screens get the preferred size; tiny ones the minimum; unknown the preferred.
    assert_eq!(
        theme::initial_window_size(Some(Vec2::new(1920.0, 1032.0))),
        theme::WINDOW_SIZE
    );
    assert_eq!(
        theme::initial_window_size(Some(Vec2::new(400.0, 300.0))),
        theme::WINDOW_MIN_SIZE
    );
    assert_eq!(theme::initial_window_size(None), theme::WINDOW_SIZE);
}

/// A long message from Windows (error 32, in Dutch).
const LONG_ERROR: &str = "Het proces heeft geen toegang tot het bestand omdat het door een ander proces wordt gebruikt. (os error 32)";

/// The state a page is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    /// Connected, in a meeting, 14 days of statistics.
    Normal,
    /// Not connected: a changed certificate and other warnings, invalid fields, limited
    /// functions.
    Trouble,
    /// No broker set up yet.
    FirstStart,
    /// Teams not running, no statistics yet.
    TeamsOff,
    /// Connection edits that are not applied yet: the save bar.
    Unsaved,
    /// An install is running (#54).
    Installing,
    /// Saving is blocked by an invalid field under Connection, while a switch on Sensors
    /// was turned off (not applied yet) and the broker certificate changed with
    /// self-signed off (no trust button).
    Blocked,
    /// The saved fingerprint of the trusted certificate cannot be read.
    PinDamaged,
    /// The same, but connected: the certificate passes the normal check.
    PinDamagedConnected,
    /// Just saved: the save bar for a moment.
    Saved,
    /// Writing the settings failed.
    SaveFailed,
    /// The same with a long message.
    SaveFailedLong,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Case::Normal => "",
            Case::Trouble => "-trouble",
            Case::FirstStart => "-firststart",
            Case::TeamsOff => "-teamsoff",
            Case::Unsaved => "-unsaved",
            Case::Installing => "-installing",
            Case::Blocked => "-blocked",
            Case::PinDamaged => "-pindamaged",
            Case::PinDamagedConnected => "-pindamagedconnected",
            Case::Saved => "-saved",
            Case::SaveFailed => "-savefailed",
            Case::SaveFailedLong => "-savefailedlong",
        }
    }
}

/// Every page in the normal state, plus the special states on the pages they change.
fn cases() -> Vec<(Section, Case)> {
    let mut v: Vec<(Section, Case)> = Section::ALL.iter().map(|s| (*s, Case::Normal)).collect();
    v.extend([
        (Section::Overview, Case::Trouble),
        (Section::Connection, Case::Trouble),
        (Section::Sensors, Case::Trouble),
        (Section::Overview, Case::FirstStart),
        (Section::Connection, Case::FirstStart),
        (Section::Overview, Case::TeamsOff),
        (Section::Sensors, Case::TeamsOff),
        (Section::Connection, Case::Unsaved),
        (Section::About, Case::Installing),
        (Section::Sensors, Case::Blocked),
        (Section::Connection, Case::Blocked),
        (Section::Overview, Case::PinDamaged),
        (Section::Connection, Case::PinDamaged),
        (Section::Connection, Case::PinDamagedConnected),
        (Section::Connection, Case::Saved),
        (Section::General, Case::Saved),
        (Section::Connection, Case::SaveFailed),
        (Section::General, Case::SaveFailed),
        (Section::General, Case::SaveFailedLong),
    ]);
    v
}

fn state(case: Case) -> UiState {
    let mut u = UiState::default();
    if case == Case::FirstStart {
        u.mqtt = MqttStatus::NotConfigured;
        return u;
    }
    u.mqtt = MqttStatus::Connected;
    u.home = HomeState::Home;
    u.gateways = vec!["aa:bb:cc:dd:ee:03".into()];
    if case == Case::TeamsOff {
        u.derived.teams_running = Tri::Off;
        u.derived.mic_in_use = Tri::Off;
        u.derived.session_locked = Tri::Off;
        u.idle = IdleState::Unknown;
        return u;
    }
    u.derived.teams_running = Tri::On;
    u.derived.presence = Presence::InAMeeting;
    u.derived.in_meeting = Tri::On;
    u.derived.teams_mic_muted = Tri::On;
    u.derived.video_on = Tri::Off;
    u.derived.mic_in_use = Tri::On;
    u.derived.camera_in_use = Tri::Unknown;
    u.derived.system_mic_muted = Tri::Off;
    u.derived.session_locked = Tri::Off;
    u.sharing = SharingState::Detected(Tri::Off);
    u.idle = IdleState::Minutes(3);
    u.audio_name = Some("Headset (Jabra Evolve2 65 Flex)".into());
    let minutes = [40, 75, 0, 0, 35, 125, 90, 60, 100, 0, 0, 80, 140, 50];
    u.summary.history = minutes
        .iter()
        .enumerate()
        .map(|(i, m)| HistoryEntry {
            date: format!("2030-01-{:02}", i + 1),
            minutes: *m,
            meetings: u32::from(*m > 0) * 2,
        })
        .collect();
    u.summary.minutes_today = 50;
    u.summary.meetings_today = 2;
    u.summary.minutes_yesterday = 140;
    u.summary.meetings_yesterday = 5;
    u.summary.minutes_week = 250;
    u.summary.meetings_week = 9;
    u.summary.minutes_last_week = 380;
    u.summary.meetings_last_week = 14;
    u.summary.minutes_total = 123_456;
    u.summary.meetings_total = 4321;
    u.audio_name_sent = case == Case::Trouble;
    if case == Case::Blocked {
        u.warnings = vec![Warning::CertChanged("cd".repeat(32))];
    }
    if case == Case::PinDamaged {
        u.mqtt = MqttStatus::Disconnected("TLS".into());
        u.warnings = vec![Warning::CertPinDamaged("cd".repeat(32))];
    }
    if case == Case::Trouble {
        u.mqtt =
            MqttStatus::Disconnected("TLS handshake failed: certificate does not match".into());
        u.warnings = vec![
            Warning::PlaintextCredentials,
            Warning::RapidDisconnects,
            Warning::CertChanged("cd".repeat(32)),
            Warning::DuplicateDeviceId,
            Warning::TlsSetup(TlsError::CaFileUnreadable(
                "The system cannot find the file specified. (os error 2)".into(),
            )),
        ];
        u.limitations = vec![
            (
                Feature::UiAutomation,
                LimitReason::Unavailable("meeting window not readable".into()),
            ),
            (
                Feature::SessionEvents,
                LimitReason::NotFound("0x80070490".into()),
            ),
        ];
    }
    u
}

const DAMAGED_PIN: &str = "xyzzy\u{0}\u{202e}";

const STORED_BLOB: &str = "5ec2e7a1b10b";

/// What the settings pages edit, kept between passes like the window keeps it.
struct FormState {
    draft: Settings,
    password_stored: bool,
    password: String,
    password_edit: PasswordEdit,
    port_text: String,
    mac_input: String,
    conn_pending: bool,
}

impl FormState {
    /// Every optional row visible: WebSocket path, username, stored password, self-signed
    /// with a pinned certificate, CA file, home network addresses (#31). In trouble also
    /// fields with errors.
    fn for_case(case: Case) -> Self {
        let mut draft = Settings::default();
        if case != Case::FirstStart {
            draft.broker_host = "mqtt.example.invalid".into();
            draft.transport = Transport::Wss;
            draft.broker_port = 443;
            draft.username = "homeassistant-user".into();
            // Stands in for the encrypted password; it must never be drawn.
            draft.password_protected = STORED_BLOB.into();
            draft.allow_self_signed = true;
            draft.cert_pin = "ab".repeat(32);
            draft.ca_file = r"C:\Users\someone\Documents\certificates\home-ca.pem".into();
            draft.home_gateway_macs = vec!["aa:bb:cc:dd:ee:01".into(), "aa:bb:cc:dd:ee:02".into()];
            draft.screen_sharing = true;
            draft.idle_minutes = true;
        }
        if case == Case::Trouble {
            draft.device_id = "Not Valid!".into();
            draft.audio_device_name = true;
        }
        if matches!(case, Case::PinDamaged | Case::PinDamagedConnected) {
            draft.cert_pin = DAMAGED_PIN.into();
        }
        if case == Case::Blocked {
            draft.broker_host = "mqtt example".into();
            draft.allow_self_signed = false;
            draft.idle_minutes = false;
        }
        Self {
            port_text: if draft.broker_port == 0 {
                String::new()
            } else {
                draft.broker_port.to_string()
            },
            password_stored: !draft.password_protected.is_empty(),
            draft,
            password: String::new(),
            password_edit: PasswordEdit::default(),
            mac_input: if case == Case::Trouble {
                "aa:bb".into()
            } else {
                String::new()
            },
            conn_pending: case == Case::Unsaved,
        }
    }
}

/// Builds the whole window for one frame, with the real code of every page.
fn window(
    ui: &mut egui::Ui,
    section: Section,
    case: Case,
    u: &UiState,
    lang: Lang,
    st: &mut FormState,
) {
    let p = theme::palette(ui);
    let mut s = section;
    let side = ui.available_width() >= theme::SIDE_MENU_FROM;
    let info = views::MenuInfo {
        mqtt: &u.mqtt,
        host: &st.draft.broker_host,
        problems: views::issues(u, lang).len(),
    };
    let menu_frame = egui::Frame::new()
        .fill(p.nav)
        .inner_margin(egui::Margin::same(8));
    if side {
        egui::Panel::left("menu-side")
            .resizable(false)
            .exact_size(theme::MENU_WIDTH)
            .frame(menu_frame)
            .show(ui, |ui| views::menu(ui, &mut s, &info, lang, true));
    } else {
        egui::Panel::top("menu-top")
            .resizable(false)
            .frame(menu_frame)
            .show(ui, |ui| views::menu(ui, &mut s, &info, lang, false));
    }
    let bar_state = match case {
        Case::Unsaved => SaveState::Pending,
        Case::Blocked => SaveState::Invalid,
        Case::Saved => SaveState::Saved,
        Case::SaveFailed => SaveState::Error("Access is denied. (os error 5)".into()),
        Case::SaveFailedLong => SaveState::Error(LONG_ERROR.into()),
        _ => SaveState::Idle,
    };
    let shown = forms::save_bar_shown(
        &bar_state,
        Some(std::time::Duration::ZERO),
        std::time::Duration::from_secs(3),
    );
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.panel))
        .show(ui, |ui| {
            let _ = theme::page_area(
                ui,
                |ui| page(ui, section, case, u, lang, st),
                shown.then_some(|ui: &mut egui::Ui| {
                    forms::action_bar(ui, &bar_state, section == Section::Connection, lang)
                }),
            );
        });
}

/// One page, with the real code.
fn page(
    ui: &mut egui::Ui,
    section: Section,
    case: Case,
    u: &UiState,
    lang: Lang,
    st: &mut FormState,
) {
    let mut form = forms::SettingsForm {
        draft: &mut st.draft,
        password_stored: st.password_stored,
        password: &mut st.password,
        password_edit: &mut st.password_edit,
        port_text: &mut st.port_text,
        mac_input: &mut st.mac_input,
        conn_pending: &mut st.conn_pending,
        autostart: true,
        autostart_err: (case == Case::Trouble).then_some("Access is denied. (0x80070005)"),
        machine_name: "DESKTOP-EXAMPLE01",
        installing: case == Case::Installing,
        save_blocked: matches!(
            case,
            Case::Blocked | Case::SaveFailed | Case::SaveFailedLong
        ),
    };
    match section {
        Section::Overview => {
            let _ = views::overview_top(ui, u, lang);
            if case == Case::Trouble {
                // The longest install offer, as the window shows it there.
                theme::callout(
                    ui,
                    theme::Callout::Info,
                    &T::InstallOffer.get(lang).replace(
                        "{}",
                        r"C:\Users\someone.with.a.long.name\AppData\Local\Programs\Teams HA Link",
                    ),
                );
            }
            views::overview_stats(ui, u, lang);
        }
        Section::Sensors => {
            let _ = forms::sensors_page(ui, &mut form, u, lang);
        }
        Section::Notifications => {
            let _ = forms::notifications_page(ui, &mut form, lang);
        }
        Section::Connection => {
            let _ = forms::connection_page(ui, &mut form, u, lang);
        }
        Section::General => {
            let _ = forms::general_page(ui, &mut form, lang);
        }
        Section::About => {
            // The longest step text, as it shows during an install (#54).
            let step = T::InstallProgress
                .get(lang)
                .replacen("{}", "3", 1)
                .replacen("{}", "4", 1)
                .replacen("{}", T::InstallStepShortcut.get(lang), 1);
            let installing = case == Case::Installing;
            let install_err = (!installing).then(|| {
                views::install_error_text(
                    &InstallError::CreateFolder("Access is denied. (os error 5)".into()),
                    lang,
                )
            });
            let status = T::UpdateStillWaiting.get(lang).replace("{}", "10.20.30");
            let view = forms::AboutView {
                logo: None,
                installed: false,
                install_err: install_err.as_deref(),
                installing: installing.then_some(forms::InstallProgressView {
                    fraction: 0.5,
                    text: &step,
                }),
                copied: true,
                can_check_updates: true,
                update_status: Some(&status),
                update_ready: true,
            };
            let _ = forms::about_page(ui, &view, lang);
        }
    }
}

struct Rendered {
    ctx: Context,
    primitives: Vec<ClippedPrimitive>,
    shapes: Vec<egui::epaint::ClippedShape>,
    textures: HashMap<TextureId, egui::ColorImage>,
}

fn render(screen: Screen, dark: bool, section: Section, case: Case, lang: Lang) -> Rendered {
    render_with(screen, dark, section, case, lang, 4, |_| Vec::new())
}

/// [`render`] over `passes` frames, with `events(pass)` as the input of each.
fn render_with(
    screen: Screen,
    dark: bool,
    section: Section,
    case: Case,
    lang: Lang,
    passes: usize,
    events: impl Fn(usize) -> Vec<egui::Event>,
) -> Rendered {
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let u = state(case);
    let mut st = FormState::for_case(case);
    let mut textures: HashMap<TextureId, egui::ColorImage> = HashMap::new();
    let mut last = None;
    // A few passes: egui sizes some things from the previous pass.
    for pass in 0..passes {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen.points)),
            events: events(pass),
            ..RawInput::default()
        };
        input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(screen.ppp);
        let mut out = ctx.run_ui(input, |ui| window(ui, section, case, &u, lang, &mut st));
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                let egui::ImageData::Color(img) = &delta.image;
                match delta.pos {
                    None => {
                        textures.insert(*id, (**img).clone());
                    }
                    Some([x0, y0]) => {
                        if let Some(t) = textures.get_mut(id) {
                            for y in 0..img.height() {
                                for x in 0..img.width() {
                                    t[(x0 + x, y0 + y)] = img[(x, y)];
                                }
                            }
                        }
                    }
                }
            }
        }
        // Applied above; egui checks that every delta was handled.
        out.textures_delta.clear();
        last = Some(out);
    }
    let out = last.unwrap();
    let primitives = ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
    Rendered {
        ctx,
        primitives,
        shapes: out.shapes,
        textures,
    }
}

/// Nothing may be drawn past the right edge of the window. A shape inside a narrower clip
/// (the text of a text field that scrolls sideways) only counts as far as that clip; a
/// shape clipped by the window alone counts in full, so real overflow still fails.
fn assert_fits(r: &Rendered, screen: Screen, what: &str) {
    for s in &r.shapes {
        let mut b = s.shape.visual_bounding_rect();
        if s.clip_rect.max.x < screen.points.x - 0.5 {
            b = b.intersect(s.clip_rect);
        }
        if !b.is_finite() || b.is_negative() {
            continue;
        }
        assert!(
            b.max.x <= screen.points.x + 0.5,
            "{what}: shape reaches x = {:.1}, window is {:.0} wide: {:?}",
            b.max.x,
            screen.points.x,
            s.shape
        );
    }
}

/// Draws every case on `screen` in light and dark, English and Dutch, checks that nothing
/// is drawn past the right edge, and writes the PNGs when asked.
fn check_screen(screen: Screen) {
    for dark in [false, true] {
        for lang in [Lang::En, Lang::Nl] {
            for (section, case) in cases() {
                let r = render(screen, dark, section, case, lang);
                let what = format!("{} {section:?} {case:?} {lang:?} dark={dark}", screen.name);
                assert_fits(&r, screen, &what);
                if let Some(dir) = std::env::var_os("TEAMSHALINK_UI_PNG") {
                    let name = format!(
                        "{}-{:?}{}-{:?}-{}.png",
                        screen.name,
                        section,
                        case.name(),
                        lang,
                        if dark { "dark" } else { "light" }
                    )
                    .to_lowercase();
                    write_png(&r, screen, &std::path::Path::new(&dir).join(name));
                }
            }
        }
    }
}

// One test per size, so they run at the same time.
#[test]
fn fits_at_start_size() {
    check_screen(START);
}

#[test]
fn fits_at_minimum_size() {
    check_screen(MIN);
}

#[test]
fn fits_at_start_width_fully_shown() {
    check_screen(START_TALL);
}

#[test]
fn fits_at_minimum_width_fully_shown() {
    check_screen(MIN_TALL);
}

#[test]
fn fits_at_150_percent() {
    check_screen(HIDPI);
}

#[test]
fn fits_at_minimum_size_200_percent() {
    check_screen(MIN_200);
}

/// The scroll bar has a lane of its own: on a page scrolled down, with the pointer over it
/// so the bar shows, no text or line reaches into the bar, and the content has the same
/// right edge as on a page that does not scroll (it does not jump when the bar appears).
#[test]
fn scroll_bar_has_room_of_its_own() {
    let right_edge = |r: &Rendered| {
        r.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, .. }
                    if (points[0].y - points[1].y).abs() < 0.5
                        && points[0].x > theme::MENU_WIDTH =>
                {
                    Some(points[0].x.max(points[1].x))
                }
                _ => None,
            })
            .fold(f32::MIN, f32::max)
    };
    for dark in [false, true] {
        let w = START.points.x;
        let page_middle = Pos2::new(f32::midpoint(theme::MENU_WIDTH, w), START.points.y / 2.0);
        let r = render_with(
            START,
            dark,
            Section::Sensors,
            Case::Blocked,
            Lang::Nl,
            30,
            |pass| {
                let mut ev = vec![egui::Event::PointerMoved(page_middle)];
                if pass == 1 {
                    ev.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -400.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                ev
            },
        );
        // The bar: a narrow, tall filled rect at the right of the page.
        let bar = r
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(b)
                    if b.rect.width() <= 10.5
                        && b.rect.height() > 40.0
                        && b.rect.min.x > w - 48.0
                        && b.fill.a() > 0 =>
                {
                    Some(b.rect)
                }
                _ => None,
            })
            .reduce(egui::Rect::union)
            .expect("the scroll bar is drawn");
        // The widest the bar gets (hovered), from its right edge.
        let widest_left = bar.max.x - 10.0;
        let texts_right = r
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.pos.x > theme::MENU_WIDTH => {
                    Some(t.pos.x + t.galley.rect.max.x)
                }
                _ => None,
            })
            .fold(f32::MIN, f32::max);
        let edge = right_edge(&r);
        assert!(
            texts_right <= widest_left && edge <= widest_left,
            "dark={dark}: content reaches x = {:.1}, the bar starts at {widest_left:.1}",
            texts_right.max(edge)
        );
        let still = render(START_TALL, dark, Section::Sensors, Case::Blocked, Lang::Nl);
        assert!(
            (right_edge(&still) - edge).abs() < 0.5,
            "dark={dark}: the content edge moves when the bar shows: {:.1} vs {edge:.1}",
            right_edge(&still)
        );
        if let Some(dir) = std::env::var_os("TEAMSHALINK_UI_PNG") {
            let name = format!(
                "720x680-sensors-blocked-scrolled-nl-{}.png",
                if dark { "dark" } else { "light" }
            );
            write_png(&r, START, &std::path::Path::new(&dir).join(name));
        }
    }
}

/// A button whose text does not fit wraps inside the room there is, grows in height and
/// keeps its text in the middle: in a problem block and in a page column, on the minimum
/// width at 200 %.
#[test]
fn a_long_button_text_wraps_inside_the_window() {
    let long = "Een heel lange knoptekst die op een smal venster echt niet op één regel past";
    let ctx = Context::default();
    theme::install(&ctx);
    let mut rects = Vec::new();
    let mut out = None;
    for _ in 0..3 {
        rects.clear();
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, MIN_200.points)),
            ..RawInput::default()
        };
        input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(MIN_200.ppp);
        let mut o = ctx.run_ui(input, |ui| {
            ui.set_width(300.0);
            let _ = theme::problem(
                ui,
                theme::Callout::Error,
                "Titel",
                "Tekst",
                Some((long, true)),
            );
            rects.push((ui.max_rect(), theme::secondary_button(ui, long).rect));
            ui.horizontal_wrapped(|ui| {
                let _ = theme::secondary_button(ui, "Kort");
                let r = theme::primary_button(ui, long).rect;
                rects.push((ui.max_rect(), r));
            });
        });
        o.textures_delta.clear();
        out = Some(o);
    }
    let out = out.unwrap();
    let texts: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().replace('\n', " ") == long => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 3, "the long text is drawn three times");
    for t in &texts {
        let text = t.galley.rect.translate(t.pos.to_vec2());
        assert!(text.max.x <= 300.5, "text reaches x = {:.1}", text.max.x);
        assert!(t.galley.rows.len() > 1, "the text wraps");
    }
    for (room, b) in &rects {
        assert!(
            b.max.x <= room.max.x + 0.5,
            "button reaches x = {:.1}",
            b.max.x
        );
        assert!(
            b.height() > theme::UNIT * 4.0,
            "the button grows: {:.1}",
            b.height()
        );
        let t = texts
            .iter()
            .find(|t| b.contains_rect(t.galley.rect.translate(t.pos.to_vec2())))
            .expect("text inside its button");
        let mid = t.pos.y + t.galley.rect.center().y;
        assert!(
            (mid - b.center().y).abs() <= 1.0,
            "text middle {mid:.1}, button middle {:.1}",
            b.center().y
        );
    }
}

/// The menu is a column at the start size and a bar on top at the minimum size; the
/// connection state is in both.
#[test]
fn menu_moves_on_top_in_a_narrow_window() {
    const { assert!(theme::WINDOW_SIZE.x >= theme::SIDE_MENU_FROM) };
    const { assert!(theme::WINDOW_MIN_SIZE.x < theme::SIDE_MENU_FROM) };
    for screen in [START, MIN] {
        let r = render(screen, false, Section::Overview, Case::Normal, Lang::Nl);
        let texts = shown_texts(&r);
        assert!(
            texts.iter().any(|t| t == "Verbonden"),
            "{}: {texts:?}",
            screen.name
        );
        assert!(
            texts.iter().any(|t| t == "mqtt.example.invalid"),
            "{}",
            screen.name
        );
    }
}

/// Per save state the text and the buttons in the save bar: a button only when it does
/// something. The bar has the same height in every state, so the page stays in place.
#[test]
fn the_save_bar_per_state() {
    const BUTTONS: [T; 3] = [T::Save, T::TryAgain, T::OvToConnection];
    for screen in [START, MIN, MIN_200] {
        for lang in [Lang::En, Lang::Nl] {
            let mut heights = Vec::new();
            let failed = T::SaveFailed
                .get(lang)
                .replace("{}", "Access is denied. (os error 5)");
            let failed_long = T::SaveFailed.get(lang).replace("{}", LONG_ERROR);
            for (section, case, text, button) in [
                (
                    Section::Connection,
                    Case::Unsaved,
                    T::PendingApply.get(lang),
                    Some(T::Save),
                ),
                (Section::Connection, Case::Saved, T::Saved.get(lang), None),
                (Section::General, Case::Saved, T::Saved.get(lang), None),
                (
                    Section::Connection,
                    Case::Blocked,
                    T::NotSaved.get(lang),
                    None,
                ),
                (
                    Section::Sensors,
                    Case::Blocked,
                    T::NotSavedConnection.get(lang),
                    Some(T::OvToConnection),
                ),
                (
                    Section::Connection,
                    Case::SaveFailed,
                    &failed,
                    Some(T::TryAgain),
                ),
                (
                    Section::General,
                    Case::SaveFailed,
                    &failed,
                    Some(T::TryAgain),
                ),
                (
                    Section::General,
                    Case::SaveFailedLong,
                    &failed_long,
                    Some(T::TryAgain),
                ),
            ] {
                let what = format!("{} {section:?} {case:?} {lang:?}", screen.name);
                let r = render(screen, false, section, case, lang);
                // The bar: the filled rect along the whole bottom of the page.
                let bar = r
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(b)
                            if b.fill.a() > 0
                                && (b.rect.max.y - screen.points.y).abs() < 1.0
                                && b.rect.min.y > screen.points.y / 2.0
                                && b.rect.width() > screen.points.x / 2.0 =>
                        {
                            Some(b.rect)
                        }
                        _ => None,
                    })
                    .reduce(egui::Rect::union)
                    .unwrap_or_else(|| panic!("{what}: no save bar"));
                let in_bar: Vec<String> = r
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => {
                            let rect = t.galley.rect.translate(t.pos.to_vec2());
                            (bar.contains_rect(rect) && s.clip_rect.intersects(bar))
                                .then(|| t.galley.text().to_owned())
                        }
                        _ => None,
                    })
                    .collect();
                assert!(in_bar.iter().any(|t| t == text), "{what}: {in_bar:?}");
                for b in BUTTONS {
                    assert_eq!(
                        in_bar.iter().any(|t| t == b.get(lang)),
                        button == Some(b),
                        "{what}: {b:?} in {in_bar:?}"
                    );
                }
                assert_eq!(
                    in_bar.len(),
                    1 + usize::from(button.is_some()),
                    "{what}: {in_bar:?}"
                );
                heights.push((what, bar.height()));
            }
            for (what, h) in &heights {
                assert!((h - heights[0].1).abs() < 0.5, "{what}: {heights:?}");
            }
        }
    }
}

/// A wrong CA file path shows its error only while its field shows: with TLS, also under a
/// closed Advanced. Without TLS there is no field, no error and nothing that blocks saving;
/// the path itself stays.
#[test]
fn a_wrong_ca_file_shows_only_with_tls() {
    let u = state(Case::Normal);
    for lang in [Lang::En, Lang::Nl] {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut st = FormState::for_case(Case::Normal);
        st.draft.ca_file = r"C:\certs\ca.exe".into();
        for transport in [
            Transport::Tcp,
            Transport::Tls,
            Transport::Ws,
            Transport::Wss,
        ] {
            st.draft.transport = transport;
            let mut texts = Vec::new();
            // Several passes: Advanced opens with an animation.
            for pass in 0..40 {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, START_TALL.points)),
                    time: Some(f64::from(pass) * 0.1),
                    ..RawInput::default()
                };
                let mut o = ctx.run_ui(input, |ui| {
                    window(ui, Section::Connection, Case::Normal, &u, lang, &mut st);
                });
                o.textures_delta.clear();
                texts = o
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            for t in [T::CaFile, T::ProbCaFile] {
                assert_eq!(
                    texts.iter().any(|x| x == t.get(lang)),
                    transport.uses_tls(),
                    "{transport:?} {t:?}: {texts:?}"
                );
            }
            assert_eq!(st.draft.blocking_errors().is_empty(), !transport.uses_tls());
            assert_eq!(st.draft.ca_file, r"C:\certs\ca.exe");
        }
    }
}

/// An error too long for the two lines of the save bar is cut off there; hovering it, or
/// moving the keyboard focus to it, shows all of it. A text that fits takes no focus.
#[test]
fn a_cut_off_error_can_be_read_in_full() {
    for (error, cut_off) in [(LONG_ERROR, true), ("disk full", false)] {
        let state = SaveState::Error(error.into());
        let all = T::SaveFailed.get(Lang::Nl).replace("{}", error);
        for hover in [false, true] {
            let ctx = Context::default();
            theme::install(&ctx);
            // Per frame: every drawing of the error, as (cut off, position).
            let mut frames: Vec<Vec<(bool, Rect)>> = Vec::new();
            for pass in 0..40 {
                let mut events = Vec::new();
                if hover {
                    // Once: a tooltip waits until the pointer rests.
                    if pass == 3
                        && let Some((_, at)) = frames.last().and_then(|f| f.first())
                    {
                        events.push(egui::Event::PointerMoved(at.center()));
                    }
                } else if pass == 3 || pass == 6 {
                    // First to Try again, then to the text.
                    events.push(egui::Event::Key {
                        key: egui::Key::Tab,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, MIN.points)),
                    time: Some(f64::from(pass) * 0.1),
                    events,
                    ..RawInput::default()
                };
                let mut o = ctx.run_ui(input, |ui| {
                    theme::page_area(
                        ui,
                        |_| {},
                        Some(|ui: &mut egui::Ui| forms::action_bar(ui, &state, false, Lang::Nl)),
                    );
                });
                o.textures_delta.clear();
                frames.push(
                    o.shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == all => {
                                let at = t.galley.rect.translate(t.pos.to_vec2());
                                Some((t.galley.elided, at))
                            }
                            _ => None,
                        })
                        .collect(),
                );
            }
            let what = format!("{error}, hover={hover}");
            let first: Vec<bool> = frames[2].iter().map(|(e, _)| *e).collect();
            assert_eq!(first, [cut_off], "{what}: before");
            let last = frames.last().unwrap();
            assert!(last.iter().any(|(e, _)| !e), "{what}: the whole text shows");
            assert_eq!(last.len(), 1 + usize::from(cut_off), "{what}: {last:?}");
        }
    }
}

/// Keyboard use of the save bar: Tab reaches the field and then the button. After a save the
/// button is gone; Tab then goes on where it would have gone after the button (the start)
/// and Shift+Tab to the last field. After a failed save the focus is on Try again.
#[test]
fn focus_when_the_save_button_disappears() {
    fn frame(ctx: &Context, state: &SaveState, keys: &[(egui::Key, bool)]) -> Frame {
        let mut events = Vec::new();
        for (key, shift) in keys {
            for pressed in [true, false] {
                events.push(egui::Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: if *shift {
                        egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::NONE
                    },
                });
            }
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, MIN.points)),
            events,
            ..RawInput::default()
        };
        let mut seen = Frame::default();
        let mut o = ctx.run_ui(input, |ui| {
            seen.action = theme::page_area(
                ui,
                |ui| {
                    seen.first = theme::secondary_button(ui, "first").has_focus();
                    seen.last = theme::secondary_button(ui, "last").has_focus();
                },
                Some(|ui: &mut egui::Ui| forms::action_bar(ui, state, true, Lang::En)),
            )
            .flatten();
        });
        o.textures_delta.clear();
        seen.any = ctx.memory(egui::Memory::focused).is_some();
        seen
    }
    #[derive(Debug, Default)]
    struct Frame {
        first: bool,
        last: bool,
        any: bool,
        action: Option<forms::BarAction>,
    }
    use egui::Key::{Enter, Tab};

    let failed = SaveState::Error("disk full".into());
    for (next, shift) in [
        (SaveState::Saved, false),
        (SaveState::Saved, true),
        (failed.clone(), false),
    ] {
        let ctx = Context::default();
        theme::install(&ctx);
        frame(&ctx, &SaveState::Pending, &[]);
        assert!(frame(&ctx, &SaveState::Pending, &[(Tab, false)]).first);
        frame(&ctx, &SaveState::Pending, &[(Tab, false)]);
        assert!(frame(&ctx, &SaveState::Pending, &[]).last);
        frame(&ctx, &SaveState::Pending, &[(Tab, false)]);
        let f = frame(&ctx, &SaveState::Pending, &[]);
        assert!(f.any && !f.first && !f.last, "focus on Save: {f:?}");
        let f = frame(&ctx, &SaveState::Pending, &[(Enter, false)]);
        assert_eq!(f.action, Some(forms::BarAction::Save));

        // What the save led to.
        frame(&ctx, &next, &[]);
        let f = frame(&ctx, &next, &[]);
        assert!(!f.first && !f.last, "{next:?}: the focus jumped: {f:?}");
        assert_eq!(f.action, None, "{next:?}");
        if next == failed {
            let f = frame(&ctx, &next, &[(Enter, false)]);
            assert_eq!(f.action, Some(forms::BarAction::Save), "Try again");
        } else {
            assert!(!f.any, "no focus on a button that is gone");
            frame(&ctx, &next, &[(Tab, shift)]);
            let f = frame(&ctx, &next, &[]);
            assert_eq!((f.first, f.last), (!shift, shift), "{f:?}");
        }
    }
}

/// With a damaged saved fingerprint the window says so, shows the broker's fingerprint to
/// compare, and offers to trust it on Connection. The damaged value itself never shows.
#[test]
fn a_damaged_fingerprint_is_explained() {
    for lang in [Lang::En, Lang::Nl] {
        for section in [Section::Overview, Section::Connection] {
            let r = render(START_TALL, false, section, Case::PinDamaged, lang);
            let texts = shown_texts(&r);
            let has = |s: &str| texts.iter().any(|t| t.contains(s));
            assert!(has(T::PrCertPinDamaged.get(lang)), "{texts:?}");
            assert!(has(T::CertPinDamagedWarning.get(lang)), "{texts:?}");
            assert!(has("CD:CD:CD"), "{texts:?}");
            assert!(
                !has(T::PrCertChanged.get(lang)) && !has("xyzzy"),
                "{texts:?}"
            );
            let on_connection = section == Section::Connection;
            assert_eq!(has(T::CertTrustNew.get(lang)), on_connection);
            assert_eq!(has(T::CertPinUnreadable.get(lang)), on_connection);
            assert!(has(T::CertBrokerFingerprint.get(lang)), "{texts:?}");
            assert!(!has(T::CertNewFingerprint.get(lang)), "{texts:?}");
            // A refused certificate: trust it, never clear.
            assert!(!has(T::CertPinForgetButton.get(lang)), "{texts:?}");
        }
    }
}

/// A damaged fingerprint can be cleared only while connected with nothing refused and
/// every field valid (or the save would be refused), by a click on a button whose text tells
/// what that means. Without the click it stays.
#[test]
fn a_damaged_fingerprint_is_cleared_only_by_a_click() {
    type Change = fn(&mut Settings);
    let ok: (&str, Change) = ("nothing", |_| ());
    let invalid: [(&str, Change); 5] = [
        ("host", |s| s.broker_host = "mqtt example".into()),
        ("port", |s| s.broker_port = 0),
        ("CA file", |s| s.ca_file = r"C:\certs\ca.exe".into()),
        ("device id", |s| s.device_id = "Not Valid!".into()),
        // Not on this page.
        ("HA address", |s| s.ha_url = "not an address".into()),
    ];
    let mut cases = vec![
        (MqttStatus::Connected, false, true, ok, true),
        // A save trims spaces, so they refuse nothing.
        (
            MqttStatus::Connected,
            false,
            true,
            ("spaces", |s| s.device_id = " my_pc ".into()),
            true,
        ),
        (MqttStatus::Connected, false, false, ok, false),
        (MqttStatus::Connected, true, true, ok, false),
        (MqttStatus::Connecting, false, true, ok, false),
        (MqttStatus::Away, false, true, ok, false),
        (MqttStatus::Disconnected("x".into()), false, true, ok, false),
        (MqttStatus::Disconnected("x".into()), true, true, ok, false),
    ];
    cases.extend(invalid.map(|i| (MqttStatus::Connected, false, true, i, false)));
    for lang in [Lang::En, Lang::Nl] {
        for (mqtt, refused, damaged, (field, change), offered) in cases.clone() {
            let what =
                format!("{lang:?} {mqtt:?} refused={refused} damaged={damaged} edited={field}");
            let mut u = state(Case::PinDamagedConnected);
            u.mqtt = mqtt;
            if refused {
                u.warnings = vec![Warning::CertPinDamaged("cd".repeat(32))];
            }
            let mut st = FormState::for_case(Case::PinDamagedConnected);
            if !damaged {
                st.draft.cert_pin = "ab".repeat(32);
            }
            change(&mut st.draft);
            assert_eq!(
                st.draft.can_be_saved(),
                !invalid.iter().any(|i| i.0 == field)
            );
            let before = st.draft.cert_pin.clone();
            let ctx = Context::default();
            theme::install(&ctx);
            let mut button: Option<Rect> = None;
            let mut explained = false;
            let mut commits = 0;
            for pass in 0..8 {
                let mut events = Vec::new();
                if let (5 | 6, Some(at)) = (pass, button) {
                    assert_eq!(st.draft.cert_pin, before, "{what}: before the click");
                    events.push(egui::Event::PointerMoved(at.center()));
                    events.push(egui::Event::PointerButton {
                        pos: at.center(),
                        button: egui::PointerButton::Primary,
                        pressed: pass == 5,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, START_TALL.points)),
                    time: Some(f64::from(pass) * 0.1),
                    events,
                    ..RawInput::default()
                };
                let mut o = ctx.run_ui(input, |ui| {
                    let mut form = forms::SettingsForm {
                        draft: &mut st.draft,
                        password_stored: st.password_stored,
                        password: &mut st.password,
                        password_edit: &mut st.password_edit,
                        port_text: &mut st.port_text,
                        mac_input: &mut st.mac_input,
                        conn_pending: &mut st.conn_pending,
                        autostart: true,
                        autostart_err: None,
                        machine_name: "DESKTOP-EXAMPLE01",
                        installing: false,
                        save_blocked: false,
                    };
                    let out = forms::connection_page(ui, &mut form, &u, lang);
                    commits += u32::from(out.commit);
                });
                o.textures_delta.clear();
                let text_at = |text: &str| {
                    o.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == text => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                };
                if pass < 5 {
                    button = text_at(T::CertPinForgetButton.get(lang));
                    explained = text_at(T::CertPinForgetHelp.get(lang)).is_some();
                }
            }
            assert_eq!(button.is_some(), offered, "{what}");
            assert_eq!(explained, offered, "{what}");
            assert_eq!(commits, u32::from(offered), "{what}");
            let after = if offered { "" } else { before.as_str() };
            assert_eq!(st.draft.cert_pin, after, "{what}");
        }
    }
}

/// The stored password never shows: the field shows a hint, never the encrypted value.
#[test]
fn stored_password_is_never_drawn() {
    for screen in [START, MIN] {
        let r = render(screen, true, Section::Connection, Case::Normal, Lang::En);
        let texts = shown_texts(&r);
        assert!(
            texts
                .iter()
                .any(|t| t == T::PasswordSavedHint.get(Lang::En)),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| !t.contains(STORED_BLOB)), "{texts:?}");
    }
}

/// The text of a button sits in the middle of its height, whatever layout the button is
/// in: egui took the text position from the parent layout, so in a row aligned to the top
/// (the problem blocks) the text sat at the top (#121).
#[test]
fn button_text_is_centred_vertically() {
    use egui::{Align, Layout};
    for dark in [false, true] {
        for layout in [
            Layout::left_to_right(Align::Min),
            Layout::left_to_right(Align::Center),
            Layout::right_to_left(Align::Center),
            Layout::top_down(Align::Min),
        ] {
            let ctx = Context::default();
            theme::install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut buttons = Vec::new();
            let mut out = None;
            for _ in 0..2 {
                buttons.clear();
                let mut o = ctx.run_ui(RawInput::default(), |ui| {
                    ui.with_layout(layout, |ui| {
                        for (text, primary) in
                            [("Naar Verbinding", true), ("Certificaat bekijken", false)]
                        {
                            let r = if primary {
                                theme::primary_button(ui, text)
                            } else {
                                theme::secondary_button(ui, text)
                            };
                            buttons.push((text, r.rect));
                        }
                        let r =
                            theme::secondary_button_colored(ui, "Verwijderen", egui::Color32::RED);
                        buttons.push(("Verwijderen", r.rect));
                    });
                });
                o.textures_delta.clear();
                out = Some(o);
            }
            let out = out.unwrap();
            for (text, rect) in &buttons {
                let t = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == *text => Some(t),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{text} not drawn"));
                let mid = t.pos.y + t.galley.rect.center().y;
                assert!(
                    (mid - rect.center().y).abs() <= 1.0,
                    "{text} in {layout:?}: text middle {mid:.1}, button middle {:.1}",
                    rect.center().y
                );
            }
        }
    }
}

/// Every text drawn, as egui laid it out.
fn shown_texts(r: &Rendered) -> Vec<String> {
    r.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

/// Every UI string must have a glyph in the bundled fonts (no tofu boxes).
#[test]
fn all_texts_and_icons_have_glyphs() {
    let r = render(MIN, true, Section::Overview, Case::Normal, Lang::En);
    let font = r.ctx.style_of(egui::Theme::Dark).text_styles[&TextStyle::Body].clone();
    r.ctx.fonts_mut(|f| {
        for t in T::ALL {
            for lang in [Lang::En, Lang::Nl] {
                let s = t.get(lang);
                assert!(
                    f.has_glyphs(&font, s),
                    "missing glyph in {t:?} ({lang:?}): {s}"
                );
            }
        }
        // Drawn by egui itself or by us.
        for s in ["…", "•", "©", "ë", "é"] {
            assert!(f.has_glyphs(&font, s), "missing glyph {s}");
        }
    });
}

// ------------------------------------------------------------------ PNG rasteriser

fn write_png(r: &Rendered, screen: Screen, path: &std::path::Path) {
    let w = (screen.points.x * screen.ppp).round() as usize;
    let h = (screen.points.y * screen.ppp).round() as usize;
    // Premultiplied RGBA in gamma space, like egui's own renderers.
    let mut buf = vec![[0.0f32; 4]; w * h];
    for prim in &r.primitives {
        let Primitive::Mesh(mesh) = &prim.primitive else {
            continue;
        };
        let clip = prim.clip_rect;
        let cx0 = (clip.min.x * screen.ppp).max(0.0) as usize;
        let cy0 = (clip.min.y * screen.ppp).max(0.0) as usize;
        let cx1 = ((clip.max.x * screen.ppp).ceil() as usize).min(w);
        let cy1 = ((clip.max.y * screen.ppp).ceil() as usize).min(h);
        let tex = r.textures.get(&mesh.texture_id);
        let (tris, _) = mesh.indices.as_chunks::<3>();
        for tri in tris {
            let v = [
                &mesh.vertices[tri[0] as usize],
                &mesh.vertices[tri[1] as usize],
                &mesh.vertices[tri[2] as usize],
            ];
            let p: Vec<(f32, f32)> = v
                .iter()
                .map(|v| (v.pos.x * screen.ppp, v.pos.y * screen.ppp))
                .collect();
            let area =
                (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
            if area.abs() < 1e-6 {
                continue;
            }
            let minx = (p
                .iter()
                .map(|q| q.0)
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as usize)
                .max(cx0);
            let maxx = (p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as usize).min(cx1);
            let miny = (p
                .iter()
                .map(|q| q.1)
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as usize)
                .max(cy0);
            let maxy = (p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as usize).min(cy1);
            for y in miny..maxy {
                for x in minx..maxx {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) / area;
                    let w1 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let mut col = [0.0f32; 4];
                    for (i, wt) in [w0, w1, w2].into_iter().enumerate() {
                        let c = v[i].color.to_array();
                        for k in 0..4 {
                            col[k] += wt * f32::from(c[k]) / 255.0;
                        }
                    }
                    if let Some(t) = tex {
                        let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
                        let vv = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
                        let tx = ((u * t.width() as f32) as usize).min(t.width() - 1);
                        let ty = ((vv * t.height() as f32) as usize).min(t.height() - 1);
                        let s = t[(tx, ty)].to_array();
                        for k in 0..4 {
                            col[k] *= f32::from(s[k]) / 255.0;
                        }
                    }
                    let d = &mut buf[y * w + x];
                    for k in 0..4 {
                        d[k] = col[k] + d[k] * (1.0 - col[3]);
                    }
                }
            }
        }
    }
    let data: Vec<u8> = buf
        .iter()
        .flat_map(|c| {
            let a = c[3].clamp(0.0, 1.0);
            // Composite on black so the PNG is opaque; panels are opaque anyway.
            [c[0], c[1], c[2], a.max(1.0)].map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
        })
        .collect();
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}
