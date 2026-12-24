//! Single instance: a named mutex plus two named events in a private namespace. A second
//! launch signals `Show` to bring the existing window to the front, and the running instance
//! answers on `ShowAck`.
//!
//! **Private namespace.** The objects live in a private namespace (`TeamsHaLink\…`) whose
//! boundary holds this user's SID and the medium integrity label, per session. Windows only
//! lets a process create that namespace when its token has this user's SID and at least
//! medium integrity, so a sandboxed process (Low) or another user cannot create it first, and
//! its security descriptor lets only this user open it. When it exists already the app
//! opens it; the objects in it are then still checked as before. When the namespace cannot
//! be created or opened, the app falls back to the session-wide names (`Local\…`) with the
//! checks below, and logs a warning.
//!
//! **Older versions.** Up to v0.2.x the objects were session-wide (`Local\TeamsHaLink.*`), and
//! objects in a private namespace are invisible to those versions. So every instance also
//! holds and answers the session-wide names, and a launch also asks there: an older version
//! that runs is found by a newer launch, and an older launch finds a newer instance.
//!
//! **Checks that remain** (for the session-wide names, and as a second line inside the
//! namespace): the mutex alone can be squatted (#16), so a second launch only gives way when
//! the running instance really answers on `ShowAck`; when nothing answers, the app logs a
//! warning and starts anyway. The answer is only believed when the `ShowAck` event has at
//! least the launch's own integrity level (capped at medium, see `core::instance`), and the
//! first instance does not use events that already existed with a lower label (#52). A
//! process of the same user at the same level can still fake the answer; that is inside the
//! trust boundary (it could just as well end or debug the app), see `SECURITY.md`.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use teams_ha_link::core::instance::{
    MEDIUM_RID, NAMESPACE_ALIAS, NAMESPACED, Names, SESSION_WIDE, answer_trusted, boundary_name,
    existing_event_usable, namespace_sddl, object_integrity_rid, show_missed, sid_integrity_rid,
    update_start_marker,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetTokenInformation, LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenIntegrityLevel, TokenUser,
};
use windows::Win32::Storage::FileSystem::READ_CONTROL;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    AddIntegrityLabelToBoundaryDescriptor, AddSIDToBoundaryDescriptor, ClosePrivateNamespace,
    CreateBoundaryDescriptorW, CreateEventW, CreateMutexW, CreatePrivateNamespaceW,
    DeleteBoundaryDescriptor, EVENT_MODIFY_STATE, GetCurrentProcess, GetCurrentProcessId, INFINITE,
    OpenEventW, OpenPrivateNamespaceW, OpenProcessToken, SYNCHRONIZATION_ACCESS_RIGHTS,
    SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{PCWSTR, PWSTR};

use super::util::wide;

/// How long a second launch waits for the running instance to answer. Also covers a first
/// instance that has created the mutex but not its events yet.
const OWNER_WAIT: Duration = Duration::from_secs(3);
/// Re-signal interval while waiting: two launches at once can coalesce into one signal of
/// the auto-reset event.
const RESIGNAL: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(50);

/// Kernel handles closed on drop.
struct Handles(Vec<HANDLE>);

impl Drop for Handles {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            // SAFETY: each handle was opened by this module and is closed once.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// The opened private namespace; closed (not destroyed) on drop, so another instance that
/// still uses it keeps working.
struct Namespace(HANDLE);

impl Drop for Namespace {
    fn drop(&mut self) {
        // SAFETY: a namespace handle from CreatePrivateNamespaceW/OpenPrivateNamespaceW,
        // closed once, without PRIVATE_NAMESPACE_FLAG_DESTROY.
        unsafe {
            let _ = ClosePrivateNamespace(self.0, 0);
        }
    }
}

/// Held for the life of the first instance.
pub struct Instance {
    namespace_handle: Option<Namespace>,
    _mutexes: Handles,
    _answerers: Vec<Answerer>,
    /// One message per launch that asked for the window: whether the update watch's own
    /// start marker existed while it asked ([`update_start_marker_exists`]).
    shows: Mutex<Option<Receiver<Option<bool>>>>,
    squatted: bool,
    events_squatted: bool,
    namespace_error: Option<&'static str>,
    /// This instance holds the session-wide mutex too.
    session_wide_held: bool,
    /// Windows refused to create the primary mutex: started without the check.
    lock_failed: bool,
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

/// The result of creating a named mutex.
enum Created {
    /// New, and owned by us.
    Ours(HANDLE),
    /// It existed already.
    Exists,
    /// Windows refused.
    Failed,
}

fn create_mutex(name: &str) -> Created {
    let m = wide(name);
    // SAFETY: creating a named kernel object with default security; the name is
    // NUL-terminated.
    let (mutex, already) = unsafe {
        let mutex = CreateMutexW(None, true, PCWSTR(m.as_ptr()));
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    match mutex {
        Ok(h) if already => {
            // SAFETY: closes our handle to the existing mutex.
            unsafe {
                let _ = CloseHandle(h);
            }
            Created::Exists
        }
        Ok(h) => Created::Ours(h),
        Err(_) => Created::Failed,
    }
}

pub fn acquire() -> Acquire {
    let (namespace, namespace_error) = match open_namespace() {
        Ok(ns) => (Some(ns), None),
        Err(e) => (None, Some(e)),
    };
    let primary = if namespace.is_some() {
        NAMESPACED
    } else {
        SESSION_WIDE
    };
    let own = own_integrity_rid();
    let (tx, rx) = channel();
    let mut mutexes = Handles(Vec::new());
    let mut answerers = Vec::new();
    let mut squatted = false;
    let mut session_wide_held = namespace.is_none();
    let mut lock_failed = false;
    match create_mutex(primary.mutex) {
        Created::Ours(h) => mutexes.0.push(h),
        Created::Exists => match ask_owner(&primary) {
            Owner::Answered => return Acquire::AlreadyRunning,
            Owner::Silent => squatted = true,
        },
        // Cannot tell: behave as the first instance rather than refusing to start.
        Created::Failed => lock_failed = true,
    }
    // Answer on the primary events before anything slow (the check of the session-wide
    // names below can wait up to `OWNER_WAIT`), so a launch right after this one finds us.
    let mut events_squatted = false;
    match event_pair(&primary, own) {
        Ok(pair) => answerers.extend(answer(pair, tx.clone())),
        Err(EventError::Squatted) => events_squatted = true,
        Err(EventError::Failed) => {}
    }
    // The session-wide names too: a running v0.2.x (or an instance that fell back) holds
    // them, and an older launch looks for them. Their events are only served while this
    // instance holds their mutex, never next to another instance that answers on them.
    if namespace.is_some() {
        match create_mutex(SESSION_WIDE.mutex) {
            Created::Ours(h) => {
                mutexes.0.push(h);
                session_wide_held = true;
                // Squatted or refused session-wide events only cost older versions the way
                // to this instance; they are simply not served.
                if let Ok(pair) = event_pair(&SESSION_WIDE, own) {
                    answerers.extend(answer(pair, tx.clone()));
                }
            }
            Created::Exists => {
                if matches!(ask_owner(&SESSION_WIDE), Owner::Answered) {
                    // Dropping the answerers stops them and closes the primary events.
                    return Acquire::AlreadyRunning;
                }
                // Held but silent: squatted session-wide names do not matter to this
                // instance, which is found through the namespace.
            }
            Created::Failed => {}
        }
    }
    let shows = (!answerers.is_empty()).then_some(rx);
    Acquire::First(Instance {
        namespace_handle: namespace,
        _mutexes: mutexes,
        _answerers: answerers,
        shows: Mutex::new(shows),
        squatted,
        events_squatted,
        namespace_error,
        session_wide_held,
        lock_failed,
    })
}

/// A SID made from its string form; freed on drop.
struct LocalSid(PSID);

impl LocalSid {
    fn parse(text: &str) -> Option<Self> {
        let t = wide(text);
        let mut sid = PSID::default();
        // SAFETY: a NUL-terminated string; the SID is allocated by the system and freed in
        // Drop.
        unsafe { ConvertStringSidToSidW(PCWSTR(t.as_ptr()), &raw mut sid) }.ok()?;
        Some(Self(sid))
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSidToSidW with LocalAlloc.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

/// Builds this session's boundary descriptor (the user's SID and the medium label) and
/// runs `f` with it and the namespace's SDDL; the descriptor is deleted afterwards.
fn with_boundary<T>(
    f: impl FnOnce(*const core::ffi::c_void, &str) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let mut session = 0u32;
    // SAFETY: our own process id and a writable u32.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &raw mut session) }
        .map_err(|_| "no session id")?;
    let user = own_user_sid().ok_or("no user SID")?;
    let sddl = namespace_sddl(&user).ok_or("unexpected user SID")?;
    let user_sid = LocalSid::parse(&user).ok_or("user SID not parsed")?;
    let medium = LocalSid::parse(&format!("S-1-16-{MEDIUM_RID}")).ok_or("label not parsed")?;

    let name = wide(&boundary_name(session));
    // SAFETY: a NUL-terminated name; the descriptor is deleted below.
    let mut boundary = unsafe { CreateBoundaryDescriptorW(PCWSTR(name.as_ptr()), 0) };
    if boundary.0.is_null() {
        return Err("no boundary descriptor");
    }
    let result = (|| {
        // SAFETY: a valid boundary descriptor and SIDs that outlive these calls (the
        // descriptor copies them).
        unsafe {
            AddSIDToBoundaryDescriptor(&raw mut boundary, user_sid.0)
                .map_err(|_| "user SID not added")?;
            AddIntegrityLabelToBoundaryDescriptor(&raw mut boundary, medium.0)
                .map_err(|_| "label not added")?;
        }
        f(boundary.0.cast_const(), &sddl)
    })();
    // SAFETY: the descriptor from CreateBoundaryDescriptorW, deleted once.
    unsafe { DeleteBoundaryDescriptor(boundary) };
    result
}

/// Opens the namespace that exists already; the error is Windows' (#95 review M-1).
fn open_existing(boundary: *const core::ffi::c_void) -> Result<Namespace, WIN32_ERROR> {
    let alias = wide(NAMESPACE_ALIAS);
    // SAFETY: a valid boundary and alias; the handle is owned by `Namespace`. GetLastError
    // is read right after the call.
    let (opened, error) = unsafe {
        let h = OpenPrivateNamespaceW(boundary, PCWSTR(alias.as_ptr()));
        (h, GetLastError())
    };
    if opened.0.is_null() {
        Err(error)
    } else {
        Ok(Namespace(opened))
    }
}

/// Creates the private namespace, or opens it when it exists already. The error is a short
/// reason for the log.
fn open_namespace() -> Result<Namespace, &'static str> {
    with_boundary(|boundary, sddl| {
        let text = wide(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a NUL-terminated SDDL string; the descriptor is freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &raw mut sd,
                None,
            )
        }
        .map_err(|_| "security descriptor not built")?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let alias = wide(NAMESPACE_ALIAS);
        // SAFETY: valid attributes, boundary and alias; the returned handle is owned by
        // `Namespace`. GetLastError is read right after the call.
        let (created, error) = unsafe {
            let h = CreatePrivateNamespaceW(
                Some(&raw const attributes),
                boundary,
                PCWSTR(alias.as_ptr()),
            );
            (h, GetLastError())
        };
        // SAFETY: allocated by the system with LocalAlloc; no longer needed.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        if !created.0.is_null() {
            return Ok(Namespace(created));
        }
        if error != ERROR_ALREADY_EXISTS {
            return Err("namespace not created");
        }
        // Made by another instance of this user (only a process within the boundary can
        // create it). Its objects are still checked like the session-wide ones. It may
        // exist but not open, for example while the instance that made it has just quit
        // and another process still holds it.
        open_existing(boundary).map_err(|_| "namespace exists but cannot be opened")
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
    // SAFETY: creating a named auto-reset event. For an existing event this asks for full
    // access, which includes READ_CONTROL for the label check.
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

/// The `Show` and `ShowAck` events of one set of names. The ack event is created first, so
/// whoever can open `Show` can also open `ShowAck`.
fn event_pair(names: &Names, own_rid: Option<u32>) -> Result<(HANDLE, HANDLE), EventError> {
    let ack = create_event(names.ack, own_rid)?;
    match create_event(names.show, own_rid) {
        Ok(show) => Ok((show, ack)),
        Err(e) => {
            // SAFETY: closes the ack event from above; it is not used.
            unsafe {
                let _ = CloseHandle(ack);
            }
            Err(e)
        }
    }
}

/// One kernel handle, closed on drop.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a handle owned by this value, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// SAFETY: kernel handles may be used and closed from any thread.
unsafe impl Send for Owned {}
// SAFETY: as above; the handle value is only read.
unsafe impl Sync for Owned {}

/// A thread that answers one `Show`/`ShowAck` pair; stopped on drop. The thread closes the
/// events when it ends; the stop event is shared and closed by whoever drops it last.
struct Answerer {
    stop: Arc<Owned>,
}

impl Drop for Answerer {
    fn drop(&mut self) {
        // SAFETY: the stop event is still open: this value holds a reference to it.
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
    }
}

/// Starts the thread that answers every `Show` of `pair` at once (before the window
/// exists), so a second launch never waits on a slow start-up. Before it answers, it looks
/// whether the update watch's start marker exists: the launch that asked normally still
/// waits for the answer then, so a watch start is recognised per request (#102 review N1).
/// In a rare timing case (a repeated signal near the asker's 500 ms re-signal, or an ack
/// left by a killed asker) a watch start can be read as a launch by the user once; the
/// window then opens once, which is harmless.
fn answer(pair: (HANDLE, HANDLE), tx: Sender<Option<bool>>) -> Option<Answerer> {
    let (show, ack) = (Owned(pair.0), Owned(pair.1));
    // SAFETY: an unnamed manual-reset event, owned by `Owned`.
    let stop = Arc::new(Owned(
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?,
    ));
    let thread_stop = stop.clone();
    std::thread::spawn(move || {
        // Move the owners themselves (not only their handle fields) into the thread.
        let (show, ack, thread_stop) = (show, ack, thread_stop);
        let handles = [show.0, thread_stop.0];
        loop {
            // SAFETY: waits on two handles that this thread keeps open.
            let r = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            if r == WAIT_OBJECT_0 {
                let update_start = update_start_marker_exists();
                // SAFETY: the ack event is open for the life of this thread.
                if unsafe { SetEvent(ack.0) }.is_err() {
                    tracing::warn!(
                        "could not answer a second launch; the single-instance answer stops"
                    );
                    break;
                }
                // Nobody listening yet is fine: the window opens on start anyway.
                let _ = tx.send(update_start);
            } else if r.0 == WAIT_OBJECT_0.0 + 1 {
                break;
            } else {
                tracing::warn!(
                    result = r.0,
                    "waiting for a second launch failed; the single-instance answer stops"
                );
                break;
            }
        }
    });
    Some(Answerer { stop })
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
fn ask_owner(names: &Names) -> Owner {
    let deadline = Instant::now() + OWNER_WAIT;
    // SAFETY: lets the running instance take the foreground; no handles involved.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let Some(show) = open_event(names.show, EVENT_MODIFY_STATE, deadline) else {
        return Owner::Silent;
    };
    // Only a real `ShowAck` answer counts; the v0.1.0 path without it is gone (#47). The
    // event is opened right after `Show`: the running instance creates `ShowAck` first.
    let access = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | READ_CONTROL.0);
    let owner = match open_event(names.ack, access, Instant::now()) {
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

/// A SID from this process's token, as a string: the user (`TokenUser`) or the integrity
/// label (`TokenIntegrityLevel`). Both answers start with a pointer to the SID, which lies
/// in the same buffer.
fn token_sid(class: TOKEN_INFORMATION_CLASS) -> Option<String> {
    let mut token = HANDLE::default();
    // SAFETY: opens our own process token for query; closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }.ok()?;
    // A u64 buffer keeps the pointer field aligned (the app only targets 64-bit Windows);
    // 128 bytes hold the pointer, the attributes and the largest SID (68 bytes).
    let mut buf = [0u64; 16];
    let mut len = 0u32;
    // SAFETY: a valid token handle and a writable buffer of the given size.
    let got = unsafe {
        GetTokenInformation(
            token,
            class,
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
    if !(start..start + size_of_val(&buf)).contains(&addr) {
        return None;
    }
    let sid = PSID(addr as *mut _);
    let mut text = PWSTR::null();
    // SAFETY: `sid` points into `buf`, which is still alive; the string is freed below.
    let s = unsafe { ConvertSidToStringSidW(sid, &raw mut text) }
        .ok()
        // SAFETY: a NUL-terminated string from the call above.
        .and_then(|()| unsafe { text.to_string().ok() });
    // SAFETY: allocated by the system with LocalAlloc; null is accepted.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
    }
    s
}

/// This process's integrity level RID, from its token.
fn own_integrity_rid() -> Option<u32> {
    token_sid(TokenIntegrityLevel).and_then(|s| sid_integrity_rid(&s))
}

/// This process's user SID, as a string.
fn own_user_sid() -> Option<String> {
    token_sid(TokenUser)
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

    /// Why the private namespace is not used, when it is not: the instance then uses the
    /// session-wide names, as up to v0.2.x.
    pub fn namespace_error(&self) -> Option<&'static str> {
        self.namespace_error
    }

    /// Keeps the instance (its namespace, mutexes and answering threads) for the rest of
    /// the process. Dropping it releases the single-instance check, after which a second
    /// launch no longer finds this one: the bug of the first namespace build, where the
    /// instance was dropped once the window had been created.
    pub fn keep_for_process(self) -> &'static Self {
        Box::leak(Box::new(self))
    }

    /// Which path decided that this process is the first instance, for the log.
    pub fn decided_by(&self) -> &'static str {
        match (
            self.namespace_handle.is_some(),
            self.squatted,
            self.session_wide_held,
        ) {
            _ if self.lock_failed => {
                "Windows refused to create the lock; started without the single-instance check"
            }
            (_, true, _) => "the lock is held by a process that does not answer; started anyway",
            (true, false, true) => {
                "private namespace, and the session-wide names for older versions"
            }
            (true, false, false) => {
                "private namespace (the session-wide names are held by another process that does not answer)"
            }
            (false, false, _) => "session-wide names (the private namespace is not available)",
        }
    }

    /// Spawns a thread that calls `on_show` whenever another launch signals us, unless this
    /// process is quitting ([`stop_showing`]). The launch is still answered, so it gives way;
    /// if the quit is called off ([`resume_showing`]), the window is shown then (#98, L3).
    pub fn listen(&self, on_show: impl Fn() + Send + 'static) {
        let Some(rx) = self.shows.lock().ok().and_then(|mut g| g.take()) else {
            return;
        };
        std::thread::spawn(move || {
            let mut log = ShowLog::default();
            loop {
                match rx.recv_timeout(SHOW_LOG_EVERY) {
                    Ok(update_start) => {
                        let quitting = QUITTING.load(Ordering::Relaxed);
                        if let Some(suppressed) = log.next(Instant::now(), quitting) {
                            tracing::info!(
                                suppressed,
                                quitting,
                                "single instance: another launch asked for the window"
                            );
                        }
                        if !quitting {
                            on_show();
                        } else if show_missed(true, update_start) {
                            // A real launch, not the update watch's own start of the new
                            // version, which asks too (#102 review B1).
                            SHOW_MISSED.store(true, Ordering::Relaxed);
                        }
                    }
                    // A quiet spell: the launches not logged so far reach the log (#98).
                    Err(RecvTimeoutError::Timeout) => {
                        if let Some(suppressed) = log.flush(Instant::now()) {
                            tracing::info!(
                                suppressed,
                                "single instance: more launches asked for the window"
                            );
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }
}

/// Set once this process is quitting (Quit, or an update that hands over to the new
/// version): a launch in that time is answered but the window is not shown, so it does not
/// pop up while the app goes away.
static QUITTING: AtomicBool = AtomicBool::new(false);
/// A launch asked for the window while [`QUITTING`] was set.
static SHOW_MISSED: AtomicBool = AtomicBool::new(false);

/// Called when this process starts to quit.
pub fn stop_showing() {
    QUITTING.store(true, Ordering::Relaxed);
}

/// Called when a quit for an update is called off because the update was undone (#98):
/// launches show the window again. Returns whether a launch asked for it in the meantime,
/// so the caller can show it now.
pub fn resume_showing() -> bool {
    QUITTING.store(false, Ordering::Relaxed);
    SHOW_MISSED.swap(false, Ordering::Relaxed)
}

/// Whether a copy of the app holds the single-instance lock, without asking it for its
/// window (#98): the update watch uses it to see whether the copy that a start of the new
/// version found is still there. `None` when it cannot tell. Only the existence of the
/// mutexes is checked: a launch only gives way to an instance that answered, so the
/// caller learns from the new version's exit code that one answered, and from this that one
/// still holds the lock.
pub fn lock_held() -> Option<bool> {
    let session_wide = mutex_exists(SESSION_WIDE.mutex);
    // The namespaced names resolve only while this process has the namespace open.
    let namespaced = open_namespace().ok().and_then(|ns| {
        let held = mutex_exists(NAMESPACED.mutex);
        drop(ns);
        held
    });
    match (namespaced, session_wide) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

/// Made by a start with `--confirm-start` (the update watch's start of the new version)
/// just before it asks the copy that installed the update for its window, and closed as
/// soon as that ask is over (#102 review B1, N1). That copy looks for it per request,
/// before it answers, and does not open its window for such a request once its quit is
/// called off; a launch by the user at another moment does not see it. `None` when the
/// marker cannot be made: the launch still goes on, the single-instance check matters more
/// than the window.
pub fn mark_update_start(old_pid: u32) -> Option<UpdateStartMark> {
    let n = wide(&update_start_marker(old_pid));
    // SAFETY: a manual-reset event with default security and a NUL-terminated name; closed
    // by `UpdateStartMark`.
    unsafe { CreateEventW(None, true, false, PCWSTR(n.as_ptr())) }
        .ok()
        .map(|h| UpdateStartMark(Owned(h)))
}

/// The marker of [`mark_update_start`]; dropping it closes it (the handle is only held).
pub struct UpdateStartMark(#[expect(dead_code, reason = "held, closed on drop")] Owned);

/// Whether the marker of [`mark_update_start`] for this process exists; `None` when it
/// cannot be told.
fn update_start_marker_exists() -> Option<bool> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    let n = wide(&update_start_marker(std::process::id()));
    // SAFETY: opens a named event with SYNCHRONIZE only; closed right away.
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(n.as_ptr())) } {
        Ok(h) => {
            // SAFETY: the handle opened above.
            unsafe {
                let _ = CloseHandle(h);
            }
            Some(true)
        }
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Some(false),
        Err(_) => None,
    }
}

/// Whether a named mutex exists; `None` for an error other than "not found".
fn mutex_exists(name: &str) -> Option<bool> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Threading::OpenMutexW;
    let n = wide(name);
    // SAFETY: opens a named mutex with SYNCHRONIZE only (no ownership is taken); the
    // handle is closed right away.
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(n.as_ptr())) } {
        Ok(h) => {
            // SAFETY: the handle opened above.
            unsafe {
                let _ = CloseHandle(h);
            }
            Some(true)
        }
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Some(false),
        Err(_) => None,
    }
}

/// At most one log line per [`SHOW_LOG_EVERY`] for launches that ask for the window; the
/// next line says how many were not logged. A change between quitting and not quitting is
/// always logged, and after a quiet spell the launches not logged yet are reported (#98).
#[derive(Default)]
struct ShowLog {
    last: Option<Instant>,
    suppressed: u32,
    quitting: Option<bool>,
}

const SHOW_LOG_EVERY: Duration = Duration::from_secs(10);

impl ShowLog {
    /// `Some(suppressed since the last line)` when this launch is logged.
    fn next(&mut self, now: Instant, quitting: bool) -> Option<u32> {
        match self.last {
            Some(t)
                if self.quitting == Some(quitting)
                    && now.saturating_duration_since(t) < SHOW_LOG_EVERY =>
            {
                self.suppressed = self.suppressed.saturating_add(1);
                None
            }
            _ => {
                self.last = Some(now);
                self.quitting = Some(quitting);
                Some(std::mem::take(&mut self.suppressed))
            }
        }
    }

    /// `Some(suppressed)` when launches were left out and [`SHOW_LOG_EVERY`] has passed
    /// since the last line; they count as logged from then on.
    fn flush(&mut self, now: Instant) -> Option<u32> {
        let due = self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) >= SHOW_LOG_EVERY);
        if !due || self.suppressed == 0 {
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::{
        DuplicateTokenEx, RevertToSelf, SID_AND_ATTRIBUTES, SecurityImpersonation,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
        TOKEN_MANDATORY_LABEL, TokenImpersonation,
    };
    use windows::Win32::System::Threading::SetThreadToken;

    /// The tests below use the same named objects, so they run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    /// Runs `f` on a new thread that impersonates this process's own token lowered to Low
    /// integrity, as a sandboxed process of the same user would run.
    fn as_low_integrity<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::spawn(move || {
            let mut process = HANDLE::default();
            // SAFETY: our own process token, closed below.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &raw mut process) }
                .expect("open the process token");
            let mut token = HANDLE::default();
            // SAFETY: duplicates the token opened above into an impersonation token.
            unsafe {
                DuplicateTokenEx(
                    process,
                    TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
                    None,
                    SecurityImpersonation,
                    TokenImpersonation,
                    &raw mut token,
                )
            }
            .expect("duplicate the token");
            let low = LocalSid::parse("S-1-16-4096").expect("the Low label SID");
            let label = TOKEN_MANDATORY_LABEL {
                Label: SID_AND_ATTRIBUTES {
                    Sid: low.0,
                    // SE_GROUP_INTEGRITY
                    Attributes: 0x20,
                },
            };
            // The Low SID (S-1-16-4096) is 12 bytes.
            let len = u32::try_from(size_of::<TOKEN_MANDATORY_LABEL>()).unwrap_or(0) + 12;
            // SAFETY: a valid token and label; the SID outlives the call.
            unsafe {
                SetTokenInformation(token, TokenIntegrityLevel, (&raw const label).cast(), len)
            }
            .expect("lower the token to Low");
            // SAFETY: this thread impersonates the Low token until RevertToSelf.
            unsafe { SetThreadToken(None, Some(token)) }.expect("impersonate");
            let result = f();
            // SAFETY: ends the impersonation and closes both tokens.
            unsafe {
                let _ = RevertToSelf();
                let _ = CloseHandle(token);
                let _ = CloseHandle(process);
            }
            result
        })
        .join()
        .expect("the Low thread")
    }

    /// A second launch finds the first through the private namespace, and an older version
    /// (which only knows the session-wide names) finds it too. Runs on the Windows CI.
    #[test]
    fn a_second_launch_finds_the_first() {
        let _serial = SERIAL.lock();
        // The app itself runs on this desktop: nothing to test here.
        let Acquire::First(first) = acquire() else {
            return;
        };
        assert_eq!(first.namespace_error(), None);
        assert!(!first.squatted());
        assert!(!first.events_squatted());
        assert!(matches!(acquire(), Acquire::AlreadyRunning));
        assert!(matches!(ask_owner(&NAMESPACED), Owner::Answered));
        assert!(matches!(ask_owner(&SESSION_WIDE), Owner::Answered));
        // The update watch's check sees the lock without asking for the window (#98).
        assert_eq!(lock_held(), Some(true));
        drop(first);
        assert_eq!(lock_held(), Some(false));
    }

    /// The update watch's start marker is seen while it exists and not after it is closed,
    /// and the first instance decides per request: its answer carries what it saw while
    /// that launch was still waiting, so closing the marker right after the ask does not
    /// change it, and a later launch is not taken for the watch's start (#102 review N1).
    #[test]
    fn the_update_start_marker_is_seen_per_request() {
        let _serial = SERIAL.lock();
        let pid = std::process::id();
        assert_eq!(update_start_marker_exists(), Some(false));
        let mark = mark_update_start(pid).expect("the marker");
        assert_eq!(update_start_marker_exists(), Some(true));
        drop(mark);
        assert_eq!(update_start_marker_exists(), Some(false));

        // The app itself runs on this desktop: nothing more to test here.
        let Acquire::First(first) = acquire() else {
            return;
        };
        let rx = first
            .shows
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .expect("the first instance answers");
        let wait = Duration::from_secs(5);
        // The watch's start: marked while it asks, closed as soon as it has its answer. The
        // first message must say it was seen, which only holds when the answering thread
        // looked before it answered.
        let mark = mark_update_start(pid);
        assert!(matches!(ask_owner(&SESSION_WIDE), Owner::Answered));
        drop(mark);
        assert_eq!(rx.recv_timeout(wait), Ok(Some(true)));
        // A repeated signal of the same ask may be handled after the marker was closed
        // (#102 review R2): drained without a check.
        std::thread::sleep(Duration::from_millis(600));
        while rx.try_recv().is_ok() {}
        // A launch by the user afterwards.
        assert!(matches!(ask_owner(&SESSION_WIDE), Owner::Answered));
        let seen = rx.recv_timeout(wait).expect("the user's launch");
        assert_eq!(seen, Some(false));
        // What the listener makes of them while the app is quitting.
        assert!(!show_missed(true, Some(true)), "the watch's start");
        assert!(show_missed(true, seen), "the user's launch");
        drop(first);
    }

    /// A second process finds the first through the private namespace. In one process the
    /// namespace cannot be opened twice, so the tests above find the first instance through
    /// the session-wide names; this one starts the test binary again as the first instance.
    #[test]
    fn a_second_process_finds_the_first() {
        if std::env::var_os("THL_SI_CHILD").is_some() {
            return;
        }
        let _serial = SERIAL.lock();
        // The app itself runs on this desktop: nothing to test here.
        let Acquire::First(probe) = acquire() else {
            return;
        };
        drop(probe);
        let mut child = KillOnDrop(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "win::single::tests::child_holds_the_instance",
                    "--ignored",
                    "--nocapture",
                ])
                .env("THL_SI_CHILD", "1")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
        // Wait until the child holds the instance. Its output is read on another thread, so
        // the deadline holds even while the child prints nothing.
        let out = child.0.stdout.take().unwrap();
        let (ready_tx, ready_rx) = channel();
        std::thread::spawn(move || {
            let ready = std::io::BufRead::lines(std::io::BufReader::new(out))
                .map_while(Result::ok)
                .any(|l| l.contains("THL-SI-READY"));
            let _ = ready_tx.send(ready);
        });
        match ready_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(true) => {}
            Ok(false) => panic!("the child ended before it held the instance"),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("the child did not get ready within 30 s")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                panic!("the reader of the child's output ended")
            }
        }
        // Through the namespace: it opens in this process, and the child answers.
        let ns = open_namespace();
        assert!(
            ns.is_ok(),
            "the child's namespace does not open: {:?}",
            ns.err()
        );
        // The namespaced names resolve only while this process has the namespace open.
        let answered = matches!(ask_owner(&NAMESPACED), Owner::Answered);
        drop(ns);
        assert!(answered, "the child does not answer through the namespace");
        assert!(matches!(acquire(), Acquire::AlreadyRunning));
        drop(child);
    }

    /// Launches that ask for the window are logged at most once per 10 s, and the next
    /// line counts the ones in between.
    #[test]
    fn show_requests_are_logged_at_most_once_per_ten_seconds() {
        let t0 = Instant::now();
        let mut log = ShowLog::default();
        assert_eq!(log.next(t0, false), Some(0));
        assert_eq!(log.next(t0 + Duration::from_secs(1), false), None);
        assert_eq!(log.next(t0 + Duration::from_secs(9), false), None);
        assert_eq!(log.next(t0 + Duration::from_secs(10), false), Some(2));
        assert_eq!(log.next(t0 + Duration::from_secs(25), false), Some(0));
    }

    /// The last launches of a burst reach the log after a quiet spell, and a change to or
    /// from quitting is never left out (#98).
    #[test]
    fn suppressed_launches_and_quitting_reach_the_log() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut log = ShowLog::default();
        assert_eq!(log.flush(t0), None, "nothing logged yet");
        assert_eq!(log.next(t0, false), Some(0));
        assert_eq!(log.next(t0 + s(1), false), None);
        assert_eq!(log.next(t0 + s(2), false), None);
        assert_eq!(log.flush(t0 + s(9)), None, "not quiet long enough yet");
        assert_eq!(log.flush(t0 + s(12)), Some(2));
        assert_eq!(log.flush(t0 + s(30)), None, "already reported");
        // Quitting starts within 10 s of the last line: logged at once, with the count.
        assert_eq!(log.next(t0 + s(31), false), Some(0));
        assert_eq!(log.next(t0 + s(32), false), None);
        assert_eq!(log.next(t0 + s(33), true), Some(1));
        assert_eq!(log.next(t0 + s(34), true), None);
        // And the quit is called off: logged at once again.
        assert_eq!(log.next(t0 + s(35), false), Some(1));
    }

    /// Stops the child of `a_second_process_finds_the_first` however that test ends, so a
    /// failed assert leaves no process behind.
    struct KillOnDrop(std::process::Child);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The first instance for `a_second_process_finds_the_first`, in its own process: keeps
    /// the instance as the app does and waits to be stopped.
    #[test]
    #[ignore = "started by a_second_process_finds_the_first"]
    fn child_holds_the_instance() {
        if std::env::var_os("THL_SI_CHILD").is_none() {
            return;
        }
        let Acquire::First(first) = acquire() else {
            panic!("the child is not the first instance");
        };
        let first = first.keep_for_process();
        assert_eq!(first.namespace_error(), None);
        println!("THL-SI-READY");
        std::thread::sleep(Duration::from_secs(60));
    }

    /// A process of the same user at Low integrity (#95 review L1, M-1): while the app's
    /// namespace exists, opening it is refused with ERROR_ACCESS_DENIED (the namespace's
    /// medium label), and the full create-or-open fails too; after the app is gone it cannot
    /// create it either.
    #[test]
    fn a_low_integrity_process_cannot_open_or_create_the_namespace() {
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
        let _serial = SERIAL.lock();
        let Acquire::First(first) = acquire() else {
            return;
        };
        assert_eq!(first.namespace_error(), None);
        let opened = as_low_integrity(|| with_boundary(|b, _| Ok(open_existing(b).err())));
        assert_eq!(opened, Ok(Some(ERROR_ACCESS_DENIED)));
        assert!(as_low_integrity(|| open_namespace().is_err()));
        // At the normal level the running instance is still found. (This process cannot
        // open the namespace a second time while it holds it, so that is not checked here.)
        assert!(matches!(acquire(), Acquire::AlreadyRunning));
        drop(first);
        assert!(as_low_integrity(|| open_namespace().is_err()));
        // The normal level still can, once the Low attempts are over.
        assert!(open_namespace().is_ok());
    }

    /// The descriptor the namespace is created with carries the medium label with
    /// no-write-up, no-read-up and no-execute-up (#95 review M-1): built from our SDDL and
    /// read back by Windows (a private namespace handle has no security that can be
    /// queried).
    #[test]
    fn the_namespace_descriptor_has_the_medium_label_with_nw_nr_nx() {
        let user = own_user_sid().expect("own SID");
        let sddl = namespace_sddl(&user).expect("SDDL");
        let text = wide(&sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a NUL-terminated SDDL string; freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &raw mut sd,
                None,
            )
        }
        .expect("descriptor");
        let mut out = PWSTR::null();
        // SAFETY: the valid descriptor from above; the string is freed below.
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                LABEL_SECURITY_INFORMATION,
                &raw mut out,
                None,
            )
        };
        // SAFETY: `out`, when set, is a NUL-terminated string from the call above.
        let label = converted
            .ok()
            .and_then(|()| unsafe { out.to_string().ok() });
        // SAFETY: both were allocated by the system with LocalAlloc; null is accepted.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.0.cast())));
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        assert_eq!(label.as_deref(), Some("S:(ML;;NWNRNX;;;ME)"));
    }
}
