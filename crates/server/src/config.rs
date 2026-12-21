//! Server configuration file (`docs/spec/02-architecture.md`).

use std::net::{IpAddr, SocketAddr};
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
    /// Limit shared by every file download, in MiB/s; 0 = no limit (phase 3, decision D9).
    pub max_transfer_mib_per_s: u64,
    /// PWA files (phase 5).
    pub web_dir: Option<PathBuf>,
    /// Reverse proxies whose `X-Forwarded-For` header is believed.
    pub trusted_proxies: Vec<IpNet>,
}

/// An address or a network in CIDR notation (`192.0.2.1`, `192.0.2.0/24`, `2001:db8::/32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    pub fn parse(text: &str) -> Option<IpNet> {
        let (addr, prefix) = match text.split_once('/') {
            Some((addr, prefix)) => (
                addr.parse::<IpAddr>().ok()?,
                Some(prefix.parse::<u8>().ok()?),
            ),
            None => (text.parse::<IpAddr>().ok()?, None),
        };
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(IpNet { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// IPv4 addresses seen through an IPv6 socket (`::ffff:192.0.2.1`) compare as IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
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
    max_transfer_mib_per_s: u64,
    web_dir: PathBuf,
    trusted_proxies: Vec<String>,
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
            max_transfer_mib_per_s: 1,
            web_dir: PathBuf::new(),
            trusted_proxies: Vec::new(),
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

        let trusted_proxies = file
            .trusted_proxies
            .iter()
            .map(|text| {
                IpNet::parse(text).with_context(|| {
                    format!("trusted_proxies: {text:?} is not an IP address or a CIDR network")
                })
            })
            .collect::<anyhow::Result<_>>()?;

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
            max_transfer_mib_per_s: file.max_transfer_mib_per_s,
            web_dir: resolve(base, file.web_dir),
            trusted_proxies,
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
max_transfer_mib_per_s = 3
web_dir = ""
trusted_proxies = ["127.0.0.1", "192.0.2.0/24"]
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
        assert_eq!(config.trusted_proxies.len(), 2);
        assert_eq!(config.max_transfer_mib_per_s, 3);

        let empty = write(dir.path(), "");
        let config = Config::load(&empty).unwrap();
        assert_eq!(config.max_transfer_mib_per_s, 1);
        assert_eq!(config.max_upload_mib, 25);
        assert_eq!(config.quic_listen, "0.0.0.0:4433".parse().unwrap());
        assert_eq!(
            config.data_dir,
            std::path::absolute(dir.path()).unwrap().join("data")
        );
    }

    #[test]
    fn ip_networks() {
        let net = IpNet::parse("192.0.2.0/24").unwrap();
        assert!(net.contains("192.0.2.77".parse().unwrap()));
        assert!(net.contains("::ffff:192.0.2.77".parse().unwrap()));
        assert!(!net.contains("198.51.100.1".parse().unwrap()));
        let one = IpNet::parse("192.0.2.1").unwrap();
        assert!(one.contains("192.0.2.1".parse().unwrap()));
        assert!(!one.contains("192.0.2.2".parse().unwrap()));
        let v6 = IpNet::parse("2001:db8::/32").unwrap();
        assert!(v6.contains("2001:db8:1::5".parse().unwrap()));
        assert!(!v6.contains("192.0.2.1".parse().unwrap()));
        assert!(
            IpNet::parse("0.0.0.0/0")
                .unwrap()
                .contains("203.0.113.9".parse().unwrap())
        );
        for bad in ["192.0.2.0/33", "vocal.example.org", "192.0.2.0/x", ""] {
            assert_eq!(IpNet::parse(bad), None, "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "trusted_proxies = [\"proxy\"]\n");
        assert!(format!("{:#}", Config::load(&path).unwrap_err()).contains("trusted_proxies"));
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
