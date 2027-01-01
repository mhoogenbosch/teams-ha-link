//! [`Platform`] implementation for Windows. Lives on the engine thread (COM MTA).
//!
//! Every source is read with standard-user rights. When one fails (for example access denied
//! by a policy), the signal becomes `unknown` and the feature is listed as limited in the UI;
//! the app never asks for elevation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use teams_ha_link::core::audiooutput::AudioOutput;
use teams_ha_link::core::capture;
use teams_ha_link::core::engine::{Feature, LimitReason, Platform, PlatformError, PlatformEvent};
use teams_ha_link::core::hapage::HaPage;
use teams_ha_link::core::hardware::Displays;
use teams_ha_link::core::popup::{ButtonStatus, PopupImage, PopupView};
use teams_ha_link::core::signals::{RawInputs, Tri};
use teams_ha_link::core::toast::{self as toast_text, ToastContent};
use tokio::sync::mpsc::UnboundedSender;
use windows::UI::Notifications::ToastNotification;
use zeroize::Zeroizing;

use super::audio::Audio;
use super::camera::CameraMonitor;
use super::popup::PopupHost;
use super::uia::UiaProbe;
use super::{consent, dpapi, hardware, network, process, toast};
use teams_ha_link::core::camerabutton::CameraWatch;
use teams_ha_link::core::micbutton::MicMissNotice;
use teams_ha_link::core::probe::ProbeStatus;

pub struct WinPlatform {
    audio: Option<Audio>,
    /// Camera use from the sensor activity monitor; `None` = fall back to the registry.
    camera: Option<CameraMonitor>,
    uia: Option<UiaProbe>,
    teams_pids: HashSet<u32>,
    ui_muted: Option<bool>,
    /// What the Teams window last said about the camera (#125).
    ui_camera: CameraWatch,
    /// What the Teams window last said about screen sharing (#3).
    ui_sharing: Option<bool>,
    /// The screen-sharing detection is on (#3).
    share_on: bool,
    /// A call at the last sample: Teams had an open microphone, or the engine sees one
    /// (`meeting_hint`, also from the Teams log), so the window can be looked at (#3).
    in_call: bool,
    /// The engine's `in_meeting` (#3 review K1): a call joined without audio.
    meeting_hint: bool,
    /// Finished looks at the window for screen sharing (#3 review N1, K5a).
    share_looks: u64,
    /// Once per call, logs that the microphone button was not recognised (v0.3.1).
    mic_miss: MicMissNotice,
    /// The same for the camera button (#125).
    camera_miss: MicMissNotice,
    /// The default communications playback device as last read (#4): read again on a
    /// device notification and on every full evaluation.
    output: (AudioOutput, Option<String>),
    /// The displays as last read (#6) and the desktop's number of monitors at that moment:
    /// read again on every full evaluation and when that number changes.
    displays: (Displays, i32),
    limits: BTreeMap<u8, (Feature, LimitReason)>,
    /// For the outcome of rich toasts (#59).
    tx: UnboundedSender<PlatformEvent>,
    /// Shown rich toasts, until the engine is done with them.
    rich: HashMap<u64, ToastNotification>,
    /// The latest plain toasts, to take them off the screen before a confirmation question
    /// (pre-release review N1). Bounded: older ones have long left the screen.
    plain: std::collections::VecDeque<ToastNotification>,
    /// Tag of the next plain toast.
    plain_tag: u64,
    /// The camera popup window's thread (#101), started at the first popup.
    popup: Option<PopupHost>,
}

/// How many plain toasts are kept for [`Platform::hide_plain_toasts`].
const PLAIN_KEPT: usize = 8;

fn slot(f: Feature) -> u8 {
    f as u8
}

impl WinPlatform {
    pub fn new(tx: UnboundedSender<PlatformEvent>) -> Self {
        let mut p = Self {
            audio: None,
            camera: None,
            uia: None,
            teams_pids: HashSet::new(),
            ui_muted: None,
            ui_camera: CameraWatch::default(),
            ui_sharing: None,
            share_on: false,
            in_call: false,
            meeting_hint: false,
            share_looks: 0,
            mic_miss: MicMissNotice::default(),
            camera_miss: MicMissNotice::default(),
            output: (AudioOutput::Unknown, None),
            displays: (Displays::default(), -1),
            limits: BTreeMap::new(),
            tx: tx.clone(),
            rich: HashMap::new(),
            plain: std::collections::VecDeque::new(),
            plain_tag: 0,
            popup: None,
        };
        match Audio::new(tx) {
            Ok(a) => p.audio = Some(a),
            Err(e) => p.limit(Feature::AudioSessions, &e),
        }
        match CameraMonitor::start() {
            Ok(c) => p.camera = Some(c),
            Err(e) => {
                tracing::warn!(error = %e, "camera activity monitor not available; using the privacy registry");
            }
        }
        match UiaProbe::start() {
            Ok(u) => p.uia = Some(u),
            Err(e) => p.limit(Feature::UiAutomation, &e),
        }
        p
    }

    pub fn limit(&mut self, f: Feature, e: &PlatformError) {
        if !self.limits.contains_key(&slot(f)) {
            tracing::warn!(feature = f.name(), error = %e, "feature limited");
        }
        self.limits.insert(slot(f), (f, e.reason()));
    }

    /// The displays and the mains power (#6). Not readable is unknown here; the engine keeps
    /// the last displays while the session is locked (`DisplayHold`). A failed reading is
    /// tried again at the next sample, so unlocking does not wait for the full round.
    fn hardware(&mut self, full: bool) -> (Displays, Tri) {
        let monitors = hardware::monitors();
        if full || monitors != self.displays.1 || self.displays.0.count.is_none() {
            let d = hardware::displays().unwrap_or_else(|e| {
                tracing::debug!(error = %e, "could not read the displays");
                Displays::default()
            });
            self.displays = (d, monitors);
        }
        let power = hardware::on_ac_power().unwrap_or_else(|e| {
            tracing::debug!(error = %e, "could not read the power status");
            Tri::Unknown
        });
        (self.displays.0, power)
    }

    pub fn ok(&mut self, f: Feature) {
        if self.limits.remove(&slot(f)).is_some() {
            tracing::info!(feature = f.name(), "feature available again");
        }
    }
}

impl Platform for WinPlatform {
    fn sample(&mut self, full: bool) -> RawInputs {
        let mut raw = RawInputs::default();
        // Before the scan: camera reports applied before this moment name processes that
        // existed when the list was taken (pre-release review M1).
        let listed_at = std::time::Instant::now();
        let processes_known = match process::scan() {
            Ok(p) => {
                self.ok(Feature::ProcessList);
                raw.teams_running = Tri::from_bool(p.running());
                if let Some(c) = self.camera.as_ref() {
                    c.prune(listed_at, &p.all);
                }
                self.teams_pids = p.tree;
                true
            }
            Err(e) => {
                // Unknown is not "off": without a process list we cannot tell whether Teams
                // has audio sessions, so those signals stay unknown.
                self.limit(Feature::ProcessList, &e);
                self.teams_pids.clear();
                false
            }
        };
        // One pass over the capture sessions: Teams' own (meeting detection) and any app's
        // (microphone in use, #75).
        let capture = self.audio.as_ref().map(|a| a.capture(&self.teams_pids));

        // Microphone and camera use (#75): documented sources first, the privacy registry
        // only when they do not work. Errors are kept per source (#76 review N4).
        let mic = capture::mic_signal(
            capture
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|c| c.any),
            || consent::usage("microphone"),
        );
        let cam = capture::camera_signals(
            self.camera.as_ref().map(|c| c.usage(&self.teams_pids)),
            processes_known,
            || consent::usage("webcam"),
        );
        let (mut mic_use_err, mut cam_err) = (None, None);
        raw.mic_in_use = mic.unwrap_or_else(|e| {
            mic_use_err = Some(e);
            Tri::Unknown
        });
        (raw.camera_in_use, raw.teams_camera_in_use) = cam.unwrap_or_else(|e| {
            cam_err = Some(e);
            (Tri::Unknown, Tri::Unknown)
        });
        match capture::capture_error(mic_use_err, cam_err) {
            Some(e) => self.limit(Feature::PrivacyRegistry, &e),
            None => self.ok(Feature::PrivacyRegistry),
        }

        let mut audio_err = None;
        let mut mic_err = None;
        if let Some(a) = self.audio.as_mut() {
            if full && let Err(e) = a.ensure_endpoint() {
                mic_err = Some(e);
            }
            if !processes_known {
                raw.teams_capture_active = Tri::Unknown;
                raw.teams_render_active = Tri::Unknown;
            } else if self.teams_pids.is_empty() {
                raw.teams_capture_active = Tri::Off;
                raw.teams_render_active = Tri::Off;
            } else {
                match (capture, a.teams_render(&self.teams_pids)) {
                    (Some(Ok(c)), Ok(r)) => {
                        raw.teams_capture_active = Tri::from_bool(c.teams);
                        raw.teams_render_active = Tri::from_bool(r);
                    }
                    (Some(Err(e)), _) | (_, Err(e)) => audio_err = Some(e),
                    // Not reachable: `capture` is `Some` whenever `audio` is.
                    (None, Ok(_)) => {}
                }
            }
            match a.system_mic_muted() {
                Ok(m) => raw.system_mic_muted = Tri::from_bool(m),
                Err(e) => mic_err = Some(e),
            }
            // Where the sound of calls goes (#4). `output_changed` is always asked, so a
            // notification is taken also when a full evaluation reads the device anyway.
            if a.output_changed() || full {
                self.output = a.output().unwrap_or_else(|e| {
                    tracing::debug!(error = %e, "could not read the playback device");
                    (AudioOutput::Unknown, None)
                });
            }
        }
        raw.audio_output = self.output.0;
        (raw.displays, raw.on_ac_power) = self.hardware(full);
        raw.monitors = self.displays.1;
        match audio_err {
            Some(e) => self.limit(Feature::AudioSessions, &e),
            None if self.audio.is_some() => self.ok(Feature::AudioSessions),
            None => {}
        }
        match mic_err {
            Some(e) => self.limit(Feature::SystemMic, &e),
            None if self.audio.is_some() => self.ok(Feature::SystemMic),
            None => {}
        }

        // The window is looked at during a call: an open microphone, or (#3 review K1) a
        // call the engine knows from the Teams log, joined without audio. The mute button
        // is only trusted with an open microphone, as before.
        let mic = raw.teams_capture_active == Tri::On;
        let in_call = mic || (self.share_on && self.meeting_hint);
        if in_call {
            // A call known only from the log (#3) goes on after the microphone closed: the
            // mute button is only trusted with an open microphone, so its value goes at
            // once, not at the next finished look up to 15 s later (#107 point 6).
            if !mic {
                self.ui_muted = None;
            }
            if let Some(u) = self.uia.as_ref() {
                if full {
                    u.request(&self.teams_pids, self.share_on);
                }
                let mut camera = None;
                // Never waits: picks up an answer from the worker thread if there is one.
                match u.status() {
                    ProbeStatus::Done(Ok(r)) => {
                        // Without the microphone button the sharing look can only say
                        // unknown (#3): say so once per call, with counts only (labels
                        // and window titles can hold names).
                        if self.mic_miss.look(r.windows > 0, r.muted.is_some()) {
                            tracing::info!(
                                windows = r.windows,
                                buttons = r.buttons,
                                "the Teams microphone button was not recognised in this call; Teams \
                                 microphone muted from the window and screen sharing may stay \
                                 unknown"
                            );
                        }
                        // With the microphone button understood, the window is in a language
                        // we know, so only the camera button is new or renamed (#125).
                        if self.camera_miss.look(r.muted.is_some(), r.camera.is_some()) {
                            tracing::info!(
                                "the Teams camera button was not recognised in this call; Video \
                                 on follows the camera use that Windows reports"
                            );
                        }
                        camera = Some(r.camera);
                        self.ui_muted = r.muted.filter(|_| mic);
                        self.ui_sharing = r.sharing.filter(|_| self.share_on);
                        self.share_looks += 1;
                        self.ok(Feature::UiAutomation);
                    }
                    ProbeStatus::Done(Err(e)) => {
                        self.ui_muted = None;
                        camera = Some(None);
                        self.ui_sharing = None;
                        self.share_looks += 1;
                        self.limit(Feature::UiAutomation, &e);
                    }
                    ProbeStatus::Stuck => {
                        if self.ui_muted.is_some() || self.ui_sharing.is_some() {
                            tracing::info!(
                                "UI Automation probe is stuck; Teams mute and sharing state unknown"
                            );
                        }
                        self.ui_muted = None;
                        self.ui_camera.unknown();
                        self.ui_sharing = None;
                    }
                    // A slow answer keeps the previous value, so the state does not flap.
                    ProbeStatus::TimedOut | ProbeStatus::Pending | ProbeStatus::Idle => {}
                }
                if self.ui_camera.sample(raw.teams_camera_in_use, camera)
                    && let Some(u) = self.uia.as_ref()
                {
                    let started = u.request(&self.teams_pids, self.share_on);
                    self.ui_camera.asked(started);
                }
            }
        } else {
            // No call: forget the value and any answer still on its way, so it cannot show
            // up at the start of the next call (#18).
            self.ui_muted = None;
            self.ui_sharing = None;
            self.ui_camera.call_over();
            self.mic_miss.call_over();
            self.camera_miss.call_over();
            if let Some(u) = self.uia.as_ref() {
                u.discard();
            }
        }
        raw.teams_ui_muted = self.ui_muted;
        raw.teams_ui_camera = self.ui_camera.value();
        self.in_call = in_call;
        raw.teams_ui_sharing = if self.share_on { self.ui_sharing } else { None };
        raw
    }

    fn set_system_mic_muted(&mut self, muted: bool) -> Result<(), PlatformError> {
        let Some(a) = self.audio.as_mut() else {
            return Err(PlatformError::Other("audio not available".into()));
        };
        let r = a.set_system_mic_muted(muted);
        if let Err(e) = &r {
            self.limit(Feature::SystemMic, e);
        }
        r
    }

    fn gateway_macs(&mut self) -> Result<Vec<String>, PlatformError> {
        let r = network::gateway_macs();
        match &r {
            Ok(_) => self.ok(Feature::NetworkInfo),
            Err(e) => self.limit(Feature::NetworkInfo, e),
        }
        r
    }

    fn show_toast(&mut self, content: &ToastContent) -> Result<(), PlatformError> {
        self.plain_tag = self.plain_tag.wrapping_add(1);
        match toast::show(content, self.plain_tag) {
            Ok(t) => {
                self.ok(Feature::Toasts);
                if self.plain.len() >= PLAIN_KEPT {
                    self.plain.pop_front();
                }
                self.plain.push_back(t);
                Ok(())
            }
            Err(e) => {
                self.limit(Feature::Toasts, &e);
                Err(e)
            }
        }
    }

    fn hide_plain_toasts(&mut self) {
        let shown: Vec<ToastNotification> = self.plain.drain(..).collect();
        toast::hide_plain(&shown);
    }

    fn show_rich_toast(
        &mut self,
        serial: u64,
        xml: &str,
        timeout: Duration,
    ) -> Result<(), PlatformError> {
        match toast::show_rich(serial, xml, timeout, &self.tx) {
            Ok(t) => {
                self.ok(Feature::Toasts);
                self.rich.insert(serial, t);
                Ok(())
            }
            Err(e) => {
                // Only "notifications off" says something about toasts in general; another
                // failure (a damaged picture, a busy notification platform) concerns this
                // one toast (#71 review).
                if matches!(&e, PlatformError::Other(s) if s == toast_text::NOTIFICATIONS_OFF) {
                    self.limit(Feature::Toasts, &e);
                }
                Err(e)
            }
        }
    }

    fn hide_rich_toast(&mut self, serial: u64) {
        let t = self.rich.remove(&serial);
        toast::hide_rich(serial, t.as_ref());
    }

    fn unprotect(&self, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        dpapi::unprotect(blob)
    }

    fn limitations(&self) -> Vec<(Feature, LimitReason)> {
        self.limits.values().cloned().collect()
    }

    fn audio_output_name(&self) -> Option<String> {
        self.output.1.clone()
    }

    fn idle_minutes(&mut self) -> Option<u32> {
        super::idle::idle_minutes()
    }

    fn set_share_detection(&mut self, on: bool) {
        self.share_on = on;
        if !on {
            self.ui_sharing = None;
        }
    }

    fn request_share_check(&mut self) -> bool {
        if !self.share_on || !self.in_call {
            return false;
        }
        let Some(u) = self.uia.as_ref() else {
            return false;
        };
        // Starts a look, unless one is still on its way: the worker does one at a time, so
        // that one counts, and it may have begun some seconds before this toast. One that
        // hangs brings no answer; the toast then waits the full `CHECK_WAIT`.
        u.request(&self.teams_pids, true);
        true
    }

    fn share_looks(&self) -> u64 {
        self.share_looks
    }

    fn set_meeting_hint(&mut self, in_meeting: bool) {
        self.meeting_hint = in_meeting;
    }

    fn show_popup(&mut self, serial: u64, view: PopupView) -> Result<(), PlatformError> {
        if self.popup.is_none() {
            self.popup = Some(PopupHost::start(self.tx.clone())?);
        }
        let Some(host) = self.popup.as_ref() else {
            return Err(PlatformError::Other("no popup window".into()));
        };
        let r = host.show(serial, view);
        if r.is_err() {
            // The thread is gone: the next popup starts a new one.
            self.popup = None;
        } else {
            super::popup::log_shown();
        }
        r
    }

    fn update_popup(&mut self, serial: u64, image: PopupImage) {
        if let Some(host) = self.popup.as_ref() {
            host.update(serial, image);
        }
    }

    fn set_popup_button(&mut self, serial: u64, button: u8, status: ButtonStatus) {
        if let Some(host) = self.popup.as_ref() {
            host.set_button(serial, button, status);
        }
    }

    fn hide_popup(&mut self, serial: u64) {
        if let Some(host) = self.popup.as_ref() {
            host.hide(serial);
        }
    }

    fn open_page(&mut self, page: &HaPage, in_app: bool) {
        super::shell::open_page(page, in_app);
    }

    fn popup_quiet(&mut self) -> Option<bool> {
        super::popup::quiet()
    }
}
