//! Is the microphone or camera in use, and by Teams? The pure rules behind the Windows
//! sources (#75), so they are tested on every platform.
//!
//! Sources, in order of preference:
//! - Camera: the Media Foundation sensor activity monitor (`MFCreateSensorActivityMonitor`,
//!   documented, Windows 10 1703 and later). It reports per camera which processes use it
//!   and whether they stream.
//! - Microphone: Core Audio capture sessions (`IAudioSessionManager2`); a session in state
//!   `AudioSessionStateActive` has a running stream.
//! - Fallback for both: the privacy `ConsentStore` in the registry (`LastUsedTimeStart` /
//!   `LastUsedTimeStop`). Recent Windows builds (seen on 26300) no longer write those values;
//!   then the registry says nothing and the state is unknown, never "not in use".

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use super::engine::PlatformError;
use super::signals::Tri;

/// Whether the device is in use, and by Teams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub any: bool,
    pub teams: bool,
}

// ---------------------------------------------------------------------------------------
// Registry fallback (ConsentStore)
// ---------------------------------------------------------------------------------------

/// One app subkey under `ConsentStore\<capability>` (or under its `NonPackaged` subkey).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsentEntry {
    /// Package family name, or the mangled path of a desktop app.
    pub app: String,
    /// `true` for a desktop app under `NonPackaged`.
    pub non_packaged: bool,
    /// `LastUsedTimeStart` (FILETIME as QWORD), `None` when the value is missing.
    pub start: Option<u64>,
    /// `LastUsedTimeStop`, `None` when the value is missing.
    pub stop: Option<u64>,
}

/// What the registry says about one capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentReading {
    Known(Usage),
    /// Apps are listed, but not one has a usage time: this Windows build keeps them
    /// elsewhere, so the registry cannot tell whether the device is in use (#75).
    NoTimestamps,
}

/// Evaluates the app subkeys of one capability. An app uses the device while its start time
/// is set and its stop time is 0.
pub fn evaluate_consent(entries: &[ConsentEntry], teams_package: &str) -> ConsentReading {
    if !entries.is_empty()
        && entries
            .iter()
            .all(|e| e.start.is_none() && e.stop.is_none())
    {
        return ConsentReading::NoTimestamps;
    }
    let mut u = Usage::default();
    for e in entries {
        let start = e.start.unwrap_or(0);
        let stop = e.stop.unwrap_or(1);
        if start > 0 && stop == 0 {
            u.any = true;
            if !e.non_packaged && e.app.eq_ignore_ascii_case(teams_package) {
                u.teams = true;
            }
        }
    }
    ConsentReading::Known(u)
}

// ---------------------------------------------------------------------------------------
// Camera: sensor activity reports
// ---------------------------------------------------------------------------------------

/// One process in a sensor activity report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessActivity {
    pub pid: u32,
    pub streaming: bool,
}

/// One camera in a sensor activity report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceReport {
    /// Symbolic link of the camera.
    pub device: String,
    /// Its processes; `None` when one of them could not be read. The camera then keeps its
    /// previous state instead of losing a streaming process (#76 review M1).
    pub procs: Option<Vec<ProcessActivity>>,
}

/// How long after the monitor starts the camera state stays unknown while no report has
/// come in. The first report arrives asynchronously (Microsoft's example waits 500 ms); a
/// start during a call must not publish a short false "off" (#76 review M2). After this,
/// no report means no camera in use, as in Microsoft's example.
pub const FIRST_REPORT_GRACE: Duration = Duration::from_secs(3);

/// The latest known activity per camera, built from sensor activity reports.
///
/// The documentation does not say whether a report lists every camera or only the ones that
/// changed, so a report replaces the entries of the cameras it names and leaves the others.
#[derive(Clone, Debug)]
pub struct CameraActivity {
    /// Symbolic link of the camera -> its processes.
    devices: BTreeMap<String, Vec<ProcessActivity>>,
    started: Instant,
    reported: bool,
}

impl CameraActivity {
    /// A monitor started at `started`, without reports yet.
    pub fn new(started: Instant) -> Self {
        Self {
            devices: BTreeMap::new(),
            started,
            reported: false,
        }
    }

    /// Applies one report. Returns how many cameras were skipped because their processes
    /// could not be read.
    pub fn apply<I>(&mut self, report: I) -> usize
    where
        I: IntoIterator<Item = DeviceReport>,
    {
        let mut skipped = 0;
        for r in report {
            match r.procs {
                None => skipped += 1,
                Some(procs) => {
                    self.reported = true;
                    if procs.is_empty() {
                        self.devices.remove(&r.device);
                    } else {
                        self.devices.insert(r.device, procs);
                    }
                }
            }
        }
        skipped
    }

    /// Any camera streams to any process; `teams` = to a process in `teams_pids`. `None`
    /// (unknown) until the first report, for at most [`FIRST_REPORT_GRACE`].
    pub fn usage(&self, teams_pids: &HashSet<u32>, now: Instant) -> Option<Usage> {
        if !self.reported && now.saturating_duration_since(self.started) < FIRST_REPORT_GRACE {
            return None;
        }
        let mut u = Usage::default();
        for p in self.devices.values().flatten().filter(|p| p.streaming) {
            u.any = true;
            if teams_pids.contains(&p.pid) {
                u.teams = true;
            }
        }
        Some(u)
    }

    /// Number of streaming processes (for a log line without names).
    pub fn streaming_count(&self) -> usize {
        self.devices
            .values()
            .flatten()
            .filter(|p| p.streaming)
            .count()
    }
}

// ---------------------------------------------------------------------------------------
// From sources to signals
// ---------------------------------------------------------------------------------------

/// Detail for the log when the registry lists apps without usage times (#75).
pub const NO_TIMESTAMPS: &str = "privacy registry has no usage times on this Windows build";

/// Registry fallback: (any app, Teams). An error means the registry cannot tell, so the
/// signals become unknown and the feature is limited.
pub fn registry_signals(
    r: Result<ConsentReading, PlatformError>,
) -> Result<(Tri, Tri), PlatformError> {
    match r? {
        ConsentReading::Known(u) => Ok((Tri::from_bool(u.any), Tri::from_bool(u.teams))),
        ConsentReading::NoTimestamps => Err(PlatformError::Other(NO_TIMESTAMPS.into())),
    }
}

/// Camera signals (any app, Teams). `monitor` is `None` when the sensor activity monitor
/// could not start (for example Windows N without Media Feature Pack): then the registry
/// decides. `Some(None)` = the monitor runs but has no first report yet: unknown, not an
/// error. Without a process list a streaming process cannot be tied to Teams.
pub fn camera_signals(
    monitor: Option<Option<Usage>>,
    processes_known: bool,
    registry: impl FnOnce() -> Result<ConsentReading, PlatformError>,
) -> Result<(Tri, Tri), PlatformError> {
    match monitor {
        Some(Some(u)) => Ok((
            Tri::from_bool(u.any),
            if processes_known {
                Tri::from_bool(u.teams)
            } else {
                Tri::Unknown
            },
        )),
        Some(None) => Ok((Tri::Unknown, Tri::Unknown)),
        None => registry_signals(registry()),
    }
}

/// Microphone in use. `audio` is the Core Audio answer, `None` when Core Audio is not
/// available or failed; then the registry decides.
pub fn mic_signal(
    audio: Option<bool>,
    registry: impl FnOnce() -> Result<ConsentReading, PlatformError>,
) -> Result<Tri, PlatformError> {
    match audio {
        Some(b) => Ok(Tri::from_bool(b)),
        None => registry_signals(registry()).map(|(any, _)| any),
    }
}

/// One error for the "microphone and camera use" feature from the errors of both sources
/// (#76 review N4). A single error is kept as it is, so its reason (no access, not found)
/// survives; two become one detail line, "no access" when either says so.
pub fn capture_error(
    mic: Option<PlatformError>,
    camera: Option<PlatformError>,
) -> Option<PlatformError> {
    match (mic, camera) {
        (None, None) => None,
        (Some(e), None) | (None, Some(e)) => Some(e),
        (Some(PlatformError::AccessDenied), Some(_))
        | (Some(_), Some(PlatformError::AccessDenied)) => Some(PlatformError::AccessDenied),
        (Some(m), Some(c)) => Some(PlatformError::Other(format!(
            "microphone: {m}; camera: {c}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEAMS: &str = "MSTeams_8wekyb3d8bbwe";

    fn entry(app: &str, non_packaged: bool, start: Option<u64>, stop: Option<u64>) -> ConsentEntry {
        ConsentEntry {
            app: app.into(),
            non_packaged,
            start,
            stop,
        }
    }

    /// Synthetic fixture of a `ConsentStore` as older builds write it: usage times per app,
    /// Teams currently using the device.
    fn store_with_timestamps(teams_in_use: bool) -> Vec<ConsentEntry> {
        let teams_stop = if teams_in_use { 0 } else { 134_000_000_500 };
        vec![
            entry(TEAMS, false, Some(134_000_000_000), Some(teams_stop)),
            entry(
                "Microsoft.WindowsCamera_8wekyb3d8bbwe",
                false,
                Some(133_000_000_000),
                Some(133_000_000_900),
            ),
            entry(
                "C:#Program Files#Example#example.exe",
                true,
                Some(132_000_000_000),
                Some(132_000_000_100),
            ),
            // Listed but never used: no values at all.
            entry("Example.App_abcdefghijklm", false, None, None),
        ]
    }

    /// Synthetic fixture of the `ConsentStore` seen on build 26300 (#75): the same kind of
    /// subkeys, Teams and `NonPackaged` among them, but not one usage time.
    fn store_without_timestamps() -> Vec<ConsentEntry> {
        vec![
            entry(TEAMS, false, None, None),
            entry("Microsoft.WindowsCamera_8wekyb3d8bbwe", false, None, None),
            entry("Example.App_abcdefghijklm", false, None, None),
            entry("C:#Program Files#Example#example.exe", true, None, None),
        ]
    }

    #[test]
    fn timestamps_teams_in_use() {
        assert_eq!(
            evaluate_consent(&store_with_timestamps(true), TEAMS),
            ConsentReading::Known(Usage {
                any: true,
                teams: true
            })
        );
    }

    #[test]
    fn timestamps_nothing_in_use() {
        assert_eq!(
            evaluate_consent(&store_with_timestamps(false), TEAMS),
            ConsentReading::Known(Usage::default())
        );
    }

    #[test]
    fn desktop_app_in_use_is_not_teams() {
        let mut s = store_with_timestamps(false);
        s.push(entry(TEAMS, true, Some(5), Some(0)));
        assert_eq!(
            evaluate_consent(&s, TEAMS),
            ConsentReading::Known(Usage {
                any: true,
                teams: false
            })
        );
    }

    #[test]
    fn no_timestamps_is_not_not_in_use() {
        assert_eq!(
            evaluate_consent(&store_without_timestamps(), TEAMS),
            ConsentReading::NoTimestamps
        );
    }

    #[test]
    fn empty_store_means_never_used() {
        assert_eq!(
            evaluate_consent(&[], TEAMS),
            ConsentReading::Known(Usage::default())
        );
    }

    #[test]
    fn one_timestamp_is_enough_to_trust_the_store() {
        let mut s = store_without_timestamps();
        s.push(entry("Other.App_x", false, Some(10), Some(20)));
        assert_eq!(
            evaluate_consent(&s, TEAMS),
            ConsentReading::Known(Usage::default())
        );
    }

    fn pa(pid: u32, streaming: bool) -> ProcessActivity {
        ProcessActivity { pid, streaming }
    }

    fn dev(device: &str, procs: Vec<ProcessActivity>) -> DeviceReport {
        DeviceReport {
            device: device.into(),
            procs: Some(procs),
        }
    }

    fn unreadable(device: &str) -> DeviceReport {
        DeviceReport {
            device: device.into(),
            procs: None,
        }
    }

    /// A monitor that started long enough ago that the grace period is over.
    fn settled() -> (CameraActivity, Instant) {
        let t0 = Instant::now();
        (CameraActivity::new(t0), t0 + FIRST_REPORT_GRACE)
    }

    #[test]
    fn camera_streaming_to_teams_tree() {
        let teams: HashSet<u32> = [100, 101].into();
        let (mut c, now) = settled();
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
        c.apply([dev(r"\\?\usb#cam1", vec![pa(101, true)])]);
        assert_eq!(
            c.usage(&teams, now),
            Some(Usage {
                any: true,
                teams: true
            })
        );
        assert_eq!(c.streaming_count(), 1);
    }

    #[test]
    fn camera_used_by_other_app_only() {
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        c.apply([dev("cam", vec![pa(100, false), pa(555, true)])]);
        assert_eq!(
            c.usage(&teams, now),
            Some(Usage {
                any: true,
                teams: false
            })
        );
    }

    #[test]
    fn report_for_one_camera_keeps_the_other() {
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        c.apply([dev("cam1", vec![pa(100, true)])]);
        c.apply([dev("ir", vec![pa(7, false)])]);
        assert!(c.usage(&teams, now).unwrap().teams);
        // Teams stops: the process is still listed but no longer streams.
        c.apply([dev("cam1", vec![pa(100, false)])]);
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
        // The process closed the camera.
        c.apply([dev("cam1", vec![])]);
        assert_eq!(c.streaming_count(), 0);
    }

    #[test]
    fn unreadable_camera_keeps_its_state_and_the_rest_applies() {
        // M1: one camera that cannot be read must not throw away the whole report.
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        c.apply([
            dev("cam1", vec![pa(100, true)]),
            dev("cam2", vec![pa(9, true)]),
        ]);
        let skipped = c.apply([unreadable("cam1"), dev("cam2", vec![pa(9, false)])]);
        assert_eq!(skipped, 1);
        // cam1 keeps Teams streaming; cam2's stop was applied.
        assert_eq!(
            c.usage(&teams, now),
            Some(Usage {
                any: true,
                teams: true
            })
        );
        assert_eq!(c.streaming_count(), 1);
    }

    #[test]
    fn unknown_until_first_report_within_grace() {
        // M2: a start during a call must not publish a short false "off".
        let teams: HashSet<u32> = [100].into();
        let t0 = Instant::now();
        let mut c = CameraActivity::new(t0);
        assert_eq!(c.usage(&teams, t0), None);
        assert_eq!(c.usage(&teams, t0 + Duration::from_millis(2900)), None);
        // An unreadable entry is not a report yet.
        c.apply([unreadable("cam1")]);
        assert_eq!(c.usage(&teams, t0 + Duration::from_secs(1)), None);
        c.apply([dev("cam1", vec![pa(100, true)])]);
        assert_eq!(
            c.usage(&teams, t0 + Duration::from_secs(1)),
            Some(Usage {
                any: true,
                teams: true
            })
        );
    }

    #[test]
    fn no_report_after_grace_is_not_in_use() {
        let teams: HashSet<u32> = HashSet::new();
        let t0 = Instant::now();
        let c = CameraActivity::new(t0);
        assert_eq!(
            c.usage(&teams, t0 + FIRST_REPORT_GRACE),
            Some(Usage::default())
        );
    }

    fn known(any: bool, teams: bool) -> ConsentReading {
        ConsentReading::Known(Usage { any, teams })
    }

    #[test]
    fn camera_without_media_foundation_uses_the_registry() {
        // B1: no sensor monitor (Windows N) -> registry; without timestamps -> limited.
        assert_eq!(
            camera_signals(None, true, || Ok(known(true, true))),
            Ok((Tri::On, Tri::On))
        );
        assert_eq!(
            camera_signals(None, true, || Ok(ConsentReading::NoTimestamps)),
            Err(PlatformError::Other(NO_TIMESTAMPS.into()))
        );
        assert_eq!(
            camera_signals(None, true, || Err(PlatformError::AccessDenied)),
            Err(PlatformError::AccessDenied)
        );
    }

    #[test]
    fn camera_monitor_wins_and_pending_is_unknown() {
        let reg = || -> Result<ConsentReading, PlatformError> { panic!("registry not used") };
        let u = Usage {
            any: true,
            teams: true,
        };
        assert_eq!(
            camera_signals(Some(Some(u)), true, reg),
            Ok((Tri::On, Tri::On))
        );
        assert_eq!(
            camera_signals(Some(Some(u)), false, reg),
            Ok((Tri::On, Tri::Unknown))
        );
        assert_eq!(
            camera_signals(Some(None), true, reg),
            Ok((Tri::Unknown, Tri::Unknown))
        );
    }

    #[test]
    fn mic_falls_back_to_registry_when_core_audio_fails() {
        let reg = || -> Result<ConsentReading, PlatformError> { panic!("registry not used") };
        assert_eq!(mic_signal(Some(true), reg), Ok(Tri::On));
        assert_eq!(mic_signal(None, || Ok(known(true, false))), Ok(Tri::On));
        assert_eq!(
            mic_signal(None, || Ok(ConsentReading::NoTimestamps)),
            Err(PlatformError::Other(NO_TIMESTAMPS.into()))
        );
    }

    #[test]
    fn errors_of_both_sources_are_kept() {
        let nf = || PlatformError::Other("0x80070002".into());
        let nt = || PlatformError::Other(NO_TIMESTAMPS.into());
        assert_eq!(capture_error(None, None), None);
        assert_eq!(capture_error(Some(nf()), None), Some(nf()));
        assert_eq!(capture_error(None, Some(nt())), Some(nt()));
        assert_eq!(
            capture_error(Some(nf()), Some(PlatformError::AccessDenied)),
            Some(PlatformError::AccessDenied)
        );
        assert_eq!(
            capture_error(Some(nf()), Some(nt())),
            Some(PlatformError::Other(format!(
                "microphone: 0x80070002; camera: {NO_TIMESTAMPS}"
            )))
        );
    }
}
