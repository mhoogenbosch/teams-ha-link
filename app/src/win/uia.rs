//! UI Automation probe for the mute button in the Teams meeting window (read-only).
//!
//! We look at the visible top-level windows of the Teams process tree and search for the
//! meeting microphone button: first by its automation id, then by button names in English
//! and Dutch. The button *label* tells the current state: "Unmute"/"Dempen opheffen" means
//! the microphone is muted, "Mute"/"Dempen" means it is live. Nothing is clicked or changed.

use std::collections::HashSet;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId,
    UIA_ControlTypePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, BSTR};

use teams_ha_link::core::engine::PlatformError;

use super::util::map_err;

/// Automation ids the Teams web UI uses for the meeting microphone button.
const MIC_IDS: [&str; 2] = ["microphone-button", "mic-button"];

pub struct Uia {
    automation: IUIAutomation,
}

/// Interprets a button label. `Some(true)` = muted.
pub fn muted_from_label(name: &str) -> Option<bool> {
    let n = name.trim().to_lowercase();
    // The label must be exactly the word(s), optionally followed by a shortcut hint in
    // parentheses, so buttons like "Mute all" are not mistaken for the microphone button.
    let is = |label: &str| {
        n.strip_prefix(label)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(" (") || rest.starts_with('('))
    };
    if is("unmute") || is("dempen opheffen") {
        Some(true)
    } else if is("mute") || is("dempen") {
        Some(false)
    } else {
        None
    }
}

fn teams_windows(pids: &HashSet<u32>) -> Vec<HWND> {
    struct Ctx<'a> {
        pids: &'a HashSet<u32>,
        out: Vec<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam carries a pointer to `Ctx` that outlives EnumWindows.
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx<'_>) };
        let mut pid = 0u32;
        // SAFETY: plain queries on a window handle supplied by EnumWindows.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if ctx.pids.contains(&pid) && IsWindowVisible(hwnd).as_bool() {
                ctx.out.push(hwnd);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        pids,
        out: Vec::new(),
    };
    // SAFETY: the callback only dereferences `ctx`, which lives until EnumWindows returns.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM((&raw mut ctx) as isize));
    }
    ctx.out
}

impl Uia {
    pub fn new() -> Result<Self, PlatformError> {
        // SAFETY: COM activation on a COM-initialised thread.
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| map_err(&e))?;
        Ok(Self { automation })
    }

    fn button_condition(&self) -> windows::core::Result<IUIAutomationCondition> {
        // SAFETY: COM calls with owned VARIANT values.
        unsafe {
            self.automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ButtonControlTypeId.0),
            )
        }
    }

    fn find_in(&self, root: &IUIAutomationElement) -> windows::core::Result<Option<bool>> {
        // SAFETY: COM calls on valid interfaces; returned BSTRs are owned.
        unsafe {
            for id in MIC_IDS {
                let cond = self.automation.CreatePropertyCondition(
                    UIA_AutomationIdPropertyId,
                    &VARIANT::from(BSTR::from(id)),
                )?;
                if let Ok(el) = root.FindFirst(TreeScope_Descendants, &cond) {
                    let name = el.CurrentName().unwrap_or_default().to_string();
                    if let Some(m) = muted_from_label(&name) {
                        return Ok(Some(m));
                    }
                }
            }
            let buttons = root.FindAll(TreeScope_Descendants, &self.button_condition()?)?;
            let n = buttons.Length()?.min(400);
            for i in 0..n {
                let Ok(el) = buttons.GetElement(i) else {
                    continue;
                };
                let name = el.CurrentName().unwrap_or_default().to_string();
                if name.len() > 80 {
                    continue;
                }
                if let Some(m) = muted_from_label(&name) {
                    return Ok(Some(m));
                }
            }
            Ok(None)
        }
    }

    /// Mute state shown in a Teams meeting window, if one is found.
    pub fn teams_muted(&self, pids: &HashSet<u32>) -> Result<Option<bool>, PlatformError> {
        for hwnd in teams_windows(pids) {
            // SAFETY: the handle comes from EnumWindows; UIA validates it.
            let Ok(root) = (unsafe { self.automation.ElementFromHandle(hwnd) }) else {
                continue;
            };
            match self.find_in(&root) {
                Ok(Some(m)) => return Ok(Some(m)),
                Ok(None) => {}
                Err(e) => return Err(map_err(&e)),
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::muted_from_label;

    #[test]
    fn labels() {
        assert_eq!(muted_from_label("Unmute (Ctrl+Shift+M)"), Some(true));
        assert_eq!(muted_from_label("Mute (Ctrl+Shift+M)"), Some(false));
        assert_eq!(muted_from_label("Dempen opheffen"), Some(true));
        assert_eq!(muted_from_label("Dempen"), Some(false));
        assert_eq!(muted_from_label("Camera"), None);
        assert_eq!(muted_from_label("Mute all"), None);
        assert_eq!(muted_from_label("Dempen voor iedereen"), None);
    }
}
