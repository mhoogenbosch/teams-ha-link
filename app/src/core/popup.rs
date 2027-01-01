//! Camera popups (#101): a borderless window with a title and a large camera picture,
//! larger than a Windows toast allows (Windows sets the toast's width, and an inline image
//! fills just that).
//!
//! Inbound on `teamshalink/<device_id>/popup/show` (live only, at most
//! [`MAX_POPUP_PAYLOAD`] bytes):
//!
//! ```json
//! {"id": "3f2b…", "title": "Front door", "image": "<base64 PNG or JPEG>",
//!  "timeout": 15, "width": 640}
//! ```
//!
//! Outbound on `teamshalink/<device_id>/popup/result` (not retained), exactly one per
//! request:
//!
//! ```json
//! {"id": "3f2b…", "reason": "timeout"}
//! ```
//!
//! * `id`: 1–64 of `A-Z a-z 0-9 _ -`, as for a rich toast; only used to match the answer.
//! * `title` (optional): cleaned like a toast title, on one line.
//! * `image` (required): the picture itself, never a link. Checked like a rich toast's
//!   image (PNG or JPEG by signature, size and dimensions capped before any pixel is
//!   decoded, decoded in Rust), with caps that fit a larger picture ([`LIMITS`]). Kept in
//!   memory only: never written to disk, never logged.
//! * `timeout`: whole seconds, [`MIN_TIMEOUT_SECS`]–[`MAX_TIMEOUT_SECS`], default
//!   [`DEFAULT_TIMEOUT_SECS`].
//! * `width`: the picture's width in logical pixels (scaled with the display's DPI),
//!   [`MIN_WIDTH`]–[`MAX_WIDTH`], default [`DEFAULT_WIDTH`]. The height follows from the
//!   picture. The app always keeps the popup within 90 % of the primary display's work
//!   area, and enlarges a picture at most [`MAX_UPSCALE`] times ([`layout`]).
//! * `reason`: `clicked` (the user clicked the popup), `timeout` (it closed by itself),
//!   `replaced` (a newer popup took its place), `suppressed` (not shown, or taken away:
//!   the screen is shared, the session is locked, Do not disturb or a full-screen app, a
//!   call with "Show camera popups during a call" off, too many requests, Windows could not
//!   show it, the app stops), `duplicate` (a popup with this `id` is still open; that one
//!   answers later) or `invalid` (a valid `id`, but the request or its picture was
//!   refused).
//!
//! One popup at a time. It never takes the keyboard focus: the window cannot be activated,
//! so Esc cannot reach it either; a click closes it.
//!
//! ## Buttons and pages (capability `popup_actions`)
//!
//! Two more optional fields in `popup/show`:
//!
//! ```json
//! {"path": "/lovelace/door",
//!  "buttons": [{"id": "talk", "title": "Talk", "path": "/lovelace/door"},
//!              {"id": "open", "title": "Open the door", "confirm": true}]}
//! ```
//!
//! * `path`: the Home Assistant page a click on the picture opens. Never an address, only a
//!   path ([`super::hapage`]); it is joined to the address the user set on this PC, and
//!   nothing opens while that is empty. Without `path` the click just closes the popup.
//! * `buttons`: at most [`MAX_BUTTONS`]. `id` and `title` as for a rich toast. `confirm`:
//!   the first click only asks "click again" and falls back after [`CONFIRM_TIME`]; a second
//!   click within that time counts. `path`: a page that opens with the click as well.
//! * The answer to a chosen button is `{"id", "button": "open", "reason": "clicked"}`;
//!   every other answer keeps its two fields. Every click also has `elapsed_ms`
//!   ([`click_payload`]).
//!
//! A button only counts while its popup is on the screen, and a popup with one of these
//! fields ignores clicks in its first [`CLICK_GUARD`]: somebody who was just clicking there
//! must not open a door ([`Clicks`]).

//!
//! ## A refreshing picture (capability `popup_refresh`)
//!
//! Inbound on `teamshalink/<device_id>/popup/update` (live only, at most
//! [`MAX_UPDATE_PAYLOAD`] bytes, about once a second):
//!
//! ```json
//! {"id": "3f2b…", "image": "<base64 PNG or JPEG>"}
//! ```
//!
//! A newer picture for the popup that is on the screen now, found by its `id`. It goes
//! through the same checks as the first one, with smaller caps ([`UPDATE_LIMITS`]), and stays
//! in memory only. For any other `id`, or while the previous picture is still being checked,
//! it is dropped; a picture that fails its checks leaves the last good one. There is no
//! answer, and nothing else about the popup changes: not its time, a button that waits for
//! its second click, or its size ([`fit`]).
//!
//! ## A button that leaves the popup open (capability `popup_keep_open`)
//!
//! With `"keep_open": true` in a button the popup stays after the click, for
//! `keep_open_time` seconds (in `popup/show`; [`MIN_KEEP_OPEN_SECS`]–[`MAX_KEEP_OPEN_SECS`],
//! default [`DEFAULT_KEEP_OPEN_SECS`]). The answer goes out at once, and a last one without
//! `open` when the popup closes:
//!
//! ```json
//! {"id": "3f2b…", "button": "open", "open": true, "reason": "clicked"}
//! {"id": "3f2b…", "reason": "timeout"}
//! ```
//!
//! Home Assistant tells what came of it on `teamshalink/<device_id>/popup/feedback` (live
//! only, at most [`MAX_FEEDBACK_PAYLOAD`] bytes):
//!
//! ```json
//! {"id": "3f2b…", "button": "open", "ok": true, "text": "Opened"}
//! ```
//!
//! The button shows it. Only the first one counts, and only for a clicked button of the popup
//! on the screen. The app never says by itself that something succeeded.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::hapage;
use super::richtoast::{MAX_BUTTON_TITLE_CHARS, MAX_BUTTONS, valid_button_id, valid_id};
use super::screenshare::Gate;
use super::signals::Tri;
use super::toastimage::{self, ImageError, Limits, Rgba};

/// Largest decoded picture: a 2560 × 1440 JPEG snapshot at a high quality is 0.4–0.8 MiB.
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;
/// The caps on the picture, checked before any pixel is decoded. 4K UHD (3840 × 2160,
/// 8.3 MP, 33 MB as RGBA) is the largest camera snapshot that makes sense on a PC screen;
/// a 4096 px side covers DCI 4K. A rich toast keeps its smaller caps (4 MP, 384 KiB).
pub const LIMITS: Limits = Limits {
    max_bytes: MAX_IMAGE_BYTES,
    max_dimension: 4096,
    max_pixels: 3840 * 2160,
};
/// Maximum `popup/show` payload: the base64 picture (4/3 of [`MAX_IMAGE_BYTES`]) plus its
/// JSON, with room to spare.
pub const MAX_POPUP_PAYLOAD: usize = 1536 * 1024;
/// Largest decoded picture of a `popup/update`: 1280 × 720 JPEG is 60–200 KiB.
pub const MAX_UPDATE_IMAGE_BYTES: usize = 384 * 1024;
/// The caps on a `popup/update` picture: at most Full HD on its long side, so a check takes
/// tens of milliseconds and never holds up a new popup for long.
pub const UPDATE_LIMITS: Limits = Limits {
    max_bytes: MAX_UPDATE_IMAGE_BYTES,
    max_dimension: 1920,
    max_pixels: 1920 * 1440,
};
/// Maximum `popup/update` payload: the base64 picture (512 KiB) plus its JSON.
pub const MAX_UPDATE_PAYLOAD: usize = 528 * 1024;
pub const MIN_TIMEOUT_SECS: u64 = 5;
pub const MAX_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;
/// Narrower than this the picture is no larger than a toast's: send a toast instead.
pub const MIN_WIDTH: u32 = 240;
/// Wider than this fills most of any common screen; the app still keeps the popup within
/// 90 % of the work area.
pub const MAX_WIDTH: u32 = 1600;
pub const DEFAULT_WIDTH: u32 = 640;
/// A picture is enlarged at most this many times its own size: up to twice still helps to
/// see who is at the door on a high-DPI screen, beyond that it only magnifies blur.
pub const MAX_UPSCALE: f64 = 2.0;
/// Share of the work area the popup may take, in each direction.
pub const SCREEN_SHARE: f64 = 0.9;
const MAX_TITLE_CHARS: usize = 120;
/// How long the popup stays after a click on a button with `keep_open`.
pub const MIN_KEEP_OPEN_SECS: u64 = 10;
pub const MAX_KEEP_OPEN_SECS: u64 = 60;
pub const DEFAULT_KEEP_OPEN_SECS: u64 = 20;
/// A clicked button waits this long for [`Feedback`] ([`feedback_wait`]).
pub const FEEDBACK_WAIT: Duration = Duration::from_secs(15);
/// The popup stays at least this long after the feedback, to read it.
pub const FEEDBACK_SHOWN: Duration = Duration::from_secs(5);
/// Maximum `popup/feedback` payload.
pub const MAX_FEEDBACK_PAYLOAD: usize = 1024;
const MAX_FEEDBACK_CHARS: usize = 40;
/// A popup with buttons or a page ignores clicks that begin within this time after it
/// appeared, or after an earlier click that came too soon.
pub const CLICK_GUARD: Duration = Duration::from_millis(700);
/// How long a button with `confirm` waits for its second click.
pub const CONFIRM_TIME: Duration = Duration::from_secs(5);
/// The second click may not be the second half of a double click (Windows' default
/// double-click time is 500 ms), nor one of a series: a click that comes too soon starts
/// this time again.
/// As long as [`CLICK_GUARD`], so a series of fast clicks that is held off when the popup
/// appears cannot pass here either.
pub const CONFIRM_GUARD: Duration = CLICK_GUARD;

/// A button of a popup (`popup_actions`).
#[derive(Clone, PartialEq, Eq)]
pub struct PopupButton {
    pub id: String,
    pub title: String,
    /// Needs a second click.
    pub confirm: bool,
    /// Leaves the popup open and waits for [`Feedback`].
    pub keep_open: bool,
    /// The Home Assistant page that opens with it, a checked path.
    pub path: Option<String>,
}

/// Never prints the title or the page.
impl std::fmt::Debug for PopupButton {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PopupButton")
            .field("id", &self.id)
            .field("confirm", &self.confirm)
            .field("keep_open", &self.keep_open)
            .field("opens", &self.path.is_some())
            .finish_non_exhaustive()
    }
}

/// A validated popup request. The picture is still the received file.
#[derive(Clone, PartialEq, Eq)]
pub struct PopupRequest {
    pub id: String,
    pub title: Option<String>,
    pub image: Vec<u8>,
    pub timeout: Duration,
    pub width: u32,
    /// The Home Assistant page a click on the picture opens, a checked path.
    pub path: Option<String>,
    pub buttons: Vec<PopupButton>,
    /// How long the popup stays after a click on a button with `keep_open`.
    pub keep_open_time: Duration,
}

/// Never prints the picture (#101: never in a log).
impl std::fmt::Debug for PopupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PopupRequest")
            .field("id", &self.id)
            .field(
                "title_chars",
                &self.title.as_ref().map(|t| t.chars().count()),
            )
            .field("image_bytes", &self.image.len())
            .field("timeout", &self.timeout)
            .field("width", &self.width)
            .field("opens", &self.path.is_some())
            .field("buttons", &self.buttons.len())
            .finish_non_exhaustive()
    }
}

/// A refused request; `id` is set when it had a valid id, so it can be answered `invalid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonJson {
    id: String,
    title: String,
    #[serde(default)]
    confirm: Option<bool>,
    #[serde(default)]
    keep_open: Option<bool>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PopupJson {
    id: String,
    #[serde(default)]
    title: Option<String>,
    image: String,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    buttons: Option<Vec<ButtonJson>>,
    #[serde(default)]
    keep_open_time: Option<u64>,
}

/// Parses a `popup/show` payload. `clean` is the text cleaner of toasts (control and bidi
/// characters out, length capped).
pub fn parse(
    payload: &[u8],
    clean: impl Fn(&str, usize) -> String,
) -> Result<PopupRequest, Refused> {
    if payload.len() > MAX_POPUP_PAYLOAD {
        return Err(Refused { id: None });
    }
    let value: serde_json::Value =
        serde_json::from_slice(payload).map_err(|_| Refused { id: None })?;
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| valid_id(s))
        .map(str::to_owned);
    let refused = || Refused { id: id.clone() };
    let j: PopupJson = serde_json::from_value(value).map_err(|_| refused())?;
    if !valid_id(&j.id) {
        return Err(refused());
    }
    let title = j
        .title
        .map(|t| clean(&t.replace('\n', " "), MAX_TITLE_CHARS))
        .filter(|t| !t.is_empty());
    let timeout = match j.timeout {
        None => Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        Some(s) if (MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&s) => Duration::from_secs(s),
        Some(_) => return Err(refused()),
    };
    let width = match j.width {
        None => DEFAULT_WIDTH,
        Some(w) if (MIN_WIDTH..=MAX_WIDTH).contains(&w) => w,
        Some(_) => return Err(refused()),
    };
    let keep_open_time = match j.keep_open_time {
        None => Duration::from_secs(DEFAULT_KEEP_OPEN_SECS),
        Some(s) if (MIN_KEEP_OPEN_SECS..=MAX_KEEP_OPEN_SECS).contains(&s) => Duration::from_secs(s),
        Some(_) => return Err(refused()),
    };
    let bad_path = |p: &Option<String>| p.as_deref().is_some_and(|p| !hapage::valid_path(p));
    if bad_path(&j.path) {
        return Err(refused());
    }
    let asked = j.buttons.unwrap_or_default();
    if asked.len() > MAX_BUTTONS {
        return Err(refused());
    }
    let mut buttons: Vec<PopupButton> = Vec::with_capacity(asked.len());
    for b in asked {
        let title = clean(&b.title.replace('\n', " "), MAX_BUTTON_TITLE_CHARS);
        if !valid_button_id(&b.id)
            || title.is_empty()
            || buttons.iter().any(|x| x.id == b.id)
            || bad_path(&b.path)
        {
            return Err(refused());
        }
        buttons.push(PopupButton {
            id: b.id,
            title,
            confirm: b.confirm.unwrap_or(false),
            keep_open: b.keep_open.unwrap_or(false),
            path: b.path,
        });
    }
    let image = toastimage::decode_base64_max(&j.image, MAX_IMAGE_BYTES).map_err(|_| refused())?;
    Ok(PopupRequest {
        id: j.id,
        title,
        image,
        timeout,
        width,
        path: j.path,
        buttons,
        keep_open_time,
    })
}

/// A newer picture for the open popup (`popup_refresh`), still the received file.
#[derive(Clone, PartialEq, Eq)]
pub struct PopupUpdate {
    pub id: String,
    pub image: Vec<u8>,
}

/// Never prints the picture.
impl std::fmt::Debug for PopupUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PopupUpdate")
            .field("id", &self.id)
            .field("image_bytes", &self.image.len())
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateJson {
    id: String,
    image: String,
}

/// Parses a `popup/update` payload; `None` for anything that is not one.
pub fn parse_update(payload: &[u8]) -> Option<PopupUpdate> {
    if payload.len() > MAX_UPDATE_PAYLOAD {
        return None;
    }
    let j: UpdateJson = serde_json::from_slice(payload).ok()?;
    if !valid_id(&j.id) {
        return None;
    }
    let image = toastimage::decode_base64_max(&j.image, MAX_UPDATE_IMAGE_BYTES).ok()?;
    Some(PopupUpdate { id: j.id, image })
}

/// What Home Assistant says came of a button that left the popup open (`popup_keep_open`).
#[derive(Clone, PartialEq, Eq)]
pub struct Feedback {
    pub id: String,
    pub button: String,
    pub ok: bool,
    /// Shown instead of the app's own word; cleaned, on one line.
    pub text: Option<String>,
}

/// Never prints the text.
impl std::fmt::Debug for Feedback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feedback")
            .field("id", &self.id)
            .field("button", &self.button)
            .field("ok", &self.ok)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedbackJson {
    id: String,
    button: String,
    ok: bool,
    #[serde(default)]
    text: Option<String>,
}

/// Parses a `popup/feedback` payload; `None` for anything that is not one.
pub fn parse_feedback(payload: &[u8], clean: impl Fn(&str, usize) -> String) -> Option<Feedback> {
    if payload.len() > MAX_FEEDBACK_PAYLOAD {
        return None;
    }
    let j: FeedbackJson = serde_json::from_slice(payload).ok()?;
    if !valid_id(&j.id) || !valid_button_id(&j.button) {
        return None;
    }
    let text = j
        .text
        .map(|t| clean(&t.replace('\n', " "), MAX_FEEDBACK_CHARS))
        .filter(|t| !t.is_empty());
    Some(Feedback {
        id: j.id,
        button: j.button,
        ok: j.ok,
        text,
    })
}

/// How long a clicked button waits for [`Feedback`] in a popup that stays `keep_open` after
/// the click; what it says then must still be readable before the popup closes.
pub fn feedback_wait(keep_open: Duration) -> Duration {
    FEEDBACK_WAIT.min(keep_open.saturating_sub(FEEDBACK_SHOWN))
}

/// Why a popup ended, or was not shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Clicked,
    Timeout,
    Replaced,
    Suppressed,
    Duplicate,
    Invalid,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Clicked => "clicked",
            Reason::Timeout => "timeout",
            Reason::Replaced => "replaced",
            Reason::Suppressed => "suppressed",
            Reason::Duplicate => "duplicate",
            Reason::Invalid => "invalid",
        }
    }
}

/// The `popup/result` payload.
pub fn result_payload(id: &str, reason: Reason) -> String {
    json!({ "id": id, "reason": reason.as_str() }).to_string()
}

/// The `popup/result` payload of a click, `elapsed` after the request came in: on a button,
/// or on the popup itself. With `open` the button leaves the popup open; one without it
/// follows when the popup closes.
///
/// `elapsed_ms` lets the companion see how long the click was on its way, without clocks that
/// agree: what it measures between sending the request and getting the click, minus this. A
/// click can arrive late: TCP keeps trying while the network is away, so one made then
/// arrives once it is back, up to about a minute later.
pub fn click_payload(id: &str, button: Option<&str>, open: bool, elapsed: Duration) -> String {
    let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let mut v = json!({ "id": id, "elapsed_ms": ms, "reason": Reason::Clicked.as_str() });
    if let Some(b) = button {
        v["button"] = b.into();
    }
    if open {
        v["open"] = true.into();
    }
    v.to_string()
}

/// What the window reported about a shown popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The user clicked it (the picture or the title): opens the popup's page, if any.
    Clicked,
    /// The user closed it with another mouse button: opens nothing.
    Closed,
    /// The user chose this button (and confirmed it, when it asks for that). With
    /// `keep_open` the popup is still on the screen.
    Button(u8),
    /// Windows could not show it.
    Failed,
}

/// What is under the mouse in the popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The picture, the title or the edge.
    Picture,
    /// A button, counted from 0.
    Button(usize),
    /// Between or next to the buttons: a near miss does nothing.
    Gap,
}

/// What a mouse message leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Nothing,
    /// A button now asks for its second click, or no longer does: draw the buttons again.
    Repaint,
    /// The popup ends with this outcome.
    Done(Outcome),
    /// This button was chosen and the popup stays; the button does not count again.
    Kept(u8),
}

/// Decides which clicks count. The window hands over its left-button messages and draws
/// [`Self::asking`]; every rule about time is here, so it can be tested without a window.
#[derive(Clone, Debug)]
pub struct Clicks {
    /// Per button: needs a second click.
    confirm: Vec<bool>,
    /// Per button: leaves the popup open.
    keep_open: Vec<bool>,
    /// Per button: chosen, and off from then on. Only for buttons that leave the popup open.
    used: Vec<bool>,
    /// The popup has buttons or a page. Without them a click only closes it, and counts
    /// when the button is let go, as before `popup_actions`.
    guarded: bool,
    /// Clicks count from here on; a click before it moves it further away.
    ready_at: Instant,
    pressed: Option<Target>,
    /// The button that asks, and since when.
    asking: Option<(usize, Instant)>,
    /// From here on a click on that button is its second click; moves like `ready_at`.
    confirm_at: Instant,
}

impl Clicks {
    pub fn new(view: &PopupView, shown_at: Instant) -> Self {
        Self {
            confirm: view.buttons.iter().map(|b| b.confirm.is_some()).collect(),
            keep_open: view.buttons.iter().map(|b| b.busy.is_some()).collect(),
            used: vec![false; view.buttons.len()],
            guarded: view.opens || !view.buttons.is_empty(),
            ready_at: shown_at + CLICK_GUARD,
            pressed: None,
            asking: None,
            confirm_at: shown_at,
        }
    }

    /// The button that asks for its second click now.
    pub fn asking(&self) -> Option<usize> {
        self.asking.map(|(b, _)| b)
    }

    /// Whether button `b` was chosen and is off now.
    pub fn used(&self, b: usize) -> bool {
        self.used.get(b).copied().unwrap_or(false)
    }

    /// The left button went down on `target`.
    pub fn press(&mut self, target: Target, now: Instant) {
        self.pressed = None;
        if now < self.ready_at {
            self.ready_at = now + CLICK_GUARD;
        } else if self
            .asking
            .is_some_and(|(b, _)| target == Target::Button(b) && now < self.confirm_at)
        {
            self.confirm_at = now + CONFIRM_GUARD;
        } else {
            self.pressed = Some(target);
        }
    }

    /// The mouse left the popup: letting go outside and coming back is no click.
    pub fn leave(&mut self) {
        self.pressed = None;
    }

    /// The left button came up on `target`: a click when it also went down there.
    pub fn release(&mut self, target: Target, now: Instant) -> Click {
        let pressed = self.pressed.take();
        if !self.guarded {
            return Click::Done(Outcome::Clicked);
        }
        if pressed != Some(target) {
            return Click::Nothing;
        }
        // A question whose time is up does not count any more, also when the timer is late.
        let expired = self.expire(now);
        match target {
            Target::Gap => {
                if expired {
                    Click::Repaint
                } else {
                    Click::Nothing
                }
            }
            Target::Picture => Click::Done(Outcome::Clicked),
            Target::Button(b) => {
                let Some(&confirm) = self.confirm.get(b) else {
                    return Click::Nothing;
                };
                if self.used(b) {
                    return if expired {
                        Click::Repaint
                    } else {
                        Click::Nothing
                    };
                }
                if confirm && self.asking() != Some(b) {
                    self.asking = Some((b, now));
                    self.confirm_at = now + CONFIRM_GUARD;
                    return Click::Repaint;
                }
                let Ok(n) = u8::try_from(b) else {
                    return Click::Nothing;
                };
                if self.keep_open.get(b) != Some(&true) {
                    return Click::Done(Outcome::Button(n));
                }
                if let Some(used) = self.used.get_mut(b) {
                    *used = true;
                }
                self.asking = None;
                Click::Kept(n)
            }
        }
    }

    /// Ends a question that waited [`CONFIRM_TIME`]; `true` when it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        let over = self
            .asking
            .is_some_and(|(_, since)| now.saturating_duration_since(since) >= CONFIRM_TIME);
        if over {
            self.asking = None;
        }
        over
    }
}

/// The background of the popup; a transparent picture is put on it.
pub const BACKGROUND: [u8; 3] = [0x20, 0x20, 0x20];

/// A checked picture, ready to draw: 32-bit BGRX (the X byte is 0), rows top to bottom,
/// transparency already put on [`BACKGROUND`].
#[derive(Clone, PartialEq, Eq)]
pub struct PopupImage {
    pub width: usize,
    pub height: usize,
    pub bgrx: Vec<u8>,
}

/// Never prints the pixels.
impl std::fmt::Debug for PopupImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PopupImage({}x{})", self.width, self.height)
    }
}

impl PopupImage {
    fn from_rgba(img: Rgba) -> Self {
        let mut bgrx = img.data;
        for px in bgrx.as_chunks_mut::<4>().0 {
            let alpha = u32::from(px[3]);
            let mix = |c: u8, bg: u8| {
                ((u32::from(c) * alpha + u32::from(bg) * (255 - alpha) + 127) / 255) as u8
            };
            let red = mix(px[0], BACKGROUND[0]);
            let green = mix(px[1], BACKGROUND[1]);
            let blue = mix(px[2], BACKGROUND[2]);
            *px = [blue, green, red, 0];
        }
        Self {
            width: img.width,
            height: img.height,
            bgrx,
        }
    }
}

/// Longest side of the picture the window keeps (review K3). A larger picture is scaled
/// down once on the popup image thread, so the window holds at most 1920 × 1920 × 4 =
/// 14.7 MB (8.3 MB for 16:9) instead of 33 MB for 4K, and every repaint scales from that.
/// A fixed side and not the screen: the image thread does not know the monitor, and the
/// companion integration never sends more than 1920 px. On screen nothing is lost for a
/// popup up to 1920 px wide; larger popups (`width` above 960 at 200 % scale) are scaled
/// up from it, at most twice, like any other picture.
pub const MAX_KEPT_SIDE: usize = 1920;

/// Checks and decodes a received picture for the popup (on the popup image thread), and
/// scales it down to [`MAX_KEPT_SIDE`] when larger.
pub fn prepare(bytes: &[u8]) -> Result<PopupImage, ImageError> {
    prepare_within(bytes, LIMITS)
}

/// [`prepare`] for a `popup/update`, with its smaller caps.
pub fn prepare_update(bytes: &[u8]) -> Result<PopupImage, ImageError> {
    prepare_within(bytes, UPDATE_LIMITS)
}

fn prepare_within(bytes: &[u8], limits: Limits) -> Result<PopupImage, ImageError> {
    toastimage::decode(bytes, limits)
        .map(|img| toastimage::shrink_to(img, MAX_KEPT_SIDE))
        .map(PopupImage::from_rgba)
}

/// What the window shows.
#[derive(Clone, PartialEq, Eq)]
pub struct PopupView {
    pub title: Option<String>,
    pub image: PopupImage,
    /// The picture's wanted width in logical pixels.
    pub width: u32,
    pub timeout: Duration,
    /// A click on the picture opens a page.
    pub opens: bool,
    pub buttons: Vec<ButtonView>,
    /// How long the popup stays after a click on a button with `busy`.
    pub keep_open_time: Duration,
}

/// Never prints the title.
impl std::fmt::Debug for PopupView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PopupView")
            .field("image", &self.image)
            .field("width", &self.width)
            .field("timeout", &self.timeout)
            .field("opens", &self.opens)
            .field("buttons", &self.buttons)
            .finish_non_exhaustive()
    }
}

/// A button as the window draws it.
#[derive(Clone, PartialEq, Eq)]
pub struct ButtonView {
    pub title: String,
    /// Needs a second click; this text is on the button while it waits for that.
    pub confirm: Option<String>,
    /// Leaves the popup open; this text is on the button until there is a [`ButtonStatus`].
    pub busy: Option<String>,
}

/// Never prints the texts.
impl std::fmt::Debug for ButtonView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ButtonView")
            .field("confirm", &self.confirm.is_some())
            .field("keep_open", &self.busy.is_some())
            .finish_non_exhaustive()
    }
}

/// What came of a button that left the popup open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonState {
    Done,
    Failed,
    /// Home Assistant did not say anything in time.
    NoAnswer,
}

/// The state of a clicked button, as the window shows and speaks it.
#[derive(Clone, PartialEq, Eq)]
pub struct ButtonStatus {
    pub state: ButtonState,
    pub label: String,
    /// For screen readers: with the title of the button.
    pub spoken: String,
}

/// Never prints the texts.
impl std::fmt::Debug for ButtonStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ButtonStatus").field(&self.state).finish()
    }
}

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// Where the window goes and what is drawn where, in physical pixels; `title` and `image`
/// are relative to the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub window: Rect,
    pub title: Option<Rect>,
    pub image: Rect,
    /// One per button, below the picture.
    pub buttons: Vec<Rect>,
    /// Font height of the title and the buttons.
    pub font_px: i32,
}

impl Layout {
    /// What is at this point of the window.
    pub fn target(&self, x: i32, y: i32) -> Target {
        if let Some(b) = self.buttons.iter().position(|r| r.contains(x, y)) {
            Target::Button(b)
        } else if !self.buttons.is_empty() && y >= self.image.bottom {
            Target::Gap
        } else {
            Target::Picture
        }
    }
}

/// Height of a button, in logical pixels: easy to hit, also with a finger.
const BUTTON_HEIGHT: f64 = 40.0;
/// Narrower than this the buttons go below each other.
const MIN_BUTTON_WIDTH: f64 = 120.0;

fn px(logical: f64, scale: f64) -> i32 {
    (logical * scale).round() as i32
}

/// Lays the popup out in the bottom-right corner of `work` (the primary display's work
/// area, so above the taskbar) at `dpi`. The picture gets `width` logical pixels, at most
/// [`MAX_UPSCALE`] times its own width, and the whole popup at most [`SCREEN_SHARE`] of
/// the work area in each direction; the aspect ratio is kept. `buttons` go next to each other
/// below the picture, or below each other when that would make them too narrow to read; a
/// picture narrower than its buttons is centred above them.
pub fn layout(
    img_w: usize,
    img_h: usize,
    width: u32,
    dpi: u32,
    work: Rect,
    has_title: bool,
    buttons: usize,
) -> Layout {
    let scale = f64::from(dpi.max(48)) / 96.0;
    // At most MAX_BUTTONS.
    let n = i32::try_from(buttons).unwrap_or(0);
    let rows = i32::from(n > 0);
    let side_by_side = layout_rows(img_w, img_h, width, scale, work, has_title, (n, rows));
    let too_narrow = side_by_side
        .buttons
        .first()
        .is_some_and(|b| f64::from(b.width()) < MIN_BUTTON_WIDTH * scale);
    if n > 1 && too_narrow {
        layout_rows(img_w, img_h, width, scale, work, has_title, (1, n))
    } else {
        side_by_side
    }
}

/// [`layout`] with the buttons in this many columns and rows.
fn layout_rows(
    img_w: usize,
    img_h: usize,
    width: u32,
    scale: f64,
    work: Rect,
    has_title: bool,
    (cols, rows): (i32, i32),
) -> Layout {
    let margin = px(12.0, scale);
    let pad = px(4.0, scale).max(1);
    let title_h = if has_title { px(32.0, scale) } else { 0 };
    let button_h = px(BUTTON_HEIGHT, scale);
    let buttons_h = rows * (button_h + pad);
    let (iw, ih) = (img_w.max(1) as f64, img_h.max(1) as f64);
    let mut w = (f64::from(width) * scale).min(iw * MAX_UPSCALE);
    let avail_w = f64::from(work.width()) * SCREEN_SHARE - f64::from(2 * pad);
    let avail_h =
        f64::from(work.height()) * SCREEN_SHARE - f64::from(2 * pad + title_h + buttons_h);
    let mut h = w * ih / iw;
    let fit = (avail_w / w).min(avail_h / h).min(1.0);
    if fit > 0.0 {
        w *= fit;
        h *= fit;
    }
    let w = (w.round() as i32).max(1);
    let h = (h.round() as i32).max(1);
    // The buttons need some width, also below a small or a tall picture.
    let content_w = if rows == 0 {
        w
    } else {
        w.max(f64::from(px(f64::from(MIN_WIDTH), scale)).min(avail_w) as i32)
    };
    let win_w = content_w + 2 * pad;
    let win_h = h + 2 * pad + title_h + buttons_h;
    let left = (work.right - margin - win_w).max(work.left);
    let top = (work.bottom - margin - win_h).max(work.top);
    let image_left = pad + (content_w - w) / 2;
    let image = Rect {
        left: image_left,
        top: title_h + pad,
        right: image_left + w,
        bottom: title_h + pad + h,
    };
    let button_w = (content_w - (cols - 1).max(0) * pad) / cols.max(1);
    let buttons = (0..rows)
        .flat_map(|row| (0..cols).map(move |col| (row, col)))
        .map(|(row, col)| {
            let left = pad + col * (button_w + pad);
            let top = image.bottom + pad + row * (button_h + pad);
            Rect {
                left,
                top,
                right: left + button_w,
                bottom: top + button_h,
            }
        })
        .collect();
    Layout {
        window: Rect {
            left,
            top,
            right: left + win_w,
            bottom: top + win_h,
        },
        title: has_title.then_some(Rect {
            left: pad + px(4.0, scale),
            top: 0,
            right: win_w - pad - px(4.0, scale),
            bottom: title_h,
        }),
        image,
        buttons,
        font_px: px(15.0, scale),
    }
}

/// Where a picture of `w` × `h` goes in the picture area `r`: all of it when the shape is the
/// same (within rounding), otherwise as large as fits, in the middle. The popup keeps its
/// size when a newer picture has another shape.
pub fn fit(w: usize, h: usize, r: Rect) -> Rect {
    let (rw, rh) = (r.width(), r.height());
    if w == 0 || h == 0 || rw <= 0 || rh <= 0 {
        return r;
    }
    let scale = (f64::from(rw) / w as f64).min(f64::from(rh) / h as f64);
    let (fw, fh) = (
        ((w as f64 * scale).round() as i32).clamp(1, rw),
        ((h as f64 * scale).round() as i32).clamp(1, rh),
    );
    if rw - fw <= 2 && rh - fh <= 2 {
        return r;
    }
    let left = r.left + (rw - fw) / 2;
    let top = r.top + (rh - fh) / 2;
    Rect {
        left,
        top,
        right: left + fw,
        bottom: top + fh,
    }
}

/// Why a popup is not shown (or is taken away), for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// A confirmation question of the app is open (or just ended).
    Question,
    /// The screen is shared (#3).
    Sharing,
    /// The Windows session is locked.
    Locked,
    /// Do not disturb, Focus, presentation mode or a full-screen app.
    Quiet,
    /// A call, while the user turned popups during calls off.
    Meeting,
}

impl Block {
    pub fn as_str(self) -> &'static str {
        match self {
            Block::Question => "a confirmation question is open",
            Block::Sharing => "the screen is shared",
            Block::Locked => "the session is locked",
            Block::Quiet => "a Focus session, a full-screen app or presentation mode",
            Block::Meeting => "in a call, and popups during calls are off",
        }
    }
}

/// What decides whether a popup may be on the screen now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conditions {
    pub question: bool,
    /// The toast decision of #3 ([`super::screenshare::gate`]): anything but `Show` means
    /// sharing. A popup is never queued: an old doorbell picture is of no use.
    pub sharing: Gate,
    pub locked: Tri,
    /// `None` when Windows does not say.
    pub quiet: Option<bool>,
    pub in_meeting: Tri,
    /// The setting "Show camera popups during a call".
    pub in_meeting_allowed: bool,
}

/// The first reason the popup may not be shown, or `None`. Unknown states show it
/// (fail-open, like the toasts of #3), except that a known share always wins.
pub fn blocked(c: Conditions) -> Option<Block> {
    if c.question {
        Some(Block::Question)
    } else if c.sharing != Gate::Show {
        Some(Block::Sharing)
    } else if c.locked == Tri::On {
        Some(Block::Locked)
    } else if c.quiet == Some(true) {
        Some(Block::Quiet)
    } else if !c.in_meeting_allowed && c.in_meeting == Tri::On {
        Some(Block::Meeting)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::toastimage::tests::{b64, png_of, tiny_jpeg};
    use super::*;

    fn clean(s: &str, max: usize) -> String {
        s.chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .take(max)
            .collect::<String>()
            .trim()
            .to_owned()
    }

    fn p(payload: &str) -> Result<PopupRequest, Refused> {
        parse(payload.as_bytes(), clean)
    }

    fn img() -> String {
        b64(&png_of(4, 3, png::ColorType::Rgb))
    }

    #[test]
    fn full_and_minimal_requests() {
        let r = p(&format!(
            r#"{{"id":"door-1","title":"Front\ndoor","image":"{}","timeout":120,"width":1600}}"#,
            img()
        ))
        .unwrap();
        assert_eq!(r.id, "door-1");
        assert_eq!(r.title.as_deref(), Some("Front door"));
        assert!(r.image.starts_with(b"\x89PNG"));
        assert_eq!(r.timeout, Duration::from_secs(120));
        assert_eq!(r.width, 1600);
        let r = p(&format!(r#"{{"id":"a","image":"{}"}}"#, img())).unwrap();
        assert_eq!(r.title, None);
        assert_eq!(r.timeout, Duration::from_secs(DEFAULT_TIMEOUT_SECS));
        assert_eq!(r.width, DEFAULT_WIDTH);
        // Explicit nulls are the same as leaving them out; an empty title is none.
        let r = p(&format!(
            r#"{{"id":"a","image":"{}","title":" ","timeout":null,"width":null}}"#,
            img()
        ))
        .unwrap();
        assert_eq!((r.title, r.width), (None, DEFAULT_WIDTH));
        let r = p(&format!(
            r#"{{"id":"a","image":"{}","width":240,"timeout":5}}"#,
            img()
        ))
        .unwrap();
        assert_eq!((r.width, r.timeout), (240, Duration::from_secs(5)));
    }

    #[test]
    fn refused_requests_say_their_id_when_it_is_valid() {
        let with_id = Refused {
            id: Some("x1".into()),
        };
        let without = Refused { id: None };
        let i = img();
        for (payload, want) in [
            // Unknown fields: a page is a path, never an address.
            (
                format!(r#"{{"id":"x1","image":"{i}","url":"http://x"}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","height":300}}"#),
                &with_id,
            ),
            // No picture, or not base64, or a link instead of a picture.
            (r#"{"id":"x1"}"#.to_owned(), &with_id),
            (r#"{"id":"x1","image":null}"#.to_owned(), &with_id),
            (r#"{"id":"x1","image":"not base64!"}"#.to_owned(), &with_id),
            (
                r#"{"id":"x1","image":"http://cam/snap.jpg"}"#.to_owned(),
                &with_id,
            ),
            // Timeout and width out of range or of the wrong type.
            (
                format!(r#"{{"id":"x1","image":"{i}","timeout":4}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","timeout":121}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","timeout":15.5}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","timeout":"15"}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":239}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":1601}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":-640}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":640.5}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":"640"}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","width":4294967296}}"#),
                &with_id,
            ),
            (
                format!(r#"{{"id":"x1","image":"{i}","title":5}}"#),
                &with_id,
            ),
            // No usable id.
            (format!(r#"{{"image":"{i}"}}"#), &without),
            (format!(r#"{{"id":"a b","image":"{i}"}}"#), &without),
            (format!(r#"{{"id":"","image":"{i}"}}"#), &without),
            ("[1]".to_owned(), &without),
            ("not json".to_owned(), &without),
            (String::new(), &without),
        ] {
            assert_eq!(&p(&payload).unwrap_err(), want, "{payload}");
        }
        let big = vec![b' '; MAX_POPUP_PAYLOAD + 1];
        assert_eq!(parse(&big, clean).unwrap_err(), without);
    }

    #[test]
    fn the_picture_may_be_larger_than_a_toasts() {
        // Over the toast's 384 KiB, within the popup's 1 MiB.
        let mut bytes = png_of(1, 1, png::ColorType::Rgb);
        bytes.resize(600 * 1024, 0);
        let r = p(&format!(r#"{{"id":"a","image":"{}"}}"#, b64(&bytes))).unwrap();
        assert_eq!(r.image.len(), 600 * 1024);
        // Over 1 MiB: refused before anything else.
        bytes.resize(MAX_IMAGE_BYTES + 3, 0);
        let payload = format!(r#"{{"id":"a","image":"{}"}}"#, b64(&bytes));
        assert!(payload.len() < MAX_POPUP_PAYLOAD, "{}", payload.len());
        assert_eq!(
            p(&payload).unwrap_err(),
            Refused {
                id: Some("a".into())
            }
        );
        // The largest base64 picture fits in the payload limit.
        const { assert!(MAX_IMAGE_BYTES.div_ceil(3) * 4 + 1024 < MAX_POPUP_PAYLOAD) };
    }

    /// Review K3: only a picture above 1920 px is scaled down, aspect kept, and a
    /// portrait picture by its height.
    #[test]
    fn large_pictures_are_kept_at_most_1920_px() {
        let fits = prepare(&png_of(1920, 1080, png::ColorType::Rgb)).unwrap();
        assert_eq!((fits.width, fits.height), (1920, 1080));
        let portrait = prepare(&png_of(1500, 4000, png::ColorType::Grayscale)).unwrap();
        assert_eq!((portrait.width, portrait.height), (720, 1920));
        assert_eq!(portrait.bgrx.len(), 720 * 1920 * 4);
        let small = prepare(&png_of(640, 360, png::ColorType::Rgb)).unwrap();
        assert_eq!((small.width, small.height), (640, 360));
    }

    #[test]
    fn pictures_are_checked_with_the_popup_caps() {
        // 4K UHD is accepted, which a toast refuses (above its 4 MP).
        let uhd = png_of(3840, 2160, png::ColorType::Grayscale);
        assert!(uhd.len() < MAX_IMAGE_BYTES, "{}", uhd.len());
        // Kept at most 1920 px on its longest side (review K3): 8.3 MB instead of 33 MB.
        let out = prepare(&uhd).unwrap();
        assert_eq!(
            (out.width, out.height, out.bgrx.len()),
            (1920, 1080, 1920 * 1080 * 4)
        );
        assert_eq!(toastimage::sanitize(&uhd), Err(ImageError::Dimensions));
        // Above 8.3 MP, or a side above 4096: refused before decoding.
        let bomb = png_of(3000, 3000, png::ColorType::Grayscale);
        assert_eq!(prepare(&bomb), Err(ImageError::Dimensions));
        let wide = png_of(5000, 1, png::ColorType::Grayscale);
        assert_eq!(prepare(&wide), Err(ImageError::Dimensions));
        // Other formats by signature, broken files.
        for other in [
            &b"GIF89a\x01\x00\x01\x00"[..],
            b"<svg/>",
            b"RIFF\0\0\0\0WEBP",
            b"",
        ] {
            assert!(prepare(other).is_err(), "{other:?}");
        }
        let png_ok = png_of(16, 16, png::ColorType::Rgb);
        assert_eq!(
            prepare(&png_ok[..png_ok.len() / 2]),
            Err(ImageError::Decode)
        );
        assert_eq!(prepare(&tiny_jpeg()).unwrap().width, 8);
    }

    #[test]
    fn transparency_is_put_on_the_background() {
        // One fully transparent and one opaque red pixel.
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255, 255, 255, 0, 255, 0, 0, 255])
            .unwrap();
        w.finish().unwrap();
        let img = prepare(&out).unwrap();
        assert_eq!(
            img.bgrx,
            [BACKGROUND[2], BACKGROUND[1], BACKGROUND[0], 0, 0, 0, 255, 0]
        );
    }

    #[test]
    fn debug_output_holds_no_picture() {
        let r = p(&format!(
            r#"{{"id":"a","title":"Door","image":"{}"}}"#,
            img()
        ))
        .unwrap();
        let s = format!("{r:?}");
        assert!(s.contains("image_bytes") && !s.contains("137, 80"), "{s}");
        assert!(!s.contains("Door"), "not even the title: {s}");
        let i = prepare(&png_of(4, 3, png::ColorType::Rgb)).unwrap();
        assert_eq!(format!("{i:?}"), "PopupImage(4x3)");
    }

    fn work_1080() -> Rect {
        // 1920 x 1080 with a 48 px taskbar at the bottom.
        Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        }
    }

    #[test]
    fn layout_in_the_bottom_right_corner_above_the_taskbar() {
        let l = layout(1920, 1080, 640, 96, work_1080(), true, 0);
        assert_eq!(l.image.width(), 640);
        assert_eq!(l.image.height(), 360);
        assert_eq!(l.window.right, 1920 - 12);
        assert_eq!(l.window.bottom, 1032 - 12);
        assert_eq!(l.window.width(), 640 + 8);
        assert_eq!(l.window.height(), 360 + 8 + 32);
        assert_eq!(l.title.unwrap().height(), 32);
        // Without a title there is no title strip.
        let l = layout(1920, 1080, 640, 96, work_1080(), false, 0);
        assert!(l.title.is_none());
        assert_eq!((l.image.top, l.window.height()), (4, 368));
        // A taskbar on the left or at the top: the work area says where.
        let w = Rect {
            left: 64,
            top: 40,
            right: 1920,
            bottom: 1080,
        };
        let l = layout(1920, 1080, 400, 96, w, true, 0);
        assert_eq!((l.window.right, l.window.bottom), (1908, 1068));
        // A primary display that is not at 0,0 in the virtual desktop.
        let w = Rect {
            left: -2560,
            top: 0,
            right: 0,
            bottom: 1400,
        };
        let l = layout(1920, 1080, 640, 96, w, true, 0);
        assert_eq!(l.window.right, -12);
    }

    #[test]
    fn layout_scales_with_the_dpi() {
        // 150 %: 640 logical = 960 physical, margins and title scale too.
        let w = Rect {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2088,
        };
        let l = layout(2560, 1440, 640, 144, w, true, 0);
        assert_eq!((l.image.width(), l.image.height()), (960, 540));
        assert_eq!(l.window.right, 3840 - 18);
        assert_eq!(l.title.unwrap().height(), 48);
        assert_eq!(l.font_px, 23);
        // 200 % with width 1200: 2400 physical.
        let l = layout(3840, 2160, 1200, 192, w, true, 0);
        assert_eq!(l.image.width(), 2400);
    }

    #[test]
    fn layout_stays_within_the_screen_and_keeps_the_aspect() {
        // Width 1600 on a 1366 x 728 work area: at most 90 % in each direction.
        let w = Rect {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 728,
        };
        let l = layout(1920, 1080, 1600, 96, w, true, 0);
        assert!(f64::from(l.window.width()) <= 1366.0 * SCREEN_SHARE + 1.0);
        assert!(f64::from(l.window.height()) <= 728.0 * SCREEN_SHARE + 1.0);
        let ratio = f64::from(l.image.width()) / f64::from(l.image.height());
        assert!((ratio - 16.0 / 9.0).abs() < 0.01, "{ratio}");
        assert!(l.window.left >= 0 && l.window.top >= 0);
        // A tall picture is limited by the height.
        let l = layout(1080, 1920, 1200, 96, work_1080(), false, 0);
        assert!(f64::from(l.window.height()) <= 1032.0 * SCREEN_SHARE + 1.0);
        let ratio = f64::from(l.image.height()) / f64::from(l.image.width());
        assert!((ratio - 16.0 / 9.0).abs() < 0.02, "{ratio}");
    }

    #[test]
    fn small_pictures_are_enlarged_at_most_twice() {
        let l = layout(320, 180, 1200, 96, work_1080(), true, 0);
        assert_eq!((l.image.width(), l.image.height()), (640, 360));
        // Within twice: the wanted width.
        let l = layout(640, 360, 1000, 96, work_1080(), true, 0);
        assert_eq!(l.image.width(), 1000);
        // A tiny picture stays tiny rather than a blur.
        let l = layout(8, 8, 640, 96, work_1080(), false, 0);
        assert_eq!(l.image.width(), 16);
    }

    #[test]
    fn blocking_rules() {
        let ok = Conditions {
            question: false,
            sharing: Gate::Show,
            locked: Tri::Off,
            quiet: Some(false),
            in_meeting: Tri::On,
            in_meeting_allowed: true,
        };
        assert_eq!(blocked(ok), None);
        // Unknown states show it (fail-open).
        assert_eq!(
            blocked(Conditions {
                locked: Tri::Unknown,
                quiet: None,
                in_meeting: Tri::Unknown,
                ..ok
            }),
            None
        );
        // Sharing, held or dropped for toasts alike: never queued for a popup.
        assert_eq!(
            blocked(Conditions {
                sharing: Gate::Hold,
                ..ok
            }),
            Some(Block::Sharing)
        );
        assert_eq!(
            blocked(Conditions {
                sharing: Gate::Drop,
                ..ok
            }),
            Some(Block::Sharing)
        );
        assert_eq!(
            blocked(Conditions {
                locked: Tri::On,
                ..ok
            }),
            Some(Block::Locked)
        );
        assert_eq!(
            blocked(Conditions {
                quiet: Some(true),
                ..ok
            }),
            Some(Block::Quiet)
        );
        assert_eq!(
            blocked(Conditions {
                question: true,
                ..ok
            }),
            Some(Block::Question)
        );
        // Calls: only with the setting off, and only a known call.
        let no_calls = Conditions {
            in_meeting_allowed: false,
            ..ok
        };
        assert_eq!(blocked(no_calls), Some(Block::Meeting));
        assert_eq!(
            blocked(Conditions {
                in_meeting: Tri::Unknown,
                ..no_calls
            }),
            None
        );
        assert_eq!(
            blocked(Conditions {
                in_meeting: Tri::Off,
                ..no_calls
            }),
            None
        );
    }

    #[test]
    fn reasons_are_the_documented_strings() {
        let all = [
            Reason::Clicked,
            Reason::Timeout,
            Reason::Replaced,
            Reason::Suppressed,
            Reason::Duplicate,
            Reason::Invalid,
        ];
        let names: Vec<_> = all.iter().map(|r| r.as_str()).collect();
        assert_eq!(
            names,
            [
                "clicked",
                "timeout",
                "replaced",
                "suppressed",
                "duplicate",
                "invalid"
            ]
        );
        let v: serde_json::Value =
            serde_json::from_str(&result_payload("i", Reason::Replaced)).unwrap();
        assert_eq!(v, json!({"id": "i", "reason": "replaced"}));
    }

    fn with(extra: &str) -> Result<PopupRequest, Refused> {
        p(&format!(r#"{{"id":"x1","image":"{}",{extra}}}"#, img()))
    }

    #[test]
    fn buttons_and_pages() {
        let r = with(
            r#""path":"/lovelace/door","buttons":[
                {"id":"talk","title":"Talk","path":"/lovelace/door?kiosk"},
                {"id":"open","title":"Open\nthe door","confirm":true},
                {"id":"no","title":"Ignore","confirm":false,"path":null}]"#,
        )
        .unwrap();
        assert_eq!(r.path.as_deref(), Some("/lovelace/door"));
        assert_eq!(r.buttons.len(), 3);
        assert_eq!(r.buttons[0].path.as_deref(), Some("/lovelace/door?kiosk"));
        assert!(!r.buttons[0].confirm);
        assert_eq!(r.buttons[1].title, "Open the door");
        assert!(r.buttons[1].confirm);
        assert_eq!(
            (r.buttons[2].confirm, r.buttons[2].path.as_ref()),
            (false, None)
        );
        let s = format!("{r:?}");
        assert!(!s.contains("lovelace") && !s.contains("Talk"), "{s}");
        // Left out, null and empty are the same: a popup as before.
        for none in [
            r#""buttons":[]"#,
            r#""buttons":null,"path":null"#,
            r#""width":640"#,
        ] {
            let r = with(none).unwrap();
            assert_eq!((r.path, r.buttons.len()), (None, 0), "{none}");
        }
    }

    #[test]
    fn bad_buttons_and_pages_refuse_the_popup() {
        let b = |fields: &str| format!(r#""buttons":[{{"id":"a","title":"A"{fields}}}]"#);
        assert!(with(&b("")).is_ok());
        for bad in [
            b(r#","path":"https://other.example/""#),
            b(r#","path":"//other.example""#),
            b(r#","path":"""#),
            b(r#","path":"\\\\server\\share""#),
            b(r#","path":5"#),
            b(r#","url":"/lovelace""#),
            b(r#","confirm":"yes""#),
            b(r#","confirm":1"#),
            r#""buttons":[{"id":"a"}]"#.to_owned(),
            r#""buttons":[{"title":"A"}]"#.to_owned(),
            r#""buttons":[{"id":"A","title":"A"}]"#.to_owned(),
            r#""buttons":[{"id":"","title":"A"}]"#.to_owned(),
            r#""buttons":[{"id":"a","title":" "}]"#.to_owned(),
            r#""buttons":[{"id":"a","title":"A"},{"id":"a","title":"B"}]"#.to_owned(),
            r#""buttons":[{"id":"a","title":"A"},{"id":"b","title":"A"},{"id":"c","title":"A"},{"id":"d","title":"A"}]"#.to_owned(),
            r#""buttons":{"id":"a","title":"A"}"#.to_owned(),
            r#""buttons":"a""#.to_owned(),
            r#""path":"https://other.example/""#.to_owned(),
            r#""path":"/auth/authorize""#.to_owned(),
            r#""path":"""#.to_owned(),
            r#""path":["/lovelace"]"#.to_owned(),
        ] {
            assert_eq!(
                with(&bad).unwrap_err().id.as_deref(),
                Some("x1"),
                "{bad}"
            );
        }
    }

    #[test]
    fn keep_open_fields() {
        let secs = Duration::from_secs;
        let r = with(
            r#""buttons":[{"id":"open","title":"Open","keep_open":true},{"id":"no","title":"No"}]"#,
        )
        .unwrap();
        assert!(r.buttons[0].keep_open && !r.buttons[1].keep_open);
        assert_eq!(r.keep_open_time, secs(20));
        let time = |t: &str| with(&format!(r#""keep_open_time":{t}"#)).map(|r| r.keep_open_time);
        assert_eq!(time("10"), Ok(secs(10)));
        assert_eq!(time("60"), Ok(secs(60)));
        assert_eq!(time("null"), Ok(secs(20)));
        for bad in ["9", "61", "-20", "20.5", "\"20\"", "true"] {
            assert_eq!(time(bad).unwrap_err().id.as_deref(), Some("x1"), "{bad}");
        }
        for bad in ["1", "\"yes\""] {
            let b = format!(r#""buttons":[{{"id":"a","title":"A","keep_open":{bad}}}]"#);
            assert!(with(&b).is_err(), "{bad}");
        }
        // What it says at the end of the wait can still be read.
        assert_eq!(feedback_wait(secs(20)), secs(15));
        assert_eq!(feedback_wait(secs(60)), secs(15));
        assert_eq!(feedback_wait(secs(10)), secs(5));
    }

    #[test]
    fn feedback_payloads() {
        let f = |p: &str| parse_feedback(p.as_bytes(), clean);
        let ok = f(r#"{"id":"a","button":"open","ok":true,"text":" The\ndoor "}"#).unwrap();
        assert_eq!((ok.ok, ok.text.as_deref()), (true, Some("The door")));
        assert!(!format!("{ok:?}").contains("door"));
        for none in [
            r#"{"id":"a","button":"open","ok":false}"#,
            r#"{"id":"a","button":"open","ok":false,"text":null}"#,
            r#"{"id":"a","button":"open","ok":false,"text":" "}"#,
        ] {
            let got = f(none).unwrap();
            assert_eq!((got.ok, got.text), (false, None), "{none}");
        }
        let long = f(&format!(
            r#"{{"id":"a","button":"open","ok":true,"text":"{}"}}"#,
            "é".repeat(200)
        ))
        .unwrap();
        assert_eq!(long.text.unwrap().chars().count(), MAX_FEEDBACK_CHARS);
        for bad in [
            r#"{"id":"a","button":"open"}"#,
            r#"{"id":"a","ok":true}"#,
            r#"{"button":"open","ok":true}"#,
            r#"{"id":"a b","button":"open","ok":true}"#,
            r#"{"id":"a","button":"Open","ok":true}"#,
            r#"{"id":"a","button":"open","ok":"true"}"#,
            r#"{"id":"a","button":"open","ok":1}"#,
            r#"{"id":"a","button":"open","ok":true,"url":"https://x.example"}"#,
            r#"{"id":"a","button":"open","ok":true,"path":"/lovelace"}"#,
            r#"{"id":"a","button":"open","ok":true,"text":5}"#,
            "",
            "[]",
        ] {
            assert!(f(bad).is_none(), "{bad}");
        }
        assert!(parse_feedback(&[b' '; MAX_FEEDBACK_PAYLOAD + 1], clean).is_none());
    }

    /// A button with `keep_open` counts once, whatever is clicked after it; the other
    /// buttons and the picture go on.
    #[test]
    fn a_kept_open_button_counts_once() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut v = view(false, &[true, false]);
        v.buttons[0].busy = Some("Busy".into());
        let mut c = Clicks::new(&v, t0);
        let click = |c: &mut Clicks, t: Target, at: Instant| {
            c.press(t, at);
            c.release(t, at)
        };
        let open = Target::Button(0);
        assert_eq!(click(&mut c, open, ms(1000)), Click::Repaint, "asks first");
        assert_eq!(click(&mut c, open, ms(1100)), Click::Nothing, "too fast");
        assert!(!c.used(0));
        assert_eq!(click(&mut c, open, ms(2000)), Click::Kept(0));
        assert!(c.used(0) && c.asking().is_none());
        for n in 0..40 {
            assert_eq!(click(&mut c, open, ms(2001 + n * 300)), Click::Nothing);
        }
        assert_eq!(
            click(&mut c, Target::Button(1), ms(20_000)),
            Click::Done(Outcome::Button(1))
        );
        assert_eq!(
            click(&mut c, Target::Picture, ms(21_000)),
            Click::Done(Outcome::Clicked)
        );
    }

    fn view(opens: bool, confirm: &[bool]) -> PopupView {
        PopupView {
            title: None,
            image: prepare(&png_of(4, 3, png::ColorType::Rgb)).unwrap(),
            width: 640,
            timeout: Duration::from_secs(15),
            opens,
            buttons: confirm
                .iter()
                .map(|c| ButtonView {
                    title: "B".into(),
                    confirm: c.then(|| "Click again".into()),
                    busy: None,
                })
                .collect(),
            keep_open_time: Duration::from_secs(DEFAULT_KEEP_OPEN_SECS),
        }
    }

    fn click(c: &mut Clicks, t: Target, at: Instant) -> Click {
        c.press(t, at);
        c.release(t, at + Duration::from_millis(80))
    }

    const BUTTON0: Target = Target::Button(0);
    const BUTTON1: Target = Target::Button(1);

    #[test]
    fn a_plain_popup_closes_on_any_click_as_before() {
        let t0 = Instant::now();
        let mut c = Clicks::new(&view(false, &[]), t0);
        // At once, and also when the press began before the popup appeared.
        assert_eq!(
            c.release(Target::Picture, t0),
            Click::Done(Outcome::Clicked)
        );
    }

    #[test]
    fn early_and_stray_clicks_do_not_count() {
        let t0 = Instant::now();
        let ms = |ms| t0 + Duration::from_millis(ms);
        for v in [view(true, &[]), view(false, &[false]), view(true, &[false])] {
            let mut c = Clicks::new(&v, t0);
            for t in [Target::Picture, BUTTON0] {
                // Let go without a press here: it began before the popup appeared.
                assert_eq!(c.release(t, ms(5000)), Click::Nothing);
                assert_eq!(click(&mut c, t, ms(0)), Click::Nothing);
                assert_eq!(click(&mut c, t, ms(699)), Click::Nothing);
            }
            // Pressed too early, let go later.
            c.press(Target::Picture, ms(600));
            assert_eq!(c.release(Target::Picture, ms(900)), Click::Nothing);
            // Dragged from one place to another.
            c.press(Target::Picture, ms(3000));
            assert_eq!(c.release(BUTTON0, ms(3100)), Click::Nothing);
            assert_eq!(click(&mut c, Target::Gap, ms(3200)), Click::Nothing);
            assert_eq!(
                click(&mut c, Target::Picture, ms(3300)),
                Click::Done(Outcome::Clicked)
            );
        }
        let mut c = Clicks::new(&view(false, &[false, false]), t0);
        assert_eq!(
            click(&mut c, BUTTON1, ms(700)),
            Click::Done(Outcome::Button(1))
        );
        // A button that does not exist.
        assert_eq!(click(&mut c, Target::Button(2), ms(900)), Click::Nothing);
    }

    #[test]
    fn a_button_with_confirm_needs_a_second_click_in_time() {
        let t0 = Instant::now();
        let ms = |ms| t0 + Duration::from_millis(ms);
        let mut c = Clicks::new(&view(false, &[true, true]), t0);
        assert_eq!(click(&mut c, BUTTON0, ms(1000)), Click::Repaint);
        assert_eq!(c.asking(), Some(0));
        // The second half of a double click is not the answer.
        assert_eq!(click(&mut c, BUTTON0, ms(1200)), Click::Nothing);
        assert_eq!(c.asking(), Some(0));
        assert_eq!(
            click(&mut c, BUTTON0, ms(2000)),
            Click::Done(Outcome::Button(0))
        );
        // Too late: it asks again instead, also when the timer did not come.
        let mut c = Clicks::new(&view(false, &[true, true]), t0);
        assert_eq!(click(&mut c, BUTTON0, ms(1000)), Click::Repaint);
        assert!(!c.expire(ms(6000)));
        assert_eq!(click(&mut c, BUTTON0, ms(6100)), Click::Repaint);
        assert_eq!(c.asking(), Some(0));
        assert!(c.expire(ms(11_200)));
        assert_eq!(c.asking(), None);
        assert!(!c.expire(ms(12_000)));
        // Another button asks for itself: one click each is not two clicks.
        assert_eq!(click(&mut c, BUTTON0, ms(13_000)), Click::Repaint);
        assert_eq!(click(&mut c, BUTTON1, ms(14_000)), Click::Repaint);
        assert_eq!(c.asking(), Some(1));
        assert_eq!(click(&mut c, BUTTON0, ms(15_000)), Click::Repaint);
    }

    /// Somebody clicks on and on, at any speed a hand (or a broken mouse button) has, while
    /// the popup appears under the mouse: nothing is confirmed (review B2).
    #[test]
    fn a_series_of_fast_clicks_never_confirms() {
        for step in (20..=690).step_by(10) {
            for button in [BUTTON0, Target::Picture] {
                let t0 = Instant::now();
                let mut c = Clicks::new(&view(true, &[true, true]), t0);
                let mut at = t0;
                for _ in 0..400 {
                    at += Duration::from_millis(step);
                    assert_eq!(click(&mut c, button, at), Click::Nothing, "{step} ms");
                }
                // After a rest the clicks count again.
                at += CLICK_GUARD;
                assert_ne!(click(&mut c, button, at), Click::Nothing, "{step} ms");
            }
            // The same after a first click that counted: the button only asks.
            let t0 = Instant::now();
            let mut c = Clicks::new(&view(false, &[true]), t0);
            let mut at = t0 + Duration::from_secs(2);
            assert_eq!(click(&mut c, BUTTON0, at), Click::Repaint);
            for _ in 0..400 {
                at += Duration::from_millis(step);
                let got = click(&mut c, BUTTON0, at);
                assert!(
                    matches!(got, Click::Nothing | Click::Repaint),
                    "{step} ms: {got:?}"
                );
            }
        }
    }

    /// Pressed, dragged out, let go outside, and back (review N1).
    #[test]
    fn a_press_ends_when_the_mouse_leaves() {
        let t0 = Instant::now();
        let mut c = Clicks::new(&view(true, &[false]), t0);
        let at = t0 + Duration::from_secs(2);
        c.press(BUTTON0, at);
        c.leave();
        assert_eq!(c.release(BUTTON0, at), Click::Nothing);
        assert_eq!(click(&mut c, BUTTON0, at), Click::Done(Outcome::Button(0)));
    }

    /// Titles, questions and pages stay out of the log (review N5).
    #[test]
    fn debug_output_holds_no_titles_or_pages() {
        let r = p(&format!(
            r#"{{"id":"a","title":"secret-title","image":"{}","path":"/secret-page","buttons":[{{"id":"b","title":"secret-button","confirm":true,"path":"/secret-page"}}]}}"#,
            img()
        ))
        .unwrap();
        let v = PopupView {
            title: r.title.clone(),
            image: PopupImage {
                width: 1,
                height: 1,
                bgrx: vec![0; 4],
            },
            width: 640,
            timeout: Duration::from_secs(5),
            opens: true,
            buttons: vec![ButtonView {
                title: "secret-button".into(),
                confirm: Some("secret-question".into()),
                busy: Some("secret-busy".into()),
            }],
            keep_open_time: Duration::from_secs(20),
        };
        for text in [
            format!("{r:?}"),
            format!("{:?}", r.buttons),
            format!("{v:?}"),
            format!("{:?}", v.buttons),
        ] {
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[test]
    fn updates() {
        let u = |id: &str, image: &str| {
            parse_update(format!(r#"{{"id":"{id}","image":"{image}"}}"#).as_bytes())
        };
        let got = u("door-1", &img()).unwrap();
        assert_eq!(got.id, "door-1");
        assert_eq!(
            format!("{got:?}"),
            format!(
                "PopupUpdate {{ id: \"door-1\", image_bytes: {} }}",
                got.image.len()
            )
        );
        assert!(prepare_update(&got.image).is_ok());
        assert_eq!(u("a b", &img()), None);
        assert_eq!(u("", &img()), None);
        assert_eq!(u("a", "https://other.example/x.jpg"), None);
        assert_eq!(parse_update(b"{}"), None);
        assert_eq!(parse_update(b"[1]"), None);
        // Nothing else can be changed with it.
        assert_eq!(
            parse_update(format!(r#"{{"id":"a","image":"{}","timeout":120}}"#, img()).as_bytes()),
            None
        );
        // Its own, smaller caps.
        assert_eq!(u("a", &b64(&vec![0; MAX_UPDATE_IMAGE_BYTES + 1])), None);
        let wide = png_of(1921, 1, png::ColorType::Grayscale);
        assert!(prepare(&wide).is_ok());
        assert!(prepare_update(&wide).is_err());
        assert!(MAX_UPDATE_IMAGE_BYTES.div_ceil(3) * 4 + 200 <= MAX_UPDATE_PAYLOAD);
    }

    #[test]
    fn a_picture_of_another_shape_keeps_its_own() {
        let r = Rect {
            left: 10,
            top: 40,
            right: 650,
            bottom: 400,
        };
        assert_eq!(fit(1920, 1080, r), r);
        assert_eq!(fit(1279, 720, r), r);
        // 4:3 in 16:9: bars at the sides.
        assert_eq!(
            fit(640, 480, r),
            Rect {
                left: 90,
                top: 40,
                right: 570,
                bottom: 400
            }
        );
        // Very wide: bars above and below.
        let w = fit(1280, 360, r);
        assert_eq!((w.left, w.right, w.height()), (10, 650, 180));
        assert_eq!(fit(0, 5, r), r);
        assert!(fit(1920, 1, r).height() >= 1);
    }

    #[test]
    fn layout_with_buttons() {
        let plain = layout(1920, 1080, 640, 96, work_1080(), true, 0);
        assert_eq!(plain.buttons, []);
        assert_eq!(plain.target(0, 0), Target::Picture);
        assert_eq!(plain.target(300, plain.image.bottom + 1), Target::Picture);
        let l = layout(1920, 1080, 640, 96, work_1080(), true, 3);
        assert_eq!(l.image, plain.image);
        assert_eq!(l.window.height(), plain.window.height() + 44);
        assert_eq!(l.window.bottom, plain.window.bottom);
        assert_eq!(l.buttons.len(), 3);
        for b in &l.buttons {
            assert_eq!((b.width(), b.height()), (210, 40));
            assert_eq!(b.top, l.image.bottom + 4);
        }
        assert!(l.buttons[2].right <= l.window.width() - 4);
        let b1 = l.buttons[1];
        assert_eq!(l.target(b1.left, b1.top), BUTTON1);
        assert_eq!(l.target(b1.right - 1, b1.bottom - 1), BUTTON1);
        assert_eq!(l.target(b1.right, b1.top), Target::Gap);
        assert_eq!(l.target(b1.left, b1.bottom), Target::Gap);
        assert_eq!(l.target(b1.left, b1.top - 1), Target::Gap);
        assert_eq!(l.target(b1.left, l.image.bottom - 1), Target::Picture);
        assert_eq!(l.target(10, 5), Target::Picture, "the title");
    }

    #[test]
    fn narrow_popups_stack_their_buttons_and_stay_on_the_screen() {
        // A small picture: the buttons get their width, the picture is centred.
        let l = layout(40, 30, 640, 96, work_1080(), false, 3);
        assert_eq!(l.window.width(), 248);
        assert_eq!(l.image.width(), 80);
        assert_eq!(l.image.left, 4 + (240 - 80) / 2);
        assert_eq!(l.buttons.len(), 3);
        assert!(l.buttons.iter().all(|b| b.width() == 240 && b.left == 4));
        assert_eq!(l.buttons[1].top, l.buttons[0].bottom + 4);
        // A tall picture on a small screen at 200 %: still within 90 %.
        let w = Rect {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 728,
        };
        for buttons in 0..=3 {
            let l = layout(1080, 1920, 1600, 192, w, true, buttons);
            assert!(f64::from(l.window.height()) <= 728.0 * SCREEN_SHARE + 1.0);
            assert!(f64::from(l.window.width()) <= 1366.0 * SCREEN_SHARE + 1.0);
            assert_eq!(l.buttons.len(), buttons);
            if let Some(last) = l.buttons.last() {
                assert!(last.bottom < l.window.height());
            }
        }
    }

    #[test]
    fn a_chosen_button_is_in_the_answer() {
        let v = |b, open| -> serde_json::Value {
            let elapsed = Duration::from_micros(3_210_900);
            serde_json::from_str(&click_payload("i", b, open, elapsed)).unwrap()
        };
        let want = json!({"id": "i", "button": "open", "elapsed_ms": 3210, "reason": "clicked"});
        assert_eq!(v(Some("open"), false), want);
        let mut kept = want;
        kept["open"] = true.into();
        assert_eq!(v(Some("open"), true), kept);
        assert_eq!(
            v(None, false),
            json!({"id": "i", "elapsed_ms": 3210, "reason": "clicked"})
        );
    }
}
