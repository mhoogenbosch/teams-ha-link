//! Signal model and the pure derivation rules (the "state machine").

use std::time::{Duration, Instant};

use super::audiooutput::AudioOutput;
use super::hardware::Displays;
use super::logparse::LogState;
use super::presence::Presence;
use super::screenshare;

/// A boolean signal that can also be unknown. Unknown is never turned into "off".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tri {
    On,
    Off,
    #[default]
    Unknown,
}

impl Tri {
    pub fn from_bool(b: bool) -> Self {
        if b { Tri::On } else { Tri::Off }
    }

    /// `None` when unknown.
    pub fn as_bool(self) -> Option<bool> {
        match self {
            Tri::On => Some(true),
            Tri::Off => Some(false),
            Tri::Unknown => None,
        }
    }

    /// MQTT payload. HA treats `None` as "unknown" for sensors and binary sensors.
    pub fn payload(self) -> &'static str {
        match self {
            Tri::On => "ON",
            Tri::Off => "OFF",
            Tri::Unknown => "None",
        }
    }

    pub fn is_on(self) -> bool {
        self == Tri::On
    }
}

/// Raw platform readings for one evaluation round.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawInputs {
    pub teams_running: Tri,
    /// Teams has an active audio *capture* session (microphone open).
    pub teams_capture_active: Tri,
    /// Teams has an active audio *render* session.
    pub teams_render_active: Tri,
    /// Mute toggle read from the Teams meeting window via UI Automation.
    pub teams_ui_muted: Option<bool>,
    pub mic_in_use: Tri,
    pub camera_in_use: Tri,
    /// The webcam is in use by Teams specifically.
    pub teams_camera_in_use: Tri,
    /// The camera button in the Teams meeting window (#125, `core/camerabutton.rs`):
    /// `Some(true)` = the camera is on; `None` = no call, or no button recognised.
    pub teams_ui_camera: Option<bool>,
    pub system_mic_muted: Tri,
    pub session_locked: Tri,
    /// The kind of the default communications playback device (#4).
    pub audio_output: AudioOutput,
    /// The active displays (#6).
    pub displays: Displays,
    /// The desktop's own number of monitors (`SM_CMONITORS`): not published, only tells that
    /// the displays changed while they cannot be read (`hardware::DisplayHold`).
    pub monitors: i32,
    /// The PC runs on mains power (#6).
    pub on_ac_power: Tri,
    /// What the Teams window says about screen sharing (#3, [`screenshare::ui_sharing`]):
    /// `Some(true)` its stop-sharing button is there, `Some(false)` it is not, `None` not
    /// known (no call, detection off, or the window could not be read).
    pub teams_ui_sharing: Option<bool>,
}

/// Values published to Home Assistant (before debouncing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Derived {
    pub teams_running: Tri,
    pub presence: Presence,
    pub in_meeting: Tri,
    pub teams_mic_muted: Tri,
    pub video_on: Tri,
    pub mic_in_use: Tri,
    pub camera_in_use: Tri,
    pub system_mic_muted: Tri,
    pub session_locked: Tri,
    pub audio_output: AudioOutput,
    pub displays: Displays,
    pub on_ac_power: Tri,
    /// You share your screen in Teams (#3).
    pub screen_sharing: Tri,
}

impl Default for Derived {
    fn default() -> Self {
        Self {
            teams_running: Tri::Unknown,
            presence: Presence::Unknown,
            in_meeting: Tri::Unknown,
            teams_mic_muted: Tri::Unknown,
            video_on: Tri::Unknown,
            mic_in_use: Tri::Unknown,
            camera_in_use: Tri::Unknown,
            system_mic_muted: Tri::Unknown,
            session_locked: Tri::Unknown,
            audio_output: AudioOutput::Unknown,
            displays: Displays::default(),
            on_ac_power: Tri::Unknown,
            screen_sharing: Tri::Unknown,
        }
    }
}

/// How long the audio evidence must say "no call" while the log still says "in a call"
/// before we assume the end line was missed.
pub const MISSED_END_GRACE: Duration = Duration::from_secs(60);

/// Keeps the little bit of history the derivation needs.
#[derive(Debug, Default)]
pub struct Deriver {
    audio_idle_since: Option<Instant>,
}

impl Deriver {
    /// Derives the published values. May clear the call state in `log` when the audio
    /// evidence shows the call is over (missed end line) or Teams is not running.
    pub fn derive(&mut self, raw: &RawInputs, log: &mut LogState, now: Instant) -> Derived {
        // Teams not running: no call, presence offline-ish is not ours to invent, so we keep
        // the presence as unknown/last and drop the call state.
        if raw.teams_running == Tri::Off {
            log.clear_call();
            self.audio_idle_since = None;
        }

        let audio_idle =
            raw.teams_capture_active == Tri::Off && raw.teams_render_active == Tri::Off;
        if log.in_call() && audio_idle {
            let since = *self.audio_idle_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= MISSED_END_GRACE {
                log.clear_call();
                self.audio_idle_since = None;
            }
        } else {
            self.audio_idle_since = None;
        }

        let in_meeting = match raw.teams_running {
            Tri::Off => Tri::Off,
            _ => {
                if log.in_call() || raw.teams_capture_active == Tri::On {
                    Tri::On
                } else if raw.teams_running == Tri::Unknown
                    && raw.teams_capture_active == Tri::Unknown
                {
                    Tri::Unknown
                } else {
                    Tri::Off
                }
            }
        };

        let teams_mic_muted = if in_meeting.is_on() {
            match raw.teams_ui_muted.or(log.call_muted) {
                Some(m) => Tri::from_bool(m),
                // In a call and Teams has not reported mute yet: a call starts unmuted, but
                // only trust that when the microphone is actually open.
                None if raw.teams_capture_active == Tri::On => Tri::Off,
                None => Tri::Unknown,
            }
        } else {
            Tri::Unknown
        };

        let video_on = match in_meeting {
            // The button only adds an "on" (#125): with a virtual camera, Windows may not
            // report that Teams uses one. Its "off" never overrules the camera signal: it can
            // come from another window, such as a second meeting that is on hold.
            Tri::On if raw.teams_ui_camera == Some(true) => Tri::On,
            Tri::On => raw.teams_camera_in_use,
            Tri::Off => Tri::Off,
            Tri::Unknown => Tri::Unknown,
        };

        let base = match raw.teams_running {
            Tri::Off => Presence::Offline,
            _ => log.availability.unwrap_or(Presence::Unknown),
        };

        let presence = Presence::effective(base, in_meeting.is_on());
        Derived {
            teams_running: raw.teams_running,
            presence,
            in_meeting,
            teams_mic_muted,
            video_on,
            mic_in_use: raw.mic_in_use,
            camera_in_use: raw.camera_in_use,
            system_mic_muted: raw.system_mic_muted,
            session_locked: raw.session_locked,
            audio_output: raw.audio_output,
            displays: raw.displays,
            on_ac_power: raw.on_ac_power,
            screen_sharing: screenshare::derive(
                raw.teams_running,
                in_meeting,
                presence,
                raw.teams_ui_sharing,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> RawInputs {
        RawInputs {
            teams_running: Tri::On,
            teams_capture_active: Tri::Off,
            teams_render_active: Tri::Off,
            teams_camera_in_use: Tri::Off,
            ..RawInputs::default()
        }
    }

    #[test]
    fn log_call_means_meeting() {
        let mut d = Deriver::default();
        let mut log = LogState {
            availability: Some(Presence::Busy),
            active_calls: 1,
            call_muted: Some(true),
        };
        let mut raw = running();
        raw.teams_capture_active = Tri::On;
        let out = d.derive(&raw, &mut log, Instant::now());
        assert_eq!(out.in_meeting, Tri::On);
        assert_eq!(out.presence, Presence::InAMeeting);
        assert_eq!(out.teams_mic_muted, Tri::On);
        assert_eq!(out.video_on, Tri::Off);
    }

    #[test]
    fn missed_end_line_recovers() {
        let mut d = Deriver::default();
        let mut log = LogState {
            availability: Some(Presence::Busy),
            active_calls: 1,
            call_muted: None,
        };
        let raw = running();
        let t0 = Instant::now();
        assert_eq!(d.derive(&raw, &mut log, t0).in_meeting, Tri::On);
        assert_eq!(
            d.derive(&raw, &mut log, t0 + Duration::from_secs(30))
                .in_meeting,
            Tri::On
        );
        let out = d.derive(&raw, &mut log, t0 + MISSED_END_GRACE);
        assert_eq!(out.in_meeting, Tri::Off);
        assert_eq!(out.teams_mic_muted, Tri::Unknown);
        assert!(!log.in_call());
    }

    #[test]
    fn capture_session_without_log_is_meeting() {
        let mut d = Deriver::default();
        let mut log = LogState::default();
        let mut raw = running();
        raw.teams_capture_active = Tri::On;
        raw.teams_camera_in_use = Tri::On;
        let out = d.derive(&raw, &mut log, Instant::now());
        assert_eq!(out.in_meeting, Tri::On);
        assert_eq!(out.video_on, Tri::On);
        assert_eq!(out.teams_mic_muted, Tri::Off);
    }

    #[test]
    fn teams_stopped_clears_call() {
        let mut d = Deriver::default();
        let mut log = LogState {
            availability: Some(Presence::Busy),
            active_calls: 1,
            call_muted: Some(false),
        };
        let raw = RawInputs {
            teams_running: Tri::Off,
            ..RawInputs::default()
        };
        let out = d.derive(&raw, &mut log, Instant::now());
        assert_eq!(out.in_meeting, Tri::Off);
        assert_eq!(out.presence, Presence::Offline);
        assert_eq!(out.video_on, Tri::Off);
    }

    #[test]
    fn unknown_sources_stay_unknown() {
        let mut d = Deriver::default();
        let mut log = LogState::default();
        let out = d.derive(&RawInputs::default(), &mut log, Instant::now());
        assert_eq!(out.in_meeting, Tri::Unknown);
        assert_eq!(out.presence, Presence::Unknown);
        assert_eq!(out.mic_in_use, Tri::Unknown);
        assert_eq!(out.video_on, Tri::Unknown);
    }

    #[test]
    fn camera_unknown_in_meeting_is_video_unknown_not_off() {
        // #75: when no source can tell whether Teams uses the camera, `video_on` must not
        // claim the camera is off.
        let mut d = Deriver::default();
        let mut log = LogState::default();
        let mut raw = running();
        raw.teams_capture_active = Tri::On;
        raw.camera_in_use = Tri::Unknown;
        raw.teams_camera_in_use = Tri::Unknown;
        let out = d.derive(&raw, &mut log, Instant::now());
        assert_eq!(out.in_meeting, Tri::On);
        assert_eq!(out.video_on, Tri::Unknown);
        assert_eq!(out.camera_in_use, Tri::Unknown);
    }

    /// #125: in a meeting the camera button can add an "on"; the rest is the camera signal.
    #[test]
    fn camera_button_only_adds_on() {
        let mut d = Deriver::default();
        let mut video = |signal: Tri, button: Option<bool>, meeting: bool| {
            let mut raw = running();
            raw.teams_capture_active = Tri::from_bool(meeting);
            raw.teams_camera_in_use = signal;
            raw.teams_ui_camera = button;
            let out = d.derive(&raw, &mut LogState::default(), Instant::now());
            // The window says nothing about other apps.
            assert_eq!(out.camera_in_use, Tri::Unknown);
            out.video_on
        };
        // A virtual camera: Windows does not see Teams use one.
        assert_eq!(video(Tri::Off, Some(true), true), Tri::On);
        assert_eq!(video(Tri::Unknown, Some(true), true), Tri::On);
        assert_eq!(video(Tri::On, Some(true), true), Tri::On);
        // The button of a second meeting that is on hold says "off" while the camera is on in
        // the other one.
        assert_eq!(video(Tri::On, Some(false), true), Tri::On);
        // Off only when neither says on; with an unknown signal, unknown.
        assert_eq!(video(Tri::Off, Some(false), true), Tri::Off);
        assert_eq!(video(Tri::Unknown, Some(false), true), Tri::Unknown);
        for signal in [Tri::On, Tri::Off, Tri::Unknown] {
            assert_eq!(video(signal, None, true), signal);
        }
        assert_eq!(video(Tri::On, Some(true), false), Tri::Off);
    }

    /// #3: sharing needs a call; in one, the Teams window decides.
    #[test]
    fn screen_sharing_follows_the_window_in_a_call() {
        let mut d = Deriver::default();
        let mut log = LogState::default();
        let mut raw = running();
        // Not in a call: off (the probe only runs in one, so there is no reading).
        assert_eq!(
            d.derive(&raw, &mut log, Instant::now()).screen_sharing,
            Tri::Off
        );
        raw.teams_capture_active = Tri::On;
        assert_eq!(
            d.derive(&raw, &mut log, Instant::now()).screen_sharing,
            Tri::Unknown
        );
        raw.teams_ui_sharing = Some(true);
        assert_eq!(
            d.derive(&raw, &mut log, Instant::now()).screen_sharing,
            Tri::On
        );
        raw.teams_ui_sharing = Some(false);
        assert_eq!(
            d.derive(&raw, &mut log, Instant::now()).screen_sharing,
            Tri::Off
        );
        assert_eq!(
            d.derive(&RawInputs::default(), &mut log, Instant::now())
                .screen_sharing,
            Tri::Unknown
        );
    }

    #[test]
    fn ui_mute_wins_over_log() {
        let mut d = Deriver::default();
        let mut log = LogState {
            availability: Some(Presence::Busy),
            active_calls: 1,
            call_muted: Some(false),
        };
        let mut raw = running();
        raw.teams_capture_active = Tri::On;
        raw.teams_ui_muted = Some(true);
        assert_eq!(
            d.derive(&raw, &mut log, Instant::now()).teams_mic_muted,
            Tri::On
        );
    }
}
