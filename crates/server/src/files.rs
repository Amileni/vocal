//! Encrypted files (`docs/spec/03-protocol.md`, "Files"): stored in `data_dir/files/` under
//! the BLAKE3 of their bytes, checked for size, hash and quota; erased when no message refers
//! to them any more. The server never learns a file's name or type.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};
use tracing::{debug, warn};

use crate::accounts::now_ms;
use crate::channels::Access;
use crate::db::{Db, DbError};
use crate::events::{from_sql, to_sql};
use vocal_protocol::pacing::Pacer;

/// Nonce and tag of the AES-256-GCM layout: a file of `max_upload_mib` MiB still fits once
/// encrypted.
pub const ENCRYPTION_OVERHEAD: u64 = 12 + 16;
/// An upload that no message refers to is erased after this long.
pub const UNREFERENCED_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// Files a message may refer to (attachments and their thumbnails).
pub const MAX_FILES_PER_MESSAGE: usize = 20;
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
/// Directory of the files in `data_dir`.
pub(crate) const FILES_DIR: &str = "files";
const TEMP_DIR: &str = "tmp";

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("unknown or hidden file or channel")]
    NotFound,
    #[error("missing permission")]
    Forbidden,
    #[error("file too large or storage full")]
    TooLarge,
    #[error("{0}")]
    BadRequest(&'static str),
    #[error("the same bytes were uploaded in another channel")]
    Conflict,
    #[error("file storage: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for FileError {
    fn from(error: rusqlite::Error) -> Self {
        FileError::Db(DbError::Sqlite(error))
    }
}

/// An accepted upload, holding its share of the quota until it is stored or dropped.
#[derive(Debug)]
pub struct Reservation<'a> {
    store: &'a FileStore,
    pub user_id: u64,
    pub channel_id: u64,
    pub size: u64,
    pub blake3: [u8; 32],
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut reserved = self
            .store
            .reserved
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *reserved = reserved.saturating_sub(self.size);
    }
}

/// A file ready to be sent.
#[derive(Debug)]
pub struct Download {
    pub path: PathBuf,
    pub size: u64,
}

pub struct FileStore {
    db: Db,
    dir: PathBuf,
    max_size: u64,
    quota: u64,
    /// Bytes of the uploads in progress, counted against the quota.
    reserved: Mutex<u64>,
    /// Shared by every download.
    pub pacer: Pacer,
    /// Held while a file moves into `files/` or out of it, so that its row and its bytes
    /// change together: two uploads of the same bytes, an erase and the sweep never interleave.
    disk: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileStore")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl FileStore {
    /// Creates `data_dir/files/` and its temporary folder, emptied of unfinished uploads.
    pub fn open(
        db: Db,
        data_dir: &Path,
        max_upload_mib: u64,
        quota_gib: u64,
        transfer_mib_per_s: u64,
    ) -> std::io::Result<Self> {
        let dir = data_dir.join(FILES_DIR);
        let temp = dir.join(TEMP_DIR);
        if temp.exists() {
            std::fs::remove_dir_all(&temp)?;
        }
        std::fs::create_dir_all(&temp)?;
        Ok(Self {
            db,
            dir,
            max_size: max_upload_mib
                .saturating_mul(MIB)
                .saturating_add(ENCRYPTION_OVERHEAD),
            quota: quota_gib.saturating_mul(GIB),
            reserved: Mutex::new(0),
            pacer: Pacer::mib_per_second(transfer_mib_per_s),
            disk: tokio::sync::Mutex::new(()),
        })
    }

    fn path_of(&self, blake3: &[u8]) -> PathBuf {
        self.dir.join(hex(blake3))
    }

    /// A fresh temporary path for an upload in progress.
    pub fn temp_path(&self) -> Result<PathBuf, FileError> {
        let mut name = [0u8; 16];
        aws_lc_rs::rand::fill(&mut name)
            .map_err(|_| FileError::Io(std::io::Error::other("random generator failed")))?;
        Ok(self.dir.join(TEMP_DIR).join(format!("{}.part", hex(&name))))
    }

    /// Checks an upload request before any byte is read: channel, `ATTACH_FILES`, size,
    /// quota (with the uploads in progress).
    pub async fn accept(
        &self,
        user_id: u64,
        access: &Access,
        channel_id: u64,
        size: u64,
        blake3: &[u8],
    ) -> Result<Reservation<'_>, FileError> {
        if !access.can_see(channel_id) {
            return Err(FileError::NotFound);
        }
        if access.in_channel(channel_id) & vocal_protocol::perm::ATTACH_FILES == 0 {
            return Err(FileError::Forbidden);
        }
        let blake3: [u8; 32] = blake3
            .try_into()
            .map_err(|_| FileError::BadRequest("blake3 must be 32 bytes"))?;
        if size == 0 {
            return Err(FileError::BadRequest("empty file"));
        }
        if size > self.max_size {
            return Err(FileError::TooLarge);
        }
        let used = self.db.call(used_bytes).await?;
        let mut reserved = self.reserved.lock().unwrap_or_else(PoisonError::into_inner);
        if used.saturating_add(*reserved).saturating_add(size) > self.quota {
            return Err(FileError::TooLarge);
        }
        *reserved += size;
        drop(reserved);
        Ok(Reservation {
            store: self,
            user_id,
            channel_id,
            size,
            blake3,
        })
    }

    /// Keeps an upload whose bytes were written to `temp` and checked: renamed to its BLAKE3
    /// name and recorded. The same bytes uploaded again in the same channel give the same id.
    pub async fn store(&self, upload: Reservation<'_>, temp: &Path) -> Result<u64, FileError> {
        let final_path = self.path_of(&upload.blake3);
        let (blake3, size, channel, user) = (
            upload.blake3,
            upload.size,
            upload.channel_id,
            upload.user_id,
        );
        let _disk = self.disk.lock().await;
        let existing = self
            .db
            .call(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT id, channel_id FROM files WHERE blake3 = ?1",
                        [blake3.as_slice()],
                        |r| Ok((from_sql(r.get(0)?), from_sql(r.get(1)?))),
                    )
                    .optional()?)
            })
            .await?;
        if let Some((id, existing_channel)) = existing {
            remove_quietly(temp);
            return if existing_channel == channel {
                Ok(id)
            } else {
                Err(FileError::Conflict)
            };
        }
        tokio::fs::rename(temp, &final_path).await?;
        let inserted = self
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO files (blake3, size, channel_id, uploader_id, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        blake3.as_slice(),
                        to_sql(size),
                        to_sql(channel),
                        to_sql(user),
                        now_ms()
                    ],
                )?;
                Ok(from_sql(conn.last_insert_rowid()))
            })
            .await;
        match inserted {
            Ok(id) => Ok(id),
            Err(error) => {
                // No row has these bytes: the lock kept every other upload out.
                remove_quietly(&final_path);
                Err(error.into())
            }
        }
    }

    /// The file, if a message that is not deleted refers to it in a channel the user sees.
    pub async fn download(&self, access: &Access, file_id: u64) -> Result<Download, FileError> {
        let visible: Vec<i64> = access.visible().into_iter().map(to_sql).collect();
        let found = self
            .db
            .call(move |conn| {
                let channels = visible
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                // Channel ids are integers: listing them in the statement is safe.
                Ok(conn
                    .query_row(
                        &format!(
                            "SELECT f.blake3, f.size FROM files f
                             WHERE f.id = ?1 AND EXISTS (
                                 SELECT 1 FROM message_files mf
                                 JOIN messages m ON m.id = mf.message_id
                                 WHERE mf.file_id = f.id AND m.deleted_at IS NULL
                                   AND m.channel_id IN ({channels}))"
                        ),
                        [to_sql(file_id)],
                        |r| Ok((r.get::<_, Vec<u8>>(0)?, from_sql(r.get(1)?))),
                    )
                    .optional()?)
            })
            .await?;
        let (blake3, size) = found.ok_or(FileError::NotFound)?;
        Ok(Download {
            path: self.path_of(&blake3),
            size,
        })
    }

    /// Erases the files of these hashes from the disk (their rows are already gone). A hash
    /// uploaded again since its row went keeps its file.
    pub async fn erase(&self, hashes: Vec<Vec<u8>>) {
        if hashes.is_empty() {
            return;
        }
        let _disk = self.disk.lock().await;
        let hashes = match self
            .db
            .call(move |conn| {
                let mut known = conn.prepare("SELECT 1 FROM files WHERE blake3 = ?1")?;
                let mut gone = Vec::with_capacity(hashes.len());
                for blake3 in hashes {
                    if !known.exists([blake3.as_slice()])? {
                        gone.push(blake3);
                    }
                }
                Ok(gone)
            })
            .await
        {
            Ok(gone) => gone,
            Err(error) => {
                warn!(%error, "cannot check files before erasing them");
                return;
            }
        };
        for blake3 in hashes {
            let path = self.path_of(&blake3);
            if let Err(error) = tokio::fs::remove_file(&path).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                warn!(%error, "cannot erase a file");
            }
        }
    }

    /// Erases uploads that no message referred to within [`UNREFERENCED_TTL_MS`] of `now_ms`,
    /// and files on disk that have no row. Returns how many files went.
    pub async fn sweep(&self, now_ms: i64) -> Result<usize, FileError> {
        let cutoff = now_ms - UNREFERENCED_TTL_MS;
        let expired = self
            .db
            .call(move |conn| {
                let tx = conn.transaction()?;
                let expired = take_unreferenced(&tx, "AND created_at < ?1", [cutoff])?;
                tx.commit()?;
                Ok(expired)
            })
            .await?;
        let count = expired.len();
        self.erase(expired).await;
        // Files left behind by a crash between the rename and the insert, or the reverse. The
        // lock keeps uploads from storing a file between the listing of rows and of the disk.
        let _disk = self.disk.lock().await;
        let known: Vec<Vec<u8>> = self
            .db
            .call(|conn| {
                Ok(conn
                    .prepare("SELECT blake3 FROM files")?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?)
            })
            .await?;
        let known: std::collections::HashSet<String> = known.iter().map(|b| hex(b)).collect();
        let mut stray = 0;
        let mut entries = tokio::fs::read_dir(&self.dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().await?.is_file() && !known.contains(&name) {
                remove_quietly(&entry.path());
                stray += 1;
            }
        }
        if count + stray > 0 {
            debug!(count, stray, "files erased");
        }
        Ok(count + stray)
    }
}

/// Bytes stored, for the quota.
fn used_bytes(conn: &mut Connection) -> Result<u64, DbError> {
    let used: i64 = conn.query_row("SELECT COALESCE(SUM(size), 0) FROM files", [], |r| r.get(0))?;
    Ok(from_sql(used))
}

/// Deletes the rows of files no message refers to (with `filter` on `files`), returning their
/// hashes for [`FileStore::erase`].
fn take_unreferenced<P: rusqlite::Params>(
    conn: &Connection,
    filter: &str,
    params: P,
) -> Result<Vec<Vec<u8>>, rusqlite::Error> {
    let condition =
        format!("NOT EXISTS (SELECT 1 FROM message_files mf WHERE mf.file_id = files.id) {filter}");
    let hashes: Vec<Vec<u8>> = conn
        .prepare(&format!("SELECT blake3 FROM files WHERE {condition}"))?
        .query_map(params, |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut delete = conn.prepare("DELETE FROM files WHERE blake3 = ?1")?;
    for blake3 in &hashes {
        delete.execute([blake3.as_slice()])?;
    }
    Ok(hashes)
}

/// Links a new message to its files: each must exist and come from the message's channel.
pub(crate) fn attach(
    conn: &Connection,
    message_id: u64,
    channel_id: u64,
    file_ids: &[u64],
) -> Result<(), FileAttachError> {
    if file_ids.len() > MAX_FILES_PER_MESSAGE {
        return Err(FileAttachError("too many files"));
    }
    for &file_id in file_ids {
        let channel: Option<i64> = conn
            .query_row(
                "SELECT channel_id FROM files WHERE id = ?1",
                [to_sql(file_id)],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| FileAttachError("cannot read files"))?;
        if channel.map(from_sql) != Some(channel_id) {
            return Err(FileAttachError(
                "file_ids must be files uploaded in the message's channel",
            ));
        }
        conn.execute(
            "INSERT OR IGNORE INTO message_files (message_id, file_id) VALUES (?1, ?2)",
            params![to_sql(message_id), to_sql(file_id)],
        )
        .map_err(|_| FileAttachError("cannot link files"))?;
    }
    Ok(())
}

/// A message refers to a file it may not.
#[derive(Debug)]
pub(crate) struct FileAttachError(pub &'static str);

/// Unlinks a deleted message from its files; returns the hashes of the files no message refers
/// to any more, whose rows are gone, for [`FileStore::erase`].
pub(crate) fn detach(conn: &Connection, message_id: u64) -> Result<Vec<Vec<u8>>, rusqlite::Error> {
    let files: Vec<i64> = conn
        .prepare("SELECT file_id FROM message_files WHERE message_id = ?1")?
        .query_map([to_sql(message_id)], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if files.is_empty() {
        return Ok(Vec::new());
    }
    conn.execute(
        "DELETE FROM message_files WHERE message_id = ?1",
        [to_sql(message_id)],
    )?;
    let ids = files
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    take_unreferenced(conn, &format!("AND id IN ({ids})"), [])
}

fn remove_quietly(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!(%error, "cannot remove a file");
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
