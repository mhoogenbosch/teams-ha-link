//! Process list: is new Teams running, and which process ids belong to it.

use std::collections::HashSet;

use teams_ha_link::core::engine::PlatformError;
use teams_ha_link::core::proctree::{ProcEntry, teams_tree};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// Executable name of new Teams.
pub const TEAMS_EXE: &str = "ms-teams.exe";

/// Result of one process scan.
#[derive(Debug, Default)]
pub struct TeamsProcesses {
    /// `ms-teams.exe` itself.
    pub main: HashSet<u32>,
    /// `ms-teams.exe` and all its descendants (WebView2 helpers etc.).
    pub tree: HashSet<u32>,
    /// Every process id in the list.
    pub all: HashSet<u32>,
}

impl TeamsProcesses {
    pub fn running(&self) -> bool {
        !self.main.is_empty()
    }
}

/// Creation time of a process (FILETIME ticks), `None` when it cannot be read.
pub fn created(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked and closed; the FILETIME outputs are plain locals.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut creation = FILETIME::default();
        let (mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let res = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        let _ = CloseHandle(handle);
        res.ok()?;
        Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }
}

/// Scans the process list.
pub fn scan() -> Result<TeamsProcesses, PlatformError> {
    // SAFETY: snapshot handle is checked and closed below; PROCESSENTRY32W is initialised
    // with its size as the API requires.
    let entries = unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .map_err(|e| super::util::map_err(&e))?;
        let mut v: Vec<(u32, u32, String)> = Vec::new();
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                v.push((
                    pe.th32ProcessID,
                    pe.th32ParentProcessID,
                    super::util::from_wide(&pe.szExeFile),
                ));
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        v
    };
    let entries: Vec<ProcEntry> = entries
        .into_iter()
        .map(|(pid, parent, exe)| ProcEntry { pid, parent, exe })
        .collect();
    let t = teams_tree(&entries, TEAMS_EXE, created);
    let out = TeamsProcesses {
        main: t.main,
        tree: t.tree,
        all: entries.iter().map(|e| e.pid).collect(),
    };
    Ok(out)
}

/// Running processes whose exe name matches `wanted`: full image paths where they could be
/// read, and the exe names of those whose path could not be read (#44).
pub fn running_images(wanted: impl Fn(&str) -> bool) -> (Vec<std::path::PathBuf>, Vec<String>) {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    let mut known = Vec::new();
    let mut unknown = Vec::new();
    // SAFETY: snapshot and process handles are checked and closed; PROCESSENTRY32W is
    // initialised with its size; the path buffer length is passed in characters.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return (known, unknown);
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let name = super::util::from_wide(&pe.szExeFile);
                if wanted(&name) {
                    let path =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pe.th32ProcessID)
                            .ok()
                            .and_then(|h| {
                                let mut buf = [0u16; 1024];
                                let mut len = buf.len() as u32;
                                let r = QueryFullProcessImageNameW(
                                    h,
                                    PROCESS_NAME_WIN32,
                                    windows::core::PWSTR(buf.as_mut_ptr()),
                                    &mut len,
                                );
                                let _ = CloseHandle(h);
                                r.ok().map(|()| {
                                    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
                                })
                            });
                    match path {
                        Some(p) => known.push(std::path::PathBuf::from(p)),
                        None => unknown.push(name),
                    }
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    (known, unknown)
}
