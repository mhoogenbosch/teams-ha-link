//! Single instance: a named mutex in the session namespace, plus two named events. A second
//! launch signals `Show` to bring the existing window to the front, and the running instance
//! answers on `ShowAck`.
//!
//! The mutex alone can be squatted: any process in the same session can create it first
//! (#16). So a second launch only gives way when the running instance really answers on
//! `ShowAck`; when nothing answers, the app logs a warning and starts anyway. Since v0.1.2
//! there is no exception for older versions without `ShowAck` any more (#47).
//!
//! The answer is only believed when the `ShowAck` event has at least the launch's own
//! integrity level (capped at medium, see `core::instance`). A process at a lower level, for
//! example a sandboxed one at Low, labels the events it creates with its own level and can
//! no longer make the app give way. It also cannot signal our own events: Windows does not
//! let a lower level write to them. A process of the same user at the same level can still
//! fake the answer; that is inside the trust boundary (it could just as well end or debug
//! the app), see `SECURITY.md`.
//!
//! The first instance applies the same rule to its own events (#52): a lower-level process
//! could create `Show`/`ShowAck` before the app starts, and the first instance would then
//! answer on (or be drained through) events that process controls. An event that already
//! existed with a lower label is not used; the instance runs without the single-instance
//! guarantee and says so in the log, as with a squatted mutex (#16).

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use teams_ha_link::core::instance::{
    answer_trusted, existing_event_usable, object_integrity_rid, sid_integrity_rid,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetTokenInformation, LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::READ_CONTROL;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW,
    OpenProcessToken, SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{PCWSTR, PWSTR};

use super::util::wide;

const MUTEX_NAME: &str = "Local\\TeamsHaLink.Instance";
const EVENT_NAME: &str = "Local\\TeamsHaLink.Show";
const ACK_NAME: &str = "Local\\TeamsHaLink.ShowAck";

/// How long a second launch waits for the running instance to answer. Also covers a first
/// instance that has created the mutex but not its events yet.
const OWNER_WAIT: Duration = Duration::from_secs(3);
/// Re-signal interval while waiting: two launches at once can coalesce into one signal of
/// the auto-reset event.
const RESIGNAL: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(50);

/// Held for the life of the first instance.
pub struct Instance {
    _mutex: HANDLE,
    shows: Mutex<Option<Receiver<()>>>,
    squatted: bool,
    events_squatted: bool,
}

// SAFETY: kernel handles may be used from any thread; the receiver sits behind a mutex.
unsafe impl Send for Instance {}
// SAFETY: as above.
unsafe impl Sync for Instance {}

pub enum Acquire {
    First(Instance),
    AlreadyRunning,
}

/// What a second launch found.
enum Owner {
    /// The running instance answered on a `ShowAck` event at a trusted integrity level.
    Answered,
    /// The mutex exists but nothing (trusted) answers: squatted, or the owner hangs.
    Silent,
}

pub fn acquire() -> Acquire {
    let m = wide(MUTEX_NAME);
    // SAFETY: creating a named kernel object with default security in the session namespace.
    let (mutex, already) = unsafe {
        let mutex = CreateMutexW(None, true, PCWSTR(m.as_ptr()));
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    let mut squatted = false;
    let mutex = match mutex {
        Ok(h) if already => {
            // SAFETY: closes our handle to the existing mutex.
            unsafe {
                let _ = CloseHandle(h);
            }
            match ask_owner() {
                Owner::Answered => return Acquire::AlreadyRunning,
                Owner::Silent => {
                    squatted = true;
                    HANDLE::default()
                }
            }
        }
        Ok(h) => h,
        // Cannot tell: behave as the first instance rather than refusing to start.
        Err(_) => HANDLE::default(),
    };
    let (shows, events_squatted) = match answer_shows() {
        Ok(rx) => (Some(rx), false),
        Err(EventError::Squatted) => (None, true),
        Err(EventError::Failed) => (None, false),
    };
    Acquire::First(Instance {
        _mutex: mutex,
        shows: Mutex::new(shows),
        squatted,
        events_squatted,
    })
}

/// Why the first instance has no `Show`/`ShowAck` events.
enum EventError {
    /// Windows refused to create or open one.
    Failed,
    /// One already existed with a lower integrity label (#52).
    Squatted,
}

/// Creates a named auto-reset event, or opens the existing one when its label may be
/// trusted (#52).
fn create_event(name: &str, own_rid: Option<u32>) -> Result<HANDLE, EventError> {
    let n = wide(name);
    // SAFETY: creating a named auto-reset event in the session namespace. For an existing
    // event this asks for full access, which includes READ_CONTROL for the label check.
    let (event, existed) = unsafe {
        let event = CreateEventW(None, false, false, PCWSTR(n.as_ptr()));
        (event, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    let event = event.map_err(|_| EventError::Failed)?;
    if existing_event_usable(!existed, label_sddl(event).as_deref(), own_rid) {
        return Ok(event);
    }
    // SAFETY: closes the handle opened above; the event is not used.
    unsafe {
        let _ = CloseHandle(event);
    }
    Err(EventError::Squatted)
}

/// Creates the events and starts the thread that answers every `Show` at once (before the
/// window exists), so a second launch never waits on a slow start-up.
fn answer_shows() -> Result<Receiver<()>, EventError> {
    let own = own_integrity_rid();
    // The ack event is created first, so whoever can open `Show` can also open `ShowAck`.
    let ack = create_event(ACK_NAME, own)?;
    let show = match create_event(EVENT_NAME, own) {
        Ok(show) => show,
        Err(e) => {
            // SAFETY: closes the ack event from above; it is not used.
            unsafe {
                let _ = CloseHandle(ack);
            }
            return Err(e);
        }
    };
    let (ack, show) = (ack.0 as usize, show.0 as usize);
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let (ack, show) = (HANDLE(ack as *mut _), HANDLE(show as *mut _));
        loop {
            // SAFETY: waits on and signals event handles that stay open for the life of the
            // process (never closed).
            unsafe {
                if WaitForSingleObject(show, INFINITE) != WAIT_OBJECT_0 {
                    break;
                }
                let _ = SetEvent(ack);
            }
            // Nobody listening yet is fine: the window opens on start anyway.
            let _ = tx.send(());
        }
    });
    Ok(rx)
}

/// Opens a named event, retrying until `deadline`.
fn open_event(
    name: &str,
    access: SYNCHRONIZATION_ACCESS_RIGHTS,
    deadline: Instant,
) -> Option<HANDLE> {
    let n = wide(name);
    loop {
        // SAFETY: opens a named event; the caller closes the handle.
        if let Ok(h) = unsafe { OpenEventW(access, false, PCWSTR(n.as_ptr())) } {
            return Some(h);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

/// Asks the running instance to show its window and waits for its answer.
fn ask_owner() -> Owner {
    let deadline = Instant::now() + OWNER_WAIT;
    // SAFETY: lets the running instance take the foreground; no handles involved.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let Some(show) = open_event(EVENT_NAME, EVENT_MODIFY_STATE, deadline) else {
        return Owner::Silent;
    };
    // Only a real `ShowAck` answer counts; the v0.1.0 path without it is gone (#47). The
    // event is opened right after `Show`: the running instance creates `ShowAck` first.
    let access = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | READ_CONTROL.0);
    let owner = match open_event(ACK_NAME, access, Instant::now()) {
        None => Owner::Silent,
        Some(ack) => {
            let trusted = event_trusted(ack);
            if !trusted {
                tracing::warn!(
                    "the single-instance answer event has a lower integrity level; ignored"
                );
            }
            let mut answered = false;
            while trusted && !answered {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let wait = u32::try_from(left.min(RESIGNAL).as_millis()).unwrap_or(500);
                // SAFETY: signals and waits on the opened events.
                answered = unsafe {
                    let _ = SetEvent(show);
                    WaitForSingleObject(ack, wait) == WAIT_OBJECT_0
                };
            }
            // SAFETY: closes the handle opened above.
            unsafe {
                let _ = CloseHandle(ack);
            }
            if answered {
                Owner::Answered
            } else {
                Owner::Silent
            }
        }
    };
    // SAFETY: closes the handle opened above.
    unsafe {
        let _ = CloseHandle(show);
    }
    owner
}

/// Whether the answer event may be believed: its integrity label is at least this process's
/// own level (capped at medium). A label that cannot be read is not trusted.
fn event_trusted(event: HANDLE) -> bool {
    label_sddl(event)
        .is_some_and(|sddl| answer_trusted(object_integrity_rid(&sddl), own_integrity_rid()))
}

/// The label part of a kernel object's security descriptor, as SDDL.
fn label_sddl(handle: HANDLE) -> Option<String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle` is an open event with READ_CONTROL access; the descriptor is
    // allocated by the system and freed with LocalFree below.
    let err = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            Some(&raw mut sd),
        )
    };
    if err != ERROR_SUCCESS || sd.0.is_null() {
        return None;
    }
    let mut text = PWSTR::null();
    // SAFETY: `sd` is the valid descriptor from above; the string is allocated by the
    // system and freed with LocalFree.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            LABEL_SECURITY_INFORMATION,
            &raw mut text,
            None,
        )
    };
    // SAFETY: `text`, when set, is a NUL-terminated string from the call above.
    let sddl = converted
        .ok()
        .and_then(|()| unsafe { text.to_string().ok() });
    // SAFETY: both were allocated by the system with LocalAlloc; null is accepted.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    sddl
}

/// This process's integrity level RID, from its token.
fn own_integrity_rid() -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: opens our own process token for query; closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }.ok()?;
    // TOKEN_MANDATORY_LABEL: a SID pointer, its attributes, then the SID itself. A u64
    // buffer keeps the pointer field aligned (the app only targets 64-bit Windows).
    let mut buf = [0u64; 8];
    let mut len = 0u32;
    // SAFETY: a valid token handle and a writable buffer of the given size.
    let got = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            u32::try_from(size_of_val(&buf)).unwrap_or(0),
            &raw mut len,
        )
    };
    // SAFETY: closes the token opened above.
    unsafe {
        let _ = CloseHandle(token);
    }
    got.ok()?;
    // The first field is the pointer to the SID, which lies inside `buf`. Read it by value
    // rather than casting the buffer.
    let addr = usize::try_from(buf[0]).ok()?;
    let start = buf.as_ptr() as usize;
    debug_assert!(
        (start..start + size_of_val(&buf)).contains(&addr),
        "the label SID lies inside the token buffer"
    );
    let sid = PSID(addr as *mut _);
    let mut text = PWSTR::null();
    // SAFETY: `sid` points into `buf`, which is still alive; the string is freed below.
    let rid = unsafe { ConvertSidToStringSidW(sid, &raw mut text) }
        .ok()
        // SAFETY: a NUL-terminated string from the call above.
        .and_then(|()| unsafe { text.to_string().ok() })
        .and_then(|s| sid_integrity_rid(&s));
    // SAFETY: allocated by the system with LocalAlloc; null is accepted.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
    }
    rid
}

impl Instance {
    /// True when another process held the instance mutex but did not answer (#16); this
    /// instance then runs without the single-instance guarantee.
    pub fn squatted(&self) -> bool {
        self.squatted
    }

    /// True when the `Show`/`ShowAck` events already existed with a lower integrity label
    /// (#52): this instance does not use them, so a second launch cannot reach it.
    pub fn events_squatted(&self) -> bool {
        self.events_squatted
    }

    /// Spawns a thread that calls `on_show` whenever another launch signals us.
    pub fn listen(&self, on_show: impl Fn() + Send + 'static) {
        let Some(rx) = self.shows.lock().ok().and_then(|mut g| g.take()) else {
            return;
        };
        std::thread::spawn(move || {
            for () in rx {
                on_show();
            }
        });
    }
}
