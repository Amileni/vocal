//! SQLite database: one connection, owned by a dedicated thread that runs jobs sent over a
//! channel, so blocking queries never run on the async runtime.

mod migrations;
mod thread;

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rusqlite::Connection;
use tokio::sync::oneshot;

pub use migrations::SCHEMA_VERSION;

/// File name of the database inside `data_dir`.
pub const FILE_NAME: &str = "vocal.db";

/// Path of the database inside `data_dir`.
pub fn path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Database errors.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "the database schema is version {found}, newer than this server supports ({supported}); \
         run a newer vocal-server"
    )]
    NewerSchema { found: u32, supported: u32 },
    #[error("cannot start the database thread: {0}")]
    Thread(#[source] std::io::Error),
    #[error("the database thread has stopped")]
    Closed,
    #[error("the system random generator failed")]
    Random,
}

/// Handle to the database thread. Cheap to clone; the thread stops when the last clone is
/// dropped.
#[derive(Clone)]
pub struct Db {
    sender: mpsc::Sender<thread::Message>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").finish_non_exhaustive()
    }
}

/// Applies every missing migration to a connection opened outside [`Db`] (restore).
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), DbError> {
    migrations::apply(conn)
}

/// The schema version of a database, read without writing anything.
pub(crate) fn schema_version(conn: &Connection) -> Result<u32, DbError> {
    migrations::version(conn)
}

impl Db {
    /// Opens or creates the database, refuses a newer schema without writing to the file,
    /// then turns on WAL and foreign keys and applies the missing migrations.
    pub fn open(path: &Path) -> Result<Db, DbError> {
        let mut conn = Connection::open(path)?;
        migrations::check_not_newer(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // The container's root file system is read-only: keep temporary tables in memory.
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrations::apply(&mut conn)?;
        let sender = thread::spawn(conn).map_err(DbError::Thread)?;
        Ok(Db { sender })
    }

    /// Runs `f` on the database thread and returns its result.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let (reply, result) = oneshot::channel();
        let job: thread::Job = Box::new(move |conn| {
            // The caller may have gone away; nothing to do then.
            let _ = reply.send(f(conn));
        });
        self.sender
            .send(thread::Message::Run(job))
            .map_err(|_| DbError::Closed)?;
        result.await.map_err(|_| DbError::Closed)?
    }

    /// Stops the database thread for every clone of this handle; used by tests of the health
    /// check and at shutdown.
    pub fn stop(&self) {
        // Already stopped if the thread is gone.
        let _ = self.sender.send(thread::Message::Stop);
    }

    /// Checks that the database thread answers and the database can be read.
    pub async fn ping(&self) -> Result<(), DbError> {
        self.call(|conn| {
            conn.query_row("SELECT 1", [], |_| Ok(()))?;
            Ok(())
        })
        .await
    }
}
