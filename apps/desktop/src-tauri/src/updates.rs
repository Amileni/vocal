//! Updates: checked at startup, installed only after the user agrees. The update files are
//! signed by the release workflow; the public key is in `tauri.conf.json`.

use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::CommandError;

/// An update offered to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
}

/// The update found by the last check, waiting for the user's answer.
#[derive(Default)]
pub struct Pending(Mutex<Option<Update>>);

fn failed(error: impl std::fmt::Display) -> CommandError {
    CommandError::Failed(format!("update: {error}"))
}

/// `None` when this version is the latest one.
pub async fn check<R: Runtime>(
    app: &AppHandle<R>,
    pending: &Pending,
) -> Result<Option<UpdateInfo>, CommandError> {
    let update = app
        .updater()
        .map_err(failed)?
        .check()
        .await
        .map_err(failed)?;
    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        notes: u.body.clone(),
    });
    if let Ok(mut slot) = pending.0.lock() {
        *slot = update;
    }
    Ok(info)
}

/// Downloads, checks the signature, installs and restarts.
pub async fn install<R: Runtime>(
    app: &AppHandle<R>,
    pending: &Pending,
) -> Result<(), CommandError> {
    let update = pending
        .0
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .ok_or_else(|| CommandError::Failed("no update to install".to_owned()))?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(failed)?;
    app.restart()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    /// The configuration a release is built with.
    fn config() -> Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    #[test]
    fn updater_has_a_public_key_and_github_endpoint() {
        let config = config();
        let updater = &config["plugins"]["updater"];
        let key = updater["pubkey"].as_str().unwrap();
        // The key file written by `tauri signer generate`, in base64.
        let decoded = base64_decode(key);
        assert!(
            decoded.starts_with("untrusted comment: minisign public key"),
            "{decoded}"
        );
        let endpoints = updater["endpoints"].as_array().unwrap();
        assert_eq!(
            endpoints[0],
            "https://github.com/Amileni/vocal/releases/latest/download/latest.json"
        );
    }

    #[test]
    fn installer_is_per_user_with_the_webview_bootstrapper() {
        let config = config();
        let bundle = &config["bundle"];
        assert_eq!(bundle["targets"], serde_json::json!(["nsis"]));
        assert_eq!(bundle["createUpdaterArtifacts"], true);
        assert_eq!(bundle["windows"]["nsis"]["installMode"], "currentUser");
        assert_eq!(
            bundle["windows"]["webviewInstallMode"]["type"],
            "downloadBootstrapper"
        );
    }

    /// Builds without the signing key (forks, CI) merge this file to skip the update files.
    #[test]
    fn unsigned_config_only_drops_the_update_files() {
        let unsigned: serde_json::Value =
            serde_json::from_str(include_str!("../unsigned.conf.json")).unwrap();
        assert_eq!(
            unsigned,
            serde_json::json!({ "bundle": { "createUpdaterArtifacts": false } })
        );
    }

    /// Standard base64, enough for the test.
    fn base64_decode(text: &str) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bits = 0u32;
        let mut count = 0;
        let mut out = Vec::new();
        for c in text.bytes().filter(|c| *c != b'=') {
            let value = ALPHABET.iter().position(|a| *a == c).unwrap() as u32;
            bits = (bits << 6) | value;
            count += 6;
            if count >= 8 {
                count -= 8;
                out.push((bits >> count) as u8);
                bits &= (1 << count) - 1;
            }
        }
        String::from_utf8(out).unwrap()
    }
}
