//! rustls client configuration.
//!
//! * Verification is on by default, against the Windows certificate store (via
//!   `rustls-native-certs`) plus an optional user-supplied CA file.
//! * "Allow self-signed" is an explicit opt-in: the chain is still checked first; if that
//!   fails, the broker certificate is pinned by its SHA-256 fingerprint (trust on first use,
//!   #15). The first certificate seen is accepted and remembered; a different certificate
//!   is refused until the user trusts it. Handshake signatures are always verified.
//! * There is never a silent fallback to plaintext.

use std::sync::{Arc, Mutex};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};

/// Maximum size of a CA file.
pub const MAX_CA_FILE: usize = 1024 * 1024;

/// Why TLS could not be set up. The window says the kind in the user's language and shows
/// the text from Windows or the TLS library as it is; the log uses the English `Display`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsError {
    NoRoots,
    /// The CA file could not be read; the text is from Windows.
    CaFileUnreadable(String),
    CaFileTooLarge,
    CaFileNoCertificates,
    /// The CA file is not valid PEM or holds a certificate that cannot be used; the text
    /// is from the PEM parser or rustls.
    CaFileInvalid(String),
    /// rustls refused the configuration; the text is from rustls.
    Rustls(String),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TlsError::NoRoots => write!(f, "no trusted root certificates available"),
            TlsError::CaFileUnreadable(e) | TlsError::CaFileInvalid(e) => {
                write!(f, "CA file: {e}")
            }
            TlsError::CaFileTooLarge => write!(f, "CA file too large"),
            TlsError::CaFileNoCertificates => write!(f, "CA file: no certificates found"),
            TlsError::Rustls(e) => write!(f, "TLS setup: {e}"),
        }
    }
}

impl std::error::Error for TlsError {}

/// The *ring* provider. rustls marks it deprecated because it has no post-quantum key
/// exchange; the alternative (aws-lc-rs) needs a C/CMake/NASM toolchain for the Windows
/// cross builds. Classical TLS 1.2/1.3 with *ring* is still secure today; revisit when a
/// pure-Rust PQ provider is available.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Parses PEM certificates from a CA file's contents.
pub fn parse_ca_pem(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    if pem.len() > MAX_CA_FILE {
        return Err(TlsError::CaFileTooLarge);
    }
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .map_err(|e| TlsError::CaFileInvalid(format!("{e:?}")))?;
    if certs.is_empty() {
        return Err(TlsError::CaFileNoCertificates);
    }
    Ok(certs)
}

/// Loads the platform's trusted roots.
pub fn native_roots() -> Vec<CertificateDer<'static>> {
    let res = rustls_native_certs::load_native_certs();
    if !res.errors.is_empty() {
        tracing::warn!(
            count = res.errors.len(),
            "some system certificates could not be loaded"
        );
    }
    res.certs
}

/// SHA-256 fingerprint of a certificate (DER).
pub type Fingerprint = [u8; 32];

/// SHA-256 of a DER certificate.
pub fn fingerprint(der: &[u8]) -> Fingerprint {
    let d = ring::digest::digest(&ring::digest::SHA256, der);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// Parses a stored fingerprint: 64 hex digits, optionally separated by colons, spaces around
/// it ignored.
pub fn parse_fingerprint(s: &str) -> Option<Fingerprint> {
    let hex: String = s.trim().chars().filter(|c| *c != ':').collect();
    // `from_str_radix` alone also takes a plus sign.
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Lowercase hex without separators (the stored form).
pub fn fingerprint_hex(fp: &Fingerprint) -> String {
    super::settings::to_hex(fp)
}

/// `AB:CD:...`, the form `openssl x509 -noout -fingerprint -sha256` prints.
pub fn fingerprint_display(fp: &Fingerprint) -> String {
    fp.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Certificate pin for "allow self-signed" (trust on first use). Without a stored pin the
/// first certificate seen becomes the pin, so later handshakes on the same connection (the
/// MQTT task reconnects by itself) must present the same certificate.
#[derive(Debug, Default)]
pub struct CertPin {
    state: Mutex<PinState>,
}

#[derive(Debug, Default)]
struct PinState {
    pinned: Option<Fingerprint>,
    /// The pin was learned here rather than stored.
    learned: bool,
    /// Fingerprint of the last certificate that did not pass the normal chain check.
    seen: Option<Fingerprint>,
}

impl CertPin {
    /// `pinned` = the trusted fingerprint; `None` = trust the first certificate seen.
    pub fn new(pinned: Option<Fingerprint>) -> Self {
        Self {
            state: Mutex::new(PinState {
                pinned,
                learned: false,
                seen: None,
            }),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut PinState) -> R) -> R {
        let mut g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut g)
    }

    pub fn pinned(&self) -> Option<Fingerprint> {
        self.with(|s| s.pinned)
    }

    /// The pin learned on first use, if any.
    pub fn learned(&self) -> Option<Fingerprint> {
        self.with(|s| s.pinned.filter(|_| s.learned))
    }

    /// The last certificate that was checked against the pin (not chain-verified).
    pub fn seen(&self) -> Option<Fingerprint> {
        self.with(|s| s.seen)
    }

    /// Whether `fp` is acceptable; records it as seen and pins it on first use.
    #[cfg(test)]
    pub(super) fn check(&self, fp: Fingerprint) -> bool {
        self.pin_check(fp).accepted()
    }

    /// Like [`Self::check`], and says whether this was the first use. Reading and pinning
    /// happen under one lock, so two handshakes at once cannot both see "first use"
    /// (review, #49).
    fn pin_check(&self, fp: Fingerprint) -> PinDecision {
        self.with(|s| {
            s.seen = Some(fp);
            match s.pinned {
                Some(p) if p == fp => PinDecision::Matched,
                Some(_) => PinDecision::Refused,
                None => {
                    s.pinned = Some(fp);
                    s.learned = true;
                    PinDecision::Learned
                }
            }
        })
    }

    /// A certificate that passed the normal chain check: nothing to verify, but with no pin
    /// yet its fingerprint is learned, so a later self-signed certificate (a possible
    /// man-in-the-middle) is not taken as the first use. A pinned broker that renews its
    /// CA-signed certificate keeps working, because the chain check comes first.
    fn chain_verified(&self, fp: Fingerprint) -> PinDecision {
        self.with(|s| {
            // The last certificate seen passed the normal check: an earlier refused one is
            // no longer the reason for a disconnect, so it is not offered again (review N1).
            s.seen = None;
            if s.pinned.is_none() {
                s.pinned = Some(fp);
                s.learned = true;
                PinDecision::ChainLearned
            } else {
                PinDecision::Chain
            }
        })
    }

    /// A refused certificate change to report to the user: the last certificate seen when
    /// it differs from a pin that came from the saved settings. A pin learned on this
    /// connection and held only in memory is not reported: there is nothing stored to
    /// replace (review L7).
    pub fn refused_change(&self) -> Option<Fingerprint> {
        self.with(|s| match (s.pinned, s.seen) {
            (Some(pinned), Some(seen)) if pinned != seen && !s.learned => Some(seen),
            _ => None,
        })
    }

    /// The decision of the "allow self-signed" verifier for one certificate.
    #[cfg(test)]
    fn accept(&self, fp: Fingerprint, chain_ok: bool) -> bool {
        self.decide(fp, chain_ok).accepted()
    }

    /// The decision of the "allow self-signed" verifier, with what it learned.
    fn decide(&self, fp: Fingerprint, chain_ok: bool) -> PinDecision {
        if chain_ok {
            self.chain_verified(fp)
        } else {
            self.pin_check(fp)
        }
    }
}

/// What the pin made of one certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinDecision {
    /// Passed the normal check; no pin yet, so its fingerprint was learned.
    ChainLearned,
    /// Passed the normal check; a pin already existed.
    Chain,
    /// Not chain-verified; no pin yet, so it is trusted from now on (first use).
    Learned,
    /// Not chain-verified, but it is the pinned certificate.
    Matched,
    /// Not chain-verified and different from the pin.
    Refused,
}

#[cfg(test)]
impl PinDecision {
    fn accepted(self) -> bool {
        self != PinDecision::Refused
    }
}

/// Builds the client configuration. `self_signed` = the user allowed self-signed
/// certificates; the pin decides which one is trusted.
pub fn build_client_config(
    system_roots: Vec<CertificateDer<'static>>,
    extra_ca: Vec<CertificateDer<'static>>,
    self_signed: Option<Arc<CertPin>>,
) -> Result<ClientConfig, TlsError> {
    let mut roots = RootCertStore::empty();
    let (_added, _ignored) = roots.add_parsable_certificates(system_roots);
    for c in extra_ca {
        roots
            .add(c)
            .map_err(|e| TlsError::CaFileInvalid(e.to_string()))?;
    }
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsError::Rustls(e.to_string()))?;

    if let Some(pin) = self_signed {
        let inner = if roots.is_empty() {
            None
        } else {
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone())
                .build()
                .ok()
        };
        let verifier = Arc::new(SelfSignedAllowed {
            inner,
            pin,
            algs: provider.signature_verification_algorithms,
        });
        let mut cfg = builder
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        cfg.enable_sni = true;
        return Ok(cfg);
    }
    if roots.is_empty() {
        return Err(TlsError::NoRoots);
    }
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

/// Verifier used only when the user explicitly allowed self-signed certificates.
#[derive(Debug)]
struct SelfSignedAllowed {
    inner: Option<Arc<WebPkiServerVerifier>>,
    pin: Arc<CertPin>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for SelfSignedAllowed {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let chain_ok = self.inner.as_ref().is_some_and(|v| {
            v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
                .is_ok()
        });
        let fp = fingerprint(end_entity.as_ref());
        match self.pin.decide(fp, chain_ok) {
            PinDecision::ChainLearned => tracing::info!(
                fingerprint = %fingerprint_display(&fp),
                "broker certificate passed the normal check; remembering it in case a self-signed one shows up later"
            ),
            PinDecision::Learned => tracing::warn!(
                fingerprint = %fingerprint_display(&fp),
                "self-signed broker certificate seen for the first time: trusting it from now on"
            ),
            PinDecision::Refused => {
                tracing::error!(
                    fingerprint = %fingerprint_display(&fp),
                    "broker certificate CHANGED since it was trusted; refusing the connection until the user trusts the new one"
                );
                return Err(rustls::Error::InvalidCertificate(
                    CertificateError::ApplicationVerificationFailure,
                ));
            }
            PinDecision::Chain | PinDecision::Matched => {}
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_ca() {
        assert!(parse_ca_pem(b"not a certificate").is_err());
        assert!(parse_ca_pem(&vec![b'a'; MAX_CA_FILE + 1]).is_err());
    }

    #[test]
    fn no_roots_is_error_unless_self_signed() {
        assert!(matches!(
            build_client_config(vec![], vec![], None),
            Err(TlsError::NoRoots)
        ));
        assert!(build_client_config(vec![], vec![], Some(Arc::new(CertPin::default()))).is_ok());
    }

    #[test]
    fn fingerprint_forms_roundtrip() {
        let fp = fingerprint(b"certificate");
        let hex = fingerprint_hex(&fp);
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_fingerprint(&hex), Some(fp));
        let shown = fingerprint_display(&fp);
        assert_eq!(shown.len(), 95);
        assert_eq!(parse_fingerprint(&shown), Some(fp));
        assert_eq!(parse_fingerprint(""), None);
        assert_eq!(parse_fingerprint(&hex[..62]), None);
        assert_eq!(parse_fingerprint(&"zz".repeat(32)), None);
        assert_eq!(parse_fingerprint(&"+a".repeat(32)), None);
        assert_eq!(parse_fingerprint(&format!(" {hex}\n")), Some(fp));
    }

    #[test]
    fn first_use_is_decided_once_under_the_lock() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let pin = CertPin::new(None);
        assert_eq!(pin.decide(a, false), PinDecision::Learned);
        assert_eq!(pin.decide(a, false), PinDecision::Matched);
        assert_eq!(pin.decide(b, false), PinDecision::Refused);
        assert_eq!(pin.decide(b, true), PinDecision::Chain);
        let fresh = CertPin::new(None);
        assert_eq!(fresh.decide(b, true), PinDecision::ChainLearned);
        assert_eq!(fresh.decide(b, false), PinDecision::Matched);
        // Many handshakes at once: exactly one of them is the first use.
        let shared = Arc::new(CertPin::new(None));
        let firsts: usize = (0..8)
            .map(|_| {
                let p = Arc::clone(&shared);
                std::thread::spawn(move || p.decide(a, false) == PinDecision::Learned)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| usize::from(h.join().unwrap_or(false)))
            .sum();
        assert_eq!(firsts, 1);
    }

    #[test]
    fn pin_trusts_first_use_and_refuses_a_change() {
        let a = fingerprint(b"a");
        let b = fingerprint(b"b");
        let tofu = CertPin::new(None);
        assert_eq!(tofu.learned(), None);
        assert!(tofu.check(a));
        assert_eq!(tofu.seen(), Some(a));
        assert_eq!(tofu.learned(), Some(a));
        // Learned once: a reconnect on the same connection must show the same certificate.
        assert!(!tofu.check(b));
        assert!(tofu.check(a));
        let pinned = CertPin::new(Some(a));
        assert!(pinned.check(a));
        assert!(!pinned.check(b));
        assert_eq!(pinned.seen(), Some(b));
        assert_eq!(pinned.learned(), None);
    }

    #[test]
    fn ca_valid_certificate_is_learned_so_a_later_self_signed_one_is_refused() {
        let ca_signed = fingerprint(b"ca-signed");
        let self_signed = fingerprint(b"self-signed");
        let renewed = fingerprint(b"ca-signed-renewed");
        let pin = CertPin::new(None);
        // The normal chain check passes: accepted, and remembered.
        assert!(pin.accept(ca_signed, true));
        assert_eq!(pin.learned(), Some(ca_signed));
        // A self-signed certificate later is not "first use" any more.
        assert!(!pin.accept(self_signed, false));
        assert_eq!(pin.seen(), Some(self_signed));
        // A renewed CA-signed certificate passes the chain check and keeps working.
        assert!(pin.accept(renewed, true));
        assert_eq!(pin.pinned(), Some(ca_signed));
        // A pinned broker is not re-pinned by a chain-valid certificate.
        let pinned = CertPin::new(Some(self_signed));
        assert!(pinned.accept(ca_signed, true));
        assert_eq!(pinned.pinned(), Some(self_signed));
        assert_eq!(pinned.learned(), None);
    }

    #[test]
    fn a_chain_valid_connect_clears_an_earlier_refused_certificate() {
        let a = fingerprint(b"a");
        let b = fingerprint(b"b");
        let ca = fingerprint(b"ca-signed");
        let pin = CertPin::new(Some(a));
        // B is refused and offered as a change.
        assert!(!pin.accept(b, false));
        assert_eq!(pin.refused_change(), Some(b));
        // Then a CA-valid connection; a normal disconnect afterwards offers nothing.
        assert!(pin.accept(ca, true));
        assert_eq!(pin.refused_change(), None);
        assert_eq!(pin.pinned(), Some(a));
    }

    #[test]
    fn only_a_saved_pin_reports_a_change() {
        let a = fingerprint(b"a");
        let b = fingerprint(b"b");
        let saved = CertPin::new(Some(a));
        assert_eq!(saved.refused_change(), None);
        assert!(!saved.check(b));
        assert_eq!(saved.refused_change(), Some(b));
        // Learned in memory on this connection, then a different certificate: refused, but
        // not offered as a change to trust.
        let learned = CertPin::new(None);
        assert!(learned.check(a));
        assert!(!learned.check(b));
        assert_eq!(learned.refused_change(), None);
    }
}
