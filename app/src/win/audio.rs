//! Core Audio: the Windows mute of the default communications microphone (with change
//! notifications), per-process audio session activity, and the kind and name of the
//! default communications playback device (#4, with change notifications). Must be used
//! from a thread that initialised COM (the engine thread, MTA).

// `#[implement]` generates `#[inline(always)]` helpers we cannot annotate.
#![allow(clippy::inline_always)]

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use teams_ha_link::core::audiooutput::{self, AudioOutput};
use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::{ERROR_NOT_FOUND, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, AudioSessionStateActive, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    EDataFlow, ERole, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    PKEY_AudioEndpoint_FormFactor, eCapture, eCommunications, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
use windows::core::{BSTR, Interface, PCWSTR, PWSTR, implement};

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

/// `PKEY_Device_FriendlyName`: the same key as `DEVPKEY_Device_FriendlyName`, so the
/// Function Discovery bindings are not needed for it.
const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: DEVPKEY_Device_FriendlyName.fmtid,
    pid: DEVPKEY_Device_FriendlyName.pid,
};

/// Endpoint notifications (#4): another default communications playback device, a device
/// that comes or goes, or a new form factor or name. Runs on an audio-service thread: it
/// only signals the engine, which reads the device again, and sends nothing while an
/// earlier signal has not been read yet, so a burst of notifications is one event.
#[implement(IMMNotificationClient)]
struct OutputCallback {
    tx: UnboundedSender<PlatformEvent>,
    dirty: Arc<AtomicBool>,
}

impl OutputCallback {
    fn changed(&self) {
        if !self.dirty.swap(true, Ordering::SeqCst) {
            let _ = self.tx.send(PlatformEvent::AudioOutputChanged);
        }
    }
}

impl IMMNotificationClient_Impl for OutputCallback_Impl {
    fn OnDeviceStateChanged(
        &self,
        _id: &PCWSTR,
        _state: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        self.changed();
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        self.changed();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _id: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eCommunications {
            self.changed();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, key: &PROPERTYKEY) -> windows::core::Result<()> {
        // Volume and other properties change often; only these two matter.
        if *key == PKEY_AudioEndpoint_FormFactor || *key == FRIENDLY_NAME {
            self.changed();
        }
        Ok(())
    }
}

/// Audio access held by the engine thread.
pub struct Audio {
    enumerator: IMMDeviceEnumerator,
    tx: UnboundedSender<PlatformEvent>,
    endpoint: Option<(String, IAudioEndpointVolume, IAudioEndpointVolumeCallback)>,
    /// The endpoint notifications for the playback device (#4), while registered.
    output_client: Option<IMMNotificationClient>,
    /// Set by [`OutputCallback`]; cleared when the playback device is read again.
    output_dirty: Arc<AtomicBool>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.unregister();
        if let Some(client) = self.output_client.take() {
            // SAFETY: unregisters the client registered on this same enumerator.
            unsafe {
                let _ = self
                    .enumerator
                    .UnregisterEndpointNotificationCallback(&client);
            }
        }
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
        let output_dirty = Arc::new(AtomicBool::new(true));
        let client: IMMNotificationClient = OutputCallback {
            tx: tx.clone(),
            dirty: output_dirty.clone(),
        }
        .into();
        // SAFETY: the client stays alive in `output_client` until it is unregistered in
        // `drop`. Without notifications the playback device is still read on every full
        // evaluation (15 s).
        let output_client = match unsafe {
            enumerator.RegisterEndpointNotificationCallback(&client)
        } {
            Ok(()) => Some(client),
            Err(e) => {
                tracing::warn!(error = %e, "no audio device notifications; the sound device is read every 15 s");
                None
            }
        };
        Ok(Self {
            enumerator,
            tx,
            endpoint: None,
            output_client,
            output_dirty,
        })
    }

    /// True (once) when the playback device should be read again: a notification came in
    /// since the last read, or it was never read.
    pub fn output_changed(&self) -> bool {
        self.output_dirty.swap(false, Ordering::SeqCst)
    }

    /// The kind and cleaned name of the default communications playback device (#4).
    /// No such device is `unknown` without a name; an unreadable form factor is `unknown`
    /// too, and an unreadable name `None`. Reads only the endpoint's properties, never
    /// audio.
    pub fn output(&self) -> Result<(AudioOutput, Option<String>), PlatformError> {
        // SAFETY: COM call on a COM-initialised thread.
        let dev = match unsafe {
            self.enumerator
                .GetDefaultAudioEndpoint(eRender, eCommunications)
        } {
            Ok(d) => d,
            // No playback device at all: nothing to tell, and not an error.
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => {
                return Ok((AudioOutput::Unknown, None));
            }
            Err(e) => return Err(map_err(&e)),
        };
        // SAFETY: COM calls on a valid device; the returned PROPVARIANTs own their values
        // and free them when dropped.
        unsafe {
            let store = dev.OpenPropertyStore(STGM_READ).map_err(|e| map_err(&e))?;
            let form_factor = store
                .GetValue(&PKEY_AudioEndpoint_FormFactor)
                .ok()
                .filter(|v| v.vt() == VT_UI4)
                .and_then(|v| u32::try_from(&v).ok());
            let name = store
                .GetValue(&FRIENDLY_NAME)
                .ok()
                .filter(|v| v.vt() == VT_LPWSTR)
                .and_then(|v| BSTR::try_from(&v).ok())
                .and_then(|b| audiooutput::sanitize_name(&String::from_utf16_lossy(&b)));
            Ok((AudioOutput::from_form_factor(form_factor), name))
        }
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
