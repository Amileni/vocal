//! Session tokens kept between runs, next to `known_servers`.
//!
//! One line per server and account: `host:port username token-hex`. On Unix the file is
//! readable by its owner only. The desktop application keeps its token in the Windows
//! Credential Manager instead (phase 2, T2.8).

use std::path::{Path, PathBuf};

use crate::known_servers;

/// `tokens` in the directory of `known_servers`.
pub fn default_path() -> Option<PathBuf> {
    Some(known_servers::default_path()?.with_file_name("tokens"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn read(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn matches(line: &str, server: &str, username: &str) -> bool {
    let mut fields = line.split_whitespace();
    fields.next() == Some(server) && fields.next() == Some(username)
}

/// The token kept for `username` on `server`.
pub fn lookup(path: &Path, server: &str, username: &str) -> Option<Vec<u8>> {
    let text = read(path).ok()?;
    text.lines()
        .find(|line| matches(line, server, username))
        .and_then(|line| line.split_whitespace().nth(2))
        .and_then(unhex)
}

/// Keeps `token` for `username` on `server`; `None` forgets it.
pub fn store(
    path: &Path,
    server: &str,
    username: &str,
    token: Option<&[u8]>,
) -> std::io::Result<()> {
    let mut text: String = read(path)?
        .lines()
        .filter(|line| !matches(line, server, username))
        .map(|line| format!("{line}\n"))
        .collect();
    if let Some(token) = token {
        text.push_str(&format!("{server} {username} {}\n", hex(token)));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_private(path, text.as_bytes())
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // An older file may have been created with wider permissions.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // %APPDATA% is already private to the user.
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_replaces_and_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("tokens");
        let server = "vocal.example.org:4433";
        assert_eq!(lookup(&path, server, "alice"), None);
        store(&path, server, "alice", Some(&[1; 32])).unwrap();
        store(&path, server, "bob", Some(&[2; 32])).unwrap();
        store(&path, "192.0.2.1:4433", "alice", Some(&[3; 32])).unwrap();
        assert_eq!(lookup(&path, server, "alice"), Some(vec![1; 32]));
        store(&path, server, "alice", Some(&[4; 32])).unwrap();
        assert_eq!(lookup(&path, server, "alice"), Some(vec![4; 32]));
        assert_eq!(lookup(&path, server, "bob"), Some(vec![2; 32]));
        store(&path, server, "alice", None).unwrap();
        assert_eq!(lookup(&path, server, "alice"), None);
        assert_eq!(lookup(&path, "192.0.2.1:4433", "alice"), Some(vec![3; 32]));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        store(&path, "s:1", "alice", Some(&[1; 32])).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn bad_hex_is_ignored() {
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("00ff"), Some(vec![0, 255]));
    }
}
