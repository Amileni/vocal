//! `vocal-server backup <dir>` and `vocal-server restore <dir>` (decision D12 of the phase 3
//! plan; `docs/installation.md`).
//!
//! A backup holds the database (an SQLite online backup, taken while the server runs), the
//! encrypted files it refers to, the MLS external sender key and a manifest. Never the TLS
//! key: a new machine gets its own certificate, or the administrator's. Messages and files
//! are ciphertext: a backup reveals none of them.
//!
//! Restoring needs the server stopped. It writes a new `history_id` and erases the MLS group
//! state, since clients may hold groups newer than the backup: they then create or join new
//! groups and read the old messages through their key backups.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::channels::{LockError, lock_data_dir};
use crate::db::{self, DbError, SCHEMA_VERSION};
use crate::files::{FILES_DIR, hex};
use crate::mls::SENDER_KEY_FILE;

/// Name of the manifest in a backup directory.
pub const MANIFEST: &str = "manifest.json";
/// Version of the backup layout.
const FORMAT: u32 = 1;
/// Pages copied per step of the online backup; the server keeps writing in between.
const PAGES_PER_STEP: std::ffi::c_int = 256;
const STEP_PAUSE: Duration = Duration::from_millis(5);

/// What a backup directory holds, written last: a directory without it is not a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// `user_version` of the database in the backup.
    pub schema_version: u32,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Files the database refers to, all present in `files/`.
    pub files: u64,
    /// Files that were erased between the database copy and theirs: their rows were dropped.
    pub files_gone: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("{0} already exists and is not empty")]
    NotEmpty(PathBuf),
    #[error("{0} is not a vocal backup (no {MANIFEST})")]
    NoManifest(PathBuf),
    #[error("unsupported backup format {0}")]
    Format(u32),
    #[error(
        "the backup's database schema is version {found}, newer than this server supports \
         ({supported}); restore it with a newer vocal-server"
    )]
    NewerSchema { found: u32, supported: u32 },
    #[error("the backup's manifest says schema {manifest}, its database is {database}")]
    SchemaMismatch { manifest: u32, database: u32 },
    #[error("the backup misses {0} file(s) its database refers to; it is incomplete")]
    MissingFiles(usize),
    #[error("no database in {0}")]
    NoDatabase(PathBuf),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("manifest: {0}")]
    Manifest(#[from] serde_json::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> BackupError + '_ {
    move |error| BackupError::Io(path.to_owned(), error)
}

/// Backs `data_dir` up into `dir` (created; must be empty), while the server may run.
pub fn backup(data_dir: &Path, dir: &Path) -> Result<Manifest, BackupError> {
    let source_path = data_dir.join(db::FILE_NAME);
    if !source_path.exists() {
        return Err(BackupError::NoDatabase(data_dir.to_owned()));
    }
    if dir.exists() && fs::read_dir(dir).map_err(io(dir))?.next().is_some() {
        return Err(BackupError::NotEmpty(dir.to_owned()));
    }
    fs::create_dir_all(dir.join(FILES_DIR)).map_err(io(dir))?;
    // Password hashes and the sender key are in it: readable by this account only.
    private(dir, true)?;
    private(&dir.join(FILES_DIR), true)?;

    // The online backup copies a consistent snapshot while the server keeps writing. Opened
    // for writing, as WAL readers need to, but nothing is written.
    let source = Connection::open_with_flags(&source_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    source.busy_timeout(Duration::from_secs(5))?;
    let copy_path = dir.join(db::FILE_NAME);
    let mut copy = Connection::open(&copy_path)?;
    private(&copy_path, false)?;
    {
        let backup = rusqlite::backup::Backup::new(&source, &mut copy)?;
        backup.run_to_completion(PAGES_PER_STEP, STEP_PAUSE, None)?;
    }
    drop(source);
    copy.pragma_update(None, "foreign_keys", "ON")?;
    let schema_version = db::schema_version(&copy)?;

    // Then the files of that snapshot. One erased since (its message deleted) is dropped from
    // the copy too, as it would have been a moment later.
    let mut files = 0;
    let mut gone = Vec::new();
    for blake3 in referenced_files(&copy)? {
        let name = hex(&blake3);
        let from = data_dir.join(FILES_DIR).join(&name);
        let to = dir.join(FILES_DIR).join(&name);
        match fs::copy(&from, &to) {
            Ok(_) => files += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => gone.push(blake3),
            Err(error) => return Err(BackupError::Io(from, error)),
        }
    }
    for blake3 in &gone {
        copy.execute("DELETE FROM files WHERE blake3 = ?1", [blake3])?;
    }
    copy.execute_batch("VACUUM")?;
    drop(copy);

    let key = data_dir.join(SENDER_KEY_FILE);
    if key.exists() {
        let copied = dir.join(SENDER_KEY_FILE);
        fs::copy(&key, &copied).map_err(io(&key))?;
        private(&copied, false)?;
    }
    let manifest = Manifest {
        format: FORMAT,
        schema_version,
        created_at: crate::accounts::now_ms(),
        files,
        files_gone: gone.len() as u64,
    };
    write_manifest(dir, &manifest)?;
    Ok(manifest)
}

/// Restores the backup in `dir` into `data_dir`, with the server stopped. Everything is
/// checked and staged first: a refused or failed restore leaves `data_dir` as it was.
pub fn restore(data_dir: &Path, dir: &Path) -> Result<Manifest, BackupError> {
    fs::create_dir_all(data_dir).map_err(io(data_dir))?;
    let _lock = lock_data_dir(data_dir)?;
    let manifest = read_manifest(dir)?;
    if manifest.format != FORMAT {
        return Err(BackupError::Format(manifest.format));
    }
    if manifest.schema_version > SCHEMA_VERSION {
        return Err(BackupError::NewerSchema {
            found: manifest.schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    let backup_db = dir.join(db::FILE_NAME);
    if !backup_db.exists() {
        return Err(BackupError::NoDatabase(dir.to_owned()));
    }
    {
        let conn = Connection::open_with_flags(&backup_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let database = db::schema_version(&conn)?;
        if database != manifest.schema_version {
            return Err(BackupError::SchemaMismatch {
                manifest: manifest.schema_version,
                database,
            });
        }
        let missing = referenced_files(&conn)?
            .iter()
            .filter(|blake3| !dir.join(FILES_DIR).join(hex(blake3)).is_file())
            .count();
        if missing > 0 {
            return Err(BackupError::MissingFiles(missing));
        }
    }

    // Stage everything next to the data, then swap.
    let stage = data_dir.join("restore.tmp");
    if stage.exists() {
        fs::remove_dir_all(&stage).map_err(io(&stage))?;
    }
    fs::create_dir_all(stage.join(FILES_DIR)).map_err(io(&stage))?;
    let staged_db = stage.join(db::FILE_NAME);
    fs::copy(&backup_db, &staged_db).map_err(io(&backup_db))?;
    {
        let mut conn = Connection::open(&staged_db)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        db::migrate(&mut conn)?;
        for blake3 in referenced_files(&conn)? {
            let name = hex(&blake3);
            let from = dir.join(FILES_DIR).join(&name);
            fs::copy(&from, stage.join(FILES_DIR).join(&name)).map_err(io(&from))?;
        }
        forget_groups(&mut conn)?;
    }
    let key = dir.join(SENDER_KEY_FILE);
    if key.exists() {
        fs::copy(&key, stage.join(SENDER_KEY_FILE)).map_err(io(&key))?;
    }

    // The swap: the old database (and its WAL), files and key go.
    for suffix in ["", "-wal", "-shm"] {
        let path = data_dir.join(format!("{}{suffix}", db::FILE_NAME));
        if path.exists() {
            fs::remove_file(&path).map_err(io(&path))?;
        }
    }
    let files = data_dir.join(FILES_DIR);
    if files.exists() {
        fs::remove_dir_all(&files).map_err(io(&files))?;
    }
    let old_key = data_dir.join(SENDER_KEY_FILE);
    if old_key.exists() {
        fs::remove_file(&old_key).map_err(io(&old_key))?;
    }
    fs::rename(&staged_db, data_dir.join(db::FILE_NAME)).map_err(io(&staged_db))?;
    fs::rename(stage.join(FILES_DIR), &files).map_err(io(&files))?;
    if stage.join(SENDER_KEY_FILE).exists() {
        fs::rename(stage.join(SENDER_KEY_FILE), &old_key).map_err(io(&old_key))?;
    }
    fs::remove_dir_all(&stage).map_err(io(&stage))?;
    Ok(manifest)
}

/// A new `history_id`, and no MLS group: clients ahead of the backup start new groups
/// (decision D12). Handshake events go with their handshakes.
fn forget_groups(conn: &mut Connection) -> Result<(), BackupError> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE server_meta SET value = randomblob(16) WHERE key = 'history_id'",
        [],
    )?;
    tx.execute_batch(
        "DELETE FROM mls_public_state;
         DELETE FROM mls_handshakes;
         DELETE FROM mls_groups;
         DELETE FROM events WHERE kind = 'handshake';",
    )?;
    tx.commit()?;
    Ok(())
}

/// Unix: mode 0700 for a directory, 0600 for a file. Elsewhere the folder's permissions apply.
#[cfg(unix)]
fn private(path: &Path, directory: bool) -> Result<(), BackupError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if directory { 0o700 } else { 0o600 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(io(path))
}

#[cfg(not(unix))]
fn private(_path: &Path, _directory: bool) -> Result<(), BackupError> {
    Ok(())
}

fn referenced_files(conn: &Connection) -> Result<BTreeSet<Vec<u8>>, BackupError> {
    let has_files: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'files')",
        [],
        |row| row.get(0),
    )?;
    if !has_files {
        return Ok(BTreeSet::new());
    }
    let mut statement = conn.prepare("SELECT blake3 FROM files")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<(), BackupError> {
    let path = dir.join(MANIFEST);
    let mut file = fs::File::create(&path).map_err(io(&path))?;
    serde_json::to_writer_pretty(&mut file, manifest)?;
    file.write_all(b"\n").map_err(io(&path))?;
    file.sync_all().map_err(io(&path))?;
    Ok(())
}

fn read_manifest(dir: &Path) -> Result<Manifest, BackupError> {
    let path = dir.join(MANIFEST);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(BackupError::NoManifest(dir.to_owned()));
        }
        Err(error) => return Err(BackupError::Io(path, error)),
    };
    Ok(serde_json::from_slice(&bytes)?)
}
