//! Teams HA Link entry point.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    win::app::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "Teams HA Link {} is a Windows application. On this platform only the library and its tests are built.",
        teams_ha_link::core::APP_VERSION
    );
    std::process::ExitCode::FAILURE
}
