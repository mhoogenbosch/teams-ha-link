//! Fixed paths. Everything the app writes lives under `%LOCALAPPDATA%\TeamsHaLink`.

use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Fonts, FOLDERID_LocalAppData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
    FOLDERID_Programs, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath,
};
use windows::core::{GUID, PWSTR};

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath returns a CoTaskMem-allocated, NUL-terminated string that
    // we copy and then free exactly once.
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// `%LOCALAPPDATA%`.
pub fn local_app_data() -> Option<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

/// `%LOCALAPPDATA%\TeamsHaLink`.
pub fn data_dir() -> Option<PathBuf> {
    local_app_data().map(|p| p.join("TeamsHaLink"))
}

pub fn logs_dir(data: &std::path::Path) -> PathBuf {
    data.join("logs")
}

/// The new Teams log folder.
pub fn teams_log_dir() -> Option<PathBuf> {
    local_app_data().map(|p| {
        p.join("Packages")
            .join("MSTeams_8wekyb3d8bbwe")
            .join("LocalCache")
            .join("Microsoft")
            .join("MSTeams")
            .join("Logs")
    })
}

/// The Windows Fonts folder (`C:\Windows\Fonts`), from Windows itself rather than from an
/// environment variable.
pub fn fonts_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Fonts)
}

/// The Program Files folders (32-bit first: Edge is there), from Windows itself rather than
/// from an environment variable.
pub fn program_files() -> Vec<PathBuf> {
    [FOLDERID_ProgramFilesX86, FOLDERID_ProgramFiles]
        .iter()
        .filter_map(known_folder)
        .collect()
}

/// The per-user Start-menu "Programs" folder.
pub fn start_menu_programs() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

/// The PC name (host name).
pub fn machine_name() -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length describe valid writable memory.
    let ok = unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if ok.is_ok() {
        super::util::from_wide(&buf[..len as usize])
    } else {
        std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())
    }
}
