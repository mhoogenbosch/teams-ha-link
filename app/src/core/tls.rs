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

#[derive(Debug)]
pub enum TlsError {
    NoRoots,
    CaFile(String),
    Rustls(String),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TlsError::NoRoots => write!(f, "no trusted root certificates available"),
            TlsError::CaFile(e) => write!(f, "CA file: {e}"),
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
        return Err(TlsError::CaFile("file too large".into()));
    }
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .map_err(|e| TlsError::CaFile(format!("{e:?}")))?;
    if certs.is_empty() {
        return Err(TlsError::CaFile("no certificates found".into()));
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

/// Parses a stored fingerprint: 64 hex digits, optionally separated by colons.
pub fn parse_fingerprint(s: &str) -> Option<Fingerprint> {
    let hex: String = s.chars().filter(|c| *c != ':').collect();
    if hex.len() != 64 {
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
    fn check(&self, fp: Fingerprint) -> bool {
        self.with(|s| {
            s.seen = Some(fp);
            if let Some(p) = s.pinned {
                return p == fp;
            }
            s.pinned = Some(fp);
            s.learned = true;
            true
        })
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
        roots.add(c).map_err(|e| TlsError::CaFile(e.to_string()))?;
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
        if let Some(v) = &self.inner
            && v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
                .is_ok()
        {
            return Ok(ServerCertVerified::assertion());
        }
        let fp = fingerprint(end_entity.as_ref());
        let first_use = self.pin.pinned().is_none();
        if !self.pin.check(fp) {
            tracing::error!(
                fingerprint = %fingerprint_display(&fp),
                "broker certificate CHANGED since it was trusted; refusing the connection until the user trusts the new one"
            );
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        if first_use {
            tracing::warn!(
                fingerprint = %fingerprint_display(&fp),
                "self-signed broker certificate seen for the first time: trusting it from now on"
            );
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
}
