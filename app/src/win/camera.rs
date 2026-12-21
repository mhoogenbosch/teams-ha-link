//! Camera use from the Media Foundation sensor activity monitor (#75).
//!
//! Documented API (Windows 10 1703 and later, desktop apps): `MFCreateSensorActivityMonitor`
//! delivers `IMFSensorActivitiesReport`s to our callback; each lists per camera the processes
//! that use it and whether they stream (`IMFSensorProcessActivity::GetStreamingState`). See
//! <https://learn.microsoft.com/windows/win32/api/mfidl/nn-mfidl-imfsensoractivitymonitor>.
//! The callback runs on a Media Foundation thread and only updates shared state; the engine
//! reads it on its next evaluation. Only process ids are kept, no camera or app names.
//!
//! `mfplat.dll` and `mfsensorgroup.dll` are loaded at run time from System32, never imported
//! statically: Windows N/KN without the Media Feature Pack has no Media Foundation, and a
//! static import would stop the whole app from starting there (#76 review B1). Without them
//! the registry fallback takes over.

// `#[implement]` generates `#[inline(always)]` helpers we cannot annotate.
#![allow(clippy::inline_always)]

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use teams_ha_link::core::capture::{CameraActivity, DeviceReport, ProcessActivity, Usage};
use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Foundation::{E_POINTER, ERROR_INSUFFICIENT_BUFFER, HMODULE};
use windows::Win32::Media::MediaFoundation::{
    IMFSensorActivitiesReport, IMFSensorActivitiesReportCallback,
    IMFSensorActivitiesReportCallback_Impl, IMFSensorActivityMonitor, IMFSensorActivityReport,
    IMFShutdown, MF_E_BUFFERTOOSMALL, MF_VERSION, MFSTARTUP_LITE,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{HRESULT, Interface, PCSTR, PCWSTR, Ref, implement, s, w};

use super::util::{map_err, map_hresult};

/// `HRESULT MFStartup(ULONG Version, DWORD dwFlags)` (mfapi.h, mfplat.dll).
type MfStartupFn = unsafe extern "system" fn(u32, u32) -> HRESULT;
/// `HRESULT MFShutdown()` (mfapi.h, mfplat.dll).
type MfShutdownFn = unsafe extern "system" fn() -> HRESULT;
/// `HRESULT MFCreateSensorActivityMonitor(IMFSensorActivitiesReportCallback*,
/// IMFSensorActivityMonitor**)` (mfidl.h, mfsensorgroup.dll).
type MfCreateMonitorFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
/// What `GetProcAddress` returns.
type RawProc = unsafe extern "system" fn() -> isize;

/// The three Media Foundation entry points, resolved at run time. The DLLs stay loaded for
/// the life of the process: Media Foundation keeps worker threads in them.
#[derive(Clone, Copy)]
struct MfApi {
    startup: MfStartupFn,
    shutdown: MfShutdownFn,
    create_monitor: MfCreateMonitorFn,
}

/// Error detail when a DLL or export is missing (for the log only).
const MF_MISSING: &str = "Media Foundation not available (Windows N without Media Feature Pack?)";

fn load(dll: PCWSTR) -> Option<HMODULE> {
    // SAFETY: a constant NUL-terminated name; System32 only, so no DLL planting.
    unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()
}

fn proc_addr(m: HMODULE, name: PCSTR) -> Option<RawProc> {
    // SAFETY: `m` is a loaded module and `name` a constant NUL-terminated export name.
    unsafe { GetProcAddress(m, name) }
}

impl MfApi {
    fn load() -> Result<Self, PlatformError> {
        let missing = || PlatformError::Other(MF_MISSING.into());
        let plat = load(w!("mfplat.dll")).ok_or_else(missing)?;
        let group = load(w!("mfsensorgroup.dll")).ok_or_else(missing)?;
        let startup = proc_addr(plat, s!("MFStartup")).ok_or_else(missing)?;
        let shutdown = proc_addr(plat, s!("MFShutdown")).ok_or_else(missing)?;
        let create = proc_addr(group, s!("MFCreateSensorActivityMonitor")).ok_or_else(missing)?;
        // SAFETY: the exports have exactly these documented signatures (see the type
        // aliases); a function pointer becomes a function pointer of the same size.
        unsafe {
            Ok(Self {
                startup: std::mem::transmute::<RawProc, MfStartupFn>(startup),
                shutdown: std::mem::transmute::<RawProc, MfShutdownFn>(shutdown),
                create_monitor: std::mem::transmute::<RawProc, MfCreateMonitorFn>(create),
            })
        }
    }
}

/// At most one log line per this interval about unreadable report entries.
const SKIP_LOG_EVERY: Duration = Duration::from_secs(600);

#[implement(IMFSensorActivitiesReportCallback)]
struct ReportCallback {
    state: Arc<Mutex<CameraActivity>>,
    presence: Arc<Presence>,
    last_skip_log: Mutex<Option<Instant>>,
}

impl ReportCallback {
    /// Logs skipped entries, throttled.
    fn log_skipped(&self, skipped: usize) {
        if skipped == 0 {
            return;
        }
        let Ok(mut last) = self.last_skip_log.lock() else {
            return;
        };
        let now = Instant::now();
        if last.is_none_or(|t| now.saturating_duration_since(t) >= SKIP_LOG_EVERY) {
            *last = Some(now);
            tracing::info!(
                skipped,
                "camera activity: unreadable entries skipped, their previous state is kept"
            );
        }
    }
}

/// Largest symbolic-link buffer we try (characters).
const MAX_LINK: usize = 32_768;

/// The camera's symbolic link, retried with a larger buffer when 512 characters are not
/// enough.
fn symbolic_link(r: &IMFSensorActivityReport) -> windows::core::Result<String> {
    let mut size = 512usize;
    loop {
        let mut buf = vec![0u16; size];
        let mut written = 0u32;
        // SAFETY: the buffer is writable and its length is passed with it; `written`
        // receives a character count.
        match unsafe { r.GetSymbolicLink(&mut buf, &mut written) } {
            Ok(()) => return Ok(super::util::from_wide(&buf)),
            Err(e)
                if size < MAX_LINK
                    && (e.code() == MF_E_BUFFERTOOSMALL
                        || e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) =>
            {
                // Use the size Windows asked for when it gave one, else grow.
                size = (written as usize + 1).max(size * 4).min(MAX_LINK);
            }
            Err(e) => return Err(e),
        }
    }
}

/// The processes of one camera; `None` when one of them cannot be read.
fn processes(r: &IMFSensorActivityReport) -> Option<Vec<ProcessActivity>> {
    // SAFETY: plain COM calls on a valid interface; indexes stay below the given count.
    unsafe {
        let n = r.GetProcessCount().ok()?;
        let mut procs = Vec::with_capacity(n as usize);
        for i in 0..n {
            let p = r.GetProcessActivity(i).ok()?;
            let pid = p.GetProcessId().ok()?;
            procs.push(ProcessActivity {
                pid,
                streaming: p.GetStreamingState().ok()?.as_bool(),
                // To tell a reused process id apart later (pre-release review M1).
                created: super::process::created(pid),
            });
        }
        Some(procs)
    }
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
        // Entries whose camera cannot even be named: nothing to keep or update.
        let mut skipped = 0;
        for i in 0..count {
            // SAFETY: `i` is below the count the report gave.
            let Ok(r) = (unsafe { report.GetActivityReport(i) }) else {
                skipped += 1;
                continue;
            };
            let Ok(device) = symbolic_link(&r) else {
                skipped += 1;
                continue;
            };
            devices.push(DeviceReport {
                device,
                procs: processes(&r),
            });
        }
        if let Ok(mut s) = self.state.lock() {
            let before = s.streaming_count();
            skipped += s.apply(devices, Instant::now(), |d| self.presence.check(d));
            let after = s.streaming_count();
            if before != after {
                tracing::debug!(streaming = after, "camera activity changed");
            }
        }
        self.log_skipped(skipped);
        Ok(())
    }
}

/// A running sensor activity monitor. Stops and shuts down on drop.
pub struct CameraMonitor {
    api: MfApi,
    /// `Option` so Drop can release it before `MFShutdown`.
    monitor: Option<IMFSensorActivityMonitor>,
    state: Arc<Mutex<CameraActivity>>,
    presence: Arc<Presence>,
}

impl CameraMonitor {
    /// Loads Media Foundation and starts the monitor. Must be called on a COM-initialised
    /// thread. An error means: use the registry fallback.
    pub fn start() -> Result<Self, PlatformError> {
        let api = MfApi::load()?;
        // SAFETY: documented signature; balanced by MFShutdown in Drop or below.
        unsafe { (api.startup)(MF_VERSION, MFSTARTUP_LITE) }
            .ok()
            .map_err(|e| map_err(&e))?;
        let state = Arc::new(Mutex::new(CameraActivity::new(Instant::now())));
        let presence = Arc::new(Presence::default());
        let cb: IMFSensorActivitiesReportCallback = ReportCallback {
            state: state.clone(),
            presence: presence.clone(),
            last_skip_log: Mutex::new(None),
        }
        .into();
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: `cb` is a valid callback the monitor AddRefs; `raw` receives an owned
        // IMFSensorActivityMonitor pointer on success.
        let hr = unsafe { (api.create_monitor)(cb.as_raw(), &mut raw) };
        let monitor = if hr.is_err() {
            Err(map_hresult(hr))
        } else if raw.is_null() {
            Err(map_hresult(E_POINTER))
        } else {
            // SAFETY: an owned interface pointer from the successful call above.
            let m = unsafe { IMFSensorActivityMonitor::from_raw(raw) };
            // SAFETY: plain COM call on a valid interface.
            unsafe { m.Start() }.map(|()| m).map_err(|e| map_err(&e))
        };
        match monitor {
            Ok(m) => Ok(Self {
                presence,
                api,
                monitor: Some(m),
                state,
            }),
            Err(e) => {
                // SAFETY: balances the successful MFStartup above.
                let _ = unsafe { (api.shutdown)() };
                Err(e)
            }
        }
    }

    /// Current camera use; `teams` = a process in `teams_pids` streams. `None` = unknown:
    /// the first report has not come in yet (see `FIRST_REPORT_GRACE`), or the shared state
    /// is unusable, which only a bug could cause (a panic inside the callback aborts the
    /// process, it cannot poison the lock).
    pub fn usage(&self, teams_pids: &HashSet<u32>) -> Option<Usage> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.usage(teams_pids, Instant::now()))
    }
}

/// Whether the camera with this symbolic link (a device interface path) is still there:
/// `Some(false)` when Windows no longer knows the interface or reports it disabled, which
/// happens when its device is removed; `None` when that cannot be read.
///
/// `CM_Get_Device_Interface_PropertyW` with `DEVPKEY_DeviceInterface_Enabled`
/// (`DEVPROP_TYPE_BOOLEAN`), Windows Vista and later, cfgmgr32.dll; see
/// <https://learn.microsoft.com/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_get_device_interface_propertyw>
/// and <https://learn.microsoft.com/windows-hardware/drivers/install/devpkey-deviceinterface-enabled>.
fn present(link: &str) -> Option<bool> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_Interface_PropertyW, CR_NO_SUCH_DEVICE_INTERFACE, CR_SUCCESS,
    };
    use windows::Win32::Devices::Properties::{
        DEVPKEY_DeviceInterface_Enabled, DEVPROP_TYPE_BOOLEAN, DEVPROPTYPE,
    };
    let wide: Vec<u16> = link.encode_utf16().chain(std::iter::once(0)).collect();
    let mut kind = DEVPROPTYPE::default();
    let mut value = 0u8;
    let mut size = 1u32;
    // SAFETY: `wide` is NUL-terminated; the buffer is one writable byte and its size is
    // passed with it (a DEVPROP_BOOLEAN is one byte); flags must be 0.
    let cr = unsafe {
        CM_Get_Device_Interface_PropertyW(
            PCWSTR(wide.as_ptr()),
            &DEVPKEY_DeviceInterface_Enabled,
            &mut kind,
            Some(std::ptr::from_mut(&mut value)),
            &mut size,
            0,
        )
    };
    if cr == CR_NO_SUCH_DEVICE_INTERFACE {
        Some(false)
    } else if cr == CR_SUCCESS && kind == DEVPROP_TYPE_BOOLEAN && size == 1 {
        // DEVPROP_TRUE is 0xFF, DEVPROP_FALSE 0.
        Some(value != 0)
    } else {
        None
    }
}

/// Most cameras whose first presence check is logged.
const PRESENCE_LOG_MAX: usize = 32;

/// [`present`], with one debug line per camera for its first answer (pre-release review
/// N2): it shows in the field whether the symbolic links really are device interfaces. The
/// line has a number in order of appearance, never the link or a name.
#[derive(Default)]
struct Presence {
    /// Cameras checked so far (at most [`PRESENCE_LOG_MAX`]).
    seen: Mutex<Vec<String>>,
}

impl Presence {
    fn check(&self, link: &str) -> Option<bool> {
        let answer = present(link);
        if let Ok(mut seen) = self.seen.lock()
            && seen.len() < PRESENCE_LOG_MAX
            && !seen.iter().any(|l| l == link)
        {
            seen.push(link.to_owned());
            tracing::debug!(
                camera = seen.len(),
                present = ?answer,
                "camera presence: first check"
            );
        }
        answer
    }
}

impl CameraMonitor {
    /// Drops cameras that are gone and processes that are no longer in `running`, a process
    /// list taken at or after `listed_at`, so an unplugged camera does not stay in use
    /// (pre-release review M1).
    pub fn prune(&self, listed_at: Instant, running: &HashSet<u32>) {
        if let Ok(mut s) = self.state.lock() {
            let dropped = s.prune(listed_at, running, super::process::created, |d| {
                self.presence.check(d)
            });
            if dropped > 0 {
                tracing::debug!(
                    dropped,
                    streaming = s.streaming_count(),
                    "camera activity: ended processes dropped"
                );
            }
        }
    }
}

impl Drop for CameraMonitor {
    fn drop(&mut self) {
        if let Some(m) = self.monitor.take() {
            // SAFETY: stops and shuts down the monitor started in `start`.
            unsafe {
                let _ = m.Stop();
                if let Ok(s) = m.cast::<IMFShutdown>() {
                    let _ = s.Shutdown();
                }
            }
            // Release our reference before Media Foundation shuts down.
            drop(m);
        }
        // SAFETY: balances MFStartup in `start`, after the monitor is gone.
        let _ = unsafe { (self.api.shutdown)() };
    }
}
