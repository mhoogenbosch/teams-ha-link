//! Headless layout tests for the window, plus an optional PNG render.
//!
//! The window is built the same way as on Windows (header panel, bottom bar, scrolling
//! content column) at the minimum window size, at a 1080 px wide window at 150 % scaling and
//! at the start size on a 1280x800 screen, and at the minimum width tall enough to show every
//! card, in light and dark. The Status, Settings and About tabs are the real code (#31). The tests fail when anything is drawn past the right edge.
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
use super::views::{self, Tab};
use crate::core::engine::{Feature, HomeState, LimitReason, MqttStatus, UiState, Warning};
use crate::core::i18n::{Lang, T};
use crate::core::presence::Presence;
use crate::core::settings::{Settings, Transport};
use crate::core::signals::Tri;

/// A window size in logical points with its scale factor.
#[derive(Clone, Copy, Debug)]
struct Screen {
    name: &'static str,
    points: Vec2,
    ppp: f32,
}

fn screens() -> [Screen; 4] {
    [
        Screen {
            name: "min-520x440",
            points: theme::WINDOW_MIN_SIZE,
            ppp: 1.0,
        },
        Screen {
            name: "1080px-150pct",
            points: Vec2::new(720.0, 667.0),
            ppp: 1.5,
        },
        // 1280x800 at 100 % with a 48 px taskbar: the start size the app picks there (#34).
        Screen {
            name: "1280x800-100pct",
            points: theme::initial_window_size(Some(Vec2::new(1280.0, 752.0))),
            ppp: 1.0,
        },
        // Minimum width but tall enough that nothing scrolls out of view: widgets outside
        // the visible part are not painted, so only this one checks every card (#31).
        Screen {
            name: "min-width-tall",
            points: Vec2::new(theme::WINDOW_MIN_SIZE.x, 2400.0),
            ppp: 1.0,
        },
    ]
}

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

fn busy_state() -> UiState {
    let mut u = UiState::default();
    u.mqtt = MqttStatus::Connected;
    u.home = HomeState::Home;
    u.derived.teams_running = Tri::On;
    u.derived.presence = Presence::DoNotDisturb;
    u.derived.in_meeting = Tri::On;
    u.derived.teams_mic_muted = Tri::On;
    u.derived.video_on = Tri::Off;
    u.derived.mic_in_use = Tri::On;
    u.derived.camera_in_use = Tri::Unknown;
    u.derived.system_mic_muted = Tri::Off;
    u.derived.session_locked = Tri::Off;
    u.summary.minutes_today = 125;
    u.summary.meetings_today = 4;
    u.summary.minutes_yesterday = 2380;
    u.summary.meetings_yesterday = 5;
    u.summary.minutes_week = 12345;
    u.summary.meetings_week = 31;
    u.warnings = vec![
        Warning::PlaintextCredentials,
        Warning::RapidDisconnects,
        Warning::CertChanged("cd".repeat(32)),
    ];
    u.gateways = vec!["aa:bb:cc:dd:ee:03".into()];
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
    u
}

/// What the Settings form edits, kept between passes like the window keeps it.
struct FormState {
    draft: Settings,
    password: String,
    password_edit: PasswordEdit,
    port_text: String,
    mac_input: String,
    conn_pending: bool,
    /// Draw the About tab with an install running (#54).
    installing: bool,
}

impl FormState {
    /// Every optional row visible: WebSocket path, username, stored password, self-signed
    /// with a pinned certificate, CA file, home network addresses (#31).
    fn busy() -> Self {
        let mut draft = Settings::default();
        draft.broker_host = "mqtt.example.invalid".into();
        draft.transport = Transport::Wss;
        draft.broker_port = 443;
        draft.username = "homeassistant-user".into();
        draft.password_protected = "00".into();
        draft.allow_self_signed = true;
        draft.cert_pin = "ab".repeat(32);
        draft.ca_file = r"C:\Users\someone\Documents\certificates\home-ca.pem".into();
        draft.home_gateway_macs = vec!["aa:bb:cc:dd:ee:01".into(), "aa:bb:cc:dd:ee:02".into()];
        Self {
            port_text: draft.broker_port.to_string(),
            draft,
            password: String::new(),
            password_edit: PasswordEdit::default(),
            mac_input: "aa:bb".into(),
            conn_pending: false,
            installing: false,
        }
    }
}

/// Builds the whole window for one frame, with the real Status, Settings and About code.
fn window(ui: &mut egui::Ui, tab: Tab, u: &UiState, lang: Lang, st: &mut FormState) {
    let p = theme::palette(ui);
    let mut t = tab;
    egui::Panel::top("header")
        .frame(
            egui::Frame::new()
                .fill(p.card)
                .inner_margin(egui::Margin::symmetric(16, 12)),
        )
        .show(ui, |ui| views::header(ui, None, &mut t, &u.mqtt, lang));
    if tab == Tab::Settings {
        egui::Panel::bottom("actions")
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                // The longest save-state text.
                let _ = forms::action_bar(ui, &SaveState::Pending, lang);
            });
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
                    ui.set_max_width(theme::content_width(ui));
                    match tab {
                        Tab::Status => views::status_view(ui, u, lang),
                        Tab::Settings => {
                            let mut form = forms::SettingsForm {
                                draft: &mut st.draft,
                                password_stored: true,
                                password: &mut st.password,
                                password_edit: &mut st.password_edit,
                                port_text: &mut st.port_text,
                                mac_input: &mut st.mac_input,
                                conn_pending: &mut st.conn_pending,
                                autostart: true,
                                autostart_err: Some("Access is denied. (0x80070005)"),
                                machine_name: "DESKTOP-EXAMPLE01",
                                installing: false,
                            };
                            let _ = forms::settings_form(ui, &mut form, u, lang);
                        }
                        Tab::About => {
                            // The longest step text, as it shows during an install (#54).
                            let step = T::InstallProgress
                                .get(lang)
                                .replacen("{}", "3", 1)
                                .replacen("{}", "4", 1)
                                .replacen("{}", T::InstallStepShortcut.get(lang), 1);
                            let view = forms::AboutView {
                                logo: None,
                                installed: false,
                                install_err: (!st.installing)
                                    .then_some("create folder: Access is denied. (os error 5)"),
                                installing: st.installing.then_some(forms::InstallProgressView {
                                    fraction: 0.5,
                                    text: &step,
                                }),
                                copied: true,
                                can_check_updates: true,
                                update_status: Some(
                                    &T::UpdateWaiting.get(lang).replace("{}", "10.20.30"),
                                ),
                                update_ready: true,
                            };
                            let _ = forms::about_tab(ui, &view, lang);
                        }
                    }
                });
        });
}

struct Rendered {
    ctx: Context,
    primitives: Vec<ClippedPrimitive>,
    shapes: Vec<egui::epaint::ClippedShape>,
    textures: HashMap<TextureId, egui::ColorImage>,
}

fn render(screen: Screen, dark: bool, tab: Tab, lang: Lang) -> Rendered {
    render_with(screen, dark, tab, lang, false)
}

fn render_with(screen: Screen, dark: bool, tab: Tab, lang: Lang, installing: bool) -> Rendered {
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let u = busy_state();
    let mut st = FormState::busy();
    st.installing = installing;
    let mut textures: HashMap<TextureId, egui::ColorImage> = HashMap::new();
    let mut last = None;
    // A few passes: egui sizes some things from the previous pass.
    for _ in 0..4 {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen.points)),
            ..RawInput::default()
        };
        input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(screen.ppp);
        let mut out = ctx.run_ui(input, |ui| window(ui, tab, &u, lang, &mut st));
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

#[test]
fn window_fits_at_minimum_and_large_sizes() {
    for screen in screens() {
        for dark in [false, true] {
            for lang in [Lang::En, Lang::Nl] {
                for (tab, installing) in [
                    (Tab::Status, false),
                    (Tab::Settings, false),
                    (Tab::About, false),
                    (Tab::About, true),
                ] {
                    let r = render_with(screen, dark, tab, lang, installing);
                    let what = format!(
                        "{} {tab:?} {lang:?} dark={dark} installing={installing}",
                        screen.name
                    );
                    assert_fits(&r, screen, &what);
                    if let Some(dir) = std::env::var_os("TEAMSHALINK_UI_PNG") {
                        let name = format!(
                            "{}-{:?}{}-{:?}-{}.png",
                            screen.name,
                            tab,
                            if installing { "-installing" } else { "" },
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
}

/// Every UI string must have a glyph in the bundled fonts (no tofu boxes).
#[test]
fn all_texts_and_icons_have_glyphs() {
    let r = render(screens()[0], true, Tab::Status, Lang::En);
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
