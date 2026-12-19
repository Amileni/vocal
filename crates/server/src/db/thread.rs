//! The database thread: owns the only connection and runs the jobs it receives in order.

use std::sync::mpsc;

use rusqlite::Connection;

/// A unit of work for the database thread.
pub(super) type Job = Box<dyn FnOnce(&mut Connection) + Send>;

pub(super) enum Message {
    Run(Job),
    /// Stops the thread and closes the connection; later calls get `DbError::Closed`.
    Stop,
}

/// Starts the thread. It stops, closing the connection, on `Stop` or once every sender is
/// dropped.
pub(super) fn spawn(mut conn: Connection) -> std::io::Result<mpsc::Sender<Message>> {
    let (sender, receiver) = mpsc::channel::<Message>();
    std::thread::Builder::new()
        .name("vocal-db".to_owned())
        .spawn(move || {
            while let Ok(Message::Run(job)) = receiver.recv() {
                job(&mut conn);
            }
        })?;
    Ok(sender)
}
