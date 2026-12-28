//! Auto-updater (#2): the platform-independent parts.
//!
//! Everything that decides what is trusted lives here, so it is unit-tested on every
//! platform: the parser of the GitHub API answer, the `.sha256` parser, the version compare,
//! the redirect host allowlist, the PE checks (Machine, `DependentLoadFlags`), the order of
//! the verification steps, the check schedule with its back-off, and the update state
//! machine. The Windows side (`win::update`) only fetches bytes and asks Windows about the
//! signature.
//!
//! Security notes (issue #2):
//! * No path, URL or file name comes from outside. The only value taken from the GitHub API
//!   is the version (strict `vX.Y.Z`); the download URLs are built from it and from fixed
//!   asset names.
//! * Redirects are followed by hand, only over HTTPS and only to [`ALLOWED_HOSTS`].
//! * Downloads are capped at [`MAX_EXE_BYTES`].

use std::fmt;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::i18n::{Lang, T};
pub use super::install::Version;
pub use super::settings::UpdateMode;
use super::signals::{Derived, Tri};
use super::updaterequest::{Refusal, RemoteAnswer, RemoteResult};

/// The only URL the update check asks.
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/mhoogenbosch/teams-ha-link/releases/latest";
/// Where the release assets are downloaded from; the version tag and the asset name follow.
pub const DOWNLOAD_BASE: &str = "https://github.com/mhoogenbosch/teams-ha-link/releases/download/";
/// Hosts a request or a redirect may go to (issue #2, section 2). Nothing else.
///
/// Issue #2 named `objects.githubusercontent.com` as the asset host. GitHub now redirects
/// release downloads to `release-assets.githubusercontent.com` instead (checked
/// 2026-12-23), so that host is on the list too; without it every download is refused.
/// Both are GitHub's own download hosts, matched exactly; the file is verified after the
/// download either way.
pub const ALLOWED_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// Largest exe that is downloaded (the app is about 13 MB).
pub const MAX_EXE_BYTES: u64 = 64 * 1024 * 1024;
/// Largest API answer that is read (a release answer is a few KB).
pub const MAX_API_BYTES: usize = 1024 * 1024;
/// Largest `.sha256` file that is read (one line of about 90 bytes).
pub const MAX_SHA256_BYTES: usize = 256;
/// Most redirects followed for one download.
pub const MAX_REDIRECTS: usize = 5;
/// Longest URL accepted (a signed asset URL is under 1 KB).
pub const MAX_URL_LEN: usize = 4096;
/// Most characters of the release summary shown to the user.
pub const SUMMARY_MAX_CHARS: usize = 280;
/// Most assets a release may list.
const MAX_ASSETS: usize = 64;

/// The generic User-Agent of every request: the app name and version, nothing about the
/// user or the PC.
pub fn user_agent() -> String {
    format!("TeamsHaLink/{}", super::APP_VERSION)
}

// ------------------------------------------------------------------------------ versions

/// Parses a release tag strictly: `v` + `MAJOR.MINOR.PATCH`, each part 1–5 decimal digits
/// without a leading zero and at most 65535. Pre-release and build parts are refused: only
/// a plain release version is ever offered.
pub fn parse_tag(tag: &str) -> Option<Version> {
    let core = tag.strip_prefix('v')?;
    let mut parts = core.split('.');
    let mut next = || -> Option<u16> {
        let p = parts.next()?;
        let ok = (1..=5).contains(&p.len())
            && p.bytes().all(|b| b.is_ascii_digit())
            && (p == "0" || !p.starts_with('0'));
        if ok { p.parse().ok() } else { None }
    };
    let v = Version(next()?, next()?, next()?);
    parts.next().is_none().then_some(v)
}

/// Whether `candidate` may be offered while `running` runs: only a strictly higher version,
/// never the same one or a downgrade.
pub fn is_upgrade(running: Version, candidate: Version) -> bool {
    candidate > running
}

// ------------------------------------------------------------------------------ assets

/// The architecture of this build, which picks the asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    /// The architecture this binary was built for, if releases exist for it.
    pub fn current() -> Option<Self> {
        match std::env::consts::ARCH {
            "x86_64" => Some(Self::X64),
            "aarch64" => Some(Self::Arm64),
            _ => None,
        }
    }

    /// File name of the release asset.
    pub fn asset_name(self) -> &'static str {
        match self {
            Self::X64 => "teams-ha-link-x64.exe",
            Self::Arm64 => "teams-ha-link-arm64.exe",
        }
    }

    /// File name of the matching checksum asset.
    pub fn sha256_name(self) -> &'static str {
        match self {
            Self::X64 => "teams-ha-link-x64.exe.sha256",
            Self::Arm64 => "teams-ha-link-arm64.exe.sha256",
        }
    }

    /// `IMAGE_FILE_MACHINE_*` the exe must have.
    pub fn machine(self) -> u16 {
        match self {
            Self::X64 => 0x8664,
            Self::Arm64 => 0xAA64,
        }
    }
}

/// The download URL of a release asset, built from the version and a fixed name.
pub fn asset_url(version: Version, name: &str) -> String {
    format!("{DOWNLOAD_BASE}v{version}/{name}")
}

// ------------------------------------------------------------------------------ API answer

/// A release that may be offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Plain-text summary of the changes, at most [`SUMMARY_MAX_CHARS`] characters.
    pub summary: String,
    /// The exe asset's size as the API reports it (at most [`MAX_EXE_BYTES`]).
    pub exe_size: u64,
}

/// Why an API answer is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseError {
    TooLarge,
    Malformed,
    Draft,
    Prerelease,
    NotPublished,
    /// The release is not immutable: its assets could still be replaced after publishing.
    NotImmutable,
    BadTag,
    MissingAsset(&'static str),
    AssetTooLarge,
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("the release answer is too large"),
            Self::Malformed => f.write_str("the release answer is not valid"),
            Self::Draft => f.write_str("the release is a draft"),
            Self::Prerelease => f.write_str("the release is a pre-release"),
            Self::NotPublished => f.write_str("the release is not published"),
            Self::NotImmutable => f.write_str("the release is not immutable"),
            Self::BadTag => f.write_str("the release tag is not a plain version"),
            Self::MissingAsset(name) => write!(f, "the release has no uploaded {name}"),
            Self::AssetTooLarge => f.write_str("the release asset is too large"),
        }
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    immutable: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    state: String,
}

/// Parses the answer of [`LATEST_RELEASE_URL`]. Only a published release that is neither a
/// draft nor a pre-release, with a strict `vX.Y.Z` tag and both assets for `arch` uploaded,
/// is returned. Whether it is newer is decided by the caller ([`is_upgrade`]).
pub fn parse_release(json: &[u8], arch: Arch) -> Result<Release, ReleaseError> {
    if json.len() > MAX_API_BYTES {
        return Err(ReleaseError::TooLarge);
    }
    let r: ApiRelease = serde_json::from_slice(json).map_err(|_| ReleaseError::Malformed)?;
    if r.draft {
        return Err(ReleaseError::Draft);
    }
    if r.prerelease {
        return Err(ReleaseError::Prerelease);
    }
    if r.published_at.as_deref().is_none_or(str::is_empty) {
        return Err(ReleaseError::NotPublished);
    }
    // The project publishes immutable releases (#93 review): a release whose assets could
    // still be swapped is not used.
    if !r.immutable {
        return Err(ReleaseError::NotImmutable);
    }
    let version = parse_tag(&r.tag_name).ok_or(ReleaseError::BadTag)?;
    if r.assets.len() > MAX_ASSETS {
        return Err(ReleaseError::Malformed);
    }
    let uploaded = |name: &'static str| {
        r.assets
            .iter()
            .find(|a| a.name == name && a.state == "uploaded")
            .ok_or(ReleaseError::MissingAsset(name))
    };
    let exe = uploaded(arch.asset_name())?;
    uploaded(arch.sha256_name())?;
    if exe.size == 0 || exe.size > MAX_EXE_BYTES {
        return Err(ReleaseError::AssetTooLarge);
    }
    Ok(Release {
        version,
        summary: release_summary(r.body.as_deref().unwrap_or_default()),
        exe_size: exe.size,
    })
}

/// The changelog summary from the release notes, as plain text: the "In short:" line when
/// there is one (the release workflow writes it first), else the first paragraph. Markdown
/// marks and control characters are removed, whitespace is folded, and the text is cut to
/// [`SUMMARY_MAX_CHARS`] characters. The toast escapes it again (`toast::xml_escape`).
pub fn release_summary(body: &str) -> String {
    // Only the start of the notes matters; never walk a huge body.
    let head: String = body.chars().take(8 * 1024).collect();
    let in_short = head.lines().find_map(|l| {
        let t = l.trim().trim_start_matches(['*', '_']).trim_start();
        t.strip_prefix("In short:")
            .map(|rest| rest.trim_start_matches(['*', '_']).trim().to_owned())
    });
    let text = in_short.unwrap_or_else(|| {
        head.split("\n\n")
            .map(str::trim)
            .find(|p| !p.is_empty() && !p.starts_with('#'))
            .unwrap_or_default()
            .to_owned()
    });
    let plain: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '<' | '>' | '[' | ']'))
        .collect();
    let folded = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= SUMMARY_MAX_CHARS {
        return folded;
    }
    let mut cut: String = folded.chars().take(SUMMARY_MAX_CHARS - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

// ------------------------------------------------------------------------------ .sha256

/// Parses a `.sha256` asset in exactly the format of `release.yml` and the signing script:
/// 64 lowercase hex digits, two spaces, the asset name, one line feed. Anything else
/// (another name, upper case, CRLF, a second line, extra bytes) is refused.
pub fn parse_sha256_file(data: &[u8], expected_name: &str) -> Option<[u8; 32]> {
    if data.len() > MAX_SHA256_BYTES {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let line = text.strip_suffix('\n')?;
    let (hex, name) = line.split_once("  ")?;
    if name != expected_name
        || hex.len() != 64
        || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let bytes = super::settings::from_hex(hex)?;
    bytes.try_into().ok()
}

// ------------------------------------------------------------------------------ URLs

/// An HTTPS URL taken apart for the HTTP client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpsUrl {
    /// Lower-case host name.
    pub host: String,
    /// Path and query, starting with `/` (the fragment is dropped).
    pub path: String,
}

/// Parses an absolute `https://` URL: no user info, no port other than 443, a plain DNS
/// host name, no spaces or control characters, at most [`MAX_URL_LEN`] bytes. Relative
/// URLs and other schemes are refused.
pub fn parse_https_url(url: &str) -> Option<HttpsUrl> {
    if url.len() > MAX_URL_LEN || url.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    let scheme_end = url.find("://")?;
    if !url[..scheme_end].eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = &url[scheme_end + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains(['@', '\\', '[', ']']) {
        return None;
    }
    let host = match authority.rsplit_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => authority,
    };
    let host = host.to_ascii_lowercase();
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if !host_ok {
        return None;
    }
    let tail = tail.split('#').next().unwrap_or_default();
    let path = if tail.starts_with('/') {
        tail.to_owned()
    } else {
        format!("/{tail}")
    };
    Some(HttpsUrl { host, path })
}

/// Whether a host is on the allowlist (exact match, not a suffix).
pub fn host_allowed(host: &str) -> bool {
    ALLOWED_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// A URL the client may request: a valid HTTPS URL on an allowed host.
pub fn allowed_url(url: &str) -> Option<HttpsUrl> {
    parse_https_url(url).filter(|u| host_allowed(&u.host))
}

// ------------------------------------------------------------------------------ PE checks

/// `LOAD_LIBRARY_SEARCH_SYSTEM32`, set by `/DEPENDENTLOADFLAG:0x800` (see `scripts/codesign`).
pub const EXPECTED_LOAD_FLAGS: u16 = 0x800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PeLayout {
    machine: u16,
    pe64: bool,
    directories: usize,
    sections: usize,
    section_count: usize,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// The header positions of a PE image (same reading as `Get-PeLayout` in
/// `scripts/codesign/CodeSigning.ps1`).
fn pe_layout(b: &[u8]) -> Option<PeLayout> {
    if b.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(b, 0x3C)? as usize;
    if u32_at(b, pe)? != 0x0000_4550 {
        return None;
    }
    let machine = u16_at(b, pe + 4)?;
    let section_count = usize::from(u16_at(b, pe + 6)?);
    let optional_size = usize::from(u16_at(b, pe + 20)?);
    let optional = pe + 24;
    let (pe64, directories) = match u16_at(b, optional)? {
        0x10B => (false, optional + 96),
        0x20B => (true, optional + 112),
        _ => return None,
    };
    Some(PeLayout {
        machine,
        pe64,
        directories,
        sections: optional + optional_size,
        section_count,
    })
}

/// The `Machine` field of a PE file, or `None` when it is not a PE file.
pub fn pe_machine(b: &[u8]) -> Option<u16> {
    pe_layout(b).map(|l| l.machine)
}

/// `DependentLoadFlags` from the load configuration of a PE file: 0 when there is no load
/// configuration or it predates the field; `None` when the file is not a valid PE file or
/// the load configuration lies outside it (same rules as `Get-DependentLoadFlag`).
pub fn pe_dependent_load_flags(b: &[u8]) -> Option<u16> {
    let l = pe_layout(b)?;
    let at = l.directories + 8 * 10; // IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG
    let rva = u32_at(b, at)?;
    if rva == 0 {
        return Some(0);
    }
    let section = (0..l.section_count.min(96)).find_map(|i| {
        let s = l.sections + 40 * i;
        let vsize = u32_at(b, s + 8)?;
        let va = u32_at(b, s + 12)?;
        let raw_size = u32_at(b, s + 16)?;
        let raw_ptr = u32_at(b, s + 20)?;
        let span = u64::from(vsize.max(raw_size));
        (u64::from(rva) >= u64::from(va) && u64::from(rva) < u64::from(va) + span)
            .then_some((va, raw_ptr))
    })?;
    let offset = usize::try_from(u64::from(section.1) + u64::from(rva - section.0)).ok()?;
    let field = if l.pe64 { 0x4E } else { 0x36 };
    let size = u32_at(b, offset)? as usize;
    if size < field + 2 {
        return Some(0);
    }
    u16_at(b, offset + field)
}

// ------------------------------------------------------------------------------ verification

/// SHA-256 fingerprints of the signer certificates an update may be signed with.
///
/// One entry per certificate in `docs/codesign/*.pem` (a unit test keeps both in step).
/// Certificate renewal (decision #2, 23-12-2026): the release *before* the one signed with a
/// new certificate already carries the new pin here, so an app that updates in between
/// accepts both. See `docs/CODESIGNING.md`, "Pin list in the app".
pub const SIGNER_PINS: &[[u8; 32]] = &[
    // certum-2026.pem: CN=Open Source Developer Bernardus M. Hoogenbosch, valid to 2027-12-20.
    [
        0x57, 0x52, 0xD1, 0x3A, 0xA6, 0xA8, 0x92, 0xF2, 0xB9, 0x71, 0x77, 0x9B, 0xB8, 0x2B, 0x5B,
        0x16, 0xE8, 0xA5, 0x5F, 0x83, 0x6D, 0x6C, 0xA2, 0xD4, 0xD7, 0x9B, 0x7E, 0xCF, 0x44, 0x38,
        0x99, 0x0B,
    ],
];

/// The timestamp authority's certificate (subject or issuer) must name this, as in
/// `Assert-PinnedSignature`.
pub const TIMESTAMP_AUTHORITY: &str = "Certum";

/// Whether a `WinVerifyTrust` result means only that revocation could not be checked
/// (`CRYPT_E_NO_REVOCATION_CHECK`, `CRYPT_E_REVOCATION_OFFLINE`, `CERT_E_REVOCATION_FAILURE`):
/// then the signature is checked again without revocation ("where possible", issue #2).
/// A revoked certificate (`CERT_E_REVOKED`, `CRYPT_E_REVOKED`) is never one of these.
pub fn revocation_unavailable(code: u32) -> bool {
    matches!(code, 0x8009_2012 | 0x8009_2013 | 0x800B_010E)
}

/// What a downloaded exe must satisfy besides the hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    /// Accepted signer certificate SHA-256 fingerprints.
    pub pins: Vec<[u8; 32]>,
    /// The RFC 3161 timestamp's authority must contain this text. `None` only in tests with
    /// a self-made certificate, which have no Certum timestamp.
    pub timestamp_authority: Option<String>,
    /// `IMAGE_FILE_MACHINE_*` of this PC's architecture.
    pub machine: u16,
    /// `DependentLoadFlags` the exe must have.
    pub load_flags: u16,
}

impl Policy {
    /// The policy for a real update on this architecture.
    pub fn release(arch: Arch) -> Self {
        Self {
            pins: SIGNER_PINS.to_vec(),
            timestamp_authority: Some(TIMESTAMP_AUTHORITY.to_owned()),
            machine: arch.machine(),
            load_flags: EXPECTED_LOAD_FLAGS,
        }
    }
}

/// What Windows reported about a valid Authenticode signature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignerFacts {
    /// SHA-256 of the signer's certificate.
    pub signer_sha256: [u8; 32],
    /// The signature carries an RFC 3161 timestamp (`szOID_RFC3161_counterSign`).
    pub rfc3161: bool,
    /// Subject and issuer of the timestamp certificate, if there is one.
    pub timestamp_names: Option<String>,
}

/// The steps of the verification, in the order they run (issue #2, section 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyStep {
    /// SHA-256 of the file equals the `.sha256` asset.
    Hash,
    /// `WinVerifyTrust` accepts the Authenticode signature.
    Trust,
    /// Pinned signer, RFC 3161 timestamp, PE Machine and `DependentLoadFlags`.
    Signer,
    /// The version resource equals the release version.
    Version,
}

/// Why a download is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    HashMismatch,
    NotTrusted(String),
    SignerNotPinned,
    NoTimestamp,
    TimestampAuthority,
    NotPe,
    WrongMachine {
        found: u16,
        expected: u16,
    },
    LoadFlags(u16),
    VersionMismatch {
        found: Option<Version>,
        expected: Version,
    },
    /// The version resource does not name the product "Teams HA Link".
    WrongProduct(Option<String>),
}

impl VerifyError {
    /// The step that refused the file.
    pub fn step(&self) -> VerifyStep {
        match self {
            Self::HashMismatch => VerifyStep::Hash,
            Self::NotTrusted(_) => VerifyStep::Trust,
            Self::VersionMismatch { .. } | Self::WrongProduct(_) => VerifyStep::Version,
            _ => VerifyStep::Signer,
        }
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashMismatch => f.write_str("the SHA-256 does not match the .sha256 file"),
            Self::NotTrusted(e) => write!(f, "the signature is not valid ({e})"),
            Self::SignerNotPinned => {
                f.write_str("the file is not signed with the pinned certificate")
            }
            Self::NoTimestamp => f.write_str("the signature has no RFC 3161 timestamp"),
            Self::TimestampAuthority => {
                write!(f, "the timestamp is not from {TIMESTAMP_AUTHORITY}")
            }
            Self::NotPe => f.write_str("the file is not a valid Windows program"),
            Self::WrongMachine { found, expected } => write!(
                f,
                "the program is for another architecture (Machine 0x{found:04X}, expected 0x{expected:04X})"
            ),
            Self::LoadFlags(v) => write!(f, "DependentLoadFlags is 0x{v:X}, expected 0x800"),
            Self::VersionMismatch { found, expected } => match found {
                Some(v) => write!(f, "the file says version {v}, the release is {expected}"),
                None => write!(
                    f,
                    "the file has no readable version, the release is {expected}"
                ),
            },
            Self::WrongProduct(found) => write!(
                f,
                "the file's product name is {found:?}, expected {:?}",
                super::install::PRODUCT_NAME
            ),
        }
    }
}

/// The Windows calls of the verification, behind a trait so the order is tested anywhere.
pub trait Checks {
    /// Step 2: `WinVerifyTrust`; on success also what it says about the signer (step 3).
    fn trust(&mut self) -> Result<SignerFacts, String>;
    /// Step 4: the file version from the version resource.
    fn file_version(&mut self) -> Option<Version>;
    /// Step 4: the `ProductName` from the version resource.
    fn product_name(&mut self) -> Option<String>;
}

/// Verifies a downloaded exe in the order of issue #2 and stops at the first failure.
/// `bytes` is the file's content as it is on disk (read through the handle that keeps
/// others from writing to it).
pub fn verify(
    bytes: &[u8],
    expected_sha256: &[u8; 32],
    version: Version,
    policy: &Policy,
    checks: &mut impl Checks,
) -> Result<(), VerifyError> {
    // 1. Hash.
    if &super::tls::fingerprint(bytes) != expected_sha256 {
        return Err(VerifyError::HashMismatch);
    }
    // 2. Authenticode.
    let facts = checks.trust().map_err(VerifyError::NotTrusted)?;
    // 3. Pinned signer, timestamp, PE Machine, DependentLoadFlags.
    if !policy.pins.contains(&facts.signer_sha256) {
        return Err(VerifyError::SignerNotPinned);
    }
    if let Some(tsa) = &policy.timestamp_authority {
        if !facts.rfc3161 {
            return Err(VerifyError::NoTimestamp);
        }
        if !facts
            .timestamp_names
            .as_deref()
            .is_some_and(|n| n.contains(tsa.as_str()))
        {
            return Err(VerifyError::TimestampAuthority);
        }
    }
    let machine = pe_machine(bytes).ok_or(VerifyError::NotPe)?;
    if machine != policy.machine {
        return Err(VerifyError::WrongMachine {
            found: machine,
            expected: policy.machine,
        });
    }
    let flags = pe_dependent_load_flags(bytes).ok_or(VerifyError::NotPe)?;
    if flags != policy.load_flags {
        return Err(VerifyError::LoadFlags(flags));
    }
    // 4. Version resource.
    let found = checks.file_version();
    if found != Some(version) {
        return Err(VerifyError::VersionMismatch {
            found,
            expected: version,
        });
    }
    // The same resource must name this product (#93 review L1).
    let product = checks.product_name();
    if product.as_deref() != Some(super::install::PRODUCT_NAME) {
        return Err(VerifyError::WrongProduct(product));
    }
    Ok(())
}

// ------------------------------------------------------------------------------ schedule

/// Shortest and longest delay of the first check after the start.
pub const FIRST_CHECK_MIN: Duration = Duration::from_secs(60);
pub const FIRST_CHECK_MAX: Duration = Duration::from_secs(10 * 60);
/// Time between checks.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// First retry after a failed check; doubles up to [`CHECK_INTERVAL`].
pub const RETRY_BASE: Duration = Duration::from_secs(15 * 60);
/// A rate-limit wait is kept within these bounds.
pub const RATE_LIMIT_MIN: Duration = Duration::from_secs(60);

/// The random delay of the first check: 1–10 minutes.
pub fn first_check_delay(rnd: u64) -> Duration {
    let span = FIRST_CHECK_MAX.as_secs() - FIRST_CHECK_MIN.as_secs();
    FIRST_CHECK_MIN + Duration::from_secs(rnd % (span + 1))
}

/// How long to wait when GitHub says the rate limit is reached (HTTP 403 or 429): the
/// `Retry-After` seconds, else until `X-RateLimit-Reset` (Unix seconds) when
/// `X-RateLimit-Remaining` is 0. `None` when the answer is not a rate limit. The wait is
/// kept between [`RATE_LIMIT_MIN`] and [`CHECK_INTERVAL`].
pub fn rate_limit_wait(
    status: u32,
    retry_after: Option<&str>,
    remaining: Option<&str>,
    reset: Option<&str>,
    now_unix: u64,
) -> Option<Duration> {
    if !matches!(status, 403 | 429) {
        return None;
    }
    let num = |s: Option<&str>| s.and_then(|v| v.trim().parse::<u64>().ok());
    let secs = if let Some(s) = num(retry_after) {
        s
    } else if num(remaining) == Some(0) {
        num(reset).map_or(CHECK_INTERVAL.as_secs(), |r| r.saturating_sub(now_unix))
    } else if status == 429 {
        RATE_LIMIT_MIN.as_secs()
    } else {
        return None;
    };
    Some(Duration::from_secs(secs).clamp(RATE_LIMIT_MIN, CHECK_INTERVAL))
}

/// How a check ended, for the schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckResult {
    /// The check answered (an update or not).
    Done,
    /// It failed (network, server, invalid answer).
    Failed,
    /// GitHub's rate limit: wait this long.
    RateLimited(Duration),
    /// The check answered, but the download or install after it failed: try again after
    /// this long ([`attempt_delay`]), without touching the count of failed checks.
    Retry(Duration),
}

/// The wait before attempt `attempt + 1` of a download or install that failed `attempt`
/// times: [`RETRY_BASE`] doubling to [`CHECK_INTERVAL`], with jitter over the upper half
/// (#93 review N-2).
pub fn attempt_delay(attempt: u8, rnd: u64) -> Duration {
    let window = RETRY_BASE
        .saturating_mul(1u32 << u32::from(attempt.saturating_sub(1)).min(8))
        .min(CHECK_INTERVAL);
    let half = window.as_secs() / 2;
    Duration::from_secs(half + rnd % (half + 1))
}

/// When the next check runs. Pure: the caller adds the delay to its own clock.
#[derive(Debug, Default)]
pub struct Schedule {
    failures: u32,
}

impl Schedule {
    /// The delay before the next check, after a check ended with `r`. A failure backs off
    /// from [`RETRY_BASE`] doubling to [`CHECK_INTERVAL`], with jitter over the upper half.
    pub fn after(&mut self, r: CheckResult, rnd: u64) -> Duration {
        match r {
            CheckResult::Done => {
                self.failures = 0;
                CHECK_INTERVAL
            }
            CheckResult::RateLimited(wait) => {
                self.failures = self.failures.saturating_add(1);
                wait
            }
            CheckResult::Retry(wait) => wait,
            CheckResult::Failed => {
                let window = RETRY_BASE
                    .saturating_mul(1u32 << self.failures.min(8))
                    .min(CHECK_INTERVAL);
                self.failures = self.failures.saturating_add(1);
                let half = window.as_secs() / 2;
                Duration::from_secs(half + rnd % (half + 1))
            }
        }
    }

    /// Consecutive failed checks.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

// ------------------------------------------------------------------------------ state machine

/// Where the updater is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for the next check.
    Idle,
    Checking {
        manual: bool,
    },
    Downloading(Release),
    Verifying(Release),
    /// `ask` (or `off` after a manual check): a verified update waits for the user's answer.
    Asking(Release),
    /// `auto`: a verified update waits for a quiet moment ([`QuietGate`]).
    Waiting(Release),
    Installing(Release),
}

/// What happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The schedule is due (`manual: false`) or the user clicked "Check for updates".
    Check {
        manual: bool,
    },
    /// The check answered: `Some` when a release was found (newer or not).
    Checked(Option<Release>),
    CheckFailed,
    Downloaded,
    DownloadFailed,
    Verified,
    VerifyFailed,
    /// The user chose Install or Later.
    Install,
    Later,
    /// `auto`: the PC has been quiet long enough to install.
    Quiet,
    InstallFailed,
    /// The updated copy did not keep running; the previous exe was put back.
    HandoverFailed,
    /// This copy was busy (a menu or dialog open) while it was asked to quit for the
    /// install, and the watch undid the update in the meantime: this copy stays (#98).
    /// Whether the version is refused comes from the watch's markers, not from here.
    InstallUndone,
    /// Home Assistant asks to look for an update now (#94, `update_install`). It never
    /// installs by itself: see [`Updater::handle`].
    Remote {
        id: String,
    },
}

/// What the driver must do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    StartCheck,
    StartDownload(Release),
    StartVerify(Release),
    Ask(Release),
    /// `auto`: watch for a quiet moment and report [`Event::Quiet`].
    WaitForQuiet(Release),
    StartInstall(Release),
    /// Delete the downloaded file (refused, declined, or install failed).
    Discard,
    /// Tell the user there is no newer version (only after a manual check).
    UpToDate,
    /// Tell the user the manual check or update failed.
    Failed,
    /// Tell the user again that this version waits for a quiet moment (manual check).
    StillWaiting(Version),
    /// Answer Home Assistant's request on `update/result` (#94).
    Answer(RemoteAnswer),
}

/// How often a download or install of one version may fail in a session before that
/// version is refused until the app restarts (or a manual check).
pub const MAX_ATTEMPTS: u8 = 3;

/// How long the updated copy must keep running before the old one quits. It waits for the
/// old process to exit (`--handover`), so an exit within this time means it failed to start.
pub const HANDOVER_SURVIVE: Duration = Duration::from_secs(3);

/// The first version that reports a complete start ([`start_event_name`]); an update to
/// an older one is watched only for [`HANDOVER_SURVIVE`] (#93 review M-1).
pub const CONFIRMS_START_FROM: Version = Version(0, 2, 2);

/// Whether the new version reports its start, so the watch can wait for it.
pub fn confirms_start(v: Version) -> bool {
    v >= CONFIRMS_START_FROM
}

/// How long the new version must have run, with its window and engine started, before it
/// reports a complete start.
pub const START_CONFIRM_DELAY: Duration = Duration::from_secs(5);
/// How long the watch waits for that report after the old copy has quit.
pub const START_CONFIRM_WAIT: Duration = Duration::from_secs(30);
/// How long the watch waits for the old copy to quit (it saves its state first).
pub const OLD_EXIT_WAIT: Duration = Duration::from_secs(120);
/// After a rollback, how long the watch still waits for an old copy that runs (#98). An
/// old copy that handles the quit after the rollback sees that the update was undone and
/// stays (it never quits for it), so only a copy that was already quitting when the
/// rollback happened can still end: its quit is bounded (a few seconds), and this leaves
/// a wide margin.
pub const OLD_QUIT_GRACE: Duration = Duration::from_secs(60);
/// The exit code of a copy that quits to hand over to an update (#98), so the watch can
/// tell it from the user's own Quit (code 0). Only the watch reads it, and the watch runs
/// from the same exe as that copy, so the two always agree on it.
pub const EXIT_QUIT_FOR_UPDATE: u8 = 4;
/// After this many `old-stayed` outcomes for one version, the version is refused like a
/// rolled-back one, with the notification (#98): a cause that keeps the old copy from
/// quitting would otherwise repeat the cycle silently on every start.
pub const MAX_OLD_STAYED: u64 = 3;
/// The file in the update folder that counts `old-stayed` outcomes: `vX.Y.Z <count>`.
pub const OLD_STAYED_MARKER: &str = "old-stayed.txt";

/// A fresh token for `--confirm-start`: 64 bits from the system's secure random source.
pub fn confirm_token() -> Option<String> {
    use ring::rand::SecureRandom as _;
    let mut b = [0u8; 8];
    ring::rand::SystemRandom::new().fill(&mut b).ok()?;
    Some(format!("{:016x}", u64::from_le_bytes(b)))
}

/// The named event through which the new version reports its start: in the session's
/// namespace, with a random token so no other process can guess it. `None` for a token
/// that is not 16 lowercase hex digits.
pub fn start_event_name(token: &str) -> Option<String> {
    super::install::is_confirm_token(token).then(|| format!("Local\\TeamsHaLink-start-{token}"))
}

/// The file in the update folder that keeps a version that was rolled back, in the
/// format of the ready marker, so the next run does not install it again by itself.
pub const ROLLED_BACK_MARKER: &str = "rolled-back.txt";

/// The watch's one-time report for the next run (which logs it and deletes the file):
/// `vX.Y.Z <seconds>` on the first line, then the outcome and a reason.
pub const WATCH_RESULT: &str = "watch-result.txt";

/// The exit code of a start with `--confirm-start` that found another copy already
/// running: not a failed start, so the watch does not roll back (#93 review L-B).
pub const EXIT_ALREADY_RUNNING: u8 = 3;

/// How a watch ended, when it did not end with a confirmed start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchOutcome {
    /// The new version did not start completely; the previous one was put back.
    RolledBack,
    /// It did not start completely, and putting the previous one back failed.
    RollbackFailed,
    /// Another copy was already running; nothing was changed.
    AlreadyRunning,
    /// The new version was started without a start report (the watch could not set one up).
    Unwatched,
    /// The old copy did not quit in time (busy, e.g. an open menu or dialog): the previous
    /// version was put back, but the new one never ran, so it is tried again later.
    OldStayed,
    /// As [`Self::OldStayed`], for the [`MAX_OLD_STAYED`]th time for this version: it is
    /// refused from then on, like a rolled-back version (#98).
    OldStayedRefused,
    /// The new version reported a complete start (#98: a successful start leaves a trace).
    Started,
}

impl WatchOutcome {
    const ALL: [Self; 7] = [
        Self::RolledBack,
        Self::RollbackFailed,
        Self::AlreadyRunning,
        Self::Unwatched,
        Self::OldStayed,
        Self::OldStayedRefused,
        Self::Started,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::RolledBack => "rolled-back",
            Self::RollbackFailed => "rollback-failed",
            Self::AlreadyRunning => "already-running",
            Self::Unwatched => "unwatched",
            Self::OldStayed => "old-stayed",
            Self::OldStayedRefused => "old-stayed-refused",
            Self::Started => "started",
        }
    }
}

/// Why a watched start did not end in a confirmed start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFailure {
    /// The new version exited, crashed or did not report its start.
    NewFailed,
    /// The old copy did not quit within [`OLD_EXIT_WAIT`]; the new one never got to run.
    OldStayed,
}

/// What the watch records after a failed start, given whether putting the previous
/// version back worked and how many times the old copy has now stayed for this version
/// ([`next_old_stayed_count`], counting this time): the outcome, and whether the version is
/// refused from then on (written to [`ROLLED_BACK_MARKER`]). A version that ran and failed
/// is refused; one that never got to run because the old copy did not quit is refused only
/// the [`MAX_OLD_STAYED`]th time (#98).
pub fn watch_failure_outcome(
    failure: StartFailure,
    rolled_back: bool,
    old_stayed: u64,
) -> (WatchOutcome, bool) {
    match (failure, rolled_back) {
        (_, false) => (WatchOutcome::RollbackFailed, false),
        (StartFailure::NewFailed, true) => (WatchOutcome::RolledBack, true),
        (StartFailure::OldStayed, true) if old_stayed >= MAX_OLD_STAYED => {
            (WatchOutcome::OldStayedRefused, true)
        }
        (StartFailure::OldStayed, true) => (WatchOutcome::OldStayed, false),
    }
}

/// The `old-stayed` count of `version` including this time, from [`OLD_STAYED_MARKER`]
/// (`vX.Y.Z <count>`): one more when the marker is about this version, else 1.
pub fn next_old_stayed_count(marker: Option<(Version, u64)>, version: Version) -> u64 {
    match marker {
        Some((v, n)) if v == version => n.saturating_add(1),
        _ => 1,
    }
}

/// Whether a `vX.Y.Z <number>` marker is about `version`, so the watch only deletes the
/// marker of the version it watched (#98: after a rollback, `ready-since.txt` of another
/// version stays).
pub fn marker_is_for(marker: Option<(Version, u64)>, version: Version) -> bool {
    marker.is_some_and(|(v, _)| v == version)
}

/// How long the watch waits for an old copy that still runs after a rollback (#98, #102
/// review K2): [`OLD_QUIT_GRACE`] after a successful rollback (the copy then stays), and
/// without a limit (`None`) after a failed one, which the old copy cannot notice: it quits
/// for the update once it gets to it, and only then may another copy start.
pub fn old_copy_wait_after_rollback(rolled_back: bool) -> Option<Duration> {
    rolled_back.then_some(OLD_QUIT_GRACE)
}

/// Whether a watch report is the one a copy that stayed after its update was undone waits
/// for (#102 review K1): about the version it installed, and not a `started` report that an
/// earlier, successful update left behind.
pub fn undone_report_matches(installed: Version, version: Version, outcome: WatchOutcome) -> bool {
    version == installed && outcome != WatchOutcome::Started
}

/// What the watch knows about the old copy after waiting for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldCopyEnd {
    /// It still runs.
    Running,
    /// It has quit, with this exit code (`None`: unknown, e.g. it had quit before the watch
    /// opened it).
    Exited(Option<u32>),
}

/// Whether the watch starts the installed exe (or the previous one) after a rollback
/// (#98), so exactly one copy is left running:
/// * rollback failed: always (as before; the started copy waits for the old one);
/// * the old copy still runs after [`OLD_QUIT_GRACE`]: no. It quits for the update only
///   after it sees that the update is still in place, so from now on it stays: starting
///   another copy next to it would only show "did not quit" after 105 s;
/// * it quit with code 0: no, that is the user's own Quit (chosen in a menu that was open,
///   after the update was undone);
/// * it quit any other way ([`EXIT_QUIT_FOR_UPDATE`], a crash, unknown): yes.
pub fn start_copy_after_rollback(rolled_back: bool, old: OldCopyEnd) -> bool {
    !rolled_back || !matches!(old, OldCopyEnd::Running | OldCopyEnd::Exited(Some(0)))
}

/// The watch result file's text. The reason is kept to one line of at most 300 bytes.
pub fn format_watch_result(
    version: Version,
    at: u64,
    outcome: WatchOutcome,
    reason: &str,
) -> String {
    let mut reason: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    while reason.len() > 300 {
        reason.pop();
    }
    format!(
        "{}{} {reason}\n",
        format_ready_marker(version, at),
        outcome.as_str()
    )
}

/// Reads the watch result file; anything else than its format is `None`.
pub fn parse_watch_result(text: &str) -> Option<(Version, u64, WatchOutcome, String)> {
    let (first, rest) = text.split_once('\n')?;
    let (version, at) = parse_ready_marker(&format!("{first}\n"))?;
    let line = rest.strip_suffix('\n')?;
    if line.contains('\n') {
        return None;
    }
    let (word, reason) = line.split_once(' ').unwrap_or((line, ""));
    let outcome = WatchOutcome::ALL.into_iter().find(|o| o.as_str() == word)?;
    Some((version, at, outcome, reason.to_owned()))
}

/// The update state machine (check → download → verify → ask or wait → install). It only
/// decides; the driver runs the actions and reports back with events.
#[derive(Debug)]
pub struct Updater {
    running: Version,
    phase: Phase,
    /// A version the user put off with Later: not asked again automatically in this
    /// session, only after a manual check.
    declined: Option<Version>,
    /// A version that failed to download, verify or install: not tried again automatically
    /// in this session.
    refused: Option<Version>,
    /// Failed downloads and installs of one version in this session.
    attempts: Option<(Version, u8)>,
    mode: UpdateMode,
    /// The id of Home Assistant's request whose check runs now (#94): it gets its final
    /// answer when the check ends, or after the download and verification.
    remote: Option<String>,
}

impl Updater {
    pub fn new(running: Version, mode: UpdateMode) -> Self {
        Self {
            running,
            phase: Phase::Idle,
            declined: None,
            refused: None,
            attempts: None,
            mode,
            remote: None,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn mode(&self) -> UpdateMode {
        self.mode
    }

    /// The `update_mode` setting changed. A running step goes on; an update that waits
    /// switches between asking and waiting for a quiet moment.
    pub fn set_mode(&mut self, mode: UpdateMode) -> Vec<Action> {
        self.mode = mode;
        match (&self.phase, mode) {
            (Phase::Waiting(r), UpdateMode::Ask | UpdateMode::Off) => {
                let r = r.clone();
                self.phase = Phase::Asking(r.clone());
                vec![Action::Ask(r)]
            }
            (Phase::Asking(r), UpdateMode::Auto) => {
                let r = r.clone();
                self.phase = Phase::Waiting(r.clone());
                vec![Action::WaitForQuiet(r)]
            }
            _ => vec![],
        }
    }

    fn manual(&self) -> bool {
        matches!(self.phase, Phase::Checking { manual: true })
    }

    /// After verification: install by itself (`auto`) or ask.
    fn verified(&self, r: Release) -> (Phase, Vec<Action>) {
        match self.mode {
            UpdateMode::Auto => (Phase::Waiting(r.clone()), vec![Action::WaitForQuiet(r)]),
            UpdateMode::Ask | UpdateMode::Off => (Phase::Asking(r.clone()), vec![Action::Ask(r)]),
        }
    }

    /// The final answer to the running request of Home Assistant, if there is one.
    fn answer(&mut self, result: RemoteResult) -> Option<Action> {
        self.remote
            .take()
            .map(|id| Action::Answer(RemoteAnswer::new(id, result)))
    }

    /// Home Assistant asks to look for an update now (#94). What it may do depends on
    /// `update_mode`, which MQTT cannot change: `off` refuses (`disabled`); otherwise a
    /// check starts now as if it were due, and a newer version is downloaded and verified
    /// as always. It never installs: `ask` shows the Install/Later question (also for a
    /// version the user put off with Later), `auto` waits for a quiet moment. A version
    /// refused in this session stays refused (unlike a manual check on the PC).
    fn remote(&mut self, id: &str) -> Vec<Action> {
        let answer = |r| vec![Action::Answer(RemoteAnswer::new(id, r))];
        if self.mode == UpdateMode::Off {
            return answer(RemoteResult::Disabled);
        }
        match &self.phase {
            Phase::Idle => {
                self.phase = Phase::Checking { manual: false };
                self.remote = Some(id.to_owned());
                vec![
                    Action::Answer(RemoteAnswer::new(id, RemoteResult::Checking)),
                    Action::StartCheck,
                ]
            }
            // `ask`: the question again, as after a manual check.
            Phase::Asking(r) => {
                let r = r.clone();
                let mut out = vec![Action::Ask(r.clone())];
                out.extend(answer(RemoteResult::Asked(r.version)));
                out
            }
            // `auto`: it already waits for a quiet moment; nothing changes.
            Phase::Waiting(r) => answer(RemoteResult::Waiting(r.version)),
            Phase::Checking { .. }
            | Phase::Downloading(_)
            | Phase::Verifying(_)
            | Phase::Installing(_) => answer(RemoteResult::Refused(Refusal::Busy)),
        }
    }

    /// Feeds one event in and returns what to do.
    pub fn handle(&mut self, ev: Event) -> Vec<Action> {
        if let Event::Remote { id } = ev {
            return self.remote(&id);
        }
        let mut actions = self.step(ev);
        // A request whose check ended without an answer (cannot happen with the arms
        // below, but a request must never stay unanswered) is answered `failed`.
        if matches!(self.phase, Phase::Idle)
            && let Some(a) = self.answer(RemoteResult::Failed)
        {
            actions.push(a);
        }
        actions
    }

    fn step(&mut self, ev: Event) -> Vec<Action> {
        use Action as A;
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        let auto_checks = self.mode != UpdateMode::Off;
        let (next, actions) = match (phase, ev) {
            (Phase::Idle, Event::Check { manual }) if manual || auto_checks => {
                (Phase::Checking { manual }, vec![A::StartCheck])
            }
            // A manual check while asking shows the question again.
            (Phase::Asking(r), Event::Check { manual: true }) => {
                (Phase::Asking(r.clone()), vec![A::Ask(r)])
            }
            (Phase::Checking { manual }, Event::Checked(found)) => {
                let newer = found.filter(|r| is_upgrade(self.running, r.version));
                let remote = self.remote.is_some();
                match newer {
                    None if manual => (Phase::Idle, vec![A::UpToDate]),
                    None => (
                        Phase::Idle,
                        self.answer(RemoteResult::UpToDate).into_iter().collect(),
                    ),
                    // Home Assistant's request (#94) may show the question again for a
                    // version put off with Later, never one that was refused.
                    Some(r) if remote && self.refused == Some(r.version) => (
                        Phase::Idle,
                        self.answer(RemoteResult::Refused(Refusal::VersionRefused))
                            .into_iter()
                            .collect(),
                    ),
                    Some(r)
                        if !manual
                            && !remote
                            && (self.declined == Some(r.version)
                                || self.refused == Some(r.version)) =>
                    {
                        (Phase::Idle, vec![])
                    }
                    Some(r) => (Phase::Downloading(r.clone()), vec![A::StartDownload(r)]),
                }
            }
            (Phase::Checking { manual }, Event::CheckFailed) => {
                let mut out = if manual { vec![A::Failed] } else { vec![] };
                out.extend(self.answer(RemoteResult::Failed));
                (Phase::Idle, out)
            }
            (Phase::Downloading(r), Event::Downloaded) => {
                (Phase::Verifying(r.clone()), vec![A::StartVerify(r)])
            }
            // A download or install that went wrong may work next time (a network drop, a
            // virus scanner holding the file): retried with the check's back-off, at most
            // MAX_ATTEMPTS times per version in this session (#93 review M1).
            (Phase::Downloading(r), Event::DownloadFailed)
            | (Phase::Installing(r), Event::InstallFailed) => {
                let n = self.note_attempt(r.version);
                if n >= MAX_ATTEMPTS {
                    self.refused = Some(r.version);
                }
                let mut out = vec![A::Discard, A::Failed];
                out.extend(self.answer(RemoteResult::Failed));
                (Phase::Idle, out)
            }
            // A file that failed verification, or an update that did not start (rolled
            // back), is refused for this session.
            (Phase::Verifying(r), Event::VerifyFailed)
            | (Phase::Installing(r), Event::HandoverFailed) => {
                self.refused = Some(r.version);
                let mut out = vec![A::Discard, A::Failed];
                out.extend(self.answer(RemoteResult::Failed));
                (Phase::Idle, out)
            }
            // A manual check while an update waits for a quiet moment says so again.
            (Phase::Waiting(r), Event::Check { manual: true }) => {
                let v = r.version;
                (Phase::Waiting(r), vec![A::StillWaiting(v)])
            }
            (Phase::Verifying(r), Event::Verified) => {
                let v = r.version;
                let (next, mut out) = self.verified(r);
                let result = match next {
                    Phase::Waiting(_) => RemoteResult::Waiting(v),
                    _ => RemoteResult::Asked(v),
                };
                out.extend(self.answer(result));
                (next, out)
            }
            // "Install now" (About page or tray) while an update waits for a quiet moment is
            // the user's choice: no quiet-moment check, the same install.
            (Phase::Asking(r) | Phase::Waiting(r), Event::Install)
            | (Phase::Waiting(r), Event::Quiet) => {
                (Phase::Installing(r.clone()), vec![A::StartInstall(r)])
            }
            (Phase::Asking(r), Event::Later) => {
                self.declined = Some(r.version);
                (Phase::Idle, vec![A::Discard])
            }
            // The install was undone because this copy did not quit in time (#98): back to
            // idle, so a later check can try again. Not counted as a failed attempt here:
            // the watch counts these per version across restarts.
            (Phase::Installing(_), Event::InstallUndone) => (Phase::Idle, vec![A::Discard]),
            // Anything else does not fit the current phase and is ignored.
            (p, _) => (p, vec![]),
        };
        self.phase = next;
        actions
    }

    /// Counts a failed download or install of `v` and returns the count for `v`.
    /// Refuses `version` until the app restarts, as after a failed verification; used for
    /// a version that was rolled back by the previous run (#93 review M-1).
    pub fn refuse(&mut self, version: Version) {
        self.refused = Some(version);
    }

    /// How many times a download or install of `version` failed in this session.
    pub fn attempts_for(&self, version: Version) -> u8 {
        match self.attempts {
            Some((v, n)) if v == version => n,
            _ => 0,
        }
    }

    fn note_attempt(&mut self, v: Version) -> u8 {
        let n = match self.attempts {
            Some((w, n)) if w == v => n.saturating_add(1),
            _ => 1,
        };
        self.attempts = Some((v, n));
        n
    }

    /// Whether a manual check is running (the driver shows "checking ...").
    pub fn checking_manually(&self) -> bool {
        self.manual()
    }
}

// ------------------------------------------------------------------------------ quiet moment

/// How long the PC must be quiet before `auto` installs: a short gap between two calls is
/// not enough.
pub const QUIET_HOLD: Duration = Duration::from_secs(2 * 60);
/// How often the driver looks again while it waits for a quiet moment.
pub const QUIET_POLL: Duration = Duration::from_secs(30);

/// After this long without a quiet moment, `auto` installs at the first moment without a
/// known meeting or call (decision #2, 23-12-2026), counted from the first successful
/// download and verification of that version.
pub const QUIET_DEADLINE: Duration = Duration::from_secs(24 * 60 * 60);

/// How busy this moment is, for `auto` (decision #2, 23-12-2026).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// Known to be free: not in a meeting or call, and the camera and microphone known to
    /// be off.
    Quiet,
    /// No known meeting or call, but not known to be free either: the meeting state, the
    /// camera or the microphone is unknown, or the camera or microphone is in use. Counts
    /// as busy, except after [`QUIET_DEADLINE`].
    Unsure,
    /// A known meeting or call (meeting flag on, or presence in a meeting, in a call or
    /// presenting). Never installs.
    Meeting,
}

/// Classifies this moment. Unknown counts as busy: a PC that cannot tell whether the
/// camera or microphone is in use is not assumed to be free.
pub fn moment(d: &Derived) -> Moment {
    use super::presence::Presence;
    let busy_presence = matches!(
        d.presence,
        Presence::InAMeeting | Presence::InACall | Presence::Presenting
    );
    if d.in_meeting == Tri::On || busy_presence {
        Moment::Meeting
    } else if d.in_meeting == Tri::Off && d.mic_in_use == Tri::Off && d.camera_in_use == Tri::Off {
        Moment::Quiet
    } else {
        Moment::Unsure
    }
}

/// Whether [`QUIET_DEADLINE`] has passed since `ready_since` (Unix seconds).
pub fn quiet_overdue(ready_since: u64, now: u64) -> bool {
    now.saturating_sub(ready_since) >= QUIET_DEADLINE.as_secs()
}

/// Turns a stream of samples into "install now": after [`QUIET_HOLD`] of unbroken quiet,
/// or, once overdue, at the first moment without a known meeting or call.
#[derive(Debug, Default)]
pub struct QuietGate {
    since: Option<Instant>,
}

impl QuietGate {
    /// One sample at `now`; `overdue` from [`quiet_overdue`].
    pub fn observe(&mut self, m: Moment, now: Instant, overdue: bool) -> bool {
        match m {
            Moment::Quiet => {
                let since = *self.since.get_or_insert(now);
                overdue || now.saturating_duration_since(since) >= QUIET_HOLD
            }
            Moment::Unsure => {
                self.since = None;
                overdue
            }
            Moment::Meeting => {
                self.since = None;
                false
            }
        }
    }
}

/// The marker that keeps the time of the first successful download and verification of a
/// version across restarts, for [`QUIET_DEADLINE`]: `vX.Y.Z <unix seconds>` and a newline.
pub fn format_ready_marker(version: Version, since: u64) -> String {
    format!("v{version} {since}\n")
}

/// Reads the marker; anything else than exactly its format is `None`.
pub fn parse_ready_marker(text: &str) -> Option<(Version, u64)> {
    let line = text.strip_suffix('\n')?;
    let (tag, secs) = line.split_once(' ')?;
    if secs.is_empty() || secs.len() > 20 || !secs.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((parse_tag(tag)?, secs.parse().ok()?))
}

/// The start of the deadline for `version`: the marker's time when it is about this version
/// and not in the future, else `now` (and the caller writes a new marker).
pub fn ready_since(marker: Option<(Version, u64)>, version: Version, now: u64) -> (u64, bool) {
    match marker {
        Some((v, t)) if v == version && t <= now => (t, false),
        _ => (now, true),
    }
}

// ------------------------------------------------------------------------------ toasts

/// Toast arguments of the update question's buttons.
pub const ARG_INSTALL: &str = "thl-update-install";
pub const ARG_LATER: &str = "thl-update-later";

/// The update question (`ask`): title, the version, the release summary and two buttons.
/// All text is escaped.
pub fn question_toast_xml(lang: Lang, version: Version, summary: &str) -> String {
    use super::toast::xml_escape;
    let title = T::UpdateAvailable
        .get(lang)
        .replace("{}", &version.to_string());
    let body = if summary.is_empty() {
        String::new()
    } else {
        format!("<text>{}</text>", xml_escape(summary))
    };
    format!(
        "<toast duration=\"long\"><visual><binding template=\"ToastGeneric\">\
         <text>{title}</text>{body}</binding></visual><actions>\
         <action content=\"{install}\" arguments=\"{ai}\" activationType=\"foreground\"/>\
         <action content=\"{later_text}\" arguments=\"{later}\" activationType=\"foreground\"/>\
         </actions></toast>",
        title = xml_escape(&title),
        install = xml_escape(T::UpdateInstall.get(lang)),
        later_text = xml_escape(T::UpdateLater.get(lang)),
        ai = ARG_INSTALL,
        later = ARG_LATER,
    )
}

/// What a click on the update question means: `Some(true)` Install, `Some(false)` Later,
/// `None` for a click on the toast itself (no answer: the question stays).
pub fn question_answer(arguments: &str) -> Option<bool> {
    match arguments {
        ARG_INSTALL => Some(true),
        ARG_LATER => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V021: Version = Version(0, 2, 1);

    fn release_json(tag: &str, draft: bool, pre: bool, assets: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":{pre},"published_at":"2026-12-22T13:16:23Z","immutable":true,
            "body":"**In short:** A security update: floods are dropped.\n\n### Fixed\n- x","assets":[{assets}]}}"#
        )
    }

    fn asset(name: &str, size: u64) -> String {
        format!(
            r#"{{"name":"{name}","size":{size},"state":"uploaded","browser_download_url":"https://evil.example/{name}"}}"#
        )
    }

    fn both(size: u64) -> String {
        format!(
            "{},{},{},{}",
            asset("teams-ha-link-arm64.exe", size),
            asset("teams-ha-link-arm64.exe.sha256", 90),
            asset("teams-ha-link-x64.exe", size),
            asset("teams-ha-link-x64.exe.sha256", 88)
        )
    }

    #[test]
    fn strict_tags() {
        assert_eq!(parse_tag("v0.2.1"), Some(V021));
        assert_eq!(parse_tag("v10.20.65535"), Some(Version(10, 20, 65535)));
        for bad in [
            "0.2.1",
            "v0.2",
            "v0.2.1.4",
            "v0.2.1-rc.1",
            "v0.2.1+b",
            "v01.2.3",
            "v0.2.65536",
            "v0.2.-1",
            "v0.2. 1",
            "v",
            "",
            "V0.2.1",
            "v0..1",
            "v0.2.1\n",
            "v٣.1.1",
            "v+1.2.3",
            "v000001.2.3",
        ] {
            assert_eq!(parse_tag(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_strictly_higher_versions() {
        assert!(is_upgrade(V021, Version(0, 2, 2)));
        assert!(is_upgrade(V021, Version(0, 10, 0)));
        assert!(is_upgrade(Version(0, 9, 9), Version(1, 0, 0)));
        assert!(!is_upgrade(V021, V021));
        assert!(!is_upgrade(V021, Version(0, 2, 0)));
        assert!(!is_upgrade(V021, Version(0, 1, 99)));
    }

    #[test]
    fn parses_a_release() {
        let j = release_json("v0.3.0", false, false, &both(12_942_512));
        let r = parse_release(j.as_bytes(), Arch::X64).unwrap();
        assert_eq!(r.version, Version(0, 3, 0));
        assert_eq!(r.exe_size, 12_942_512);
        assert_eq!(r.summary, "A security update: floods are dropped.");
        // The URL comes from the version and a fixed name, never from the answer.
        assert_eq!(
            asset_url(r.version, Arch::Arm64.asset_name()),
            "https://github.com/mhoogenbosch/teams-ha-link/releases/download/v0.3.0/teams-ha-link-arm64.exe"
        );
    }

    #[test]
    fn refuses_drafts_prereleases_and_bad_answers() {
        let j = |tag: &str, d, p, a: &str| release_json(tag, d, p, a);
        let x = |s: String| parse_release(s.as_bytes(), Arch::X64);
        assert_eq!(
            x(j("v0.3.0", true, false, &both(10))),
            Err(ReleaseError::Draft)
        );
        assert_eq!(
            x(j("v0.3.0", false, true, &both(10))),
            Err(ReleaseError::Prerelease)
        );
        // Only an immutable release (#93 review).
        let mutable = j("v0.3.0", false, false, &both(10));
        assert_eq!(
            x(mutable.replace("\"immutable\":true", "\"immutable\":false")),
            Err(ReleaseError::NotImmutable)
        );
        assert_eq!(
            x(mutable.replace("\"immutable\":true,", "")),
            Err(ReleaseError::NotImmutable)
        );
        assert_eq!(
            x(mutable.replace("\"immutable\":true", "\"immutable\":\"true\"")),
            Err(ReleaseError::Malformed)
        );
        assert_eq!(
            x(j("v0.3.0-rc.1", false, false, &both(10))),
            Err(ReleaseError::BadTag)
        );
        assert_eq!(
            x(j("../../x", false, false, &both(10))),
            Err(ReleaseError::BadTag)
        );
        assert_eq!(
            x(j(
                "v0.3.0",
                false,
                false,
                &asset("teams-ha-link-x64.exe", 10)
            )),
            Err(ReleaseError::MissingAsset("teams-ha-link-x64.exe.sha256"))
        );
        // Only the arm64 pair: no asset for x64.
        let arm = format!(
            "{},{}",
            asset("teams-ha-link-arm64.exe", 10),
            asset("teams-ha-link-arm64.exe.sha256", 90)
        );
        assert_eq!(
            x(j("v0.3.0", false, false, &arm)),
            Err(ReleaseError::MissingAsset("teams-ha-link-x64.exe"))
        );
        assert!(parse_release(j("v0.3.0", false, false, &arm).as_bytes(), Arch::Arm64).is_ok());
        assert_eq!(
            x(j("v0.3.0", false, false, &both(MAX_EXE_BYTES + 1))),
            Err(ReleaseError::AssetTooLarge)
        );
        assert_eq!(
            x(j("v0.3.0", false, false, &both(0))),
            Err(ReleaseError::AssetTooLarge)
        );
        // An asset that is still uploading does not count.
        let starter = both(10).replacen("uploaded", "starter", 3);
        assert!(x(j("v0.3.0", false, false, &starter)).is_err());
        // Not published.
        let unpublished = j("v0.3.0", false, false, &both(10)).replace(
            r#""published_at":"2026-12-22T13:16:23Z""#,
            r#""published_at":null"#,
        );
        assert_eq!(x(unpublished), Err(ReleaseError::NotPublished));
        // Garbage, wrong types, truncated, empty.
        for bad in [
            "",
            "null",
            "[]",
            "{",
            r#"{"tag_name":1}"#,
            "\u{0}\u{1}",
            r#"{"draft":false}"#,
        ] {
            assert_eq!(x(bad.to_owned()), Err(ReleaseError::Malformed), "{bad:?}");
        }
        let wrong_type =
            j("v0.3.0", false, false, &both(10)).replace("\"draft\":false", "\"draft\":\"no\"");
        assert_eq!(x(wrong_type), Err(ReleaseError::Malformed));
    }

    #[test]
    fn refuses_oversized_and_hostile_answers() {
        let huge = format!(
            r#"{{"tag_name":"v0.3.0","body":"{}"}}"#,
            "a".repeat(MAX_API_BYTES)
        );
        assert_eq!(
            parse_release(huge.as_bytes(), Arch::X64),
            Err(ReleaseError::TooLarge)
        );
        // Deep nesting is refused by serde_json's recursion limit, not by a stack overflow.
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse_release(deep.as_bytes(), Arch::X64).is_err());
        // Too many assets.
        let many = (0..=MAX_ASSETS)
            .map(|i| asset(&format!("a{i}"), 1))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            parse_release(
                release_json("v0.3.0", false, false, &many).as_bytes(),
                Arch::X64
            ),
            Err(ReleaseError::Malformed)
        );
    }

    #[test]
    fn summary_is_plain_short_text() {
        assert_eq!(
            release_summary("**In short:** Fixes a <b>crash</b> & [more](https://x).\n\nrest"),
            "Fixes a bcrash/b & more(https://x)."
        );
        assert_eq!(
            release_summary("### New\n\nFirst `para`\ngraph.\n\nSecond."),
            "First para graph."
        );
        assert_eq!(release_summary(""), "");
        assert_eq!(release_summary("a\u{7}b\u{1b}[31mc"), "a b 31mc");
        let long = release_summary(&format!("In short: {}", "word ".repeat(200)));
        assert_eq!(long.chars().count(), SUMMARY_MAX_CHARS);
        assert!(long.ends_with('…'));
        let wide = release_summary(&format!("In short: {}", "é".repeat(1000)));
        assert_eq!(wide.chars().count(), SUMMARY_MAX_CHARS);
    }

    #[test]
    fn sha256_file_format_is_exact() {
        let hash = "6abadccf4b0aee9c63f4e2497209e7aab22ba63f31a5b7d906dfeb020f817843";
        let name = "teams-ha-link-x64.exe";
        let good = format!("{hash}  {name}\n");
        let parsed = parse_sha256_file(good.as_bytes(), name).unwrap();
        assert_eq!(super::super::settings::to_hex(&parsed), hash);
        for bad in [
            format!("{hash}  {name}"),
            format!("{hash}  {name}\r\n"),
            format!("{hash} {name}\n"),
            format!("{hash} *{name}\n"),
            format!("{}  {name}\n", hash.to_uppercase()),
            format!("{}  {name}\n", &hash[1..]),
            format!("{hash}0  {name}\n"),
            format!("{hash}  teams-ha-link-arm64.exe\n"),
            format!("{hash}  ../{name}\n"),
            format!("{hash}  {name}\n{hash}  {name}\n"),
            format!(" {hash}  {name}\n"),
            format!("{}  {name}\n", "g".repeat(64)),
            "\n".to_owned(),
            String::new(),
            format!("{hash}  {name}\n{}", " ".repeat(300)),
        ] {
            assert_eq!(parse_sha256_file(bad.as_bytes(), name), None, "{bad:?}");
        }
        assert_eq!(parse_sha256_file(&[0xff; 100], name), None);
    }

    #[test]
    fn urls_and_the_host_allowlist() {
        let u = allowed_url(
            "https://github.com/mhoogenbosch/teams-ha-link/releases/download/v0.3.0/x.exe",
        )
        .unwrap();
        assert_eq!(u.host, "github.com");
        assert_eq!(
            u.path,
            "/mhoogenbosch/teams-ha-link/releases/download/v0.3.0/x.exe"
        );
        let u =
            allowed_url("HTTPS://Objects.GitHubUserContent.com:443/a/b?sig=1&x=2#frag").unwrap();
        assert_eq!(u.host, "objects.githubusercontent.com");
        assert_eq!(u.path, "/a/b?sig=1&x=2");
        let u = allowed_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r",
        )
        .unwrap();
        assert_eq!(u.host, "release-assets.githubusercontent.com");
        assert_eq!(allowed_url("https://api.github.com").unwrap().path, "/");
        assert_eq!(allowed_url("https://api.github.com?x").unwrap().path, "/?x");
        for bad in [
            "http://github.com/x",
            "https://github.com:8443/x",
            "https://github.com:/x",
            "https://user@github.com/x",
            "https://github.com@evil.example/x",
            "https://evil.example/github.com",
            "https://github.com.evil.example/x",
            "https://evilgithub.com/x",
            "https://sub.github.com/x",
            "https://evil.release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com.evil.example/x",
            "https://raw.githubusercontent.com/x",
            "https://[::1]/x",
            "https://127.0.0.1/x",
            "https://github.com\\@evil.example/x",
            "https://github.com/x y",
            "https://github.com/x\ny",
            "//github.com/x",
            "/relative/path",
            "file:///C:/x.exe",
            "https:///x",
            "https://-github.com/x",
            "",
        ] {
            assert_eq!(allowed_url(bad), None, "{bad:?}");
        }
        // A numeric IP parses as a host name but is never on the list.
        assert!(parse_https_url("https://127.0.0.1/x").is_some());
        let long = format!("https://github.com/{}", "a".repeat(MAX_URL_LEN));
        assert_eq!(allowed_url(&long), None);
    }

    /// A minimal PE image with one section holding a load configuration (as `Get-TestPe` in
    /// `scripts/codesign/SelfTest.ps1`).
    fn test_pe(pe64: bool, flags: u16, load_config_size: u32, machine: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        b[0] = b'M';
        b[1] = b'Z';
        b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(&0x4550u32.to_le_bytes());
        let optional_size: u16 = if pe64 { 240 } else { 224 };
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        b[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        b[0x94..0x96].copy_from_slice(&optional_size.to_le_bytes());
        let optional = 0x98;
        let magic: u16 = if pe64 { 0x20B } else { 0x10B };
        b[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
        let dirs = optional + if pe64 { 112 } else { 96 };
        if load_config_size > 0 {
            b[dirs + 80..dirs + 84].copy_from_slice(&0x1010u32.to_le_bytes());
            b[dirs + 84..dirs + 88].copy_from_slice(&load_config_size.to_le_bytes());
        }
        let s = optional + usize::from(optional_size);
        for (off, v) in [(8, 0x200u32), (12, 0x1000), (16, 0x200), (20, 0x200)] {
            b[s + off..s + off + 4].copy_from_slice(&v.to_le_bytes());
        }
        let lc = 0x210;
        b[lc..lc + 4].copy_from_slice(&load_config_size.to_le_bytes());
        let field = if pe64 { 0x4E } else { 0x36 };
        b[lc + field..lc + field + 2].copy_from_slice(&flags.to_le_bytes());
        b
    }

    #[test]
    fn pe_reader() {
        assert_eq!(
            pe_machine(&test_pe(true, 0x800, 0x140, 0x8664)),
            Some(0x8664)
        );
        assert_eq!(
            pe_machine(&test_pe(true, 0x800, 0x140, 0xAA64)),
            Some(0xAA64)
        );
        assert_eq!(
            pe_dependent_load_flags(&test_pe(true, 0x800, 0x140, 0x8664)),
            Some(0x800)
        );
        assert_eq!(
            pe_dependent_load_flags(&test_pe(false, 0x800, 0x140, 0x14c)),
            Some(0x800)
        );
        assert_eq!(
            pe_dependent_load_flags(&test_pe(true, 0, 0x140, 0x8664)),
            Some(0)
        );
        // Too small for the field, or no load configuration: 0.
        assert_eq!(
            pe_dependent_load_flags(&test_pe(true, 0x800, 0x40, 0x8664)),
            Some(0)
        );
        assert_eq!(
            pe_dependent_load_flags(&test_pe(true, 0x800, 0, 0x8664)),
            Some(0)
        );
        // Not a PE file, or cut short anywhere: None, never a panic.
        assert_eq!(pe_machine(&[0u8; 0x100]), None);
        assert_eq!(pe_machine(b"MZ"), None);
        let pe = test_pe(true, 0x800, 0x140, 0x8664);
        for len in 0..pe.len() {
            let _ = pe_machine(&pe[..len]);
            let _ = pe_dependent_load_flags(&pe[..len]);
        }
        // A hostile e_lfanew far outside the file.
        let mut far = pe.clone();
        far[0x3C..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_machine(&far), None);
        // A load configuration RVA outside every section.
        let mut outside = pe.clone();
        let dirs = 0x98 + 112;
        outside[dirs + 80..dirs + 84].copy_from_slice(&0x9000u32.to_le_bytes());
        assert_eq!(pe_dependent_load_flags(&outside), None);
    }

    /// Decodes standard base64 (test helper for the PEM).
    fn base64(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64"),
        };
        let clean: Vec<u8> = s
            .bytes()
            .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
            .collect();
        let mut out = Vec::new();
        for chunk in clean.chunks(4) {
            let mut n = 0u32;
            for (i, c) in chunk.iter().enumerate() {
                n |= u32::from(val(*c)) << (18 - 6 * i);
            }
            out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
        }
        out
    }

    #[test]
    fn pins_match_the_committed_certificates() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/codesign");
        let mut from_pems = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "pem") {
                let pem = std::fs::read_to_string(&p).unwrap();
                let b64 = pem
                    .split("-----BEGIN CERTIFICATE-----")
                    .nth(1)
                    .and_then(|r| r.split("-----END CERTIFICATE-----").next())
                    .unwrap();
                from_pems.push(super::super::tls::fingerprint(&base64(b64)));
            }
        }
        from_pems.sort_unstable();
        let mut pins = SIGNER_PINS.to_vec();
        pins.sort_unstable();
        assert_eq!(
            pins, from_pems,
            "SIGNER_PINS must list exactly the docs/codesign certificates"
        );
        assert_eq!(
            super::super::settings::to_hex(&SIGNER_PINS[0]).to_uppercase(),
            "5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B"
        );
    }

    struct Fake {
        trust: Result<SignerFacts, String>,
        version: Option<Version>,
        product: Option<String>,
        calls: Vec<VerifyStep>,
    }

    impl Checks for Fake {
        fn trust(&mut self) -> Result<SignerFacts, String> {
            self.calls.push(VerifyStep::Trust);
            self.trust.clone()
        }
        fn file_version(&mut self) -> Option<Version> {
            self.calls.push(VerifyStep::Version);
            self.version
        }
        fn product_name(&mut self) -> Option<String> {
            self.product.clone()
        }
    }

    fn good_facts() -> SignerFacts {
        SignerFacts {
            signer_sha256: SIGNER_PINS[0],
            rfc3161: true,
            timestamp_names: Some(
                "CN=Certum Timestamping 2021 CA | CN=Certum Trusted Network CA".into(),
            ),
        }
    }

    fn fake(trust: Result<SignerFacts, String>, version: Option<Version>) -> Fake {
        Fake {
            trust,
            version,
            product: Some(super::super::install::PRODUCT_NAME.into()),
            calls: Vec::new(),
        }
    }

    #[test]
    fn verification_runs_in_order_and_stops_at_the_first_failure() {
        let v = Version(0, 3, 0);
        let exe = test_pe(true, 0x800, 0x140, 0x8664);
        let hash = super::super::tls::fingerprint(&exe);
        let policy = Policy::release(Arch::X64);

        let mut f = fake(Ok(good_facts()), Some(v));
        assert_eq!(verify(&exe, &hash, v, &policy, &mut f), Ok(()));
        assert_eq!(f.calls, vec![VerifyStep::Trust, VerifyStep::Version]);

        // 1. A hash mismatch stops before Windows is asked anything.
        let mut f = fake(Ok(good_facts()), Some(v));
        let mut tampered = exe.clone();
        tampered[0x300] ^= 1;
        assert_eq!(
            verify(&tampered, &hash, v, &policy, &mut f),
            Err(VerifyError::HashMismatch)
        );
        assert_eq!(f.calls, Vec::<VerifyStep>::new());

        // 2. Not trusted.
        let mut f = fake(Err("0x800B0100".into()), Some(v));
        let e = verify(&exe, &hash, v, &policy, &mut f).unwrap_err();
        assert_eq!(e.step(), VerifyStep::Trust);
        assert_eq!(f.calls, vec![VerifyStep::Trust]);

        // 3. Signer, timestamp, Machine, load flags; the version is not read.
        let check3 = |facts: SignerFacts, exe: &[u8], policy: &Policy| {
            let mut f = fake(Ok(facts), Some(v));
            let r = verify(exe, &super::super::tls::fingerprint(exe), v, policy, &mut f);
            assert_eq!(f.calls, vec![VerifyStep::Trust]);
            r.unwrap_err()
        };
        let other = SignerFacts {
            signer_sha256: [7; 32],
            ..good_facts()
        };
        assert_eq!(check3(other, &exe, &policy), VerifyError::SignerNotPinned);
        let no_ts = SignerFacts {
            rfc3161: false,
            ..good_facts()
        };
        assert_eq!(check3(no_ts, &exe, &policy), VerifyError::NoTimestamp);
        let other_tsa = SignerFacts {
            timestamp_names: Some("CN=Some Other TSA".into()),
            ..good_facts()
        };
        assert_eq!(
            check3(other_tsa, &exe, &policy),
            VerifyError::TimestampAuthority
        );
        let no_tsa = SignerFacts {
            timestamp_names: None,
            ..good_facts()
        };
        assert_eq!(
            check3(no_tsa, &exe, &policy),
            VerifyError::TimestampAuthority
        );
        let arm = test_pe(true, 0x800, 0x140, 0xAA64);
        assert_eq!(
            check3(good_facts(), &arm, &policy),
            VerifyError::WrongMachine {
                found: 0xAA64,
                expected: 0x8664
            }
        );
        assert!(
            verify(
                &arm,
                &super::super::tls::fingerprint(&arm),
                v,
                &Policy::release(Arch::Arm64),
                &mut fake(Ok(good_facts()), Some(v))
            )
            .is_ok()
        );
        let no_flags = test_pe(true, 0, 0x140, 0x8664);
        assert_eq!(
            check3(good_facts(), &no_flags, &policy),
            VerifyError::LoadFlags(0)
        );
        assert_eq!(
            check3(good_facts(), &[0u8; 64], &policy),
            VerifyError::NotPe
        );

        // 4. The version resource must be the release version.
        let mut f = fake(Ok(good_facts()), Some(Version(0, 2, 9)));
        let e = verify(&exe, &hash, v, &policy, &mut f).unwrap_err();
        assert_eq!(e.step(), VerifyStep::Version);
        let mut f = fake(Ok(good_facts()), None);
        assert_eq!(
            verify(&exe, &hash, v, &policy, &mut f),
            Err(VerifyError::VersionMismatch {
                found: None,
                expected: v
            })
        );
        // ... and name this product (#93 review L1).
        for product in [
            None,
            Some("Teams HA Link Helper"),
            Some("teams ha link"),
            Some(""),
        ] {
            let mut f = fake(Ok(good_facts()), Some(v));
            f.product = product.map(String::from);
            let e = verify(&exe, &hash, v, &policy, &mut f).unwrap_err();
            assert_eq!(e, VerifyError::WrongProduct(product.map(String::from)));
            assert_eq!(e.step(), VerifyStep::Version);
        }

        // A test policy without a timestamp requirement still checks the pin.
        let test_policy = Policy {
            timestamp_authority: None,
            ..policy.clone()
        };
        let mut f = fake(
            Ok(SignerFacts {
                rfc3161: false,
                timestamp_names: None,
                ..good_facts()
            }),
            Some(v),
        );
        assert_eq!(verify(&exe, &hash, v, &test_policy, &mut f), Ok(()));
    }

    #[test]
    fn first_check_is_one_to_ten_minutes_after_the_start() {
        assert_eq!(first_check_delay(0), FIRST_CHECK_MIN);
        assert_eq!(first_check_delay(540), FIRST_CHECK_MAX);
        for r in [1, 77, u64::MAX, 12345] {
            let d = first_check_delay(r);
            assert!(d >= FIRST_CHECK_MIN && d <= FIRST_CHECK_MAX, "{d:?}");
        }
    }

    #[test]
    fn backoff_after_failures_then_daily() {
        let mut s = Schedule::default();
        let d0 = s.after(CheckResult::Failed, u64::MAX);
        assert!(d0 >= RETRY_BASE / 2 && d0 <= RETRY_BASE, "{d0:?}");
        let d1 = s.after(CheckResult::Failed, u64::MAX);
        assert!(d1 >= d0 && d1 <= RETRY_BASE * 2, "{d1:?}");
        for _ in 0..6 {
            s.after(CheckResult::Failed, 0);
        }
        for _ in 0..14 {
            let d = s.after(CheckResult::Failed, crate::core::backoff::random_u64());
            assert!(d <= CHECK_INTERVAL && d >= CHECK_INTERVAL / 2);
        }
        assert_eq!(s.failures(), 22);
        assert_eq!(s.after(CheckResult::Done, 0), CHECK_INTERVAL);
        assert_eq!(s.failures(), 0);
        assert!(s.after(CheckResult::Failed, 0) <= RETRY_BASE);
        assert_eq!(
            s.after(CheckResult::RateLimited(Duration::from_secs(600)), 0),
            Duration::from_secs(600)
        );
    }

    #[test]
    fn rate_limit_answers() {
        let now = 1_000_000;
        assert_eq!(rate_limit_wait(200, Some("10"), None, None, now), None);
        assert_eq!(rate_limit_wait(500, None, Some("0"), None, now), None);
        // A 403 that is not about the rate limit is a plain failure.
        assert_eq!(rate_limit_wait(403, None, Some("12"), None, now), None);
        assert_eq!(
            rate_limit_wait(403, None, Some("0"), Some("1003600"), now),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            rate_limit_wait(429, Some("120"), None, None, now),
            Some(Duration::from_secs(120))
        );
        // Bounded both ways; garbage falls back.
        assert_eq!(
            rate_limit_wait(429, Some("1"), None, None, now),
            Some(RATE_LIMIT_MIN)
        );
        assert_eq!(
            rate_limit_wait(429, Some("99999999999"), None, None, now),
            Some(CHECK_INTERVAL)
        );
        assert_eq!(
            rate_limit_wait(403, None, Some("0"), Some("5"), now),
            Some(RATE_LIMIT_MIN)
        );
        assert_eq!(
            rate_limit_wait(403, None, Some("0"), Some("x"), now),
            Some(CHECK_INTERVAL)
        );
        assert_eq!(
            rate_limit_wait(429, Some("soon"), None, None, now),
            Some(RATE_LIMIT_MIN)
        );
    }

    fn rel(v: Version) -> Release {
        Release {
            version: v,
            summary: "s".into(),
            exe_size: 1,
        }
    }

    #[test]
    fn state_machine_happy_path() {
        let mut u = Updater::new(V021, UpdateMode::Ask);
        let r = rel(Version(0, 3, 0));
        assert_eq!(
            u.handle(Event::Check { manual: false }),
            vec![Action::StartCheck]
        );
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        assert_eq!(
            u.handle(Event::Downloaded),
            vec![Action::StartVerify(r.clone())]
        );
        assert_eq!(u.handle(Event::Verified), vec![Action::Ask(r.clone())]);
        assert_eq!(u.phase(), &Phase::Asking(r.clone()));
        assert_eq!(
            u.handle(Event::Install),
            vec![Action::StartInstall(r.clone())]
        );
        assert_eq!(u.phase(), &Phase::Installing(r));
        // A failed install discards the file and the old copy keeps running.
        assert_eq!(
            u.handle(Event::InstallFailed),
            vec![Action::Discard, Action::Failed]
        );
        assert_eq!(u.phase(), &Phase::Idle);
    }

    /// Decision #2: `auto` installs without a question, but only at a quiet moment.
    #[test]
    fn state_machine_auto_waits_for_a_quiet_moment() {
        let mut u = Updater::new(V021, UpdateMode::Auto);
        let r = rel(Version(0, 3, 0));
        u.handle(Event::Check { manual: false });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        assert_eq!(
            u.handle(Event::Verified),
            vec![Action::WaitForQuiet(r.clone())]
        );
        assert_eq!(u.phase(), &Phase::Waiting(r.clone()));
        // Later answers a question that was not asked: ignored. (Install is "Install now",
        // see install_now_skips_the_quiet_moment.)
        assert_eq!(u.handle(Event::Later), vec![]);
        // A manual check says again that it waits (#93 review nit).
        assert_eq!(
            u.handle(Event::Check { manual: true }),
            vec![Action::StillWaiting(r.version)]
        );
        assert_eq!(u.phase(), &Phase::Waiting(r.clone()));
        // Switching to ask while waiting asks; back to auto waits again.
        assert_eq!(u.set_mode(UpdateMode::Ask), vec![Action::Ask(r.clone())]);
        assert_eq!(
            u.set_mode(UpdateMode::Auto),
            vec![Action::WaitForQuiet(r.clone())]
        );
        assert_eq!(
            u.handle(Event::Quiet),
            vec![Action::StartInstall(r.clone())]
        );
        // An updated copy that did not keep running is refused for this session.
        assert_eq!(
            u.handle(Event::HandoverFailed),
            vec![Action::Discard, Action::Failed]
        );
        u.handle(Event::Check { manual: false });
        assert_eq!(u.handle(Event::Checked(Some(r))), vec![]);
        // Quiet outside Waiting means nothing.
        assert_eq!(u.handle(Event::Quiet), vec![]);
    }

    #[test]
    fn unknown_counts_as_busy_and_a_known_meeting_always_blocks() {
        use crate::core::presence::Presence;
        let calm = Derived {
            presence: Presence::Available,
            in_meeting: Tri::Off,
            mic_in_use: Tri::Off,
            camera_in_use: Tri::Off,
            ..Derived::default()
        };
        assert_eq!(moment(&calm), Moment::Quiet);
        // Unknown meeting state, camera or microphone: not free (decision 23-12-2026).
        assert_eq!(moment(&Derived::default()), Moment::Unsure);
        for unsure in [
            Derived {
                in_meeting: Tri::Unknown,
                ..calm
            },
            Derived {
                mic_in_use: Tri::Unknown,
                ..calm
            },
            Derived {
                camera_in_use: Tri::Unknown,
                ..calm
            },
            Derived {
                mic_in_use: Tri::On,
                ..calm
            },
            Derived {
                camera_in_use: Tri::On,
                ..calm
            },
        ] {
            assert_eq!(moment(&unsure), Moment::Unsure, "{unsure:?}");
        }
        for meeting in [
            Derived {
                in_meeting: Tri::On,
                ..calm
            },
            Derived {
                presence: Presence::InACall,
                ..calm
            },
            Derived {
                presence: Presence::InAMeeting,
                ..calm
            },
            Derived {
                presence: Presence::Presenting,
                in_meeting: Tri::Unknown,
                mic_in_use: Tri::Unknown,
                ..calm
            },
        ] {
            assert_eq!(moment(&meeting), Moment::Meeting, "{meeting:?}");
        }
    }

    #[test]
    fn quiet_gate_needs_an_unbroken_hold() {
        let mut g = QuietGate::default();
        let t0 = Instant::now();
        assert!(!g.observe(Moment::Quiet, t0, false));
        let almost = t0 + Duration::from_secs(QUIET_HOLD.as_secs() - 1);
        assert!(!g.observe(Moment::Quiet, almost, false));
        // A call, or an unknown camera, in between starts the hold again.
        assert!(!g.observe(Moment::Meeting, t0 + QUIET_HOLD, false));
        let t1 = t0 + QUIET_HOLD + Duration::from_secs(1);
        assert!(!g.observe(Moment::Quiet, t1, false));
        assert!(!g.observe(Moment::Unsure, t1 + QUIET_HOLD, false));
        let t2 = t1 + QUIET_HOLD + Duration::from_secs(1);
        assert!(!g.observe(Moment::Quiet, t2, false));
        assert!(g.observe(Moment::Quiet, t2 + QUIET_HOLD, false));
        // Unknown never installs before the deadline, however long it lasts.
        let mut g = QuietGate::default();
        for m in 0..10_000 {
            assert!(!g.observe(Moment::Unsure, t0 + Duration::from_secs(m * 30), false));
        }
    }

    #[test]
    fn after_the_deadline_anything_but_a_known_meeting_installs() {
        let t0 = Instant::now();
        let mut g = QuietGate::default();
        assert!(g.observe(Moment::Unsure, t0, true));
        assert!(g.observe(Moment::Quiet, t0, true));
        // A known meeting or call: never, also when overdue.
        let mut g = QuietGate::default();
        for m in 0..10_000 {
            assert!(!g.observe(Moment::Meeting, t0 + Duration::from_secs(m * 30), true));
        }
        let day = QUIET_DEADLINE.as_secs();
        assert!(!quiet_overdue(1_000, 1_000 + day - 1));
        assert!(quiet_overdue(1_000, 1_000 + day));
        // A clock set back does not make it overdue.
        assert!(!quiet_overdue(1_000 + day, 1_000));
    }

    #[test]
    fn the_ready_marker_survives_a_restart_and_nothing_else() {
        let v = Version(0, 3, 0);
        let text = format_ready_marker(v, 1_766_000_000);
        assert_eq!(text, "v0.3.0 1766000000\n");
        assert_eq!(parse_ready_marker(&text), Some((v, 1_766_000_000)));
        for bad in [
            "",
            "v0.3.0 1766000000",
            "v0.3.0  1766000000\n",
            "v0.3.0 -1\n",
            "v0.3.0 1766000000\r\n",
            "0.3.0 1766000000\n",
            "v0.3.0 1766000000\nextra",
            "v0.3.0 123456789012345678901\n",
            "v0.3.0 \n",
        ] {
            assert_eq!(parse_ready_marker(bad), None, "{bad:?}");
        }
        let now = 1_766_050_000;
        // The same version keeps its start; another version, no marker or a time in the
        // future starts now.
        assert_eq!(
            ready_since(Some((v, 1_766_000_000)), v, now),
            (1_766_000_000, false)
        );
        assert_eq!(
            ready_since(Some((Version(0, 2, 9), 1)), v, now),
            (now, true)
        );
        assert_eq!(ready_since(None, v, now), (now, true));
        assert_eq!(ready_since(Some((v, now + 1)), v, now), (now, true));
    }

    #[test]
    fn update_question_is_escaped_and_answers_only_on_buttons() {
        let xml = question_toast_xml(Lang::En, Version(1, 2, 3), "<b>&\"x\"</b>");
        assert!(xml.contains("Teams HA Link 1.2.3 is available"));
        assert!(xml.contains("&lt;b&gt;&amp;"));
        assert!(!xml.contains("<b>"));
        assert!(xml.contains(ARG_INSTALL) && xml.contains(ARG_LATER));
        assert_eq!(question_answer(ARG_INSTALL), Some(true));
        assert_eq!(question_answer(ARG_LATER), Some(false));
        assert_eq!(question_answer(""), None);
        assert_eq!(question_answer("thl-update-install "), None);
    }

    #[test]
    fn state_machine_never_offers_a_downgrade_or_the_same_version() {
        let mut u = Updater::new(V021, UpdateMode::Ask);
        for v in [V021, Version(0, 2, 0), Version(0, 1, 9)] {
            u.handle(Event::Check { manual: false });
            assert_eq!(u.handle(Event::Checked(Some(rel(v)))), vec![]);
            u.handle(Event::Check { manual: true });
            assert_eq!(
                u.handle(Event::Checked(Some(rel(v)))),
                vec![Action::UpToDate]
            );
        }
        u.handle(Event::Check { manual: true });
        assert_eq!(u.handle(Event::Checked(None)), vec![Action::UpToDate]);
        u.handle(Event::Check { manual: true });
        assert_eq!(u.handle(Event::CheckFailed), vec![Action::Failed]);
        u.handle(Event::Check { manual: false });
        assert_eq!(u.handle(Event::CheckFailed), vec![]);
        assert_eq!(u.phase(), &Phase::Idle);
    }

    /// #93 review M1: a failed download or install is retried on the next checks, at most
    /// `MAX_ATTEMPTS` times per version; a failed verification is refused at once.
    #[test]
    fn state_machine_retries_downloads_and_installs_a_few_times() {
        let r = rel(Version(0, 3, 0));
        let mut u = Updater::new(V021, UpdateMode::Auto);
        let to_download = |u: &mut Updater| {
            u.handle(Event::Check { manual: false });
            u.handle(Event::Checked(Some(r.clone())))
        };
        // Download fails twice, then the install fails once: three attempts in all.
        assert_eq!(to_download(&mut u), vec![Action::StartDownload(r.clone())]);
        assert_eq!(
            u.handle(Event::DownloadFailed),
            vec![Action::Discard, Action::Failed]
        );
        assert_eq!(to_download(&mut u), vec![Action::StartDownload(r.clone())]);
        u.handle(Event::DownloadFailed);
        assert_eq!(to_download(&mut u), vec![Action::StartDownload(r.clone())]);
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        u.handle(Event::Quiet);
        assert_eq!(u.phase(), &Phase::Installing(r.clone()));
        u.handle(Event::InstallFailed);
        // Now refused until a restart, or a manual check.
        assert_eq!(to_download(&mut u), vec![]);
        u.handle(Event::Check { manual: true });
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        // A newer version starts with its own count.
        let newer = rel(Version(0, 3, 1));
        u.handle(Event::DownloadFailed);
        u.handle(Event::Check { manual: false });
        assert_eq!(
            u.handle(Event::Checked(Some(newer.clone()))),
            vec![Action::StartDownload(newer.clone())]
        );
        u.handle(Event::DownloadFailed);
        u.handle(Event::Check { manual: false });
        assert_eq!(
            u.handle(Event::Checked(Some(newer.clone()))),
            vec![Action::StartDownload(newer)]
        );

        // A failed verification: refused at once.
        let mut u = Updater::new(V021, UpdateMode::Auto);
        to_download(&mut u);
        u.handle(Event::Downloaded);
        u.handle(Event::VerifyFailed);
        assert_eq!(to_download(&mut u), vec![]);
        // A failed handover (rolled back): refused at once.
        let mut u = Updater::new(V021, UpdateMode::Auto);
        to_download(&mut u);
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        u.handle(Event::Quiet);
        u.handle(Event::HandoverFailed);
        assert_eq!(to_download(&mut u), vec![]);
    }

    #[test]
    fn state_machine_refusals_and_later() {
        let r = rel(Version(0, 3, 0));
        // A refused download is discarded and not tried again automatically.
        let mut u = Updater::new(V021, UpdateMode::Ask);
        u.handle(Event::Check { manual: false });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        assert_eq!(
            u.handle(Event::VerifyFailed),
            vec![Action::Discard, Action::Failed]
        );
        u.handle(Event::Check { manual: false });
        assert_eq!(u.handle(Event::Checked(Some(r.clone()))), vec![]);
        // A manual check tries again.
        u.handle(Event::Check { manual: true });
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        assert_eq!(
            u.handle(Event::DownloadFailed),
            vec![Action::Discard, Action::Failed]
        );

        // Later: discarded, not asked again automatically, but after a manual check.
        let mut u = Updater::new(V021, UpdateMode::Ask);
        u.handle(Event::Check { manual: false });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        assert_eq!(u.handle(Event::Later), vec![Action::Discard]);
        u.handle(Event::Check { manual: false });
        assert_eq!(u.handle(Event::Checked(Some(r.clone()))), vec![]);
        // An even newer version is offered again.
        let newer = rel(Version(0, 3, 1));
        u.handle(Event::Check { manual: false });
        assert_eq!(
            u.handle(Event::Checked(Some(newer.clone()))),
            vec![Action::StartDownload(newer)]
        );
    }

    #[test]
    fn state_machine_ignores_events_out_of_order_and_respects_the_setting() {
        let mut u = Updater::new(V021, UpdateMode::Off);
        // Off: no automatic check, a manual one still runs.
        assert_eq!(u.handle(Event::Check { manual: false }), vec![]);
        assert_eq!(
            u.handle(Event::Check { manual: true }),
            vec![Action::StartCheck]
        );
        assert!(u.checking_manually());
        // A second check while one runs is ignored.
        assert_eq!(u.handle(Event::Check { manual: true }), vec![]);
        assert_eq!(u.set_mode(UpdateMode::Ask), vec![]);
        let r = rel(Version(1, 0, 0));
        u.handle(Event::Checked(Some(r.clone())));
        // Install before verification, or a stray Verified while downloading: ignored.
        assert_eq!(u.handle(Event::Install), vec![]);
        assert_eq!(u.handle(Event::Verified), vec![]);
        assert_eq!(u.phase(), &Phase::Downloading(r.clone()));
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        // Asking: an automatic check does nothing, a manual one asks again.
        assert_eq!(u.handle(Event::Check { manual: false }), vec![]);
        assert_eq!(
            u.handle(Event::Check { manual: true }),
            vec![Action::Ask(r.clone())]
        );
        assert_eq!(u.phase(), &Phase::Asking(r));
    }

    #[test]
    fn only_unavailable_revocation_is_retried() {
        assert!(revocation_unavailable(0x8009_2012));
        assert!(revocation_unavailable(0x8009_2013));
        assert!(revocation_unavailable(0x800B_010E));
        // Revoked, untrusted root, bad digest, not signed: refused at once.
        for c in [
            0x800B_010C,
            0x8009_2010,
            0x800B_0109,
            0x8009_6010,
            0x800B_0100,
            0,
        ] {
            assert!(!revocation_unavailable(c), "{c:#x}");
        }
    }

    #[test]
    fn user_agent_is_generic() {
        assert_eq!(
            user_agent(),
            format!("TeamsHaLink/{}", crate::core::APP_VERSION)
        );
    }

    #[test]
    fn arch_names() {
        assert_eq!(Arch::X64.machine(), 0x8664);
        assert_eq!(Arch::Arm64.machine(), 0xAA64);
        assert_eq!(
            Arch::X64.sha256_name(),
            format!("{}.sha256", Arch::X64.asset_name())
        );
        assert_eq!(
            Arch::Arm64.sha256_name(),
            format!("{}.sha256", Arch::Arm64.asset_name())
        );
    }

    #[test]
    fn install_retries_double_and_the_start_is_confirmed() {
        // N-2: each failed attempt doubles the window, also with a good check in between.
        let lo = |n| attempt_delay(n, 0);
        let hi = |n| attempt_delay(n, u64::MAX);
        assert_eq!(lo(1), RETRY_BASE / 2);
        assert!(hi(1) <= RETRY_BASE);
        assert_eq!(lo(2), RETRY_BASE);
        assert_eq!(lo(3), RETRY_BASE * 2);
        assert!(hi(30) <= CHECK_INTERVAL);
        let mut s = Schedule::default();
        s.after(CheckResult::Failed, 0);
        assert_eq!(s.after(CheckResult::Retry(lo(2)), 0), lo(2));
        assert_eq!(
            s.failures(),
            1,
            "a retry leaves the failed-check count alone"
        );

        let v = Version(0, 3, 0);
        let mut u = Updater::new(Version(0, 2, 2), UpdateMode::Auto);
        assert_eq!(u.attempts_for(v), 0);
        u.refuse(v);
        u.handle(Event::Check { manual: false });
        assert!(
            u.handle(Event::Checked(Some(rel(v)))).is_empty(),
            "refused after a rollback"
        );

        // M-1: only versions from 0.2.2 report their start.
        assert!(!confirms_start(Version(0, 2, 1)));
        assert!(confirms_start(Version(0, 2, 2)));
        assert!(confirms_start(Version(1, 0, 0)));
        assert_eq!(
            start_event_name("0123456789abcdef").as_deref(),
            Some("Local\\TeamsHaLink-start-0123456789abcdef")
        );
        assert_eq!(start_event_name("0123456789ABCDEF"), None);
        assert_eq!(start_event_name("..\\x"), None);
        // The watch's report to the next run.
        let text = format_watch_result(v, 1234, WatchOutcome::RolledBack, "no start report\r\nx");
        assert_eq!(text, "v0.3.0 1234\nrolled-back no start report  x\n");
        assert_eq!(
            parse_watch_result(&text),
            Some((
                v,
                1234,
                WatchOutcome::RolledBack,
                "no start report  x".into()
            ))
        );
        let long = format_watch_result(v, 1, WatchOutcome::Unwatched, &"é".repeat(400));
        assert!(long.len() <= "v0.3.0 1\nunwatched \n".len() + 300);
        assert!(parse_watch_result(&long).is_some());
        assert_eq!(parse_watch_result("v0.3.0 1\nexploded\n"), None);
        assert_eq!(parse_watch_result("v0.3.0 1\nrolled-back\nmore\n"), None);
        assert_eq!(parse_watch_result("v0.3.0 1\nrolled-back"), None);
        assert_eq!(
            parse_watch_result("v0.3.0 1\nalready-running\n"),
            Some((v, 1, WatchOutcome::AlreadyRunning, String::new()))
        );
        assert_eq!(
            parse_watch_result("v0.3.0 1\nold-stayed the old copy did not quit\n"),
            Some((
                v,
                1,
                WatchOutcome::OldStayed,
                "the old copy did not quit".into()
            ))
        );
        for o in WatchOutcome::ALL {
            let text = format_watch_result(v, 7, o, "why");
            assert_eq!(parse_watch_result(&text), Some((v, 7, o, "why".into())));
        }
        assert_eq!(
            parse_watch_result("v0.3.0 1\nstarted\n"),
            Some((v, 1, WatchOutcome::Started, String::new()))
        );
        let t = confirm_token().expect("system random");
        assert!(crate::core::install::is_confirm_token(&t));
        assert_ne!(Some(t), confirm_token());
    }

    /// Only a version that ran and failed is refused; an old copy that did not quit in
    /// time puts the previous version back without refusing the new one (#93 review L2),
    /// until it happened `MAX_OLD_STAYED` times for that version (#98).
    #[test]
    fn watch_failure_outcomes() {
        assert_eq!(
            watch_failure_outcome(StartFailure::NewFailed, true, 0),
            (WatchOutcome::RolledBack, true)
        );
        assert_eq!(
            watch_failure_outcome(StartFailure::OldStayed, true, 1),
            (WatchOutcome::OldStayed, false)
        );
        assert_eq!(
            watch_failure_outcome(StartFailure::OldStayed, true, MAX_OLD_STAYED - 1),
            (WatchOutcome::OldStayed, false)
        );
        assert_eq!(
            watch_failure_outcome(StartFailure::OldStayed, true, MAX_OLD_STAYED),
            (WatchOutcome::OldStayedRefused, true)
        );
        assert_eq!(
            watch_failure_outcome(StartFailure::OldStayed, true, u64::MAX),
            (WatchOutcome::OldStayedRefused, true)
        );
        for f in [StartFailure::NewFailed, StartFailure::OldStayed] {
            for n in [0, 1, MAX_OLD_STAYED, u64::MAX] {
                assert_eq!(
                    watch_failure_outcome(f, false, n),
                    (WatchOutcome::RollbackFailed, false)
                );
            }
        }
    }

    /// The old-stayed count is per version and survives restarts through its marker (#98).
    #[test]
    fn old_stayed_is_counted_per_version() {
        let v = Version(0, 3, 0);
        let mut marker = None;
        let mut outcomes = Vec::new();
        for _ in 0..MAX_OLD_STAYED {
            let n = next_old_stayed_count(marker, v);
            // Written in the ready marker's format and read back, as the watch does.
            marker = parse_ready_marker(&format_ready_marker(v, n));
            outcomes.push(watch_failure_outcome(StartFailure::OldStayed, true, n));
        }
        assert_eq!(
            outcomes,
            vec![
                (WatchOutcome::OldStayed, false),
                (WatchOutcome::OldStayed, false),
                (WatchOutcome::OldStayedRefused, true),
            ]
        );
        // Another version starts again at 1, and a broken count cannot overflow.
        assert_eq!(next_old_stayed_count(marker, Version(0, 3, 1)), 1);
        assert_eq!(next_old_stayed_count(None, v), 1);
        assert_eq!(next_old_stayed_count(Some((v, u64::MAX)), v), u64::MAX);
        // The notification (T::UpdateNotQuit) names these numbers.
        assert_eq!(MAX_OLD_STAYED, 3);
        assert_eq!(OLD_EXIT_WAIT, Duration::from_secs(120));
    }

    /// After a rollback the watch deletes only the markers of the version it watched (#98).
    #[test]
    fn markers_are_matched_by_version() {
        let v = Version(0, 3, 0);
        assert!(marker_is_for(Some((v, 1)), v));
        assert!(!marker_is_for(Some((Version(0, 3, 1), 1)), v));
        assert!(!marker_is_for(None, v));
    }

    /// After a rollback, exactly one copy is left running (#98): a copy is started unless
    /// the old copy still runs (it stays, now that the update is undone) or the user quit
    /// it; a failed rollback always starts one.
    #[test]
    fn a_copy_is_started_after_a_rollback_only_when_none_runs() {
        use OldCopyEnd::{Exited, Running};
        let quit_for_update = Some(u32::from(EXIT_QUIT_FOR_UPDATE));
        assert!(start_copy_after_rollback(true, Exited(quit_for_update)));
        assert!(start_copy_after_rollback(true, Exited(None)));
        assert!(start_copy_after_rollback(true, Exited(Some(2))), "a crash");
        assert!(!start_copy_after_rollback(true, Exited(Some(0))), "Quit");
        assert!(!start_copy_after_rollback(true, Running));
        for end in [
            Running,
            Exited(None),
            Exited(Some(0)),
            Exited(quit_for_update),
        ] {
            assert!(start_copy_after_rollback(false, end));
        }
        // The exit codes the watch tells apart differ from each other and from a crash.
        assert_ne!(EXIT_QUIT_FOR_UPDATE, 0);
        assert_ne!(EXIT_QUIT_FOR_UPDATE, EXIT_ALREADY_RUNNING);
        assert_ne!(EXIT_QUIT_FOR_UPDATE, 2);
        // The grace for a copy that was already quitting is far longer than its quit.
        assert!(OLD_QUIT_GRACE >= crate::core::engine::SHUTDOWN_GUI_WAIT * 10);
    }

    /// After a rollback the watch waits a short grace for an old copy that can stay, and
    /// without a limit for one that cannot (failed rollback, any failure: #102 review K2).
    #[test]
    fn the_wait_for_the_old_copy_after_a_rollback() {
        assert_eq!(old_copy_wait_after_rollback(true), Some(OLD_QUIT_GRACE));
        assert_eq!(old_copy_wait_after_rollback(false), None);
        // After that wait a failed rollback always starts a copy, so the old copy has quit.
        assert!(start_copy_after_rollback(
            false,
            OldCopyEnd::Exited(Some(4))
        ));
    }

    /// A copy whose update was undone only takes the report of that update (#102 review
    /// K1): not a stale `started` of an earlier update, nor one about another version.
    #[test]
    fn an_undone_update_reads_only_its_own_report() {
        let v = Version(0, 3, 0);
        for o in WatchOutcome::ALL {
            assert_eq!(undone_report_matches(v, v, o), o != WatchOutcome::Started);
            assert!(!undone_report_matches(v, Version(0, 2, 9), o));
        }
    }

    /// An install that was undone because this copy did not quit returns to idle without
    /// refusing the version, so a later check tries it again (#98).
    #[test]
    fn an_undone_install_goes_back_to_idle() {
        let r = rel(Version(0, 3, 0));
        let mut u = Updater::new(Version(0, 2, 2), UpdateMode::Auto);
        u.handle(Event::Check { manual: false });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        u.handle(Event::Quiet);
        assert_eq!(u.phase(), &Phase::Installing(r.clone()));
        assert_eq!(u.handle(Event::InstallUndone), vec![Action::Discard]);
        assert_eq!(u.phase(), &Phase::Idle);
        assert_eq!(u.attempts_for(r.version), 0);
        // Not refused: the next automatic check downloads it again.
        u.handle(Event::Check { manual: false });
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        // Out of place, it changes nothing.
        let mut idle = Updater::new(Version(0, 2, 2), UpdateMode::Auto);
        assert_eq!(idle.handle(Event::InstallUndone), vec![]);
        assert_eq!(idle.phase(), &Phase::Idle);
    }

    #[test]
    fn install_now_skips_the_quiet_moment() {
        let r = rel(Version(0, 3, 0));
        let mut u = Updater::new(Version(0, 2, 2), UpdateMode::Auto);
        u.handle(Event::Check { manual: true });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        assert_eq!(u.phase(), &Phase::Waiting(r.clone()));
        assert_eq!(
            u.handle(Event::Install),
            vec![Action::StartInstall(r.clone())]
        );
        assert_eq!(u.phase(), &Phase::Installing(r.clone()));
        // Nothing to install when nothing waits.
        let mut idle = Updater::new(Version(0, 2, 2), UpdateMode::Auto);
        assert_eq!(idle.handle(Event::Install), vec![]);
        assert_eq!(idle.phase(), &Phase::Idle);
    }

    // ------------------------------------------------------------------ #94: Home Assistant

    fn remote(id: &str) -> Event {
        Event::Remote { id: id.into() }
    }

    fn answer(id: &str, r: RemoteResult) -> Action {
        Action::Answer(RemoteAnswer::new(id, r))
    }

    /// #94: `off` refuses every request, in every phase; nothing is checked.
    #[test]
    fn remote_request_with_updates_off_is_disabled() {
        let mut u = Updater::new(V021, UpdateMode::Off);
        assert_eq!(
            u.handle(remote("a")),
            vec![answer("a", RemoteResult::Disabled)]
        );
        assert_eq!(u.phase(), &Phase::Idle);
        // Also while a manual check asks (off asks after a manual check).
        let r = rel(Version(0, 3, 0));
        u.handle(Event::Check { manual: true });
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        u.handle(Event::Verified);
        assert_eq!(u.phase(), &Phase::Asking(r.clone()));
        assert_eq!(
            u.handle(remote("b")),
            vec![answer("b", RemoteResult::Disabled)]
        );
        assert_eq!(u.phase(), &Phase::Asking(r));
    }

    /// #94: `auto` checks now, but the install still waits for a quiet moment.
    #[test]
    fn remote_request_in_auto_checks_and_waits_for_a_quiet_moment() {
        let mut u = Updater::new(V021, UpdateMode::Auto);
        let r = rel(Version(0, 3, 0));
        assert_eq!(
            u.handle(remote("a")),
            vec![answer("a", RemoteResult::Checking), Action::StartCheck]
        );
        assert!(!u.checking_manually());
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        assert_eq!(
            u.handle(Event::Downloaded),
            vec![Action::StartVerify(r.clone())]
        );
        assert_eq!(
            u.handle(Event::Verified),
            vec![
                Action::WaitForQuiet(r.clone()),
                answer("a", RemoteResult::Waiting(r.version))
            ]
        );
        // Another request while it waits: the same answer, and still no install.
        assert_eq!(
            u.handle(remote("b")),
            vec![answer("b", RemoteResult::Waiting(r.version))]
        );
        assert_eq!(u.phase(), &Phase::Waiting(r.clone()));
        // Only a quiet moment installs, and that answers nobody again.
        assert_eq!(
            u.handle(Event::Quiet),
            vec![Action::StartInstall(r.clone())]
        );
        assert_eq!(
            u.handle(remote("c")),
            vec![answer("c", RemoteResult::Refused(Refusal::Busy))]
        );
    }

    /// #94: `ask` checks now and shows the question; only Install installs.
    #[test]
    fn remote_request_in_ask_shows_the_question() {
        let mut u = Updater::new(V021, UpdateMode::Ask);
        let r = rel(Version(0, 3, 0));
        u.handle(remote("a"));
        u.handle(Event::Checked(Some(r.clone())));
        u.handle(Event::Downloaded);
        assert_eq!(
            u.handle(Event::Verified),
            vec![
                Action::Ask(r.clone()),
                answer("a", RemoteResult::Asked(r.version))
            ]
        );
        // Asked again: the question is shown again.
        assert_eq!(
            u.handle(remote("b")),
            vec![
                Action::Ask(r.clone()),
                answer("b", RemoteResult::Asked(r.version))
            ]
        );
        // Later: the automatic check does not ask again, a request from HA does.
        assert_eq!(u.handle(Event::Later), vec![Action::Discard]);
        u.handle(Event::Check { manual: false });
        assert_eq!(u.handle(Event::Checked(Some(r.clone()))), vec![]);
        u.handle(remote("c"));
        assert_eq!(
            u.handle(Event::Checked(Some(r.clone()))),
            vec![Action::StartDownload(r.clone())]
        );
        u.handle(Event::Downloaded);
        assert_eq!(
            u.handle(Event::Verified),
            vec![
                Action::Ask(r.clone()),
                answer("c", RemoteResult::Asked(r.version))
            ]
        );
        // The user's Install installs.
        assert_eq!(u.handle(Event::Install), vec![Action::StartInstall(r)]);
    }

    /// #94: up to date, failures and a refused version all end the request.
    #[test]
    fn remote_request_final_answers() {
        for mode in [UpdateMode::Auto, UpdateMode::Ask] {
            let mut u = Updater::new(V021, mode);
            // No release, or the same version: up to date. No About-tab status (that is
            // for the manual check only).
            u.handle(remote("a"));
            assert_eq!(
                u.handle(Event::Checked(None)),
                vec![answer("a", RemoteResult::UpToDate)]
            );
            u.handle(remote("a2"));
            assert_eq!(
                u.handle(Event::Checked(Some(rel(V021)))),
                vec![answer("a2", RemoteResult::UpToDate)]
            );
            // A failed check.
            u.handle(remote("b"));
            assert_eq!(
                u.handle(Event::CheckFailed),
                vec![answer("b", RemoteResult::Failed)]
            );
            assert_eq!(u.phase(), &Phase::Idle);
            // A failed download.
            let r = rel(Version(0, 3, 0));
            u.handle(remote("c"));
            u.handle(Event::Checked(Some(r.clone())));
            assert_eq!(
                u.handle(Event::DownloadFailed),
                vec![
                    Action::Discard,
                    Action::Failed,
                    answer("c", RemoteResult::Failed)
                ]
            );
            // A failed verification refuses the version for the session...
            u.handle(remote("d"));
            u.handle(Event::Checked(Some(r.clone())));
            u.handle(Event::Downloaded);
            assert_eq!(
                u.handle(Event::VerifyFailed),
                vec![
                    Action::Discard,
                    Action::Failed,
                    answer("d", RemoteResult::Failed)
                ]
            );
            // ... and a request does not try it again (a manual check on the PC would).
            u.handle(remote("e"));
            assert_eq!(
                u.handle(Event::Checked(Some(r.clone()))),
                vec![answer("e", RemoteResult::Refused(Refusal::VersionRefused))]
            );
            assert_eq!(u.phase(), &Phase::Idle);
            // A newer version than the refused one is fine.
            let newer = rel(Version(0, 3, 1));
            u.handle(remote("f"));
            assert_eq!(
                u.handle(Event::Checked(Some(newer.clone()))),
                vec![Action::StartDownload(newer)]
            );
        }
    }

    /// #94: a request while the updater is busy is refused, and the running work goes on
    /// unchanged; a manual check during a request's check is ignored as before.
    #[test]
    fn remote_request_while_busy() {
        let r = rel(Version(0, 3, 0));
        let mut u = Updater::new(V021, UpdateMode::Auto);
        u.handle(Event::Check { manual: false });
        assert_eq!(
            u.handle(remote("a")),
            vec![answer("a", RemoteResult::Refused(Refusal::Busy))]
        );
        assert_eq!(u.phase(), &Phase::Checking { manual: false });
        // That scheduled check's result answers nobody.
        assert_eq!(u.handle(Event::Checked(None)), vec![]);
        u.handle(Event::Check { manual: true });
        assert_eq!(
            u.handle(remote("b")),
            vec![answer("b", RemoteResult::Refused(Refusal::Busy))]
        );
        assert!(u.checking_manually());
        u.handle(Event::Checked(Some(r.clone())));
        for ev in [Event::Downloaded, Event::Verified] {
            assert_eq!(
                u.handle(remote("c")),
                vec![answer("c", RemoteResult::Refused(Refusal::Busy))]
            );
            u.handle(ev);
        }
        // A request's own check: a second request is busy, a manual check is ignored.
        let mut u = Updater::new(V021, UpdateMode::Ask);
        u.handle(remote("d"));
        assert_eq!(
            u.handle(remote("e")),
            vec![answer("e", RemoteResult::Refused(Refusal::Busy))]
        );
        assert_eq!(u.handle(Event::Check { manual: true }), vec![]);
        assert_eq!(
            u.handle(Event::Checked(None)),
            vec![answer("d", RemoteResult::UpToDate)]
        );
        // Switching to off while a request's update downloads: it asks, as with a
        // manual check, and says so.
        u.handle(remote("f"));
        u.handle(Event::Checked(Some(r.clone())));
        assert_eq!(u.set_mode(UpdateMode::Off), vec![]);
        u.handle(Event::Downloaded);
        assert_eq!(
            u.handle(Event::Verified),
            vec![
                Action::Ask(r.clone()),
                answer("f", RemoteResult::Asked(r.version))
            ]
        );
    }

    /// #94: no request ever makes the updater install by itself: across all modes and
    /// phases, a request yields no `StartInstall`.
    #[test]
    fn remote_request_never_installs() {
        let r = rel(Version(0, 3, 0));
        for mode in [UpdateMode::Auto, UpdateMode::Ask, UpdateMode::Off] {
            let mut u = Updater::new(V021, mode);
            let steps: Vec<Event> = vec![
                Event::Check { manual: true },
                Event::Checked(Some(r.clone())),
                Event::Downloaded,
                Event::Verified,
            ];
            for ev in steps {
                let acts = u.handle(remote("x"));
                assert!(
                    !acts.iter().any(|a| matches!(a, Action::StartInstall(_))),
                    "{mode:?} {:?}",
                    u.phase()
                );
                u.handle(ev);
            }
            let acts = u.handle(remote("y"));
            assert!(!acts.iter().any(|a| matches!(a, Action::StartInstall(_))));
        }
    }
}
