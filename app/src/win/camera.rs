//! Camera use from the Media Foundation sensor activity monitor (#75).
//!
//! Documented API (Windows 10 1703 and later, desktop apps): `MFCreateSensorActivityMonitor`
//! delivers `IMFSensorActivitiesReport`s to our callback; each lists per camera the processes
//! that use it and whether they stream (`IMFSensorProcessActivity::GetStreamingState`). See
//! <https://learn.microsoft.com/windows/win32/api/mfidl/nn-mfidl-imfsensoractivitymonitor>.
//! The callback runs on a Media Foundation thread and only updates shared state; the engine
//! reads it on its next evaluation. Only process ids are kept, no camera or app names.

// `#[implement]` generates `#[inline(always)]` helpers we cannot annotate.
#![allow(clippy::inline_always)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use teams_ha_link::core::capture::{CameraActivity, ProcessActivity, Usage};
use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Media::MediaFoundation::{
    IMFSensorActivitiesReport, IMFSensorActivitiesReportCallback,
    IMFSensorActivitiesReportCallback_Impl, IMFSensorActivityMonitor, IMFSensorActivityReport,
    IMFShutdown, MF_VERSION, MFCreateSensorActivityMonitor, MFSTARTUP_LITE, MFShutdown,
    MFStartup,
};
use windows::core::{Interface, Ref, implement};

use super::util::map_err;

#[implement(IMFSensorActivitiesReportCallback)]
struct ReportCallback {
    state: Arc<Mutex<CameraActivity>>,
}

/// Reads one camera's entry from a report.
fn device(r: &IMFSensorActivityReport) -> windows::core::Result<(String, Vec<ProcessActivity>)> {
    let mut buf = [0u16; 512];
    let mut written = 0u32;
    // SAFETY: the buffer is writable and its length is passed with it; `written` receives
    // the number of characters including the terminating NUL.
    unsafe { r.GetSymbolicLink(&mut buf, &mut written) }?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let link = String::from_utf16_lossy(&buf[..len]);
    // SAFETY: plain COM calls on a valid interface.
    let n = unsafe { r.GetProcessCount() }?;
    let mut procs = Vec::with_capacity(n as usize);
    for i in 0..n {
        // SAFETY: `i` is below the count the report gave.
        let p = unsafe { r.GetProcessActivity(i) }?;
        // SAFETY: plain COM calls on a valid interface.
        let (pid, streaming) = unsafe { (p.GetProcessId()?, p.GetStreamingState()?.as_bool()) };
        procs.push(ProcessActivity { pid, streaming });
    }
    Ok((link, procs))
}

impl IMFSensorActivitiesReportCallback_Impl for ReportCallback_Impl {
    fn OnActivitiesReport(
        &self,
        report: Ref<IMFSensorActivitiesReport>,
    ) -> windows::core::Result<()> {
        let report = report.ok()?;
        // SAFETY: plain COM calls on a valid interface.
        let count = unsafe { report.GetCount() }?;
        let mut devices = Vec::with_capacity(count as usize);
        for i in 0..count {
            // SAFETY: `i` is below the count the report gave.
            let r = unsafe { report.GetActivityReport(i) }?;
            devices.push(device(&r)?);
        }
        if let Ok(mut s) = self.state.lock() {
            let before = s.streaming_count();
            s.apply(devices);
            let after = s.streaming_count();
            if before != after {
                tracing::debug!(streaming = after, "camera activity changed");
            }
        }
        Ok(())
    }
}

/// A running sensor activity monitor. Stops and shuts down on drop.
pub struct CameraMonitor {
    monitor: IMFSensorActivityMonitor,
    state: Arc<Mutex<CameraActivity>>,
}

impl CameraMonitor {
    /// Starts Media Foundation and the monitor. Must be called on a COM-initialised thread.
    pub fn start() -> Result<Self, PlatformError> {
        // SAFETY: balanced by MFShutdown in Drop, or below when creating the monitor fails.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| map_err(&e))?;
        let state = Arc::new(Mutex::new(CameraActivity::default()));
        let cb: IMFSensorActivitiesReportCallback = ReportCallback {
            state: state.clone(),
        }
        .into();
        // SAFETY: the monitor holds its own reference to the callback.
        let started = unsafe {
            MFCreateSensorActivityMonitor(&cb).and_then(|m| {
                m.Start()?;
                Ok(m)
            })
        };
        match started {
            Ok(monitor) => Ok(Self { monitor, state }),
            Err(e) => {
                // SAFETY: balances the successful MFStartup above.
                let _ = unsafe { MFShutdown() };
                Err(map_err(&e))
            }
        }
    }

    /// Current camera use; `teams` = a process in `teams_pids` streams. `None` when the
    /// state cannot be read (a callback panicked while holding it).
    pub fn usage(&self, teams_pids: &HashSet<u32>) -> Option<Usage> {
        self.state.lock().ok().map(|s| s.usage(teams_pids))
    }
}

impl Drop for CameraMonitor {
    fn drop(&mut self) {
        // SAFETY: stops and shuts down the monitor started in `start`, then balances
        // MFStartup.
        unsafe {
            let _ = self.monitor.Stop();
            if let Ok(s) = self.monitor.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
            let _ = MFShutdown();
        }
    }
}
