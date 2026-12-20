//! The encrypted local store (decision D14): a `rusqlite` file whose values are each sealed
//! with AES-256-GCM under a key given by the caller (kept in the Windows Credential Manager by
//! the application). Lookup keys are keyed BLAKE3 hashes, so the file shows neither the names
//! nor the values it holds.

use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::E2eError;
use crate::content::{open, seal};

const INDEX_CONTEXT: &str = "vocal local store index v1";
const VALUE_CONTEXT: &str = "vocal local store value v1";
/// A known value sealed at creation, to tell a wrong key from a damaged file.
const CHECK: (&str, &[u8]) = ("meta", b"check");
const CHECK_VALUE: &[u8] = b"vocal local store v1";

/// Namespaces of the stored values.
pub(crate) const APP: &str = "app";

pub struct LocalStore {
    conn: Connection,
    index_key: Zeroizing<[u8; 32]>,
    value_key: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for LocalStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LocalStore(redacted)")
    }
}

impl LocalStore {
    /// Opens or creates the store at `path`. A wrong key fails with [`E2eError::Decrypt`].
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self, E2eError> {
        Self::with_connection(Connection::open(path).map_err(store_error)?, key)
    }

    /// A store that lives in memory only, for tests.
    pub fn open_in_memory(key: &[u8; 32]) -> Result<Self, E2eError> {
        Self::with_connection(Connection::open_in_memory().map_err(store_error)?, key)
    }

    fn with_connection(conn: Connection, key: &[u8; 32]) -> Result<Self, E2eError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS kv (k BLOB PRIMARY KEY, v BLOB NOT NULL) WITHOUT ROWID;",
        )
        .map_err(store_error)?;
        let store = Self {
            conn,
            index_key: Zeroizing::new(blake3::derive_key(INDEX_CONTEXT, key)),
            value_key: Zeroizing::new(blake3::derive_key(VALUE_CONTEXT, key)),
        };
        match store.get_raw(CHECK.0, CHECK.1)? {
            Some(value) if value.as_slice() == CHECK_VALUE => {}
            Some(_) => return Err(E2eError::Decrypt),
            None => {
                let empty: i64 = store
                    .conn
                    .query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
                    .map_err(store_error)?;
                if empty != 0 {
                    // Values written under another key, or a damaged file.
                    return Err(E2eError::Decrypt);
                }
                store.put_raw(CHECK.0, CHECK.1, CHECK_VALUE)?;
            }
        }
        Ok(store)
    }

    /// Stores an application value (drafts, settings of the chat, sync position).
    pub fn put(&self, name: &str, value: &[u8]) -> Result<(), E2eError> {
        self.put_raw(APP, name.as_bytes(), value)
    }

    pub fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, E2eError> {
        self.get_raw(APP, name.as_bytes())
    }

    pub fn delete(&self, name: &str) -> Result<(), E2eError> {
        self.delete_raw(APP, name.as_bytes())
    }

    /// Starts a transaction: what follows is kept by [`LocalStore::commit`] or undone by
    /// [`LocalStore::rollback`].
    pub(crate) fn begin(&self) -> Result<(), E2eError> {
        self.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(store_error)
    }

    pub(crate) fn commit(&self) -> Result<(), E2eError> {
        self.conn.execute_batch("COMMIT").map_err(store_error)
    }

    pub(crate) fn rollback(&self) {
        // Only fails when no transaction is open, and then there is nothing to undo.
        let _ = self.conn.execute_batch("ROLLBACK");
    }

    fn index(&self, namespace: &str, key: &[u8]) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new_keyed(&self.index_key);
        hasher.update(namespace.as_bytes());
        hasher.update(&[0]);
        hasher.update(key);
        *hasher.finalize().as_bytes()
    }

    pub(crate) fn put_raw(
        &self,
        namespace: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), E2eError> {
        let index = self.index(namespace, key);
        let sealed = seal(&self.value_key, value, &index)?;
        self.conn
            .execute(
                "INSERT INTO kv (k, v) VALUES (?1, ?2) ON CONFLICT (k) DO UPDATE SET v = excluded.v",
                params![index.as_slice(), sealed],
            )
            .map_err(store_error)?;
        Ok(())
    }

    pub(crate) fn get_raw(
        &self,
        namespace: &str,
        key: &[u8],
    ) -> Result<Option<Zeroizing<Vec<u8>>>, E2eError> {
        let index = self.index(namespace, key);
        let sealed: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT v FROM kv WHERE k = ?1", [index.as_slice()], |r| {
                r.get(0)
            })
            .optional()
            .map_err(store_error)?;
        sealed
            .map(|sealed| open(&self.value_key, &sealed, &index))
            .transpose()
    }

    pub(crate) fn delete_raw(&self, namespace: &str, key: &[u8]) -> Result<(), E2eError> {
        let index = self.index(namespace, key);
        self.conn
            .execute("DELETE FROM kv WHERE k = ?1", [index.as_slice()])
            .map_err(store_error)?;
        Ok(())
    }
}

fn store_error(_: rusqlite::Error) -> E2eError {
    E2eError::Storage
}
