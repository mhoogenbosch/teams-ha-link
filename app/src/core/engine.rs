//! The engine: samples the platform, derives and debounces the signals, keeps the statistics
//! and talks MQTT. Runs on its own thread with a single-threaded tokio runtime. All OS access
//! goes through the [`Platform`] trait, so this module stays platform-independent.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::audiooutput::{self, AudioOutput};
use super::backfill;
use super::backoff;
use super::commands::{self, Inbound};
use super::debounce::{DEBOUNCE, Debounced};
use super::discovery::{self, Topics};
use super::files;
use super::hapage::{self, HaPage};
use super::hardware::{DisplayHold, Displays};
use super::i18n::{self, Lang, T};
use super::idle::{self, IdleState};
use super::loghealth::{self, LogHealth};
use super::logparse::LogState;
use super::logtail::LogTailer;
use super::managed;
use super::meeting;
use super::mqtt::{self, MqttClient, MqttEvent, MqttParams, MqttRx, MqttTx};
use super::netgate;
use super::panicguard;
use super::popup::{self, PopupImage, PopupRequest, PopupView};
use super::presence::Presence;
use super::ratelimit::{Coalescer, LogThrottle, TokenBucket};
use super::richtoast::{self, Outcome, Pending, RichToast, Tracker};
use super::screenshare::{self, Gate, Held, SharingState};
use super::settings::{ManagedEdits, Settings, from_hex};
use super::signals::{Derived, Deriver, RawInputs, Tri};
use super::stats::{CHECKPOINT_EVERY, Stats, Summary, Timing, hour_of};
use super::tls;
use super::toast::{self, ToastContent};
use super::toastimage;
use super::updaterequest::{Handover, Refusal, RemoteAnswer, RemoteResult};

/// Hands Home Assistant's update request (its id) to the updater (#94), or says at once
/// why it cannot ([`Handover`]).
pub type UpdateRequester = Box<dyn Fn(String) -> Handover + Send>;

/// Main loop period.
pub const TICK: Duration = Duration::from_secs(1);
/// Fast sampling period (process list, registry, audio sessions).
pub const SAMPLE_EVERY: Duration = Duration::from_secs(2);
/// Safety-net full re-evaluation (SPEC: 15 s).
pub const FULL_EVERY: Duration = Duration::from_secs(15);
/// Home-network re-check (SPEC: 30 s).
pub const NETWORK_EVERY: Duration = Duration::from_secs(30);
/// After a failed publish of the hourly statistics, the next try on the tick waits this long
/// (#59), so a broken connection does not build and queue up to 32 KiB every second.
pub const HOURLY_RETRY: Duration = Duration::from_secs(60);
/// Window of the throttled "hourly statistics not sent" warning (#59).
const HOURLY_LOG_WINDOW: Duration = Duration::from_secs(600);
/// A gap larger than this between ticks (monotonic or wall clock) means the PC slept.
pub const RESUME_GAP: Duration = Duration::from_secs(30);
/// How long to wait for a clean MQTT disconnect.
pub const DISCONNECT_WAIT: Duration = Duration::from_millis(1500);
/// How long the GUI waits for the engine to acknowledge a shutdown.
pub const SHUTDOWN_GUI_WAIT: Duration = Duration::from_secs(3);
/// Remove app data: how long to wait for the broker to acknowledge the retained clears
/// (#56). 70 publishes for 23 entities (every config, state and attributes topic, plus the
/// hourly statistics, info and availability); the disconnect after them gets the rest of
/// [`FORGET_TOTAL_WAIT`], which stays under [`SHUTDOWN_GUI_WAIT`].
pub const FORGET_ACK_WAIT: Duration = Duration::from_millis(2000);
/// Remove app data: the whole engine-side wait, clears and disconnect together.
pub const FORGET_TOTAL_WAIT: Duration = Duration::from_millis(2700);
/// `teams_log_last_valid` is published when it moved at least this far, so a busy log does
/// not send a new timestamp every minute (#7). A health change publishes it at once.
pub const LOG_LAST_VALID_STEP: Duration = Duration::from_secs(5 * 60);
/// After a sleep during a meeting, a meeting that ends within this time ended when the PC
/// went to sleep, not when it woke up (#8 review L1).
const GAP_END_GRACE: Duration = Duration::from_secs(120);
/// Consecutive read errors on the Teams log file before the log counts as not found. A
/// failed or empty folder listing counts at once; a single read error (a file being rotated
/// or locked) keeps the previous state.
const LOG_READ_ERRORS_FOR_NOT_FOUND: u32 = 3;
/// How often the acknowledgement count is checked while waiting.
const ACK_POLL: Duration = Duration::from_millis(20);
/// Retry period when a connection cannot even be set up (bad CA file etc.).
const SETUP_RETRY: Duration = Duration::from_secs(60);
/// After the network changed, a connection that is not up is restarted at once (so a long
/// back-off, e.g. 5 minutes after repeated quick drops, does not delay it), but at most this
/// often, so a flapping network cannot cause a reconnect storm (#20).
pub const NETWORK_RESTART_MIN: Duration = Duration::from_secs(30);

/// Features that can be degraded on a locked-down machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    TeamsLogs,
    ProcessList,
    AudioSessions,
    SystemMic,
    PrivacyRegistry,
    UiAutomation,
    Toasts,
    NetworkInfo,
    SessionEvents,
    Autostart,
    Shortcut,
}

impl Feature {
    /// All features (for tests).
    pub const ALL: [Feature; 11] = [
        Feature::TeamsLogs,
        Feature::ProcessList,
        Feature::AudioSessions,
        Feature::SystemMic,
        Feature::PrivacyRegistry,
        Feature::UiAutomation,
        Feature::Toasts,
        Feature::NetworkInfo,
        Feature::SessionEvents,
        Feature::Autostart,
        Feature::Shortcut,
    ];

    /// English name for the log and the diagnostics; the window uses a translated name.
    pub fn name(self) -> &'static str {
        match self {
            Feature::TeamsLogs => "Teams log files",
            Feature::ProcessList => "process list",
            Feature::AudioSessions => "audio sessions",
            Feature::SystemMic => "system microphone",
            Feature::PrivacyRegistry => "microphone/camera usage",
            Feature::UiAutomation => "Teams window (UI Automation)",
            Feature::Toasts => "notifications (toasts)",
            Feature::NetworkInfo => "network information",
            Feature::SessionEvents => "lock/sleep notifications",
            Feature::Autostart => "start with Windows",
            Feature::Shortcut => "Start-menu shortcut",
        }
    }
}

/// Why a feature is degraded. The strings hold the raw detail (an HRESULT such as
/// `0x80070490`) for the log and the diagnostics; the window shows a translated reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LimitReason {
    AccessDenied,
    /// The device or item does not exist (e.g. no microphone in a VM).
    NotFound(String),
    Unavailable(String),
}

/// HRESULTs (as `PlatformError::Other` formats them) that mean "does not exist":
/// `ERROR_FILE_NOT_FOUND`, `ERROR_PATH_NOT_FOUND` and `ERROR_NOT_FOUND` (`E_NOTFOUND`, returned
/// by Core Audio when there is no default device).
const NOT_FOUND_CODES: [&str; 3] = ["0x80070002", "0x80070003", "0x80070490"];

/// A platform error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    AccessDenied,
    Other(String),
}

impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlatformError::AccessDenied => write!(f, "access denied"),
            PlatformError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl PlatformError {
    pub fn reason(&self) -> LimitReason {
        match self {
            PlatformError::AccessDenied => LimitReason::AccessDenied,
            PlatformError::Other(s) if NOT_FOUND_CODES.contains(&s.as_str()) => {
                LimitReason::NotFound(s.clone())
            }
            PlatformError::Other(s) => LimitReason::Unavailable(s.clone()),
        }
    }
}

/// OS access needed by the engine.
pub trait Platform {
    /// Reads all raw inputs. `full` = also the slower probes (UI Automation, device
    /// re-registration).
    fn sample(&mut self, full: bool) -> RawInputs;
    /// Sets the Windows mute of the default communications capture device.
    fn set_system_mic_muted(&mut self, muted: bool) -> Result<(), PlatformError>;
    /// MAC addresses of the current default-route gateways.
    fn gateway_macs(&mut self) -> Result<Vec<String>, PlatformError>;
    /// Shows a toast.
    fn show_toast(&mut self, content: &ToastContent) -> Result<(), PlatformError>;
    /// Shows a rich toast (#59) from its finished XML. It expires after `timeout`. Its
    /// outcome comes back as [`PlatformEvent::RichToast`] with the same `serial`. Fails when
    /// notifications are off for the app.
    fn show_rich_toast(
        &mut self,
        serial: u64,
        xml: &str,
        timeout: Duration,
    ) -> Result<(), PlatformError>;
    /// Removes rich toast `serial` from the screen and the notification centre.
    fn hide_rich_toast(&mut self, serial: u64);
    /// Removes the plain toasts from the screen and the notification centre, before a
    /// confirmation question (pre-release review N1).
    fn hide_plain_toasts(&mut self);
    /// Decrypts the DPAPI-protected password.
    fn unprotect(&self, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, PlatformError>;
    /// Features that currently do not work, with the reason.
    fn limitations(&self) -> Vec<(Feature, LimitReason)>;
    /// The name of the default communications playback device as read by the last
    /// [`Self::sample`], already cleaned ([`audiooutput::sanitize_name`]); `None` when
    /// there is none or it cannot be read (#4).
    fn audio_output_name(&self) -> Option<String> {
        None
    }
    /// Whole minutes since the last keyboard or mouse input in this Windows session
    /// (`GetLastInputInfo`, #5); `None` when it cannot be read. Read on every tick while
    /// the sensor is on, so it must be cheap and never block.
    fn idle_minutes(&mut self) -> Option<u32> {
        None
    }
    /// Turns the screen-sharing detection (#3) on or off. Off: the Teams window is not
    /// searched for the stop-sharing button and [`RawInputs::teams_ui_sharing`] stays
    /// `None`.
    fn set_share_detection(&mut self, _on: bool) {}
    /// Asks for a fresh look at the Teams window now (#3), for a toast that arrives during
    /// a call or while one is on screen. Never waits: the answer comes with a later
    /// [`Self::sample`]. Returns whether a look is on its way; `false` when there is no
    /// call, the detection is off or UI Automation does not work.
    fn request_share_check(&mut self) -> bool {
        false
    }
    /// How many looks at the Teams window for screen sharing have finished so far (#3
    /// review N1, K5a). It goes up with the [`Self::sample`] that brings a new answer, so
    /// the engine can tell a fresh look from the same answer read again.
    fn share_looks(&self) -> u64 {
        0
    }
    /// Whether the engine sees a call (#3 review K1): `in_meeting` as derived, which also
    /// knows a call from the Teams log. The platform then looks for screen sharing even
    /// when Teams has no open microphone (joined without audio).
    fn set_meeting_hint(&mut self, _in_meeting: bool) {}
    /// Shows camera popup `serial` (#101) in place of any popup on the screen. The window
    /// never takes the focus. A click comes back as [`PlatformEvent::Popup`] with the same
    /// `serial`; the engine closes it at its timeout with [`Self::hide_popup`].
    fn show_popup(&mut self, _serial: u64, _view: PopupView) -> Result<(), PlatformError> {
        Err(PlatformError::Other(
            "no popup window on this platform".into(),
        ))
    }
    /// Puts a newer picture in popup `serial` if it is still on the screen (`popup_refresh`).
    /// Everything else about it stays.
    fn update_popup(&mut self, _serial: u64, _image: PopupImage) {}

    /// Shows on button `button` of popup `serial` what came of its click
    /// (`popup_keep_open`), if the popup is still on the screen.
    fn set_popup_button(&mut self, _serial: u64, _button: u8, _status: popup::ButtonStatus) {}

    /// Closes popup `serial` if it is still on the screen, and lets go of its picture.
    fn hide_popup(&mut self, _serial: u64) {}
    /// Opens a page of the user's own Home Assistant in the default browser, or with `in_app`
    /// in Home Assistant installed as an app in Edge when there is one. Called only for a
    /// click in a camera popup (SPEC 7.4); must not wait for the browser.
    fn open_page(&mut self, _page: &HaPage, _in_app: bool) {}
    /// Whether Windows wants quiet now (#101): Do not disturb through a Focus session, a
    /// full-screen app, presentation mode or the screen saver. `None` when it cannot say.
    /// Read when a popup arrives and on every tick while one is on the screen, so it must
    /// be cheap and never block.
    fn popup_quiet(&mut self) -> Option<bool> {
        None
    }
}

/// Events delivered by OS notification threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformEvent {
    SessionLocked(bool),
    Suspend,
    Resume,
    NetworkChanged,
    SystemMicChanged,
    /// The default communications playback device, or its kind or name, changed (#4).
    AudioOutputChanged,
    /// What happened to a rich toast (#59).
    RichToast {
        serial: u64,
        outcome: Outcome,
        /// When Windows reported it, for the same reason as in [`Self::Popup`].
        at: Instant,
    },
    /// What happened to a camera popup (#101).
    Popup {
        serial: u64,
        outcome: popup::Outcome,
        /// When it happened in the window. The engine can get to it later (a slow tick, the
        /// PC slept), and a click that waited must not look fresh.
        at: Instant,
    },
}

/// Commands from the GUI/tray.
#[derive(Debug)]
pub enum EngineCmd {
    /// New settings from the window. `edits` are the managed settings the user changed in
    /// the window; the engine applies only those on top of its own managed settings, and is
    /// the only one that hands out revisions (#72 review).
    ApplySettings {
        settings: Box<Settings>,
        edits: ManagedEdits,
    },
    SetMqttEnabled(bool),
    /// The updater's answer to Home Assistant's update request (#94), for `update/result`.
    UpdateAnswer(RemoteAnswer),
    ResetStats,
    RefreshNetwork,
    /// Publish offline, disconnect, save, then acknowledge. `save` = false when the app data
    /// is about to be removed.
    Shutdown {
        save: bool,
        /// Remove app data: also clear our retained info topic and discovery configs, so
        /// Home Assistant drops the device and a reinstall starts clean (review M2).
        forget: bool,
        done: std::sync::mpsc::Sender<ShutdownReport>,
    },
    /// Test builds only: a `popup/show` message, as if Home Assistant sent it.
    #[cfg(feature = "graphics-loss-test")]
    TestPopup(String),
}

/// What a shutdown managed to send to the broker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Retained publishes that had to go out (clears, or `offline`).
    pub planned: usize,
    /// How many of them were not queued or not acknowledged in time. Only a connection
    /// that was set up counts: with MQTT off there is nothing to clear.
    pub unsent: usize,
}

impl ShutdownReport {
    /// Everything that had to go out was acknowledged.
    pub fn complete(&self) -> bool {
        self.unsent == 0
    }
}

/// MQTT status shown in the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MqttStatus {
    #[default]
    Disabled,
    NotConfigured,
    InvalidSettings,
    Away,
    Connecting,
    Connected,
    Disconnected(String),
}

/// Home-network state shown in the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeState {
    /// No home list configured: always connect.
    #[default]
    AnyNetwork,
    Home,
    Away,
    /// Gateway could not be determined.
    Unknown,
}

/// Warnings about the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    SelfSigned,
    PlaintextPublic,
    /// No TLS while a username or password is set: credentials travel readable.
    PlaintextCredentials,
    /// No TLS and no home-network list: the app also connects (in plain text) on foreign
    /// networks such as hotel or office wifi.
    PlaintextAnyNetwork,
    TlsSetup(tls::TlsError),
    /// The broker keeps dropping us right after connecting.
    RapidDisconnects,
    /// The broker presented a different self-signed certificate than the trusted one; the
    /// connection is refused until the user trusts it (#15). Holds the new fingerprint as
    /// 64 lowercase hex digits.
    CertChanged(String),
    /// The broker presented a self-signed certificate while the stored fingerprint of the
    /// trusted one cannot be read, so it cannot be compared; refused until the user trusts
    /// it. Holds the fingerprint like [`Self::CertChanged`].
    CertPinDamaged(String),
    /// Another PC publishes with the same device id: both overwrite each other's state, and
    /// one PC's Last Will marks the other offline (#19).
    DuplicateDeviceId,
}

impl Warning {
    /// The fingerprint of a refused certificate that the user can trust in the window.
    pub fn refused_certificate(&self) -> Option<&str> {
        match self {
            Warning::CertChanged(fp) | Warning::CertPinDamaged(fp) => Some(fp),
            _ => None,
        }
    }
}

/// A certificate fingerprint the engine learned on first use, for the GUI to store (#15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LearnedPin {
    pub broker_host: String,
    pub broker_port: u16,
    pub transport: super::settings::Transport,
    /// 64 lowercase hex digits.
    pub fingerprint: String,
}

impl LearnedPin {
    /// The pin in `s`, with the broker it belongs to.
    fn of(s: &Settings) -> Self {
        Self {
            broker_host: s.broker_host.clone(),
            broker_port: s.broker_port,
            transport: s.transport,
            fingerprint: s.cert_pin.clone(),
        }
    }

    /// Puts the pin in the window's settings and its draft, if it still belongs to the
    /// configured broker and nothing is pinned yet (also not a damaged pin). Returns whether
    /// it did, so the settings must be written.
    pub fn store_in(&self, settings: &mut Settings, draft: &mut Settings) -> bool {
        if !settings.allow_self_signed
            || !settings.cert_pin.is_empty()
            || self.broker_host != settings.broker_host
            || self.broker_port != settings.broker_port
            || self.transport != settings.transport
        {
            return false;
        }
        settings.cert_pin.clone_from(&self.fingerprint);
        if draft.cert_pin.is_empty() {
            draft.cert_pin.clone_from(&self.fingerprint);
        }
        true
    }
}

/// Managed settings changed by the engine (#59 part 3), for the GUI to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedChange {
    pub revision: u64,
    pub ha_discovery: bool,
    pub remote_settings: bool,
    /// A change Home Assistant asked for (and the user allowed); otherwise one made on this
    /// PC, in the window or with "Don't ask again". Only for the log (#72 re-review).
    pub by_home_assistant: bool,
}

impl ManagedChange {
    fn of(s: &Settings, by_home_assistant: bool) -> Self {
        Self {
            revision: s.settings_revision,
            ha_discovery: s.ha_discovery,
            remote_settings: s.remote_settings,
            by_home_assistant,
        }
    }
}

/// A change from Home Assistant waiting for the user's "Allow" on the PC (#72 review).
#[derive(Clone, Copy, Debug)]
struct Confirmation {
    /// The rich toast asking for it.
    serial: u64,
    change: managed::Change,
    /// The revision the request was made at; still required when the user allows it.
    revision: u64,
    deadline: Instant,
}

/// How long the confirmation toast waits for "Allow": as long as the banner stays on screen
/// (`duration="long"`, about 25 s). A click from the notification centre may not reach the
/// app (no COM activator), so a longer wait would turn such a late click into a time-out
/// that counts as a refusal (#72 re-review).
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(25);

/// After a declined or unanswered question, requests are declined without asking for this
/// long: no stream of questions until the user gives in (#72 re-review).
const CONFIRM_COOLDOWN: Duration = Duration::from_secs(600);

/// After this many declined or unanswered questions the app asks nothing more until it
/// restarts, or until the user turns remote changes off and on again in the window.
const MAX_CONFIRM_REFUSALS: u32 = 3;

/// For this long after a confirmation question ends, rich toasts from Home Assistant are
/// still not shown (`suppressed`), so a toast cannot take the place of the question on screen
/// just when the user goes to click it (pre-release review L1).
const CONFIRM_QUIET: Duration = Duration::from_secs(2);

/// How a confirmation question ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfirmAnswer {
    Allow,
    Decline,
    /// "Don't ask again": declined, and remote changes are turned off.
    DontAsk,
    /// Nobody answered in time.
    Timeout,
    /// The app stops, the user clicked the toast itself instead of a button, or Windows
    /// could not show it: declined, but not counted as a refusal (#72 re-review).
    Closed,
}

impl ConfirmAnswer {
    /// Button 0 allows, button 2 is "Don't ask again", button 1 and the X decline. A click on
    /// the toast itself is no answer: Windows removes the toast, so the question ends
    /// without counting.
    ///
    /// `Failed` means Windows could not show the toast (notifications turned off, Focus
    /// assist, a full notification queue). The user never saw the question, so it is not
    /// their refusal: declined without counting, like a question that cannot be shown at all
    /// (pre-release review). Counting it would start the cool-down and, after three, stop all
    /// questions until a restart for something the user did not do.
    fn of(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Activated(Some(0)) => Self::Allow,
            Outcome::Activated(Some(2)) => Self::DontAsk,
            Outcome::Activated(None) | Outcome::Failed => Self::Closed,
            Outcome::Activated(Some(_)) | Outcome::Dismissed => Self::Decline,
        }
    }
}

/// State the GUI and tray read.
#[derive(Clone, Debug, Default)]
pub struct UiState {
    pub derived: Derived,
    pub mqtt: MqttStatus,
    pub home: HomeState,
    pub gateways: Vec<String>,
    pub summary: Summary,
    pub warnings: Vec<Warning>,
    pub limitations: Vec<(Feature, LimitReason)>,
    pub device_id: String,
    pub teams_log_dir_found: bool,
    /// Set when a self-signed certificate was trusted on first use; the GUI saves it.
    pub learned_pin: Option<LearnedPin>,
    /// Set when Home Assistant changed managed settings; the GUI saves them (#59 part 3).
    pub managed_change: Option<ManagedChange>,
    /// The plaintext broker host whose addresses are all private (#32).
    pub private_broker: Option<String>,
    /// Minutes since the last keyboard or mouse input, or off (#5).
    pub idle: IdleState,
    /// Screen sharing as published, or off (#3).
    pub sharing: SharingState,
    /// The sound device name as published in `audio_output/attributes` (#4): `None` while
    /// `audio_device_name` is off or the name is not known.
    pub audio_name: Option<String>,
    /// The engine sends the sound device name: `audio_device_name` is on in the settings it
    /// runs with. The window tells "off" apart from "not known" with it.
    pub audio_name_sent: bool,
}

type Notifier = Box<dyn Fn() + Send + Sync>;

/// Shared between the engine thread and the GUI thread.
#[derive(Default)]
pub struct Shared {
    pub ui: Mutex<UiState>,
    notifiers: Mutex<Vec<Notifier>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

impl Shared {
    /// Registers a callback that runs whenever the UI state changed (e.g. request a repaint).
    pub fn add_notifier(&self, f: Notifier) {
        if let Ok(mut n) = self.notifiers.lock() {
            n.push(f);
        }
    }

    pub fn snapshot(&self) -> UiState {
        self.ui.lock().map(|u| u.clone()).unwrap_or_default()
    }

    /// The window forgot the certificate (another broker, self-signed off): a learned pin
    /// that is still waiting must not come back.
    pub fn forget_learned_pin(&self) {
        self.update(|u| u.learned_pin = None);
    }

    fn update(&self, f: impl FnOnce(&mut UiState)) {
        if let Ok(mut u) = self.ui.lock() {
            f(&mut u);
        }
        if let Ok(n) = self.notifiers.lock() {
            for cb in n.iter() {
                cb();
            }
        }
    }
}

/// Static configuration of the engine.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub data_dir: PathBuf,
    pub machine_name: String,
    pub teams_log_dir: Option<PathBuf>,
    /// The Windows UI language is Dutch (for the confirmation toast, #72).
    pub windows_dutch: bool,
}

/// A toast held back while the screen is shared (#3).
#[derive(Debug)]
enum HeldToast {
    /// A plain toast (no answer).
    Plain(ToastContent),
    /// A rich toast that has not been prepared yet (its image still unchecked).
    Rich(RichToast),
    /// A rich toast whose image was checked and written while sharing began.
    Prepared {
        serial: u64,
        toast: RichToast,
        image: Option<PathBuf>,
    },
}

impl HeldToast {
    /// The request id of a rich toast.
    fn rich_id(&self) -> Option<&str> {
        match self {
            HeldToast::Plain(_) => None,
            HeldToast::Rich(t) | HeldToast::Prepared { toast: t, .. } => Some(&t.id),
        }
    }
}

/// Docking switches displays off and on one by one, and the power can come and go over
/// USB-C: wait until they settled (#6).
const DOCK_DEBOUNCE: Duration = Duration::from_secs(5);

/// Debounced published values.
struct Published {
    teams_running: Debounced<Tri>,
    presence: Debounced<Presence>,
    in_meeting: Debounced<Tri>,
    teams_mic_muted: Debounced<Tri>,
    video_on: Debounced<Tri>,
    mic_in_use: Debounced<Tri>,
    camera_in_use: Debounced<Tri>,
    system_mic_muted: Debounced<Tri>,
    session_locked: Debounced<Tri>,
    audio_output: Debounced<AudioOutput>,
    /// The count and `docked` as one value, so they change together (#6).
    displays: Debounced<Displays>,
    on_ac_power: Debounced<Tri>,
    screen_sharing: Debounced<Tri>,
}

impl Published {
    fn new() -> Self {
        let d = || Debounced::new(Tri::Unknown, DEBOUNCE);
        Self {
            teams_running: d(),
            presence: Debounced::new(Presence::Unknown, DEBOUNCE),
            in_meeting: d(),
            teams_mic_muted: d(),
            video_on: d(),
            mic_in_use: d(),
            camera_in_use: d(),
            // User-visible feedback for the switch: no extra delay.
            system_mic_muted: Debounced::new(Tri::Unknown, Duration::ZERO),
            // Lock state comes from OS events, which do not flap.
            session_locked: Debounced::new(Tri::Unknown, Duration::ZERO),
            audio_output: Debounced::new(AudioOutput::Unknown, DEBOUNCE),
            displays: Debounced::new(Displays::default(), DOCK_DEBOUNCE),
            on_ac_power: Debounced::new(Tri::Unknown, DOCK_DEBOUNCE),
            // Debounced like the other signals for Home Assistant; toasts do not wait for
            // it: they follow the latched reading at once ([`screenshare::Latch`]).
            screen_sharing: d(),
        }
    }

    /// Feeds raw derived values; returns the keys whose published value changed.
    fn update(&mut self, d: &Derived, now: Instant) -> Vec<&'static str> {
        let mut changed = Vec::new();
        let mut upd = |deb: &mut Debounced<Tri>, v: Tri, key: &'static str| {
            if deb.update(v, now) {
                changed.push(key);
            }
        };
        upd(&mut self.teams_running, d.teams_running, "teams_running");
        upd(&mut self.in_meeting, d.in_meeting, "in_meeting");
        upd(
            &mut self.teams_mic_muted,
            d.teams_mic_muted,
            "teams_mic_muted",
        );
        upd(&mut self.video_on, d.video_on, "video_on");
        upd(&mut self.mic_in_use, d.mic_in_use, "mic_in_use");
        upd(&mut self.camera_in_use, d.camera_in_use, "camera_in_use");
        upd(
            &mut self.system_mic_muted,
            d.system_mic_muted,
            "system_mic_muted",
        );
        upd(&mut self.session_locked, d.session_locked, "session_locked");
        upd(&mut self.screen_sharing, d.screen_sharing, "screen_sharing");
        upd(&mut self.on_ac_power, d.on_ac_power, "on_ac_power");
        if self.presence.update(d.presence, now) {
            changed.push("presence");
        }
        if self.audio_output.update(d.audio_output, now) {
            changed.push("audio_output");
        }
        let before = *self.displays.get();
        if self.displays.update(d.displays, now) {
            let after = self.displays.get();
            if after.count != before.count {
                changed.push("display_count");
            }
            if after.docked != before.docked {
                changed.push("docked");
            }
        }
        changed
    }

    fn snapshot(&self) -> Derived {
        Derived {
            teams_running: *self.teams_running.get(),
            presence: *self.presence.get(),
            in_meeting: *self.in_meeting.get(),
            teams_mic_muted: *self.teams_mic_muted.get(),
            video_on: *self.video_on.get(),
            mic_in_use: *self.mic_in_use.get(),
            camera_in_use: *self.camera_in_use.get(),
            system_mic_muted: *self.system_mic_muted.get(),
            session_locked: *self.session_locked.get(),
            audio_output: *self.audio_output.get(),
            displays: *self.displays.get(),
            on_ac_power: *self.on_ac_power.get(),
            screen_sharing: *self.screen_sharing.get(),
        }
    }
}

/// Payload of one signal key.
fn signal_payload(d: &Derived, key: &str) -> Option<Cow<'static, str>> {
    Some(Cow::Borrowed(match key {
        "display_count" => return Some(Cow::Owned(d.displays.count_payload())),
        "teams_running" => d.teams_running.payload(),
        "in_meeting" => d.in_meeting.payload(),
        "teams_mic_muted" => d.teams_mic_muted.payload(),
        "video_on" => d.video_on.payload(),
        "mic_in_use" => d.mic_in_use.payload(),
        "camera_in_use" => d.camera_in_use.payload(),
        "system_mic_muted" => d.system_mic_muted.payload(),
        "session_locked" => d.session_locked.payload(),
        "presence" => d.presence.as_str(),
        "audio_output" => d.audio_output.as_str(),
        "screen_sharing" => d.screen_sharing.payload(),
        "docked" => d.displays.docked.payload(),
        "on_ac_power" => d.on_ac_power.payload(),
        _ => return None,
    }))
}

const SIGNAL_KEYS: [&str; 14] = [
    "teams_running",
    "presence",
    "in_meeting",
    "teams_mic_muted",
    "video_on",
    "mic_in_use",
    "camera_in_use",
    "system_mic_muted",
    "session_locked",
    "audio_output",
    "screen_sharing",
    "display_count",
    "docked",
    "on_ac_power",
];

/// Statistics as (key, payload).
pub fn stats_payloads(s: &Summary) -> Vec<(&'static str, String)> {
    vec![
        ("meeting_minutes_today", s.minutes_today.to_string()),
        ("meetings_today", s.meetings_today.to_string()),
        ("meeting_minutes_yesterday", s.minutes_yesterday.to_string()),
        ("meeting_minutes_week", s.minutes_week.to_string()),
        ("meetings_week", s.meetings_week.to_string()),
        ("meeting_minutes_last_week", s.minutes_last_week.to_string()),
        ("meetings_last_week", s.meetings_last_week.to_string()),
        ("meeting_minutes_total", s.minutes_total.to_string()),
        ("meetings_total", s.meetings_total.to_string()),
    ]
}

/// The meeting timing sensors as (key, payload); `None` makes Home Assistant show unknown.
pub fn timing_payloads(t: &Timing) -> [(&'static str, String); 2] {
    [
        (
            "current_meeting_minutes",
            t.current_meeting_minutes.to_string(),
        ),
        (
            "minutes_since_last_meeting",
            t.minutes_since_last_meeting
                .map_or_else(|| "None".to_owned(), |m| m.to_string()),
        ),
    ]
}

/// When a meeting that ends now really ended: at its last sighting before a sleep, if it
/// ends within [`GAP_END_GRACE`] after waking up; otherwise now (#8 review L1).
fn meeting_end_time(
    gap_end: Option<(jiff::Timestamp, Instant)>,
    now: Instant,
    wall_now: jiff::Timestamp,
) -> jiff::Timestamp {
    match gap_end {
        Some((seen, woke)) if now.saturating_duration_since(woke) < GAP_END_GRACE => seen,
        _ => wall_now,
    }
}

/// A timestamp rounded down to the whole minute.
fn floor_to_minute(t: jiff::Timestamp) -> jiff::Timestamp {
    let s = t.as_second();
    jiff::Timestamp::from_second(s - s.rem_euclid(60)).unwrap_or(t)
}

/// The `history` attribute payload.
pub fn history_payload(s: &Summary) -> String {
    serde_json::json!({ "history": s.history }).to_string()
}

struct Connection {
    client: MqttClient,
    task: JoinHandle<()>,
    generation: u64,
    connected: bool,
    connected_since: Option<Instant>,
    topics: Topics,
    /// Certificate pin used by this connection's verifier ("allow self-signed" only).
    pin: Option<Arc<tls::CertPin>>,
}

/// A rich-toast image checked on the image thread: the toast's serial and the fresh PNG.
type Prepared = (u64, Result<Vec<u8>, toastimage::ImageError>);

/// A rich-toast image waiting for the image thread: the toast's serial and the raw bytes.
type ImageJob = (u64, Vec<u8>);

/// The image thread: its queue, and the flags it shares with the engine.
struct ImageThread {
    jobs: std::sync::mpsc::Sender<ImageJob>,
    /// Which thread this is: the pictures it took carry the same number (pre-release
    /// review N5).
    generation: u64,
    /// Set when the engine gives the thread up: it takes no further job from its queue
    /// (pre-release review L2).
    cancelled: Arc<AtomicBool>,
    /// Cleared by the thread itself when it ends.
    alive: Arc<AtomicBool>,
}

/// Clears the image thread's `alive` flag when the thread ends, also by a panic.
struct AliveGuard(Arc<AtomicBool>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Why a picture could not be handed to the image thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueError {
    /// A given-up image thread still runs: no second one next to it (`suppressed`).
    Busy,
    /// No image thread could be started (`invalid`, as before).
    NoThread,
}

/// The function that checks and re-encodes a received image ([`toastimage::sanitize`]; the
/// tests put a stand-in here).
type ImageDecode = fn(&[u8]) -> Result<Vec<u8>, toastimage::ImageError>;

/// How long a rich toast may wait for its image check before it is given up as `suppressed`
/// (#71 re-review): a hanging image thread must not hold the waiting slots.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(30);

/// A rich toast whose image is being checked.
struct Preparing {
    toast: RichToast,
    deadline: Instant,
    /// The image thread that has its image (pre-release review N5).
    generation: u64,
    /// It was held while the screen was shared (#3): a refusal is answered directly, not
    /// through the answer rate limit.
    released: bool,
}

/// Runs `decode` and turns a panic into [`toastimage::ImageError::Decode`], so a decoder bug
/// costs one toast (`invalid`) and never the image thread or the app (#71 re-review). The
/// app's panic hook would end the app before a plain `catch_unwind` sees the panic;
/// [`panicguard::refuse_panics`] lets it through.
fn decode_guarded(decode: ImageDecode, bytes: &[u8]) -> Result<Vec<u8>, toastimage::ImageError> {
    panicguard::refuse_panics(|| decode(bytes)).unwrap_or_else(|| {
        tracing::warn!("the toast image check panicked; the image is refused");
        Err(toastimage::ImageError::Decode)
    })
}

/// [`decode_guarded`] for a camera popup picture (#101).
fn decode_popup_guarded(
    decode: PopupDecode,
    bytes: &[u8],
) -> Result<PopupImage, toastimage::ImageError> {
    panicguard::refuse_panics(|| decode(bytes)).unwrap_or_else(|| {
        tracing::warn!("the popup picture check panicked; the picture is refused");
        Err(toastimage::ImageError::Decode)
    })
}

/// A popup picture checked on the popup image thread (#101): the popup's serial and the
/// picture, ready to draw.
struct PopupDecoded {
    serial: u64,
    /// A newer picture for the popup on the screen (`popup_refresh`), not its first.
    update: bool,
    image: Result<PopupImage, toastimage::ImageError>,
}

/// A picture for the popup image thread.
struct PopupJob {
    serial: u64,
    update: bool,
    bytes: Vec<u8>,
}

/// The function that checks and decodes a popup picture ([`popup::prepare`]; the tests put
/// a stand-in here).
type PopupDecode = fn(&[u8]) -> Result<PopupImage, toastimage::ImageError>;

/// How long a popup may wait for its picture check before it is answered `suppressed`
/// (#101). A 4K JPEG takes well under a second; the companion waits the popup's timeout
/// plus 20 s.
const POPUP_DECODE_TIMEOUT: Duration = Duration::from_secs(10);

/// The popup image thread (#101): one picture at a time. A picture whose popup was
/// replaced before its turn is skipped (`latest`).
struct PopupWorker {
    jobs: std::sync::mpsc::Sender<PopupJob>,
    /// A `popup/update` picture waits or is being checked: the next one is skipped, so they
    /// never pile up. Cleared by the thread when it is done with the picture.
    updating: Arc<AtomicBool>,
    /// The serial of the popup whose picture is wanted; 0 for none.
    latest: Arc<std::sync::atomic::AtomicU64>,
    /// Cleared by the thread itself when it ends.
    alive: Arc<AtomicBool>,
}

/// Where the current popup is (#101).
#[derive(Debug)]
enum PopupStage {
    /// Its picture is being checked.
    Decoding { deadline: Instant },
    /// During a call it waits up to [`screenshare::CHECK_WAIT`] for a fresh look at the
    /// Teams window (#3), so a share that just began is not missed.
    Checking {
        view: PopupView,
        until: Instant,
        look: u64,
    },
    /// On the screen until `deadline`.
    Shown { deadline: Instant },
}

/// A clicked button that left the popup open (`popup_keep_open`).
#[derive(Debug)]
struct KeptButton {
    button: u8,
    /// From then on it says that Home Assistant did not answer; `None` once it said so, or
    /// once there was feedback.
    wait_until: Option<Instant>,
    /// Home Assistant's feedback came: only the first one counts.
    answered: bool,
}

/// The one popup (#101). Whoever takes it out of [`Engine::popup`] answers it: so every
/// request gets exactly one answer.
struct CurrentPopup {
    serial: u64,
    id: String,
    title: Option<String>,
    width: u32,
    timeout: Duration,
    /// The Home Assistant page a click on the picture opens (`popup_actions`).
    path: Option<String>,
    buttons: Vec<popup::PopupButton>,
    keep_open_time: Duration,
    /// When the request came in. On Windows this clock also runs while the PC sleeps.
    received: Instant,
    /// The buttons that were clicked while the popup stayed.
    kept: Vec<KeptButton>,
    stage: PopupStage,
}

/// Never prints the title or the page (review N5).
impl std::fmt::Debug for CurrentPopup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurrentPopup")
            .field("serial", &self.serial)
            .field("id", &self.id)
            .field("width", &self.width)
            .field("timeout", &self.timeout)
            .field("opens", &self.path.is_some())
            .field("buttons", &self.buttons)
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

/// The engine state.
pub struct Engine<P: Platform> {
    cfg: EngineConfig,
    platform: P,
    shared: Arc<Shared>,
    settings: Settings,
    stats: Stats,
    stats_dirty: bool,
    last_save: Instant,
    log_state: LogState,
    tailer: Option<LogTailer>,
    deriver: Deriver,
    published: Published,
    raw: RawInputs,
    session_locked: Tri,
    /// The displays of before the lock screen, while they cannot be read (#6).
    display_hold: DisplayHold,
    /// The playback device's name from the last sample (#4), and as published: it follows
    /// the same debounce as the kind.
    audio_name_raw: Option<String>,
    audio_name: Debounced<Option<String>>,
    /// What the window shows: whether the name is sent and the published name
    /// (`UiState::audio_name_sent`, `UiState::audio_name`).
    audio_name_shown: (bool, Option<String>),
    /// The last `audio_output/attributes` payload sent, so it is only sent on a change.
    audio_attributes_sent: Option<String>,
    /// A publish of `audio_output/attributes` failed and none went out since: further
    /// failures are logged at debug only (#107 point 2). The publish is tried again on
    /// every evaluation and tick, so a warning each time could fill the log files.
    audio_attributes_failing: bool,
    /// The last `idle_minutes` state payload that went out (#5): a number, `None`, or empty
    /// (cleared, while the sensor is off). Only a change is sent.
    idle_sent: Option<String>,
    /// The idle state as last read, for the Sensors page (#5).
    idle_state: IdleState,
    /// Toasts held back while the screen is shared (#3). A held rich toast keeps its
    /// picture: in memory for one that came in held, as a checked file for one held after
    /// its check. Bounded by [`screenshare::QUEUE_MAX`] (#3 review N4).
    held: Held<HeldToast>,
    /// A toast waits for a fresh look at the Teams window until then (#3).
    share_check_until: Option<Instant>,
    /// [`Platform::share_looks`] when that look was asked for: a higher count means the
    /// fresh look is in (#3 review N1).
    share_check_look: u64,
    /// Holds on to sharing within a call until "not sharing" is confirmed (#3 review K5).
    sharing_latch: screenshare::Latch,
    /// Screen sharing from the latest sample after the latch, before the debounce (#3).
    /// Toasts follow this value.
    sharing_now: Tri,
    /// The state toasts were last judged by, to hide toasts when sharing starts (#3).
    sharing_gate: Tri,
    /// A toast of this app may be on the screen until then (#3).
    toast_on_screen_until: Option<Instant>,
    /// What the Sensors page shows for screen sharing (#3).
    sharing_ui: SharingState,
    last_summary: Option<Summary>,
    conn: Option<Connection>,
    generation: u64,
    mqtt_tx: MqttTx,
    toast_limit: TokenBucket,
    mic_limit: TokenBucket,
    /// Statistics requests from the companion (#59).
    stats_request_limit: TokenBucket,
    /// Managed-settings changes from the companion (#59 part 3).
    settings_limit: TokenBucket,
    /// A change from Home Assistant waiting for the user's answer (#72 review).
    confirm: Option<Confirmation>,
    /// No question before this, after a declined or unanswered one (#72 re-review).
    confirm_cooldown_until: Option<Instant>,
    /// Questions declined or unanswered since the start (#72 re-review).
    confirm_refusals: u32,
    /// No rich toasts before this, after a confirmation question ended (pre-release review
    /// L1).
    confirm_quiet_until: Option<Instant>,
    /// Start of the meeting on the `meeting` topic, fixed once per meeting (#59 part 4).
    meeting_since: Option<jiff::Timestamp>,
    /// The last `meeting` payload sent, so it is only published when it changes.
    meeting_sent: Option<String>,
    /// The `meeting` payload as last decided while in a meeting or not; kept while
    /// `in_meeting` is unknown (pre-release review L3).
    meeting_wanted: Option<String>,
    /// Throttles the warning about failed `meeting` publishes, retried on the tick
    /// (pre-release review L4).
    meeting_log: LogThrottle,
    /// The UTC hour at which the full hourly statistics were last published (#59).
    hourly_published: Option<i64>,
    /// After a failed hourly publish: not again on the tick before this (#59).
    hourly_retry_at: Option<Instant>,
    /// Failed hourly publishes in a row, for the log (#59).
    hourly_failures: u32,
    /// Throttles the warning about failed hourly publishes (#59).
    hourly_log: LogThrottle,
    /// Rich toasts waiting for their outcome (#59).
    rich: Tracker,
    /// Rich toasts whose image is being checked on the image thread, by serial (#59).
    preparing: std::collections::BTreeMap<u64, Preparing>,
    /// Checked images come back here.
    prepared_tx: UnboundedSender<Prepared>,
    /// The one image thread, started at the first picture: images are decoded one at a
    /// time and in order of arrival (#71 review).
    image_thread: Option<ImageThread>,
    /// The `alive` flag of an image thread that was given up because a check took too
    /// long. While it still runs no new thread is started (pre-release review L2).
    image_abandoned: Option<Arc<AtomicBool>>,
    /// Number of the last image thread started.
    image_generation: u64,
    /// What the image thread runs on each image.
    image_decode: ImageDecode,
    prepared_rx: Option<UnboundedReceiver<Prepared>>,
    /// Answers on `toast/result` without a shown toast (#71 review).
    answer_limit: TokenBucket,
    /// Hands Home Assistant's update requests to the updater (#94); `None` when this copy
    /// does not update itself. Only then is `update_install` announced.
    update_requests: Option<UpdateRequester>,
    /// Update requests from the companion (#94).
    update_limit: TokenBucket,
    /// `rate_limited` answers on `update/result` (#94).
    update_answer_limit: TokenBucket,
    /// The camera popup that is being prepared or on the screen (#101).
    popup: Option<CurrentPopup>,
    /// The popup still on the screen while a newer one is checked (#101 review N1): it is
    /// answered `replaced` only once the newer one is about to be shown, and comes back
    /// as `popup` when the newer one fails. Always `Shown`, and only while `popup` is
    /// `Decoding` or `Checking`.
    popup_prev: Option<CurrentPopup>,
    popup_serial: u64,
    /// Popup requests (#101), like rich toasts.
    popup_limit: TokenBucket,
    popup_update_limit: TokenBucket,
    /// Answers on `popup/result` without a popup (#101), like rich toasts.
    popup_answer_limit: TokenBucket,
    popup_worker: Option<PopupWorker>,
    /// The `alive` flag of a popup image thread given up because a check took too long:
    /// no second thread next to it.
    popup_abandoned: Option<Arc<AtomicBool>>,
    popup_decode: PopupDecode,
    popup_tx: UnboundedSender<PopupDecoded>,
    popup_rx: Option<UnboundedReceiver<PopupDecoded>>,
    /// What the engine published on its own result and summary topics, for the tests.
    #[cfg(test)]
    sent: Mutex<Vec<(String, String)>>,
    republish: Coalescer,
    inbound_log: LogThrottle,
    next_setup_try: Instant,
    home: HomeState,
    last_tick: Instant,
    last_wall: SystemTime,
    last_sample: Instant,
    last_full: Instant,
    last_network: Instant,
    /// Default gateways seen at the last network check.
    gateways: Vec<String>,
    last_network_restart: Option<Instant>,
    /// Broker host name whose addresses were all private at the last lookup (#32).
    private_broker: Option<String>,
    /// Our own info message came back on the current connection. Before that, a different
    /// installation id in the retained info topic is a leftover from before a reinstall of
    /// this PC, not another PC (review M2).
    own_info_seen: bool,
    /// Meeting timing sensors as last published (#8).
    last_timing: Option<Timing>,
    /// A sleep interrupted the running meeting: when it was last seen before, and when the
    /// PC woke up (#8 review L1).
    gap_end: Option<(jiff::Timestamp, Instant)>,
    /// A Teams log file is being followed (#7).
    log_files_found: bool,
    /// Valid log lines read so far, and when that count last grew (#7).
    log_valid_seen: u64,
    log_last_read: Option<Instant>,
    /// Since when Teams runs, as far as we know; reset on resume (#7).
    teams_running_since: Option<Instant>,
    /// The published Teams-running state, to see Teams (re)start (#7).
    teams_running_state: Tri,
    /// Consecutive read errors on the Teams log (#7).
    log_read_errors: u32,
    /// Since when the log format looks unknown (#7).
    format_unknown_since: Option<Instant>,
    /// Log health and last-valid timestamp as last published (#7).
    last_log_health: Option<LogHealth>,
    last_log_valid: Option<jiff::Timestamp>,
    log_valid_published: bool,
}

/// Whether a network change should restart a connection that is not up (#20).
fn restart_after_network_change(
    gateways_changed: bool,
    connected: bool,
    last_restart: Option<Instant>,
    now: Instant,
) -> bool {
    gateways_changed
        && !connected
        && last_restart.is_none_or(|t| now.saturating_duration_since(t) >= NETWORK_RESTART_MIN)
}

impl<P: Platform> Engine<P> {
    /// Creates the engine. `stats` must already be loaded (and recovered).
    pub fn new(
        cfg: EngineConfig,
        platform: P,
        shared: Arc<Shared>,
        settings: Settings,
        stats: Stats,
    ) -> (Self, MqttRx) {
        let (mqtt_tx, mqtt_rx) = mqtt::channel();
        let (prepared_tx, prepared_rx) = tokio::sync::mpsc::unbounded_channel();
        let (popup_tx, popup_rx) = tokio::sync::mpsc::unbounded_channel();
        let now = Instant::now();
        let long_ago = now.checked_sub(Duration::from_secs(3600)).unwrap_or(now);
        let tailer = cfg.teams_log_dir.clone().map(LogTailer::new);
        let e = Self {
            cfg,
            platform,
            shared,
            settings,
            stats,
            stats_dirty: false,
            last_save: now,
            log_state: LogState::default(),
            tailer,
            deriver: Deriver::default(),
            published: Published::new(),
            raw: RawInputs::default(),
            session_locked: Tri::Unknown,
            display_hold: DisplayHold::default(),
            audio_name_raw: None,
            audio_name: Debounced::new(None, DEBOUNCE),
            audio_name_shown: (false, None),
            audio_attributes_sent: None,
            audio_attributes_failing: false,
            idle_sent: None,
            idle_state: IdleState::Off,
            held: Held::default(),
            share_check_until: None,
            share_check_look: 0,
            sharing_latch: screenshare::Latch::default(),
            sharing_now: Tri::Unknown,
            sharing_gate: Tri::Unknown,
            toast_on_screen_until: None,
            sharing_ui: SharingState::Off,
            last_summary: None,
            conn: None,
            generation: 0,
            mqtt_tx,
            toast_limit: TokenBucket::toasts(),
            mic_limit: TokenBucket::mic_commands(),
            stats_request_limit: TokenBucket::stats_requests(),
            settings_limit: TokenBucket::settings_requests(),
            confirm: None,
            confirm_cooldown_until: None,
            confirm_refusals: 0,
            confirm_quiet_until: None,
            meeting_since: None,
            meeting_sent: None,
            meeting_wanted: None,
            meeting_log: LogThrottle::new(HOURLY_LOG_WINDOW),
            hourly_published: None,
            hourly_retry_at: None,
            hourly_failures: 0,
            hourly_log: LogThrottle::new(HOURLY_LOG_WINDOW),
            rich: Tracker::default(),
            preparing: std::collections::BTreeMap::new(),
            prepared_tx,
            prepared_rx: Some(prepared_rx),
            image_thread: None,
            image_abandoned: None,
            image_generation: 0,
            image_decode: toastimage::sanitize,
            answer_limit: TokenBucket::toast_answers(),
            update_requests: None,
            update_limit: TokenBucket::update_requests(),
            update_answer_limit: TokenBucket::update_answers(),
            popup: None,
            popup_prev: None,
            popup_serial: 0,
            popup_limit: TokenBucket::toasts(),
            popup_update_limit: TokenBucket::popup_updates(),
            popup_answer_limit: TokenBucket::toast_answers(),
            popup_worker: None,
            popup_abandoned: None,
            popup_decode: popup::prepare,
            popup_tx,
            popup_rx: Some(popup_rx),
            #[cfg(test)]
            sent: Mutex::new(Vec::new()),
            republish: Coalescer::republish(),
            inbound_log: LogThrottle::inbound(),
            next_setup_try: now,
            home: HomeState::AnyNetwork,
            last_tick: now,
            last_wall: SystemTime::now(),
            last_sample: long_ago,
            last_full: long_ago,
            last_network: long_ago,
            gateways: Vec::new(),
            last_network_restart: None,
            private_broker: None,
            own_info_seen: false,
            last_timing: None,
            gap_end: None,
            log_files_found: false,
            log_valid_seen: 0,
            log_last_read: None,
            teams_running_since: None,
            teams_running_state: Tri::Unknown,
            log_read_errors: 0,
            format_unknown_since: None,
            last_log_health: None,
            last_log_valid: None,
            log_valid_published: false,
        };
        let mut e = e;
        e.platform.set_share_detection(e.settings.screen_sharing);
        (e, mqtt_rx)
    }

    /// Lets Home Assistant ask the updater to look for an update (#94): the engine then
    /// announces `update_install` and passes valid, rate-limited requests to `requests`.
    /// A busy updater is answered `busy` at once, a gone one `not_available`.
    #[must_use]
    pub fn with_update_requests(mut self, requests: UpdateRequester) -> Self {
        self.update_requests = Some(requests);
        self
    }

    fn device_id(&self) -> String {
        self.settings.effective_device_id(&self.cfg.machine_name)
    }

    fn topics(&self) -> Topics {
        Topics::new(&self.device_id(), &self.settings.discovery_prefix)
    }

    fn stats_path(&self) -> PathBuf {
        self.cfg.data_dir.join("stats.json")
    }

    /// Folder for the PNGs of rich toasts (#59). Only files the app wrote itself.
    fn toast_image_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("toast")
    }

    /// Runs until a `Shutdown` command arrives.
    pub async fn run(
        mut self,
        mut cmd_rx: UnboundedReceiver<EngineCmd>,
        mut plat_rx: UnboundedReceiver<PlatformEvent>,
        mut mqtt_rx: MqttRx,
    ) {
        self.startup();
        let (Some(mut prepared_rx), Some(mut popup_rx)) =
            (self.prepared_rx.take(), self.popup_rx.take())
        else {
            return;
        };
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => self.on_tick(&mut mqtt_rx).await,
                cmd = cmd_rx.recv() => match cmd {
                    Some(EngineCmd::Shutdown { save, forget, done }) => {
                        self.end_rich_toasts();
                        let report = self.go_offline(&mut mqtt_rx, forget).await;
                        if save {
                            self.save_stats();
                        }
                        let _ = done.send(report);
                        break;
                    }
                    Some(c) => self.on_cmd(c, &mut mqtt_rx).await,
                    None => {
                        self.end_rich_toasts();
                        self.go_offline(&mut mqtt_rx, false).await;
                        self.save_stats();
                        break;
                    }
                },
                Some(ev) = plat_rx.recv() => self.on_platform(ev, &mut mqtt_rx).await,
                Some((serial, image)) = prepared_rx.recv() => {
                    self.on_image_ready(serial, image, Instant::now());
                }
                Some(d) = popup_rx.recv() => self.on_popup_decoded(d, Instant::now()),
                Some((g, ev)) = mqtt_rx.recv() => self.on_mqtt(g, ev),
            }
        }
    }

    fn startup(&mut self) {
        self.clear_toast_images();
        let found = if let Some(t) = self.tailer.as_mut() {
            match t.initial_scan(&mut self.log_state) {
                Ok(()) => t.has_file(),
                Err(e) => {
                    tracing::warn!(error = %e, "Teams log folder not readable yet");
                    false
                }
            }
        } else {
            false
        };
        tracing::info!(
            presence = ?self.log_state.availability.map(Presence::as_str),
            in_call = self.log_state.in_call(),
            "initial Teams log scan done"
        );
        let device_id = self.device_id();
        self.log_files_found = found;
        self.shared.update(|u| {
            u.teams_log_dir_found = found;
            u.device_id = device_id;
        });
    }

    /// Clears the rapid-disconnects warning once a connection has stayed up long enough.
    fn clear_rapid_drops_warning_when_stable(&mut self, now: Instant) {
        let stable = self
            .conn
            .as_ref()
            .and_then(|c| c.connected_since)
            .is_some_and(|t| now.saturating_duration_since(t) >= backoff::STABLE_AFTER);
        if stable
            && self
                .shared
                .snapshot()
                .warnings
                .contains(&Warning::RapidDisconnects)
        {
            self.shared
                .update(|u| u.warnings.retain(|w| *w != Warning::RapidDisconnects));
        }
    }

    async fn on_tick(&mut self, mqtt_rx: &mut MqttRx) {
        let now = Instant::now();
        self.clear_rapid_drops_warning_when_stable(now);
        if let Some(n) = self.inbound_log.take_summary(now) {
            tracing::warn!(
                not_logged = n,
                "more inbound MQTT messages were ignored in the last minute"
            );
        }
        if self.republish.poll(now) {
            tracing::info!("running the scheduled republish");
            self.publish_everything();
        }
        self.expire_rich_toasts(now);
        self.expire_confirmation(now);
        self.popup_tick(now);
        let wall = SystemTime::now();
        let mono = now.saturating_duration_since(self.last_tick);
        let wall_elapsed = wall
            .duration_since(self.last_wall)
            .unwrap_or(Duration::ZERO);
        self.last_tick = now;
        self.last_wall = wall;

        let gap = mono > RESUME_GAP
            || wall_elapsed.saturating_sub(mono) > RESUME_GAP
            || mono.saturating_sub(wall_elapsed) > RESUME_GAP;

        // Statistics: credit the elapsed monotonic time to the meeting state of the interval.
        let local_now = jiff::ZonedDateTime::now().datetime();
        if self
            .stats
            .advance_at(mono, local_now, jiff::Timestamp::now())
        {
            self.stats_dirty = true;
        }
        // A sleep during a meeting: keep the time it was last seen as its likely end, and do
        // not move that time to the wake-up on this tick (#8 review L1).
        if gap
            && self.stats.in_meeting()
            && let Some(seen) = self.stats.last_seen()
        {
            self.gap_end = Some((seen, now));
        }
        if self
            .gap_end
            .is_some_and(|(_, woke)| now.saturating_duration_since(woke) >= GAP_END_GRACE)
        {
            // The meeting went on after the sleep.
            self.gap_end = None;
        }
        if self.gap_end.is_none() {
            self.stats.note_wall_time(jiff::Timestamp::now());
        }

        if gap {
            tracing::info!("time gap detected (sleep/resume or clock change): reconnecting");
            self.on_resume();
        }

        self.poll_logs(now);

        let full = now.saturating_duration_since(self.last_full) >= FULL_EVERY;
        // While a toast waits for a fresh look at the Teams window, every tick (#3).
        if full
            || now.saturating_duration_since(self.last_sample) >= SAMPLE_EVERY
            || self.share_check_until.is_some()
            || self.popup_checking()
        {
            self.last_sample = now;
            if full {
                self.last_full = now;
            }
            if self.watch_toasts_on_screen(now) {
                self.platform.request_share_check();
            }
            self.sample(full, now);
        }
        self.release_held(now);

        if now.saturating_duration_since(self.last_network) >= NETWORK_EVERY {
            self.check_network();
        }

        self.publish_stats_if_changed(false);
        self.publish_timing_if_changed(false);
        self.update_log_health(now, false);
        self.publish_hourly_when_due(now);
        self.retry_meeting();
        self.publish_audio_attributes(false);
        self.update_idle(false);
        if self.stats_dirty
            && (!self.stats.in_meeting()
                || now.saturating_duration_since(self.last_save) >= CHECKPOINT_EVERY)
        {
            self.save_stats();
        }
        self.manage_connection(mqtt_rx).await;
        if full {
            self.republish_signals();
        }
    }

    fn poll_logs(&mut self, now: Instant) {
        let Some(t) = self.tailer.as_mut() else {
            self.log_files_found = false;
            return;
        };
        // An error keeps the signal state. For the log health, a folder that cannot be listed
        // means not found at once; a read error on the file only after a few in a row.
        match t.poll() {
            Ok(events) => {
                for ev in events {
                    self.log_state.apply(ev);
                }
                self.log_read_errors = 0;
                self.log_files_found = t.has_file();
            }
            Err(_) if t.listing_failed() => self.log_files_found = false,
            Err(e) => {
                self.log_read_errors = self.log_read_errors.saturating_add(1);
                if self.log_read_errors >= LOG_READ_ERRORS_FOR_NOT_FOUND {
                    self.log_files_found = false;
                } else {
                    tracing::debug!(error = %e, "could not read the Teams log; keeping the log health");
                }
            }
        }
        if t.health().format_unknown() {
            self.format_unknown_since.get_or_insert(now);
        } else {
            self.format_unknown_since = None;
        }
        let valid = t.health().valid_lines();
        if valid != self.log_valid_seen {
            self.log_valid_seen = valid;
            self.log_last_read = Some(now);
        }
    }

    /// The log health right now (#7).
    fn log_health(&self, now: Instant) -> LogHealth {
        let Some(t) = self.tailer.as_ref() else {
            return LogHealth::NotFound;
        };
        // Freshness only counts while Teams runs; the wait starts again when Teams starts
        // or the PC resumes.
        let quiet_for = self.teams_running_since.map(|since| {
            let base = self.log_last_read.map_or(since, |read| read.max(since));
            now.saturating_duration_since(base)
        });
        let unknown_for = self
            .format_unknown_since
            .filter(|_| t.health().format_unknown())
            .map(|since| now.saturating_duration_since(since));
        loghealth::assess(self.log_files_found, unknown_for, quiet_for)
    }

    /// Publishes `teams_log_health` on a change, and `teams_log_last_valid` when it moved
    /// [`LOG_LAST_VALID_STEP`] or the health changed (#7).
    fn update_log_health(&mut self, now: Instant, force: bool) {
        let health = self.log_health(now);
        let health_changed = self.last_log_health != Some(health);
        if health_changed {
            tracing::info!(health = health.as_str(), "Teams log health");
        }
        let last_valid = self
            .tailer
            .as_ref()
            .and_then(|t| t.health().last_valid())
            .map(floor_to_minute);
        let step = i64::try_from(LOG_LAST_VALID_STEP.as_secs()).unwrap_or(i64::MAX);
        let valid_due = !self.log_valid_published
            || match (self.last_log_valid, last_valid) {
                (Some(a), Some(b)) => (b.as_second() - a.as_second()).abs() >= step,
                (a, b) => a != b,
            };
        // Remembered even while offline: a reconnect publishes everything anyway.
        self.last_log_health = Some(health);
        if valid_due || health_changed {
            self.last_log_valid = last_valid;
            self.log_valid_published = true;
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        if force || health_changed {
            let _ = conn.client.publish(
                &conn.topics.state("teams_log_health"),
                health.as_str().as_bytes(),
                true,
            );
        }
        if force || health_changed || valid_due {
            let payload = last_valid.map_or_else(|| "None".to_owned(), |t| t.to_string());
            let _ = conn.client.publish(
                &conn.topics.state("teams_log_last_valid"),
                payload.as_bytes(),
                true,
            );
        }
    }

    /// Publishes the meeting timing sensors when a value changed: once a minute while it
    /// counts, and at a meeting's start and end (#8).
    fn publish_timing_if_changed(&mut self, force: bool) {
        let timing = self.stats.timing(jiff::Timestamp::now());
        if !force && self.last_timing == Some(timing) {
            return;
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        for (key, payload) in timing_payloads(&timing) {
            let _ = conn
                .client
                .publish(&conn.topics.state(key), payload.as_bytes(), true);
        }
        self.last_timing = Some(timing);
    }

    fn sample(&mut self, full: bool, now: Instant) {
        let mut raw = self.platform.sample(full);
        // Lock state is event driven; the platform may also report it on start.
        if self.session_locked != Tri::Unknown {
            raw.session_locked = self.session_locked;
        }
        raw.displays = self
            .display_hold
            .apply(raw.displays, raw.monitors, raw.session_locked, now);
        self.raw = raw;
        self.audio_name_raw = self.platform.audio_output_name();
        self.evaluate(now);
        if full {
            let lim = self.platform.limitations();
            self.shared.update(|u| u.limitations = lim);
        }
    }

    fn evaluate(&mut self, now: Instant) {
        let mut derived = self.deriver.derive(&self.raw, &mut self.log_state, now);
        self.platform
            .set_meeting_hint(derived.in_meeting == Tri::On);
        if self.settings.screen_sharing {
            // Sharing that was seen holds until "not sharing" is confirmed (#3 review K5).
            // A Teams that stopped ends the call as well.
            let call = if derived.teams_running == Tri::Off {
                Tri::Off
            } else {
                derived.in_meeting
            };
            derived.screen_sharing = self.sharing_latch.update(
                derived.screen_sharing,
                call,
                self.platform.share_looks(),
                now,
            );
        } else {
            // Turned off: nothing is looked for, so nothing is known (#3).
            self.sharing_latch.reset();
            derived.screen_sharing = Tri::Unknown;
        }
        self.sharing_now = derived.screen_sharing;
        let changed = self.published.update(&derived, now);
        self.sharing_changed();
        self.audio_name.update(self.audio_name_raw.clone(), now);
        // Every time, not only when the name changed: a publish that failed (for example the
        // `null` after the user turned the name off) is tried again here and on every tick
        // until it went out. It sends nothing when the payload went out already (#106
        // review K1).
        self.publish_audio_attributes(false);
        if changed.is_empty() {
            return;
        }
        let snap = self.published.snapshot();
        for key in &changed {
            if let Some(p) = signal_payload(&snap, key) {
                tracing::info!(signal = key, state = %p, "state changed");
            }
        }
        if changed.contains(&"teams_running") {
            self.teams_running_since = snap.teams_running.is_on().then_some(now);
            // Teams started after being seen closed: it has to show a line the parser
            // understands again (#7). Not on the first known state at app start, so the
            // start-up scan still counts.
            if snap.teams_running.is_on()
                && self.teams_running_state == Tri::Off
                && let Some(t) = self.tailer.as_mut()
            {
                t.teams_started();
            }
            self.teams_running_state = snap.teams_running;
        }
        if changed.contains(&"in_meeting") {
            let local_now = jiff::ZonedDateTime::now().datetime();
            if !snap.in_meeting.is_on() {
                let end = meeting_end_time(self.gap_end.take(), now, jiff::Timestamp::now());
                self.stats.record_meeting_end(end);
            }
            if self
                .stats
                .set_in_meeting(snap.in_meeting.is_on(), local_now)
            {
                self.stats_dirty = true;
                self.save_stats();
            }
        }
        for key in &changed {
            if let Some(p) = self.state_payload(&snap, key) {
                self.publish_state(key, &p);
            }
        }
        if changed
            .iter()
            .any(|k| matches!(*k, "in_meeting" | "video_on" | "teams_mic_muted"))
        {
            self.publish_meeting(false);
        }
        self.shared.update(|u| u.derived = snap);
        self.publish_stats_if_changed(false);
        self.publish_timing_if_changed(false);
    }

    fn check_network(&mut self) {
        self.last_network = Instant::now();
        let list = self.settings.home_gateway_macs.clone();
        match self.platform.gateway_macs() {
            Ok(gws) => {
                let changed = !same_gateways(&gws, &self.gateways);
                self.gateways.clone_from(&gws);
                if changed {
                    // Another network: the broker name may resolve differently here (L5).
                    self.forget_private_broker();
                    self.restart_waiting_connection();
                    // ...and look it up again, or the public-network warning stays on until
                    // the next reconnect (review N3).
                    self.resolve_broker();
                }
                self.home = if list.is_empty() {
                    HomeState::AnyNetwork
                } else if netgate::is_home(&gws, &list) {
                    HomeState::Home
                } else {
                    HomeState::Away
                };
                let home = self.home;
                self.shared.update(|u| {
                    u.gateways = gws;
                    u.home = home;
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read the default gateway");
                // Unknown network: with a home list we do not connect (fail closed), without
                // one we always connect.
                self.home = if list.is_empty() {
                    HomeState::AnyNetwork
                } else {
                    HomeState::Unknown
                };
                let home = self.home;
                self.shared.update(|u| u.home = home);
            }
        }
    }

    /// The network changed: a connection that is still waiting to reconnect starts over now
    /// instead of sitting out its back-off.
    fn restart_waiting_connection(&mut self) {
        let now = Instant::now();
        let connected = self.conn.as_ref().is_none_or(|c| c.connected);
        if !restart_after_network_change(true, connected, self.last_network_restart, now) {
            return;
        }
        if let Some(conn) = self.conn.take() {
            tracing::info!("network changed while not connected: reconnecting now");
            conn.task.abort();
            self.last_network_restart = Some(now);
            self.next_setup_try = now;
        }
    }

    fn desired_status(&self) -> MqttStatus {
        if !self.settings.mqtt_enabled {
            return MqttStatus::Disabled;
        }
        if !self.settings.is_configured() {
            return MqttStatus::NotConfigured;
        }
        if !self.settings.connection_errors().is_empty() {
            return MqttStatus::InvalidSettings;
        }
        if matches!(self.home, HomeState::Away | HomeState::Unknown) {
            return MqttStatus::Away;
        }
        MqttStatus::Connecting
    }

    async fn manage_connection(&mut self, mqtt_rx: &mut MqttRx) {
        let want = self.desired_status();
        let should_connect = want == MqttStatus::Connecting;
        match (&self.conn, should_connect) {
            (Some(_), false) => {
                if want == MqttStatus::Away {
                    tracing::info!("left the home network: disconnecting");
                }
                self.go_offline(mqtt_rx, false).await;
                self.shared.update(|u| u.mqtt = want);
            }
            (None, true) => {
                if Instant::now() >= self.next_setup_try {
                    self.connect();
                }
            }
            (None, false) => {
                let differs = self.shared.snapshot().mqtt != want;
                if differs {
                    self.shared.update(|u| u.mqtt = want);
                }
            }
            (Some(_), true) => {}
        }
    }

    fn connect(&mut self) {
        let s = &self.settings;
        let mut warnings = Vec::new();
        let pin = (s.transport.uses_tls() && s.allow_self_signed).then(|| {
            let pinned = if s.cert_pin.is_empty() {
                None
            } else {
                // A damaged pin matches nothing (fail closed); the user can trust the
                // certificate again from the window.
                Some(tls::parse_fingerprint(&s.cert_pin).unwrap_or_else(|| {
                    tracing::warn!("stored certificate fingerprint is damaged; not trusting any certificate until it is confirmed again");
                    [0u8; 32]
                }))
            };
            Arc::new(tls::CertPin::new(pinned))
        });
        let tls_cfg = if s.transport.uses_tls() {
            let extra = if s.ca_file.is_empty() {
                Ok(Vec::new())
            } else {
                read_limited(&s.ca_file).and_then(|b| tls::parse_ca_pem(&b))
            };
            let built = extra.and_then(|extra| {
                tls::build_client_config(tls::native_roots(), extra, pin.clone())
            });
            match built {
                Ok(c) => Some(Arc::new(c)),
                Err(e) => {
                    tracing::error!(error = %e, "TLS setup failed; not connecting (no fallback to plaintext)");
                    warnings.push(Warning::TlsSetup(e));
                    self.next_setup_try = Instant::now() + SETUP_RETRY;
                    self.shared.update(|u| {
                        u.warnings = warnings;
                        u.mqtt = MqttStatus::Disconnected("TLS".into());
                    });
                    return;
                }
            }
        } else {
            None
        };
        let resolved_private = self.private_broker.as_deref() == Some(s.broker_host.as_str());
        let conn_warnings = connection_warnings_for(s, resolved_private);
        if conn_warnings.contains(&Warning::SelfSigned) {
            tracing::warn!(
                pinned = !s.cert_pin.is_empty(),
                "self-signed certificates allowed by the user: the broker certificate is pinned (trust on first use), not verified by a CA"
            );
        }
        // One line for all plaintext reasons, most severe first (#32).
        let reasons: Vec<&str> = conn_warnings.iter().filter_map(plaintext_reason).collect();
        if !reasons.is_empty() {
            tracing::warn!(reasons = %reasons.join("; "), "connecting without TLS");
        }
        warnings.extend(conn_warnings);
        let password = if s.password_protected.is_empty() {
            Zeroizing::new(String::new())
        } else {
            let decrypted = from_hex(&s.password_protected)
                .ok_or(PlatformError::Other("stored password is damaged".into()))
                .and_then(|b| self.platform.unprotect(&b));
            match decrypted {
                Ok(bytes) => match std::str::from_utf8(&bytes) {
                    Ok(p) => Zeroizing::new(p.to_owned()),
                    Err(_) => Zeroizing::new(String::new()),
                },
                Err(e) => {
                    tracing::error!(error = %e, "stored password could not be decrypted; please enter it again");
                    Zeroizing::new(String::new())
                }
            }
        };
        let topics = self.topics();
        let params = MqttParams {
            host: s.broker_host.clone(),
            port: s.broker_port,
            transport: s.transport,
            ws_path: s.ws_path.clone(),
            username: s.username.clone(),
            password,
            tls: tls_cfg,
            client_id: s.client_id(&topics.device_id),
            protocol: s.protocol,
            availability_topic: topics.availability(),
            payload_limits: commands::payload_limits(&topics),
            pre_limits: commands::pre_limits(&topics),
        };
        self.generation += 1;
        match mqtt::spawn(&params, self.generation, self.mqtt_tx.clone()) {
            Ok((client, task)) => {
                tracing::info!(host = %params.host, port = params.port, transport = ?params.transport, "connecting to MQTT");
                self.conn = Some(Connection {
                    client,
                    task,
                    generation: self.generation,
                    connected: false,
                    connected_since: None,
                    topics,
                    pin,
                });
                self.resolve_broker();
                self.shared.update(|u| {
                    u.warnings = warnings;
                    u.mqtt = MqttStatus::Connecting;
                });
            }
            Err(e) => {
                tracing::error!(error = %e, "MQTT setup failed");
                self.next_setup_try = Instant::now() + SETUP_RETRY;
                self.shared.update(|u| u.mqtt = MqttStatus::Disconnected(e));
            }
        }
    }

    /// Publishes `offline` (or, with `forget`, clears every retained topic), disconnects
    /// cleanly and waits briefly for the task to finish.
    ///
    /// With `forget` it first waits, within [`FORGET_ACK_WAIT`], until the broker has
    /// acknowledged the clears, and reports what did not go out (#56).
    async fn go_offline(&mut self, mqtt_rx: &mut MqttRx, forget: bool) -> ShutdownReport {
        let started = tokio::time::Instant::now();
        let Some(conn) = self.conn.take() else {
            // MQTT turned off or never set up: nothing was ever published, nothing to report.
            // Set up but not connected right now (away from home, just after resume, a setup
            // retry): the retained topics stay on the broker, so say so (#56 review L4).
            if forget && self.settings.mqtt_enabled && self.settings.is_configured() {
                let planned =
                    offline_publishes(&self.topics(), &self.cfg.machine_name, true, false).len();
                tracing::warn!("not connected to MQTT: the retained topics on the broker stay");
                return ShutdownReport {
                    planned,
                    unsent: planned,
                };
            }
            return ShutdownReport::default();
        };
        // Another PC with the same device id shares these topics: clearing them would
        // remove its device from Home Assistant too (review, #49).
        let peer = forget
            && self
                .shared
                .snapshot()
                .warnings
                .contains(&Warning::DuplicateDeviceId);
        let publishes = offline_publishes(&conn.topics, &self.cfg.machine_name, forget, peer);
        let mut report = ShutdownReport {
            planned: publishes.len(),
            unsent: publishes.len(),
        };
        if conn.connected {
            let rejected_before = conn.client.counter().rejected();
            let mut failed: usize = 0;
            for (topic, payload) in publishes {
                if let Err(e) = conn.client.publish(&topic, payload, true) {
                    failed += 1;
                    tracing::warn!(error = %e, "could not publish a retained topic");
                }
            }
            if peer {
                tracing::warn!(
                    "another PC uses this device id: the shared retained topics on the broker are not cleared, only marked offline"
                );
            }
            let mut lost = false;
            if forget {
                lost = wait_for_acks(
                    &conn.client,
                    conn.generation,
                    mqtt_rx,
                    started + FORGET_ACK_WAIT,
                )
                .await;
            }
            let (pending, rejected) = if forget {
                let c = conn.client.counter();
                (
                    usize::try_from(c.pending()).unwrap_or(usize::MAX),
                    usize::try_from(c.rejected().saturating_sub(rejected_before))
                        .unwrap_or(usize::MAX),
                )
            } else {
                (0, 0)
            };
            // Refused by the broker (MQTT 5 failure reason) counts as not cleared too.
            report.unsent = failed
                .saturating_add(pending)
                .saturating_add(rejected)
                .min(report.planned);
            if forget && !peer {
                if report.complete() {
                    tracing::info!(
                        "cleared the retained info topic, discovery configs and entity states"
                    );
                } else {
                    tracing::warn!(
                        unsent = report.unsent,
                        planned = report.planned,
                        "not every retained topic could be cleared on the broker"
                    );
                }
            }
            let _ = conn.client.disconnect();
            if !lost {
                let mut deadline = tokio::time::Instant::now() + DISCONNECT_WAIT;
                if forget {
                    deadline = deadline.min(started + FORGET_TOTAL_WAIT);
                }
                loop {
                    match tokio::time::timeout_at(deadline, mqtt_rx.recv()).await {
                        Ok(Some((g, MqttEvent::Closed | MqttEvent::Disconnected(_))))
                            if g == conn.generation =>
                        {
                            break;
                        }
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        } else if forget {
            tracing::warn!("not connected to MQTT: the retained topics on the broker stay");
        }
        conn.task.abort();
        tracing::info!("MQTT disconnected");
        self.shared.update(|u| u.mqtt = MqttStatus::Disabled);
        report
    }

    fn on_resume(&mut self) {
        // The log was quiet while the PC slept: start the stale wait again (#7).
        if self.teams_running_since.is_some() {
            self.teams_running_since = Some(Instant::now());
        }
        // Drop the (probably dead) connection and reconnect right away.
        if let Some(conn) = self.conn.take() {
            conn.task.abort();
        }
        self.next_setup_try = Instant::now();
        self.last_full = Instant::now()
            .checked_sub(FULL_EVERY)
            .unwrap_or_else(Instant::now);
        self.check_network();
    }

    fn on_mqtt(&mut self, generation: u64, ev: MqttEvent) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        if conn.generation != generation {
            return;
        }
        match ev {
            MqttEvent::Connected => {
                conn.connected = true;
                self.own_info_seen = false;
                conn.connected_since = Some(Instant::now());
                tracing::info!("MQTT connected");
                let learned = conn
                    .pin
                    .as_ref()
                    .and_then(|p| p.learned())
                    .map(|fp| tls::fingerprint_hex(&fp))
                    .filter(|fp| *fp != self.settings.cert_pin);
                for t in conn.topics.subscriptions() {
                    if let Err(e) = conn.client.subscribe(&t) {
                        tracing::warn!(error = %e, "subscribe failed");
                    }
                }
                let learned = learned.map(|fingerprint| {
                    self.settings.cert_pin = fingerprint;
                    LearnedPin::of(&self.settings)
                });
                self.shared.update(|u| {
                    u.mqtt = MqttStatus::Connected;
                    u.warnings.retain(|w| w.refused_certificate().is_none());
                    if learned.is_some() {
                        u.learned_pin = learned;
                    }
                });
                self.publish_everything();
                self.republish.note_run(Instant::now());
            }
            MqttEvent::Disconnected(reason) => {
                if conn.connected {
                    tracing::warn!(reason = %reason, "MQTT connection lost");
                } else {
                    tracing::warn!(reason = %reason, "MQTT connection failed");
                }
                conn.connected = false;
                conn.connected_since = None;
                // A refused certificate change: tell the user and offer to trust it. Only
                // for a pin from the saved settings; one learned on this connection and held
                // only in memory has nothing stored to replace (review L7).
                let changed = conn
                    .pin
                    .as_ref()
                    .and_then(|p| p.refused_change())
                    .map(|fp| tls::fingerprint_hex(&fp));
                let changed = changed.map(if self.settings.cert_pin_damaged() {
                    Warning::CertPinDamaged
                } else {
                    Warning::CertChanged
                });
                self.shared.update(|u| {
                    u.mqtt = MqttStatus::Disconnected(reason);
                    if let Some(w) = changed {
                        u.warnings.retain(|w| w.refused_certificate().is_none());
                        u.warnings.push(w);
                    }
                });
            }
            MqttEvent::RapidDisconnects => {
                tracing::warn!(
                    "the broker closes the connection right after connecting (possible causes: another device with the same device id, or an oversized retained message on a subscribed topic). Reconnecting slowly"
                );
                self.shared.update(|u| {
                    if !u.warnings.contains(&Warning::RapidDisconnects) {
                        u.warnings.push(Warning::RapidDisconnects);
                    }
                });
            }
            MqttEvent::Closed => {
                conn.connected = false;
            }
            MqttEvent::Resolved(ips) => self.on_resolved(&ips),
            MqttEvent::Message {
                topic,
                payload,
                retain,
            } => self.on_message(&topic, &payload, retain),
        }
    }

    /// The plaintext broker name was looked up: judge "private" by its addresses (#32).
    fn on_resolved(&mut self, ips: &[std::net::IpAddr]) {
        let private = !ips.is_empty() && ips.iter().all(|ip| netgate::is_private_ip(*ip));
        let host = self.settings.broker_host.clone();
        if private {
            if self.private_broker.as_deref() != Some(host.as_str()) {
                tracing::info!(
                    "the broker name resolves to private addresses only; no public-network warning"
                );
            }
            self.private_broker = Some(host.clone());
            self.shared.update(|u| {
                u.warnings.retain(|w| *w != Warning::PlaintextPublic);
                u.private_broker = Some(host);
            });
        } else if self.private_broker.is_some() {
            tracing::warn!(
                "the broker name no longer resolves to private addresses only (or the lookup failed)"
            );
            self.forget_private_broker();
        }
    }

    /// Looks the broker name up in the background for the current connection, so "private"
    /// is judged by its addresses on this network (#32). Not needed with TLS or for a name
    /// that is private by itself.
    fn resolve_broker(&self) {
        let Some(conn) = &self.conn else {
            return;
        };
        let s = &self.settings;
        if s.transport.uses_tls() || netgate::is_private_host(&s.broker_host) {
            return;
        }
        mqtt::spawn_resolve(
            &s.broker_host,
            s.broker_port,
            conn.generation,
            self.mqtt_tx.clone(),
        );
    }

    /// Drops the "resolves to private addresses" result (a failed lookup, another network)
    /// and shows the public-network warning again if the settings call for it (review L5).
    fn forget_private_broker(&mut self) {
        if self.private_broker.take().is_some() {
            let s = &self.settings;
            let want = connection_warnings(s).contains(&Warning::PlaintextPublic);
            self.shared.update(|u| {
                u.private_broker = None;
                if want && !u.warnings.contains(&Warning::PlaintextPublic) {
                    u.warnings.insert(0, Warning::PlaintextPublic);
                }
            });
        }
    }

    fn on_message(&mut self, topic: &str, payload: &[u8], retain: bool) {
        let topics = self.topics();
        let now = Instant::now();
        match commands::parse_message(&topics, topic, payload, retain) {
            Ok(Inbound::SetSystemMicMuted(_)) if !self.mic_limit.try_take(now) => {
                self.log_ignored(now, "microphone command: too many requests");
            }
            Ok(Inbound::Toast(_)) if !self.toast_limit.try_take(now) => {
                self.log_ignored(now, "toast: too many requests");
            }
            Ok(Inbound::StatsRequest { .. }) if !self.stats_request_limit.try_take(now) => {
                self.log_ignored(now, "statistics request: too many requests");
            }
            Ok(Inbound::StatsRequest { since_hour }) => {
                tracing::info!("hourly statistics requested");
                self.publish_hourly(Some(since_hour));
            }
            Ok(Inbound::SettingsSet(_) | Inbound::SettingsRefused { .. })
                if !self.settings_limit.try_take(now) =>
            {
                self.log_ignored(now, "settings change: too many requests");
            }
            Ok(Inbound::SettingsSet(req)) => self.on_settings_set(&req, now),
            Ok(Inbound::SettingsRefused { .. }) => {
                self.log_ignored(now, "settings change refused");
                self.publish_settings_result(&managed::request_result(
                    self.settings.settings_revision,
                    "invalid",
                ));
            }
            Ok(Inbound::RichToast(t)) => self.show_rich_toast(*t, now),
            Ok(Inbound::RichToastRefused { id }) => {
                self.log_ignored(now, "rich toast refused");
                // A waiting toast with this id answers for itself (#71 review).
                let reason = if self.rich_id_waiting(&id) {
                    richtoast::Reason::Duplicate
                } else {
                    richtoast::Reason::Invalid
                };
                self.answer_without_toast(&id, reason, now);
            }
            Ok(Inbound::SetSystemMicMuted(m)) => {
                tracing::info!(muted = m, "system microphone mute requested");
                if let Err(e) = self.platform.set_system_mic_muted(m) {
                    tracing::warn!(error = %e, "could not change the system microphone mute");
                }
                // Publish the real resulting state, never the requested one.
                let raw = self.platform.sample(false);
                self.raw.system_mic_muted = raw.system_mic_muted;
                if self.published.system_mic_muted.force(raw.system_mic_muted) {
                    let snap = self.published.snapshot();
                    self.shared.update(|u| u.derived = snap);
                }
                self.publish_state("system_mic_muted", raw.system_mic_muted.payload());
            }
            Ok(Inbound::Toast(_)) if self.confirm_quiet(now) => {
                // Its own text could pose as part of the question (pre-release review N1).
                self.log_ignored(now, "toast: a confirmation question is open");
            }
            Ok(Inbound::Toast(content)) => match self.gate_incoming(now) {
                Gate::Show => self.display_plain_toast(&content, now),
                Gate::Hold => {
                    self.hold_toast(HeldToast::Plain(content), now + screenshare::PLAIN_TTL);
                }
                Gate::Drop => tracing::info!("toast dropped: the screen is shared"),
            },
            Ok(Inbound::HaStatus { online: true }) => {
                if self.republish.request(now) {
                    tracing::info!("Home Assistant came online: republishing");
                    self.publish_everything();
                } else if self.inbound_log.note(now) {
                    tracing::info!("Home Assistant came online again: republish scheduled");
                }
            }
            Ok(Inbound::HaStatus { online: false }) => {}
            Ok(Inbound::Info { installation }) => self.on_peer_info(installation.as_deref()),
            Ok(Inbound::UpdateInstall { id }) => self.on_update_install(id, now),
            Ok(Inbound::Popup(r)) => self.on_popup_request(*r, now),
            Ok(Inbound::PopupUpdate(u)) => self.on_popup_update(u, now),
            Ok(Inbound::PopupFeedback(f)) => self.on_popup_feedback(&f, now),
            Ok(Inbound::PopupRefused { id }) => {
                self.log_ignored(now, "popup refused");
                let reason = if self.popup_open_with(&id) {
                    popup::Reason::Duplicate
                } else {
                    popup::Reason::Invalid
                };
                self.answer_popup_refusal(&id, reason, now);
            }
            Err(r) => self.log_ignored(now, r.as_str()),
        }
    }

    /// Home Assistant asks to look for an update now (#94). The updater decides and
    /// answers; here only the rate limit and a copy without an updater are answered.
    fn on_update_install(&mut self, id: String, now: Instant) {
        if !self.update_limit.try_take(now) {
            self.log_ignored(now, "update request: too many requests");
            if self.update_answer_limit.try_take(now) {
                self.publish_update_result(
                    &RemoteAnswer::new(id, RemoteResult::Refused(Refusal::RateLimited)).payload(),
                );
            }
            return;
        }
        let handover = match &self.update_requests {
            Some(requests) => {
                tracing::info!("Home Assistant asks to look for an update");
                requests(id.clone())
            }
            None => Handover::Gone,
        };
        let refusal = match handover {
            Handover::Passed => return,
            Handover::Busy => {
                tracing::info!(
                    result = "refused",
                    reason = "busy",
                    "update request from Home Assistant"
                );
                Refusal::Busy
            }
            Handover::Gone => {
                self.log_ignored(now, "update request: this copy does not update itself");
                Refusal::NotAvailable
            }
        };
        self.publish_update_result(
            &RemoteAnswer::new(id, RemoteResult::Refused(refusal)).payload(),
        );
    }

    /// Shows a rich toast (#59), or answers at once why it is not shown. An image is checked
    /// and re-encoded on a blocking thread first ([`Self::on_image_ready`]).
    fn show_rich_toast(&mut self, t: RichToast, now: Instant) {
        // Before the rate limit: a repeated id is a duplicate, also when the bucket is empty.
        if self.rich_id_waiting(&t.id) {
            // That toast answers later; this one is not shown (#71 review).
            self.log_ignored(now, "rich toast: its id is still waiting");
            self.answer_without_toast(&t.id, richtoast::Reason::Duplicate, now);
            return;
        }
        if self.confirm_quiet(now) {
            self.log_ignored(now, "rich toast: a confirmation question is open");
            self.answer_without_toast(&t.id, richtoast::Reason::Suppressed, now);
            return;
        }
        if !self.toast_limit.try_take(now) {
            self.log_ignored(now, "rich toast: too many requests");
            self.answer_without_toast(&t.id, richtoast::Reason::Suppressed, now);
            return;
        }
        match self.gate_incoming(now) {
            Gate::Show => self.admit_rich_toast(t, false, now),
            Gate::Hold => {
                let expires = now + t.timeout;
                self.hold_toast(HeldToast::Rich(t), expires);
            }
            Gate::Drop => {
                tracing::info!("rich toast dropped: the screen is shared");
                self.suppress_held(HeldToast::Rich(t));
            }
        }
    }

    /// The part of [`Self::show_rich_toast`] after the rate limit and the screen-sharing
    /// gate: also for a toast that was held back while the screen was shared (#3,
    /// `released`).
    fn admit_rich_toast(&mut self, mut t: RichToast, released: bool, now: Instant) {
        if !self.rich_room() {
            self.log_ignored(now, "rich toast: too many waiting");
            self.refuse_rich(&t.id, richtoast::Reason::Suppressed, released, now);
            return;
        }
        let serial = self.rich.next_serial();
        let Some(bytes) = t.image.take() else {
            self.display_rich_toast(serial, t, None, released, now);
            return;
        };
        // Decoding a picture of up to 4 MP takes a moment: not on the engine thread.
        match self.queue_image((serial, bytes)) {
            Ok(generation) => {
                let deadline = now + PREPARE_TIMEOUT;
                self.preparing.insert(
                    serial,
                    Preparing {
                        toast: t,
                        deadline,
                        generation,
                        released,
                    },
                );
            }
            Err(QueueError::Busy) => {
                self.log_ignored(now, "rich toast: the previous image check still runs");
                self.refuse_rich(&t.id, richtoast::Reason::Suppressed, released, now);
            }
            Err(QueueError::NoThread) => {
                self.refuse_rich(&t.id, richtoast::Reason::Invalid, released, now);
            }
        }
    }

    /// Hands an image to the image thread. When that thread is gone, one new thread is
    /// started and tried (#71 re-review). Returns the generation of the thread that took it.
    fn queue_image(&mut self, job: ImageJob) -> Result<u64, QueueError> {
        let w = self.image_worker()?;
        let job = match w.jobs.send(job) {
            Ok(()) => return Ok(w.generation),
            Err(std::sync::mpsc::SendError(job)) => job,
        };
        tracing::warn!("the toast image thread is gone; starting a new one");
        self.image_thread = None;
        let w = self.image_worker()?;
        w.jobs
            .send(job)
            .map(|()| w.generation)
            .map_err(|_| QueueError::NoThread)
    }

    /// The image thread; starts it on first use. One thread decodes the images one by one,
    /// so a burst of pictures never takes more than one core and the toasts appear in the
    /// order they were asked for (#71 review). While a given-up thread still runs, no new
    /// one is started: two would decode side by side (pre-release review L2).
    fn image_worker(&mut self) -> Result<&ImageThread, QueueError> {
        if self.image_thread.is_none() {
            if let Some(alive) = &self.image_abandoned {
                if alive.load(Ordering::Acquire) {
                    return Err(QueueError::Busy);
                }
                self.image_abandoned = None;
            }
            let tx = self.prepared_tx.clone();
            let decode = self.image_decode;
            let (jobs, rx) = std::sync::mpsc::channel::<ImageJob>();
            let cancelled = Arc::new(AtomicBool::new(false));
            let alive = Arc::new(AtomicBool::new(true));
            let (stop, guard) = (cancelled.clone(), AliveGuard(alive.clone()));
            let spawned = std::thread::Builder::new()
                .name("toast-images".into())
                .spawn(move || {
                    let _guard = guard;
                    // Ends when the engine drops its sender, or gives the thread up.
                    for (serial, bytes) in rx {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if tx.send((serial, decode_guarded(decode, &bytes))).is_err() {
                            break;
                        }
                    }
                });
            match spawned {
                Ok(_) => {
                    self.image_generation = self.image_generation.wrapping_add(1);
                    self.image_thread = Some(ImageThread {
                        jobs,
                        generation: self.image_generation,
                        cancelled,
                        alive,
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "could not start the toast image thread");
                    return Err(QueueError::NoThread);
                }
            }
        }
        self.image_thread.as_ref().ok_or(QueueError::NoThread)
    }

    /// Whether a rich toast with this request id is waiting, shown or still being prepared.
    fn rich_id_waiting(&self, id: &str) -> bool {
        self.rich.has_id(id)
            || self.preparing.values().any(|p| p.toast.id == id)
            || self.held.iter().any(|h| h.rich_id() == Some(id))
    }

    /// The image of rich toast `serial` was checked: show the toast, or refuse it.
    fn on_image_ready(
        &mut self,
        serial: u64,
        image: Result<Vec<u8>, toastimage::ImageError>,
        now: Instant,
    ) {
        // Gone when the app is stopping, or given up because the check took too long.
        let Some(Preparing {
            toast: t, released, ..
        }) = self.preparing.remove(&serial)
        else {
            return;
        };
        match image {
            Ok(png) => {
                let dir = self.toast_image_dir();
                let path = dir.join(format!("{serial}.png"));
                let path = match std::fs::create_dir_all(&dir)
                    .and_then(|()| files::atomic_write(&path, &png))
                {
                    Ok(()) => Some(path),
                    Err(e) => {
                        // Shown without its image rather than not at all.
                        tracing::warn!(error = %e, "could not write the toast image");
                        None
                    }
                };
                self.display_rich_toast(serial, t, path, released, now);
            }
            Err(e) => {
                self.log_ignored(now, "rich toast: image refused");
                tracing::debug!(reason = ?e, "rich toast image refused");
                self.refuse_rich(&t.id, richtoast::Reason::Invalid, released, now);
            }
        }
    }

    fn display_rich_toast(
        &mut self,
        serial: u64,
        t: RichToast,
        image: Option<PathBuf>,
        released: bool,
        now: Instant,
    ) {
        if self.confirm_quiet(now) {
            // Its image was checked while the question came up (pre-release review L1).
            self.log_ignored(now, "rich toast: a confirmation question is open");
            remove_file_quietly(image.as_deref());
            self.refuse_rich(&t.id, richtoast::Reason::Suppressed, released, now);
            return;
        }
        // Sharing may have begun while its image was checked (#3). No new look here: the
        // toast already had one when it came in.
        match self.toast_gate_now() {
            Gate::Show => {}
            Gate::Hold => {
                let expires = now + t.timeout;
                self.hold_toast(
                    HeldToast::Prepared {
                        serial,
                        toast: t,
                        image,
                    },
                    expires,
                );
                return;
            }
            Gate::Drop => {
                tracing::info!("rich toast dropped: the screen is shared");
                self.suppress_held(HeldToast::Prepared {
                    serial,
                    toast: t,
                    image,
                });
                return;
            }
        }
        let uri = image.as_deref().map(toast::file_uri);
        let xml = toast::build_rich_toast_xml(&t.content, uri.as_deref(), &t.buttons);
        tracing::info!(
            buttons = t.buttons.len(),
            image = image.is_some(),
            timeout_s = t.timeout.as_secs(),
            "rich toast requested"
        );
        match self.platform.show_rich_toast(serial, &xml, t.timeout) {
            Ok(()) => {
                self.on_screen_until(now + screenshare::RICH_ON_SCREEN);
                self.rich.insert(
                    serial,
                    Pending {
                        id: t.id,
                        buttons: t.buttons.into_iter().map(|b| b.id).collect(),
                        received: t.received,
                        deadline: now + t.timeout,
                        image,
                    },
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "rich toast could not be shown");
                remove_file_quietly(image.as_deref());
                self.refuse_rich(&t.id, richtoast::Reason::Suppressed, released, now);
            }
        }
    }

    /// Whether another rich toast may wait for its answer ([`richtoast::MAX_PENDING`]).
    fn rich_room(&self) -> bool {
        self.rich.len() + self.preparing.len() < richtoast::MAX_PENDING
    }

    /// A rich toast is not shown after all. One that was held while the screen was shared
    /// (#3) is answered directly, like [`Self::suppress_held`]: it passed the rate limit
    /// when it came in, and a lost answer would leave Home Assistant waiting (#3 review
    /// K2). Any other goes through [`Self::answer_without_toast`].
    fn refuse_rich(&mut self, id: &str, reason: richtoast::Reason, released: bool, now: Instant) {
        if released {
            self.publish_toast_result(&richtoast::result_payload(id, reason));
        } else {
            self.answer_without_toast(id, reason, now);
        }
    }

    /// An answer that no shown toast backs. Rate limited, so a flood of bad requests cannot
    /// make the app flood `toast/result` (#71 review); beyond the limit it is only logged.
    fn answer_without_toast(&mut self, id: &str, reason: richtoast::Reason, now: Instant) {
        if self.answer_limit.try_take(now) {
            self.publish_toast_result(&richtoast::result_payload(id, reason));
        } else {
            self.log_ignored(now, "rich toast answer: too many");
        }
    }

    /// A confirmation question is open, or ended less than [`CONFIRM_QUIET`] ago: rich
    /// toasts from Home Assistant are not shown now (pre-release review L1).
    fn confirm_quiet(&self, now: Instant) -> bool {
        self.confirm.is_some() || self.confirm_quiet_until.is_some_and(|t| now < t)
    }

    /// Hides the toasts that are on screen: the rich ones from Home Assistant, answered
    /// `suppressed`, and the plain ones. So the confirmation question that comes next is the
    /// only toast of this app and cannot be mistaken for one of them (pre-release review L1,
    /// N1).
    fn hide_toasts_for_question(&mut self) {
        // Plain toasts get no answer; they are only taken away (pre-release review N1).
        self.platform.hide_plain_toasts();
        let shown = self.rich.drain();
        if !shown.is_empty() {
            tracing::info!(
                toasts = shown.len(),
                "hiding rich toasts for a confirmation question"
            );
        }
        for (serial, p) in shown {
            self.platform.hide_rich_toast(serial);
            remove_file_quietly(p.image.as_deref());
            self.publish_toast_result(&richtoast::result_payload(
                &p.id,
                richtoast::Reason::Suppressed,
            ));
        }
    }

    /// Windows reported what happened to a rich toast (#59).
    fn on_rich_toast_at(&mut self, serial: u64, outcome: Outcome, at: Instant) {
        if let Some(c) = self.confirm.filter(|c| c.serial == serial) {
            // The confirmation of a settings change: only the first button allows it.
            self.confirm = None;
            self.on_confirmation(c, ConfirmAnswer::of(outcome), Instant::now());
            return;
        }
        if let Some((p, payload)) = self.rich.finish(serial, outcome, at) {
            tracing::info!(outcome = ?outcome, "rich toast ended");
            remove_file_quietly(p.image.as_deref());
            // Also out of the notification centre, so it cannot be clicked again, and the
            // platform lets go of it.
            self.platform.hide_rich_toast(serial);
            self.publish_toast_result(&payload);
        }
    }

    /// Rich toasts whose time is up disappear and are answered with `timeout` (#59).
    /// A toast whose image check takes longer than [`PREPARE_TIMEOUT`] is given up as
    /// `suppressed`, together with the pictures queued behind it on the same thread: a
    /// hanging thread keeps no waiting slots (#71 re-review). That thread takes no further
    /// job, and the next picture gets a new thread once it has ended (pre-release review L2).
    /// Pictures of a newer thread are left alone (pre-release review N5).
    fn expire_rich_toasts(&mut self, now: Instant) {
        for (serial, p, payload) in self.rich.expire(now) {
            self.platform.hide_rich_toast(serial);
            remove_file_quietly(p.image.as_deref());
            self.publish_toast_result(&payload);
        }
        let overdue: std::collections::BTreeSet<u64> = self
            .preparing
            .values()
            .filter(|p| now >= p.deadline)
            .map(|p| p.generation)
            .collect();
        if overdue.is_empty() {
            return;
        }
        // Every picture still waiting on such a thread sits in its queue: all given up.
        let (stuck, keep): (std::collections::BTreeMap<_, _>, _) =
            std::mem::take(&mut self.preparing)
                .into_iter()
                .partition(|(_, p)| overdue.contains(&p.generation));
        self.preparing = keep;
        tracing::warn!(
            toasts = stuck.len(),
            "the toast image check takes too long; giving up"
        );
        if self
            .image_thread
            .as_ref()
            .is_some_and(|t| overdue.contains(&t.generation))
            && let Some(t) = self.image_thread.take()
        {
            t.cancelled.store(true, Ordering::Release);
            self.image_abandoned = Some(t.alive);
        }
        for p in stuck.into_values() {
            self.publish_toast_result(&richtoast::result_payload(
                &p.toast.id,
                richtoast::Reason::Suppressed,
            ));
        }
    }

    /// The app stops: remove the waiting rich toasts, which can no longer be answered, and
    /// tell Home Assistant so (`suppressed`) while the connection is still up (#71 review).
    fn end_rich_toasts(&mut self) {
        self.end_popups(popup::Reason::Suppressed);
        for (serial, p) in self.rich.drain() {
            self.platform.hide_rich_toast(serial);
            remove_file_quietly(p.image.as_deref());
            self.publish_toast_result(&richtoast::result_payload(
                &p.id,
                richtoast::Reason::Suppressed,
            ));
        }
        if let Some(c) = self.confirm.take() {
            self.on_confirmation(c, ConfirmAnswer::Closed, Instant::now());
        }
        for t in std::mem::take(&mut self.preparing).into_values() {
            self.publish_toast_result(&richtoast::result_payload(
                &t.toast.id,
                richtoast::Reason::Suppressed,
            ));
        }
        self.share_check_until = None;
        for (t, _) in self.held.drain() {
            self.suppress_held(t);
        }
    }

    /// The toast decision right now (#3), from the latest reading after the latch: it does
    /// not wait for the debounce of the published value.
    fn toast_gate_now(&self) -> Gate {
        screenshare::gate(
            self.settings.screen_sharing,
            self.sharing_now,
            self.settings.sharing_toasts,
        )
    }

    /// The decision for a toast that just came in (#3). One that would be shown waits
    /// behind toasts already held (so they keep their order), and during a call first
    /// waits up to [`screenshare::CHECK_WAIT`] for a fresh look at the Teams window: the
    /// regular look is only every 15 s.
    fn gate_incoming(&mut self, now: Instant) -> Gate {
        let gate = self.toast_gate_now();
        if gate != Gate::Show || !self.settings.screen_sharing {
            return gate;
        }
        if !self.held.is_empty() || self.share_check_until.is_some_and(|u| now < u) {
            return Gate::Hold;
        }
        if self.platform.request_share_check() {
            self.share_check_until = Some(now + screenshare::CHECK_WAIT);
            self.share_check_look = self.platform.share_looks();
            return Gate::Hold;
        }
        Gate::Show
    }

    /// Queues a toast until `expires` (#3); a full queue pushes the oldest out, which is
    /// answered `suppressed` like any toast that is not shown.
    fn hold_toast(&mut self, t: HeldToast, expires: Instant) {
        tracing::info!(held = self.held.len() + 1, "toast held back");
        if let Some(old) = self.held.push(t, expires) {
            tracing::info!("toast queue full: the oldest toast is dropped");
            self.suppress_held(old);
        }
    }

    /// A held toast is not shown (#3): a rich one is answered `suppressed`, so the service
    /// call in Home Assistant ends. Not through the answer rate limit: the requests were
    /// rate limited when they came in and the queue is bounded, and a lost answer would
    /// leave Home Assistant waiting for its own deadline.
    fn suppress_held(&mut self, t: HeldToast) {
        match t {
            HeldToast::Plain(_) => {}
            HeldToast::Rich(r) => self.publish_toast_result(&richtoast::result_payload(
                &r.id,
                richtoast::Reason::Suppressed,
            )),
            HeldToast::Prepared { toast, image, .. } => {
                remove_file_quietly(image.as_deref());
                self.publish_toast_result(&richtoast::result_payload(
                    &toast.id,
                    richtoast::Reason::Suppressed,
                ));
            }
        }
    }

    /// On the tick (#3): held toasts that are no longer current go; once the fresh look is
    /// in (or has had [`screenshare::CHECK_WAIT`]) and the screen is not (known to be)
    /// shared, the rest is shown in order. A rich toast is only let go while another may
    /// wait for its answer ([`richtoast::MAX_PENDING`]); the ones behind it stay queued,
    /// still expiring on their own time, and follow as answers come in (#3 review K2). In
    /// drop mode, toasts held for a look that found sharing are dropped.
    fn release_held(&mut self, now: Instant) {
        for t in self.held.take_expired(now) {
            tracing::info!("held toast expired");
            self.suppress_held(t);
        }
        if self.held.is_empty() {
            self.share_check_until = None;
            return;
        }
        if let Some(until) = self.share_check_until {
            // #3 review N1: as soon as the look is in, not only after the full wait.
            if now < until && self.platform.share_looks() == self.share_check_look {
                return;
            }
            self.share_check_until = None;
        }
        let gate = self.toast_gate_now();
        if gate == Gate::Hold {
            return;
        }
        while let Some(front) = self.held.front() {
            let rich = !matches!(front, HeldToast::Plain(_));
            if gate == Gate::Show && rich && !self.rich_room() {
                tracing::debug!(held = self.held.len(), "held toasts wait for room");
                return;
            }
            let Some((t, expires)) = self.held.pop_front() else {
                return;
            };
            if gate == Gate::Drop {
                tracing::info!("held toast dropped: the screen is shared");
                self.suppress_held(t);
            } else {
                self.show_held(t, expires, now);
            }
        }
    }

    /// Shows a held toast (#3). A rich toast gets the time it has left of its own
    /// `timeout`, so Home Assistant still gets its answer in time; with less than
    /// [`screenshare::MIN_SHOWN`] left it is answered `suppressed` instead.
    fn show_held(&mut self, t: HeldToast, expires: Instant, now: Instant) {
        let left = expires.saturating_duration_since(now);
        match t {
            HeldToast::Plain(c) => {
                if self.confirm_quiet(now) {
                    self.log_ignored(now, "toast: a confirmation question is open");
                } else {
                    self.display_plain_toast(&c, now);
                }
            }
            t @ (HeldToast::Rich(_) | HeldToast::Prepared { .. })
                if left < screenshare::MIN_SHOWN =>
            {
                tracing::info!("held toast has too little time left");
                self.suppress_held(t);
            }
            HeldToast::Rich(mut r) => {
                r.timeout = left;
                self.admit_rich_toast(r, true, now);
            }
            HeldToast::Prepared {
                serial,
                toast: mut r,
                image,
            } => {
                r.timeout = left;
                self.display_rich_toast(serial, r, image, true, now);
            }
        }
    }

    /// Shows a plain toast.
    fn display_plain_toast(&mut self, content: &ToastContent, now: Instant) {
        tracing::info!(chars = content.message.chars().count(), "toast requested");
        match self.platform.show_toast(content) {
            Ok(()) => self.on_screen_until(now + screenshare::PLAIN_ON_SCREEN),
            Err(e) => tracing::warn!(error = %e, "toast could not be shown"),
        }
    }

    /// A toast of this app may be on the screen until `until` (#3).
    fn on_screen_until(&mut self, until: Instant) {
        if self.toast_on_screen_until.is_none_or(|u| u < until) {
            self.toast_on_screen_until = Some(until);
        }
    }

    /// Whether to look at the Teams window at every sample instead of every 15 s (#3): a
    /// toast of this app may be on the screen, so sharing that starts now is caught within
    /// seconds; toasts are held, so they follow soon after sharing ends; or the end of a
    /// share waits for its confirmation ([`screenshare::Latch`]). The platform only looks
    /// during a call.
    fn watch_toasts_on_screen(&self, now: Instant) -> bool {
        self.settings.screen_sharing
            && (!self.held.is_empty()
                || self.sharing_latch.confirming()
                || (self.sharing_gate != Tri::On
                    && self.toast_on_screen_until.is_some_and(|u| now < u)))
    }

    /// After every evaluation (#3): when sharing begins, the toasts of this app that are on
    /// the screen are taken away (a rich one is answered `suppressed`); the Sensors page
    /// follows the published value.
    fn sharing_changed(&mut self) {
        let state = self.sharing_now;
        let was = std::mem::replace(&mut self.sharing_gate, state);
        if self.settings.screen_sharing && state == Tri::On && was != Tri::On {
            self.hide_toasts_for_sharing();
        }
        let ui = if self.settings.screen_sharing {
            SharingState::Detected(*self.published.screen_sharing.get())
        } else {
            SharingState::Off
        };
        if self.sharing_ui != ui {
            self.sharing_ui = ui;
            self.shared.update(|u| u.sharing = ui);
        }
    }

    /// Sharing began (#3): takes this app's toasts off the screen and out of the
    /// notification centre. Rich ones are answered `suppressed`.
    fn hide_toasts_for_sharing(&mut self) {
        tracing::info!("screen sharing began: hiding this app's toasts");
        self.platform.hide_plain_toasts();
        for (serial, p) in self.rich.drain() {
            self.platform.hide_rich_toast(serial);
            remove_file_quietly(p.image.as_deref());
            self.publish_toast_result(&richtoast::result_payload(
                &p.id,
                richtoast::Reason::Suppressed,
            ));
        }
        if self.popup.is_some() {
            tracing::info!("screen sharing began: closing the camera popup");
            self.end_popups(popup::Reason::Suppressed);
        }
        self.toast_on_screen_until = None;
    }

    /// What decides whether a camera popup may be on the screen now (#101).
    fn popup_conditions(&mut self, now: Instant) -> popup::Conditions {
        let locked = if self.session_locked == Tri::Unknown {
            self.raw.session_locked
        } else {
            self.session_locked
        };
        popup::Conditions {
            question: self.confirm_quiet(now),
            sharing: self.toast_gate_now(),
            locked,
            quiet: self.platform.popup_quiet(),
            in_meeting: *self.published.in_meeting.get(),
            in_meeting_allowed: self.settings.popup_in_meeting,
        }
    }

    /// Whether a popup with this id is open: on the screen, or being checked.
    fn popup_open_with(&self, id: &str) -> bool {
        self.popup.as_ref().is_some_and(|p| p.id == id)
            || self.popup_prev.as_ref().is_some_and(|p| p.id == id)
    }

    /// A camera popup from Home Assistant (#101). It is shown at once or answered at once:
    /// never queued, an old doorbell picture is of no use. A new popup replaces the
    /// current one, which is answered `replaced`, but only once the new picture passed
    /// its checks (review N1): a broken new picture leaves a good popup on the screen.
    fn on_popup_request(&mut self, r: PopupRequest, now: Instant) {
        // Before the rate limit: the open popup with this id answers for itself.
        if self.popup_open_with(&r.id) {
            self.log_ignored(now, "popup: its id is still open");
            self.answer_popup_refusal(&r.id, popup::Reason::Duplicate, now);
            return;
        }
        if !self.popup_limit.try_take(now) {
            self.log_ignored(now, "popup: too many requests");
            self.answer_popup_refusal(&r.id, popup::Reason::Suppressed, now);
            return;
        }
        if let Some(block) = popup::blocked(self.popup_conditions(now)) {
            tracing::info!(reason = block.as_str(), "camera popup not shown");
            self.answer_popup_refusal(&r.id, popup::Reason::Suppressed, now);
            return;
        }
        if self
            .popup
            .as_ref()
            .is_some_and(|p| !matches!(p.stage, PopupStage::Shown { .. }))
        {
            // A popup still being checked: the newer one wins at once. A popup on the
            // screen behind it comes back as `popup` here.
            tracing::info!("a new camera popup replaces the one being checked");
            self.finish_popup(popup::Reason::Replaced);
        }
        if self.popup.is_some() {
            // On the screen: it stays until the new picture is about to be shown.
            self.popup_prev = self.popup.take();
        }
        self.popup_serial = self.popup_serial.wrapping_add(1).max(1);
        let serial = self.popup_serial;
        let PopupRequest {
            id,
            title,
            image,
            timeout,
            width,
            path,
            buttons,
            keep_open_time,
        } = r;
        tracing::info!(
            bytes = image.len(),
            width,
            buttons = buttons.len(),
            timeout_s = timeout.as_secs(),
            "camera popup requested"
        );
        if !self.queue_popup_image(serial, false, image) {
            self.answer_popup_refusal(&id, popup::Reason::Suppressed, now);
            self.popup = self.popup_prev.take();
            return;
        }
        self.popup = Some(CurrentPopup {
            serial,
            id,
            title,
            width,
            timeout,
            path,
            buttons,
            keep_open_time,
            received: now,
            kept: Vec::new(),
            stage: PopupStage::Decoding {
                deadline: now + POPUP_DECODE_TIMEOUT,
            },
        });
    }

    /// Hands a popup picture to the popup image thread; starts it when needed (once more
    /// when it is gone). `false` when no thread can take it.
    fn queue_popup_image(&mut self, serial: u64, update: bool, bytes: Vec<u8>) -> bool {
        let mut job = PopupJob {
            serial,
            update,
            bytes,
        };
        for _ in 0..2 {
            if self.popup_worker.is_none() && !self.start_popup_worker() {
                return false;
            }
            let Some(w) = &self.popup_worker else {
                return false;
            };
            w.latest.store(serial, Ordering::Release);
            if update {
                w.updating.store(true, Ordering::Release);
            }
            match w.jobs.send(job) {
                Ok(()) => return true,
                Err(std::sync::mpsc::SendError(back)) => {
                    tracing::warn!("the popup image thread is gone; starting a new one");
                    self.popup_worker = None;
                    job = back;
                }
            }
        }
        false
    }

    fn start_popup_worker(&mut self) -> bool {
        if let Some(alive) = &self.popup_abandoned {
            if alive.load(Ordering::Acquire) {
                tracing::info!("camera popup refused: the previous picture check still runs");
                return false;
            }
            self.popup_abandoned = None;
        }
        let (jobs, rx) = std::sync::mpsc::channel::<PopupJob>();
        let latest = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let alive = Arc::new(AtomicBool::new(true));
        let updating = Arc::new(AtomicBool::new(false));
        let busy = updating.clone();
        let (want, guard) = (latest.clone(), AliveGuard(alive.clone()));
        let tx = self.popup_tx.clone();
        let decode = self.popup_decode;
        let spawned = std::thread::Builder::new()
            .name("popup-images".into())
            .spawn(move || {
                let _guard = guard;
                for PopupJob {
                    serial,
                    update,
                    bytes,
                } in rx
                {
                    // Replaced before its turn: not worth the work.
                    let wanted = want.load(Ordering::Acquire) == serial;
                    let gone = wanted && {
                        let check = if update {
                            popup::prepare_update
                        } else {
                            decode
                        };
                        let image = decode_popup_guarded(check, &bytes);
                        drop(bytes);
                        tx.send(PopupDecoded {
                            serial,
                            update,
                            image,
                        })
                        .is_err()
                    };
                    if update {
                        busy.store(false, Ordering::Release);
                    }
                    if gone {
                        break;
                    }
                }
            });
        match spawned {
            Ok(_) => {
                self.popup_worker = Some(PopupWorker {
                    jobs,
                    updating,
                    latest,
                    alive,
                });
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not start the popup image thread");
                false
            }
        }
    }

    /// A newer picture from Home Assistant (`popup_refresh`), only for the popup that is on
    /// the screen now: a late one, one for another popup or one while a newer popup is being
    /// prepared is dropped. There is no answer.
    fn on_popup_update(&mut self, u: popup::PopupUpdate, now: Instant) {
        let Some(serial) = self
            .popup
            .as_ref()
            .filter(|p| p.id == u.id && matches!(p.stage, PopupStage::Shown { .. }))
            .map(|p| p.serial)
        else {
            tracing::debug!("popup update ignored: not for the popup on the screen");
            return;
        };
        if !self.popup_update_limit.try_take(now) {
            tracing::debug!("popup update skipped: too many");
            return;
        }
        if self
            .popup_worker
            .as_ref()
            // A thread that died left its mark behind; queueing then starts a new one.
            .is_some_and(|w| w.updating.load(Ordering::Acquire) && w.alive.load(Ordering::Acquire))
        {
            tracing::debug!("popup update skipped: the previous picture is still being checked");
            return;
        }
        self.queue_popup_image(serial, true, u.image);
    }

    /// A picture came back from the popup image thread.
    fn on_popup_decoded(&mut self, d: PopupDecoded, now: Instant) {
        if !d.update {
            self.on_popup_image(d.serial, d.image, now);
            return;
        }
        let shown = self
            .popup
            .as_ref()
            .is_some_and(|p| p.serial == d.serial && matches!(p.stage, PopupStage::Shown { .. }));
        match d.image {
            Ok(image) if shown => self.platform.update_popup(d.serial, image),
            // Ended or replaced meanwhile.
            Ok(_) => {}
            // The last good picture stays.
            Err(e) => {
                self.log_ignored(now, "popup update: picture refused");
                tracing::debug!(reason = ?e, "popup update refused");
            }
        }
    }

    /// The picture of popup `serial` was checked (#101): show it, or refuse it.
    fn on_popup_image(
        &mut self,
        serial: u64,
        image: Result<PopupImage, toastimage::ImageError>,
        now: Instant,
    ) {
        let decoding = self
            .popup
            .as_ref()
            .is_some_and(|p| p.serial == serial && matches!(p.stage, PopupStage::Decoding { .. }));
        if !decoding {
            // Replaced, given up or ended meanwhile: the picture just goes.
            return;
        }
        match image {
            Ok(image) => {
                let Some(p) = self.popup.as_ref() else {
                    return;
                };
                let lang = self.lang();
                let view = PopupView {
                    title: p.title.clone(),
                    image,
                    width: p.width,
                    timeout: p.timeout,
                    opens: p.path.is_some(),
                    buttons: p
                        .buttons
                        .iter()
                        .map(|b| popup::ButtonView {
                            title: b.title.clone(),
                            confirm: b.confirm.then(|| i18n::click_again(&b.title, lang)),
                            busy: b.keep_open.then(|| T::PopupBusy.get(lang).to_owned()),
                        })
                        .collect(),
                    keep_open_time: p.keep_open_time,
                };
                self.popup_check_then_show(view, now);
            }
            Err(e) => {
                self.log_ignored(now, "popup: picture refused");
                tracing::debug!(reason = ?e, "popup picture refused");
                self.finish_popup(popup::Reason::Invalid);
            }
        }
    }

    /// During a call, first a fresh look at the Teams window (#3): the regular look is
    /// only every 15 s, and a share that just began must not get the picture.
    fn popup_check_then_show(&mut self, view: PopupView, now: Instant) {
        if let Some(block) = popup::blocked(self.popup_conditions(now)) {
            tracing::info!(reason = block.as_str(), "camera popup not shown");
            self.finish_popup(popup::Reason::Suppressed);
            return;
        }
        if self.settings.screen_sharing && self.platform.request_share_check() {
            let look = self.platform.share_looks();
            if let Some(p) = self.popup.as_mut() {
                p.stage = PopupStage::Checking {
                    view,
                    until: now + screenshare::CHECK_WAIT,
                    look,
                };
            }
            return;
        }
        self.display_popup(view, now);
    }

    fn display_popup(&mut self, view: PopupView, now: Instant) {
        let Some(serial) = self.popup.as_ref().map(|p| p.serial) else {
            return;
        };
        if let Some(prev) = self.popup_prev.take() {
            tracing::info!("a new camera popup replaces the current one");
            self.platform.hide_popup(prev.serial);
            self.publish_popup_result(&popup::result_payload(&prev.id, popup::Reason::Replaced));
        }
        let deadline = now + view.timeout;
        match self.platform.show_popup(serial, view) {
            Ok(()) => {
                tracing::info!("camera popup shown");
                if let Some(p) = self.popup.as_mut() {
                    p.stage = PopupStage::Shown { deadline };
                }
                // Sharing that begins now is caught within seconds (#3).
                self.on_screen_until(deadline);
            }
            Err(e) => {
                tracing::warn!(error = %e, "camera popup could not be shown");
                self.finish_popup(popup::Reason::Suppressed);
            }
        }
    }

    /// Whether the popup waits for a fresh look at the Teams window: then every tick
    /// samples (#3).
    fn popup_checking(&self) -> bool {
        self.popup
            .as_ref()
            .is_some_and(|p| matches!(p.stage, PopupStage::Checking { .. }))
    }

    /// On the tick (#101): a picture check that takes too long is given up, a popup that
    /// waited for its look at the Teams window is shown or refused, and a popup on the
    /// screen closes at its timeout, or as soon as it may no longer be there (sharing,
    /// locked, Do not disturb, a call with popups during calls off).
    ///
    /// The conditions are read at most once per tick, also with an old and a new popup in
    /// flight, so Windows' quiet state is asked (and logged) once (#107 point 10).
    fn popup_tick(&mut self, now: Instant) {
        self.popup_no_feedback(now);
        let mut read: Option<popup::Conditions> = None;
        let mut conditions = |e: &mut Self| *read.get_or_insert_with(|| e.popup_conditions(now));
        if let Some(PopupStage::Shown { deadline }) = self.popup_prev.as_ref().map(|p| &p.stage) {
            let reason = if now >= *deadline {
                tracing::info!("camera popup closed: its time is up");
                Some(popup::Reason::Timeout)
            } else if let Some(block) = popup::blocked(conditions(self)) {
                tracing::info!(reason = block.as_str(), "camera popup taken away");
                Some(popup::Reason::Suppressed)
            } else {
                None
            };
            if let Some(reason) = reason {
                self.end_prev_popup(reason);
            }
        }
        let Some(p) = self.popup.as_ref() else {
            return;
        };
        match &p.stage {
            PopupStage::Decoding { deadline } if now >= *deadline => {
                tracing::warn!("the popup picture check takes too long; giving up");
                if let Some(w) = self.popup_worker.take() {
                    w.latest.store(0, Ordering::Release);
                    self.popup_abandoned = Some(w.alive);
                }
                self.finish_popup(popup::Reason::Suppressed);
            }
            PopupStage::Decoding { .. } => {}
            PopupStage::Checking { until, look, .. } => {
                if now < *until && self.platform.share_looks() == *look {
                    return;
                }
                // Take the picture out; the stage is set again right below (shown, or the
                // popup ends).
                let Some(cur) = self.popup.as_mut() else {
                    return;
                };
                let PopupStage::Checking { view, .. } =
                    std::mem::replace(&mut cur.stage, PopupStage::Decoding { deadline: now })
                else {
                    return;
                };
                if let Some(block) = popup::blocked(conditions(self)) {
                    tracing::info!(reason = block.as_str(), "camera popup not shown");
                    self.finish_popup(popup::Reason::Suppressed);
                } else {
                    self.display_popup(view, now);
                }
            }
            PopupStage::Shown { deadline } => {
                if now >= *deadline {
                    tracing::info!("camera popup closed: its time is up");
                    self.finish_popup(popup::Reason::Timeout);
                } else if let Some(block) = popup::blocked(conditions(self)) {
                    tracing::info!(reason = block.as_str(), "camera popup taken away");
                    self.finish_popup(popup::Reason::Suppressed);
                }
            }
        }
    }

    /// The window reported a click, or that it could not be shown (#101). A button or a page
    /// counts only here: for the popup with this serial, and only while it is on the screen
    /// for the engine too. A click that crosses the timeout, a lock or a share comes too late
    /// and does nothing.
    fn on_popup_outcome_at(&mut self, serial: u64, outcome: popup::Outcome, at: Instant) {
        if let popup::Outcome::Button(b) = outcome
            && self.keep_popup_open(serial, b, at)
        {
            return;
        }
        let shown =
            |p: &&CurrentPopup| p.serial == serial && matches!(p.stage, PopupStage::Shown { .. });
        let (p, behind) = match (
            self.popup_prev.as_ref().filter(shown),
            self.popup.as_ref().filter(shown),
        ) {
            (Some(prev), _) => (prev, true),
            (None, Some(current)) => (current, false),
            (None, None) => return,
        };
        let (button, path) = match outcome {
            popup::Outcome::Clicked => (None, p.path.clone()),
            popup::Outcome::Closed | popup::Outcome::Failed => (None, None),
            popup::Outcome::Button(i) => match p.buttons.get(usize::from(i)) {
                Some(b) => (Some(b.id.clone()), b.path.clone()),
                // Cannot happen: the window got its buttons from this popup.
                None => (None, None),
            },
        };
        let answer = if outcome == popup::Outcome::Failed {
            popup::result_payload(&p.id, popup::Reason::Suppressed)
        } else {
            let elapsed = at.saturating_duration_since(p.received);
            popup::click_payload(&p.id, button.as_deref(), false, elapsed)
        };
        tracing::info!(outcome = ?outcome, "camera popup ended");
        if behind {
            self.end_prev_popup_with(&answer);
        } else {
            self.finish_popup_with(&answer);
        }
        if let Some(path) = path {
            self.open_ha_page(&path);
        }
    }

    /// A click on a button with `keep_open` (`popup_keep_open`): the answer goes out at once,
    /// and the popup stays for its own time from now, whatever was left of its timeout.
    /// Returns whether the click was for such a button; a second one does nothing.
    fn keep_popup_open(&mut self, serial: u64, button: u8, now: Instant) -> bool {
        let Some(p) = [self.popup_prev.as_mut(), self.popup.as_mut()]
            .into_iter()
            .flatten()
            .find(|p| p.serial == serial)
        else {
            return false;
        };
        let PopupStage::Shown { deadline } = &mut p.stage else {
            return false;
        };
        let Some(b) = p.buttons.get(usize::from(button)).filter(|b| b.keep_open) else {
            return false;
        };
        if p.kept.iter().any(|k| k.button == button) {
            tracing::debug!("a second click on a popup button that stayed open is ignored");
            return true;
        }
        let until = now + p.keep_open_time;
        *deadline = until;
        p.kept.push(KeptButton {
            button,
            wait_until: Some(now + popup::feedback_wait(p.keep_open_time)),
            answered: false,
        });
        let payload = popup::click_payload(
            &p.id,
            Some(&b.id),
            true,
            now.saturating_duration_since(p.received),
        );
        let path = b.path.clone();
        tracing::info!(button, "camera popup button clicked; the popup stays open");
        self.publish_popup_result(&payload);
        self.on_screen_until(until);
        if let Some(path) = path {
            self.open_ha_page(&path);
        }
        true
    }

    /// What Home Assistant says came of a button that left the popup open. Only for the popup
    /// on the screen with this id and a button that was clicked in it, and only the first
    /// time: a late, repeated or made-up message changes nothing. It only changes the text.
    fn on_popup_feedback(&mut self, f: &popup::Feedback, now: Instant) {
        let lang = self.lang();
        let found = [self.popup_prev.as_mut(), self.popup.as_mut()]
            .into_iter()
            .flatten()
            .find(|p| p.id == f.id)
            .and_then(|p| {
                let PopupStage::Shown { deadline } = &mut p.stage else {
                    return None;
                };
                let i = p.buttons.iter().position(|b| b.id == f.button)?;
                let k = p
                    .kept
                    .iter_mut()
                    .find(|k| usize::from(k.button) == i && !k.answered)?;
                k.answered = true;
                k.wait_until = None;
                *deadline = (*deadline).max(now + popup::FEEDBACK_SHOWN);
                let status = i18n::button_status(
                    &p.buttons.get(i)?.title,
                    Some((f.ok, f.text.as_deref())),
                    lang,
                );
                Some((p.serial, k.button, status, *deadline))
            });
        let Some((serial, button, status, until)) = found else {
            self.log_ignored(now, "popup feedback: not for a button that waits for it");
            return;
        };
        tracing::info!(button, ok = f.ok, "feedback for a camera popup button");
        self.on_screen_until(until);
        self.platform.set_popup_button(serial, button, status);
    }

    /// Clicked buttons that waited long enough say that there was no answer. The app does not
    /// know what happened, so it says nothing else.
    fn popup_no_feedback(&mut self, now: Instant) {
        let lang = self.lang();
        let mut late = Vec::new();
        for p in [self.popup_prev.as_mut(), self.popup.as_mut()]
            .into_iter()
            .flatten()
        {
            for k in &mut p.kept {
                if k.wait_until.is_some_and(|t| now >= t)
                    && let Some(b) = p.buttons.get(usize::from(k.button))
                {
                    k.wait_until = None;
                    late.push((
                        p.serial,
                        k.button,
                        i18n::button_status(&b.title, None, lang),
                    ));
                }
            }
        }
        for (serial, button, status) in late {
            tracing::warn!(
                button,
                "no feedback from Home Assistant for a camera popup button"
            );
            self.platform.set_popup_button(serial, button, status);
        }
    }

    /// Opens the page of a click in a popup, on the address the user set on this PC. Without
    /// that address nothing opens, and a toast says what is missing. The page and the address
    /// never go into the log.
    fn open_ha_page(&mut self, path: &str) {
        if let Some(page) = hapage::page(&self.settings.ha_url, path) {
            tracing::info!("opening a Home Assistant page after a click in the popup");
            self.platform.open_page(&page, self.settings.ha_open_in_app);
            return;
        }
        tracing::warn!("no page opened: the Home Assistant address is empty or not valid");
        let lang = self.lang();
        let hint = ToastContent {
            title: Some(T::PageNotOpened.get(lang).to_owned()),
            message: T::PageNotOpenedHelp.get(lang).to_owned(),
        };
        if let Err(e) = self.platform.show_toast(&hint) {
            tracing::warn!(error = %e, "toast could not be shown");
        }
    }

    /// Ends the current popup with its one answer: closes the window, lets go of the
    /// picture, and publishes `reason` (not rate limited: one popup at a time, and the
    /// requests were rate limited when they came in).
    fn finish_popup(&mut self, reason: popup::Reason) {
        if let Some(answer) = self
            .popup
            .as_ref()
            .map(|p| popup::result_payload(&p.id, reason))
        {
            self.finish_popup_with(&answer);
        }
    }

    /// [`Self::finish_popup`], with this answer.
    fn finish_popup_with(&mut self, answer: &str) {
        let Some(p) = self.popup.take() else {
            return;
        };
        match p.stage {
            PopupStage::Decoding { .. } => {
                // Its picture, if still queued, is skipped.
                if let Some(w) = &self.popup_worker {
                    let _ =
                        w.latest
                            .compare_exchange(p.serial, 0, Ordering::AcqRel, Ordering::Acquire);
                }
            }
            PopupStage::Checking { .. } => {}
            PopupStage::Shown { .. } => self.platform.hide_popup(p.serial),
        }
        self.publish_popup_result(answer);
        // A popup that waited on the screen behind this one is the current one again.
        self.popup = self.popup_prev.take();
    }

    /// Ends the popup that waited on the screen behind a newer one, with its one answer.
    fn end_prev_popup(&mut self, reason: popup::Reason) {
        if let Some(answer) = self
            .popup_prev
            .as_ref()
            .map(|p| popup::result_payload(&p.id, reason))
        {
            self.end_prev_popup_with(&answer);
        }
    }

    /// [`Self::end_prev_popup`], with this answer.
    fn end_prev_popup_with(&mut self, answer: &str) {
        if let Some(prev) = self.popup_prev.take() {
            self.platform.hide_popup(prev.serial);
            self.publish_popup_result(answer);
        }
    }

    /// Ends every popup, the one on the screen and one being checked, each with `reason`.
    fn end_popups(&mut self, reason: popup::Reason) {
        self.end_prev_popup(reason);
        while self.popup.is_some() {
            self.finish_popup(reason);
        }
    }

    /// An answer without a popup (refused, rate limited, duplicate): rate limited like the
    /// answers of rich toasts, so a flood of bad requests cannot flood `popup/result`.
    fn answer_popup_refusal(&mut self, id: &str, reason: popup::Reason, now: Instant) {
        if self.popup_answer_limit.try_take(now) {
            self.publish_popup_result(&popup::result_payload(id, reason));
        } else {
            self.log_ignored(now, "popup answer: too many");
        }
    }

    /// The user turned the screen-sharing detection on or off (#3): the platform, the
    /// discovery config, `info` and the retained state follow at once; held toasts are
    /// shown on the next tick when it went off.
    fn sharing_setting_changed(&mut self) {
        let on = self.settings.screen_sharing;
        tracing::info!(on, "screen sharing detection");
        self.platform.set_share_detection(on);
        if !on {
            self.share_check_until = None;
        }
        self.publish_discovery();
        self.publish_info();
        let snap = self.published.snapshot();
        if let Some(p) = self.state_payload(&snap, discovery::SCREEN_SHARING) {
            self.publish_state(discovery::SCREEN_SHARING, &p);
        }
        self.evaluate(Instant::now());
    }

    /// Removes leftover toast images (from a crash) at start-up.
    fn clear_toast_images(&self) {
        let Ok(entries) = std::fs::read_dir(self.toast_image_dir()) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "png" || x == "tmp") {
                remove_file_quietly(Some(&path));
            }
        }
    }

    fn lang(&self) -> Lang {
        Lang::resolve(self.settings.language, self.cfg.windows_dutch)
    }

    /// A managed-settings change from Home Assistant (#59 part 3). A valid change is not
    /// applied yet: the user is asked on the PC first, and the answer is `pending` (#72
    /// review). One question at a time: another request meanwhile is `busy`. After a
    /// declined or unanswered question nothing is asked for [`CONFIRM_COOLDOWN`], and after
    /// [`MAX_CONFIRM_REFUSALS`] of them not until the restart; those requests are
    /// `declined` at once (#72 re-review).
    fn on_settings_set(&mut self, req: &managed::SetRequest, now: Instant) {
        let revision = self.settings.settings_revision;
        let change = match managed::validate(req, &self.settings) {
            Err(errors) => {
                tracing::info!(
                    fields = ?errors.keys().collect::<Vec<_>>(),
                    "settings change from Home Assistant refused"
                );
                self.publish_settings_result(&managed::result_payload(revision, &errors));
                return;
            }
            Ok(change) => change,
        };
        if !change.differs(&self.settings) {
            // Nothing to ask: the setting already has that value.
            self.publish_settings_result(&managed::result_payload(
                revision,
                &std::collections::BTreeMap::new(),
            ));
            return;
        }
        if self.confirm.is_some() {
            // `pending` belongs to the request being asked; this one gets no later answer.
            self.publish_settings_result(&managed::request_result(revision, "busy"));
            return;
        }
        let cooling = self.confirm_cooldown_until.is_some_and(|t| now < t);
        if cooling || self.confirm_refusals >= MAX_CONFIRM_REFUSALS {
            tracing::info!(
                refusals = self.confirm_refusals,
                "settings change from Home Assistant declined without asking"
            );
            self.publish_settings_result(&managed::request_result(revision, "declined"));
            return;
        }
        let lang = self.lang();
        let off = change.ha_discovery == Some(false);
        let content = ToastContent {
            title: Some(T::ConfirmTitle.get(lang).to_owned()),
            message: if off {
                T::ConfirmDiscoveryOff.get(lang)
            } else {
                T::ConfirmDiscoveryOn.get(lang)
            }
            .to_owned(),
        };
        let buttons = [
            richtoast::Button {
                id: "allow".into(),
                title: T::Allow.get(lang).into(),
            },
            richtoast::Button {
                id: "decline".into(),
                title: T::Decline.get(lang).into(),
            },
            richtoast::Button {
                id: "dont_ask".into(),
                title: T::DontAskAgain.get(lang).into(),
            },
        ];
        self.hide_toasts_for_question();
        let serial = self.rich.next_serial();
        let xml = toast::build_rich_toast_xml(&content, None, &buttons);
        match self.platform.show_rich_toast(serial, &xml, CONFIRM_TIMEOUT) {
            Ok(()) => {
                tracing::info!("settings change from Home Assistant: asking the user");
                self.confirm = Some(Confirmation {
                    serial,
                    change,
                    revision,
                    deadline: now + CONFIRM_TIMEOUT,
                });
                self.publish_settings_result(&managed::request_result(revision, "pending"));
            }
            Err(e) => {
                // Nobody can say yes: not applied.
                self.confirm_quiet_until = Some(now + CONFIRM_QUIET);
                tracing::warn!(error = %e, "could not ask to confirm a settings change");
                self.publish_settings_result(&managed::request_result(revision, "declined"));
            }
        }
    }

    /// The user answered the confirmation toast, it timed out, or the app stops.
    fn on_confirmation(&mut self, c: Confirmation, answer: ConfirmAnswer, now: Instant) {
        self.platform.hide_rich_toast(c.serial);
        self.confirm_quiet_until = Some(now + CONFIRM_QUIET);
        let revision = self.settings.settings_revision;
        match answer {
            ConfirmAnswer::Allow => {}
            ConfirmAnswer::Decline | ConfirmAnswer::Timeout => {
                self.confirm_refusals = self.confirm_refusals.saturating_add(1);
                self.confirm_cooldown_until = Some(now + CONFIRM_COOLDOWN);
                tracing::info!(
                    ?answer,
                    refusals = self.confirm_refusals,
                    "settings change from Home Assistant declined"
                );
                self.publish_settings_result(&managed::request_result(revision, "declined"));
                return;
            }
            ConfirmAnswer::Closed => {
                self.publish_settings_result(&managed::request_result(revision, "declined"));
                return;
            }
            ConfirmAnswer::DontAsk => {
                // Remote changes off, stored by the GUI like any other managed change.
                tracing::info!("settings change from Home Assistant declined; not asking again");
                if self.settings.remote_settings {
                    let old = self.settings.clone();
                    self.settings.remote_settings = false;
                    self.settings.settings_revision =
                        self.settings.settings_revision.saturating_add(1);
                    let stored = ManagedChange::of(&self.settings, false);
                    self.shared.update(|u| u.managed_change = Some(stored));
                    self.managed_changed(&old);
                }
                self.publish_settings_result(&managed::request_result(
                    self.settings.settings_revision,
                    "declined",
                ));
                return;
            }
        }
        // Checked again: the window may have changed something in the meantime.
        if !self.settings.remote_settings {
            self.publish_settings_result(&managed::request_result(revision, "remote_disabled"));
            return;
        }
        if c.revision != revision {
            let mut errors = std::collections::BTreeMap::new();
            errors.insert("revision".to_owned(), "stale");
            self.publish_settings_result(&managed::result_payload(revision, &errors));
            return;
        }
        let old = self.settings.clone();
        if c.change.apply(&mut self.settings) {
            self.settings.settings_revision = self.settings.settings_revision.saturating_add(1);
            tracing::info!(
                revision = self.settings.settings_revision,
                "settings changed by Home Assistant, allowed by the user"
            );
            let stored = ManagedChange::of(&self.settings, true);
            self.shared.update(|u| u.managed_change = Some(stored));
            self.managed_changed(&old);
            let lang = self.lang();
            let done = ToastContent {
                title: Some(T::ChangedTitle.get(lang).to_owned()),
                message: if self.settings.ha_discovery {
                    T::ChangedDiscoveryOn.get(lang)
                } else {
                    T::ChangedDiscoveryOff.get(lang)
                }
                .to_owned(),
            };
            if let Err(e) = self.platform.show_toast(&done) {
                tracing::warn!(error = %e, "could not show the settings-changed toast");
            }
        }
        self.publish_settings_result(&managed::result_payload(
            self.settings.settings_revision,
            &std::collections::BTreeMap::new(),
        ));
    }

    /// The confirmation toast whose time is up counts as declined.
    fn expire_confirmation(&mut self, now: Instant) {
        if let Some(c) = self.confirm.filter(|c| now >= c.deadline) {
            self.confirm = None;
            self.on_confirmation(c, ConfirmAnswer::Timeout, now);
        }
    }

    /// The user changed a managed setting in the window (#72 re-review). A question that is
    /// still open no longer fits: it is closed at once with `remote_disabled` (remote
    /// changes turned off) or `stale` (the revision moved on). Turning remote changes on
    /// again lifts the cool-down and the refusal limit.
    fn window_changed_managed(&mut self, old: &Settings) {
        if let Some(c) = self.confirm.take() {
            self.platform.hide_rich_toast(c.serial);
            self.confirm_quiet_until = Some(Instant::now() + CONFIRM_QUIET);
            let revision = self.settings.settings_revision;
            if self.settings.remote_settings {
                let mut errors = std::collections::BTreeMap::new();
                errors.insert("revision".to_owned(), "stale");
                self.publish_settings_result(&managed::result_payload(revision, &errors));
            } else {
                self.publish_settings_result(&managed::request_result(revision, "remote_disabled"));
            }
        }
        if !old.remote_settings && self.settings.remote_settings {
            self.confirm_refusals = 0;
            self.confirm_cooldown_until = None;
        }
    }

    /// Follows up a change of the managed settings, from either side (#59 part 3).
    fn managed_changed(&mut self, old: &Settings) {
        if old.ha_discovery != self.settings.ha_discovery {
            self.publish_discovery();
        }
        self.publish_settings_state();
    }

    /// Publishes the discovery configs, or clears them when `ha_discovery` is off (#70).
    /// Clearing touches only this device's own config topics.
    fn publish_discovery(&self) {
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        for (topic, payload) in discovery::discovery_publishes(
            &conn.topics,
            &self.cfg.machine_name,
            self.settings.ha_discovery,
            self.optional(),
        ) {
            if let Err(e) = conn.client.publish(&topic, payload.as_bytes(), true) {
                tracing::warn!(error = %e, "discovery publish failed");
            }
        }
    }

    fn publish_settings_state(&self) {
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((
                self.topics().settings_state(),
                managed::state_payload(&self.settings),
            ));
        }
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) = conn.client.publish(
                &conn.topics.settings_state(),
                managed::state_payload(&self.settings).as_bytes(),
                true,
            )
        {
            tracing::warn!(error = %e, "settings state publish failed");
        }
    }

    fn publish_settings_result(&self, payload: &str) {
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().settings_result(), payload.to_owned()));
        }
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) =
                conn.client
                    .publish(&conn.topics.settings_result(), payload.as_bytes(), false)
        {
            tracing::warn!(error = %e, "settings result publish failed");
        }
    }

    /// Publishes a rich toast outcome (#59), not retained. Without a connection it is lost:
    /// the companion then sees its own timeout.
    fn publish_toast_result(&self, payload: &str) {
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().toast_result(), payload.to_owned()));
        }
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) =
                conn.client
                    .publish(&conn.topics.toast_result(), payload.as_bytes(), false)
        {
            tracing::warn!(error = %e, "toast result publish failed");
        }
    }

    /// Publishes an answer to an update request (#94), not retained. Without a connection
    /// it is lost: the companion then sees its own timeout.
    fn publish_update_result(&self, payload: &str) {
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().update_result(), payload.to_owned()));
        }
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) =
                conn.client
                    .publish(&conn.topics.update_result(), payload.as_bytes(), false)
        {
            tracing::warn!(error = %e, "update result publish failed");
        }
    }

    /// Publishes the answer to a camera popup (#101), not retained. Without a connection it
    /// is lost: the companion then sees its own deadline.
    fn publish_popup_result(&self, payload: &str) {
        // The only way to see it without a broker.
        #[cfg(feature = "graphics-loss-test")]
        tracing::info!(payload, "TEST: popup/result");
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().popup_result(), payload.to_owned()));
        }
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) =
                conn.client
                    .publish(&conn.topics.popup_result(), payload.as_bytes(), false)
        {
            tracing::warn!(error = %e, "popup result publish failed");
        }
    }

    /// Our retained info topic changed: another installation with the same device id (#19).
    fn on_peer_info(&mut self, installation: Option<&str>) {
        let Some(other) = installation else {
            return;
        };
        let Some(own) = self.settings.installation() else {
            return;
        };
        if own == other {
            self.own_info_seen = true;
            return;
        }
        // The retained message from before our own publish: usually a leftover of an earlier
        // installation of this PC (a reinstall), which our publish replaces. It can also be a
        // real second PC that published last; that one shows up again after our own info and
        // is warned about then. So the log line does not claim either (review, #49).
        if !self.own_info_seen {
            tracing::info!(
                "the retained info topic holds another installation id (an earlier installation of this PC, or another PC with the same device id); replacing it"
            );
            return;
        }
        let new = !self
            .shared
            .snapshot()
            .warnings
            .contains(&Warning::DuplicateDeviceId);
        if new {
            tracing::warn!(
                device_id = %self.device_id(),
                "another PC uses the same device id; give one of them a different device id in Settings"
            );
            self.shared
                .update(|u| u.warnings.push(Warning::DuplicateDeviceId));
        }
    }

    /// Logs an ignored inbound message, throttled so a flood cannot rotate the logs away.
    fn log_ignored(&mut self, now: Instant, reason: &str) {
        if self.inbound_log.note(now) {
            tracing::warn!(reason, "ignored inbound MQTT message");
        }
    }

    async fn on_platform(&mut self, ev: PlatformEvent, mqtt_rx: &mut MqttRx) {
        match ev {
            PlatformEvent::SessionLocked(l) => {
                self.session_locked = Tri::from_bool(l);
                self.raw.session_locked = self.session_locked;
                if l && self.popup.is_some() {
                    tracing::info!("session locked: closing the camera popup");
                    self.end_popups(popup::Reason::Suppressed);
                }
                self.evaluate(Instant::now());
            }
            PlatformEvent::SystemMicChanged => {
                let raw = self.platform.sample(false);
                self.raw.system_mic_muted = raw.system_mic_muted;
                self.evaluate(Instant::now());
            }
            PlatformEvent::AudioOutputChanged => {
                let raw = self.platform.sample(false);
                self.raw.audio_output = raw.audio_output;
                self.audio_name_raw = self.platform.audio_output_name();
                self.evaluate(Instant::now());
            }
            PlatformEvent::Suspend => {
                tracing::info!("system is going to sleep");
                // Answered while the connection is still up.
                self.end_popups(popup::Reason::Suppressed);
                self.save_stats();
                self.go_offline(mqtt_rx, false).await;
            }
            PlatformEvent::Resume => {
                tracing::info!("system resumed");
                self.on_resume();
            }
            PlatformEvent::NetworkChanged => self.check_network(),
            PlatformEvent::RichToast {
                serial,
                outcome,
                at,
            } => self.on_rich_toast_at(serial, outcome, at),
            PlatformEvent::Popup {
                serial,
                outcome,
                at,
            } => self.on_popup_outcome_at(serial, outcome, at),
        }
    }

    async fn on_cmd(&mut self, cmd: EngineCmd, mqtt_rx: &mut MqttRx) {
        match cmd {
            EngineCmd::ApplySettings {
                settings: mut new,
                edits,
            } => {
                // The managed settings stay the engine's, with only what the user changed in
                // the window on top. So a change by Home Assistant that the window has not
                // stored yet is not undone, and only the engine raises the revision (#72
                // review).
                new.ha_discovery = self.settings.ha_discovery;
                new.remote_settings = self.settings.remote_settings;
                new.settings_revision = self.settings.settings_revision;
                // The window saved before it took over a pin learned a moment ago: its empty
                // one would trust the first certificate again.
                let kept_pin = self.settings.keeps_pin_over(&new);
                if kept_pin {
                    new.cert_pin.clone_from(&self.settings.cert_pin);
                }
                let edited = edits.apply(&mut new);
                if edited {
                    new.settings_revision = new.settings_revision.saturating_add(1);
                }
                let old = std::mem::replace(&mut self.settings, *new);
                if edited {
                    let stored = ManagedChange::of(&self.settings, false);
                    self.shared.update(|u| u.managed_change = Some(stored));
                    self.window_changed_managed(&old);
                }
                let reconnect = old.broker_host != self.settings.broker_host
                    || old.broker_port != self.settings.broker_port
                    || old.transport != self.settings.transport
                    || old.protocol != self.settings.protocol
                    || old.ws_path != self.settings.ws_path
                    || old.username != self.settings.username
                    || old.password_protected != self.settings.password_protected
                    || old.allow_self_signed != self.settings.allow_self_signed
                    || old.cert_pin != self.settings.cert_pin
                    || old.ca_file != self.settings.ca_file;
                let old_topics = Topics::new(
                    &old.effective_device_id(&self.cfg.machine_name),
                    &old.discovery_prefix,
                );
                let topics_changed = old_topics != self.topics();
                if topics_changed {
                    // Remove the old retained discovery configs and state, then reconnect so
                    // the Last Will uses the new availability topic.
                    if let Some(conn) = self.conn.as_ref().filter(|c| c.connected) {
                        for e in discovery::ENTITIES {
                            let _ = conn.client.publish(
                                &old_topics.config(e.component.as_str(), e.key),
                                b"",
                                true,
                            );
                        }
                        let _ = conn.client.publish(&old_topics.info(), b"", true);
                        for topic in old_topics.extra_retained() {
                            let _ = conn.client.publish(&topic, b"", true);
                        }
                    }
                    let id = self.device_id();
                    self.shared.update(|u| u.device_id = id);
                }
                if reconnect {
                    // A pin learned for the old connection settings is no longer news.
                    self.shared.update(|u| u.learned_pin = None);
                }
                if kept_pin {
                    // Offered (again), so the window stores it.
                    let pin = LearnedPin::of(&self.settings);
                    self.shared.update(|u| u.learned_pin = Some(pin));
                }
                if reconnect || topics_changed {
                    self.go_offline(mqtt_rx, false).await;
                    self.next_setup_try = Instant::now();
                }
                if !topics_changed && edited {
                    self.managed_changed(&old);
                }
                if old.home_gateway_macs != self.settings.home_gateway_macs {
                    self.check_network();
                }
                if old.audio_device_name != self.settings.audio_device_name {
                    self.publish_audio_attributes(false);
                }
                if old.idle_minutes != self.settings.idle_minutes {
                    self.idle_setting_changed();
                }
                if old.screen_sharing != self.settings.screen_sharing {
                    self.sharing_setting_changed();
                }
                self.manage_connection(mqtt_rx).await;
            }
            EngineCmd::SetMqttEnabled(on) => {
                self.settings.mqtt_enabled = on;
                self.next_setup_try = Instant::now();
                self.manage_connection(mqtt_rx).await;
            }
            EngineCmd::ResetStats => {
                tracing::info!("statistics reset by the user");
                self.stats.reset(jiff::Timestamp::now());
                self.stats_dirty = true;
                self.save_stats();
                self.publish_stats_if_changed(true);
                self.publish_hourly(None);
            }
            EngineCmd::RefreshNetwork => self.check_network(),
            // The updater logs each answer; here it only goes out.
            EngineCmd::UpdateAnswer(a) => self.publish_update_result(&a.payload()),
            #[cfg(feature = "graphics-loss-test")]
            EngineCmd::TestPopup(payload) => {
                let topic = self.topics().popup_show();
                self.on_message(&topic, payload.as_bytes(), false);
            }
            EngineCmd::Shutdown { .. } => {}
        }
    }

    fn save_stats(&mut self) {
        match self.stats.to_json() {
            Ok(j) => {
                if let Err(e) = files::atomic_write(&self.stats_path(), j.as_bytes()) {
                    tracing::warn!(error = %e, "could not save statistics");
                } else {
                    self.stats_dirty = false;
                    self.last_save = Instant::now();
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not serialise statistics"),
        }
    }

    fn publish_state(&self, key: &str, payload: &str) {
        if let Some(conn) = self.conn.as_ref().filter(|c| c.connected)
            && let Err(e) = conn
                .client
                .publish(&conn.topics.state(key), payload.as_bytes(), true)
        {
            tracing::warn!(error = %e, "publish failed");
        }
    }

    /// On the tick: a new hour publishes the finished one (#59). After a failure the next
    /// try waits [`HOURLY_RETRY`]; a reconnect, a reset or a request still publish at once.
    fn publish_hourly_when_due(&mut self, now: Instant) {
        if let Some(n) = self.hourly_log.take_summary(now) {
            tracing::warn!(
                not_logged = n,
                "hourly statistics: more failed publishes in the last 10 minutes"
            );
        }
        let due = self.hourly_published != Some(hour_of(jiff::Timestamp::now()))
            && self.hourly_retry_at.is_none_or(|t| now >= t);
        if due {
            self.publish_hourly_at(None, now);
        }
    }

    /// A publish of the hourly statistics did not go out: wait before the next try on the
    /// tick, and log the 1st, 2nd, 4th, ... failure with a summary per window (#59).
    fn hourly_failed(&mut self, now: Instant, reason: &str) {
        self.hourly_retry_at = Some(now + HOURLY_RETRY);
        self.hourly_failures = self.hourly_failures.saturating_add(1);
        if self.hourly_log.note(now) {
            tracing::warn!(
                reason,
                failures = self.hourly_failures,
                "hourly statistics not sent; retrying in a minute"
            );
        }
    }

    /// Publishes the hourly statistics (#59): the whole window, or from `since` (an hour
    /// number) when the companion asked for that. Retained, so the companion finds the last
    /// answer after a restart; `from` says what it covers.
    fn publish_hourly(&mut self, since: Option<i64>) {
        self.publish_hourly_at(since, Instant::now());
    }

    fn publish_hourly_at(&mut self, since: Option<i64>, now: Instant) {
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        let now_hour = hour_of(jiff::Timestamp::now());
        let (from, to) = backfill::window(now_hour, since);
        let payload = backfill::hourly_payload(&self.stats, from, to);
        if payload.len() > backfill::MAX_HOURLY_PAYLOAD {
            // Cannot happen with the clamped values in `Stats`; never send it anyway.
            self.hourly_failed(now, "too large");
            return;
        }
        match conn
            .client
            .publish(&conn.topics.stats_hourly(), payload.as_bytes(), true)
        {
            Ok(()) => {
                if since.is_none() {
                    self.hourly_published = Some(now_hour);
                }
                if self.hourly_failures > 0 {
                    tracing::info!(
                        failures = self.hourly_failures,
                        "hourly statistics sent again"
                    );
                }
                self.hourly_retry_at = None;
                self.hourly_failures = 0;
            }
            Err(e) => {
                tracing::debug!(error = %e, "hourly statistics publish failed");
                self.hourly_failed(now, "the publish could not be queued");
            }
        }
    }

    fn publish_stats_if_changed(&mut self, force: bool) {
        let today = jiff::ZonedDateTime::now().date();
        let summary = self.stats.summary(today);
        if !force && self.last_summary.as_ref() == Some(&summary) {
            return;
        }
        self.publish_stats(&summary);
        let s2 = summary.clone();
        self.shared.update(|u| u.summary = s2);
        self.last_summary = Some(summary);
    }

    fn publish_stats(&self, summary: &Summary) {
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        for (key, payload) in stats_payloads(summary) {
            let _ = conn
                .client
                .publish(&conn.topics.state(key), payload.as_bytes(), true);
        }
        let _ = conn.client.publish(
            &conn.topics.attributes("meeting_minutes_today"),
            history_payload(summary).as_bytes(),
            true,
        );
    }

    fn republish_signals(&self) {
        let snap = self.published.snapshot();
        for key in SIGNAL_KEYS {
            if let Some(p) = self.state_payload(&snap, key) {
                self.publish_state(key, &p);
            }
        }
    }

    /// The retained state of a signal: its payload, or empty (cleared) for
    /// `screen_sharing` while the user has it off (#3). Republished with the others on
    /// every full evaluation, so a clear that did not go out is sent again.
    fn state_payload(&self, snap: &Derived, key: &str) -> Option<Cow<'static, str>> {
        if key == discovery::SCREEN_SHARING && !self.settings.screen_sharing {
            return Some(Cow::Borrowed(""));
        }
        signal_payload(snap, key)
    }

    /// The optional entities as the settings have them (#5, #3).
    fn optional(&self) -> discovery::Optional {
        discovery::Optional {
            idle_minutes: self.settings.idle_minutes,
            screen_sharing: self.settings.screen_sharing,
        }
    }

    /// Availability, discovery and every state: on (re)connect and on HA's birth message.
    fn publish_everything(&mut self) {
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        // With `ha_discovery` off this clears our configs at every connect: idempotent, and
        // it also catches a change made while the app was offline (#70).
        self.publish_discovery();
        self.publish_info();
        let _ = conn
            .client
            .publish(&conn.topics.availability(), b"online", true);
        self.republish_signals();
        self.publish_stats_if_changed(true);
        self.publish_timing_if_changed(true);
        self.update_log_health(Instant::now(), true);
        self.publish_hourly(None);
        self.publish_settings_state();
        self.publish_meeting(true);
        self.publish_audio_attributes(true);
        self.update_idle(true);
    }

    /// The retained `info`: what this app is and which entities and capabilities it has.
    fn publish_info(&self) {
        let info = discovery::info_payload(
            &self.topics(),
            &self.cfg.machine_name,
            self.settings.installation(),
            self.update_requests.is_some(),
            self.optional(),
        );
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().info(), info.clone()));
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            return;
        };
        if let Err(e) = conn
            .client
            .publish(&conn.topics.info(), info.as_bytes(), true)
        {
            tracing::warn!(error = %e, "info publish failed");
        }
    }

    /// The user turned the idle-minutes sensor on or off (#5): the discovery config and
    /// `info` follow at once, then the state (the current number, or cleared).
    fn idle_setting_changed(&mut self) {
        tracing::info!(on = self.settings.idle_minutes, "idle minutes sensor");
        self.publish_discovery();
        self.publish_info();
        self.update_idle(false);
    }

    /// The `idle_minutes` sensor (#5), on every tick. On: reads the minutes since the last
    /// input and publishes them when the number changed (so at most once a minute, plus at
    /// once when new input makes it 0), unreadable as `None`. Off: reads nothing and clears
    /// the retained state. `force` (after a connect) sends it even when unchanged. A failed
    /// publish is not marked as sent, so the next tick tries again.
    fn update_idle(&mut self, force: bool) {
        let reading = self
            .settings
            .idle_minutes
            .then(|| self.platform.idle_minutes());
        let state = IdleState::of(reading);
        if state != self.idle_state {
            self.idle_state = state;
            self.shared.update(|u| u.idle = state);
        }
        let payload = reading.map_or_else(String::new, idle::payload);
        if !force && self.idle_sent.as_deref() == Some(payload.as_str()) {
            return;
        }
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((
                self.topics().state(discovery::IDLE_MINUTES),
                payload.clone(),
            ));
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            // As in `publish_audio_attributes`: the recorder stands in for a publish in tests.
            #[cfg(test)]
            {
                self.idle_sent = Some(payload);
            }
            return;
        };
        match conn.client.publish(
            &conn.topics.state(discovery::IDLE_MINUTES),
            payload.as_bytes(),
            true,
        ) {
            Ok(()) => self.idle_sent = Some(payload),
            // Tried again on the next tick: debug, or it would log every second.
            Err(e) => tracing::debug!(error = %e, "idle minutes publish failed"),
        }
    }

    /// Publishes `audio_output/attributes` (#4) when it differs from what went out last, or
    /// always with `force` (after a connect). The device name only while the user turned
    /// `audio_device_name` on (off by default), otherwise `null`. A failed publish is not
    /// marked as sent, so the next tick or evaluation tries again (#106 review K1); only
    /// the first failure in a row is a warning, until a publish goes out (#107 point 2).
    fn publish_audio_attributes(&mut self, force: bool) {
        let on = self.settings.audio_device_name;
        let name = on.then(|| self.audio_name.get().clone()).flatten();
        if (on, &name) != (self.audio_name_shown.0, &self.audio_name_shown.1) {
            self.audio_name_shown = (on, name.clone());
            let shown = name.clone();
            self.shared.update(|u| {
                u.audio_name = shown;
                u.audio_name_sent = on;
            });
        }
        let payload = audiooutput::attributes_payload(name.as_deref());
        if !force && self.audio_attributes_sent.as_deref() == Some(payload.as_str()) {
            return;
        }
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().attributes("audio_output"), payload.clone()));
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            // As in `publish_meeting`: the recorder above stands in for a publish in tests.
            #[cfg(test)]
            {
                self.audio_attributes_sent = Some(payload);
            }
            return;
        };
        match conn.client.publish(
            &conn.topics.attributes("audio_output"),
            payload.as_bytes(),
            true,
        ) {
            Ok(()) => {
                self.audio_attributes_sent = Some(payload);
                self.audio_attributes_failing = false;
            }
            Err(e) if std::mem::replace(&mut self.audio_attributes_failing, true) => {
                tracing::debug!(error = %e, "audio output attributes publish failed again");
            }
            Err(e) => tracing::warn!(error = %e, "audio output attributes publish failed"),
        }
    }

    /// A `meeting` publish that failed is tried again on every tick (pre-release review L4);
    /// nothing happens once it went out.
    fn retry_meeting(&mut self) {
        if self.meeting_wanted.is_some() && self.meeting_wanted != self.meeting_sent {
            self.publish_meeting(false);
        }
    }

    /// Publishes the `meeting` topic (#59 part 4) when it changed, or always with `force`
    /// (after a connect, to replace whatever an earlier run left retained).
    ///
    /// While `in_meeting` is unknown (for example Teams' log cannot be read for a moment) the
    /// topic keeps its last payload and the meeting its start: unknown is not "no meeting"
    /// (pre-release review L3). Before anything is known, nothing is published.
    fn publish_meeting(&mut self, force: bool) {
        let snap = self.published.snapshot();
        match snap.in_meeting {
            Tri::On => {
                if self.meeting_since.is_none() {
                    self.meeting_since = Some(meeting::since(jiff::Timestamp::now()));
                }
                self.meeting_wanted = Some(meeting::payload(
                    self.meeting_since,
                    snap.video_on,
                    snap.teams_mic_muted,
                ));
            }
            Tri::Off => {
                self.meeting_since = None;
                self.meeting_wanted =
                    Some(meeting::payload(None, snap.video_on, snap.teams_mic_muted));
            }
            Tri::Unknown => {}
        }
        let Some(payload) = self.meeting_wanted.clone() else {
            return;
        };
        if !force && self.meeting_sent.as_deref() == Some(payload.as_str()) {
            return;
        }
        #[cfg(test)]
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((self.topics().meeting(), payload.clone()));
        }
        let Some(conn) = self.conn.as_ref().filter(|c| c.connected) else {
            // The tests have no broker: the recorder above stands in for a publish that
            // succeeded, so the check against a repeat is tested too.
            #[cfg(test)]
            {
                self.meeting_sent = Some(payload);
            }
            return;
        };
        match conn
            .client
            .publish(&conn.topics.meeting(), payload.as_bytes(), true)
        {
            Ok(()) => self.meeting_sent = Some(payload),
            Err(e) => {
                // Not marked as sent: the tick tries again (pre-release review L4).
                if self.meeting_log.note(Instant::now()) {
                    tracing::warn!(error = %e, "meeting publish failed; trying again");
                }
            }
        }
    }
}

/// Warnings that follow from the connection settings alone (also shown live in Settings).
pub fn connection_warnings(s: &Settings) -> Vec<Warning> {
    connection_warnings_for(s, false)
}

/// The retained topics Remove app data clears: every discovery config, every entity's state
/// and attributes, the info topic and availability (review M2, #49).
fn forget_topics(t: &Topics, pc_name: &str) -> Vec<String> {
    let mut v: Vec<String> = discovery::all_configs(t, pc_name)
        .into_iter()
        .map(|(topic, _)| topic)
        .collect();
    // The retained state and attributes of every entity: without their configs nothing
    // reads them any more, so they would linger on the broker (review, #49). Clearing a
    // topic that holds nothing is harmless.
    for e in discovery::ENTITIES {
        if e.component != discovery::Component::Notify {
            v.push(t.state(e.key));
            v.push(t.attributes(e.key));
        }
    }
    v.extend(t.extra_retained());
    v.push(t.info());
    v.push(t.availability());
    v
}

/// What to publish (retained) before a clean disconnect, which sends no last will. A normal
/// quit, or Remove app data while another PC shares the device id, marks availability
/// `offline`; otherwise Remove app data clears our retained topics (review F2).
/// Waits until the broker has acknowledged every queued publish, the connection drops,
/// or `deadline` passes. Returns true when the connection dropped (#56).
async fn wait_for_acks(
    client: &MqttClient,
    generation: u64,
    mqtt_rx: &mut MqttRx,
    deadline: tokio::time::Instant,
) -> bool {
    while client.counter().pending() > 0 {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let step = (now + ACK_POLL).min(deadline);
        match tokio::time::timeout_at(step, mqtt_rx.recv()).await {
            Ok(Some((g, MqttEvent::Closed | MqttEvent::Disconnected(_)))) if g == generation => {
                return true;
            }
            Ok(None) => return true,
            Ok(Some(_)) | Err(_) => {}
        }
    }
    false
}

fn offline_publishes(
    t: &Topics,
    pc_name: &str,
    forget: bool,
    shared_with_peer: bool,
) -> Vec<(String, &'static [u8])> {
    if forget && !shared_with_peer {
        // Empty retained payloads delete the retained messages on the broker.
        forget_topics(t, pc_name)
            .into_iter()
            .map(|topic| (topic, &b""[..]))
            .collect()
    } else if forget {
        vec![(t.availability(), &b"offline"[..])]
    } else {
        // A normal quit also ends the meeting summary: nothing updates it any more (#59).
        vec![(t.meeting(), &b""[..]), (t.availability(), &b"offline"[..])]
    }
}

/// Whether two gateway lists hold the same addresses, in any order.
fn same_gateways(a: &[String], b: &[String]) -> bool {
    let mut a: Vec<&str> = a.iter().map(String::as_str).collect();
    let mut b: Vec<&str> = b.iter().map(String::as_str).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

/// Like [`connection_warnings`]; `resolved_private` = the broker name was looked up and all
/// its addresses are private, so the name heuristic is overruled (#32).
pub fn connection_warnings_for(s: &Settings, resolved_private: bool) -> Vec<Warning> {
    let mut out = Vec::new();
    if s.transport.uses_tls() {
        if s.allow_self_signed {
            out.push(Warning::SelfSigned);
        }
        return out;
    }
    if !resolved_private && !netgate::is_private_host(&s.broker_host) {
        out.push(Warning::PlaintextPublic);
    }
    if !s.username.is_empty() || !s.password_protected.is_empty() {
        out.push(Warning::PlaintextCredentials);
    }
    if s.home_gateway_macs.is_empty() {
        out.push(Warning::PlaintextAnyNetwork);
    }
    out
}

/// Short reason for the combined plaintext log line, `None` for other warnings.
fn plaintext_reason(w: &Warning) -> Option<&'static str> {
    Some(match w {
        Warning::PlaintextPublic => "the broker is not on a private network",
        Warning::PlaintextCredentials => "a username or password is sent readable",
        Warning::PlaintextAnyNetwork => {
            "no home network set, so this also happens on other networks"
        }
        _ => return None,
    })
}

/// True for the warnings that are shown together as one "no encryption" callout.
pub fn is_plaintext(w: &Warning) -> bool {
    plaintext_reason(w).is_some()
}

fn remove_file_quietly(path: Option<&std::path::Path>) {
    if let Some(p) = path
        && let Err(e) = std::fs::remove_file(p)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(error = %e, "could not remove a toast image");
    }
}

fn read_limited(path: &str) -> Result<Vec<u8>, tls::TlsError> {
    let unreadable = |e: std::io::Error| tls::TlsError::CaFileUnreadable(e.to_string());
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if meta.len() > tls::MAX_CA_FILE as u64 {
        return Err(tls::TlsError::CaFileTooLarge);
    }
    std::fs::read(path).map_err(unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        raw: RawInputs,
        muted: bool,
        toasts: Vec<ToastContent>,
        rich: Vec<(u64, String, Duration)>,
        hidden: Vec<u64>,
        plain_hidden: usize,
        rich_fails: bool,
        audio_name: Option<String>,
        idle: Option<u32>,
        idle_reads: usize,
        /// The last `set_share_detection` (#3).
        share_detection: Option<bool>,
        /// `request_share_check` says a look is on its way (#3).
        share_check_ok: bool,
        share_checks: usize,
        /// Finished looks: every sample counts as one, unless `looks_frozen` (#3 review N1).
        looks: u64,
        looks_frozen: bool,
        /// The last `set_meeting_hint` (#3 review K1).
        meeting_hint: Option<bool>,
        /// Camera popups shown (#101), their closes, and what `popup_quiet` says.
        popups: Vec<(u64, PopupView)>,
        popups_hidden: Vec<u64>,
        /// Newer pictures for a popup: its serial and their size.
        popup_updates: Vec<(u64, usize, usize)>,
        /// What the buttons that left the popup open were told to show.
        popup_buttons: Vec<(u64, u8, popup::ButtonStatus)>,
        /// Home Assistant pages opened by a click.
        pages: Vec<String>,
        pages_in_app: Vec<bool>,
        popup_fails: bool,
        quiet: Option<bool>,
        /// How often `popup_quiet` was asked (#107 point 10).
        quiet_reads: usize,
    }

    impl Platform for Fake {
        fn sample(&mut self, _full: bool) -> RawInputs {
            if !self.looks_frozen {
                self.looks += 1;
            }
            let mut r = self.raw;
            r.system_mic_muted = Tri::from_bool(self.muted);
            r
        }
        fn set_system_mic_muted(&mut self, muted: bool) -> Result<(), PlatformError> {
            self.muted = muted;
            Ok(())
        }
        fn gateway_macs(&mut self) -> Result<Vec<String>, PlatformError> {
            Ok(vec!["aa:bb:cc:dd:ee:ff".into()])
        }
        fn show_toast(&mut self, c: &ToastContent) -> Result<(), PlatformError> {
            self.toasts.push(c.clone());
            Ok(())
        }
        fn show_rich_toast(
            &mut self,
            serial: u64,
            xml: &str,
            timeout: Duration,
        ) -> Result<(), PlatformError> {
            if self.rich_fails {
                return Err(PlatformError::Other("notifications are off".into()));
            }
            self.rich.push((serial, xml.to_owned(), timeout));
            Ok(())
        }
        fn hide_rich_toast(&mut self, serial: u64) {
            self.hidden.push(serial);
        }
        fn hide_plain_toasts(&mut self) {
            self.plain_hidden += 1;
        }
        fn unprotect(&self, b: &[u8]) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
            Ok(Zeroizing::new(b.to_vec()))
        }
        fn limitations(&self) -> Vec<(Feature, LimitReason)> {
            vec![]
        }
        fn audio_output_name(&self) -> Option<String> {
            self.audio_name.clone()
        }
        fn idle_minutes(&mut self) -> Option<u32> {
            self.idle_reads += 1;
            self.idle
        }
        fn set_share_detection(&mut self, on: bool) {
            self.share_detection = Some(on);
        }
        fn request_share_check(&mut self) -> bool {
            self.share_checks += 1;
            self.share_check_ok
        }
        fn share_looks(&self) -> u64 {
            self.looks
        }
        fn set_meeting_hint(&mut self, in_meeting: bool) {
            self.meeting_hint = Some(in_meeting);
        }
        fn show_popup(&mut self, serial: u64, view: PopupView) -> Result<(), PlatformError> {
            if self.popup_fails {
                return Err(PlatformError::Other("no window".into()));
            }
            self.popups.push((serial, view));
            Ok(())
        }
        fn update_popup(&mut self, serial: u64, image: PopupImage) {
            self.popup_updates.push((serial, image.width, image.height));
        }
        fn set_popup_button(&mut self, serial: u64, button: u8, status: popup::ButtonStatus) {
            self.popup_buttons.push((serial, button, status));
        }
        fn hide_popup(&mut self, serial: u64) {
            self.popups_hidden.push(serial);
        }
        fn open_page(&mut self, page: &HaPage, in_app: bool) {
            self.pages.push(page.as_str().to_owned());
            self.pages_in_app.push(in_app);
        }
        fn popup_quiet(&mut self) -> Option<bool> {
            self.quiet_reads += 1;
            self.quiet
        }
    }

    fn engine() -> Engine<Fake> {
        let cfg = EngineConfig {
            data_dir: std::env::temp_dir().join(format!("thl-engine-{}", std::process::id())),
            machine_name: "TEST-PC".into(),
            teams_log_dir: None,
            windows_dutch: false,
        };
        let _ = std::fs::create_dir_all(&cfg.data_dir);
        Engine::new(
            cfg,
            Fake::default(),
            Arc::new(Shared::default()),
            Settings::default(),
            Stats::default(),
        )
        .0
    }

    /// #4: the kind of the playback device is debounced and published as `audio_output`;
    /// its name goes out as the attribute `device_name`, only on a change, and only after
    /// the user turned `audio_device_name` on: by default it is `null`.
    #[test]
    fn audio_output_and_its_name() {
        assert!(
            !Settings::default().audio_device_name,
            "the name is off by default"
        );
        let mut e = engine();
        let attributes = e.topics().attributes("audio_output");
        let sent_attributes = |e: &Engine<Fake>| -> Vec<String> {
            e.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| *t == attributes)
                .map(|(_, p)| p.clone())
                .collect()
        };
        e.platform.raw.audio_output = AudioOutput::Headset;
        e.platform.audio_name = Some("Headset (Jabra)".into());
        let t0 = Instant::now();
        e.sample(false, t0);
        assert_eq!(e.published.snapshot().audio_output, AudioOutput::Unknown);
        e.sample(false, t0 + DEBOUNCE);
        assert_eq!(e.published.snapshot().audio_output, AudioOutput::Headset);
        assert_eq!(
            e.shared.snapshot().derived.audio_output,
            AudioOutput::Headset
        );
        assert_eq!(
            signal_payload(&e.published.snapshot(), "audio_output").as_deref(),
            Some("headset")
        );
        // By default only the kind: the attribute is `null`, once.
        assert_eq!(sent_attributes(&e), [r#"{"device_name":null}"#]);
        assert_eq!(e.shared.snapshot().audio_name, None);
        assert!(!e.shared.snapshot().audio_name_sent);
        // The user turns the name on.
        e.settings.audio_device_name = true;
        e.publish_audio_attributes(false);
        assert!(e.shared.snapshot().audio_name_sent);
        assert_eq!(
            sent_attributes(&e).last().unwrap(),
            r#"{"device_name":"Headset (Jabra)"}"#
        );
        // The window shows the name that goes out.
        assert_eq!(
            e.shared.snapshot().audio_name.as_deref(),
            Some("Headset (Jabra)")
        );
        // The same name again: nothing new goes out.
        e.sample(false, t0 + DEBOUNCE * 2);
        assert_eq!(sent_attributes(&e).len(), 2);
        // Switched to the speakers: the kind and the name follow, the name debounced like
        // the kind.
        e.platform.raw.audio_output = AudioOutput::Speakers;
        e.platform.audio_name = Some("Speakers (Realtek)".into());
        e.sample(false, t0 + DEBOUNCE * 3);
        assert_eq!(sent_attributes(&e).len(), 2, "debounced like the kind");
        e.sample(false, t0 + DEBOUNCE * 4);
        assert_eq!(e.published.snapshot().audio_output, AudioOutput::Speakers);
        assert_eq!(
            sent_attributes(&e).last().unwrap(),
            r#"{"device_name":"Speakers (Realtek)"}"#
        );
        // The user turns the name off again: `null`, and the kind stays.
        e.settings.audio_device_name = false;
        e.publish_audio_attributes(false);
        assert_eq!(
            sent_attributes(&e).last().unwrap(),
            r#"{"device_name":null}"#
        );
        assert_eq!(e.shared.snapshot().audio_name, None);
        e.platform.audio_name = Some("Other name".into());
        e.sample(false, t0 + DEBOUNCE * 5);
        e.sample(false, t0 + DEBOUNCE * 6);
        assert_eq!(sent_attributes(&e).len(), 4, "still null: nothing new");
        assert_eq!(e.published.snapshot().audio_output, AudioOutput::Speakers);
        // A device that cannot be read is `unknown`, not the last kind (after the debounce).
        e.platform.raw.audio_output = AudioOutput::Unknown;
        e.sample(false, t0 + DEBOUNCE * 7);
        e.sample(false, t0 + DEBOUNCE * 8);
        assert_eq!(
            signal_payload(&e.published.snapshot(), "audio_output").as_deref(),
            Some("unknown")
        );
    }

    /// #106 review K1: the `null` after the user turned the name off must reach the broker
    /// even when its first publish fails; the next evaluation (each tick, each sample)
    /// sends it again, once.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_audio_attributes_publish_is_retried() {
        let mut e = engine();
        e.settings.audio_device_name = true;
        e.platform.raw.audio_output = AudioOutput::Headset;
        e.platform.audio_name = Some("Headset (Jabra)".into());
        let t0 = Instant::now();
        e.sample(false, t0);
        e.sample(false, t0 + DEBOUNCE);
        let named = r#"{"device_name":"Headset (Jabra)"}"#;
        let null = r#"{"device_name":null}"#;
        assert_eq!(e.audio_attributes_sent.as_deref(), Some(named));
        // Its event loop is gone: publishes fail to queue. The user turns the name off.
        e.conn = Some(idle_connection(&e, 1));
        e.settings.audio_device_name = false;
        e.publish_audio_attributes(false);
        assert_eq!(e.audio_attributes_sent.as_deref(), Some(named), "not sent");
        assert!(
            e.audio_attributes_failing,
            "the first failure is the warning"
        );
        e.sample(false, t0 + DEBOUNCE * 2);
        assert_eq!(e.audio_attributes_sent.as_deref(), Some(named), "still not");
        assert!(e.audio_attributes_failing, "later failures: debug only");
        // The broker takes publishes again: the next evaluation sends the `null`.
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        let (client, _eventloop) = rumqttc::AsyncClient::new(opts, 8);
        let mut conn = idle_connection(&e, 2);
        conn.client = MqttClient::v4(client);
        e.conn = Some(conn);
        e.sample(false, t0 + DEBOUNCE * 3);
        assert_eq!(e.audio_attributes_sent.as_deref(), Some(null));
        assert!(
            !e.audio_attributes_failing,
            "a publish went out: the next failure warns again"
        );
        let attributes = e.topics().attributes("audio_output");
        let count = |e: &Engine<Fake>| {
            e.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, p)| *t == attributes && p == null)
                .count()
        };
        let tries = count(&e);
        e.sample(false, t0 + DEBOUNCE * 4);
        assert_eq!(count(&e), tries, "once it went out, nothing more");
    }

    /// #3: an engine in a call, with room for every toast; the rate limits themselves are
    /// tested elsewhere.
    fn sharing_engine() -> Engine<Fake> {
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.platform.raw = RawInputs {
            teams_running: Tri::On,
            teams_capture_active: Tri::On,
            teams_render_active: Tri::On,
            teams_camera_in_use: Tri::Off,
            ..RawInputs::default()
        };
        e
    }

    /// #3: what the Teams window says, read in one sample at `now`.
    fn window_says(e: &mut Engine<Fake>, sharing: Option<bool>, now: Instant) {
        e.platform.raw.teams_ui_sharing = sharing;
        e.sample(false, now);
    }

    fn rich(e: &mut Engine<Fake>, id: &str, timeout: u64) {
        let t = e.topics();
        let p = format!(r#"{{"id":"{id}","message":"Door","timeout":{timeout}}}"#);
        e.on_message(&t.toast_rich(), p.as_bytes(), false);
    }

    fn plain(e: &mut Engine<Fake>, text: &str) {
        let t = e.topics();
        e.on_message(&t.toast_command(), text.as_bytes(), false);
    }

    /// #3: `screen_sharing` is debounced like the other signals and published as a binary
    /// sensor; turned off, the platform stops looking, the state is cleared, `info` drops
    /// the key and the Sensors page says not sent.
    #[test]
    fn screen_sharing_is_published_and_can_be_turned_off() {
        assert!(Settings::default().screen_sharing, "on by default");
        assert_eq!(
            Settings::default().sharing_toasts,
            screenshare::SharingToasts::Queue
        );
        let mut e = sharing_engine();
        assert_eq!(e.platform.share_detection, Some(true));
        let t0 = Instant::now();
        window_says(&mut e, Some(true), t0);
        assert_eq!(e.published.snapshot().screen_sharing, Tri::Unknown);
        window_says(&mut e, Some(true), t0 + DEBOUNCE);
        let snap = e.published.snapshot();
        assert_eq!(snap.screen_sharing, Tri::On);
        assert_eq!(
            e.state_payload(&snap, "screen_sharing").as_deref(),
            Some("ON")
        );
        assert_eq!(e.shared.snapshot().sharing, SharingState::Detected(Tri::On));
        // The end needs 5 s of "not sharing" (#3 review K5a), then the debounce.
        let s = Duration::from_secs;
        window_says(&mut e, Some(false), t0 + s(4));
        window_says(&mut e, Some(false), t0 + s(6));
        assert_eq!(e.published.snapshot().screen_sharing, Tri::On);
        window_says(&mut e, Some(false), t0 + s(9));
        window_says(&mut e, Some(false), t0 + s(11));
        assert_eq!(e.published.snapshot().screen_sharing, Tri::Off);
        // In a call without an answer from the window: unknown, never off.
        window_says(&mut e, None, t0 + s(12));
        window_says(&mut e, None, t0 + s(14));
        assert_eq!(e.published.snapshot().screen_sharing, Tri::Unknown);

        e.settings.screen_sharing = false;
        e.sharing_setting_changed();
        assert_eq!(e.platform.share_detection, Some(false));
        let snap = e.published.snapshot();
        assert_eq!(
            e.state_payload(&snap, "screen_sharing").as_deref(),
            Some(""),
            "cleared"
        );
        assert_eq!(e.shared.snapshot().sharing, SharingState::Off);
        let info = e.topics().info();
        let last_info = e
            .sent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(t, _)| *t == info)
            .map(|(_, p)| p.clone())
            .unwrap();
        assert!(!last_info.contains("\"screen_sharing\""));
        // Off: even a reading that says sharing changes nothing.
        window_says(&mut e, Some(true), t0 + s(16));
        window_says(&mut e, Some(true), t0 + s(18));
        assert_eq!(e.published.snapshot().screen_sharing, Tri::Unknown);

        e.settings.screen_sharing = true;
        e.sharing_setting_changed();
        assert_eq!(e.platform.share_detection, Some(true));
        let last_info = e
            .sent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(t, _)| *t == info)
            .map(|(_, p)| p.clone())
            .unwrap();
        assert!(last_info.contains("\"screen_sharing\""));
    }

    /// #3, queue: while sharing, plain and rich toasts wait; once sharing ends they are
    /// shown in order, a rich one with the time it has left.
    #[test]
    fn toasts_wait_while_sharing_and_follow_afterwards() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        window_says(&mut e, Some(true), t0);
        plain(&mut e, "hello");
        rich(&mut e, "door", 30);
        assert_eq!(e.platform.toasts.len(), 0);
        assert_eq!(e.platform.rich.len(), 0);
        assert_eq!(e.held.len(), 2);
        assert_eq!(e.toast_answers().len(), 0, "no answer yet");
        assert!(e.watch_toasts_on_screen(t0), "held: look often for the end");
        // Still sharing on the tick: still waiting.
        e.release_held(t0 + Duration::from_secs(1));
        assert_eq!(e.held.len(), 2);
        // Sharing ends: one look is not enough, 5 s of "not sharing" is.
        let t1 = t0 + Duration::from_secs(8);
        window_says(&mut e, Some(false), t1);
        e.release_held(t1);
        assert_eq!(e.held.len(), 2, "not yet confirmed");
        assert!(e.watch_toasts_on_screen(t1));
        let t1 = t1 + screenshare::OFF_CONFIRM;
        window_says(&mut e, Some(false), t1);
        e.release_held(t1);
        assert!(e.held.is_empty());
        assert_eq!(e.platform.toasts.len(), 1);
        assert_eq!(e.platform.rich.len(), 1);
        let timeout = e.platform.rich[0].2;
        assert!(timeout <= Duration::from_secs(21), "{timeout:?}");
        assert!(timeout >= Duration::from_secs(15), "{timeout:?}");
        // It answers like any shown toast.
        let serial = e.platform.rich[0].0;
        e.on_rich_toast(serial, Outcome::Dismissed);
        assert_eq!(e.toast_answers(), ["door:dismissed"]);
    }

    /// #3 review K5a: held toasts follow only after the window said "not sharing" for 5 s
    /// without a break and in two looks; one look that misses the button, or the same
    /// answer read again, does not let them go.
    #[test]
    fn toasts_wait_for_a_confirmed_end() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let at = |e: &mut Engine<Fake>, v: Option<bool>, t: u64| {
            window_says(e, v, t0 + s(t));
            e.release_held(t0 + s(t));
        };
        at(&mut e, Some(true), 0);
        plain(&mut e, "hello");
        at(&mut e, Some(false), 2);
        assert_eq!(e.held.len(), 1, "one look said off");
        at(&mut e, Some(true), 4);
        at(&mut e, Some(false), 6);
        // The same answer, read again (no new look): not two looks, however long.
        e.platform.looks_frozen = true;
        at(&mut e, Some(false), 10);
        assert_eq!(e.held.len(), 1, "4 s off");
        at(&mut e, Some(false), 20);
        assert_eq!(e.held.len(), 1, "one look");
        e.platform.looks_frozen = false;
        at(&mut e, Some(false), 22);
        assert_eq!(e.held.len(), 0);
        assert_eq!(e.platform.toasts.len(), 1);
    }

    /// #3 review K5b: an unknown state after sharing was seen in this call keeps toasts
    /// held and the sensor on, until a confirmed "not sharing" or the end of the call.
    #[test]
    fn unknown_after_sharing_keeps_toasts_held() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        let s = Duration::from_secs;
        window_says(&mut e, Some(true), t0);
        window_says(&mut e, Some(true), t0 + s(2));
        plain(&mut e, "hello");
        rich(&mut e, "door", 300);
        for t in [4, 6, 20, 40] {
            window_says(&mut e, None, t0 + s(t));
            e.release_held(t0 + s(t));
        }
        assert_eq!(e.held.len(), 2);
        assert_eq!(e.sharing_now, Tri::On);
        assert_eq!(e.published.snapshot().screen_sharing, Tri::On);
        window_says(&mut e, Some(false), t0 + s(42));
        window_says(&mut e, Some(false), t0 + s(47));
        e.release_held(t0 + s(47));
        assert!(e.held.is_empty());
        assert_eq!(e.platform.rich.len(), 1);

        // The call ends (Teams stops): released once that held for 5 s (#107 point 7).
        let mut e = sharing_engine();
        window_says(&mut e, Some(true), t0);
        plain(&mut e, "hello");
        window_says(&mut e, None, t0 + s(2));
        e.platform.raw.teams_running = Tri::Off;
        window_says(&mut e, None, t0 + s(4));
        e.release_held(t0 + s(4));
        assert_eq!(e.held.len(), 1, "the end of the call is not confirmed yet");
        window_says(&mut e, None, t0 + s(9));
        e.release_held(t0 + s(9));
        assert!(e.held.is_empty());
        assert_eq!(e.platform.toasts.len(), 1);
    }

    /// #107 point 7: one short "no call" blip of the raw `in_meeting` while sharing was
    /// seen keeps toasts held; the share goes on.
    #[test]
    fn a_short_blip_of_the_call_keeps_toasts_held() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        let s = Duration::from_secs;
        window_says(&mut e, Some(true), t0);
        window_says(&mut e, Some(true), t0 + s(2));
        plain(&mut e, "hello");
        // No audio session for one sample: the raw meeting state says no call.
        e.platform.raw.teams_capture_active = Tri::Off;
        e.platform.raw.teams_render_active = Tri::Off;
        window_says(&mut e, None, t0 + s(4));
        assert_eq!(e.platform.meeting_hint, Some(false), "the blip is seen");
        e.release_held(t0 + s(4));
        assert_eq!(e.held.len(), 1);
        assert_eq!(e.sharing_now, Tri::On);
        // The call is back; the window is not read yet.
        e.platform.raw.teams_capture_active = Tri::On;
        e.platform.raw.teams_render_active = Tri::On;
        for t in [6, 8, 12] {
            window_says(&mut e, None, t0 + s(t));
            e.release_held(t0 + s(t));
        }
        assert_eq!(e.held.len(), 1);
        assert_eq!(e.sharing_now, Tri::On);
        assert_eq!(e.platform.toasts.len(), 0);
    }

    /// #3 review K1: a call known only from the Teams log (joined without audio) also
    /// makes the platform look for sharing.
    #[test]
    fn a_call_from_the_log_alone_is_watched() {
        let mut e = sharing_engine();
        e.platform.raw.teams_capture_active = Tri::Off;
        e.sample(false, Instant::now());
        assert_eq!(e.platform.meeting_hint, Some(false));
        e.log_state.active_calls = 1;
        e.sample(false, Instant::now());
        assert_eq!(e.platform.meeting_hint, Some(true));
        e.platform.raw.teams_ui_sharing = Some(true);
        e.sample(false, Instant::now());
        assert_eq!(e.sharing_now, Tri::On);
    }

    /// #3 review K2: of more than 5 held rich toasts, 5 are shown when sharing ends; the
    /// rest stays queued and follows as answers come in. A released toast that cannot be
    /// shown is answered outside the answer rate limit.
    #[test]
    fn held_rich_toasts_follow_as_room_comes() {
        let mut e = sharing_engine();
        e.answer_limit = TokenBucket::new(1, Duration::from_secs(3600));
        let t0 = Instant::now();
        assert!(e.answer_limit.try_take(t0), "used up");
        let s = Duration::from_secs;
        window_says(&mut e, Some(true), t0);
        for i in 0..7 {
            rich(&mut e, &format!("r{i}"), 300);
        }
        assert_eq!(e.held.len(), 7);
        window_says(&mut e, Some(false), t0 + s(2));
        window_says(&mut e, Some(false), t0 + s(7));
        e.release_held(t0 + s(7));
        assert_eq!(e.platform.rich.len(), richtoast::MAX_PENDING);
        assert_eq!(e.held.len(), 2, "the rest waits");
        assert_eq!(e.toast_answers().len(), 0, "nothing lost");
        e.release_held(t0 + s(8));
        assert_eq!(e.held.len(), 2);
        // An answer makes room for one more, in order.
        let serial = e.platform.rich[0].0;
        e.on_rich_toast(serial, Outcome::Dismissed);
        e.release_held(t0 + s(9));
        assert_eq!(e.platform.rich.len(), 6);
        assert_eq!(e.held.len(), 1);
        // The last one cannot be shown (notifications off): still answered, although
        // the answer rate limit is used up.
        e.platform.rich_fails = true;
        let serial = e.platform.rich[1].0;
        e.on_rich_toast(serial, Outcome::Dismissed);
        e.release_held(t0 + s(10));
        assert!(e.held.is_empty());
        assert_eq!(
            e.toast_answers(),
            ["r0:dismissed", "r1:dismissed", "r6:suppressed"]
        );
    }

    /// Every `elapsed_ms` published on `toast/result` so far.
    fn toast_elapsed(e: &Engine<Fake>) -> Vec<u64> {
        let topic = e.topics().toast_result();
        let sent = e.sent.lock().unwrap();
        let answers = sent.iter().filter(|(t, _)| *t == topic);
        answers
            .filter_map(|(_, p)| {
                serde_json::from_str::<serde_json::Value>(p).unwrap()["elapsed_ms"].as_u64()
            })
            .collect()
    }

    /// #145: a click says how long after the request it was made, as Windows reported it:
    /// also when the engine gets to it much later. A wait in the notification centre, or a
    /// sleep of the PC (the clock runs on), is part of that time.
    #[tokio::test(flavor = "current_thread")]
    async fn a_toast_click_says_how_old_its_request_is() {
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        let click = |e: &mut Engine<Fake>, button, ms| {
            rich(e, "door", 300);
            let serial = e.platform.rich.last().unwrap().0;
            let at = e.rich.received("door").unwrap() + Duration::from_millis(ms);
            e.on_rich_toast_at(serial, Outcome::Activated(button), at);
        };
        click(&mut e, None, 4200);
        // From the notification centre, just before the toast is taken away.
        click(&mut e, None, 299_001);
        // An index that no button has: a click on the toast itself.
        click(&mut e, Some(2), 7);
        assert_eq!(toast_elapsed(&e), [4200, 299_001, 7]);
        // The clock never gives a negative time.
        rich(&mut e, "door", 300);
        let serial = e.platform.rich.last().unwrap().0;
        let before = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
        e.on_rich_toast_at(serial, Outcome::Activated(None), before);
        assert_eq!(toast_elapsed(&e).last(), Some(&0));
        // The moment Windows reported it counts, not when the engine gets to it.
        rich(&mut e, "door", 300);
        let event = PlatformEvent::RichToast {
            serial: e.platform.rich.last().unwrap().0,
            outcome: Outcome::Activated(None),
            at: e.rich.received("door").unwrap() + Duration::from_secs(50),
        };
        let (_tx, mut rx) = mqtt::channel();
        e.on_platform(event, &mut rx).await;
        assert_eq!(toast_elapsed(&e).last(), Some(&50_000));
        // No click, no time; and a toast of before a restart of the app is not known here.
        rich(&mut e, "door", 300);
        let serial = e.platform.rich.last().unwrap().0;
        e.on_rich_toast_at(serial, Outcome::Dismissed, Instant::now());
        e.on_rich_toast_at(serial + 9, Outcome::Activated(None), Instant::now());
        assert_eq!(toast_elapsed(&e).len(), 5);
        assert_eq!(e.toast_answers().len(), 6);
    }

    /// #145 with #3: the time a toast was held back while the screen was shared counts as
    /// waiting, so the click is not taken for a late one.
    #[test]
    fn a_held_toast_counts_from_its_request() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        let s = Duration::from_secs;
        window_says(&mut e, Some(true), t0);
        rich(&mut e, "door", 300);
        let received = Instant::now();
        window_says(&mut e, Some(false), t0 + s(120));
        window_says(&mut e, Some(false), t0 + s(125));
        e.release_held(t0 + s(125));
        let serial = e.platform.rich[0].0;
        e.on_rich_toast_at(serial, Outcome::Activated(None), received + s(130));
        let [ms] = toast_elapsed(&e)[..] else {
            panic!("one click")
        };
        assert!((130_000..131_000).contains(&ms), "{ms}");
    }

    /// #3, drop: nothing is shown; a rich toast is answered `suppressed` at once.
    #[test]
    fn drop_mode_drops_and_answers() {
        let mut e = sharing_engine();
        e.settings.sharing_toasts = screenshare::SharingToasts::Drop;
        let t0 = Instant::now();
        window_says(&mut e, Some(true), t0);
        plain(&mut e, "hello");
        rich(&mut e, "door", 30);
        assert!(e.held.is_empty());
        assert_eq!(e.platform.toasts.len(), 0);
        assert_eq!(e.platform.rich.len(), 0);
        assert_eq!(e.toast_answers(), ["door:suppressed"]);
        // After sharing, a new toast shows again.
        window_says(&mut e, Some(false), t0 + Duration::from_secs(2));
        window_says(&mut e, Some(false), t0 + Duration::from_secs(7));
        plain(&mut e, "later");
        assert_eq!(e.platform.toasts.len(), 1);
    }

    /// #3: a held toast that is no longer current is not shown: a rich one is answered
    /// `suppressed` after its own timeout, a plain one goes after 60 s; a rich toast with
    /// less than 5 s left is not shown either.
    #[test]
    fn held_toasts_expire() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        window_says(&mut e, Some(true), t0);
        rich(&mut e, "short", 10);
        rich(&mut e, "long", 30);
        plain(&mut e, "hello");
        e.release_held(t0 + Duration::from_secs(11));
        assert_eq!(e.toast_answers(), ["short:suppressed"]);
        assert_eq!(e.held.len(), 2);
        // Sharing ends with 3 s left for "long": too little, `suppressed`.
        let late = t0 + Duration::from_secs(27);
        window_says(&mut e, Some(false), t0 + Duration::from_secs(22));
        window_says(&mut e, Some(false), late);
        e.release_held(late);
        assert_eq!(e.toast_answers(), ["short:suppressed", "long:suppressed"]);
        assert_eq!(e.platform.rich.len(), 0);
        // The plain toast is still current (60 s).
        assert_eq!(e.platform.toasts.len(), 1);

        let mut e = sharing_engine();
        window_says(&mut e, Some(true), t0);
        plain(&mut e, "old");
        e.release_held(t0 + screenshare::PLAIN_TTL + Duration::from_secs(1));
        assert!(e.held.is_empty());
        assert_eq!(e.platform.toasts.len(), 0);
    }

    /// #3: at most 10 toasts wait; the oldest is pushed out and answered `suppressed`.
    #[test]
    fn the_queue_is_bounded() {
        let mut e = sharing_engine();
        window_says(&mut e, Some(true), Instant::now());
        for i in 0..=screenshare::QUEUE_MAX {
            rich(&mut e, &format!("r{i}"), 300);
        }
        assert_eq!(e.held.len(), screenshare::QUEUE_MAX);
        assert_eq!(e.toast_answers(), ["r0:suppressed"]);
        // A held id is still waiting: the same id again is a duplicate.
        rich(&mut e, "r5", 300);
        assert_eq!(e.toast_answers().last().unwrap(), "r5:duplicate");
        // Stopping answers every held toast.
        e.end_rich_toasts();
        assert_eq!(e.toast_answers().len(), 2 + screenshare::QUEUE_MAX);
        assert!(
            e.toast_answers()
                .iter()
                .skip(2)
                .all(|a| a.ends_with(":suppressed"))
        );
        assert!(e.held.is_empty());
    }

    /// #3: fail-open. In a call with an unknown state (the window says nothing) and no
    /// fresh look possible, a toast is shown at once; with the detection off too.
    #[test]
    fn unknown_or_off_shows_toasts() {
        let mut e = sharing_engine();
        window_says(&mut e, None, Instant::now());
        assert_eq!(e.sharing_now, Tri::Unknown);
        plain(&mut e, "hello");
        rich(&mut e, "door", 30);
        assert_eq!(e.platform.toasts.len(), 1);
        assert_eq!(e.platform.rich.len(), 1);

        let mut e = sharing_engine();
        e.settings.screen_sharing = false;
        e.sharing_setting_changed();
        e.platform.share_check_ok = true;
        window_says(&mut e, Some(true), Instant::now());
        plain(&mut e, "hello");
        rich(&mut e, "door", 30);
        assert_eq!(e.platform.toasts.len(), 1);
        assert_eq!(e.platform.rich.len(), 1);
        assert_eq!(e.platform.share_checks, 0, "off: no look");
    }

    /// #3: during a call a toast first waits for a fresh look at the Teams window (at most
    /// 3 s); it is shown when that finds no sharing, and held or dropped when it does.
    #[test]
    fn a_toast_in_a_call_waits_for_a_fresh_look() {
        for (found, mode) in [
            (false, screenshare::SharingToasts::Queue),
            (true, screenshare::SharingToasts::Queue),
            (true, screenshare::SharingToasts::Drop),
        ] {
            let mut e = sharing_engine();
            e.settings.sharing_toasts = mode;
            e.platform.share_check_ok = true;
            let t0 = Instant::now();
            window_says(&mut e, Some(false), t0);
            rich(&mut e, "door", 30);
            plain(&mut e, "hello");
            assert_eq!(e.platform.share_checks, 1, "one look for both");
            assert_eq!(e.held.len(), 2);
            e.release_held(t0 + Duration::from_secs(1));
            assert_eq!(e.held.len(), 2, "waits for the look");
            // #3 review N1: decided as soon as the look is in, not after the full 3 s.
            let after = t0 + Duration::from_secs(1);
            window_says(&mut e, Some(found), after);
            e.release_held(after);
            match (found, mode) {
                (false, _) => {
                    assert_eq!(e.platform.rich.len(), 1);
                    assert_eq!(e.platform.toasts.len(), 1);
                    assert_eq!(e.toast_answers().len(), 0);
                }
                (true, screenshare::SharingToasts::Queue) => {
                    assert_eq!(e.held.len(), 2);
                    assert_eq!(e.platform.rich.len(), 0);
                }
                (true, screenshare::SharingToasts::Drop) => {
                    assert!(e.held.is_empty());
                    assert_eq!(e.platform.toasts.len(), 0);
                    assert_eq!(e.toast_answers(), ["door:suppressed"]);
                }
            }
        }

        // A look that does not come in: the toast waits the full 3 s, then is shown.
        let mut e = sharing_engine();
        e.platform.share_check_ok = true;
        let t0 = Instant::now();
        window_says(&mut e, Some(false), t0);
        e.platform.looks_frozen = true;
        plain(&mut e, "hello");
        window_says(&mut e, Some(false), t0 + Duration::from_secs(2));
        e.release_held(t0 + Duration::from_secs(2));
        assert_eq!(e.held.len(), 1);
        e.release_held(t0 + screenshare::CHECK_WAIT + Duration::from_secs(1));
        assert_eq!(e.platform.toasts.len(), 1);
    }

    /// #3: when sharing begins, this app's toasts leave the screen; a rich one is answered
    /// `suppressed`. While a toast may be on screen the window is looked at more often.
    #[test]
    fn sharing_hides_toasts_on_screen() {
        let mut e = sharing_engine();
        let t0 = Instant::now();
        window_says(&mut e, Some(false), t0);
        rich(&mut e, "door", 30);
        plain(&mut e, "hello");
        let serial = e.platform.rich[0].0;
        assert!(e.watch_toasts_on_screen(t0));
        assert!(!e.watch_toasts_on_screen(t0 + screenshare::RICH_ON_SCREEN + DEBOUNCE));
        window_says(&mut e, Some(true), t0 + Duration::from_secs(2));
        assert_eq!(e.platform.hidden, vec![serial]);
        assert_eq!(e.platform.plain_hidden, 1);
        assert_eq!(e.toast_answers(), ["door:suppressed"]);
        assert!(e.rich.is_empty());
        assert!(!e.watch_toasts_on_screen(t0 + Duration::from_secs(2)));
        // Still sharing: nothing more to hide.
        window_says(&mut e, Some(true), t0 + Duration::from_secs(4));
        assert_eq!(e.platform.plain_hidden, 1);
    }

    /// #3: a toast whose image was being checked when sharing began waits too, with its
    /// picture, and is shown with it afterwards.
    #[tokio::test(flavor = "current_thread")]
    async fn a_prepared_toast_waits_with_its_picture() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = sharing_engine();
        e.cfg.data_dir =
            std::env::temp_dir().join(format!("thl-engine-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&e.cfg.data_dir);
        let t0 = Instant::now();
        window_says(&mut e, Some(false), t0);
        let t = e.topics();
        let img = b64(&png_of(4, 4, png::ColorType::Rgb));
        let payload = format!(r#"{{"id":"pic","message":"Door","image":"{img}","timeout":30}}"#);
        e.on_message(&t.toast_rich(), payload.as_bytes(), false);
        // Sharing begins while the image is checked.
        window_says(&mut e, Some(true), Instant::now());
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 0);
        assert_eq!(e.held.len(), 1);
        let png = std::fs::read_dir(e.toast_image_dir()).unwrap().count();
        assert_eq!(png, 1, "the checked picture is kept");
        let now = Instant::now();
        window_says(&mut e, Some(false), now);
        let now = now + screenshare::OFF_CONFIRM;
        window_says(&mut e, Some(false), now);
        e.release_held(now);
        assert_eq!(e.platform.rich.len(), 1);
        assert!(e.platform.rich[0].1.contains("<image src=\"file:///"));
        // Dropped instead: the picture goes too.
        let serial = e.platform.rich[0].0;
        e.on_rich_toast(serial, Outcome::Dismissed);
        let _ = std::fs::remove_dir_all(&e.cfg.data_dir);
    }

    /// #5: the idle minutes go out only when the number changes (so at most once a minute,
    /// and at once when new input makes it 0), unreadable as `None` and never the old
    /// value. Off: nothing is read, the retained state is cleared and `info` drops the key.
    #[test]
    fn idle_minutes_are_published_on_change_only() {
        assert!(Settings::default().idle_minutes, "on by default");
        let mut e = engine();
        let topic = e.topics().state(discovery::IDLE_MINUTES);
        let info = e.topics().info();
        let sent = |e: &Engine<Fake>, on: &str| -> Vec<String> {
            e.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| t == on)
                .map(|(_, p)| p.clone())
                .collect()
        };
        e.platform.idle = Some(0);
        e.update_idle(false);
        assert_eq!(sent(&e, &topic), ["0"]);
        assert_eq!(e.shared.snapshot().idle, IdleState::Minutes(0));
        for _ in 0..5 {
            e.update_idle(false);
        }
        assert_eq!(sent(&e, &topic), ["0"], "the same minute: nothing new");
        e.platform.idle = Some(1);
        e.update_idle(false);
        e.update_idle(false);
        // New input: back to 0 at once.
        e.platform.idle = Some(0);
        e.update_idle(false);
        assert_eq!(sent(&e, &topic), ["0", "1", "0"]);
        // Unreadable: `None` (unknown), once, never the last number.
        e.platform.idle = None;
        e.update_idle(false);
        e.update_idle(false);
        assert_eq!(sent(&e, &topic), ["0", "1", "0", "None"]);
        assert_eq!(e.shared.snapshot().idle, IdleState::Unknown);
        // After a connect it goes out again even unchanged.
        e.update_idle(true);
        assert_eq!(sent(&e, &topic).len(), 5);

        // The user turns the sensor off: cleared, `info` without the key, nothing read.
        e.platform.idle = Some(3);
        e.settings.idle_minutes = false;
        let reads = e.platform.idle_reads;
        e.idle_setting_changed();
        assert_eq!(sent(&e, &topic).last().unwrap(), "");
        assert!(!sent(&e, &info).last().unwrap().contains("\"idle_minutes\""));
        for _ in 0..3 {
            e.update_idle(false);
        }
        assert_eq!(e.platform.idle_reads, reads, "off: nothing is read");
        assert_eq!(sent(&e, &topic).len(), 6, "cleared once");
        assert_eq!(e.shared.snapshot().idle, IdleState::Off);

        // On again: the key is back and the current number goes out.
        e.settings.idle_minutes = true;
        e.idle_setting_changed();
        assert!(sent(&e, &info).last().unwrap().contains("\"idle_minutes\""));
        assert_eq!(sent(&e, &topic).last().unwrap(), "3");
        assert_eq!(e.shared.snapshot().idle, IdleState::Minutes(3));
    }

    /// #5: a publish of the idle minutes that failed is not marked as sent; the next tick
    /// sends it.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_idle_publish_is_retried() {
        let mut e = engine();
        e.platform.idle = Some(2);
        // Its event loop is gone: publishes fail to queue.
        e.conn = Some(idle_connection(&e, 1));
        e.update_idle(false);
        e.update_idle(false);
        assert_eq!(e.idle_sent, None);
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        let (client, _eventloop) = rumqttc::AsyncClient::new(opts, 8);
        let mut conn = idle_connection(&e, 2);
        conn.client = MqttClient::v4(client);
        e.conn = Some(conn);
        e.update_idle(false);
        assert_eq!(e.idle_sent.as_deref(), Some("2"));
    }

    #[test]
    fn meeting_drives_stats_and_ui() {
        let mut e = engine();
        e.raw = RawInputs {
            teams_running: Tri::On,
            teams_capture_active: Tri::On,
            teams_render_active: Tri::On,
            teams_camera_in_use: Tri::Off,
            ..RawInputs::default()
        };
        let t0 = Instant::now();
        e.evaluate(t0);
        assert_eq!(e.published.snapshot().in_meeting, Tri::Unknown);
        e.evaluate(t0 + DEBOUNCE);
        assert_eq!(e.published.snapshot().in_meeting, Tri::On);
        assert!(e.stats.in_meeting());
        assert_eq!(e.shared.snapshot().derived.in_meeting, Tri::On);
        // #59 part 4: the meeting summary gets its start once, and loses it at the end.
        let since = e.meeting_since.expect("a meeting start");
        assert!(since <= jiff::Timestamp::now());
        e.raw.teams_camera_in_use = Tri::On;
        e.evaluate(t0 + DEBOUNCE * 2);
        e.evaluate(t0 + DEBOUNCE * 3);
        assert_eq!(e.meeting_since, Some(since));
        // Nothing changed: no second publish of the same payload.
        e.evaluate(t0 + DEBOUNCE * 3 + Duration::from_secs(1));
        e.publish_meeting(false);
        e.raw.teams_capture_active = Tri::Off;
        e.raw.teams_render_active = Tri::Off;
        e.raw.teams_running = Tri::Off;
        e.evaluate(t0 + DEBOUNCE * 4);
        e.evaluate(t0 + DEBOUNCE * 6);
        assert_ne!(e.published.snapshot().in_meeting, Tri::On);
        assert_eq!(e.meeting_since, None);
        // What went out on the `meeting` topic: the start with the camera off, the same
        // start with the camera on, then empty.
        let topic = e.topics().meeting();
        let sent: Vec<String> = e
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, p)| p.clone())
            .collect();
        let at = |camera: bool| serde_json::json!({"since": since.to_string(), "camera": camera, "muted": false});
        let parsed: Vec<serde_json::Value> = sent
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| serde_json::from_str(p).unwrap())
            .collect();
        assert_eq!(parsed, vec![at(false), at(true)]);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent.last().map(String::as_str), Some(""));
    }

    #[test]
    fn inbound_commands() {
        let mut e = engine();
        let t = e.topics();
        e.on_message(&t.mic_mute_command(), b"ON", false);
        assert!(e.platform.muted);
        assert_eq!(e.published.snapshot().system_mic_muted, Tri::On);
        e.on_message(&t.mic_mute_command(), b"yes please", false);
        assert!(e.platform.muted);
        e.on_message(&t.toast_command(), b"hello", false);
        assert_eq!(e.platform.toasts.len(), 1);
    }

    impl Engine<Fake> {
        /// An outcome that Windows reports now.
        fn on_rich_toast(&mut self, serial: u64, outcome: Outcome) {
            self.on_rich_toast_at(serial, outcome, Instant::now());
        }

        /// An outcome that the window reports now.
        fn on_popup_outcome(&mut self, serial: u64, outcome: popup::Outcome) {
            self.on_popup_outcome_at(serial, outcome, Instant::now());
        }

        /// Waits until every image sent to the blocking thread is back and handled.
        async fn settle_images(&mut self) {
            while !self.preparing.is_empty() {
                let rx = self.prepared_rx.as_mut().expect("receiver");
                let (serial, image) = rx.recv().await.expect("image");
                self.on_image_ready(serial, image, Instant::now());
            }
        }

        /// The `reason`s published on `toast/result` so far, as `id:reason`.
        fn toast_answers(&self) -> Vec<String> {
            let topic = self.topics().toast_result();
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| *t == topic)
                .map(|(_, p)| {
                    let v: serde_json::Value = serde_json::from_str(p).unwrap();
                    let clicked = v["reason"] == "clicked";
                    assert_eq!(v["elapsed_ms"].is_u64(), clicked, "{p}");
                    assert_eq!(v.as_object().unwrap().len(), 3 + usize::from(clicked));
                    format!(
                        "{}:{}",
                        v["id"].as_str().unwrap(),
                        v["reason"].as_str().unwrap()
                    )
                })
                .collect()
        }
    }

    impl Engine<Fake> {
        /// The payloads published on `update/result` so far (#94).
        fn update_results(&self) -> Vec<serde_json::Value> {
            let topic = self.topics().update_result();
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| *t == topic)
                .map(|(_, p)| serde_json::from_str(p).unwrap())
                .collect()
        }

        /// The payloads published on `settings/result` so far.
        fn settings_results(&self) -> Vec<serde_json::Value> {
            let topic = self.topics().settings_result();
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| *t == topic)
                .map(|(_, p)| serde_json::from_str(p).unwrap())
                .collect()
        }
    }

    fn set_discovery(e: &mut Engine<Fake>, revision: u64, on: bool, retained: bool) {
        let t = e.topics();
        let p = format!(r#"{{"revision":{revision},"changes":{{"ha_discovery":{on}}}}}"#);
        e.on_message(&t.settings_set(), p.as_bytes(), retained);
    }

    /// #59 part 3 / #72 review: a change from Home Assistant waits for "Allow" on the PC.
    #[test]
    fn managed_settings_need_confirmation() {
        let mut e = engine();
        e.settings_limit = TokenBucket::new(100, Duration::from_millis(1));
        // A retained request is never applied or asked.
        set_discovery(&mut e, 0, false, true);
        assert_eq!(e.platform.rich.len(), 0);
        // A valid request: asked, `pending`, nothing changed yet.
        set_discovery(&mut e, 0, false, false);
        assert!(e.settings.ha_discovery);
        assert_eq!(e.platform.rich.len(), 1);
        let (serial, xml, timeout) = e.platform.rich[0].clone();
        assert_eq!(timeout, CONFIRM_TIMEOUT);
        assert!(xml.contains("Allow") && xml.contains("Decline") && xml.contains("ask again"));
        assert!(xml.contains(r#"duration="long""#) && !xml.contains("reminder"));
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "pending"
        );
        // A second request while it waits: `busy`, no second question.
        set_discovery(&mut e, 0, false, false);
        assert_eq!(e.platform.rich.len(), 1);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "busy"
        );
        // Allowed: applied, revision raised, handed to the GUI, a plain toast follows.
        e.on_rich_toast(serial, Outcome::Activated(Some(0)));
        assert!(!e.settings.ha_discovery);
        assert_eq!(e.settings.settings_revision, 1);
        assert_eq!(
            e.shared.snapshot().managed_change,
            Some(ManagedChange {
                revision: 1,
                ha_discovery: false,
                remote_settings: true,
                by_home_assistant: true,
            })
        );
        assert_eq!(e.platform.toasts.len(), 1);
        let last = e.settings_results().last().unwrap().clone();
        assert_eq!(
            last,
            serde_json::json!({"revision": 1, "ok": true, "errors": {}})
        );
        assert_eq!(e.platform.hidden, vec![serial]);

        // Declined, or the time is up: not applied.
        set_discovery(&mut e, 1, true, false);
        let s2 = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(s2, Outcome::Activated(Some(1)));
        assert!(!e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "declined"
        );
        e.confirm_cooldown_until = None;
        set_discovery(&mut e, 1, true, false);
        e.expire_confirmation(Instant::now() + CONFIRM_TIMEOUT + Duration::from_secs(1));
        assert!(!e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "declined"
        );
        assert_eq!(e.confirm_refusals, 2);
        e.confirm_refusals = 0;
        e.confirm_cooldown_until = None;
        // The window changed the revision while the question waited: `stale` at "Allow".
        set_discovery(&mut e, 1, true, false);
        let s4 = e.platform.rich.last().unwrap().0;
        e.settings.settings_revision = 2;
        e.on_rich_toast(s4, Outcome::Activated(Some(0)));
        assert!(!e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["revision"],
            "stale"
        );
        // A forbidden key, or the home networks: refused at once, nothing asked.
        let asked = e.platform.rich.len();
        let t = e.topics();
        e.on_message(
            &t.settings_set(),
            br#"{"revision":2,"changes":{"home_gateways":["aa:bb:cc:dd:ee:ff"]}}"#,
            false,
        );
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["home_gateways"],
            "not_allowed"
        );
        assert_eq!(e.platform.rich.len(), asked);
        // Remote management off: refused.
        e.settings.remote_settings = false;
        set_discovery(&mut e, 2, true, false);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "remote_disabled"
        );
        assert_eq!(e.platform.rich.len(), asked);
    }

    /// #72 re-review: after a "no" a cool-down without questions, after three no more
    /// questions until the restart.
    #[test]
    fn refused_questions_cool_down_and_stop() {
        let mut e = engine();
        e.settings_limit = TokenBucket::new(100, Duration::from_millis(1));
        let declined = |e: &Engine<Fake>| {
            e.settings_results().last().unwrap()["errors"]["request"] == "declined"
        };
        set_discovery(&mut e, 0, false, false);
        let s1 = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(s1, Outcome::Dismissed);
        assert_eq!(e.confirm_refusals, 1);
        // Within the cool-down: declined at once, nothing asked.
        set_discovery(&mut e, 0, false, false);
        assert!(declined(&e));
        assert_eq!(e.platform.rich.len(), 1);
        // After the cool-down it asks again; time-outs count as refusals too.
        for n in 2..=3 {
            e.confirm_cooldown_until = Some(Instant::now());
            set_discovery(&mut e, 0, false, false);
            assert_eq!(e.platform.rich.len(), n);
            e.expire_confirmation(Instant::now() + CONFIRM_TIMEOUT + Duration::from_secs(1));
        }
        assert_eq!(e.confirm_refusals, MAX_CONFIRM_REFUSALS);
        // Three refusals: no more questions, also after the cool-down.
        e.confirm_cooldown_until = None;
        set_discovery(&mut e, 0, false, false);
        assert!(declined(&e));
        assert_eq!(e.platform.rich.len(), 3);
        assert!(e.settings.ha_discovery);
    }

    /// #72 re-review: a click on the toast itself is no refusal: the question ends as
    /// `declined`, without counting and without a cool-down, so the next request asks again.
    #[test]
    fn a_body_click_is_not_a_refusal() {
        let mut e = engine();
        e.settings_limit = TokenBucket::new(100, Duration::from_millis(1));
        set_discovery(&mut e, 0, false, false);
        let serial = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(serial, Outcome::Activated(None));
        assert!(e.confirm.is_none());
        assert!(e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "declined"
        );
        assert_eq!(e.confirm_refusals, 0);
        assert_eq!(e.confirm_cooldown_until, None);
        set_discovery(&mut e, 0, false, false);
        assert_eq!(e.platform.rich.len(), 2);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "pending"
        );
    }

    /// #72 re-review: "Don't ask again" declines and turns remote changes off, for the GUI
    /// to store.
    #[test]
    fn dont_ask_again_turns_remote_changes_off() {
        let mut e = engine();
        set_discovery(&mut e, 0, false, false);
        let serial = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(serial, Outcome::Activated(Some(2)));
        assert!(e.settings.ha_discovery);
        assert!(!e.settings.remote_settings);
        assert_eq!(e.settings.settings_revision, 1);
        assert_eq!(
            e.shared.snapshot().managed_change,
            Some(ManagedChange {
                revision: 1,
                ha_discovery: true,
                remote_settings: false,
                by_home_assistant: false,
            })
        );
        assert_eq!(
            e.settings_results().last().unwrap(),
            &serde_json::json!({"revision": 1, "ok": false, "errors": {"request": "declined"}})
        );
        assert_eq!(e.platform.hidden, vec![serial]);
    }

    /// #72 re-review: a change in the window closes an open question at once.
    #[tokio::test(flavor = "current_thread")]
    async fn window_change_closes_an_open_question() {
        for (field, reason) in [("remote", "remote_disabled"), ("discovery", "stale")] {
            let (mut e, mut rx) = cmd_engine(Settings::default());
            set_discovery(&mut e, 0, false, false);
            let serial = e.platform.rich.last().unwrap().0;
            let base = e.settings.clone();
            let mut gui = base.clone();
            if field == "remote" {
                gui.remote_settings = false;
            } else {
                gui.ha_discovery = false;
            }
            let edits = ManagedEdits::between(&base, &gui);
            e.on_cmd(
                EngineCmd::ApplySettings {
                    settings: Box::new(gui),
                    edits,
                },
                &mut rx,
            )
            .await;
            assert!(e.confirm.is_none());
            assert_eq!(e.platform.hidden, vec![serial]);
            let last = e.settings_results().last().unwrap().clone();
            let key = if field == "remote" {
                "request"
            } else {
                "revision"
            };
            assert_eq!(last["errors"][key], reason, "{field}");
            // Not a refusal by the user.
            assert_eq!(e.confirm_refusals, 0);
        }
    }

    /// Pre-release review: Windows could not show the question, so nobody refused it.
    #[test]
    fn confirmation_failed_by_windows_is_not_a_refusal() {
        let mut e = engine();
        set_discovery(&mut e, 0, false, false);
        let serial = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(serial, Outcome::Failed);
        assert!(e.confirm.is_none());
        assert!(e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "declined"
        );
        assert_eq!(e.confirm_refusals, 0);
        assert_eq!(e.confirm_cooldown_until, None);
    }

    /// Pre-release review L1: no toast from Home Assistant next to the confirmation question.
    #[tokio::test(flavor = "current_thread")]
    async fn rich_toasts_stay_away_from_the_confirmation_question() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.settings_limit = TokenBucket::new(100, Duration::from_millis(1));
        let t = e.topics();
        // A toast on screen, and a picture being checked.
        e.on_message(&t.toast_rich(), br#"{"id":"shown","message":"m"}"#, false);
        let shown = e.platform.rich[0].0;
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let pic = format!(r#"{{"id":"pic","message":"m","image":"{png}"}}"#);
        e.on_message(&t.toast_rich(), pic.as_bytes(), false);
        assert_eq!(e.preparing.len(), 1);
        e.on_message(&t.toast_command(), b"plain before", false);
        assert_eq!(e.platform.toasts.len(), 1);
        // The question hides the shown toasts, rich and plain, before it appears.
        set_discovery(&mut e, 0, false, false);
        assert_eq!(e.platform.hidden, vec![shown]);
        assert_eq!(e.platform.plain_hidden, 1);
        assert!(e.rich.is_empty());
        let question = e.platform.rich.last().unwrap().0;
        // While it is open: new toasts, plain too (N1), and the checked picture are not
        // shown.
        e.on_message(&t.toast_command(), b"Click Allow", false);
        assert_eq!(e.platform.toasts.len(), 1);
        e.on_message(&t.toast_rich(), br#"{"id":"during","message":"m"}"#, false);
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 2);
        assert_eq!(
            e.toast_answers(),
            ["shown:suppressed", "during:suppressed", "pic:suppressed"]
        );
        // Answered: still quiet for a moment, then toasts are shown again.
        e.on_rich_toast(question, Outcome::Activated(Some(1)));
        e.on_message(&t.toast_rich(), br#"{"id":"after","message":"m"}"#, false);
        assert_eq!(e.toast_answers().last().unwrap(), "after:suppressed");
        assert_eq!(e.platform.rich.len(), 2);
        e.on_message(&t.toast_command(), b"plain after", false);
        assert_eq!(e.platform.toasts.len(), 1);
        e.confirm_quiet_until = Some(Instant::now());
        e.on_message(&t.toast_rich(), br#"{"id":"later","message":"m"}"#, false);
        assert_eq!(e.platform.rich.len(), 3);
        e.on_message(&t.toast_command(), b"plain later", false);
        assert_eq!(e.platform.toasts.len(), 2);
        assert!(e.rich.has_id("later"));
    }

    /// The payloads published on the `meeting` topic so far.
    fn meeting_payloads(e: &Engine<Fake>) -> Vec<String> {
        let topic = e.topics().meeting();
        e.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// Pre-release review L3: an unknown meeting state keeps the topic and the start.
    #[test]
    fn unknown_meeting_state_keeps_the_meeting_topic() {
        let mut e = engine();
        // Nothing known yet: nothing published, also not on a connect.
        e.publish_meeting(true);
        assert_eq!(meeting_payloads(&e), Vec::<String>::new());
        e.published.in_meeting.force(Tri::On);
        e.publish_meeting(false);
        let since = e.meeting_since.expect("a meeting start");
        let first = meeting_payloads(&e);
        assert_eq!(first.len(), 1);
        assert!(first[0].contains("since"));
        // Unknown for a moment: no change, the start stays, a connect repeats the payload.
        e.published.in_meeting.force(Tri::Unknown);
        e.publish_meeting(false);
        assert_eq!(meeting_payloads(&e).len(), 1);
        e.publish_meeting(true);
        assert_eq!(meeting_payloads(&e), [first[0].clone(), first[0].clone()]);
        e.published.in_meeting.force(Tri::On);
        e.publish_meeting(false);
        assert_eq!(e.meeting_since, Some(since));
        assert_eq!(meeting_payloads(&e).len(), 2);
        // Known to be over: cleared.
        e.published.in_meeting.force(Tri::Off);
        e.publish_meeting(false);
        assert_eq!(e.meeting_since, None);
        assert_eq!(meeting_payloads(&e).last().map(String::as_str), Some(""));
    }

    /// Pre-release review L4: a failed `meeting` publish is tried again on the tick.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_meeting_publish_is_retried() {
        let mut e = engine();
        // Its event loop is gone: the publish fails to queue.
        e.conn = Some(idle_connection(&e, 1));
        e.published.in_meeting.force(Tri::On);
        e.publish_meeting(false);
        assert_eq!(e.meeting_sent, None);
        let wanted = e.meeting_wanted.clone().expect("a payload");
        e.retry_meeting();
        assert_eq!(e.meeting_sent, None);
        assert_eq!(meeting_payloads(&e).len(), 2);
        // The broker takes publishes again: the next tick sends it, once.
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        let (client, _eventloop) = rumqttc::AsyncClient::new(opts, 8);
        let mut conn = idle_connection(&e, 2);
        conn.client = MqttClient::v4(client);
        e.conn = Some(conn);
        e.retry_meeting();
        assert_eq!(e.meeting_sent, Some(wanted));
        e.retry_meeting();
        assert_eq!(meeting_payloads(&e).len(), 3);
    }

    /// Notifications off: nobody can allow it, so it is declined at once.
    #[test]
    fn confirmation_that_cannot_be_shown_is_declined() {
        let mut e = engine();
        e.platform.rich_fails = true;
        set_discovery(&mut e, 0, false, false);
        assert!(e.settings.ha_discovery);
        assert_eq!(
            e.settings_results().last().unwrap()["errors"]["request"],
            "declined"
        );
    }

    fn cmd_engine(settings: Settings) -> (Engine<Fake>, MqttRx) {
        Engine::new(
            EngineConfig {
                data_dir: std::env::temp_dir().join("thl-engine-managed"),
                machine_name: "TEST-PC".into(),
                teams_log_dir: None,
                windows_dutch: false,
            },
            Fake::default(),
            Arc::new(Shared::default()),
            Settings {
                mqtt_enabled: false,
                ..settings
            },
            Stats::default(),
        )
    }

    type Change = fn(&mut Settings);

    /// The window's `change`, from the settings it has, as it sends them after a save.
    fn window_save(from: &Settings, change: impl FnOnce(&mut Settings)) -> (EngineCmd, Settings) {
        let mut draft = from.clone();
        change(&mut draft);
        draft.normalize();
        draft.drop_pin_if_broker_changed(from);
        assert_eq!(draft.blocking_errors(), []);
        let cmd = EngineCmd::ApplySettings {
            settings: Box::new(draft.clone()),
            edits: ManagedEdits::between(from, &draft),
        };
        (cmd, draft)
    }

    /// An engine that learned the certificate `[7; 32]` on first use, and the settings of a
    /// window that has not taken over its fingerprint yet.
    fn engine_with_a_learned_pin() -> (Engine<Fake>, MqttRx, Settings) {
        let (mut e, rx) = cmd_engine(Settings {
            broker_host: "broker.invalid".into(),
            transport: crate::core::settings::Transport::Tls,
            allow_self_signed: true,
            ..Settings::default()
        });
        e.settings.mqtt_enabled = true;
        e.home = HomeState::AnyNetwork;
        let window = e.settings.clone();
        e.connect();
        let pin = e.conn.as_ref().unwrap().pin.clone().unwrap();
        assert!(pin.check([7u8; 32]), "first use");
        e.on_mqtt(e.generation, MqttEvent::Connected);
        assert_eq!(e.settings.cert_pin, tls::fingerprint_hex(&[7u8; 32]));
        assert!(e.shared.snapshot().learned_pin.is_some());
        (e, rx, window)
    }

    /// Whether the next connection accepts a self-signed certificate it has not seen.
    fn trusts_another_certificate(e: &mut Engine<Fake>) -> bool {
        if let Some(c) = e.conn.take() {
            c.task.abort();
        }
        e.connect();
        let pin = e.conn.as_ref().unwrap().pin.clone().unwrap();
        pin.check([8u8; 32])
    }

    /// The window saves before it took over the fingerprint the engine just learned: its
    /// empty one is out of date and must not start first use again.
    #[tokio::test(flavor = "current_thread")]
    async fn a_save_does_not_undo_a_pin_that_was_just_learned() {
        let learned = tls::fingerprint_hex(&[7u8; 32]);
        for reconnects in [false, true] {
            let (mut e, mut rx, window) = engine_with_a_learned_pin();
            let (cmd, _) = window_save(&window, |s| {
                if reconnects {
                    s.username = "someone".into();
                } else {
                    s.idle_minutes = !s.idle_minutes;
                }
            });
            let connection = e.generation;
            e.on_cmd(cmd, &mut rx).await;
            assert_eq!(e.settings.cert_pin, learned, "reconnects={reconnects}");
            assert_eq!(e.generation != connection, reconnects, "only when needed");
            // Still offered to the window, so it reaches the disk.
            let offered = e.shared.snapshot().learned_pin.map(|l| l.fingerprint);
            assert_eq!(offered.as_deref(), Some(learned.as_str()));
            assert!(!trusts_another_certificate(&mut e), "first use again");
        }
    }

    /// The window takes a learned fingerprint only for the broker it has and only when
    /// nothing is pinned, and never over a certificate the user just trusted.
    #[tokio::test(flavor = "current_thread")]
    async fn the_window_stores_a_learned_pin() {
        let (e, _rx, window) = engine_with_a_learned_pin();
        let learned = e.shared.snapshot().learned_pin.unwrap();
        let store = |change: Change| {
            let mut s = window.clone();
            change(&mut s);
            let mut draft = s.clone();
            let stored = learned.store_in(&mut s, &mut draft);
            assert_eq!(s.cert_pin, draft.cert_pin);
            (stored, s.cert_pin)
        };
        assert_eq!(store(|_| ()), (true, learned.fingerprint.clone()));
        let refused: [(Change, &str); 5] = [
            (|s| s.cert_pin = "damaged".into(), "damaged"),
            (|s| s.allow_self_signed = false, ""),
            (|s| s.broker_host = "other.invalid".into(), ""),
            (|s| s.broker_port += 1, ""),
            (|s| s.transport = crate::core::settings::Transport::Wss, ""),
        ];
        for (change, pin) in refused {
            assert_eq!(store(change), (false, pin.to_owned()));
        }
        let (mut s, mut draft) = (window.clone(), window.clone());
        draft.cert_pin = "ab".repeat(32);
        assert!(learned.store_in(&mut s, &mut draft));
        assert_eq!(draft.cert_pin, "ab".repeat(32));
        // Forgotten in the window: gone for good.
        e.shared.forget_learned_pin();
        assert_eq!(e.shared.snapshot().learned_pin, None);
    }

    /// Forgetting the certificate on purpose still works, also right after it was learned.
    #[tokio::test(flavor = "current_thread")]
    async fn a_pin_can_still_be_forgotten_on_purpose() {
        use crate::core::settings::Transport;
        let ways: [(&str, &[Change]); 5] = [
            (
                "switch off and on",
                &[
                    |s| s.allow_self_signed = false,
                    |s| s.allow_self_signed = true,
                ],
            ),
            ("host", &[|s| s.broker_host = "other.invalid".into()]),
            ("port", &[|s| s.broker_port += 1]),
            ("transport", &[|s| s.transport = Transport::Wss]),
            (
                "transport and back",
                &[
                    |s| s.transport = Transport::Tcp,
                    |s| s.transport = Transport::Tls,
                ],
            ),
        ];
        for (what, steps) in ways {
            let (mut e, mut rx, mut window) = engine_with_a_learned_pin();
            for step in steps {
                let (cmd, saved) = window_save(&window, step);
                e.on_cmd(cmd, &mut rx).await;
                window = saved;
            }
            assert_eq!(e.settings.cert_pin, "", "{what}");
            assert_eq!(e.shared.snapshot().learned_pin, None, "{what}");
            assert!(trusts_another_certificate(&mut e), "{what}");
        }
        // The button that clears a damaged fingerprint.
        let (mut e, mut rx) = cmd_engine(Settings {
            broker_host: "broker.invalid".into(),
            transport: Transport::Tls,
            allow_self_signed: true,
            cert_pin: "damaged".into(),
            ..Settings::default()
        });
        assert!(!trusts_another_certificate(&mut e));
        let (cmd, _) = window_save(&e.settings.clone(), |s| s.cert_pin.clear());
        e.on_cmd(cmd, &mut rx).await;
        assert_eq!(e.settings.cert_pin, "");
        assert!(trusts_another_certificate(&mut e));
    }

    /// A stored fingerprint that cannot be read trusts nothing, also after a save of some
    /// other setting in the window (which made it empty: "trust the first certificate").
    /// Only trusting a certificate replaces it.
    #[tokio::test(flavor = "current_thread")]
    async fn a_damaged_pin_trusts_nothing_until_the_user_trusts_a_certificate() {
        async fn save(e: &mut Engine<Fake>, rx: &mut MqttRx, change: impl FnOnce(&mut Settings)) {
            // As the window saves.
            let old = e.settings.clone();
            let mut draft = old.clone();
            change(&mut draft);
            draft.normalize();
            draft.drop_pin_if_broker_changed(&old);
            assert_eq!(draft.blocking_errors(), []);
            let edits = ManagedEdits::between(&old, &draft);
            let cmd = EngineCmd::ApplySettings {
                settings: Box::new(draft),
                edits,
            };
            e.on_cmd(cmd, rx).await;
        }
        let shown = [7u8; 32];
        let (mut e, mut rx) = cmd_engine(Settings {
            broker_host: "broker.invalid".into(),
            transport: crate::core::settings::Transport::Tls,
            allow_self_signed: true,
            cert_pin: "ab".repeat(31) + "x",
            ..Settings::default()
        });
        save(&mut e, &mut rx, |s| s.idle_minutes = !s.idle_minutes).await;
        e.connect();
        let pin = e.conn.as_ref().unwrap().pin.clone().unwrap();
        assert!(!pin.check(shown), "trusted the first certificate it saw");
        assert_eq!(pin.learned(), None);

        // The window tells it and offers the certificate.
        e.on_mqtt(e.generation, MqttEvent::Disconnected("refused".into()));
        let warnings = e.shared.snapshot().warnings;
        let offered = warnings.iter().find_map(Warning::refused_certificate);
        assert_eq!(offered, Some(tls::fingerprint_hex(&shown).as_str()));
        assert!(warnings.contains(&Warning::CertPinDamaged(tls::fingerprint_hex(&shown))));

        // The user trusts it.
        save(&mut e, &mut rx, |s| {
            s.cert_pin = tls::fingerprint_hex(&shown);
        })
        .await;
        if let Some(c) = e.conn.take() {
            c.task.abort();
        }
        e.connect();
        let pin = e.conn.as_ref().unwrap().pin.clone().unwrap();
        assert!(pin.check(shown));
        assert!(!pin.check([8u8; 32]));
        assert_eq!(e.shared.snapshot().warnings.len(), 1, "only self-signed");
    }

    /// #72 review: the window turns remote management off from an older revision; the
    /// engine takes that edit, and only the engine raises the revision.
    #[tokio::test(flavor = "current_thread")]
    async fn window_edit_from_an_older_revision_is_applied() {
        let (mut e, mut rx) = cmd_engine(Settings {
            settings_revision: 5,
            ..Settings::default()
        });
        let gui = Settings {
            mqtt_enabled: false,
            remote_settings: false,
            settings_revision: 3,
            ..Settings::default()
        };
        let base = Settings {
            settings_revision: 3,
            ..Settings::default()
        };
        let edits = ManagedEdits::between(&base, &gui);
        e.on_cmd(
            EngineCmd::ApplySettings {
                settings: Box::new(gui),
                edits,
            },
            &mut rx,
        )
        .await;
        assert!(!e.settings.remote_settings);
        assert_eq!(e.settings.settings_revision, 6);
        assert_eq!(
            e.shared.snapshot().managed_change,
            Some(ManagedChange {
                revision: 6,
                ha_discovery: true,
                remote_settings: false,
                by_home_assistant: false,
            })
        );
    }

    /// #72 review: a save from the window that did not touch the managed settings does not
    /// undo a change by Home Assistant the window has not stored yet.
    #[tokio::test(flavor = "current_thread")]
    async fn window_save_keeps_a_remote_change() {
        let (mut e, mut rx) = cmd_engine(Settings {
            ha_discovery: false,
            settings_revision: 4,
            ..Settings::default()
        });
        let gui = Settings {
            mqtt_enabled: false,
            theme: crate::core::settings::Theme::Dark,
            settings_revision: 3,
            ..Settings::default()
        };
        e.on_cmd(
            EngineCmd::ApplySettings {
                settings: Box::new(gui),
                edits: ManagedEdits::default(),
            },
            &mut rx,
        )
        .await;
        assert!(!e.settings.ha_discovery);
        assert_eq!(e.settings.settings_revision, 4);
        assert_eq!(e.settings.theme, crate::core::settings::Theme::Dark);
        assert_eq!(e.shared.snapshot().managed_change, None);
    }

    #[test]
    fn settings_requests_are_rate_limited() {
        let mut e = engine();
        let t = e.topics();
        for _ in 0..3 {
            e.on_message(&t.settings_set(), br#"{"revision":9,"changes":{}}"#, false);
        }
        // The fourth one within 10 s is dropped before it is read: nothing is asked.
        e.settings.settings_revision = 9;
        set_discovery(&mut e, 9, false, false);
        assert_eq!(e.platform.rich.len(), 0);
        assert_eq!(e.settings_results().len(), 3);
    }

    /// #59: a rich toast is shown with a fresh PNG and ends once, with the right outcome.
    #[tokio::test(flavor = "current_thread")]
    async fn rich_toast_flow() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        // Room for every request below; the rate limits themselves are tested elsewhere.
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.cfg.data_dir =
            std::env::temp_dir().join(format!("thl-engine-rich-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&e.cfg.data_dir);
        let t = e.topics();
        let img = b64(&png_of(4, 4, png::ColorType::Rgb));
        let payload = format!(
            r#"{{"id":"r1","message":"Door","image":"{img}","buttons":[{{"id":"open","title":"Open"}}],"timeout":10}}"#
        );
        e.on_message(&t.toast_rich(), payload.as_bytes(), false);
        // While the image is checked, the same id is already a duplicate.
        e.on_message(&t.toast_rich(), payload.as_bytes(), false);
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 1);
        let (serial, xml, timeout) = e.platform.rich[0].clone();
        assert_eq!(timeout, Duration::from_secs(10));
        assert!(xml.contains("<image src=\"file:///"));
        assert!(xml.contains(r#"arguments="thl;button;0""#));
        let png_path = e.toast_image_dir().join(format!("{serial}.png"));
        assert!(std::fs::read(&png_path).unwrap().starts_with(b"\x89PNG"));
        // The same id again while it is shown: not shown twice, answered `duplicate`; so is
        // a refused request with that id (#71 review).
        e.on_message(&t.toast_rich(), payload.as_bytes(), false);
        e.on_message(
            &t.toast_rich(),
            br#"{"id":"r1","message":"x","run":"cmd"}"#,
            false,
        );
        assert_eq!(e.platform.rich.len(), 1);
        assert_eq!(
            e.toast_answers(),
            ["r1:duplicate", "r1:duplicate", "r1:duplicate"]
        );
        // Clicked: the image is removed, a second event changes nothing.
        e.on_rich_toast(serial, Outcome::Activated(Some(0)));
        assert!(!png_path.exists());
        assert!(e.rich.is_empty());
        e.on_rich_toast(serial, Outcome::Dismissed);
        assert_eq!(e.platform.hidden, vec![serial]);
        assert_eq!(e.toast_answers().last().unwrap(), "r1:clicked");

        // A toast whose time is up is hidden.
        e.on_message(
            &t.toast_rich(),
            br#"{"id":"r2","message":"x","timeout":5}"#,
            false,
        );
        let s2 = e.platform.rich[1].0;
        e.expire_rich_toasts(Instant::now() + Duration::from_secs(6));
        assert_eq!(e.platform.hidden, vec![serial, s2]);
        assert!(e.rich.is_empty());

        // A bad image or a refused toast is not shown at all; neither is a retained one.
        let bad = format!(
            r#"{{"id":"r3","message":"x","image":"{}"}}"#,
            b64(b"GIF89a.....")
        );
        e.on_message(&t.toast_rich(), bad.as_bytes(), false);
        e.settle_images().await;
        e.on_message(
            &t.toast_rich(),
            br#"{"id":"r4","message":"x","run":"cmd"}"#,
            false,
        );
        e.on_message(&t.toast_rich(), br#"{"id":"r5","message":"x"}"#, true);
        assert_eq!(e.platform.rich.len(), 2);
        let answers = e.toast_answers();
        assert_eq!(answers[answers.len() - 2..], ["r3:invalid", "r4:invalid"]);

        // Notifications off: not waiting for anything.
        e.platform.rich_fails = true;
        e.on_message(&t.toast_rich(), br#"{"id":"r6","message":"x"}"#, false);
        assert!(e.rich.is_empty());
        assert_eq!(e.toast_answers().last().unwrap(), "r6:suppressed");

        // Leftover images are cleared at start-up; shutdown hides what still waits and
        // answers it with `suppressed`.
        e.platform.rich_fails = false;
        std::fs::write(e.toast_image_dir().join("99.png"), b"x").unwrap();
        e.clear_toast_images();
        assert!(!e.toast_image_dir().join("99.png").exists());
        e.on_message(&t.toast_rich(), br#"{"id":"r7","message":"x"}"#, false);
        let s7 = e.platform.rich.last().unwrap().0;
        e.end_rich_toasts();
        assert_eq!(e.platform.hidden.last(), Some(&s7));
        assert_eq!(e.toast_answers().last().unwrap(), "r7:suppressed");
        let _ = std::fs::remove_dir_all(&e.cfg.data_dir);
    }

    /// Answers without a shown toast are rate limited; real outcomes are not (#71 review).
    #[test]
    fn toast_answers_without_a_toast_are_rate_limited() {
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        let t = e.topics();
        for i in 0..20 {
            let p = format!(r#"{{"id":"x{i}","message":"m","bad":1}}"#);
            e.on_message(&t.toast_rich(), p.as_bytes(), false);
        }
        assert_eq!(e.toast_answers().len(), 5);
        // A shown toast still gets its answer.
        e.on_message(&t.toast_rich(), br#"{"id":"ok","message":"m"}"#, false);
        let serial = e.platform.rich.last().unwrap().0;
        e.on_rich_toast(serial, Outcome::Dismissed);
        assert_eq!(e.toast_answers().last().unwrap(), "ok:dismissed");
    }

    #[test]
    fn a_waiting_id_is_a_duplicate_also_with_an_empty_bucket() {
        let mut e = engine();
        let t = e.topics();
        e.on_message(&t.toast_rich(), br#"{"id":"a","message":"m"}"#, false);
        assert_eq!(e.platform.rich.len(), 1);
        // Empty the bucket: a new id is suppressed, the waiting id is still a duplicate.
        e.toast_limit = TokenBucket::new(1, Duration::from_secs(3600));
        assert!(e.toast_limit.try_take(Instant::now()));
        e.on_message(&t.toast_rich(), br#"{"id":"a","message":"again"}"#, false);
        e.on_message(&t.toast_rich(), br#"{"id":"b","message":"m"}"#, false);
        assert_eq!(e.toast_answers(), vec!["a:duplicate", "b:suppressed"]);
        assert_eq!(e.platform.rich.len(), 1);
    }

    #[tokio::test]
    async fn images_are_prepared_one_by_one_in_order() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        let t = e.topics();
        let png = b64(&png_of(64, 64, png::ColorType::Rgb));
        for id in ["p1", "p2", "p3"] {
            let p = format!(r#"{{"id":"{id}","message":"m","image":"{png}"}}"#);
            e.on_message(&t.toast_rich(), p.as_bytes(), false);
        }
        assert_eq!(e.preparing.len(), 3);
        let rx = e.prepared_rx.as_mut().expect("receiver");
        let mut order = Vec::new();
        for _ in 0..3 {
            order.push(rx.recv().await.expect("image").0);
        }
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(order, sorted);
    }

    /// A stand-in for the image check that panics on a short image (#71 re-review).
    fn panics_on_short(bytes: &[u8]) -> Result<Vec<u8>, toastimage::ImageError> {
        assert!(bytes.len() > 8, "boom");
        toastimage::sanitize(bytes)
    }

    /// A stand-in for the popup picture check that panics (#101).
    fn popup_panics(_: &[u8]) -> Result<PopupImage, toastimage::ImageError> {
        panic!("test: popup decoder bug");
    }

    /// A stand-in decoder that panics while a value with a panicking `Drop` is alive: the
    /// second panic comes while the first one unwinds.
    fn panics_with_a_panicking_drop(_: &[u8]) -> Result<Vec<u8>, toastimage::ImageError> {
        struct Bad;
        impl Drop for Bad {
            fn drop(&mut self) {
                panic!("test: a Drop panics while unwinding");
            }
        }
        let _bad = Bad;
        panic!("test: decoder bug");
    }

    /// The child half of [`the_real_hook_refuses_only_a_picture`]: does nothing unless that
    /// test starts this test binary again with `THL_PANIC_CHILD` set. It installs the app's
    /// own panic hook and prints what happened; how it ends is the exit code.
    #[test]
    fn panic_hook_child() {
        use crate::core::toastimage::tests::png_of;
        let Ok(scenario) = std::env::var("THL_PANIC_CHILD") else {
            return;
        };
        panicguard::install_hook();
        let good = || png_of(4, 3, png::ColorType::Rgba);
        match scenario.as_str() {
            "pictures" => {
                let bad = decode_guarded(panics_on_short, b"abc");
                println!(
                    "THL toast refused: {}",
                    bad == Err(toastimage::ImageError::Decode)
                );
                let (bad, ok) = std::thread::spawn(move || {
                    let bad = decode_popup_guarded(popup_panics, b"abc");
                    let ok = decode_popup_guarded(popup::prepare, &good());
                    (bad.is_err(), ok.is_ok())
                })
                .join()
                .expect("popup thread");
                println!("THL popup refused: {bad}, next popup picture: {ok}");
                let ok = decode_guarded(toastimage::sanitize, &good()).is_ok();
                println!("THL next toast picture: {ok}");
                panic!("test: a bug outside the picture check");
            }
            "popup-thread" => {
                let _ = std::thread::spawn(|| {
                    let bad = decode_popup_guarded(popup_panics, b"abc");
                    println!("THL popup refused: {}", bad.is_err());
                    panic!("test: a bug after the picture check on the popup thread");
                })
                .join();
                println!("THL not reached");
            }
            "drop" => {
                let _ = decode_guarded(panics_with_a_panicking_drop, b"abc");
                println!("THL not reached");
            }
            other => panic!("unknown scenario {other}"),
        }
    }

    /// The app's real panic hook, in a process of its own: a panic in the toast or popup
    /// picture check refuses only that picture and the next picture on the same thread is
    /// checked again; a panic outside the check, also later on the same thread, ends the
    /// process with exit code 2, and so does a second panic while the first one unwinds.
    #[test]
    fn the_real_hook_refuses_only_a_picture() {
        let run = |scenario: &str| {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "core::engine::tests::panic_hook_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("THL_PANIC_CHILD", scenario)
                .output()
                .expect("start the test binary");
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            assert_eq!(
                out.status.code(),
                Some(panicguard::CRASH_EXIT_CODE),
                "{scenario}: {stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!stdout.contains("THL not reached"), "{scenario}: {stdout}");
            stdout
        };
        let out = run("pictures");
        for line in [
            "THL toast refused: true",
            "THL popup refused: true, next popup picture: true",
            "THL next toast picture: true",
        ] {
            assert!(out.contains(line), "{line}: {out}");
        }
        assert!(run("popup-thread").contains("THL popup refused: true"));
        run("drop");
    }

    #[test]
    fn a_panicking_image_check_is_an_error() {
        assert_eq!(
            decode_guarded(panics_on_short, b"abc"),
            Err(toastimage::ImageError::Decode)
        );
    }

    /// #71 re-review: a panic in the image check refuses that toast, and the thread lives on.
    #[tokio::test(flavor = "current_thread")]
    async fn image_thread_survives_a_panic() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.image_decode = panics_on_short;
        let t = e.topics();
        e.on_message(
            &t.toast_rich(),
            br#"{"id":"bad","message":"m","image":"YWJj"}"#,
            false,
        );
        e.settle_images().await;
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let p = format!(r#"{{"id":"good","message":"m","image":"{png}"}}"#);
        e.on_message(&t.toast_rich(), p.as_bytes(), false);
        e.settle_images().await;
        assert_eq!(e.toast_answers(), vec!["bad:invalid"]);
        assert_eq!(e.platform.rich.len(), 1);
    }

    /// #71 re-review: a dead image thread is replaced once.
    #[tokio::test(flavor = "current_thread")]
    async fn a_dead_image_thread_is_restarted() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        // A queue whose thread is gone.
        let (dead, rx) = std::sync::mpsc::channel::<ImageJob>();
        drop(rx);
        e.image_thread = Some(ImageThread {
            jobs: dead,
            generation: 0,
            cancelled: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(false)),
        });
        let t = e.topics();
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let p = format!(r#"{{"id":"r","message":"m","image":"{png}"}}"#);
        e.on_message(&t.toast_rich(), p.as_bytes(), false);
        assert_eq!(e.preparing.len(), 1);
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 1);
        assert_eq!(e.toast_answers().len(), 0);
    }

    /// Pre-release review N5: a picture lost with a dead image thread expires alone; the
    /// pictures of the new thread are not given up with it.
    #[tokio::test(flavor = "current_thread")]
    async fn only_the_overdue_thread_is_given_up() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        let t = e.topics();
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let pic = |id: &str| format!(r#"{{"id":"{id}","message":"m","image":"{png}"}}"#);
        // "lost" went to thread 1, which then died with it.
        let (dead, rx) = std::sync::mpsc::channel::<ImageJob>();
        drop(rx);
        e.image_generation = 1;
        e.image_thread = Some(ImageThread {
            jobs: dead,
            generation: 1,
            cancelled: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(false)),
        });
        let lost = RichToast {
            id: "lost".into(),
            content: ToastContent {
                title: None,
                message: "m".into(),
            },
            image: None,
            buttons: Vec::new(),
            timeout: Duration::from_secs(10),
            received: Instant::now(),
        };
        let deadline = Instant::now();
        let serial = e.rich.next_serial();
        e.preparing.insert(
            serial,
            Preparing {
                toast: lost,
                deadline,
                generation: 1,
                released: false,
            },
        );
        // The next picture finds the thread dead and goes to thread 2.
        e.on_message(&t.toast_rich(), pic("new").as_bytes(), false);
        assert_eq!(e.image_thread.as_ref().map(|t| t.generation), Some(2));
        assert_eq!(e.preparing.len(), 2);
        // "lost" is overdue: only it is given up, thread 2 and its picture stay.
        e.expire_rich_toasts(Instant::now() + Duration::from_millis(1));
        assert_eq!(e.toast_answers().last().unwrap(), "lost:suppressed");
        assert_eq!(e.preparing.len(), 1);
        assert_eq!(e.image_thread.as_ref().map(|t| t.generation), Some(2));
        assert!(e.image_abandoned.is_none());
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 1);
        assert_eq!(e.toast_answers(), ["lost:suppressed"]);
    }

    /// #71 re-review: an image check that takes too long frees its slot as `suppressed`, and
    /// a late result for it does nothing.
    #[tokio::test(flavor = "current_thread")]
    async fn a_slow_image_check_is_given_up() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        let t = e.topics();
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let p = format!(r#"{{"id":"slow","message":"m","image":"{png}"}}"#);
        e.on_message(&t.toast_rich(), p.as_bytes(), false);
        assert_eq!(e.preparing.len(), 1);
        e.expire_rich_toasts(Instant::now() + PREPARE_TIMEOUT + Duration::from_secs(1));
        assert_eq!(e.preparing.len(), 0);
        assert!(e.image_thread.is_none());
        assert_eq!(e.toast_answers(), vec!["slow:suppressed"]);
        // The thread ends; a late result, if the check had already started, does nothing.
        wait_until_ended(e.image_abandoned.as_ref().expect("given up"));
        let rx = e.prepared_rx.as_mut().expect("receiver");
        if let Ok((serial, image)) = rx.try_recv() {
            e.on_image_ready(serial, image, Instant::now());
        }
        assert_eq!(e.platform.rich.len(), 0);
        assert_eq!(e.toast_answers().len(), 1);
    }

    /// Waits (bounded) until an image thread has ended.
    fn wait_until_ended(alive: &AtomicBool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "the image thread did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Holds the image check of [`held`] until released.
    static HOLD_IMAGES: AtomicBool = AtomicBool::new(true);
    /// Set once [`held`] has started on an image.
    static HELD_ENTERED: AtomicBool = AtomicBool::new(false);

    /// A stand-in for an image check that hangs until the test lets it go.
    fn held(bytes: &[u8]) -> Result<Vec<u8>, toastimage::ImageError> {
        HELD_ENTERED.store(true, Ordering::Release);
        while HOLD_IMAGES.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
        toastimage::sanitize(bytes)
    }

    /// Pre-release review L2: a given-up image thread takes no further job, and no second
    /// thread runs next to it; pictures meanwhile are `suppressed`, plain toasts still show.
    #[tokio::test(flavor = "current_thread")]
    async fn a_given_up_image_thread_is_not_doubled() {
        use crate::core::toastimage::tests::{b64, png_of};
        let mut e = engine();
        e.toast_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.image_decode = held;
        let t = e.topics();
        let png = b64(&png_of(4, 4, png::ColorType::Rgb));
        let pic = |id: &str| format!(r#"{{"id":"{id}","message":"m","image":"{png}"}}"#);
        e.on_message(&t.toast_rich(), pic("p1").as_bytes(), false);
        e.on_message(&t.toast_rich(), pic("p2").as_bytes(), false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !HELD_ENTERED.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "the image check did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        // p1 hangs, p2 waits behind it: both are given up.
        e.expire_rich_toasts(Instant::now() + PREPARE_TIMEOUT + Duration::from_secs(1));
        assert!(e.preparing.is_empty());
        assert!(e.image_thread.is_none());
        let alive = e.image_abandoned.clone().expect("given up");
        assert_eq!(e.toast_answers(), ["p1:suppressed", "p2:suppressed"]);
        // While it still runs: no second thread for a picture, a plain toast is shown.
        e.on_message(&t.toast_rich(), pic("p3").as_bytes(), false);
        assert!(e.preparing.is_empty() && e.image_thread.is_none());
        assert_eq!(e.toast_answers().last().unwrap(), "p3:suppressed");
        e.on_message(&t.toast_rich(), br#"{"id":"plain","message":"m"}"#, false);
        assert_eq!(e.platform.rich.len(), 1);
        // Released: it finishes p1, does not start on p2, and ends.
        HOLD_IMAGES.store(false, Ordering::Release);
        wait_until_ended(&alive);
        let rx = e.prepared_rx.as_mut().expect("receiver");
        let mut late = 0;
        while rx.try_recv().is_ok() {
            late += 1;
        }
        assert_eq!(late, 1);
        // The next picture gets a new thread.
        e.on_message(&t.toast_rich(), pic("p4").as_bytes(), false);
        assert_eq!(e.preparing.len(), 1);
        e.settle_images().await;
        assert_eq!(e.platform.rich.len(), 2);
        assert!(e.image_abandoned.is_none());
    }

    #[test]
    fn plaintext_warnings() {
        use crate::core::settings::Transport;
        let mut s = Settings {
            broker_host: "192.168.1.10".into(),
            ..Settings::default()
        };
        // TCP, private address, no credentials, no home list.
        assert_eq!(connection_warnings(&s), vec![Warning::PlaintextAnyNetwork]);
        s.home_gateway_macs = vec!["aa:bb:cc:dd:ee:ff".into()];
        assert_eq!(connection_warnings(&s), vec![]);
        // Credentials over plain text warn whatever the address.
        s.username = "user".into();
        assert_eq!(connection_warnings(&s), vec![Warning::PlaintextCredentials]);
        s.username.clear();
        s.password_protected = "00ff".into();
        s.transport = Transport::Ws;
        assert_eq!(connection_warnings(&s), vec![Warning::PlaintextCredentials]);
        // Public address.
        s.broker_host = "mqtt.example.com".into();
        assert_eq!(
            connection_warnings(&s),
            vec![Warning::PlaintextPublic, Warning::PlaintextCredentials]
        );
        // TLS: no plaintext warnings, self-signed is flagged.
        s.transport = Transport::Tls;
        s.home_gateway_macs.clear();
        assert_eq!(connection_warnings(&s), vec![]);
        s.allow_self_signed = true;
        assert_eq!(connection_warnings(&s), vec![Warning::SelfSigned]);
    }

    #[test]
    fn inbound_commands_are_rate_limited() {
        let mut e = engine();
        let t = e.topics();
        for _ in 0..20 {
            e.on_message(&t.toast_command(), b"spam", false);
        }
        assert_eq!(e.platform.toasts.len(), 5);
        let mut flips = 0;
        for i in 0..20 {
            let payload: &[u8] = if i % 2 == 0 { b"ON" } else { b"OFF" };
            let before = e.platform.muted;
            e.on_message(&t.mic_mute_command(), payload, false);
            if e.platform.muted != before {
                flips += 1;
            }
        }
        assert_eq!(flips, 2);
    }

    /// #59: statistics requests are rate limited like the other commands.
    #[test]
    fn stats_requests_are_rate_limited() {
        let mut e = engine();
        let t = e.topics();
        for _ in 0..10 {
            e.on_message(
                &t.stats_request(),
                br#"{"since":"2030-01-07T09:00:00Z"}"#,
                false,
            );
        }
        // 3 were answered (nothing to publish without a connection), 7 ignored: 3 of those
        // logged (1st, 2nd, 4th), 4 in the next summary.
        let later = Instant::now() + Duration::from_secs(61);
        assert_eq!(e.inbound_log.take_summary(later), Some(4));
    }

    /// #59 review: a publish that keeps failing is tried again once a minute, not every
    /// tick, and its warning is throttled.
    #[tokio::test(flavor = "current_thread")]
    async fn failing_hourly_publish_backs_off_and_is_throttled() {
        let mut e = engine();
        // Its event loop is gone: every publish fails to queue.
        e.conn = Some(idle_connection(&e, 1));
        let t0 = Instant::now();
        // Two minutes and a bit of ticks, one per second.
        for s in 0..=125 {
            e.publish_hourly_when_due(t0 + Duration::from_secs(s));
        }
        // Tried at the first tick and then about once a minute, not 126 times.
        assert_eq!(e.hourly_failures, 3, "at 0, 60 and 120 s");
        assert!(e.hourly_retry_at.is_some());
        assert_eq!(e.hourly_published, None);
        // Logged: the 1st and 2nd failure; the rest go into the summary.
        let later = Instant::now() + HOURLY_LOG_WINDOW;
        let summary = e.hourly_log.take_summary(later).unwrap_or(0);
        assert_eq!(u64::from(e.hourly_failures), 2 + summary);
        // A request from the companion is still answered (tried) at once.
        let before = e.hourly_failures;
        e.publish_hourly(Some(0));
        assert_eq!(e.hourly_failures, before + 1);
    }

    #[test]
    fn ignored_inbound_messages_are_counted_for_throttled_logging() {
        let mut e = engine();
        let t = e.topics();
        for _ in 0..100 {
            e.on_message(&t.mic_mute_command(), b"garbage", false);
        }
        // All 100 went through the throttle: 7 were logged (1, 2, 4, ..., 64), 93 are
        // reported in the next summary.
        let later = Instant::now() + Duration::from_secs(61);
        assert_eq!(e.inbound_log.take_summary(later), Some(93));
    }

    #[test]
    fn retained_commands_do_nothing() {
        let mut e = engine();
        let t = e.topics();
        e.on_message(&t.mic_mute_command(), b"ON", true);
        assert!(!e.platform.muted);
        e.on_message(&t.toast_command(), b"hello", true);
        assert_eq!(e.platform.toasts.len(), 0);
    }

    /// A wrong CA file that was kept while the transport did not use it: with TLS the app
    /// does not connect at all, so it never goes on without the file the user chose.
    #[test]
    fn a_wrong_ca_file_only_stops_tls() {
        use crate::core::settings::Transport;
        for transport in Transport::ALL {
            let mut e = engine();
            e.settings.broker_host = "ha.local".into();
            e.settings.ca_file = r"C:\certs\ca.exe".into();
            e.settings.transport = transport;
            let want = if transport.uses_tls() {
                MqttStatus::InvalidSettings
            } else {
                MqttStatus::Connecting
            };
            assert_eq!(e.desired_status(), want, "{transport:?}");
        }
    }

    #[test]
    fn desired_status_rules() {
        let mut e = engine();
        assert_eq!(e.desired_status(), MqttStatus::NotConfigured);
        e.settings.broker_host = "ha.local".into();
        assert_eq!(e.desired_status(), MqttStatus::Connecting);
        e.settings.home_gateway_macs = vec!["11:22:33:44:55:66".into()];
        e.check_network();
        assert_eq!(e.desired_status(), MqttStatus::Away);
        e.settings.home_gateway_macs = vec!["aa:bb:cc:dd:ee:ff".into()];
        e.check_network();
        assert_eq!(e.desired_status(), MqttStatus::Connecting);
        e.settings.mqtt_enabled = false;
        assert_eq!(e.desired_status(), MqttStatus::Disabled);
    }

    /// #20: a network change cuts a long back-off short, but not more than once per
    /// [`NETWORK_RESTART_MIN`], and never touches a working connection.
    #[test]
    fn network_change_restarts_a_waiting_connection_with_a_limit() {
        let now = Instant::now();
        assert!(restart_after_network_change(true, false, None, now));
        assert!(!restart_after_network_change(false, false, None, now));
        assert!(!restart_after_network_change(true, true, None, now));
        let recent = now.checked_sub(Duration::from_secs(5));
        assert!(!restart_after_network_change(true, false, recent, now));
        let old = now.checked_sub(NETWORK_RESTART_MIN);
        assert!(restart_after_network_change(true, false, old, now));
    }

    /// A connection that never connects, for tests that only need `self.conn` set.
    fn idle_connection(e: &Engine<Fake>, generation: u64) -> Connection {
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        let (client, _eventloop) = rumqttc::AsyncClient::new(opts, 8);
        Connection {
            client: MqttClient::v4(client),
            task: tokio::spawn(async {}),
            generation,
            connected: true,
            connected_since: None,
            topics: e.topics(),
            pin: None,
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn gateway_change_looks_the_broker_up_again() {
        let (mut e, mut rx) = Engine::new(
            EngineConfig {
                data_dir: std::env::temp_dir().join("thl-engine-n3"),
                machine_name: "TEST-PC".into(),
                teams_log_dir: None,
                windows_dutch: false,
            },
            Fake::default(),
            Arc::new(Shared::default()),
            Settings {
                broker_host: "broker.invalid".into(),
                ..Settings::default()
            },
            Stats::default(),
        );
        e.conn = Some(idle_connection(&e, 7));
        // The first check sees new gateways: the name is looked up for this connection.
        e.check_network();
        let got = tokio::time::timeout(Duration::from_secs(15), rx.recv()).await;
        assert!(matches!(got, Ok(Some((7, MqttEvent::Resolved(_))))));
        // Same gateways again: no new lookup.
        e.check_network();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rx.try_recv().is_err());
        // With TLS no lookup is needed at all.
        e.gateways.clear();
        e.settings.transport = crate::core::settings::Transport::Tls;
        e.check_network();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn resolved_private_address_overrules_the_name() {
        let s = Settings {
            broker_host: "mqtt.example.com".into(),
            home_gateway_macs: vec!["aa:bb:cc:dd:ee:ff".into()],
            ..Settings::default()
        };
        assert_eq!(connection_warnings(&s), vec![Warning::PlaintextPublic]);
        assert_eq!(connection_warnings_for(&s, true), Vec::<Warning>::new());
        let mut e = engine();
        e.settings = s;
        e.on_resolved(&["192.168.20.72".parse().unwrap()]);
        assert_eq!(e.private_broker.as_deref(), Some("mqtt.example.com"));
        e.on_resolved(&["192.168.20.72".parse().unwrap(), "8.8.8.8".parse().unwrap()]);
        assert_eq!(e.private_broker, None);
        assert!(
            e.shared
                .snapshot()
                .warnings
                .contains(&Warning::PlaintextPublic)
        );
        // A failed lookup (reported as no addresses) drops an earlier private result (L5).
        e.on_resolved(&["10.0.0.5".parse().unwrap()]);
        assert!(e.private_broker.is_some());
        e.on_resolved(&[]);
        assert_eq!(e.private_broker, None);
        assert!(e.shared.snapshot().private_broker.is_none());
    }

    #[test]
    fn gateway_lists_compare_in_any_order() {
        let a = vec!["aa".to_owned(), "bb".to_owned()];
        let b = vec!["bb".to_owned(), "aa".to_owned()];
        assert!(same_gateways(&a, &b));
        assert!(!same_gateways(&a, &["aa".to_owned()]));
        assert!(same_gateways(&[], &[]));
    }

    #[test]
    fn reinstall_leftover_info_is_not_a_duplicate() {
        let mut e = engine();
        e.settings.installation_id = "a1b2c3a1b2c3a1b2".into();
        let t = e.topics();
        // On subscribe the broker sends the retained info of the previous installation of
        // this PC (another id), before our own publish comes back: not a duplicate.
        e.on_message(&t.info(), br#"{"installation":"0bd1d00bd1d00bd1"}"#, true);
        e.on_message(&t.info(), br#"{"installation":"a1b2c3a1b2c3a1b2"}"#, false);
        assert!(
            !e.shared
                .snapshot()
                .warnings
                .contains(&Warning::DuplicateDeviceId)
        );
        // After our own echo, a different id is another PC.
        e.on_message(&t.info(), br#"{"installation":"ffeeddffeeddffee"}"#, false);
        assert!(
            e.shared
                .snapshot()
                .warnings
                .contains(&Warning::DuplicateDeviceId)
        );
    }

    #[test]
    fn remove_app_data_clears_configs_info_and_availability() {
        let e = engine();
        let t = e.topics();
        let topics = forget_topics(&t, "PC");
        assert!(topics.contains(&t.info()));
        assert!(topics.contains(&t.availability()));
        // Every config, and the state and attributes of every entity that has a state.
        let stateful: Vec<_> = discovery::ENTITIES
            .iter()
            .filter(|e| e.component != discovery::Component::Notify)
            .collect();
        for e in &stateful {
            assert!(topics.contains(&t.state(e.key)), "{}", e.key);
            assert!(topics.contains(&t.attributes(e.key)), "{}", e.key);
        }
        assert!(topics.contains(&t.state("meeting_minutes_today")));
        // Protocol 2 (#59): the hourly statistics too.
        assert!(topics.contains(&t.stats_hourly()));
        assert_eq!(
            topics.len(),
            discovery::all_configs(&t, "PC").len()
                + 2 * stateful.len()
                + 2
                + t.extra_retained().len()
        );
        // Only our own topics.
        assert!(
            topics
                .iter()
                .all(|x| x.starts_with(&t.base()) || x.starts_with("homeassistant/"))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn remove_app_data_reports_clears_that_did_not_go_out() {
        let (mut e, mut rx) = Engine::new(
            EngineConfig {
                data_dir: std::env::temp_dir().join("thl-engine-56"),
                machine_name: "TEST-PC".into(),
                teams_log_dir: None,
                windows_dutch: false,
            },
            Fake::default(),
            Arc::new(Shared::default()),
            Settings::default(),
            Stats::default(),
        );
        let planned = forget_topics(&e.topics(), "TEST-PC").len();
        // Its event loop is gone, so nothing can be queued.
        e.conn = Some(idle_connection(&e, 3));
        let started = Instant::now();
        let report = e.go_offline(&mut rx, true).await;
        assert_eq!(
            report,
            ShutdownReport {
                planned,
                unsent: planned
            }
        );
        assert!(!report.complete());
        assert!(started.elapsed() < SHUTDOWN_GUI_WAIT);
        // Set up but not connected now (away from home, after resume): reported as unsent.
        e.settings.broker_host = "broker.invalid".into();
        assert_eq!(
            e.go_offline(&mut rx, true).await,
            ShutdownReport {
                planned,
                unsent: planned
            }
        );
        // A normal quit while not connected reports nothing.
        assert!(e.go_offline(&mut rx, false).await.complete());
        // With MQTT off, or never set up, there is nothing to clear and nothing to report.
        e.settings.mqtt_enabled = false;
        assert!(e.go_offline(&mut rx, true).await.complete());
        e.settings.mqtt_enabled = true;
        e.settings.broker_host.clear();
        assert!(e.go_offline(&mut rx, true).await.complete());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn waiting_for_acks_is_bounded_and_stops_when_the_connection_drops() {
        let (tx, mut rx) = mqtt::channel();
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        // The event loop stays alive but is never polled: queued, never acknowledged.
        let (client, _eventloop) = rumqttc::AsyncClient::new(opts, 8);
        let client = MqttClient::v4(client);
        for _ in 0..3 {
            client.publish("t", b"", true).unwrap();
        }
        assert_eq!(client.counter().pending(), 3);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        assert!(!wait_for_acks(&client, 5, &mut rx, deadline).await);
        assert!(tokio::time::Instant::now() >= deadline);
        assert_eq!(client.counter().pending(), 3);

        // A drop of another connection does not count; one of ours ends the wait.
        tx.send((4, MqttEvent::Disconnected("old".into())))
            .await
            .unwrap();
        tx.send((5, MqttEvent::Disconnected("gone".into())))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        assert!(wait_for_acks(&client, 5, &mut rx, deadline).await);
        assert!(tokio::time::Instant::now() < deadline);
    }

    #[test]
    fn timing_payloads_show_unknown_as_none() {
        let t = Timing {
            current_meeting_minutes: 12,
            minutes_since_last_meeting: None,
        };
        assert_eq!(
            timing_payloads(&t),
            [
                ("current_meeting_minutes", "12".to_owned()),
                ("minutes_since_last_meeting", "None".to_owned())
            ]
        );
        for (k, _) in timing_payloads(&t) {
            assert!(discovery::ENTITIES.iter().any(|e| e.key == k), "{k}");
        }
        let t = Timing {
            current_meeting_minutes: 0,
            minutes_since_last_meeting: Some(7),
        };
        assert_eq!(timing_payloads(&t)[1].1, "7");
        let ts: jiff::Timestamp = "2030-01-02T08:05:59.9Z".parse().unwrap();
        assert_eq!(floor_to_minute(ts).to_string(), "2030-01-02T08:05:00Z");
    }

    #[test]
    fn a_meeting_ended_by_sleep_ends_when_it_was_last_seen() {
        let seen: jiff::Timestamp = "2030-01-07T09:30:00Z".parse().unwrap();
        let wall: jiff::Timestamp = "2030-01-07T11:00:00Z".parse().unwrap();
        let woke = Instant::now();
        // Ends right after waking up: it ended when the PC went to sleep.
        assert_eq!(meeting_end_time(Some((seen, woke)), woke, wall), seen);
        // Went on after waking up, or no sleep at all: now.
        let later = woke + GAP_END_GRACE;
        assert_eq!(meeting_end_time(Some((seen, woke)), later, wall), wall);
        assert_eq!(meeting_end_time(None, woke, wall), wall);
    }

    #[test]
    fn teams_log_health_follows_the_log_and_teams() {
        use super::super::logparse::fixtures::{CALL_ACTIVE, PRESENCE_BUSY};
        use std::io::Write as _;
        // Without a log folder: not found.
        let e = engine();
        assert_eq!(e.log_health(Instant::now()), LogHealth::NotFound);

        let dir = std::env::temp_dir().join(format!("thl-engine-7-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("MSTeams_2030-01-02_08-00-00.00.log");
        std::fs::write(&file, format!("{PRESENCE_BUSY}\n")).unwrap();
        let (mut e, _rx) = Engine::new(
            EngineConfig {
                data_dir: std::env::temp_dir().join("thl-engine-7-data"),
                machine_name: "TEST-PC".into(),
                teams_log_dir: Some(dir.clone()),
                windows_dutch: false,
            },
            Fake::default(),
            Arc::new(Shared::default()),
            Settings::default(),
            Stats::default(),
        );
        e.startup();
        let now = Instant::now();
        assert_eq!(e.log_health(now), LogHealth::Ok);
        let later = now + loghealth::STALE_AFTER + Duration::from_secs(1);
        // Teams not running (or unknown): a quiet log is fine.
        assert_eq!(e.log_health(later), LogHealth::Ok);
        // Teams runs and writes nothing readable for an hour: stale.
        e.teams_running_since = Some(now);
        assert_eq!(e.log_health(later), LogHealth::Stale);
        // A new line is read: fine again.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        writeln!(f, "{CALL_ACTIVE}").unwrap();
        drop(f);
        e.poll_logs(later);
        assert_eq!(e.log_health(later), LogHealth::Ok);
        // The log file is gone: not found.
        std::fs::remove_file(&file).unwrap();
        e.poll_logs(later);
        assert_eq!(e.log_health(later), LogHealth::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_app_data_with_another_pc_only_marks_offline() {
        let e = engine();
        let t = e.topics();
        let offline = vec![(t.availability(), &b"offline"[..])];
        // A normal quit: offline, since a clean disconnect sends no last will, and the
        // meeting summary is cleared.
        assert_eq!(
            offline_publishes(&t, "PC", false, false),
            vec![(t.meeting(), &b""[..]), (t.availability(), &b"offline"[..])]
        );
        // Another PC shares the device id: its device stays, but ours goes offline.
        assert_eq!(offline_publishes(&t, "PC", true, true), offline);
        // Remove app data alone: every retained topic is cleared.
        let cleared = offline_publishes(&t, "PC", true, false);
        assert_eq!(cleared.len(), forget_topics(&t, "PC").len());
        assert!(cleared.iter().all(|(_, p)| p.is_empty()));
    }

    #[test]
    fn duplicate_device_id_is_detected_from_info() {
        let mut e = engine();
        e.settings.installation_id = "a1b2c3a1b2c3a1b2".into();
        let t = e.topics();
        // Our own echo and older versions without an id: nothing.
        e.on_message(&t.info(), br#"{"installation":"a1b2c3a1b2c3a1b2"}"#, true);
        e.on_message(&t.info(), br#"{"version":"0.1.0"}"#, true);
        assert!(
            !e.shared
                .snapshot()
                .warnings
                .contains(&Warning::DuplicateDeviceId)
        );
        e.on_message(&t.info(), br#"{"installation":"ffeeddffeeddffee"}"#, true);
        e.on_message(&t.info(), br#"{"installation":"ffeeddffeeddffee"}"#, false);
        let w = e.shared.snapshot().warnings;
        assert_eq!(
            w.iter()
                .filter(|w| **w == Warning::DuplicateDeviceId)
                .count(),
            1
        );
    }

    /// #6: the displays and the mains power are published together with the other signals,
    /// a flapping dock is waited out, and what cannot be read is unknown, never 0 or off.
    #[test]
    fn displays_and_power() {
        let mut e = engine();
        let s = Duration::from_secs;
        let t0 = Instant::now();
        let payload = |e: &Engine<Fake>, key: &str| {
            signal_payload(&e.published.snapshot(), key)
                .unwrap()
                .into_owned()
        };
        for key in ["display_count", "docked", "on_ac_power"] {
            assert_eq!(payload(&e, key), "None", "{key}");
        }
        let set = |e: &mut Engine<Fake>, count, docked, power| {
            e.platform.raw.displays = Displays { count, docked };
            e.platform.raw.on_ac_power = power;
        };
        set(&mut e, Some(2), Tri::On, Tri::On);
        e.sample(false, t0);
        e.sample(false, t0 + s(5));
        assert_eq!(payload(&e, "display_count"), "2");
        assert_eq!(payload(&e, "docked"), "ON");
        assert_eq!(payload(&e, "on_ac_power"), "ON");
        // The dock drops both displays, and the power over USB-C, for a moment.
        set(&mut e, Some(0), Tri::Off, Tri::Off);
        e.sample(false, t0 + s(6));
        e.sample(false, t0 + s(9));
        set(&mut e, Some(2), Tri::On, Tri::On);
        e.sample(false, t0 + s(10));
        e.sample(false, t0 + s(20));
        assert_eq!(payload(&e, "display_count"), "2");
        assert_eq!(payload(&e, "on_ac_power"), "ON");
        // Away from the desk.
        set(&mut e, Some(1), Tri::Off, Tri::Off);
        e.sample(false, t0 + s(21));
        e.sample(false, t0 + s(26));
        assert_eq!(payload(&e, "display_count"), "1");
        assert_eq!(payload(&e, "docked"), "OFF");
        assert_eq!(payload(&e, "on_ac_power"), "OFF");
        // Remote Desktop: not readable.
        set(&mut e, None, Tri::Unknown, Tri::Unknown);
        e.sample(false, t0 + s(27));
        e.sample(false, t0 + s(32));
        for key in ["display_count", "docked", "on_ac_power"] {
            assert_eq!(payload(&e, key), "None", "{key}");
        }
    }

    /// #6: Windows may refuse to list the displays behind the lock screen. That does not make
    /// them unknown; after unlocking, the reading itself counts again.
    #[tokio::test(flavor = "current_thread")]
    async fn displays_stay_during_a_lock() {
        let mut e = engine();
        let (_tx, mut rx) = mqtt::channel();
        let s = Duration::from_secs;
        let t0 = Instant::now();
        let payload = |e: &Engine<Fake>, key: &str| {
            signal_payload(&e.published.snapshot(), key)
                .unwrap()
                .into_owned()
        };
        let set = |e: &mut Engine<Fake>, count, docked| {
            e.platform.raw.displays = Displays { count, docked };
        };
        set(&mut e, Some(3), Tri::On);
        e.sample(false, t0);
        e.sample(false, t0 + s(5));
        assert_eq!(payload(&e, "display_count"), "3");
        // The reading fails just before the lock is known, and all the time after it.
        set(&mut e, None, Tri::Unknown);
        e.sample(false, t0 + s(6));
        e.on_platform(PlatformEvent::SessionLocked(true), &mut rx)
            .await;
        for n in [8, 14, 36, 600] {
            e.sample(false, t0 + s(n));
            assert_eq!(payload(&e, "display_count"), "3", "{n}");
            assert_eq!(payload(&e, "docked"), "ON", "{n}");
        }
        // Undocked behind the lock screen: no longer known, never still "docked".
        e.platform.raw.monitors += 1;
        e.sample(false, t0 + s(601));
        e.sample(false, t0 + s(606));
        assert_eq!(payload(&e, "display_count"), "None");
        assert_eq!(payload(&e, "docked"), "None");
        // Unlocked away from the desk.
        e.on_platform(PlatformEvent::SessionLocked(false), &mut rx)
            .await;
        set(&mut e, Some(1), Tri::Off);
        e.sample(false, t0 + s(608));
        e.sample(false, t0 + s(613));
        assert_eq!(payload(&e, "display_count"), "1");
        assert_eq!(payload(&e, "docked"), "OFF");
        // Still not readable without a lock: unknown.
        set(&mut e, None, Tri::Unknown);
        e.sample(false, t0 + s(614));
        e.sample(false, t0 + s(619));
        assert_eq!(payload(&e, "display_count"), "None");
        assert_eq!(payload(&e, "docked"), "None");
    }

    #[test]
    fn stats_payload_keys_match_discovery() {
        let s = Summary::default();
        for (k, _) in stats_payloads(&s) {
            assert!(discovery::ENTITIES.iter().any(|e| e.key == k), "{k}");
        }
        for k in SIGNAL_KEYS {
            assert!(discovery::ENTITIES.iter().any(|e| e.key == k), "{k}");
        }
        assert!(history_payload(&s).starts_with("{\"history\""));
    }

    /// #94: without an updater, a request is answered `not_available` and nothing else
    /// happens; with one, it is handed over with its id and the updater answers.
    #[test]
    fn update_requests_go_to_the_updater() {
        let mut e = engine();
        let t = e.topics();
        e.on_message(&t.update_install(), br#"{"id":"r1"}"#, false);
        assert_eq!(
            e.update_results(),
            vec![
                serde_json::json!({"id": "r1", "result": "refused", "reason": "not_available", "version": null})
            ]
        );
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        let mut e = engine().with_update_requests(Box::new(move |id| {
            seen.lock().unwrap().push(id);
            Handover::Passed
        }));
        e.on_message(&t.update_install(), br#"{"id":"r2"}"#, false);
        // Retained and invalid requests never reach the updater and get no answer.
        e.on_message(&t.update_install(), br#"{"id":"r3"}"#, true);
        e.on_message(
            &t.update_install(),
            br#"{"id":"r4","url":"https://evil.example/x.exe"}"#,
            false,
        );
        assert_eq!(*got.lock().unwrap(), vec!["r2".to_owned()]);
        assert_eq!(e.update_results().len(), 0);
        // An updater that is gone: not available.
        let mut e = engine().with_update_requests(Box::new(|_| Handover::Gone));
        e.on_message(&t.update_install(), br#"{"id":"r5"}"#, false);
        assert_eq!(e.update_results()[0]["reason"], "not_available");
        // A busy updater (#103 review B1): busy at once, one final answer.
        let mut e = engine().with_update_requests(Box::new(|_| Handover::Busy));
        e.on_message(&t.update_install(), br#"{"id":"r6"}"#, false);
        assert_eq!(
            e.update_results(),
            vec![
                serde_json::json!({"id": "r6", "result": "refused", "reason": "busy", "version": null})
            ]
        );
    }

    /// #94: 3 requests, then one per 10 minutes; the rest are answered `rate_limited`
    /// (themselves limited) and never reach the updater.
    #[test]
    fn update_requests_are_rate_limited() {
        let got = Arc::new(Mutex::new(0u32));
        let seen = got.clone();
        let mut e = engine().with_update_requests(Box::new(move |_| {
            *seen.lock().unwrap() += 1;
            Handover::Passed
        }));
        let t = e.topics();
        for i in 0..20 {
            let p = format!(r#"{{"id":"r{i}"}}"#);
            e.on_message(&t.update_install(), p.as_bytes(), false);
        }
        assert_eq!(*got.lock().unwrap(), 3);
        let answers = e.update_results();
        assert_eq!(answers.len(), 5);
        for a in &answers {
            assert_eq!(a["result"], "refused");
            assert_eq!(a["reason"], "rate_limited");
        }
        assert_eq!(answers[0]["id"], "r3");
    }

    /// #94: the updater's answers go out on `update/result`.
    #[tokio::test(flavor = "current_thread")]
    async fn update_answers_are_published() {
        let (mut e, mut rx) = cmd_engine(Settings::default());
        e.on_cmd(
            EngineCmd::UpdateAnswer(RemoteAnswer::new(
                "r1",
                RemoteResult::Waiting(crate::core::install::Version(0, 3, 0)),
            )),
            &mut rx,
        )
        .await;
        assert_eq!(
            e.update_results(),
            vec![
                serde_json::json!({"id": "r1", "result": "waiting", "reason": null, "version": "0.3.0"})
            ]
        );
    }

    // ---- Camera popups (#101) ----

    fn popup_engine() -> Engine<Fake> {
        let mut e = engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.popup_answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e
    }

    fn popup_png() -> String {
        toastimage::tests::b64(&toastimage::tests::png_of(32, 18, png::ColorType::Rgb))
    }

    fn send_popup(e: &mut Engine<Fake>, id: &str, extra: &str) {
        let t = e.topics();
        let p = format!(
            r#"{{"id":"{id}","title":"Door","image":"{}"{extra}}}"#,
            popup_png()
        );
        e.on_message(&t.popup_show(), p.as_bytes(), false);
    }

    /// Waits for checked popup pictures from the image thread and hands them over, until
    /// no popup is being decoded any more.
    fn pump_popups(e: &mut Engine<Fake>, now: Instant) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while e
            .popup
            .as_ref()
            .is_some_and(|p| matches!(p.stage, PopupStage::Decoding { .. }))
        {
            assert!(
                Instant::now() < deadline,
                "no picture from the image thread"
            );
            let got = e.popup_rx.as_mut().unwrap().try_recv();
            match got {
                Ok(d) => e.on_popup_decoded(d, now),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Every `popup/result` so far, as (id, reason).
    fn popup_answers(e: &Engine<Fake>) -> Vec<(String, String)> {
        let topic = e.topics().popup_result();
        e.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, p)| {
                let v: serde_json::Value = serde_json::from_str(p).unwrap();
                let clicked = v["reason"] == "clicked";
                assert_eq!(v["elapsed_ms"].is_u64(), clicked, "{p}");
                assert_eq!(v.as_object().unwrap().len(), 2 + usize::from(clicked));
                (
                    v["id"].as_str().unwrap().to_owned(),
                    v["reason"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn answers_for(e: &Engine<Fake>, id: &str) -> Vec<String> {
        popup_answers(e)
            .into_iter()
            .filter(|(i, _)| i == id)
            .map(|(_, r)| r)
            .collect()
    }

    /// #101: a popup is shown with its title, width and picture, closes at its timeout,
    /// and is answered exactly once.
    #[test]
    fn popup_shows_and_times_out_with_one_answer() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", r#","timeout":20,"width":1200"#);
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups.len(), 1);
        let (serial, view) = &e.platform.popups[0];
        assert_eq!(view.title.as_deref(), Some("Door"));
        assert_eq!(view.width, 1200);
        assert_eq!(view.timeout, Duration::from_secs(20));
        assert_eq!((view.image.width, view.image.height), (32, 18));
        let serial = *serial;
        assert_eq!(popup_answers(&e).len(), 0, "no answer while it is open");
        // Sharing that begins now is watched for (#3).
        assert!(e.toast_on_screen_until.is_some());
        e.popup_tick(t0 + Duration::from_secs(19));
        assert_eq!(e.platform.popups_hidden.len(), 0);
        e.popup_tick(t0 + Duration::from_secs(20));
        assert_eq!(e.platform.popups_hidden, [serial]);
        assert_eq!(answers_for(&e, "a"), ["timeout"]);
        // Nothing more on later ticks, nor for a late click.
        e.popup_tick(t0 + Duration::from_secs(30));
        e.on_popup_outcome(serial, popup::Outcome::Clicked);
        assert_eq!(popup_answers(&e).len(), 1);
    }

    #[test]
    fn popup_click_closes_it() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        let serial = e.platform.popups[0].0;
        // An event for another popup changes nothing.
        e.on_popup_outcome(serial + 7, popup::Outcome::Clicked);
        assert_eq!(popup_answers(&e).len(), 0);
        e.on_popup_outcome(serial, popup::Outcome::Clicked);
        assert_eq!(answers_for(&e, "a"), ["clicked"]);
        assert_eq!(e.platform.popups_hidden, [serial]);
        e.on_popup_outcome(serial, popup::Outcome::Clicked);
        e.popup_tick(t0 + Duration::from_secs(60));
        assert_eq!(popup_answers(&e).len(), 1);
        // A window that cannot be shown: suppressed.
        e.platform.popup_fails = true;
        send_popup(&mut e, "b", "");
        pump_popups(&mut e, t0);
        assert_eq!(answers_for(&e, "b"), ["suppressed"]);
        assert!(e.popup.is_none());
    }

    const ACTIONS: &str = r#","path":"/lovelace/door","buttons":[
        {"id":"talk","title":"Talk","path":"/lovelace/talk"},
        {"id":"open","title":"Open","confirm":true}]"#;

    /// Every `popup/result` so far, as it went out.
    fn popup_results(e: &Engine<Fake>) -> Vec<serde_json::Value> {
        let topic = e.topics().popup_result();
        e.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, p)| {
                let mut v: serde_json::Value = serde_json::from_str(p).unwrap();
                // Another number every time; only a click has it.
                let elapsed = v.as_object_mut().unwrap().remove("elapsed_ms");
                let clicked = v["reason"] == "clicked";
                assert_eq!(elapsed.is_some_and(|e| e.is_u64()), clicked, "{p}");
                v
            })
            .collect()
    }

    /// Every click says how long after the request it was made, as the window saw it: also
    /// when the engine gets to it much later, or the PC slept in between.
    #[test]
    fn a_click_says_how_old_its_popup_was() {
        let elapsed = |e: &Engine<Fake>| -> Vec<u64> {
            let topic = e.topics().popup_result();
            e.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| *t == topic)
                .filter_map(|(_, p)| {
                    let v: serde_json::Value = serde_json::from_str(p).unwrap();
                    v["elapsed_ms"].as_u64()
                })
                .collect()
        };
        let mut e = popup_engine();
        let t0 = Instant::now();
        let s = show_door(&mut e, "a", t0);
        let received = e.popup.as_ref().unwrap().received;
        let after = |ms: u64| received + Duration::from_millis(ms);
        // A button that leaves the popup open, and one that closes it.
        e.on_popup_outcome_at(s, popup::Outcome::Button(0), after(4200));
        e.on_popup_outcome_at(s, popup::Outcome::Button(2), after(9001));
        // A click on the picture; the clock never gives a negative time.
        let s = show_door(&mut e, "b", t0);
        let before = e.popup.as_ref().unwrap().received;
        e.on_popup_outcome_at(s, popup::Outcome::Clicked, before);
        // A close without a click has no time.
        let s = show_door(&mut e, "c", t0);
        e.on_popup_outcome_at(s, popup::Outcome::Failed, after(5000));
        assert_eq!(elapsed(&e), [4200, 9001, 0]);
    }

    /// Shows a popup with [`ACTIONS`]; returns its serial.
    fn show_actions(e: &mut Engine<Fake>, id: &str, now: Instant) -> u64 {
        send_popup(e, id, ACTIONS);
        pump_popups(e, now);
        e.platform.popups.last().unwrap().0
    }

    /// `popup_actions`: the chosen button is in the one answer, and only a page of the
    /// user's own address opens.
    #[test]
    fn popup_buttons_answer_once_and_open_only_their_page() {
        let mut e = popup_engine();
        e.settings.ha_url = "https://ha.example.com:8123/".into();
        e.settings.language = super::super::settings::LanguagePref::English;
        let t0 = Instant::now();
        let s = show_actions(&mut e, "a", t0);
        let view = &e.platform.popups[0].1;
        assert!(view.opens);
        assert_eq!(view.buttons[0].confirm, None);
        assert_eq!(
            view.buttons[1].confirm.as_deref(),
            Some("Click again: Open")
        );
        assert_eq!(e.platform.pages.len(), 0, "nothing opens without a click");
        // A button without a page.
        e.on_popup_outcome(s, popup::Outcome::Button(1));
        assert_eq!(
            popup_results(&e),
            [serde_json::json!({"id":"a","button":"open","reason":"clicked"})]
        );
        assert_eq!(e.platform.pages.len(), 0);
        assert_eq!(e.platform.popups_hidden, [s]);
        // The same click again, or another one: too late.
        e.on_popup_outcome(s, popup::Outcome::Button(1));
        e.on_popup_outcome(s, popup::Outcome::Button(0));
        e.on_popup_outcome(s, popup::Outcome::Clicked);
        assert_eq!(popup_results(&e).len(), 1);
        assert_eq!(e.platform.pages.len(), 0);
        // A button with a page.
        let s = show_actions(&mut e, "b", t0);
        e.on_popup_outcome(s, popup::Outcome::Button(0));
        assert_eq!(popup_results(&e)[1]["button"], "talk");
        assert_eq!(
            e.platform.pages,
            ["https://ha.example.com:8123/lovelace/talk"]
        );
        // The picture: the popup's own page, and an answer without a button.
        let s = show_actions(&mut e, "c", t0);
        e.on_popup_outcome(s, popup::Outcome::Clicked);
        assert_eq!(
            popup_results(&e)[2],
            serde_json::json!({"id":"c","reason":"clicked"})
        );
        assert_eq!(
            e.platform.pages[1],
            "https://ha.example.com:8123/lovelace/door"
        );
        // Closed with another mouse button: nothing opens.
        let s = show_actions(&mut e, "d", t0);
        e.on_popup_outcome(s, popup::Outcome::Closed);
        assert_eq!(popup_results(&e)[3]["reason"], "clicked");
        assert_eq!(e.platform.pages.len(), 2);
        assert_eq!(e.platform.toasts.len(), 0);
    }

    /// Without the address on this PC nothing opens; the answer still goes out and a toast
    /// says what is missing.
    #[test]
    fn popup_page_needs_the_address_of_this_pc() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        for (n, url) in ["", "https://ha.example.com/x"].into_iter().enumerate() {
            e.settings.ha_url = url.into();
            let s = show_actions(&mut e, &format!("p{n}"), t0);
            e.on_popup_outcome(s, popup::Outcome::Clicked);
            assert_eq!(popup_results(&e).len(), n + 1);
            assert_eq!(e.platform.pages.len(), 0);
            assert_eq!(e.platform.toasts.len(), n + 1);
        }
    }

    /// `ha_open_in_app` decides where a page opens, not which one.
    #[test]
    fn popup_page_opens_in_the_app_only_when_chosen() {
        let mut e = popup_engine();
        e.settings.ha_url = "https://ha.example.com".into();
        let t0 = Instant::now();
        for (id, on) in [("a", false), ("b", true)] {
            e.settings.ha_open_in_app = on;
            let s = show_actions(&mut e, id, t0);
            e.on_popup_outcome(s, popup::Outcome::Clicked);
        }
        assert_eq!(
            e.platform.pages,
            ["https://ha.example.com/lovelace/door"; 2]
        );
        assert_eq!(e.platform.pages_in_app, [false, true]);
        assert!(!managed::state_payload(&e.settings).contains("in_app"));
    }

    /// A wrong address in a settings file edited by hand does not stop MQTT (review N2);
    /// another wrong field still does.
    #[test]
    fn a_wrong_home_assistant_address_does_not_stop_mqtt() {
        let mut e = popup_engine();
        e.settings.mqtt_enabled = true;
        e.settings.broker_host = "broker.example.com".into();
        e.home = HomeState::AnyNetwork;
        e.settings.ha_url = "https://ha.example.com/lovelace".into();
        assert_eq!(e.desired_status(), MqttStatus::Connecting);
        e.settings.discovery_prefix = "no spaces".into();
        assert_eq!(e.desired_status(), MqttStatus::InvalidSettings);
    }

    /// Titles and pages stay out of the log (review N5).
    #[test]
    fn popup_debug_output_holds_no_titles_or_pages() {
        let mut e = popup_engine();
        show_actions(&mut e, "a", Instant::now());
        let p = e.popup.as_mut().unwrap();
        p.title = Some("secret-title".into());
        p.path = Some("/secret-page".into());
        p.buttons[0].title = "secret-button".into();
        p.buttons[0].path = Some("/secret-page".into());
        let text = format!("{p:?}");
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("talk"), "{text}");
    }

    /// A click that crosses the end of the popup does nothing: no button in the answer, no
    /// page.
    #[test]
    fn popup_buttons_end_with_the_popup() {
        let mut e = popup_engine();
        e.settings.ha_url = "https://ha.example.com".into();
        let t0 = Instant::now();
        let s = show_actions(&mut e, "a", t0);
        e.popup_tick(t0 + Duration::from_secs(15));
        e.on_popup_outcome(s, popup::Outcome::Button(0));
        let s = show_actions(&mut e, "b", t0);
        e.session_locked = Tri::On;
        e.popup_tick(t0 + Duration::from_secs(1));
        e.on_popup_outcome(s, popup::Outcome::Button(1));
        e.session_locked = Tri::Off;
        assert_eq!(answers_for(&e, "a"), ["timeout"]);
        assert_eq!(answers_for(&e, "b"), ["suppressed"]);
        assert_eq!(e.platform.pages.len(), 0);
        // Still on the screen behind a newer one: its buttons work, with its own answer.
        let s = show_actions(&mut e, "c", t0);
        send_popup(&mut e, "d", "");
        e.on_popup_outcome(s, popup::Outcome::Button(0));
        let last = popup_results(&e).pop().unwrap();
        assert_eq!(
            last,
            serde_json::json!({"id":"c","button":"talk","reason":"clicked"})
        );
        assert_eq!(e.platform.pages.len(), 1);
        assert_eq!(e.popup.as_ref().unwrap().id, "d");
    }

    /// The address stays on this PC: not in any message, whatever the settings say.
    #[test]
    fn the_home_assistant_address_never_goes_to_the_broker() {
        let mut e = popup_engine();
        e.settings.ha_url = "https://secret-host.example".into();
        let t0 = Instant::now();
        let s = show_actions(&mut e, "a", t0);
        e.on_popup_outcome(s, popup::Outcome::Clicked);
        e.publish_everything();
        let sent = e.sent.lock().unwrap();
        assert!(!sent.is_empty());
        for (t, p) in sent.iter() {
            assert!(!p.contains("secret-host"), "{t}");
        }
        assert!(!managed::state_payload(&e.settings).contains("secret-host"));
    }

    /// #101: one popup at a time; a new one replaces the current one, on the screen or
    /// still being checked, and each gets exactly one answer.
    #[test]
    fn a_new_popup_replaces_the_current_one() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        let first = e.platform.popups[0].0;
        send_popup(&mut e, "b", "");
        // a stays on the screen until a newer picture passed its checks (review N1).
        assert_eq!(answers_for(&e, "a").len(), 0);
        assert_eq!(e.platform.popups_hidden.len(), 0);
        // Replaced while its picture is still being checked.
        send_popup(&mut e, "c", "");
        assert_eq!(answers_for(&e, "b"), ["replaced"]);
        assert_eq!(answers_for(&e, "a").len(), 0);
        pump_popups(&mut e, t0);
        assert_eq!(answers_for(&e, "a"), ["replaced"]);
        assert_eq!(e.platform.popups_hidden, [first]);
        assert_eq!(e.platform.popups.len(), 2, "only a and c were shown");
        assert_eq!(e.popup.as_ref().unwrap().id, "c");
        e.popup_tick(t0 + Duration::from_secs(15));
        assert_eq!(answers_for(&e, "c"), ["timeout"]);
        // A late picture of b changes nothing.
        let late = popup::prepare(&toastimage::tests::png_of(2, 2, png::ColorType::Rgb));
        e.on_popup_image(2, late, t0);
        assert_eq!(e.platform.popups.len(), 2);
        assert_eq!(popup_answers(&e).len(), 3);
    }

    /// Review N1: a broken new picture leaves the good popup on the screen; only the new
    /// request answers `invalid`.
    #[test]
    fn a_broken_new_picture_leaves_the_popup_on_the_screen() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        let first = e.platform.popups[0].0;
        let gif = toastimage::tests::b64(b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x00");
        let p = format!(r#"{{"id":"g","image":"{gif}"}}"#);
        let t = e.topics();
        e.on_message(&t.popup_show(), p.as_bytes(), false);
        // While g is checked, a's id is still open.
        send_popup(&mut e, "a", "");
        assert_eq!(answers_for(&e, "a"), ["duplicate"]);
        pump_popups(&mut e, t0);
        assert_eq!(answers_for(&e, "g"), ["invalid"]);
        assert_eq!(answers_for(&e, "a"), ["duplicate"]);
        assert_eq!(e.platform.popups_hidden.len(), 0);
        assert!(e.popup_prev.is_none());
        let cur = e.popup.as_ref().unwrap();
        assert_eq!(cur.id, "a");
        assert!(matches!(cur.stage, PopupStage::Shown { .. }));
        // It still answers for itself.
        e.on_popup_outcome(first, popup::Outcome::Clicked);
        assert_eq!(answers_for(&e, "a"), ["duplicate", "clicked"]);
        assert_eq!(e.platform.popups_hidden, [first]);
        assert!(e.popup.is_none());
    }

    /// Review N1: the popup on the screen keeps its own timeout and click while a newer
    /// one is checked, and both end when the PC locks, each with one answer.
    #[test]
    fn the_popup_behind_a_newer_one_keeps_its_own_life() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", r#","timeout":5"#);
        pump_popups(&mut e, t0);
        let first = e.platform.popups[0].0;
        send_popup(&mut e, "b", "");
        e.popup_tick(t0 + Duration::from_secs(6));
        assert_eq!(answers_for(&e, "a"), ["timeout"]);
        assert_eq!(e.platform.popups_hidden, [first]);
        pump_popups(&mut e, t0);
        assert_eq!(
            answers_for(&e, "a"),
            ["timeout"],
            "no replaced after its timeout"
        );
        assert_eq!(e.platform.popups.len(), 2);

        // A click on the popup behind a newer one.
        let second = e.platform.popups[1].0;
        send_popup(&mut e, "c", "");
        e.on_popup_outcome(second, popup::Outcome::Clicked);
        assert_eq!(answers_for(&e, "b"), ["clicked"]);

        // Locking ends the one on the screen and the one being checked.
        pump_popups(&mut e, t0);
        send_popup(&mut e, "d", "");
        e.end_popups(popup::Reason::Suppressed);
        assert_eq!(answers_for(&e, "c"), ["suppressed"]);
        assert_eq!(answers_for(&e, "d"), ["suppressed"]);
        assert!(e.popup.is_none() && e.popup_prev.is_none());
        assert_eq!(popup_answers(&e).len(), 4);
    }

    #[test]
    fn a_popup_with_the_open_id_is_a_duplicate() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        send_popup(&mut e, "a", "");
        assert_eq!(answers_for(&e, "a"), ["duplicate"]);
        assert_eq!(e.platform.popups.len(), 1, "the open one stays");
        e.popup_tick(t0 + Duration::from_secs(15));
        assert_eq!(answers_for(&e, "a"), ["duplicate", "timeout"]);
    }

    #[test]
    fn refused_popups_are_answered_invalid() {
        let mut e = popup_engine();
        let t = e.topics();
        let t0 = Instant::now();
        e.on_message(
            &t.popup_show(),
            br#"{"id":"w","image":"AAAA","width":5000}"#,
            false,
        );
        assert_eq!(answers_for(&e, "w"), ["invalid"]);
        // A picture that is no PNG or JPEG: refused after the check.
        let gif = toastimage::tests::b64(b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x00");
        let p = format!(r#"{{"id":"g","image":"{gif}"}}"#);
        e.on_message(&t.popup_show(), p.as_bytes(), false);
        pump_popups(&mut e, t0);
        assert_eq!(answers_for(&e, "g"), ["invalid"]);
        assert_eq!(e.platform.popups.len(), 0);
        // Without a usable id there is nobody to answer.
        e.on_message(&t.popup_show(), br#"{"image":"AAAA"}"#, false);
        assert_eq!(popup_answers(&e).len(), 2);
    }

    /// #101: never shown while the screen is shared (no queue), the session is locked,
    /// Windows wants quiet, or in a call with popups during calls off.
    #[test]
    fn popups_are_suppressed_by_the_privacy_rules() {
        let t0 = Instant::now();
        // Sharing, in either toast mode: answered at once, nothing queued or decoded.
        for mode in [
            screenshare::SharingToasts::Queue,
            screenshare::SharingToasts::Drop,
        ] {
            let mut e = sharing_engine();
            e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
            e.settings.sharing_toasts = mode;
            window_says(&mut e, Some(true), t0);
            send_popup(&mut e, "s", "");
            assert_eq!(answers_for(&e, "s"), ["suppressed"], "{mode:?}");
            assert!(e.popup.is_none() && e.popup_worker.is_none());
            assert_eq!(e.held.len(), 0, "never queued");
        }
        // Locked.
        let mut e = popup_engine();
        e.session_locked = Tri::On;
        send_popup(&mut e, "l", "");
        assert_eq!(answers_for(&e, "l"), ["suppressed"]);
        // Do not disturb / full screen.
        let mut e = popup_engine();
        e.platform.quiet = Some(true);
        send_popup(&mut e, "q", "");
        assert_eq!(answers_for(&e, "q"), ["suppressed"]);
        // Unknown states show it.
        let mut e = popup_engine();
        e.platform.quiet = None;
        send_popup(&mut e, "u", "");
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups.len(), 1);
        // In a call: shown by default, suppressed with the setting off.
        assert!(Settings::default().popup_in_meeting);
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        window_says(&mut e, Some(false), t0);
        window_says(&mut e, Some(false), t0 + DEBOUNCE);
        assert_eq!(*e.published.in_meeting.get(), Tri::On);
        e.settings.popup_in_meeting = false;
        send_popup(&mut e, "m", "");
        assert_eq!(answers_for(&e, "m"), ["suppressed"]);
        e.settings.popup_in_meeting = true;
        send_popup(&mut e, "m2", "");
        pump_popups(&mut e, t0 + DEBOUNCE);
        // In a call it first asks for a fresh look at the Teams window (none on its way
        // here, so it is shown at once).
        assert!(e.platform.share_checks > 0);
        assert_eq!(e.platform.popups.len(), 1);
    }

    /// #101: a popup on the screen goes as soon as it may no longer be there.
    #[test]
    fn a_shown_popup_is_taken_away() {
        let t0 = Instant::now();
        // Sharing begins.
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        window_says(&mut e, Some(false), t0);
        send_popup(&mut e, "s", "");
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups.len(), 1);
        window_says(&mut e, Some(true), t0 + Duration::from_secs(1));
        assert_eq!(answers_for(&e, "s"), ["suppressed"]);
        assert_eq!(e.platform.popups_hidden.len(), 1);
        // The session locks: see `locking_the_session_closes_the_popup`.
        // Do not disturb comes on: the next tick.
        let mut e = popup_engine();
        send_popup(&mut e, "q", "");
        pump_popups(&mut e, t0);
        e.platform.quiet = Some(true);
        e.popup_tick(t0 + Duration::from_secs(1));
        assert_eq!(answers_for(&e, "q"), ["suppressed"]);
        assert_eq!(e.platform.popups_hidden.len(), 1);
        // The app stops.
        let mut e = popup_engine();
        send_popup(&mut e, "x", "");
        pump_popups(&mut e, t0);
        e.end_rich_toasts();
        assert_eq!(answers_for(&e, "x"), ["suppressed"]);
        // Also while its picture is still being checked.
        let mut e = popup_engine();
        send_popup(&mut e, "y", "");
        e.end_rich_toasts();
        assert_eq!(answers_for(&e, "y"), ["suppressed"]);
    }

    /// #107 point 10: with an old popup on the screen and a new one waiting for its look,
    /// one tick asks Windows' quiet state (which logs when it says quiet) only once.
    #[test]
    fn one_tick_reads_the_popup_conditions_once() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.popup_answer_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.platform.share_check_ok = true;
        e.platform.looks_frozen = true;
        window_says(&mut e, Some(false), t0);
        send_popup(&mut e, "a", r#","timeout":60"#);
        pump_popups(&mut e, t0);
        assert!(e.popup_checking());
        e.platform.looks_frozen = false;
        window_says(&mut e, Some(false), t0 + s(1));
        e.popup_tick(t0 + s(1));
        assert_eq!(e.platform.popups.len(), 1, "a is on the screen");
        // b waits for its own look, which does not come in time.
        e.platform.looks_frozen = true;
        send_popup(&mut e, "b", "");
        pump_popups(&mut e, t0 + s(2));
        assert!(e.popup_checking());
        assert!(e.popup_prev.is_some(), "a is still on the screen behind b");
        let before = e.platform.quiet_reads;
        e.popup_tick(t0 + s(2) + screenshare::CHECK_WAIT);
        assert_eq!(e.platform.quiet_reads - before, 1);
        assert_eq!(e.platform.popups.len(), 2, "b is shown after its wait");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn locking_the_session_closes_the_popup() {
        let mut e = popup_engine();
        let (_tx, mut rx) = mqtt::channel();
        let t0 = Instant::now();
        send_popup(&mut e, "l", "");
        pump_popups(&mut e, t0);
        e.on_platform(PlatformEvent::SessionLocked(true), &mut rx)
            .await;
        assert_eq!(answers_for(&e, "l"), ["suppressed"]);
        assert_eq!(e.platform.popups_hidden.len(), 1);
        e.on_platform(
            PlatformEvent::Popup {
                serial: e.platform.popups[0].0,
                outcome: popup::Outcome::Clicked,
                at: Instant::now(),
            },
            &mut rx,
        )
        .await;
        assert_eq!(popup_answers(&e).len(), 1, "a late click is ignored");
    }

    /// #101 with #3: during a call the popup waits for a fresh look at the Teams window;
    /// a look that finds sharing refuses it, one that does not shows it.
    #[test]
    fn during_a_call_a_popup_waits_for_a_fresh_look() {
        let t0 = Instant::now();
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.platform.share_check_ok = true;
        e.platform.looks_frozen = true;
        window_says(&mut e, Some(false), t0);
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        assert!(e.popup_checking());
        e.popup_tick(t0 + Duration::from_secs(1));
        assert_eq!(e.platform.popups.len(), 0, "the look is not in yet");
        // The look comes in and finds sharing.
        e.platform.looks_frozen = false;
        window_says(&mut e, Some(true), t0 + Duration::from_secs(1));
        e.popup_tick(t0 + Duration::from_secs(1));
        assert_eq!(answers_for(&e, "a"), ["suppressed"]);
        assert_eq!(e.platform.popups.len(), 0);
        // Another call where the look finds no sharing.
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        e.platform.share_check_ok = true;
        e.platform.looks_frozen = true;
        window_says(&mut e, Some(false), t0);
        send_popup(&mut e, "b", "");
        pump_popups(&mut e, t0);
        assert!(e.popup_checking());
        // No answer within the wait: shown after it.
        e.popup_tick(t0 + screenshare::CHECK_WAIT);
        assert_eq!(e.platform.popups.len(), 1);
        assert_eq!(popup_answers(&e).len(), 0);
    }

    /// #101: a picture check that hangs is given up (`suppressed`), and while that thread
    /// still runs no second one is started.
    #[test]
    fn a_hanging_picture_check_is_given_up() {
        static STARTED: AtomicBool = AtomicBool::new(false);
        fn slow(_: &[u8]) -> Result<PopupImage, toastimage::ImageError> {
            STARTED.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(300));
            Err(toastimage::ImageError::Decode)
        }
        let mut e = popup_engine();
        e.popup_decode = slow;
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        // The check has begun (and hangs) before the engine gives up on it.
        let wait = Instant::now() + Duration::from_secs(5);
        while !STARTED.load(Ordering::Acquire) {
            assert!(Instant::now() < wait);
            std::thread::sleep(Duration::from_millis(2));
        }
        e.popup_tick(t0 + POPUP_DECODE_TIMEOUT + Duration::from_secs(1));
        assert_eq!(answers_for(&e, "a"), ["suppressed"]);
        send_popup(&mut e, "b", "");
        assert_eq!(
            answers_for(&e, "b"),
            ["suppressed"],
            "the old check still runs"
        );
        std::thread::sleep(Duration::from_millis(600));
        e.popup_decode = popup::prepare;
        send_popup(&mut e, "c", "");
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups.len(), 1);
    }

    /// #101: the rate limits; answers without a popup are limited too.
    #[test]
    fn popup_requests_are_rate_limited() {
        let mut e = engine();
        for i in 0..8 {
            e.platform.quiet = Some(true);
            send_popup(&mut e, &format!("r{i}"), "");
        }
        // Five requests pass the request limit, then answers stop at their own limit.
        assert_eq!(popup_answers(&e).len(), 5);
    }

    /// #101: the picture stays in memory: nothing is written to the data folder.
    #[test]
    fn popups_write_nothing_to_disk() {
        let dir = std::env::temp_dir().join(format!("thl-popup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = EngineConfig {
            data_dir: dir.clone(),
            machine_name: "TEST-PC".into(),
            teams_log_dir: None,
            windows_dutch: false,
        };
        let (mut e, _rx) = Engine::new(
            cfg,
            Fake::default(),
            Arc::new(Shared::default()),
            Settings::default(),
            Stats::default(),
        );
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups.len(), 1);
        e.popup_tick(t0 + Duration::from_secs(15));
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), 0, "{files:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const DOOR: &str = r#","timeout":60,"buttons":[
        {"id":"open","title":"Open door","confirm":true,"keep_open":true},
        {"id":"light","title":"Light","keep_open":true},
        {"id":"talk","title":"Talk","path":"/lovelace/talk"}]"#;

    fn show_door(e: &mut Engine<Fake>, id: &str, now: Instant) -> u64 {
        send_popup(e, id, DOOR);
        pump_popups(e, now);
        e.platform.popups.last().unwrap().0
    }

    fn feedback(e: &mut Engine<Fake>, id: &str, button: &str, ok: bool, retained: bool) {
        let topic = e.topics().popup_feedback();
        let p =
            serde_json::json!({"id": id, "button": button, "ok": ok, "text": "Opened"}).to_string();
        e.on_message(&topic, p.as_bytes(), retained);
    }

    fn labels(e: &Engine<Fake>) -> Vec<(u64, u8, &str)> {
        e.platform
            .popup_buttons
            .iter()
            .map(|(s, b, st)| (*s, *b, st.label.as_str()))
            .collect()
    }

    /// `popup_keep_open`: the answer goes out at once and only once, the popup stays and
    /// takes pictures, shows the feedback, and says when it closes.
    #[test]
    fn a_kept_open_popup_answers_at_once_and_stays() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        let s = show_door(&mut e, "a", t0);
        let view = &e.platform.popups[0].1;
        assert_eq!(view.buttons[0].busy.as_deref(), Some("Busy…"));
        assert_eq!(view.buttons[2].busy, None);
        assert!(e.keep_popup_open(s, 0, t0));
        let clicked =
            serde_json::json!({"id": "a", "button": "open", "open": true, "reason": "clicked"});
        assert_eq!(popup_results(&e), [clicked]);
        assert_eq!(e.platform.popups_hidden, [] as [u64; 0]);
        // Not again, however it comes in.
        for _ in 0..5 {
            e.on_popup_outcome(s, popup::Outcome::Button(0));
        }
        assert_eq!(popup_results(&e).len(), 1);
        // The app says nothing about the door by itself.
        assert_eq!(labels(&e), []);
        send_update(
            &mut e,
            "a",
            &toastimage::tests::png_of(16, 9, png::ColorType::Rgb),
        );
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates, [(s, 16, 9)]);
        feedback(&mut e, "a", "open", true, false);
        assert_eq!(labels(&e), [(s, 0, "✓ Opened")]);
        assert_eq!(
            e.platform.popup_buttons[0].2.spoken,
            "Open door: Done. Opened"
        );
        // Only the first feedback counts, and there is no "no answer" after it.
        feedback(&mut e, "a", "open", false, false);
        e.popup_tick(t0 + Duration::from_secs(19));
        assert_eq!(labels(&e).len(), 1);
        assert_eq!(e.platform.popups_hidden, [] as [u64; 0]);
        // 20 s after the click, not at its timeout of 60 s.
        e.popup_tick(t0 + Duration::from_secs(20));
        assert_eq!(e.platform.popups_hidden, [s]);
        assert_eq!(
            popup_results(&e)[1],
            serde_json::json!({"id": "a", "reason": "timeout"})
        );
        // Too late: nothing happens.
        feedback(&mut e, "a", "open", false, false);
        e.on_popup_outcome(s, popup::Outcome::Button(1));
        assert_eq!((labels(&e).len(), popup_results(&e).len()), (1, 2));
    }

    /// Without feedback the button says so after 15 s; feedback after that is still true.
    #[test]
    fn a_kept_open_popup_without_feedback_says_so() {
        let s = Duration::from_secs;
        let mut e = popup_engine();
        let t0 = Instant::now();
        // Just before its timeout would be over: it stays 20 s from the click.
        let serial = show_door(&mut e, "a", t0);
        let click = t0 + s(59);
        assert!(e.keep_popup_open(serial, 0, click));
        e.popup_tick(click + s(14));
        assert_eq!(labels(&e), []);
        e.popup_tick(click + s(15));
        e.popup_tick(click + s(16));
        assert_eq!(labels(&e), [(serial, 0, "No answer from Home Assistant")]);
        let f = popup::Feedback {
            id: "a".into(),
            button: "open".into(),
            ok: false,
            text: None,
        };
        // It comes at the last moment, and can still be read.
        e.on_popup_feedback(&f, click + s(19));
        assert_eq!(labels(&e)[1], (serial, 0, "✕ Failed"));
        e.popup_tick(click + s(23));
        assert_eq!(e.platform.popups_hidden, [] as [u64; 0]);
        e.popup_tick(click + s(24));
        assert_eq!(e.platform.popups_hidden, [serial]);
    }

    /// Feedback reaches only a clicked button of the popup on the screen, and never clicks.
    #[test]
    fn popup_feedback_that_does_not_belong_is_dropped() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        let s = show_door(&mut e, "a", t0);
        feedback(&mut e, "a", "open", true, false);
        assert_eq!(labels(&e), [], "not clicked");
        assert!(e.keep_popup_open(s, 0, t0));
        feedback(&mut e, "a", "open", true, true);
        feedback(&mut e, "b", "open", true, false);
        feedback(&mut e, "a", "light", true, false);
        feedback(&mut e, "a", "talk", true, false);
        feedback(&mut e, "a", "other", true, false);
        assert_eq!(labels(&e), []);
        assert_eq!(popup_results(&e).len(), 1);
        assert_eq!(e.platform.pages, [] as [String; 0]);
        feedback(&mut e, "a", "open", true, false);
        assert_eq!(labels(&e).len(), 1);
    }

    /// The other buttons go on: one that also stays, and one that closes the popup.
    #[test]
    fn the_other_buttons_of_a_kept_open_popup_go_on() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        let s = show_door(&mut e, "a", t0);
        assert!(e.keep_popup_open(s, 0, t0));
        assert!(e.keep_popup_open(s, 1, t0 + Duration::from_secs(1)));
        feedback(&mut e, "a", "light", true, false);
        assert_eq!(labels(&e), [(s, 1, "✓ Opened")]);
        e.on_popup_outcome(s, popup::Outcome::Button(2));
        assert_eq!(e.platform.popups_hidden, [s]);
        let r = popup_results(&e);
        assert_eq!(r.len(), 3);
        assert_eq!(
            (&r[1]["button"], &r[1]["open"]),
            (&serde_json::json!("light"), &serde_json::json!(true))
        );
        assert_eq!(
            r[2],
            serde_json::json!({"id": "a", "button": "talk", "reason": "clicked"})
        );
    }

    /// The privacy gate and a second ring end it like any popup, each with one last message.
    #[test]
    fn a_kept_open_popup_still_goes_at_once() {
        let t0 = Instant::now();
        let mut e = sharing_engine();
        e.popup_limit = TokenBucket::new(100, Duration::from_millis(1));
        window_says(&mut e, Some(false), t0);
        let s = show_door(&mut e, "s", t0);
        assert!(e.keep_popup_open(s, 0, t0));
        window_says(&mut e, Some(true), t0 + Duration::from_secs(1));
        assert_eq!(e.platform.popups_hidden, [s]);
        assert_eq!(
            popup_results(&e)[1..],
            [serde_json::json!({"id": "s", "reason": "suppressed"})]
        );
        let mut e = popup_engine();
        let a = show_door(&mut e, "a", t0);
        // Clicked while the next popup is still being checked.
        send_popup(&mut e, "b", DOOR);
        assert!(e.keep_popup_open(a, 0, t0));
        pump_popups(&mut e, t0);
        assert_eq!(e.platform.popups_hidden, [a]);
        assert_eq!(
            popup_results(&e)[1..],
            [serde_json::json!({"id": "a", "reason": "replaced"})]
        );
        // The result of the first door does not show on the new popup.
        feedback(&mut e, "a", "open", true, false);
        e.popup_tick(t0 + Duration::from_secs(16));
        assert_eq!(labels(&e), []);
    }

    fn send_update(e: &mut Engine<Fake>, id: &str, png: &[u8]) {
        let t = e.topics();
        let p = format!(
            r#"{{"id":"{id}","image":"{}"}}"#,
            toastimage::tests::b64(png)
        );
        e.on_message(&t.popup_update(), p.as_bytes(), false);
    }

    /// Hands over what the image thread has checked, once it is done with the update.
    fn pump_update(e: &mut Engine<Fake>, now: Instant) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while e
            .popup_worker
            .as_ref()
            .is_some_and(|w| w.updating.load(Ordering::Acquire))
        {
            assert!(Instant::now() < deadline, "the update is still checked");
            std::thread::sleep(Duration::from_millis(5));
        }
        while let Ok(d) = e.popup_rx.as_mut().unwrap().try_recv() {
            e.on_popup_decoded(d, now);
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        toastimage::tests::png_of(w, h, png::ColorType::Rgb)
    }

    /// A newer picture goes to the open popup; its time and its one answer do not change
    /// (`popup_refresh`).
    #[test]
    fn popup_update_changes_only_the_picture() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", r#","timeout":20"#);
        // Before it is on the screen: dropped.
        send_update(&mut e, "a", &png(8, 8));
        pump_popups(&mut e, t0);
        pump_update(&mut e, t0);
        let serial = e.platform.popups[0].0;
        assert_eq!(e.platform.popup_updates, []);
        send_update(&mut e, "a", &png(16, 9));
        pump_update(&mut e, t0 + Duration::from_secs(19));
        assert_eq!(e.platform.popup_updates, [(serial, 16, 9)]);
        assert_eq!(e.platform.popups.len(), 1, "not shown again");
        assert_eq!(popup_answers(&e).len(), 0);
        // The timeout is still the first one.
        e.popup_tick(t0 + Duration::from_secs(20));
        assert_eq!(answers_for(&e, "a"), ["timeout"]);
        // Late: nothing, also no answer.
        send_update(&mut e, "a", &png(16, 9));
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates.len(), 1);
        assert_eq!(popup_answers(&e).len(), 1);
    }

    /// Another id, a retained message and a bad picture change nothing; the good picture
    /// stays and the next good one still comes through.
    #[test]
    fn popup_update_refuses_what_does_not_belong() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        send_update(&mut e, "b", &png(4, 4));
        let t = e.topics().popup_update();
        let good = format!(
            r#"{{"id":"a","image":"{}"}}"#,
            toastimage::tests::b64(&png(4, 4))
        );
        e.on_message(&t, good.as_bytes(), true);
        e.on_message(&t, b"nonsense", false);
        let mut broken = png(4, 4);
        broken.truncate(broken.len() / 2);
        send_update(&mut e, "a", &broken);
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates, []);
        assert!(e.popup.is_some());
        assert_eq!(e.platform.popups_hidden, [] as [u64; 0]);
        assert_eq!(popup_answers(&e).len(), 0);
        send_update(&mut e, "a", &png(4, 4));
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates.len(), 1);
    }

    /// Pictures never pile up: while one is being checked the next are skipped, and there is
    /// a rate limit besides. A new popup does not wait for them.
    #[test]
    fn popup_updates_do_not_pile_up() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        e.popup_worker
            .as_ref()
            .unwrap()
            .updating
            .store(true, Ordering::Release);
        send_update(&mut e, "a", &png(4, 4));
        e.popup_worker
            .as_ref()
            .unwrap()
            .updating
            .store(false, Ordering::Release);
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates, []);
        for _ in 0..10 {
            send_update(&mut e, "a", &png(4, 4));
            pump_update(&mut e, t0);
        }
        assert!(
            (2..=4).contains(&e.platform.popup_updates.len()),
            "{}",
            e.platform.popup_updates.len()
        );
        // Checked, but the popup was replaced before the result came in.
        let n = e.platform.popup_updates.len();
        e.popup_update_limit = TokenBucket::popup_updates();
        send_update(&mut e, "a", &png(4, 4));
        send_popup(&mut e, "b", "");
        pump_popups(&mut e, t0);
        pump_update(&mut e, t0);
        assert_eq!(answers_for(&e, "a"), ["replaced"]);
        let b = e.platform.popups[1].0;
        assert!(e.platform.popup_updates[n..].iter().all(|u| u.0 != b));
    }

    /// A picture thread that died while it checked a picture does not stop the refresh: the
    /// next picture starts a new thread.
    #[test]
    fn popup_updates_go_on_after_a_dead_thread() {
        let mut e = popup_engine();
        let t0 = Instant::now();
        send_popup(&mut e, "a", "");
        pump_popups(&mut e, t0);
        // Its receiver is gone and nobody clears `updating` any more.
        let w = e.popup_worker.as_mut().unwrap();
        w.jobs = std::sync::mpsc::channel().0;
        w.updating.store(true, Ordering::Release);
        w.alive = Arc::new(AtomicBool::new(false));
        send_update(&mut e, "a", &png(4, 4));
        pump_update(&mut e, t0);
        assert_eq!(e.platform.popup_updates.len(), 1);
        assert!(
            !e.popup_worker
                .as_ref()
                .unwrap()
                .updating
                .load(Ordering::Acquire)
        );
    }

    #[test]
    fn popup_refresh_is_a_capability() {
        assert!(discovery::CAPABILITIES.contains(&discovery::CAP_POPUP_REFRESH));
    }

    /// #101: `popup_image` is announced in `features`, without a new `protocol`.
    #[test]
    fn popup_image_is_a_capability() {
        assert!(discovery::CAPABILITIES.contains(&discovery::CAP_POPUP_IMAGE));
        assert_eq!(discovery::INFO_PROTOCOL, 1);
    }
}
