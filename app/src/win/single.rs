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

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use teams_ha_link::core::instance::{
    MEDIUM_RID, NAMESPACE_ALIAS, NAMESPACED, Names, SESSION_WIDE, answer_trusted, boundary_name,
    existing_event_usable, namespace_sddl, object_integrity_rid, sid_integrity_rid,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0,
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
    _namespace: Option<Namespace>,
    _mutexes: Handles,
    shows: Mutex<Option<Receiver<()>>>,
    squatted: bool,
    events_squatted: bool,
    namespace_error: Option<&'static str>,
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
    let mut mutexes = Handles(Vec::new());
    let mut squatted = false;
    match create_mutex(primary.mutex) {
        Created::Ours(h) => mutexes.0.push(h),
        Created::Exists => match ask_owner(&primary) {
            Owner::Answered => return Acquire::AlreadyRunning,
            Owner::Silent => squatted = true,
        },
        // Cannot tell: behave as the first instance rather than refusing to start.
        Created::Failed => {}
    }
    // The session-wide names too: a running v0.2.x (or an instance that fell back) holds
    // them, and an older launch looks for them.
    if namespace.is_some() {
        match create_mutex(SESSION_WIDE.mutex) {
            Created::Ours(h) => mutexes.0.push(h),
            Created::Exists => {
                if matches!(ask_owner(&SESSION_WIDE), Owner::Answered) {
                    return Acquire::AlreadyRunning;
                }
                // Held but silent: squatted session-wide names do not matter to this
                // instance, which is found through the namespace.
            }
            Created::Failed => {}
        }
    }
    let legacy = namespace.is_some().then_some(SESSION_WIDE);
    let (shows, events_squatted) = answer_shows(&primary, legacy.as_ref());
    Acquire::First(Instance {
        _namespace: namespace,
        _mutexes: mutexes,
        shows: Mutex::new(shows),
        squatted,
        events_squatted,
        namespace_error,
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

/// Creates the private namespace, or opens it when it exists already. The error is a short
/// reason for the log.
fn open_namespace() -> Result<Namespace, &'static str> {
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
        let text = wide(&sddl);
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
                boundary.0.cast_const(),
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
        // create it). Its objects are still checked like the session-wide ones.
        // SAFETY: valid boundary and alias; the handle is owned by `Namespace`.
        let opened =
            unsafe { OpenPrivateNamespaceW(boundary.0.cast_const(), PCWSTR(alias.as_ptr())) };
        if opened.0.is_null() {
            // It exists but cannot be opened, for example while the instance that made it
            // has just quit and another process still holds it.
            return Err("namespace exists but cannot be opened");
        }
        Ok(Namespace(opened))
    })();
    // SAFETY: the descriptor from CreateBoundaryDescriptorW, deleted once.
    unsafe { DeleteBoundaryDescriptor(boundary) };
    result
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

/// Creates the events and starts the thread that answers every `Show` at once (before the
/// window exists), so a second launch never waits on a slow start-up. `legacy` are the
/// session-wide names served next to the namespace, best effort. Returns the receiver
/// (none when no events could be used) and whether the primary events were squatted.
fn answer_shows(primary: &Names, legacy: Option<&Names>) -> (Option<Receiver<()>>, bool) {
    let own = own_integrity_rid();
    let mut pairs = Vec::new();
    let mut squatted = false;
    match event_pair(primary, own) {
        Ok(p) => pairs.push(p),
        Err(EventError::Squatted) => squatted = true,
        Err(EventError::Failed) => {}
    }
    // Squatted or refused session-wide events only cost older versions the way to this
    // instance; they are simply not served.
    if let Some(Ok(p)) = legacy.map(|l| event_pair(l, own)) {
        pairs.push(p);
    }
    if pairs.is_empty() {
        return (None, squatted);
    }
    let raw: Vec<(usize, usize)> = pairs
        .iter()
        .map(|(s, a)| (s.0 as usize, a.0 as usize))
        .collect();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let shows: Vec<HANDLE> = raw.iter().map(|&(s, _)| HANDLE(s as *mut _)).collect();
        let acks: Vec<HANDLE> = raw.iter().map(|&(_, a)| HANDLE(a as *mut _)).collect();
        loop {
            // SAFETY: waits on and signals event handles that stay open for the life of the
            // process (never closed); at most two handles.
            let answered = unsafe {
                let r = WaitForMultipleObjects(&shows, false, INFINITE);
                let i = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                acks.get(i).is_some_and(|&ack| SetEvent(ack).is_ok())
            };
            if !answered {
                break;
            }
            // Nobody listening yet is fine: the window opens on start anyway.
            let _ = tx.send(());
        }
    });
    (Some(rx), squatted)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A second launch finds the first through the private namespace, and an older version
    /// (which only knows the session-wide names) finds it too. Runs on the Windows CI.
    #[test]
    fn a_second_launch_finds_the_first() {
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
        drop(first);
    }
}
