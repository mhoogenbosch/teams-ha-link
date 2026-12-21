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

/// The latest known activity per camera, built from sensor activity reports.
///
/// The documentation does not say whether a report lists every camera or only the ones that
/// changed, so a report replaces the entries of the cameras it names and leaves the others.
#[derive(Clone, Debug, Default)]
pub struct CameraActivity {
    /// Symbolic link of the camera -> its processes.
    devices: BTreeMap<String, Vec<ProcessActivity>>,
}

impl CameraActivity {
    /// Applies one report: (symbolic link, processes) per camera.
    pub fn apply<I>(&mut self, report: I)
    where
        I: IntoIterator<Item = (String, Vec<ProcessActivity>)>,
    {
        for (device, procs) in report {
            if procs.is_empty() {
                self.devices.remove(&device);
            } else {
                self.devices.insert(device, procs);
            }
        }
    }

    /// Any camera streams to any process; `teams` = to a process in `teams_pids`.
    pub fn usage(&self, teams_pids: &HashSet<u32>) -> Usage {
        let mut u = Usage::default();
        for p in self.devices.values().flatten().filter(|p| p.streaming) {
            u.any = true;
            if teams_pids.contains(&p.pid) {
                u.teams = true;
            }
        }
        u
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

    #[test]
    fn camera_streaming_to_teams_tree() {
        let teams: HashSet<u32> = [100, 101].into();
        let mut c = CameraActivity::default();
        assert_eq!(c.usage(&teams), Usage::default());
        c.apply([(r"\\?\usb#cam1".to_string(), vec![pa(101, true)])]);
        assert_eq!(
            c.usage(&teams),
            Usage {
                any: true,
                teams: true
            }
        );
        assert_eq!(c.streaming_count(), 1);
    }

    #[test]
    fn camera_used_by_other_app_only() {
        let teams: HashSet<u32> = [100].into();
        let mut c = CameraActivity::default();
        c.apply([("cam".to_string(), vec![pa(100, false), pa(555, true)])]);
        assert_eq!(
            c.usage(&teams),
            Usage {
                any: true,
                teams: false
            }
        );
    }

    #[test]
    fn report_for_one_camera_keeps_the_other() {
        let teams: HashSet<u32> = [100].into();
        let mut c = CameraActivity::default();
        c.apply([("cam1".to_string(), vec![pa(100, true)])]);
        c.apply([("ir".to_string(), vec![pa(7, false)])]);
        assert!(c.usage(&teams).teams);
        // Teams stops: the process is still listed but no longer streams.
        c.apply([("cam1".to_string(), vec![pa(100, false)])]);
        assert_eq!(c.usage(&teams), Usage::default());
        // The process closed the camera.
        c.apply([("cam1".to_string(), vec![])]);
        assert_eq!(c.streaming_count(), 0);
    }
}
