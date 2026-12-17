//! Single instance: a named mutex in the session namespace, plus two named events. A second
//! launch signals `Show` to bring the existing window to the front, and the running instance
//! answers on `ShowAck`.
//!
//! The mutex alone can be squatted: any process in the same session can create it first
//! (#16). So a second launch only gives way when the running instance really answers. When
//! nothing answers, the app logs a warning and starts anyway. One gap stays for
//! compatibility with v0.1.0, which has no `ShowAck`: a show event without an answer event
//! still counts as a running instance (to be removed, #47). A process of the same user
//! can still fake the answer too; that is inside the trust boundary (it could just as well
//! end or debug the app), see `SECURITY.md`.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW,
    SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::PCWSTR;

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
    /// The running instance answered (or is an older version without `ShowAck`).
    Answered,
    /// The mutex exists but nothing answers: squatted, or the owner hangs.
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
    Acquire::First(Instance {
        _mutex: mutex,
        shows: Mutex::new(answer_shows()),
        squatted,
    })
}

/// Creates the events and starts the thread that answers every `Show` at once (before the
/// window exists), so a second launch never waits on a slow start-up.
fn answer_shows() -> Option<Receiver<()>> {
    let a = wide(ACK_NAME);
    let e = wide(EVENT_NAME);
    // SAFETY: creating named auto-reset events in the session namespace. The ack event is
    // created first, so whoever can open `Show` can also open `ShowAck`.
    let (ack, show) = unsafe {
        let ack = CreateEventW(None, false, false, PCWSTR(a.as_ptr())).ok()?;
        let show = CreateEventW(None, false, false, PCWSTR(e.as_ptr())).ok()?;
        (ack.0 as usize, show.0 as usize)
    };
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
    Some(rx)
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
    let owner = match open_event(ACK_NAME, SYNCHRONIZATION_SYNCHRONIZE, Instant::now()) {
        // An older version without `ShowAck` owns the mutex and the show event.
        // TODO(#47): drop this v0.1.0 path in v0.1.2. Until then a process that creates the
        // mutex and the show event, but not `ShowAck`, can still make a launch give way.
        None => {
            // SAFETY: signals the opened event.
            unsafe {
                let _ = SetEvent(show);
            }
            Owner::Answered
        }
        Some(ack) => {
            let mut answered = false;
            while !answered {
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

impl Instance {
    /// True when another process held the instance mutex but did not answer (#16); this
    /// instance then runs without the single-instance guarantee.
    pub fn squatted(&self) -> bool {
        self.squatted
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
