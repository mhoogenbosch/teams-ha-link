//! UI Automation probe for the mute button in the Teams meeting window (read-only).
//!
//! We look at the visible top-level windows of the Teams process tree and search for the
//! meeting microphone button: first by its automation id, then by button names in English
//! and Dutch. The button *label* tells the current state: "Unmute"/"Dempen opheffen" means
//! the microphone is muted, "Mute"/"Dempen" means it is live. Nothing is clicked or changed.
//!
//! UI Automation calls go into another process and can hang when Teams is busy, so the probe
//! runs on its own worker thread ([`UiaProbe`]). The engine never waits for it; an answer
//! that takes longer than [`UIA_TIMEOUT`] counts as unknown.

use std::collections::HashSet;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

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
use teams_ha_link::core::probe::{ProbeSlot, ProbeStatus, UIA_KEEP_ON_TIMEOUT, UIA_TIMEOUT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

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
                    let name = String::from_utf16_lossy(&el.CurrentName().unwrap_or_default());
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
                let name = String::from_utf16_lossy(&el.CurrentName().unwrap_or_default());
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

type ProbeResult = Result<Option<bool>, PlatformError>;

/// Runs [`Uia::teams_muted`] on a dedicated worker thread.
pub struct UiaProbe {
    tx: SyncSender<HashSet<u32>>,
    slot: Arc<Mutex<ProbeSlot<ProbeResult>>>,
}

impl UiaProbe {
    /// Starts the worker thread. Fails only when the thread cannot be created.
    pub fn start() -> Result<Self, PlatformError> {
        let (tx, rx) = sync_channel::<HashSet<u32>>(1);
        let slot = Arc::new(Mutex::new(ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT)));
        let worker_slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("uia-probe".into())
            .spawn(move || {
                // SAFETY: initialises COM (multithreaded) for this worker thread only.
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let uia = Uia::new();
                while let Ok(pids) = rx.recv() {
                    let result = match &uia {
                        Ok(u) => u.teams_muted(&pids),
                        Err(e) => Err(e.clone()),
                    };
                    worker_slot
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .finish(result);
                }
            })
            .map_err(|e| PlatformError::Other(format!("UI Automation thread: {e}")))?;
        Ok(Self { tx, slot })
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, ProbeSlot<ProbeResult>> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the worker for a new answer, unless it is still busy with the previous one.
    pub fn request(&self, pids: &HashSet<u32>) {
        let mut slot = self.slot();
        if !slot.begin(Instant::now()) {
            return;
        }
        match self.tx.try_send(pids.clone()) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => slot.cancel(),
        }
    }

    /// Drops any answer, also one still being worked on: no call is active (#18).
    pub fn discard(&self) {
        self.slot().discard();
    }

    /// Never blocks: the latest answer, or the fact that the probe is pending or stuck.
    pub fn status(&self) -> ProbeStatus<ProbeResult> {
        self.slot().poll(Instant::now())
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
