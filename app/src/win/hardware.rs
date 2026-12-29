//! Displays and mains power (#6). Read only; the rules are in `core::hardware`.

use teams_ha_link::core::engine::PlatformError;
use teams_ha_link::core::hardware::{self, ActiveDisplay, Displays, Link};
use teams_ha_link::core::signals::Tri;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

use super::util::{map_err, map_win32};

/// The desktop's own number of monitors: cheap, so it can tell between two full readings
/// that the displays changed. Not published: it counts a duplicated picture once.
pub fn monitors() -> i32 {
    // SAFETY: no pointers; returns 0 when it fails.
    unsafe { GetSystemMetrics(SM_CMONITORS) }
}

/// The active displays. Fails when Windows does not let this session look, for example over
/// Remote Desktop.
pub fn displays() -> Result<Displays, PlatformError> {
    // The displays can change between the two calls: then the buffer is too small and the
    // sizes are asked again, a few times at most.
    let mut last = ERROR_INSUFFICIENT_BUFFER;
    for _ in 0..3 {
        let (mut paths, mut modes) = (0u32, 0u32);
        // SAFETY: both pointers are valid, writable u32s.
        let e =
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) };
        if e != ERROR_SUCCESS {
            return Err(map_win32(e));
        }
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        // SAFETY: the counts are the lengths of the two buffers, which stay alive during the
        // call; the topology pointer must be null for QDC_ONLY_ACTIVE_PATHS.
        last = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path.as_mut_ptr(),
                &mut modes,
                mode.as_mut_ptr(),
                None,
            )
        };
        if last == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if last != ERROR_SUCCESS {
            return Err(map_win32(last));
        }
        let active: Vec<_> = path
            .iter()
            .take(paths as usize)
            .map(|p| ActiveDisplay {
                adapter: (
                    p.targetInfo.adapterId.LowPart,
                    p.targetInfo.adapterId.HighPart,
                ),
                target: p.targetInfo.id,
                link: Link::from_output_technology(p.targetInfo.outputTechnology.0),
            })
            .collect();
        return Ok(hardware::displays(&active));
    }
    Err(map_win32(last))
}

/// Mains power, battery or unknown.
pub fn on_ac_power() -> Result<Tri, PlatformError> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: `s` is a valid, writable SYSTEM_POWER_STATUS.
    unsafe { GetSystemPowerStatus(&mut s) }.map_err(|e| map_err(&e))?;
    Ok(hardware::on_ac_power(s.ACLineStatus, s.BatteryFlag))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real calls (Windows CI): an answer or an error, never a crash.
    #[test]
    fn windows_answers() {
        match displays() {
            Ok(d) => assert!(d.count.is_some()),
            Err(e) => assert_ne!(e.to_string(), ""),
        }
        assert!(on_ac_power().is_ok());
    }
}
