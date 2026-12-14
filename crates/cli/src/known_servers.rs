//! Fingerprints accepted once with `--fingerprint`, remembered per server
//! (`docs/spec/06-security.md`).
//!
//! One line per server: `host:port fingerprint-hex`.

use std::path::{Path, PathBuf};

use vocal_client_core::{fingerprint_hex, parse_fingerprint};

/// `%APPDATA%\vocal\known_servers` on Windows; `$XDG_CONFIG_HOME/vocal/known_servers` or
/// `~/.config/vocal/known_servers` elsewhere. `VOCAL_CONFIG_DIR` replaces the directory.
pub fn default_path() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if let Some(dir) = var("VOCAL_CONFIG_DIR") {
        dir
    } else if cfg!(windows) {
        var("APPDATA")?.join("vocal")
    } else if let Some(config) = var("XDG_CONFIG_HOME") {
        config.join("vocal")
    } else {
        var("HOME")?.join(".config").join("vocal")
    };
    Some(dir.join("known_servers"))
}

/// The remembered fingerprint of `server`.
pub fn lookup(path: &Path, server: &str) -> Option<[u8; 32]> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let (name, hex) = line.trim().split_once(' ')?;
        (name == server)
            .then(|| parse_fingerprint(hex.trim()))
            .flatten()
    })
}

/// Remembers `fingerprint` for `server`, replacing a previous one.
pub fn remember(path: &Path, server: &str, fingerprint: &[u8; 32]) -> std::io::Result<()> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut text: String = old
        .lines()
        .filter(|line| line.split_once(' ').is_none_or(|(name, _)| name != server))
        .map(|line| format!("{line}\n"))
        .collect();
    text.push_str(&format!("{server} {}\n", fingerprint_hex(fingerprint)));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("known_servers");
        let server = "vocal.example.org:4433";
        assert_eq!(lookup(&path, server), None);
        remember(&path, server, &[1; 32]).unwrap();
        remember(&path, "192.0.2.1:4433", &[2; 32]).unwrap();
        assert_eq!(lookup(&path, server), Some([1; 32]));
        remember(&path, server, &[3; 32]).unwrap();
        assert_eq!(lookup(&path, server), Some([3; 32]));
        assert_eq!(lookup(&path, "192.0.2.1:4433"), Some([2; 32]));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
    }
}
