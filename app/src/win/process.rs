//! Process list: is new Teams running, and which process ids belong to it.

use std::collections::{HashMap, HashSet};

use teams_ha_link::core::engine::PlatformError;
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
}

impl TeamsProcesses {
    pub fn running(&self) -> bool {
        !self.main.is_empty()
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
    let mut out = TeamsProcesses::default();
    let parent: HashMap<u32, u32> = entries.iter().map(|(p, pp, _)| (*p, *pp)).collect();
    for (pid, _, name) in &entries {
        if name.eq_ignore_ascii_case(TEAMS_EXE) {
            out.main.insert(*pid);
        }
    }
    for (pid, _, _) in &entries {
        let mut cur = *pid;
        for _ in 0..6 {
            if out.main.contains(&cur) {
                out.tree.insert(*pid);
                break;
            }
            match parent.get(&cur) {
                Some(p) if *p != cur && *p != 0 => cur = *p,
                _ => break,
            }
        }
    }
    Ok(out)
}
