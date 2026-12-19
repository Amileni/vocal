//! Server configuration file (`docs/spec/02-architecture.md`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;

/// Validated configuration. Relative paths are already resolved from the directory of the
/// configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The only directory the server writes to.
    pub data_dir: PathBuf,
    /// UDP address of the QUIC endpoint.
    pub quic_listen: SocketAddr,
    /// HTTP address (phase 2).
    pub http_listen: SocketAddr,
    /// Public URL of the server (phase 2).
    pub public_url: String,
    /// Certificate chain (PEM); `None` means a self-signed certificate kept in `data_dir`.
    pub tls_cert: Option<PathBuf>,
    /// Private key (PEM) matching `tls_cert`.
    pub tls_key: Option<PathBuf>,
    /// Releases page (phase 2).
    pub download_url: String,
    /// Upload size limit in MiB (phase 3).
    pub max_upload_mib: u64,
    /// Storage quota in GiB (phase 3).
    pub storage_quota_gib: u64,
    /// PWA files (phase 5).
    pub web_dir: Option<PathBuf>,
}

/// The file as written by the administrator. Every key is optional; unknown keys are errors.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct ConfigFile {
    data_dir: PathBuf,
    quic_listen: SocketAddr,
    http_listen: SocketAddr,
    public_url: String,
    tls_cert: PathBuf,
    tls_key: PathBuf,
    /// Removed in phase 2; only read to explain the error.
    dev_key: Option<String>,
    download_url: String,
    max_upload_mib: u64,
    storage_quota_gib: u64,
    web_dir: PathBuf,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            quic_listen: SocketAddr::from(([0, 0, 0, 0], 4433)),
            http_listen: SocketAddr::from(([0, 0, 0, 0], 8080)),
            public_url: String::new(),
            tls_cert: PathBuf::new(),
            tls_key: PathBuf::new(),
            dev_key: None,
            download_url: String::new(),
            max_upload_mib: 25,
            storage_quota_gib: 10,
            web_dir: PathBuf::new(),
        }
    }
}

impl Config {
    /// Reads and validates the configuration file at `path`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read configuration file {}", path.display()))?;
        let file: ConfigFile = toml::from_str(&text)
            .with_context(|| format!("invalid configuration file {}", path.display()))?;

        let absolute = std::path::absolute(path)
            .with_context(|| format!("cannot resolve {}", path.display()))?;
        let base = absolute.parent().unwrap_or(Path::new("/"));

        if file.dev_key.is_some() {
            bail!(
                "dev_key is no longer used: accounts replaced the development authentication. \
                 Remove the dev_key line from {}",
                path.display()
            );
        }
        let Some(data_dir) = resolve(base, file.data_dir) else {
            bail!("data_dir must not be empty");
        };
        let tls_cert = resolve(base, file.tls_cert);
        let tls_key = resolve(base, file.tls_key);
        if tls_cert.is_some() != tls_key.is_some() {
            bail!("tls_cert and tls_key must both be set or both be empty");
        }

        Ok(Config {
            data_dir,
            quic_listen: file.quic_listen,
            http_listen: file.http_listen,
            public_url: file.public_url,
            tls_cert,
            tls_key,
            download_url: file.download_url,
            max_upload_mib: file.max_upload_mib,
            storage_quota_gib: file.storage_quota_gib,
            web_dir: resolve(base, file.web_dir),
        })
    }
}

/// Empty means "not set"; a relative path starts from `base`.
fn resolve(base: &Path, path: PathBuf) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(base.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn unknown_config_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            "data_dir = \"data\"\nquic_lisen = \"0.0.0.0:4433\"\n",
        );
        let err = Config::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("quic_lisen"), "{err:#}");
    }

    #[test]
    fn relative_paths_resolve_from_config_dir() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("etc");
        std::fs::create_dir(&sub).unwrap();
        let absolute_key = dir.path().join("keys").join("server.key");
        let path = write(
            &sub,
            &format!(
                "data_dir = \"data\"\ntls_cert = \"certs/server.crt\"\ntls_key = {:?}\nweb_dir = \"../web\"\n",
                absolute_key.to_str().unwrap()
            ),
        );

        let config = Config::load(&path).unwrap();
        let base = std::path::absolute(&sub).unwrap();
        assert_eq!(config.data_dir, base.join("data"));
        assert_eq!(config.tls_cert, Some(base.join("certs/server.crt")));
        assert_eq!(config.tls_key, Some(absolute_key));
        assert_eq!(config.web_dir, Some(base.join("../web")));
    }

    #[test]
    fn example_values_parse_and_defaults_apply() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            r#"
data_dir = "/data"
quic_listen = "0.0.0.0:4433"
http_listen = "0.0.0.0:8080"
public_url = "https://vocal.example.org"
tls_cert = ""
tls_key = ""
download_url = ""
max_upload_mib = 25
storage_quota_gib = 10
web_dir = ""
"#,
        );
        let config = Config::load(&path).unwrap();
        // "/data" is absolute on Unix; on Windows it lands on the drive of the config directory.
        #[cfg(unix)]
        assert_eq!(config.data_dir, std::path::PathBuf::from("/data"));
        #[cfg(windows)]
        assert!(config.data_dir.is_absolute() && config.data_dir.ends_with("data"));
        assert_eq!(config.quic_listen, "0.0.0.0:4433".parse().unwrap());
        assert_eq!(config.tls_cert, None);
        assert_eq!(config.web_dir, None);

        let empty = write(dir.path(), "");
        let config = Config::load(&empty).unwrap();
        assert_eq!(config.quic_listen, "0.0.0.0:4433".parse().unwrap());
        assert_eq!(
            config.data_dir,
            std::path::absolute(dir.path()).unwrap().join("data")
        );
    }

    #[test]
    fn old_dev_key_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "dev_key = \"secret\"\n");
        let err = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(err.contains("dev_key is no longer used"), "{err}");
        assert!(!err.contains("secret"), "{err}");
    }

    #[test]
    fn cert_without_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "tls_cert = \"server.crt\"\n");
        assert!(Config::load(&path).is_err());
    }
}
