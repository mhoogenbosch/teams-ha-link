//! Core Audio: the Windows mute of the default communications microphone (with change
//! notifications) and per-process audio session activity. Must be used from a thread that
//! initialised COM (the engine thread, MTA).

// `#[implement]` generates `#[inline(always)]` helpers we cannot annotate.
#![allow(clippy::inline_always)]

use std::collections::HashSet;

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, AudioSessionStateActive, DEVICE_STATE_ACTIVE, EDataFlow,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, eCapture, eCommunications, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{Interface, PWSTR, implement};

use super::util::{map_err, map_win32};

#[implement(IAudioEndpointVolumeCallback)]
struct MuteCallback {
    tx: UnboundedSender<PlatformEvent>,
}

impl IAudioEndpointVolumeCallback_Impl for MuteCallback_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        // Runs on an audio-service thread: only signal the engine, which re-reads the state.
        let _ = self.tx.send(PlatformEvent::SystemMicChanged);
        Ok(())
    }
}

/// Audio access held by the engine thread.
pub struct Audio {
    enumerator: IMMDeviceEnumerator,
    tx: UnboundedSender<PlatformEvent>,
    endpoint: Option<(String, IAudioEndpointVolume, IAudioEndpointVolumeCallback)>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.unregister();
    }
}

fn device_id(d: &IMMDevice) -> Option<String> {
    // SAFETY: GetId returns a CoTaskMem string that we copy and free.
    unsafe {
        let p: PWSTR = d.GetId().ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

impl Audio {
    pub fn new(tx: UnboundedSender<PlatformEvent>) -> Result<Self, PlatformError> {
        // SAFETY: plain COM activation on a COM-initialised thread.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| map_err(&e))?;
        Ok(Self {
            enumerator,
            tx,
            endpoint: None,
        })
    }

    fn unregister(&mut self) {
        if let Some((_, vol, cb)) = self.endpoint.take() {
            // SAFETY: unregisters the callback registered on this same endpoint.
            unsafe {
                let _ = vol.UnregisterControlChangeNotify(&cb);
            }
        }
    }

    /// Makes sure we hold the current default communications capture endpoint and have a
    /// change callback on it (re-checked on every full evaluation, so a device change is
    /// picked up within 15 s).
    pub fn ensure_endpoint(&mut self) -> Result<(), PlatformError> {
        // SAFETY: COM call on a COM-initialised thread.
        let dev = unsafe {
            self.enumerator
                .GetDefaultAudioEndpoint(eCapture, eCommunications)
        }
        .map_err(|e| map_err(&e))?;
        let id = device_id(&dev).unwrap_or_default();
        if self.endpoint.as_ref().is_some_and(|(cur, _, _)| *cur == id) {
            return Ok(());
        }
        self.unregister();
        // SAFETY: Activate returns an interface pointer owned by the returned wrapper.
        let vol: IAudioEndpointVolume =
            unsafe { dev.Activate(CLSCTX_ALL, None) }.map_err(|e| map_err(&e))?;
        let cb: IAudioEndpointVolumeCallback = MuteCallback {
            tx: self.tx.clone(),
        }
        .into();
        // SAFETY: the callback object stays alive in `self.endpoint` until unregistered.
        unsafe { vol.RegisterControlChangeNotify(&cb) }.map_err(|e| map_err(&e))?;
        self.endpoint = Some((id, vol, cb));
        Ok(())
    }

    /// Windows mute of the default communications microphone.
    pub fn system_mic_muted(&mut self) -> Result<bool, PlatformError> {
        if self.endpoint.is_none() {
            self.ensure_endpoint()?;
        }
        let Some((_, vol, _)) = &self.endpoint else {
            // ERROR_NOT_FOUND: shown as "no microphone found".
            return Err(map_win32(ERROR_NOT_FOUND));
        };
        // SAFETY: COM call on a valid interface.
        let m = unsafe { vol.GetMute() }.map_err(|e| map_err(&e))?;
        Ok(m.as_bool())
    }

    pub fn set_system_mic_muted(&mut self, muted: bool) -> Result<(), PlatformError> {
        self.ensure_endpoint()?;
        let Some((_, vol, _)) = &self.endpoint else {
            // ERROR_NOT_FOUND: shown as "no microphone found".
            return Err(map_win32(ERROR_NOT_FOUND));
        };
        // SAFETY: COM call on a valid interface; a null event context is allowed.
        unsafe { vol.SetMute(muted, std::ptr::null()) }.map_err(|e| map_err(&e))
    }

    /// Active sessions on the active endpoints of `flow`, in one pass:
    /// (a process in `pids` has one, any process has one). A session in state
    /// `AudioSessionStateActive` has a running stream.
    fn active_for(&self, flow: EDataFlow, pids: &HashSet<u32>) -> Result<Active, PlatformError> {
        let mut out = Active::default();
        // SAFETY: standard Core Audio enumeration; all interfaces are owned wrappers.
        unsafe {
            let coll = self
                .enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
                .map_err(|e| map_err(&e))?;
            let n = coll.GetCount().map_err(|e| map_err(&e))?;
            for i in 0..n {
                let Ok(dev) = coll.Item(i) else { continue };
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(sessions) = mgr.GetSessionEnumerator() else {
                    continue;
                };
                let count = sessions.GetCount().unwrap_or(0);
                for j in 0..count {
                    let Ok(ctl) = sessions.GetSession(j) else {
                        continue;
                    };
                    if !ctl.GetState().is_ok_and(|s| s == AudioSessionStateActive) {
                        continue;
                    }
                    out.any = true;
                    let pid = ctl
                        .cast::<IAudioSessionControl2>()
                        .and_then(|c| c.GetProcessId());
                    if pid.is_ok_and(|p| pids.contains(&p)) {
                        out.teams = true;
                        return Ok(out);
                    }
                }
            }
            Ok(out)
        }
    }

    /// Capture sessions, in one pass over the microphones: Teams (`pids`) and any app.
    /// "Any app" is the microphone-in-use signal (#75): documented Core Audio, unlike the
    /// privacy registry, which recent builds no longer fill.
    pub fn capture(&self, pids: &HashSet<u32>) -> Result<Active, PlatformError> {
        self.active_for(eCapture, pids)
    }

    /// Whether a process in `pids` has an active render session.
    pub fn teams_render(&self, pids: &HashSet<u32>) -> Result<bool, PlatformError> {
        self.active_for(eRender, pids).map(|a| a.teams)
    }
}

/// Result of one pass over the sessions of one data flow.
#[derive(Clone, Copy, Debug, Default)]
pub struct Active {
    /// A process of the given set has an active session.
    pub teams: bool,
    /// Any process has an active session.
    pub any: bool,
}
