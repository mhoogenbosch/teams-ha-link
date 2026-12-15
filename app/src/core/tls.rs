//! rustls client configuration.
//!
//! * Verification is on by default, against the Windows certificate store (via
//!   `rustls-native-certs`) plus an optional user-supplied CA file.
//! * "Allow self-signed" is an explicit opt-in: the chain is still checked first; if that
//!   fails, the connection is accepted *without* identity verification and a warning is
//!   logged. Handshake signatures are always verified, so the connection stays encrypted.
//! * There is never a silent fallback to plaintext.

use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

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

/// Builds the client configuration.
pub fn build_client_config(
    system_roots: Vec<CertificateDer<'static>>,
    extra_ca: Vec<CertificateDer<'static>>,
    allow_self_signed: bool,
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

    if allow_self_signed {
        let inner = if roots.is_empty() {
            None
        } else {
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone())
                .build()
                .ok()
        };
        let verifier = Arc::new(SelfSignedAllowed {
            inner,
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
        tracing::warn!(
            "broker certificate NOT verified (self-signed allowed by the user): encrypted but not authenticated"
        );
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
            build_client_config(vec![], vec![], false),
            Err(TlsError::NoRoots)
        ));
        assert!(build_client_config(vec![], vec![], true).is_ok());
    }
}
