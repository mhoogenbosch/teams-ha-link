//! Auto-updater (#2), Windows side: HTTPS through WinHTTP with the system trust store, the
//! download into `%LOCALAPPDATA%\TeamsHaLink\update\`, and the signature checks through
//! `WinVerifyTrust`. What is accepted is decided in `core::update`.
//!
//! * WinHTTP never follows a redirect by itself: every hop is checked against the host
//!   allowlist first, and only HTTPS is used.
//! * The downloaded file gets a random name, is created exclusively, and is held open
//!   without write or delete sharing from the moment it is verified until it is discarded,
//!   so nothing can swap it between the checks and the install.

use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Seek, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

use teams_ha_link::core::backoff::random_u64;
use teams_ha_link::core::engine::{Shared, UpdateRequester};
use teams_ha_link::core::i18n::Lang;
use teams_ha_link::core::ratelimit::LogThrottle;
use teams_ha_link::core::update::{
    self as upd, Action, Arch, CheckResult, Checks, Event, HttpsUrl, MAX_EXE_BYTES, MAX_REDIRECTS,
    MAX_SHA256_BYTES, Phase, Policy, QuietGate, Release, Schedule, SignerFacts, UpdateMode,
    Updater, VerifyError, Version,
};
use teams_ha_link::core::updaterequest::{Handover, RemoteAnswer, RemoteResult};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES,
    WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CUSTOM,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_RETRY_AFTER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR};

/// Name of the download folder under the data folder.
const UPDATE_FOLDER: &str = "update";
/// Timeouts of one request (resolve, connect, send, receive), in milliseconds.
const TIMEOUT_MS: i32 = 30_000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// `WINHTTP_ADDREQ_FLAG_ADD`.
const ADDREQ_ADD: u32 = 0x2000_0000;

/// Why a request failed. Never carries a URL: only a host name, a status or an error code.
#[derive(Debug)]
pub enum HttpError {
    Network(String),
    Status {
        status: u32,
        rate_limit: Option<Duration>,
    },
    /// A redirect to a host that is not on the allowlist (or not HTTPS).
    Redirect(String),
    TooLarge,
    Write(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(e) => write!(f, "network error ({e})"),
            Self::Status { status, .. } => write!(f, "HTTP status {status}"),
            Self::Redirect(host) => write!(f, "redirect to {host}, which is not allowed"),
            Self::TooLarge => f.write_str("the answer is too large"),
            Self::Write(e) => write!(f, "could not write the download ({e})"),
        }
    }
}

/// A WinHTTP handle, closed on drop.
struct Internet(*mut core::ffi::c_void);

impl Internet {
    fn new(h: *mut core::ffi::c_void, what: &str) -> Result<Self, HttpError> {
        if h.is_null() {
            Err(HttpError::Network(format!("{what}: {}", last_error())))
        } else {
            Ok(Self(h))
        }
    }

    fn set_u32(&self, option: u32, value: u32) -> windows::core::Result<()> {
        // SAFETY: a valid WinHTTP handle we own, and a 4-byte option value as the option
        // requires.
        unsafe {
            WinHttpSetOption(
                Some(self.0.cast_const()),
                option,
                Some(&value.to_ne_bytes()),
            )
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: closes a WinHTTP handle we own, exactly once.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn last_error() -> String {
    format!("0x{:08x}", windows::core::Error::from_thread().code().0)
}

/// The response headers the updater reads.
#[derive(Debug, Default)]
struct Head {
    status: u32,
    location: Option<String>,
    content_length: Option<u64>,
    retry_after: Option<String>,
    remaining: Option<String>,
    reset: Option<String>,
}

fn query_number(req: &Internet, level: u32) -> Option<u32> {
    let mut v = 0u32;
    let mut len = 4u32;
    // SAFETY: a valid request handle; a 4-byte buffer for a numeric header and its length.
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            level | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut v).cast()),
            &raw mut len,
            std::ptr::null_mut(),
        )
    }
    .ok()
    .map(|()| v)
}

fn query_text(req: &Internet, level: u32, name: Option<&str>) -> Option<String> {
    let name = name.map(HSTRING::from);
    let name_ptr = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    // At most 4 KB (a signed redirect URL is under 1 KB); a longer header is not used.
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: a valid request handle, a NUL-terminated header name (or null), a writable
    // buffer and its size in bytes.
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            level,
            name_ptr,
            Some(buf.as_mut_ptr().cast()),
            &raw mut len,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    buf.truncate(len as usize / 2);
    String::from_utf16(&buf).ok()
}

fn read_head(req: &Internet) -> Head {
    Head {
        status: query_number(req, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0),
        location: query_text(req, WINHTTP_QUERY_LOCATION, None),
        content_length: query_text(req, WINHTTP_QUERY_CONTENT_LENGTH, None)
            .and_then(|s| s.trim().parse().ok()),
        retry_after: query_text(req, WINHTTP_QUERY_RETRY_AFTER, None),
        remaining: query_text(req, WINHTTP_QUERY_CUSTOM, Some("x-ratelimit-remaining")),
        reset: query_text(req, WINHTTP_QUERY_CUSTOM, Some("x-ratelimit-reset")),
    }
}

/// One WinHTTP session with the generic User-Agent, the system proxy, TLS 1.2 or newer, and
/// no automatic redirects.
fn session() -> Result<Internet, HttpError> {
    let agent = HSTRING::from(upd::user_agent());
    // SAFETY: a NUL-terminated user agent; no named proxy.
    let s = Internet::new(
        unsafe {
            WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        },
        "open session",
    )?;
    // TLS 1.3 is not offered by older Windows 10 builds: then TLS 1.2 only.
    let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    if s.set_u32(WINHTTP_OPTION_SECURE_PROTOCOLS, tls).is_err() {
        s.set_u32(
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
        )
        .map_err(|e| HttpError::Network(format!("TLS settings: {e}")))?;
    }
    s.set_u32(
        WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    )
    .map_err(|e| HttpError::Network(format!("redirect policy: {e}")))?;
    // SAFETY: a valid session handle we own.
    unsafe { WinHttpSetTimeouts(s.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS) }
        .map_err(|e| HttpError::Network(format!("timeouts: {e}")))?;
    Ok(s)
}

/// GETs `url` over HTTPS, following at most [`MAX_REDIRECTS`] redirects, each only to an
/// allowed host. A 200 answer's body is handed to `sink` in pieces, at most `max` bytes in
/// all; any other final status is an error (with the rate-limit wait, if GitHub sent one).
fn get(
    url: &str,
    accept: &str,
    extra_headers: &[&str],
    max: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), HttpError> {
    let session = session()?;
    let mut target = upd::allowed_url(url).ok_or_else(|| HttpError::Redirect(String::new()))?;
    for _ in 0..=MAX_REDIRECTS {
        let (resp, head) = request(&session, &target, accept, extra_headers)?;
        match head.status {
            200 => return read_body(&resp.req, &head, max, sink),
            301 | 302 | 303 | 307 | 308 => {
                let next = head.location.as_deref().unwrap_or_default();
                target = upd::allowed_url(next).ok_or_else(|| {
                    HttpError::Redirect(
                        upd::parse_https_url(next)
                            .map_or_else(|| "a non-HTTPS URL".into(), |u| u.host),
                    )
                })?;
            }
            status => {
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                return Err(HttpError::Status {
                    status,
                    rate_limit: upd::rate_limit_wait(
                        status,
                        head.retry_after.as_deref(),
                        head.remaining.as_deref(),
                        head.reset.as_deref(),
                        now,
                    ),
                });
            }
        }
    }
    Err(HttpError::Network("too many redirects".into()))
}

/// An answer: the request handle (dropped first) and its connection.
struct Response {
    req: Internet,
    _conn: Internet,
}

/// Sends one GET and reads the response headers.
fn request(
    session: &Internet,
    target: &HttpsUrl,
    accept: &str,
    extra_headers: &[&str],
) -> Result<(Response, Head), HttpError> {
    let host = HSTRING::from(target.host.as_str());
    // SAFETY: a valid session handle and a NUL-terminated host name.
    let conn = Internet::new(
        unsafe { WinHttpConnect(session.0, &host, 443, 0) },
        "connect",
    )?;
    let path = HSTRING::from(target.path.as_str());
    let verb = HSTRING::from("GET");
    // SAFETY: a valid connection handle, NUL-terminated verb and path; default version and
    // no referrer or accept-type list (the Accept header is added below).
    let req = Internet::new(
        unsafe {
            WinHttpOpenRequest(
                conn.0,
                &verb,
                &path,
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        },
        "open request",
    )?;
    // No cookies, no automatic logon, no redirects on this request either. Without these
    // the request is not sent (#93 review): automatic redirects would skip the allowlist.
    req.set_u32(
        WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_REDIRECTS,
    )
    .map_err(|e| HttpError::Network(format!("disable cookies, logon and redirects: {e}")))?;
    let mut headers = format!("Accept: {accept}\r\n");
    for h in extra_headers {
        headers.push_str(h);
        headers.push_str("\r\n");
    }
    let wide: Vec<u16> = headers.encode_utf16().collect();
    // SAFETY: a valid request handle and the header text with its length.
    unsafe { WinHttpAddRequestHeaders(req.0, &wide, ADDREQ_ADD) }
        .map_err(|e| HttpError::Network(format!("headers: {e}")))?;
    // SAFETY: a valid request handle; no extra headers or body.
    unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }
        .map_err(|e| HttpError::Network(format!("send: 0x{:08x}", e.code().0)))?;
    // SAFETY: a valid request handle after a successful send.
    unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
        .map_err(|e| HttpError::Network(format!("receive: 0x{:08x}", e.code().0)))?;
    let head = read_head(&req);
    Ok((Response { req, _conn: conn }, head))
}

fn read_body(
    req: &Internet,
    head: &Head,
    max: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), HttpError> {
    if head.content_length.is_some_and(|n| n > max) {
        return Err(HttpError::TooLarge);
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let mut got = 0u32;
        // SAFETY: a valid request handle, a writable buffer and its length.
        unsafe {
            WinHttpReadData(
                req.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &raw mut got,
            )
        }
        .map_err(|e| HttpError::Network(format!("read: 0x{:08x}", e.code().0)))?;
        if got == 0 {
            return Ok(());
        }
        total += u64::from(got);
        if total > max {
            return Err(HttpError::TooLarge);
        }
        sink(&buf[..got as usize]).map_err(HttpError::Write)?;
    }
}

/// Why a check failed, for the schedule and the log.
#[derive(Debug)]
pub enum CheckError {
    Http(HttpError),
    Release(upd::ReleaseError),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(e) => e.fmt(f),
            Self::Release(e) => e.fmt(f),
        }
    }
}

/// Asks GitHub for the latest release. `Ok(None)`: the repository has no release yet.
pub fn check(arch: Arch) -> Result<Option<Release>, CheckError> {
    let mut body = Vec::new();
    let got = get(
        upd::LATEST_RELEASE_URL,
        "application/vnd.github+json",
        &["X-GitHub-Api-Version: 2022-11-28"],
        upd::MAX_API_BYTES as u64,
        &mut |chunk| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    );
    match got {
        Ok(()) => upd::parse_release(&body, arch)
            .map(Some)
            .map_err(CheckError::Release),
        Err(HttpError::Status { status: 404, .. }) => Ok(None),
        Err(e) => Err(CheckError::Http(e)),
    }
}

/// A downloaded exe in the update folder. Held open without write or delete sharing; the
/// file is deleted when this is dropped (after a refusal, Later, or the install).
pub struct Download {
    file: Option<fs::File>,
    path: PathBuf,
    expected_sha256: [u8; 32],
}

impl Download {
    fn handle(&self) -> HANDLE {
        self.file
            .as_ref()
            .map_or(HANDLE::default(), |f| HANDLE(f.as_raw_handle()))
    }

    /// The file's content, read through the open handle.
    pub fn read(&self) -> Result<Vec<u8>, String> {
        let mut f = self.file.as_ref().ok_or("the download is closed")?;
        f.rewind().map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        f.take(MAX_EXE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() as u64 > MAX_EXE_BYTES {
            return Err("the download is too large".into());
        }
        Ok(buf)
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        drop(self.file.take());
        match fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(error = %e, "could not delete the downloaded update"),
        }
    }
}

/// `%LOCALAPPDATA%\TeamsHaLink\update`, created when missing; never a link.
fn update_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join(UPDATE_FOLDER);
    let is_link = |p: &Path| {
        fs::symlink_metadata(p)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    };
    if is_link(data_dir) || is_link(&dir) {
        return Err("the update folder is a link".into());
    }
    fs::create_dir_all(&dir).map_err(|e| format!("create the update folder: {e}"))?;
    if is_link(&dir) {
        return Err("the update folder is a link".into());
    }
    Ok(dir)
}

/// Whether a name in the update folder is one of our downloads: `update-<16 hex>.exe`.
fn is_download_name(name: &str) -> bool {
    name.strip_prefix("update-")
        .and_then(|r| r.strip_suffix(".exe"))
        .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Removes downloads an earlier run left behind (a crash or power loss mid-download):
/// only plain files with our naming, never links or anything else.
pub fn remove_stale_downloads(data_dir: &Path) {
    let Ok(entries) = fs::read_dir(data_dir.join(UPDATE_FOLDER)) else {
        return;
    };
    for e in entries.flatten() {
        if !e.file_name().to_str().is_some_and(is_download_name) {
            continue;
        }
        let p = e.path();
        let plain = fs::symlink_metadata(&p)
            .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
        if plain && fs::remove_file(&p).is_ok() {
            tracing::info!("removed an update download left by an earlier run");
        }
    }
}

/// Downloads the `.sha256` and the exe of `release` for `arch` into the update folder.
pub fn download(data_dir: &Path, release: &Release, arch: Arch) -> Result<Download, String> {
    #[cfg(feature = "local-update-test")]
    let local = local_test::exe();
    #[cfg(not(feature = "local-update-test"))]
    let local: Option<Vec<u8>> = None;
    let expected_sha256 = if let Some(bytes) = &local {
        teams_ha_link::core::tls::fingerprint(bytes)
    } else {
        let sha_url = upd::asset_url(release.version, arch.sha256_name());
        let mut sha = Vec::new();
        get(
            &sha_url,
            "application/octet-stream",
            &[],
            MAX_SHA256_BYTES as u64,
            &mut |c| {
                sha.extend_from_slice(c);
                Ok(())
            },
        )
        .map_err(|e| format!("checksum file: {e}"))?;
        upd::parse_sha256_file(&sha, arch.asset_name())
            .ok_or("the checksum file is not in the expected format")?
    };

    let dir = update_dir(data_dir)?;
    let path = dir.join(format!("update-{:016x}.exe", random_u64()));
    // Created exclusively; others may read it, never write, rename or delete it.
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
        .open(&path)
        .map_err(|e| format!("create the download file: {e}"))?;
    let mut dl = Download {
        file: Some(file),
        path,
        expected_sha256,
    };
    let exe_url = upd::asset_url(release.version, arch.asset_name());
    {
        let mut out = dl.file.as_ref().ok_or("the download is closed")?;
        if let Some(bytes) = &local {
            out.write_all(bytes)
                .map_err(|e| format!("write the download: {e}"))?;
        } else {
            get(
                &exe_url,
                "application/octet-stream",
                &[],
                MAX_EXE_BYTES,
                &mut |c| out.write_all(c).map_err(|e| e.to_string()),
            )
            .map_err(|e| format!("program file: {e}"))?;
        }
        out.sync_all()
            .map_err(|e| format!("write the download: {e}"))?;
    }
    // Reopen read-only, still without write or delete sharing, so Windows' own readers
    // (the signature and version checks) can open it too. Every check reads through or
    // after this handle, so a change made in between is caught by the hash.
    drop(dl.file.take());
    dl.file = Some(
        fs::OpenOptions::new()
            .read(true)
            .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
            .open(&dl.path)
            .map_err(|e| format!("reopen the download: {e}"))?,
    );
    Ok(dl)
}

/// Runs the checks of issue #2, section 3, in order on a download. On an error the caller
/// drops the [`Download`], which deletes the file.
pub fn verify(dl: &Download, version: Version, policy: &Policy) -> Result<(), VerifyError> {
    #[cfg(feature = "local-update-test")]
    if local_test::exe().is_some() {
        tracing::warn!("TEST BUILD: the local update is not verified");
        return Ok(());
    }
    let bytes = dl
        .read()
        .map_err(|e| VerifyError::NotTrusted(format!("read the download: {e}")))?;
    let mut checks = WinChecks { dl };
    upd::verify(&bytes, &dl.expected_sha256, version, policy, &mut checks)
}

struct WinChecks<'a> {
    dl: &'a Download,
}

impl Checks for WinChecks<'_> {
    fn trust(&mut self) -> Result<SignerFacts, String> {
        win_verify_trust(&self.dl.path, self.dl.handle())
    }

    fn file_version(&mut self) -> Option<Version> {
        super::install::exe_version(&self.dl.path)
    }

    fn product_name(&mut self) -> Option<String> {
        super::install::exe_product_name(&self.dl.path)
    }
}

/// `szOID_RFC3161_counterSign`: the unsigned attribute holding an RFC 3161 timestamp.
const RFC3161_OID: &[u8] = b"1.3.6.1.4.1.311.3.3.1";

/// `WinVerifyTrust` (Authenticode, no UI) on the open file, with a revocation check of the
/// whole chain. When revocation cannot be checked (offline, no CRL), it runs again without
/// it; a revoked certificate is always refused. On success, the signer's facts are read
/// while the verification state is still open.
pub fn win_verify_trust(path: &Path, file: HANDLE) -> Result<SignerFacts, String> {
    match trust_once(path, file, true) {
        Err(code) if upd::revocation_unavailable(code) => {
            tracing::info!(
                code = %format!("0x{code:08x}"),
                "the revocation check of the update's signature could not run; checking the signature without it"
            );
            trust_once(path, file, false).map_err(|c| format!("0x{c:08x}"))
        }
        r => r.map_err(|c| format!("0x{c:08x}")),
    }
}

fn trust_once(path: &Path, file: HANDLE, revocation: bool) -> Result<SignerFacts, u32> {
    use windows::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_DATA_PROVIDER_FLAGS, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE,
        WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
        WinVerifyTrust,
    };
    let wide = HSTRING::from(path.as_os_str());
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: file,
        pgKnownSubject: std::ptr::null_mut(),
    };
    let (revoke, prov) = if revocation {
        (
            WTD_REVOKE_WHOLECHAIN,
            WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        )
    } else {
        (WTD_REVOKE_NONE, WTD_REVOCATION_CHECK_NONE)
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: revoke,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &raw mut info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WINTRUST_DATA_PROVIDER_FLAGS(prov.0 | WTD_DISABLE_MD2_MD4.0),
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `info` are fully initialised and outlive the call; the path is
    // NUL-terminated and the file handle is open with read access. No window: no UI.
    let rc = unsafe {
        WinVerifyTrust(
            windows::Win32::Foundation::HWND::default(),
            &raw mut action,
            (&raw mut data).cast(),
        )
    };
    let facts = if rc == 0 {
        // SAFETY: the verification state is open until the CLOSE call below.
        unsafe { signer_facts(data.hWVTStateData) }
    } else {
        None
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: closes the state the VERIFY call opened, with the same structures.
    unsafe {
        WinVerifyTrust(
            windows::Win32::Foundation::HWND::default(),
            &raw mut action,
            (&raw mut data).cast(),
        );
    }
    if rc != 0 {
        return Err(rc as u32);
    }
    // Trusted, but the signer could not be read: refuse (as an unknown signer).
    facts.ok_or(0x800B_0004) // TRUST_E_SUBJECT_NOT_TRUSTED
}

/// Reads the signer certificate's SHA-256, whether an RFC 3161 timestamp is present, and the
/// timestamp certificate's names from an open WinVerifyTrust state.
///
/// # Safety
/// `state` must be the `hWVTStateData` of a successful `WTD_STATEACTION_VERIFY` that has
/// not been closed yet.
unsafe fn signer_facts(state: HANDLE) -> Option<SignerFacts> {
    use windows::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData,
    };
    // SAFETY: per the contract above, `state` is open; the provider data it returns stays
    // valid until the state is closed, and so do the signer structures and certificates.
    unsafe {
        let prov = WTHelperProvDataFromStateData(state);
        if prov.is_null() {
            return None;
        }
        let sgnr = WTHelperGetProvSignerFromChain(prov, 0, false, 0).as_ref()?;
        if sgnr.csCertChain == 0 || sgnr.pasCertChain.is_null() {
            return None;
        }
        let leaf = (*sgnr.pasCertChain).pCert.as_ref()?;
        let der = std::slice::from_raw_parts(leaf.pbCertEncoded, leaf.cbCertEncoded as usize);
        let signer_sha256 = teams_ha_link::core::tls::fingerprint(der);

        let mut rfc3161 = false;
        if let Some(info) = sgnr.psSigner.as_ref() {
            let attrs = &info.UnauthAttrs;
            if !attrs.rgAttr.is_null() {
                for a in std::slice::from_raw_parts(attrs.rgAttr, attrs.cAttr as usize) {
                    if !a.pszObjId.is_null() && a.pszObjId.as_bytes() == RFC3161_OID {
                        rfc3161 = true;
                    }
                }
            }
        }
        let timestamp_names = if sgnr.csCounterSigners > 0 {
            WTHelperGetProvSignerFromChain(prov, 0, true, 0)
                .as_ref()
                .filter(|c| c.csCertChain > 0 && !c.pasCertChain.is_null())
                .and_then(|c| (*c.pasCertChain).pCert.as_ref())
                .map(|cert| format!("{} | {}", cert_name(cert, false), cert_name(cert, true)))
        } else {
            None
        };
        Some(SignerFacts {
            signer_sha256,
            rfc3161,
            timestamp_names,
        })
    }
}

/// The simple display name of a certificate's subject (or issuer).
fn cert_name(cert: &windows::Win32::Security::Cryptography::CERT_CONTEXT, issuer: bool) -> String {
    use windows::Win32::Security::Cryptography::{
        CERT_NAME_ISSUER_FLAG, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
    };
    let flags = if issuer { CERT_NAME_ISSUER_FLAG } else { 0 };
    let mut buf = vec![0u16; 256];
    // SAFETY: a valid certificate context and a writable buffer with its length; the result
    // is NUL-terminated and truncated to the buffer.
    let n = unsafe {
        CertGetNameStringW(
            cert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            flags,
            None,
            Some(&mut buf),
        )
    };
    super::util::from_wide(&buf[..(n as usize).min(buf.len())])
}

/// A request from the GUI, a toast or Home Assistant to the updater thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCmd {
    /// "Check for updates" was clicked.
    CheckNow,
    /// The `update_mode` setting changed.
    SetMode(UpdateMode),
    /// The update question was answered: `true` Install, `false` Later.
    Answer(bool),
    /// "Install now" on the About page or in the tray: install a ready update at once.
    InstallNow,
    /// The window was asked to quit for the install, but the watch had undone the update
    /// by the time it got to it (a menu or dialog was open): this copy stays (#98).
    InstallUndone,
    /// Home Assistant asks to look for an update now (#94), with its request id. Never
    /// installs by itself (see `Updater::handle`).
    Remote(String),
}

/// What the updater is doing, for the About page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Failed,
    /// `auto`: a verified update waits for a quiet moment.
    Waiting(Version),
    /// A manual check while an update waits: it still waits (#93 review N-1).
    StillWaiting(Version),
    /// The previous run installed this version, it did not start, and it was rolled back.
    RolledBack(Version),
    /// This version could not be installed because the running copy did not quit in time,
    /// [`upd::MAX_OLD_STAYED`] times; it is refused like a rolled-back one (#98).
    NotQuit(Version),
    /// A verified update waits for Install or Later.
    Asking(Version),
    Installing(Version),
    /// This copy is not the installed one: updates only replace the installed copy.
    NotInstalled,
}

impl UpdateStatus {
    /// A verified update that "Install now" can install.
    pub fn ready(self) -> Option<Version> {
        match self {
            Self::Waiting(v) | Self::StillWaiting(v) | Self::Asking(v) => Some(v),
            _ => None,
        }
    }
}

/// The GUI's handle on the updater thread.
pub struct UpdateHandle {
    tx: Option<mpsc::Sender<UpdateCmd>>,
    status: Arc<Mutex<UpdateStatus>>,
    /// True while a request from Home Assistant waits for its answer, or while the updater
    /// thread checks, downloads, verifies or installs ([`hand_over`]).
    busy: Arc<AtomicBool>,
}

impl UpdateHandle {
    pub fn send(&self, cmd: UpdateCmd) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.lock().map(|s| *s).unwrap_or_default()
    }

    /// Hands Home Assistant's update requests to this updater (#94); `None` when this copy
    /// does not update itself (then the app does not announce `update_install`).
    pub fn requester(&self) -> Option<UpdateRequester> {
        let tx = self.tx.clone()?;
        let busy = self.busy.clone();
        Some(Box::new(move |id| hand_over(&tx, &busy, id)))
    }
}

/// Hands a request from Home Assistant to the updater thread, unless that thread is inside
/// a check, download, verification or install right now, or an earlier request has not had
/// its answer yet: the thread does those steps without looking at its channel, so a request
/// would only wait there and be answered later. Such a request is answered `busy` at once
/// instead and never queued (#103 review B1).
///
/// A passed request claims the flag here, before it is sent, so a second request right
/// after it is `busy` even when the thread has not woken up yet (#104). The thread clears
/// the claim once it has answered that request ([`Driver::request`]); a request that could
/// not be passed gives it back at once.
fn hand_over(tx: &mpsc::Sender<UpdateCmd>, busy: &AtomicBool, id: String) -> Handover {
    if busy
        .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
        .is_err()
    {
        return Handover::Busy;
    }
    if tx.send(UpdateCmd::Remote(id)).is_ok() {
        Handover::Passed
    } else {
        busy.store(false, AtomicOrdering::SeqCst);
        Handover::Gone
    }
}

/// Clears the busy flag when dropped on a normal way out. When the updater thread panics
/// in between (the release build unwinds, there is no `catch_unwind`), it leaves the flag
/// to the end of the thread: the [`Driver`] is dropped while unwinding, and its `Drop`
/// closes the channel first and clears the flag after (#112 point 1). Cleared here, the
/// flag would be free while the channel still takes requests: [`hand_over`] could pass one
/// to a thread that stops, never answered, and the flag set for good. A flag left set
/// after a panic would answer every later request `busy` for good; cleared by the driver,
/// the next request finds the thread gone and [`hand_over`] answers it as such (#105
/// review K1).
struct BusyClaim(Arc<AtomicBool>);

impl Drop for BusyClaim {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.0.store(false, AtomicOrdering::SeqCst);
        }
    }
}

/// What the updater thread needs from the app.
pub struct UpdaterInit {
    pub data_dir: PathBuf,
    pub current_exe: PathBuf,
    pub mode: UpdateMode,
    pub lang: Lang,
    /// The engine's state, for the quiet-moment check.
    pub shared: Arc<Shared>,
    /// Called once the updated copy has been started: the app must save and quit.
    pub quit: Box<dyn Fn() + Send>,
    /// Called when the status changed (repaint the window).
    pub changed: Box<dyn Fn() + Send>,
    /// Sends an answer to Home Assistant's update request (#94) to the engine.
    pub answer: Box<dyn Fn(RemoteAnswer) + Send>,
}

/// Starts the updater (#2): the first check after 1–10 minutes, then every 24 hours, and on
/// "Check for updates". Only the installed copy updates itself.
pub fn spawn(init: UpdaterInit) -> UpdateHandle {
    let status = Arc::new(Mutex::new(UpdateStatus::Idle));
    let busy = Arc::new(AtomicBool::new(false));
    let none = |s: UpdateStatus| {
        if let Ok(mut st) = status.lock() {
            *st = s;
        }
        UpdateHandle {
            tx: None,
            status: status.clone(),
            busy: busy.clone(),
        }
    };
    let (Some(arch), Some(running)) = (
        Arch::current(),
        Version::parse(teams_ha_link::core::APP_VERSION),
    ) else {
        return none(UpdateStatus::Idle);
    };
    remove_stale_downloads(&init.data_dir);
    if !super::install::is_installed(&init.current_exe) {
        tracing::info!("not the installed copy; the updater is off");
        return none(UpdateStatus::NotInstalled);
    }
    if init.mode == UpdateMode::Off {
        tracing::info!("automatic update check is turned off");
    }
    let mut updater = Updater::new(running, init.mode);
    refuse_rolled_back(&mut updater, &init.data_dir, running);
    report_watch_result(&init, &status, None);
    // The deadline and the old-stayed count of a version that is now installed (or older)
    // are over.
    for name in [READY_MARKER, upd::OLD_STAYED_MARKER] {
        if let Some((v, _)) = read_marker(&init.data_dir, name)
            && !upd::is_upgrade(running, v)
            && let Ok(dir) = update_dir(&init.data_dir)
        {
            let _ = fs::remove_file(dir.join(name));
        }
    }
    let (tx, rx) = mpsc::channel();
    let driver = Driver {
        updater,
        arch,
        policy: Policy::release(arch),
        pending: None,
        gate: QuietGate::default(),
        ready_since: 0,
        status: status.clone(),
        tx: tx.clone(),
        rx: Some(rx),
        busy: busy.clone(),
        rate_limited_until: None,
        init,
    };
    let spawned = std::thread::Builder::new()
        .name("update".into())
        .spawn(move || driver.run());
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start the updater");
    }
    UpdateHandle {
        tx: Some(tx),
        status,
        busy,
    }
}

struct Driver {
    updater: Updater,
    arch: Arch,
    policy: Policy,
    /// The verified download while it waits for an answer or a quiet moment.
    pending: Option<Download>,
    gate: QuietGate,
    /// Unix seconds of the first successful download and verification of the waiting
    /// version, kept across restarts (`QUIET_DEADLINE`).
    ready_since: u64,
    status: Arc<Mutex<UpdateStatus>>,
    tx: mpsc::Sender<UpdateCmd>,
    /// The thread's end of the channel; taken and dropped first in `Drop` (#112 point 1).
    /// `None` only after that, or in a test that keeps the receiver itself.
    rx: Option<mpsc::Receiver<UpdateCmd>>,
    /// Set while a request from Home Assistant waits for its answer, and while a check,
    /// download, verification or install runs ([`hand_over`]).
    busy: Arc<AtomicBool>,
    /// Until when GitHub's rate limit asked to wait, after the last check ([`Self::remote`]).
    rate_limited_until: Option<Instant>,
    init: UpdaterInit,
}

/// Clears the busy flag when the updater thread ends, also by a panic (#107 point 1). One
/// claim has no [`BusyClaim`]: a request from Home Assistant that [`hand_over`] passed while
/// the driver works on a step that is not a request (a scheduled check, "Check for
/// updates"). Should exactly that step panic, the flag would stay set, and every later
/// request would be answered `busy` instead of finding the thread gone.
///
/// The channel is closed first, the flag cleared after (#112 point 1): once the flag is
/// free, [`hand_over`] can no longer send, so a request finds the thread gone instead of
/// being passed to a thread that stops (never answered, the flag set for good). A
/// [`BusyClaim`] leaves a panic to this for the same reason. The driver ends only here: it
/// holds a sender itself, so its channel never disconnects while it runs.
impl Drop for Driver {
    fn drop(&mut self) {
        drop(self.rx.take());
        self.busy.store(false, AtomicOrdering::SeqCst);
    }
}

/// Seconds since the Unix epoch (0 if the clock is before it).
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The file that keeps when a version was first downloaded and verified.
const READY_MARKER: &str = "ready-since.txt";
/// How long a copy whose update was undone waits for the watch's report (#98).
const UNDONE_REPORT_WAIT: Duration = Duration::from_secs(5);

/// Reads a small text file from the update folder: the size is checked before reading.
fn read_small(data_dir: &Path, name: &str, max: u64) -> Option<String> {
    let path = update_dir(data_dir).ok()?.join(name);
    let f = fs::File::open(path).ok()?;
    if f.metadata().ok()?.len() > max {
        return None;
    }
    let mut text = String::new();
    f.take(max).read_to_string(&mut text).ok()?;
    Some(text)
}

/// Reads a `vX.Y.Z <seconds>` marker from the update folder.
fn read_marker(data_dir: &Path, name: &str) -> Option<(Version, u64)> {
    upd::parse_ready_marker(&read_small(data_dir, name, 64)?)
}

/// Refuses a version that an earlier run (or this one) installed and that did not start
/// (#93 review M-1), or that could not be installed because the old copy did not quit too
/// often (#98): not again by itself; a manual check still may.
fn refuse_rolled_back(updater: &mut Updater, data_dir: &Path, running: Version) {
    if let Some((v, _)) = read_marker(data_dir, upd::ROLLED_BACK_MARKER)
        && upd::is_upgrade(running, v)
    {
        updater.refuse(v);
    }
}

/// Logs what the update watch reported, once: the file is deleted. Read at the start of
/// the next run, and by a copy that stayed because its update was undone (#98). A rollback
/// also shows a notification and the About status (#93 review M-1, nit). With `undone`
/// (the version this copy installed), only that update's report is taken
/// ([`upd::undone_report_matches`]); another one is left for the next start (#102 review
/// K1). True when a report was taken.
fn report_watch_result(
    init: &UpdaterInit,
    status: &Arc<Mutex<UpdateStatus>>,
    undone: Option<Version>,
) -> bool {
    let Some(text) = read_small(&init.data_dir, upd::WATCH_RESULT, 1024) else {
        return false;
    };
    let parsed = upd::parse_watch_result(&text);
    if let Some(installed) = undone
        && !parsed
            .as_ref()
            .is_some_and(|(v, _, o, _)| upd::undone_report_matches(installed, *v, *o))
    {
        return false;
    }
    if let Ok(dir) = update_dir(&init.data_dir) {
        let _ = fs::remove_file(dir.join(upd::WATCH_RESULT));
    }
    let Some((v, _, outcome, reason)) = parsed else {
        return true;
    };
    let notify = |s: UpdateStatus, text: teams_ha_link::core::i18n::T| {
        if let Ok(mut st) = status.lock() {
            *st = s;
        }
        let content = teams_ha_link::core::toast::ToastContent {
            title: None,
            message: text.get(init.lang).replace("{}", &v.to_string()),
        };
        if let Err(e) = super::toast::show(&content, random_u64()) {
            tracing::warn!(error = %e, "could not show the rollback notification");
        }
    };
    match outcome {
        upd::WatchOutcome::RolledBack | upd::WatchOutcome::RollbackFailed => {
            tracing::warn!(version = %v, ?outcome, reason = %reason, "the update did not start completely; the previous version was put back, and this version is not installed again by itself");
            notify(
                UpdateStatus::RolledBack(v),
                teams_ha_link::core::i18n::T::UpdateRolledBack,
            );
        }
        upd::WatchOutcome::OldStayedRefused => {
            tracing::warn!(version = %v, reason = %reason, "the previous copy did not quit in time, again; the update was undone, and this version is not installed again by itself");
            notify(
                UpdateStatus::NotQuit(v),
                teams_ha_link::core::i18n::T::UpdateNotQuit,
            );
        }
        upd::WatchOutcome::Started => {
            tracing::info!(version = %v, reason = %reason, "the update watch saw this version start completely");
        }
        upd::WatchOutcome::AlreadyRunning => {
            tracing::info!(version = %v, reason = %reason, "the updated copy found another copy running; the update watch left it as it was");
        }
        upd::WatchOutcome::OldStayed => {
            tracing::info!(version = %v, reason = %reason, "the previous copy did not quit in time, so the update was undone before it ran; it is tried again at a later check");
        }
        upd::WatchOutcome::Unwatched => {
            tracing::warn!(version = %v, reason = %reason, "the update was started without a start report");
        }
    }
    true
}

/// After a step of the updater thread: the next scheduled check, from the check that ran if
/// one did, and the summary of failed checks that were not logged one by one.
fn after_step(
    checked: Option<CheckResult>,
    schedule: &mut Schedule,
    next_check: &mut Instant,
    throttle: &mut LogThrottle,
) {
    if let Some(result) = checked {
        *next_check = Instant::now() + schedule.after(result, random_u64());
    } else if Instant::now() >= *next_check {
        // Not due to a check that ran (e.g. the setting is off): look again later.
        *next_check = Instant::now() + upd::CHECK_INTERVAL;
    }
    if let Some(n) = throttle.take_summary(Instant::now()) {
        tracing::warn!(count = n, "more update checks failed");
    }
}

impl Driver {
    /// The start of the 24-hour deadline for `version`, from the marker in the update
    /// folder when it is about this version, else now (and the marker is written).
    fn ready_since(&self, version: Version) -> u64 {
        let now = unix_now();
        let Ok(dir) = update_dir(&self.init.data_dir) else {
            return now;
        };
        let path = dir.join(READY_MARKER);
        let marker = read_marker(&self.init.data_dir, READY_MARKER);
        let (since, write) = upd::ready_since(marker, version, now);
        if write && let Err(e) = fs::write(&path, upd::format_ready_marker(version, since)) {
            tracing::warn!(error = %e, "could not keep the update's ready time");
        }
        since
    }

    /// The schedule after a failed download or install of `version` ([`upd::attempt_delay`]).
    fn retry_after(&self, version: Version) -> CheckResult {
        let attempt = self.updater.attempts_for(version).saturating_add(1);
        CheckResult::Retry(upd::attempt_delay(attempt, random_u64()))
    }

    /// After this copy stayed because the watch undid its update (#98): logs the watch's
    /// report (which may say that the version is now refused, with a notification) and
    /// refuses the version when the watch wrote it to the rolled-back marker. The watch
    /// writes its report right after the rollback, which this copy noticed first: it is
    /// given a few seconds.
    fn after_undone(&mut self, installed: Option<Version>) {
        if let Some(v) = installed {
            let deadline = Instant::now() + UNDONE_REPORT_WAIT;
            while !report_watch_result(&self.init, &self.status, Some(v))
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        if let Some(running) = Version::parse(teams_ha_link::core::APP_VERSION) {
            refuse_rolled_back(&mut self.updater, &self.init.data_dir, running);
        }
        (self.init.changed)();
    }

    /// A request from Home Assistant (#94). While GitHub's rate limit asks to wait, a
    /// request that would start a check is answered `failed` at once, without asking GitHub
    /// (#103 review K2); the setting `off` is still answered `disabled`, and a waiting or
    /// asked update still says so. Otherwise the state machine takes it.
    fn remote(&mut self, id: String, now: Instant) -> Option<Event> {
        if self.rate_limited_until.is_some_and(|until| now < until)
            && self.updater.mode() != UpdateMode::Off
            && matches!(self.updater.phase(), Phase::Idle)
        {
            tracing::info!(
                result = "failed",
                "update request from Home Assistant; GitHub asked to wait before the next check"
            );
            (self.init.answer)(RemoteAnswer::new(id, RemoteResult::Failed));
            return None;
        }
        Some(Event::Remote { id })
    }

    /// Handles a request that [`hand_over`] passed, until it has its answer (`checking` is
    /// not one: the final answer follows), then gives back the claim `hand_over` took. Every
    /// way through here answers the request exactly once, so the flag is never left set
    /// (#104); a [`BusyClaim`] gives it back (after a panic, the driver's end does). Returns
    /// what a check that ran means for the schedule.
    fn request(
        &mut self,
        id: String,
        now: Instant,
        throttle: &mut LogThrottle,
    ) -> Option<CheckResult> {
        let claim = BusyClaim(self.busy.clone());
        let mut checked = None;
        if let Some(event) = self.remote(id, now) {
            let actions = self.updater.handle(event);
            self.run_actions(actions, &mut checked, throttle);
        }
        drop(claim);
        checked
    }

    fn set_status(&self, s: UpdateStatus) {
        if let Ok(mut st) = self.status.lock() {
            *st = s;
        }
        (self.init.changed)();
    }

    fn run(mut self) {
        let mut schedule = Schedule::default();
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        let mut next_check = Instant::now() + upd::first_check_delay(random_u64());
        loop {
            let waiting = matches!(self.updater.phase(), Phase::Waiting(_));
            let timeout = if waiting {
                upd::QUIET_POLL
            } else {
                next_check.saturating_duration_since(Instant::now())
            };
            let received = match &self.rx {
                Some(rx) => rx.recv_timeout(timeout),
                None => return,
            };
            let event = match received {
                Ok(UpdateCmd::CheckNow) => Some(Event::Check { manual: true }),
                Ok(UpdateCmd::Remote(id)) => {
                    let checked = self.request(id, Instant::now(), &mut throttle);
                    after_step(checked, &mut schedule, &mut next_check, &mut throttle);
                    continue;
                }
                Ok(UpdateCmd::SetMode(m)) => {
                    let actions = self.updater.set_mode(m);
                    self.run_actions(actions, &mut None, &mut throttle);
                    None
                }
                Ok(UpdateCmd::Answer(true) | UpdateCmd::InstallNow) => Some(Event::Install),
                Ok(UpdateCmd::Answer(false)) => Some(Event::Later),
                Ok(UpdateCmd::InstallUndone) => {
                    let installed = match self.updater.phase() {
                        Phase::Installing(r) => Some(r.version),
                        _ => None,
                    };
                    let actions = self.updater.handle(Event::InstallUndone);
                    self.run_actions(actions, &mut None, &mut throttle);
                    self.after_undone(installed);
                    None
                }
                Err(mpsc::RecvTimeoutError::Timeout) if waiting => {
                    let m = upd::moment(&self.init.shared.snapshot().derived);
                    let overdue = upd::quiet_overdue(self.ready_since, unix_now());
                    let go = self.gate.observe(m, Instant::now(), overdue);
                    if go && m != upd::Moment::Quiet {
                        tracing::info!(
                            "no quiet moment within 24 hours; installing now, without a known meeting or call"
                        );
                    }
                    go.then_some(Event::Quiet)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    (Instant::now() >= next_check).then_some(Event::Check { manual: false })
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let Some(event) = event else {
                continue;
            };
            let mut checked = None;
            let actions = self.updater.handle(event);
            self.run_actions(actions, &mut checked, &mut throttle);
            after_step(checked, &mut schedule, &mut next_check, &mut throttle);
        }
    }

    /// Runs actions and the events they cause until the state machine waits again.
    /// `checked` is set when a check ran, for the schedule. From the first check, download,
    /// verification or install until this returns, the updater is busy: Home Assistant's
    /// requests are answered `busy` at once ([`hand_over`]). The flag is cleared here only
    /// when this set it: when a request's claim set it, [`Self::request`] clears it after
    /// the answer (#104). A [`BusyClaim`] clears it; when a step panics, the driver's end does.
    fn run_actions(
        &mut self,
        actions: Vec<Action>,
        checked: &mut Option<CheckResult>,
        throttle: &mut LogThrottle,
    ) {
        let mut queue: VecDeque<Action> = actions.into();
        let mut claim: Option<BusyClaim> = None;
        while let Some(action) = queue.pop_front() {
            if claim.is_none()
                && matches!(
                    action,
                    Action::StartCheck
                        | Action::StartDownload(_)
                        | Action::StartVerify(_)
                        | Action::StartInstall(_)
                )
                && !self.busy.swap(true, AtomicOrdering::SeqCst)
            {
                claim = Some(BusyClaim(self.busy.clone()));
            }
            let ev = match action {
                Action::StartCheck => {
                    if self.updater.checking_manually() {
                        self.set_status(UpdateStatus::Checking);
                    }
                    #[cfg(feature = "local-update-test")]
                    let found =
                        local_test::release().map_or_else(|| check(self.arch), |r| Ok(Some(r)));
                    #[cfg(not(feature = "local-update-test"))]
                    let found = check(self.arch);
                    match found {
                        Ok(found) => {
                            *checked = Some(CheckResult::Done);
                            self.rate_limited_until = None;
                            if let Some(r) = &found {
                                tracing::info!(latest = %r.version, running = teams_ha_link::core::APP_VERSION, "update check done");
                            }
                            Event::Checked(found)
                        }
                        Err(e) => {
                            *checked = Some(match &e {
                                CheckError::Http(HttpError::Status {
                                    rate_limit: Some(wait),
                                    ..
                                }) => {
                                    // Kept for Home Assistant's requests ([`Self::remote`]).
                                    self.rate_limited_until = Some(Instant::now() + *wait);
                                    CheckResult::RateLimited(*wait)
                                }
                                _ => CheckResult::Failed,
                            });
                            if throttle.note(Instant::now()) {
                                tracing::warn!(error = %e, "update check failed");
                            }
                            Event::CheckFailed
                        }
                    }
                }
                Action::StartDownload(r) => match download(&self.init.data_dir, &r, self.arch) {
                    Ok(d) => {
                        self.pending = Some(d);
                        Event::Downloaded
                    }
                    Err(e) => {
                        tracing::warn!(version = %r.version, error = %e, "update download failed");
                        // Tried again later, waiting twice as long each time (#93 review M1, N-2).
                        *checked = Some(self.retry_after(r.version));
                        Event::DownloadFailed
                    }
                },
                Action::StartVerify(r) => {
                    match self
                        .pending
                        .as_ref()
                        .map(|d| verify(d, r.version, &self.policy))
                    {
                        Some(Ok(())) => {
                            tracing::info!(version = %r.version, "update downloaded and verified");
                            Event::Verified
                        }
                        Some(Err(e)) => {
                            tracing::warn!(version = %r.version, step = ?e.step(), error = %e, "update refused");
                            Event::VerifyFailed
                        }
                        None => Event::VerifyFailed,
                    }
                }
                Action::WaitForQuiet(r) => {
                    tracing::info!(version = %r.version, "update waits for a quiet moment");
                    self.gate = QuietGate::default();
                    self.ready_since = self.ready_since(r.version);
                    super::toast::hide_update_question();
                    self.set_status(UpdateStatus::Waiting(r.version));
                    continue;
                }
                Action::Ask(r) => {
                    self.ask(&r);
                    self.set_status(UpdateStatus::Asking(r.version));
                    continue;
                }
                Action::StartInstall(r) => {
                    super::toast::hide_update_question();
                    self.set_status(UpdateStatus::Installing(r.version));
                    match self.install(&r) {
                        Ok(()) => {
                            tracing::info!(version = %r.version, "update installed; quitting so the new version can start");
                            (self.init.quit)();
                            continue;
                        }
                        Err(InstallError::Install(e)) => {
                            tracing::warn!(version = %r.version, error = %e, "update install failed; trying again later");
                            *checked = Some(self.retry_after(r.version));
                            Event::InstallFailed
                        }
                        Err(InstallError::Handover(e)) => {
                            tracing::warn!(version = %r.version, error = %e, "the updated version did not keep running; back on the previous version, and this version is not tried again until a restart");
                            Event::HandoverFailed
                        }
                    }
                }
                Action::Discard => {
                    self.pending = None;
                    super::toast::hide_update_question();
                    if matches!(self.updater.phase(), Phase::Idle) {
                        self.set_status(UpdateStatus::Idle);
                    }
                    continue;
                }
                Action::UpToDate => {
                    self.set_status(UpdateStatus::UpToDate);
                    continue;
                }
                Action::Failed => {
                    self.set_status(UpdateStatus::Failed);
                    continue;
                }
                Action::StillWaiting(v) => {
                    self.set_status(UpdateStatus::StillWaiting(v));
                    continue;
                }
                Action::Answer(a) => {
                    tracing::info!(
                        result = a.result.as_str(),
                        "update request from Home Assistant"
                    );
                    (self.init.answer)(a);
                    continue;
                }
            };
            queue.extend(self.updater.handle(ev));
        }
        drop(claim);
        if matches!(self.updater.phase(), Phase::Idle)
            && matches!(
                self.status.lock().map(|s| *s).unwrap_or_default(),
                UpdateStatus::Checking
            )
        {
            self.set_status(UpdateStatus::Idle);
        }
    }

    /// Shows the update question; the answer comes back as [`UpdateCmd::Answer`].
    fn ask(&self, r: &Release) {
        let xml = upd::question_toast_xml(self.init.lang, r.version, &r.summary);
        let tx = self.tx.clone();
        let shown = super::toast::show_update_question(&xml, move |args| {
            if let Some(a) = upd::question_answer(args) {
                let _ = tx.send(UpdateCmd::Answer(a));
            }
        });
        if let Err(e) = shown {
            tracing::warn!(error = %e, "could not show the update question");
        }
    }

    /// Writes the verified download over the installed copy (keeping the previous exe)
    /// and hands over. The bytes are read through the handle held since verification and
    /// hashed again, so the file installed is the file verified.
    ///
    /// A version that reports its start ([`upd::confirms_start`]) is started by a watch
    /// run from the previous exe, which outlives this process: it waits until the new
    /// version has started completely and puts the previous one back otherwise (#93 review
    /// M-1). An older version is started here and watched for [`upd::HANDOVER_SURVIVE`].
    fn install(&mut self, r: &Release) -> Result<(), InstallError> {
        let dl = self
            .pending
            .as_ref()
            .ok_or_else(|| InstallError::Install("no verified download".into()))?;
        let bytes = dl.read().map_err(InstallError::Install)?;
        if teams_ha_link::core::tls::fingerprint(&bytes) != dl.expected_sha256 {
            return Err(InstallError::Install(
                "the download changed after verification".into(),
            ));
        }
        let installed = super::install::install_update(&bytes)
            .map_err(|e| InstallError::Install(e.to_string()))?;
        self.pending = None;
        let started = if upd::confirms_start(r.version) {
            super::install::start_update_watch(r.version)
        } else {
            super::install::relaunch_update(&installed, std::process::id(), None).and_then(
                |mut child| {
                    let deadline = Instant::now() + upd::HANDOVER_SURVIVE;
                    loop {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                return Err(format!(
                                    "version {} exited at once ({status})",
                                    r.version
                                ));
                            }
                            Ok(None) if Instant::now() >= deadline => return Ok(()),
                            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                            Err(e) => return Err(format!("could not watch the new version: {e}")),
                        }
                    }
                },
            )
        };
        started.map_err(|e| match super::install::roll_back_update() {
            Ok(()) => InstallError::Handover(e),
            Err(back) => InstallError::Handover(format!(
                "{e}; putting the previous exe back failed too ({back})"
            )),
        })
    }
}

/// Why an install did not finish.
enum InstallError {
    /// Writing or replacing the exe failed; nothing changed. Tried again later.
    Install(String),
    /// The new version did not keep running and was rolled back. Refused for the session.
    Handover(String),
}

/// Test builds only (`--features local-update-test`, never a release): the update is the
/// local exe in `THL_TEST_UPDATE_EXE`, announced as version `THL_TEST_UPDATE_VERSION`, and
/// is not verified. Install, start watch and rollback run as for a real update.
#[cfg(feature = "local-update-test")]
mod local_test {
    use super::{Release, Version};

    pub fn release() -> Option<Release> {
        let v = std::env::var("THL_TEST_UPDATE_VERSION").ok()?;
        let version = Version::parse(&v)?;
        let size = exe()?.len() as u64;
        tracing::warn!(%version, "TEST BUILD: offering a local update instead of asking GitHub");
        Some(Release {
            version,
            summary: "local test update".into(),
            exe_size: size,
        })
    }

    pub fn exe() -> Option<Vec<u8>> {
        std::fs::read(std::env::var_os("THL_TEST_UPDATE_EXE")?).ok()
    }
}

// ------------------------------------------------------------------------------ start watch

/// `--watch-update <pid> <version>` (#93 review M-1), run from the previous exe while the
/// copy with `old_pid` quits: starts the new installed version with a random token and
/// waits until it reports a complete start through the event named after it (and records
/// `started`). If it exits first or does not report within [`upd::START_CONFIRM_WAIT`] after
/// the old copy quit, the new version is stopped, the previous exe put back and started in
/// the tray, and the version written to [`upd::ROLLED_BACK_MARKER`] so it is not installed
/// again by itself. If the old copy does not quit within [`upd::OLD_EXIT_WAIT`]
/// (`old-stayed`), the previous exe is put back too, but the version is not refused (it
/// never ran) until that happened [`upd::MAX_OLD_STAYED`] times (#98). After a rollback an
/// old copy that still runs is not joined by another copy: when it gets to its quit, it
/// sees that the update was undone and stays (#98). The watch only waits
/// [`upd::OLD_QUIT_GRACE`] for an old copy that was already quitting, and starts the
/// previous exe once it has quit, unless that was the user's own Quit
/// ([`upd::start_copy_after_rollback`]). Runs without the single-instance lock, a window or
/// the log (the new version owns those); [`upd::WATCH_RESULT`] tells the next run what
/// happened. In every outcome exactly one copy is left running.
pub fn watch_update(old_pid: u32, version: Version) -> std::process::ExitCode {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateEventW;
    let report = |outcome: upd::WatchOutcome, reason: &str| {
        if let Some(data_dir) = super::paths::data_dir()
            && let Ok(dir) = update_dir(&data_dir)
        {
            let _ = fs::write(
                dir.join(upd::WATCH_RESULT),
                upd::format_watch_result(version, unix_now(), outcome, reason),
            );
        }
    };
    // Only as the previous exe of the install folder, for a copy from that folder (L-A).
    // The old copy is opened once here and held: the same handle is checked and waited on.
    let Ok((dir, old)) = super::install::watch_context(old_pid) else {
        return std::process::ExitCode::FAILURE;
    };
    let old = OldCopy(old);
    let installed = dir.join(teams_ha_link::core::install::INSTALLED_EXE);
    // The event first, so the new copy is only started once it can report (L-C).
    let event = upd::confirm_token().and_then(|token| {
        let name = upd::start_event_name(&token)?;
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated name; manual reset, not signalled. GetLastError is read
        // right after the call. Closed below.
        let (event, existed) = unsafe {
            let e = CreateEventW(None, true, false, PCWSTR(wide.as_ptr()));
            (e, GetLastError() == ERROR_ALREADY_EXISTS)
        };
        match event {
            Ok(e) if existed => {
                // Someone made it first: it cannot be trusted (nit).
                // SAFETY: opened above.
                let _ = unsafe { CloseHandle(e) };
                None
            }
            Ok(e) => Some((e, token)),
            Err(_) => None,
        }
    });
    let Some((event, token)) = event else {
        // No way to hear back: start it as before, unwatched, rather than not at all.
        let started = super::install::relaunch_update(&installed, old_pid, None);
        let why = match &started {
            Ok(_) => "no start report could be set up".to_owned(),
            Err(e) => format!("no start report could be set up; {e}"),
        };
        report(upd::WatchOutcome::Unwatched, &why);
        if started.is_err() {
            let _ = super::install::start_after_rollback(old_pid);
        }
        return std::process::ExitCode::FAILURE;
    };
    let old_deadline = Instant::now() + upd::OLD_EXIT_WAIT;
    let mut started_again = false;
    let reason = loop {
        let mut child = match super::install::relaunch_update(&installed, old_pid, Some(&token)) {
            Ok(child) => child,
            Err(e) => break Some((upd::StartFailure::NewFailed, e)),
        };
        let end = wait_for_start(event, HANDLE(child.as_raw_handle()), &old, old_deadline);
        let reason = match end {
            StartEnd::Confirmed => None,
            StartEnd::Exited => match child.try_wait() {
                Ok(Some(st)) if st.code() == Some(i32::from(upd::EXIT_ALREADY_RUNNING)) => {
                    // The copy it found may be the old one, which gave up waiting for it
                    // and is still quitting: once that one is gone, start the new version
                    // once more, so no copy is left running when it then quits. Another copy
                    // that still runs after that is left as it is (L-B). One measurement
                    // decides (#93 review L1).
                    let gone = old.wait_until(old_deadline);
                    // With the old copy gone, a lock that is still held belongs to another
                    // copy (e.g. one started from a download): starting the new version
                    // again would only bring that copy's window up a second time (#98).
                    // When it cannot be told, start again: that never leaves no copy. Two
                    // looks a second apart, so a lock that was only just being let go is
                    // not taken for another copy.
                    if gone && !started_again && !other_copy_holds_lock() {
                        started_again = true;
                        continue;
                    }
                    if gone {
                        report(upd::WatchOutcome::AlreadyRunning, "");
                        // SAFETY: created above.
                        let _ = unsafe { CloseHandle(event) };
                        return std::process::ExitCode::SUCCESS;
                    }
                    Some((upd::StartFailure::OldStayed, old_stayed_reason()))
                }
                Ok(Some(st)) => Some((
                    upd::StartFailure::NewFailed,
                    format!("the new version exited early ({st})"),
                )),
                _ => Some((
                    upd::StartFailure::NewFailed,
                    "the new version exited early".to_owned(),
                )),
            },
            StartEnd::TimedOut => Some((
                upd::StartFailure::NewFailed,
                format!(
                    "no start report within {} s",
                    upd::START_CONFIRM_WAIT.as_secs()
                ),
            )),
            StartEnd::OldStayed => Some((upd::StartFailure::OldStayed, old_stayed_reason())),
        };
        if reason.is_some() {
            // Ending the process releases its single-instance lock (held for the process).
            let _ = child.kill();
            let _ = child.wait();
        }
        break reason;
    };
    // SAFETY: created above.
    let _ = unsafe { CloseHandle(event) };
    let data_dir = super::paths::data_dir();
    let markers = data_dir.as_deref().and_then(|d| update_dir(d).ok());
    let Some((failure, reason)) = reason else {
        // A successful start leaves a trace for the next run, and ends the count (#98).
        report(
            upd::WatchOutcome::Started,
            if started_again {
                "after a second start"
            } else {
                ""
            },
        );
        if let (Some(d), Some(m)) = (&data_dir, &markers)
            && upd::marker_is_for(read_marker(d, upd::OLD_STAYED_MARKER), version)
        {
            let _ = fs::remove_file(m.join(upd::OLD_STAYED_MARKER));
        }
        return std::process::ExitCode::SUCCESS;
    };
    // Counted before the rollback: a copy that stays after it reads the count's outcome.
    let old_stayed = if failure == upd::StartFailure::OldStayed {
        let n = upd::next_old_stayed_count(
            data_dir
                .as_deref()
                .and_then(|d| read_marker(d, upd::OLD_STAYED_MARKER)),
            version,
        );
        if let Some(m) = &markers {
            let _ = fs::write(
                m.join(upd::OLD_STAYED_MARKER),
                upd::format_ready_marker(version, n),
            );
        }
        n
    } else {
        0
    };
    // Put the previous version back in every case, so exactly one copy runs. A version that
    // ran and failed is refused; one that never got to run (the old copy did not quit, e.g.
    // a menu or dialog was open) is tried again at a later check (#93 review L2), up to
    // MAX_OLD_STAYED times (#98).
    // A report an earlier watch left (e.g. `started` of the previous update) must not be
    // taken for this one by a copy that stays (#102 review K1).
    if let Some(m) = &markers {
        let _ = fs::remove_file(m.join(upd::WATCH_RESULT));
    }
    let rolled_back = super::install::roll_back_update();
    let (outcome, refuse) = upd::watch_failure_outcome(failure, rolled_back.is_ok(), old_stayed);
    if refuse && let (Some(d), Some(m)) = (&data_dir, &markers) {
        let _ = fs::write(
            m.join(upd::ROLLED_BACK_MARKER),
            upd::format_ready_marker(version, unix_now()),
        );
        // Not installed again by itself, so its 24-hour deadline and its count are over;
        // only the markers of this version are deleted (#98).
        for name in [READY_MARKER, upd::OLD_STAYED_MARKER] {
            if upd::marker_is_for(read_marker(d, name), version) {
                let _ = fs::remove_file(m.join(name));
            }
        }
    }
    match &rolled_back {
        Ok(()) => report(outcome, &reason),
        Err(e) => report(
            outcome,
            &format!("{reason}; putting the previous exe back failed: {e}"),
        ),
    }
    // Leave exactly one copy running (L-C, #98). After a rollback an old copy that still
    // runs stays: when it gets to its quit it finds the update undone. Only one that was
    // already quitting can still end, within OLD_QUIT_GRACE. When the rollback failed it
    // cannot stay, so it is waited for as long as it takes, whatever the failure (it quits
    // once its menu or dialog is closed; the wait ends at once when it is already gone), and
    // only then is a copy started (#102 review K2).
    let end = old.end_within(upd::old_copy_wait_after_rollback(rolled_back.is_ok()));
    if upd::start_copy_after_rollback(rolled_back.is_ok(), end) {
        let _ = super::install::start_after_rollback(old_pid);
    }
    std::process::ExitCode::FAILURE
}

/// Whether another copy holds the single-instance lock, seen twice a second apart (#98).
fn other_copy_holds_lock() -> bool {
    let held = || super::single::lock_held() == Some(true);
    held() && {
        std::thread::sleep(Duration::from_secs(1));
        held()
    }
}

/// The reason recorded when the old copy did not quit in time.
fn old_stayed_reason() -> String {
    format!(
        "the old copy did not quit within {} s",
        upd::OLD_EXIT_WAIT.as_secs()
    )
}

/// How the wait for the new version's start ended.
enum StartEnd {
    Confirmed,
    Exited,
    TimedOut,
    OldStayed,
}

/// The old copy that the watch waits for, opened once by [`super::install::watch_context`];
/// `None` when it had quit already.
struct OldCopy(Option<super::install::Handover>);

impl OldCopy {
    /// Waits until it has quit, at most until `deadline`; true when it has.
    fn wait_until(&self, deadline: Instant) -> bool {
        let Some(h) = &self.0 else {
            return true;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        // Below INFINITE (u32::MAX), so a far deadline still ends.
        h.wait_for_exit(u32::try_from(left.as_millis()).unwrap_or(u32::MAX - 1))
    }

    /// Waits until it has quit, at most `limit` (`None`: without a limit), and says how it
    /// ended (#98).
    fn end_within(&self, limit: Option<Duration>) -> upd::OldCopyEnd {
        let Some(h) = &self.0 else {
            return upd::OldCopyEnd::Exited(None);
        };
        let ms = limit.map_or(windows::Win32::System::Threading::INFINITE, |d| {
            u32::try_from(d.as_millis()).unwrap_or(u32::MAX - 1)
        });
        if h.wait_for_exit(ms) {
            upd::OldCopyEnd::Exited(h.exit_code())
        } else {
            upd::OldCopyEnd::Running
        }
    }
}

/// Waits for the old copy to quit (at most until `old_deadline`), then for the start
/// report (at most [`upd::START_CONFIRM_WAIT`]); the new process exiting ends it early.
fn wait_for_start(event: HANDLE, child: HANDLE, old: &OldCopy, old_deadline: Instant) -> StartEnd {
    use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::WaitForMultipleObjects;
    let ms = |d: Duration| u32::try_from(d.as_millis()).unwrap_or(u32::MAX);
    if let Some(h) = old.0.as_ref().map(super::install::Handover::handle) {
        let left = old_deadline.saturating_duration_since(Instant::now());
        // SAFETY: valid handles that live until after the wait.
        let r = unsafe { WaitForMultipleObjects(&[event, child, h], false, ms(left)) };
        match r.0.wrapping_sub(WAIT_OBJECT_0.0) {
            0 => return StartEnd::Confirmed,
            1 => return StartEnd::Exited,
            2 => {}
            _ if r == WAIT_TIMEOUT => return StartEnd::OldStayed,
            _ => return StartEnd::TimedOut,
        }
    }
    // SAFETY: valid handles that live until after the wait.
    let r = unsafe { WaitForMultipleObjects(&[event, child], false, ms(upd::START_CONFIRM_WAIT)) };
    match r.0.wrapping_sub(WAIT_OBJECT_0.0) {
        0 => StartEnd::Confirmed,
        1 => StartEnd::Exited,
        _ => StartEnd::TimedOut,
    }
}

/// Set when the window's event loop has started (the app was created by eframe), which
/// does not need a painted frame: a locked session may paint nothing.
static GUI_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set while the engine thread runs.
static ENGINE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called when eframe creates the app, i.e. its event loop runs.
pub fn note_gui_running() {
    GUI_RUNNING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Called by the engine thread when it starts (`true`) and ends (`false`, also on a panic).
pub fn note_engine_running(running: bool) {
    ENGINE_RUNNING.store(running, std::sync::atomic::Ordering::Relaxed);
}

/// Started with `--confirm-start` (#93 review M-1): once this process has run for
/// [`upd::START_CONFIRM_DELAY`], the window's event loop has started and the engine
/// thread runs, tells the watch that this version started completely, and then shows the
/// "updated" notification. Nothing here waits for a painted frame, so a locked session
/// confirms too. A crash or a stopped engine before then means no report, and the watch
/// rolls back.
pub fn expect_start_confirmation(
    token: String,
    updated: Option<teams_ha_link::core::toast::ToastContent>,
) {
    use std::sync::atomic::Ordering::Relaxed;
    let spawned = std::thread::Builder::new()
        .name("start-confirm".into())
        .spawn(move || {
            std::thread::sleep(upd::START_CONFIRM_DELAY);
            // The watch waits START_CONFIRM_WAIT in all; leave it some margin.
            let deadline = Instant::now() + upd::START_CONFIRM_WAIT / 2;
            while !(GUI_RUNNING.load(Relaxed) && ENGINE_RUNNING.load(Relaxed)) {
                if Instant::now() >= deadline {
                    tracing::warn!(
                        window = GUI_RUNNING.load(Relaxed),
                        engine = ENGINE_RUNNING.load(Relaxed),
                        "the app did not start completely; not reporting the start"
                    );
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            if report_start(&token)
                && let Some(content) = updated
            {
                use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
                // SAFETY: initialises COM (multithreaded) for this thread only.
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if let Err(e) = super::toast::show(&content, random_u64()) {
                    tracing::warn!(error = %e, "could not show the update toast");
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start reporting the start to the update watch");
    }
}

/// Sets the watch's event; true when it was set.
fn report_start(token: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    let Some(name) = upd::start_event_name(token) else {
        return false;
    };
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated name; the handle is closed right after use.
    match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())) } {
        Ok(h) => {
            // SAFETY: a valid event handle with EVENT_MODIFY_STATE.
            let set = unsafe {
                let set = SetEvent(h).is_ok();
                let _ = CloseHandle(h);
                set
            };
            if set {
                tracing::info!("reported a complete start to the update watch");
            } else {
                tracing::warn!("could not report the start to the update watch");
            }
            set
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not report the start to the update watch");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teams_ha_link::core::updaterequest::Refusal;

    #[test]
    fn download_names() {
        assert!(is_download_name("update-0123456789abcdef.exe"));
        assert!(is_download_name("update-0123456789ABCDEF.exe"));
        assert!(!is_download_name("update-0123.exe"));
        assert!(!is_download_name("update-0123456789abcdefg.exe"));
        assert!(!is_download_name("teams-ha-link.exe"));
        assert!(!is_download_name("update-0123456789abcdef.exe.txt"));
    }

    /// Verifies the sample files that CI signs with its own test certificate (see the
    /// `update-verify` job in `.github/workflows/ci.yml`). Run by that job with
    /// `--ignored`; the folder comes from `THL_UPDATE_SAMPLES`.
    #[test]
    #[ignore = "needs the signed samples made by the update-verify CI job"]
    fn verify_ci_samples() {
        let dir = PathBuf::from(std::env::var("THL_UPDATE_SAMPLES").expect("THL_UPDATE_SAMPLES"));
        let pin_hex = fs::read_to_string(dir.join("test-signer.sha256")).unwrap();
        let pin: [u8; 32] = teams_ha_link::core::settings::from_hex(pin_hex.trim())
            .unwrap()
            .try_into()
            .unwrap();
        let timestamped = dir.join("timestamped").exists();
        let version = Version::parse(teams_ha_link::core::APP_VERSION).unwrap();
        let policy = Policy {
            pins: vec![pin],
            timestamp_authority: None,
            machine: Arch::X64.machine(),
            load_flags: upd::EXPECTED_LOAD_FLAGS,
        };
        let open = |name: &str| {
            let path = dir.join(name);
            let bytes = fs::read(&path).unwrap();
            let copy = dir.join(format!("update-{:016x}.exe", random_u64()));
            fs::write(&copy, &bytes).unwrap();
            Download {
                file: Some(
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
                        .open(&copy)
                        .unwrap(),
                ),
                path: copy,
                expected_sha256: teams_ha_link::core::tls::fingerprint(&bytes),
            }
        };
        let check = |name: &str, policy: &Policy| {
            let dl = open(name);
            let r = verify(&dl, version, policy);
            let p = dl.path.clone();
            drop(dl);
            assert!(!p.exists(), "the download is deleted on drop");
            r
        };

        // Signed with the pinned test certificate: accepted.
        assert_eq!(check("signed.exe", &policy), Ok(()));
        // The facts Windows reports: our pin, and with a Certum timestamp when CI got one.
        let dl = open("signed.exe");
        let facts = win_verify_trust(&dl.path, dl.handle()).unwrap();
        assert_eq!(facts.signer_sha256, pin);
        if timestamped {
            assert!(facts.rfc3161, "RFC 3161 timestamp not found");
            let names = facts.timestamp_names.clone().unwrap_or_default();
            assert!(names.contains("Certum"), "timestamp names: {names}");
            let with_tsa = Policy {
                timestamp_authority: Some(upd::TIMESTAMP_AUTHORITY.into()),
                ..policy.clone()
            };
            assert_eq!(check("signed.exe", &with_tsa), Ok(()));
        }
        drop(dl);
        // The release policy (Certum pin) refuses the test signer.
        assert_eq!(
            check("signed.exe", &Policy::release(Arch::X64)),
            Err(VerifyError::SignerNotPinned)
        );
        // Not signed.
        assert!(matches!(
            check("unsigned.exe", &policy),
            Err(VerifyError::NotTrusted(_))
        ));
        // Signed by another (trusted) certificate.
        assert_eq!(
            check("other-signer.exe", &policy),
            Err(VerifyError::SignerNotPinned)
        );
        // Signed, but for another architecture.
        assert_eq!(
            check("wrong-arch.exe", &policy),
            Err(VerifyError::WrongMachine {
                found: 0xAA64,
                expected: 0x8664
            })
        );
        // Changed after signing (the hash given matches the changed file, so WinVerifyTrust
        // has to catch it).
        assert!(matches!(
            check("tampered.exe", &policy),
            Err(VerifyError::NotTrusted(_))
        ));
        // Another version than the release says.
        let other = Version(version.0, version.1, version.2.wrapping_add(1));
        let dl = open("signed.exe");
        assert_eq!(
            verify(&dl, other, &policy),
            Err(VerifyError::VersionMismatch {
                found: Some(version),
                expected: other
            })
        );
        // A wrong .sha256 stops at step 1.
        let mut dl = open("signed.exe");
        dl.expected_sha256 = [0; 32];
        assert_eq!(
            verify(&dl, version, &policy),
            Err(VerifyError::HashMismatch)
        );
    }

    /// #94: only a running updater takes Home Assistant's requests (and only then is
    /// `update_install` announced); a request reaches it as `UpdateCmd::Remote`.
    #[test]
    fn requests_from_home_assistant_reach_only_a_running_updater() {
        let status = Arc::new(Mutex::new(UpdateStatus::NotInstalled));
        let busy = Arc::new(AtomicBool::new(false));
        let off = UpdateHandle {
            tx: None,
            status: status.clone(),
            busy: busy.clone(),
        };
        assert!(off.requester().is_none());
        let (tx, rx) = mpsc::channel();
        let on = UpdateHandle {
            tx: Some(tx),
            status,
            busy: busy.clone(),
        };
        let requests = on.requester().unwrap();
        assert_eq!(requests("r1".into()), Handover::Passed);
        assert_eq!(rx.try_recv(), Ok(UpdateCmd::Remote("r1".into())));
        assert!(busy.load(AtomicOrdering::SeqCst), "r1 claimed the flag");
        // Busy: answered at once, nothing queued (#103 review B1).
        assert_eq!(requests("r2".into()), Handover::Busy);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        // The updater answered r1 and gave the claim back.
        busy.store(false, AtomicOrdering::SeqCst);
        drop(rx);
        assert_eq!(
            requests("r3".into()),
            Handover::Gone,
            "the updater thread is gone"
        );
        assert!(
            !busy.load(AtomicOrdering::SeqCst),
            "a request that was not passed gives the claim back"
        );
    }

    /// #104: two requests handed over back to back, before the updater thread runs: the
    /// first is passed, the second is `busy` at once and not queued behind it.
    #[test]
    fn a_second_request_before_the_driver_runs_is_busy() {
        let busy = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        assert_eq!(hand_over(&tx, &busy, "r1".into()), Handover::Passed);
        assert_eq!(hand_over(&tx, &busy, "r2".into()), Handover::Busy);
        assert_eq!(rx.try_recv(), Ok(UpdateCmd::Remote("r1".into())));
        assert_eq!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Empty),
            "r2 was not queued"
        );
        assert!(busy.load(AtomicOrdering::SeqCst), "r1 is not answered yet");
    }

    /// #104: every way the updater thread answers a passed request gives the claim back,
    /// so the next request is passed again: the `failed` answer within GitHub's rate-limit
    /// wait (which skips the state machine), `disabled`, `waiting`, and `busy` from a
    /// state machine that is not idle. (The paths with a check need the network; the
    /// blocking steps are covered by `a_request_while_the_driver_works_is_busy_at_once`.)
    #[test]
    fn every_answer_to_a_request_clears_the_busy_flag() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = {
            let seen = seen.clone();
            Box::new(move |a: RemoteAnswer| seen.lock().unwrap().push(a))
        };
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let mut d = test_driver(UpdateMode::Ask, answer, busy.clone(), tx.clone());
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        let now = Instant::now();
        // Passes a request as the engine does, and lets the driver take it as `run` does.
        let mut ask = |d: &mut Driver, id: &str| {
            assert_eq!(hand_over(&tx, &busy, id.into()), Handover::Passed);
            assert_eq!(
                hand_over(&tx, &busy, "extra".into()),
                Handover::Busy,
                "busy until {id} is answered"
            );
            let Ok(UpdateCmd::Remote(got)) = rx.try_recv() else {
                panic!("{id} was not passed");
            };
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
            assert_eq!(d.request(got, now, &mut throttle), None, "no check ran");
            assert!(
                !busy.load(AtomicOrdering::SeqCst),
                "the flag is clear after {id}"
            );
        };
        // Within the rate-limit wait: `failed` at once, without the state machine.
        d.rate_limited_until = Some(now + Duration::from_secs(60));
        ask(&mut d, "r1");
        d.rate_limited_until = None;
        // `off`: `disabled`.
        d.updater.set_mode(UpdateMode::Off);
        ask(&mut d, "r2");
        // A verified update waits for a quiet moment: `waiting`.
        d.updater.set_mode(UpdateMode::Auto);
        let r = Release {
            version: Version(99, 0, 0),
            summary: "s".into(),
            exe_size: 1,
        };
        d.updater.handle(Event::Check { manual: false });
        d.updater.handle(Event::Checked(Some(r.clone())));
        d.updater.handle(Event::Downloaded);
        d.updater.handle(Event::Verified);
        assert_eq!(d.updater.phase(), &Phase::Waiting(r.clone()));
        ask(&mut d, "r3");
        // A state machine that is not idle (here verifying): `busy` from there.
        d.updater = Updater::new(
            Version::parse(teams_ha_link::core::APP_VERSION).unwrap(),
            UpdateMode::Auto,
        );
        d.updater.handle(Event::Check { manual: false });
        d.updater.handle(Event::Checked(Some(r.clone())));
        d.updater.handle(Event::Downloaded);
        assert_eq!(d.updater.phase(), &Phase::Verifying(r.clone()));
        ask(&mut d, "r4");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                RemoteAnswer::new("r1", RemoteResult::Failed),
                RemoteAnswer::new("r2", RemoteResult::Disabled),
                RemoteAnswer::new("r3", RemoteResult::Waiting(r.version)),
                RemoteAnswer::new("r4", RemoteResult::Refused(Refusal::Busy)),
            ]
        );
    }

    /// A driver for tests: nothing on disk, no network until an action asks for it.
    fn test_driver(
        mode: UpdateMode,
        answer: Box<dyn Fn(RemoteAnswer) + Send>,
        busy: Arc<AtomicBool>,
        tx: mpsc::Sender<UpdateCmd>,
    ) -> Driver {
        let running = Version::parse(teams_ha_link::core::APP_VERSION).unwrap();
        Driver {
            updater: Updater::new(running, mode),
            arch: Arch::X64,
            policy: Policy::release(Arch::X64),
            pending: None,
            gate: QuietGate::default(),
            ready_since: 0,
            status: Arc::new(Mutex::new(UpdateStatus::Idle)),
            tx,
            rx: None,
            busy,
            rate_limited_until: None,
            init: UpdaterInit {
                data_dir: std::env::temp_dir().join(format!("thl-driver-{:016x}", random_u64())),
                current_exe: PathBuf::new(),
                mode,
                lang: Lang::En,
                shared: Arc::new(Shared::default()),
                quit: Box::new(|| {}),
                changed: Box::new(|| {}),
                answer,
            },
        }
    }

    /// #103 review B1, through the real driver: while it runs a blocking step (here a
    /// verification, the one step that needs no network), a second request from Home
    /// Assistant is answered `busy` at once and never queued; the first request gets its
    /// one final answer; once the driver waits again, requests are passed on.
    #[test]
    fn a_request_while_the_driver_works_is_busy_at_once() {
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = {
            let (seen, busy, tx) = (seen.clone(), busy.clone(), tx.clone());
            Box::new(move |a: RemoteAnswer| {
                // Home Assistant sends its next request while the driver is still at work.
                let second = hand_over(&tx, &busy, "r2".into());
                seen.lock().unwrap().push((a, second));
            })
        };
        let mut d = test_driver(UpdateMode::Auto, answer, busy.clone(), tx.clone());
        let r = Release {
            version: Version(99, 0, 0),
            summary: "s".into(),
            exe_size: 1,
        };
        // Request r1 started a check that found r and downloaded it; now it is verified.
        d.updater.handle(Event::Remote { id: "r1".into() });
        d.updater.handle(Event::Checked(Some(r.clone())));
        d.updater.handle(Event::Downloaded);
        assert_eq!(d.updater.phase(), &Phase::Verifying(r.clone()));
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        // No download is pending, so the verification fails: r1 is answered `failed`.
        d.run_actions(vec![Action::StartVerify(r)], &mut None, &mut throttle);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                RemoteAnswer::new("r1", RemoteResult::Failed),
                Handover::Busy
            )]
        );
        assert_eq!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Empty),
            "the busy request was not queued"
        );
        assert!(!busy.load(AtomicOrdering::SeqCst));
        assert_eq!(hand_over(&tx, &busy, "r3".into()), Handover::Passed);
        assert_eq!(rx.try_recv(), Ok(UpdateCmd::Remote("r3".into())));
    }

    /// #105 review N3: a blocking step while a passed request already holds the claim
    /// leaves the flag set afterwards: only `Driver::request` gives that claim back, after
    /// the request's answer.
    #[test]
    fn a_blocking_step_keeps_a_claim_it_did_not_take() {
        let (tx, _rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(UpdateMode::Auto, Box::new(|_| {}), busy.clone(), tx.clone());
        assert_eq!(hand_over(&tx, &busy, "r1".into()), Handover::Passed);
        let r = Release {
            version: Version(99, 0, 0),
            summary: "s".into(),
            exe_size: 1,
        };
        d.updater.handle(Event::Check { manual: false });
        d.updater.handle(Event::Checked(Some(r.clone())));
        d.updater.handle(Event::Downloaded);
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        d.run_actions(vec![Action::StartVerify(r)], &mut None, &mut throttle);
        assert!(
            busy.load(AtomicOrdering::SeqCst),
            "r1's claim stays until r1 is answered"
        );
        assert_eq!(hand_over(&tx, &busy, "r2".into()), Handover::Busy);
    }

    /// #105 review K1: a panic in the updater thread, inside a request or inside a blocking
    /// step it started itself, does not leave the flag set; with the thread gone, the next
    /// request is answered `Gone` instead of `busy` for good.
    #[test]
    fn a_panic_in_the_driver_gives_the_claim_back() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let r = Release {
            version: Version(99, 0, 0),
            summary: "s".into(),
            exe_size: 1,
        };
        // Inside a request: the answer panics.
        let (tx, rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(
            UpdateMode::Off,
            Box::new(|_| panic!("test: answer panics")),
            busy.clone(),
            tx.clone(),
        );
        assert_eq!(hand_over(&tx, &busy, "r1".into()), Handover::Passed);
        let _ = rx.try_recv();
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        let now = Instant::now();
        assert!(
            catch_unwind(AssertUnwindSafe(|| d.request(
                "r1".into(),
                now,
                &mut throttle
            )))
            .is_err()
        );
        assert!(
            busy.load(AtomicOrdering::SeqCst),
            "left to the end of the thread (#112)"
        );
        drop((d, rx));
        assert!(
            !busy.load(AtomicOrdering::SeqCst),
            "cleared when the driver ends"
        );
        assert_eq!(hand_over(&tx, &busy, "r2".into()), Handover::Gone);

        // Inside a blocking step the driver claimed itself: the verification's answer panics.
        let (tx, _rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(
            UpdateMode::Auto,
            Box::new(|_| panic!("test: answer panics")),
            busy.clone(),
            tx,
        );
        d.updater.handle(Event::Remote { id: "r3".into() });
        d.updater.handle(Event::Checked(Some(r.clone())));
        d.updater.handle(Event::Downloaded);
        let mut throttle = LogThrottle::new(upd::CHECK_INTERVAL);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                d.run_actions(vec![Action::StartVerify(r)], &mut None, &mut throttle);
            }))
            .is_err()
        );
        assert!(
            busy.load(AtomicOrdering::SeqCst),
            "left to the end of the thread (#112)"
        );
        drop(d);
        assert!(
            !busy.load(AtomicOrdering::SeqCst),
            "cleared when the driver ends"
        );
    }

    /// #112 point 1: the thread's end closes the channel before it frees the flag, also
    /// when a [`BusyClaim`] is unwound on the way. A request in between would be passed to
    /// a thread that stops: never answered, and the flag set for good. Another thread
    /// keeps asking during the whole end: once the flag is free, its request finds the
    /// thread gone, never `Passed`, and the flag does not stay set.
    #[test]
    fn at_the_thread_end_a_request_finds_the_thread_gone() {
        let (tx, rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(
            UpdateMode::Off,
            Box::new(|_| panic!("test: answer panics")),
            busy.clone(),
            tx.clone(),
        );
        d.rx = Some(rx);
        // The request that ends the thread: its answer (`disabled`) panics in `request`,
        // with its claim held.
        assert_eq!(hand_over(&tx, &busy, "r1".into()), Handover::Passed);
        let probe = {
            let (tx, busy) = (tx.clone(), busy.clone());
            // Bounded, so a regression (the flag never freed) fails instead of hanging.
            let deadline = Instant::now() + Duration::from_secs(5);
            std::thread::spawn(move || {
                loop {
                    match hand_over(&tx, &busy, "r2".into()) {
                        Handover::Busy if Instant::now() >= deadline => {
                            panic!("the flag was still set 5 s after the thread's end began")
                        }
                        Handover::Busy => std::hint::spin_loop(),
                        other => return other,
                    }
                }
            })
        };
        let updater = std::thread::spawn(move || d.run());
        assert!(updater.join().is_err(), "the thread ended by the panic");
        assert_eq!(probe.join().unwrap(), Handover::Gone);
        assert!(
            !busy.load(AtomicOrdering::SeqCst),
            "the flag does not stay set"
        );
    }

    /// #107 point 1: a request from Home Assistant claims the flag while the driver works
    /// on a step that is not a request (here the end of an undone install), and exactly
    /// that step panics. No `BusyClaim` holds that claim; the end of the thread (the
    /// driver dropped while unwinding) gives it back, and the next request finds the
    /// thread gone instead of `busy` for good.
    #[test]
    fn a_panic_in_a_step_that_is_not_a_request_gives_the_claim_back() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let (tx, rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(UpdateMode::Auto, Box::new(|_| {}), busy.clone(), tx.clone());
        d.init.changed = Box::new(|| panic!("test: the step panics"));
        // The request comes in while the driver is at work: the flag is claimed, the
        // request waits in the channel.
        assert_eq!(hand_over(&tx, &busy, "r1".into()), Handover::Passed);
        assert!(busy.load(AtomicOrdering::SeqCst));
        // The thread's end: the driver is moved into the step and dropped by the panic.
        assert!(catch_unwind(AssertUnwindSafe(move || d.after_undone(None))).is_err());
        assert!(
            !busy.load(AtomicOrdering::SeqCst),
            "cleared when the driver ends"
        );
        drop(rx);
        assert_eq!(hand_over(&tx, &busy, "r2".into()), Handover::Gone);
    }

    /// #103 review K2: while GitHub's rate limit asks to wait, a request that would start a
    /// check is answered `failed` at once, without a check; `off` is still `disabled`.
    #[test]
    fn a_request_within_the_rate_limit_wait_fails_without_a_check() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = {
            let seen = seen.clone();
            Box::new(move |a: RemoteAnswer| seen.lock().unwrap().push(a))
        };
        let (tx, _rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut d = test_driver(UpdateMode::Ask, answer, busy, tx);
        let now = Instant::now();
        d.rate_limited_until = Some(now + Duration::from_secs(60));
        assert_eq!(d.remote("r1".into(), now), None);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![RemoteAnswer::new("r1", RemoteResult::Failed)]
        );
        assert_eq!(d.updater.phase(), &Phase::Idle, "no check started");
        // After the wait: the state machine takes it (and would check).
        assert_eq!(
            d.remote("r2".into(), now + Duration::from_secs(60)),
            Some(Event::Remote { id: "r2".into() })
        );
        // Without a wait, too.
        d.rate_limited_until = None;
        assert_eq!(
            d.remote("r3".into(), now),
            Some(Event::Remote { id: "r3".into() })
        );
        // `off` is answered `disabled` by the state machine, also within the wait.
        d.rate_limited_until = Some(now + Duration::from_secs(60));
        d.updater.set_mode(UpdateMode::Off);
        assert_eq!(
            d.remote("r4".into(), now),
            Some(Event::Remote { id: "r4".into() })
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// A copy whose update was undone only takes the watch report of that update: a stale
    /// `started` or a report about another version stays on disk for the next start; a
    /// start (no version given) takes any report (#102 review K1, N2).
    #[test]
    fn an_undone_update_takes_only_its_own_report() {
        let data = std::env::temp_dir().join(format!("thl-report-{:016x}", random_u64()));
        let dir = update_dir(&data).unwrap();
        let init = UpdaterInit {
            data_dir: data.clone(),
            current_exe: PathBuf::new(),
            mode: UpdateMode::Auto,
            lang: Lang::En,
            shared: Arc::new(Shared::default()),
            quit: Box::new(|| {}),
            changed: Box::new(|| {}),
            answer: Box::new(|_| {}),
        };
        let status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let v = Version(0, 3, 0);
        let file = dir.join(upd::WATCH_RESULT);
        let write = |version, outcome| {
            fs::write(&file, upd::format_watch_result(version, 1, outcome, "why")).unwrap();
        };
        // Only outcomes without a notification, so the test shows no toast.
        write(v, upd::WatchOutcome::Started);
        assert!(!report_watch_result(&init, &status, Some(v)));
        assert!(file.exists(), "a stale started report stays");
        write(Version(0, 2, 9), upd::WatchOutcome::OldStayed);
        assert!(!report_watch_result(&init, &status, Some(v)));
        assert!(file.exists(), "another version's report stays");
        write(v, upd::WatchOutcome::OldStayed);
        assert!(report_watch_result(&init, &status, Some(v)));
        assert!(!file.exists(), "this update's report is taken");
        assert!(
            !report_watch_result(&init, &status, Some(v)),
            "nothing left"
        );
        write(v, upd::WatchOutcome::Started);
        assert!(report_watch_result(&init, &status, None));
        assert!(!file.exists(), "a start takes any report");
        assert_eq!(*status.lock().unwrap(), UpdateStatus::Idle);
        let _ = fs::remove_dir_all(&data);
    }

    /// The download folder refuses to be a link, and stale downloads are removed, but
    /// nothing else in the folder.
    #[test]
    fn stale_downloads_are_removed() {
        let data = std::env::temp_dir().join(format!("thl-update-{:016x}", random_u64()));
        let dir = update_dir(&data).unwrap();
        fs::write(dir.join("update-0123456789abcdef.exe"), b"x").unwrap();
        fs::write(dir.join("keep.txt"), b"x").unwrap();
        remove_stale_downloads(&data);
        assert!(!dir.join("update-0123456789abcdef.exe").exists());
        assert!(dir.join("keep.txt").exists());
        let _ = fs::remove_dir_all(&data);
    }
}
