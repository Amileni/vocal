//! How the client decides to trust the server certificate (`docs/spec/06-security.md`).

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use tracing::warn;

use crate::ClientError;

/// Which certificate the server must present. There is no "accept anything" option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerTrust {
    /// Public certificate: standard verification of `server_name` against the system roots.
    WebPki { server_name: String },
    /// Self-signed certificate: its SHA-256 (DER) must be exactly this.
    Fingerprint([u8; 32]),
}

/// SHA-256 of a DER certificate.
pub fn fingerprint(cert: &[u8]) -> [u8; 32] {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, cert);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Lowercase hexadecimal, as the server logs it.
pub fn fingerprint_hex(fingerprint: &[u8; 32]) -> String {
    fingerprint
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Reads a fingerprint as the server logs it: 64 hexadecimal digits, any case, colons and
/// spaces allowed between bytes.
pub fn parse_fingerprint(text: &str) -> Option<[u8; 32]> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|b| !matches!(b, b':' | b' '))
        .map(|b| {
            char::from(b)
                .to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
        })
        .collect::<Option<_>>()?;
    if digits.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, [high, low]) in out.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = high << 4 | low;
    }
    Some(out)
}

/// Why the last handshake rejected the certificate.
#[derive(Debug)]
pub(crate) enum CertFailure {
    Fingerprint([u8; 32]),
    WebPki(rustls::Error),
}

impl From<CertFailure> for ClientError {
    fn from(failure: CertFailure) -> Self {
        match failure {
            CertFailure::Fingerprint(actual) => ClientError::FingerprintMismatch { actual },
            CertFailure::WebPki(e) => ClientError::Certificate(e),
        }
    }
}

enum Check {
    Fingerprint([u8; 32]),
    WebPki(Arc<WebPkiServerVerifier>),
}

/// Applies a [`ServerTrust`] and remembers the last rejection, so that a failed connection
/// can report why instead of a generic TLS alert.
pub(crate) struct Verifier {
    check: Check,
    provider: Arc<CryptoProvider>,
    failure: Mutex<Option<CertFailure>>,
}

impl Verifier {
    pub(crate) fn new(
        trust: &ServerTrust,
        provider: Arc<CryptoProvider>,
    ) -> Result<Self, ClientError> {
        let check = match trust {
            ServerTrust::Fingerprint(expected) => Check::Fingerprint(*expected),
            ServerTrust::WebPki { .. } => {
                let native = rustls_native_certs::load_native_certs();
                for error in &native.errors {
                    warn!(%error, "cannot load a system root certificate");
                }
                let mut roots = RootCertStore::empty();
                roots.add_parsable_certificates(native.certs);
                let verifier =
                    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                        .build()
                        .map_err(|e| ClientError::TlsConfig(e.to_string()))?;
                Check::WebPki(verifier)
            }
        };
        Ok(Self {
            check,
            provider,
            failure: Mutex::new(None),
        })
    }

    /// Takes the rejection recorded by the last handshake, if any.
    pub(crate) fn take_failure(&self) -> Option<CertFailure> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn record(&self, failure: CertFailure) {
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(failure);
    }
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.check {
            Check::Fingerprint(_) => "fingerprint",
            Check::WebPki(_) => "webpki",
        };
        f.debug_struct("Verifier")
            .field("check", &kind)
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.check {
            Check::Fingerprint(expected) => {
                let actual = fingerprint(end_entity);
                if actual == *expected {
                    Ok(ServerCertVerified::assertion())
                } else {
                    self.record(CertFailure::Fingerprint(actual));
                    Err(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure,
                    ))
                }
            }
            Check::WebPki(inner) => inner
                .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
                .inspect_err(|e| self.record(CertFailure::WebPki(e.clone()))),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // The client config only offers TLS 1.3.
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_hex_is_lowercase_and_64_chars() {
        let mut fp = [0u8; 32];
        fp[0] = 0xAB;
        fp[31] = 0x01;
        let hex = fingerprint_hex(&fp);
        assert_eq!(hex.len(), 64);
        assert!(hex.starts_with("ab00"));
        assert!(hex.ends_with("0001"));
    }

    #[test]
    fn fingerprint_parses_back() {
        let mut fp = [0u8; 32];
        for (i, b) in fp.iter_mut().enumerate() {
            *b = u8::try_from(i * 7).unwrap();
        }
        let hex = fingerprint_hex(&fp);
        assert_eq!(parse_fingerprint(&hex), Some(fp));
        assert_eq!(parse_fingerprint(&hex.to_uppercase()), Some(fp));
        let colons: Vec<String> = fp.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(parse_fingerprint(&colons.join(":")), Some(fp));
        assert_eq!(parse_fingerprint(&hex[..62]), None);
        assert_eq!(parse_fingerprint(&format!("{}zz", &hex[..62])), None);
        assert_eq!(parse_fingerprint(""), None);
    }
}
