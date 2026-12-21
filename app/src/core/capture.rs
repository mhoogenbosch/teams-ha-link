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
    /// Creation time of the process (FILETIME ticks) when the report came in, `None` when it
    /// could not be read. Tells a reused process id apart (see [`CameraActivity::prune`]).
    pub created: Option<u64>,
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

/// What the latest report said about one camera.
#[derive(Clone, Debug)]
struct CameraEntry {
    procs: Vec<ProcessActivity>,
    /// When that report was applied.
    applied: Instant,
}

/// The latest known activity per camera, built from sensor activity reports.
///
/// The documentation does not say whether a report lists every camera or only the ones that
/// changed, so a report replaces the entries of the cameras it names and leaves the others.
/// A camera that is unplugged while it streams may therefore never be reported again; it is
/// dropped once it is gone or its processes no longer run ([`Self::prune`], pre-release
/// review M1).
#[derive(Clone, Debug)]
pub struct CameraActivity {
    /// Symbolic link of the camera -> its latest entry.
    devices: BTreeMap<String, CameraEntry>,
    /// Cameras (by symbolic link) that Windows confirmed to be plugged in, kept apart from
    /// their entries so a later report does not forget it (pre-release review N3). Only such
    /// a camera is dropped when it is no longer there: a link that is no device interface at
    /// all (a sensor group, for example) can never be confirmed, and must not be mistaken for
    /// an unplugged one.
    confirmed: HashSet<String>,
    started: Instant,
    reported: bool,
}

impl CameraActivity {
    /// A monitor started at `started`, without reports yet.
    pub fn new(started: Instant) -> Self {
        Self {
            devices: BTreeMap::new(),
            confirmed: HashSet::new(),
            started,
            reported: false,
        }
    }

    /// Applies one report, received at `now`. A camera that is not confirmed yet is checked
    /// with `present` right away, so it can be dropped as soon as it is unplugged (see
    /// [`Self::prune`]). Returns how many cameras were skipped because their processes could
    /// not be read.
    pub fn apply<I>(
        &mut self,
        report: I,
        now: Instant,
        mut present: impl FnMut(&str) -> Option<bool>,
    ) -> usize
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
                        if !self.confirmed.contains(&r.device) && present(&r.device) == Some(true) {
                            self.confirmed.insert(r.device.clone());
                        }
                        self.devices.insert(
                            r.device,
                            CameraEntry {
                                procs,
                                applied: now,
                            },
                        );
                    }
                }
            }
        }
        skipped
    }

    /// Drops cameras that are gone and processes that no longer run, so a camera that was
    /// unplugged while it streamed does not stay "in use" until the app restarts
    /// (pre-release review M1). Windows may never report such a camera again.
    ///
    /// `present` tells whether a camera (by symbolic link) is still there: `Some(false)`
    /// drops it with its processes once Windows confirmed it before (here or in
    /// [`Self::apply`]); `None` (cannot tell) keeps it.
    ///
    /// `running` is a process list taken at or after `listed_at`. Only entries applied
    /// before `listed_at` are checked against it: a process in such a report existed before
    /// the list was taken, so its absence means it ended. A newer report may name a process
    /// that started after the list, and is left alone until the next list.
    ///
    /// Process ids are reused: a listed id whose creation time (`created`, asked only for
    /// the processes still kept) differs from the one recorded with the report belongs to
    /// another process, and is dropped too. When either time is unknown the entry stays,
    /// as in [`super::proctree::teams_tree`]. Returns how many processes were dropped.
    pub fn prune(
        &mut self,
        listed_at: Instant,
        running: &HashSet<u32>,
        mut created: impl FnMut(u32) -> Option<u64>,
        mut present: impl FnMut(&str) -> Option<bool>,
    ) -> usize {
        let mut dropped = 0;
        let Self {
            devices, confirmed, ..
        } = self;
        devices.retain(|device, entry| {
            match present(device) {
                Some(true) => {
                    if !confirmed.contains(device) {
                        confirmed.insert(device.clone());
                    }
                }
                Some(false) if confirmed.contains(device) => {
                    dropped += entry.procs.len();
                    return false;
                }
                _ => {}
            }
            let CameraEntry { procs, applied, .. } = entry;
            if *applied >= listed_at {
                return true;
            }
            let before = procs.len();
            procs.retain(|p| {
                running.contains(&p.pid)
                    && match (p.created, created(p.pid)) {
                        (Some(then), Some(now)) => then == now,
                        _ => true,
                    }
            });
            dropped += before - procs.len();
            !procs.is_empty()
        });
        dropped
    }

    /// Any camera streams to any process; `teams` = to a process in `teams_pids`. `None`
    /// (unknown) until the first report, for at most [`FIRST_REPORT_GRACE`].
    pub fn usage(&self, teams_pids: &HashSet<u32>, now: Instant) -> Option<Usage> {
        if !self.reported && now.saturating_duration_since(self.started) < FIRST_REPORT_GRACE {
            return None;
        }
        let mut u = Usage::default();
        for p in self.processes().filter(|p| p.streaming) {
            u.any = true;
            if teams_pids.contains(&p.pid) {
                u.teams = true;
            }
        }
        Some(u)
    }

    /// Number of streaming processes (for a log line without names).
    pub fn streaming_count(&self) -> usize {
        self.processes().filter(|p| p.streaming).count()
    }

    fn processes(&self) -> impl Iterator<Item = &ProcessActivity> {
        self.devices.values().flat_map(|e| &e.procs)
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
        ProcessActivity {
            pid,
            streaming,
            created: None,
        }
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

    fn ap<I: IntoIterator<Item = DeviceReport>>(c: &mut CameraActivity, report: I) -> usize {
        c.apply(report, Instant::now(), |_| None)
    }

    fn born(pid: u32, streaming: bool, created: u64) -> ProcessActivity {
        ProcessActivity {
            pid,
            streaming,
            created: Some(created),
        }
    }

    /// Pre-release review M1: a USB camera unplugged while Teams streams is never reported
    /// again; once Teams' process is gone the camera is no longer in use.
    #[test]
    fn processes_that_ended_are_dropped() {
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        let t = Instant::now();
        c.apply([dev("usb-cam", vec![pa(100, true)])], t, |_| None);
        c.apply(
            [dev("built-in", vec![pa(7, true), pa(8, false)])],
            t,
            |_| None,
        );
        // Everything still runs: nothing changes.
        let all: HashSet<u32> = [7, 8, 100].into();
        assert_eq!(
            c.prune(t + Duration::from_secs(1), &all, |_| None, |_| None),
            0
        );
        assert_eq!(c.streaming_count(), 2);
        // Teams (100) ended without a report for the unplugged camera.
        let rest: HashSet<u32> = [7, 8].into();
        assert_eq!(
            c.prune(t + Duration::from_secs(2), &rest, |_| None, |_| None),
            1
        );
        assert_eq!(
            c.usage(&teams, now),
            Some(Usage {
                any: true,
                teams: false
            })
        );
        // The other app ends too: no camera in use.
        assert_eq!(
            c.prune(
                t + Duration::from_secs(3),
                &HashSet::new(),
                |_| None,
                |_| None
            ),
            2
        );
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
    }

    /// An unplugged camera is dropped while its app still runs; one whose presence cannot
    /// be read is kept.
    #[test]
    fn a_removed_camera_is_dropped() {
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        let t = Instant::now();
        c.apply([dev("usb-cam", vec![pa(100, true)])], t, |_| None);
        c.apply([dev("built-in", vec![pa(100, false)])], t, |_| None);
        let running: HashSet<u32> = [100].into();
        let later = t + Duration::from_secs(1);
        assert_eq!(c.prune(later, &running, |_| None, |_| None), 0);
        // Never confirmed present (not a device interface?): "not there" is not trusted.
        let gone = |d: &str| Some(d != "usb-cam");
        assert_eq!(c.prune(later, &running, |_| None, gone), 0);
        assert_eq!(c.prune(later, &running, |_| None, |_| Some(true)), 0);
        assert!(c.usage(&teams, now).unwrap().teams);
        assert_eq!(c.prune(later, &running, |_| None, gone), 1);
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
        assert_eq!(c.streaming_count(), 0);
        // Also a report newer than the process list.
        c.apply([dev("usb-cam", vec![pa(100, true)])], later, |_| None);
        assert_eq!(c.prune(t, &running, |_| None, gone), 1);
        assert_eq!(c.streaming_count(), 0);
    }

    /// Pre-release review N3: a camera is confirmed when its report comes in, and stays
    /// confirmed when a later report replaces its entry.
    #[test]
    fn a_camera_is_confirmed_on_its_report_and_stays_confirmed() {
        let t = Instant::now();
        let later = t + Duration::from_secs(1);
        let running: HashSet<u32> = [100].into();
        let gone = |_: &str| Some(false);
        let mut c = CameraActivity::new(t);
        // Confirmed by the report itself: unplugged before any prune, still dropped.
        let mut asked = 0;
        c.apply([dev("usb-cam", vec![pa(100, true)])], t, |_| {
            asked += 1;
            Some(true)
        });
        assert_eq!(asked, 1);
        assert_eq!(c.prune(later, &running, |_| None, gone), 1);
        assert_eq!(c.streaming_count(), 0);
        // Plugged in again: a late report inserts it anew without asking again, and it is
        // still known as a real camera.
        c.apply([dev("usb-cam", vec![pa(100, true)])], t, |_| {
            panic!("asked again")
        });
        assert_eq!(c.prune(later, &running, |_| None, gone), 1);
        // A link Windows never confirmed is not dropped on "not there".
        c.apply([dev("group", vec![pa(100, true)])], t, |_| None);
        assert_eq!(c.prune(later, &running, |_| None, gone), 0);
        assert_eq!(c.streaming_count(), 1);
    }

    /// A report newer than the process list may name a process that started after it.
    #[test]
    fn a_report_newer_than_the_process_list_is_kept() {
        let t = Instant::now();
        let mut c = CameraActivity::new(t);
        c.apply(
            [dev("cam", vec![pa(200, true)])],
            t + Duration::from_secs(5),
            |_| None,
        );
        assert_eq!(
            c.prune(
                t + Duration::from_secs(5),
                &HashSet::new(),
                |_| None,
                |_| None
            ),
            0
        );
        assert_eq!(
            c.prune(
                t + Duration::from_secs(4),
                &HashSet::new(),
                |_| None,
                |_| None
            ),
            0
        );
        assert_eq!(c.streaming_count(), 1);
        assert_eq!(
            c.prune(
                t + Duration::from_secs(6),
                &HashSet::new(),
                |_| None,
                |_| None
            ),
            1
        );
        assert_eq!(c.streaming_count(), 0);
    }

    /// A process id that now belongs to another process (another creation time) is gone;
    /// an unknown time keeps the entry, as in `proctree`.
    #[test]
    fn a_reused_process_id_is_dropped() {
        let t = Instant::now();
        let later = t + Duration::from_secs(1);
        let running: HashSet<u32> = [100].into();
        let mut c = CameraActivity::new(t);
        c.apply([dev("cam", vec![born(100, true, 1_000)])], t, |_| None);
        assert_eq!(c.prune(later, &running, |_| Some(1_000), |_| None), 0);
        assert_eq!(c.prune(later, &running, |_| None, |_| None), 0);
        assert_eq!(c.streaming_count(), 1);
        assert_eq!(c.prune(later, &running, |_| Some(2_000), |_| None), 1);
        assert_eq!(c.streaming_count(), 0);
        // Without a recorded time only the process list counts.
        c.apply([dev("cam", vec![pa(100, true)])], t, |_| None);
        assert_eq!(c.prune(later, &running, |_| Some(2_000), |_| None), 0);
        assert_eq!(c.streaming_count(), 1);
    }

    #[test]
    fn camera_streaming_to_teams_tree() {
        let teams: HashSet<u32> = [100, 101].into();
        let (mut c, now) = settled();
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
        ap(&mut c, [dev(r"\\?\usb#cam1", vec![pa(101, true)])]);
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
        ap(&mut c, [dev("cam", vec![pa(100, false), pa(555, true)])]);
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
        ap(&mut c, [dev("cam1", vec![pa(100, true)])]);
        ap(&mut c, [dev("ir", vec![pa(7, false)])]);
        assert!(c.usage(&teams, now).unwrap().teams);
        // Teams stops: the process is still listed but no longer streams.
        ap(&mut c, [dev("cam1", vec![pa(100, false)])]);
        assert_eq!(c.usage(&teams, now), Some(Usage::default()));
        // The process closed the camera.
        ap(&mut c, [dev("cam1", vec![])]);
        assert_eq!(c.streaming_count(), 0);
    }

    #[test]
    fn unreadable_camera_keeps_its_state_and_the_rest_applies() {
        // M1: one camera that cannot be read must not throw away the whole report.
        let teams: HashSet<u32> = [100].into();
        let (mut c, now) = settled();
        ap(
            &mut c,
            [
                dev("cam1", vec![pa(100, true)]),
                dev("cam2", vec![pa(9, true)]),
            ],
        );
        let skipped = ap(
            &mut c,
            [unreadable("cam1"), dev("cam2", vec![pa(9, false)])],
        );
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
        ap(&mut c, [unreadable("cam1")]);
        assert_eq!(c.usage(&teams, t0 + Duration::from_secs(1)), None);
        ap(&mut c, [dev("cam1", vec![pa(100, true)])]);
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
