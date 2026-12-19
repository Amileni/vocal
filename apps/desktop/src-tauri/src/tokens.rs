//! Session tokens. On Windows they live in the Credential Manager, never in a file.

use std::collections::HashMap;
use std::sync::Mutex;

/// Saved session tokens, one per account and server. Failures are logged and ignored: the
/// user then types the password again.
pub trait TokenStore: Send + Sync {
    fn get(&self, key: &str) -> Option<Vec<u8>>;
    fn set(&self, key: &str, token: &[u8]);
    fn delete(&self, key: &str);
}

/// Kept in memory only: for tests, and on systems without a supported credential store.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, Vec<u8>>>);

impl TokenStore for MemoryStore {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.0.lock().ok()?.get(key).cloned()
    }

    fn set(&self, key: &str, token: &[u8]) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(key.to_owned(), token.to_vec());
        }
    }

    fn delete(&self, key: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(key);
        }
    }
}

/// The Windows Credential Manager, under the application identifier (decision D6).
#[cfg(windows)]
pub struct KeyringStore;

#[cfg(windows)]
impl KeyringStore {
    const SERVICE: &str = "io.github.amileni.vocal";

    fn entry(key: &str) -> Option<keyring::Entry> {
        match keyring::Entry::new(Self::SERVICE, key) {
            Ok(entry) => Some(entry),
            Err(error) => {
                tracing::warn!(%error, "credential store unavailable");
                None
            }
        }
    }
}

#[cfg(windows)]
impl TokenStore for KeyringStore {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        match Self::entry(key)?.get_secret() {
            Ok(token) => Some(token),
            Err(keyring::Error::NoEntry) => None,
            Err(error) => {
                tracing::warn!(%error, "cannot read the saved token");
                None
            }
        }
    }

    fn set(&self, key: &str, token: &[u8]) {
        if let Some(entry) = Self::entry(key)
            && let Err(error) = entry.set_secret(token)
        {
            tracing::warn!(%error, "cannot save the token");
        }
    }

    fn delete(&self, key: &str) {
        if let Some(entry) = Self::entry(key) {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(error) => tracing::warn!(%error, "cannot delete the saved token"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_keeps_and_forgets() {
        let store = MemoryStore::default();
        assert_eq!(store.get("a@b:1"), None);
        store.set("a@b:1", &[1, 2]);
        assert_eq!(store.get("a@b:1"), Some(vec![1, 2]));
        store.delete("a@b:1");
        assert_eq!(store.get("a@b:1"), None);
    }
}
