//! Server certificate: files from the configuration, or a self-signed one kept in `data_dir`.

use std::path::Path;

use anyhow::{Context, bail};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tracing::info;

use crate::Config;

const SELF_SIGNED_DIR: &str = "tls";
const SELF_SIGNED_CERT: &str = "self-signed.crt";
const SELF_SIGNED_KEY: &str = "self-signed.key";

pub(crate) struct ServerCert {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
    /// SHA-256 of the leaf certificate (DER).
    pub fingerprint: [u8; 32],
}

pub(crate) fn load_or_create(config: &Config) -> anyhow::Result<ServerCert> {
    match (&config.tls_cert, &config.tls_key) {
        (Some(cert), Some(key)) => load_pem(cert, key),
        _ => self_signed(&config.data_dir),
    }
}

/// SHA-256 of a DER certificate.
pub(crate) fn fingerprint(cert: &CertificateDer<'_>) -> [u8; 32] {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, cert);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Lowercase hexadecimal, as accepted by `vocal-cli --fingerprint`.
pub(crate) fn fingerprint_hex(fingerprint: &[u8; 32]) -> String {
    fingerprint.iter().map(|b| format!("{b:02x}")).collect()
}

fn load_pem(cert_path: &Path, key_path: &Path) -> anyhow::Result<ServerCert> {
    let chain = CertificateDer::pem_file_iter(cert_path)
        .and_then(|certs| certs.collect::<Result<Vec<_>, _>>())
        .with_context(|| format!("cannot read certificate {}", cert_path.display()))?;
    let Some(leaf) = chain.first() else {
        bail!("no certificate in {}", cert_path.display());
    };
    let fingerprint = fingerprint(leaf);
    let key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("cannot read private key {}", key_path.display()))?;
    Ok(ServerCert {
        chain,
        key,
        fingerprint,
    })
}

fn self_signed(data_dir: &Path) -> anyhow::Result<ServerCert> {
    let dir = data_dir.join(SELF_SIGNED_DIR);
    let cert_path = dir.join(SELF_SIGNED_CERT);
    let key_path = dir.join(SELF_SIGNED_KEY);

    if !(cert_path.is_file() && key_path.is_file()) {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .context("cannot generate a self-signed certificate")?;
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        write_private(&key_path, generated.signing_key.serialize_pem().as_bytes())?;
        std::fs::write(&cert_path, generated.cert.pem())
            .with_context(|| format!("cannot write {}", cert_path.display()))?;
        info!(path = %cert_path.display(), "created a self-signed certificate");
    }
    load_pem(&cert_path, &key_path)
}

/// Writes a file readable by its owner only (on Unix).
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(contents))
        .with_context(|| format!("cannot write {}", path.display()))
}
