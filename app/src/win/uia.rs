//! UI Automation probe for the mute button in the Teams meeting window (read-only).
//!
//! We look at the visible top-level windows of the Teams process tree and search for the
//! meeting microphone button: first by its automation id, then by button names in English
//! and Dutch. The button *label* tells the current state: "Unmute"/"Dempen opheffen" means
//! the microphone is muted, "Mute"/"Dempen" means it is live. Nothing is clicked or changed.
//!
//! With the screen-sharing detection on (#3), the same look also searches the buttons for
//! Teams' "Stop sharing" button (presenter toolbar), see
//! [`teams_ha_link::core::screenshare`]. Only button labels are read, never the screen.
//!
//! UI Automation calls go into another process and can hang when Teams is busy, so the probe
//! runs on its own worker thread ([`UiaProbe`]). The engine never waits for it; an answer
//! that takes longer than [`UIA_TIMEOUT`] counts as unknown.
//!
//! The labels come with the search itself (a cache request for the name), so a window costs
//! one call into Teams instead of one per button (#3 review K4). Every look is timed: at
//! debug level always, as a warning (at most once a minute) when it takes over a second,
//! and as an info summary (count, average, slowest) at most once a minute, because the log
//! file only keeps info and up.

use std::collections::HashSet;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_None, CUIAutomation, IUIAutomation, IUIAutomationCacheRequest,
    IUIAutomationCondition, IUIAutomationElement, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, BSTR};

use teams_ha_link::core::engine::PlatformError;
use teams_ha_link::core::probe::{ProbeSlot, ProbeStatus, UIA_KEEP_ON_TIMEOUT, UIA_TIMEOUT};
use teams_ha_link::core::ratelimit::LogThrottle;
use teams_ha_link::core::screenshare;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use super::util::map_err;

/// Automation ids the Teams web UI uses for the meeting microphone button.
const MIC_IDS: [&str; 2] = ["microphone-button", "mic-button"];

/// A look that takes longer than this is logged as a warning (#3 review K4).
const SLOW_LOOK: Duration = Duration::from_secs(1);

pub struct Uia {
    automation: IUIAutomation,
    /// Fetches the name together with each element found, and no live element
    /// references: the labels are all the probe reads (#3 review K4).
    names: IUIAutomationCacheRequest,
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
        // SAFETY: COM calls on a valid interface.
        let names = unsafe {
            automation.CreateCacheRequest().and_then(|c| {
                c.AddProperty(UIA_NamePropertyId)?;
                c.SetAutomationElementMode(AutomationElementMode_None)?;
                Ok(c)
            })
        }
        .map_err(|e| map_err(&e))?;
        Ok(Self { automation, names })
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

    /// The mute state from the microphone button found by its automation id.
    fn muted_by_id(&self, root: &IUIAutomationElement) -> windows::core::Result<Option<bool>> {
        // SAFETY: COM calls on valid interfaces; returned BSTRs are owned.
        unsafe {
            for id in MIC_IDS {
                let cond = self.automation.CreatePropertyCondition(
                    UIA_AutomationIdPropertyId,
                    &VARIANT::from(BSTR::from(id)),
                )?;
                if let Ok(el) = root.FindFirstBuildCache(TreeScope_Descendants, &cond, &self.names)
                {
                    let name = String::from_utf16_lossy(&el.CachedName().unwrap_or_default());
                    if let Some(m) = muted_from_label(&name) {
                        return Ok(Some(m));
                    }
                }
            }
            Ok(None)
        }
    }

    /// Goes over the buttons of one window (at most 400): the mute state when `muted` is
    /// still unknown, and whether the stop-sharing button is there when `share` (#3).
    fn scan_buttons(
        &self,
        root: &IUIAutomationElement,
        muted: &mut Option<bool>,
        share: bool,
    ) -> windows::core::Result<bool> {
        let mut stop_seen = false;
        // SAFETY: COM calls on valid interfaces; returned BSTRs are owned.
        unsafe {
            // One call into Teams for all buttons with their names.
            let buttons = root.FindAllBuildCache(
                TreeScope_Descendants,
                &self.button_condition()?,
                &self.names,
            )?;
            let n = buttons.Length()?.min(400);
            for i in 0..n {
                let Ok(el) = buttons.GetElement(i) else {
                    continue;
                };
                let name = String::from_utf16_lossy(&el.CachedName().unwrap_or_default());
                if name.len() > 80 {
                    continue;
                }
                if muted.is_none() {
                    *muted = muted_from_label(&name);
                }
                if share && screenshare::is_stop_sharing_label(&name) {
                    stop_seen = true;
                }
                if muted.is_some() && (stop_seen || !share) {
                    break;
                }
            }
        }
        Ok(stop_seen)
    }

    /// What the Teams windows show: the mute state, and with `share` whether you share
    /// your screen (#3, [`screenshare::ui_sharing`]).
    pub fn look(&self, pids: &HashSet<u32>, share: bool) -> Result<UiaReading, PlatformError> {
        let mut muted = None;
        let mut stop_seen = false;
        for hwnd in teams_windows(pids) {
            // SAFETY: the handle comes from EnumWindows; UIA validates it.
            let Ok(root) = (unsafe { self.automation.ElementFromHandle(hwnd) }) else {
                continue;
            };
            if muted.is_none() {
                muted = self.muted_by_id(&root).map_err(|e| map_err(&e))?;
            }
            // Without the sharing look, the buttons are only gone over to find the mute
            // label, as before.
            if share || muted.is_none() {
                stop_seen |= self
                    .scan_buttons(&root, &mut muted, share && !stop_seen)
                    .map_err(|e| map_err(&e))?;
            }
            if muted.is_some() && (!share || stop_seen) {
                break;
            }
        }
        Ok(UiaReading {
            muted,
            sharing: if share {
                screenshare::ui_sharing(stop_seen, muted.is_some())
            } else {
                None
            },
        })
    }
}

/// One look at the Teams windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiaReading {
    /// `Some(true)` = muted; `None` = no microphone button understood.
    pub muted: Option<bool>,
    /// Screen sharing as [`screenshare::ui_sharing`] says; `None` without the sharing look.
    pub sharing: Option<bool>,
}

type ProbeResult = Result<UiaReading, PlatformError>;

/// The look durations of the last minute, for one info line a minute (#3 review K4).
struct LookTiming {
    since: Instant,
    looks: u64,
    total_ms: u64,
    max_ms: u64,
}

impl LookTiming {
    const EVERY: Duration = Duration::from_secs(60);

    fn new(now: Instant) -> Self {
        Self {
            since: now,
            looks: 0,
            total_ms: 0,
            max_ms: 0,
        }
    }

    /// Adds one look; once a minute has passed, returns (looks, average, slowest) and
    /// starts over.
    fn add(&mut self, ms: u64, now: Instant) -> Option<(u64, u64, u64)> {
        self.looks += 1;
        self.total_ms = self.total_ms.saturating_add(ms);
        self.max_ms = self.max_ms.max(ms);
        if now.saturating_duration_since(self.since) < Self::EVERY {
            return None;
        }
        let out = (self.looks, self.total_ms / self.looks, self.max_ms);
        *self = Self::new(now);
        Some(out)
    }
}

/// What the worker is asked to look at.
struct Request {
    pids: HashSet<u32>,
    share: bool,
}

/// Runs [`Uia::look`] on a dedicated worker thread.
pub struct UiaProbe {
    tx: SyncSender<Request>,
    slot: Arc<Mutex<ProbeSlot<ProbeResult>>>,
}

impl UiaProbe {
    /// Starts the worker thread. Fails only when the thread cannot be created.
    pub fn start() -> Result<Self, PlatformError> {
        let (tx, rx) = sync_channel::<Request>(1);
        let slot = Arc::new(Mutex::new(ProbeSlot::new(UIA_TIMEOUT, UIA_KEEP_ON_TIMEOUT)));
        let worker_slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("uia-probe".into())
            .spawn(move || {
                // SAFETY: initialises COM (multithreaded) for this worker thread only.
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let uia = Uia::new();
                let mut slow = LogThrottle::new(Duration::from_secs(60));
                let mut timing = LookTiming::new(Instant::now());
                while let Ok(req) = rx.recv() {
                    let started = Instant::now();
                    let result = match &uia {
                        Ok(u) => u.look(&req.pids, req.share),
                        Err(e) => Err(e.clone()),
                    };
                    // #3 review K4: how long a look takes, for the hand test.
                    let took = started.elapsed();
                    let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
                    tracing::debug!(ms, share = req.share, "UI Automation look");
                    if took > SLOW_LOOK && slow.note(Instant::now()) {
                        tracing::warn!(ms, share = req.share, "UI Automation look was slow");
                    }
                    if let Some((looks, avg_ms, max_ms)) = timing.add(ms, Instant::now()) {
                        tracing::info!(looks, avg_ms, max_ms, "UI Automation looks (last minute)");
                    }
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
    /// `share`: also look for the stop-sharing button (#3).
    pub fn request(&self, pids: &HashSet<u32>, share: bool) {
        let mut slot = self.slot();
        if !slot.begin(Instant::now()) {
            return;
        }
        let req = Request {
            pids: pids.clone(),
            share,
        };
        match self.tx.try_send(req) {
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
    fn look_timing_sums_up_once_a_minute() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut t = super::LookTiming::new(t0);
        assert_eq!(t.add(100, t0), None);
        assert_eq!(t.add(300, t0 + Duration::from_secs(30)), None);
        assert_eq!(
            t.add(200, t0 + Duration::from_secs(60)),
            Some((3, 200, 300))
        );
        assert_eq!(t.add(50, t0 + Duration::from_secs(61)), None);
    }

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
