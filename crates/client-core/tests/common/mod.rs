//! Test server and client helpers shared by the integration tests.

// Each test file uses a different subset of these helpers.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use vocal_client_core::{
    ChatBody, ChatItem, ChatOptions, Client, ClientEvent, ConnectOptions, Credentials, Draft,
    IdentityStatus, Pacer, RecoveryPhrase, ServerTrust,
};
use vocal_protocol::perm::VIEW_CHANNEL;
use vocal_server::accounts::AccountError;
use vocal_server::perm::MEMBER;
use vocal_server::{Config, ServerHandle, ServerOptions};
use zeroize::Zeroizing;

/// Upper bound for one wait. A reconnection normally needs about 0.5 s.
pub const STEP: Duration = Duration::from_secs(20);
/// Password of every test account.
pub const PASSWORD: &str = "correct horse battery";

/// A server that can be stopped and started again on the same port with the same certificate.
pub struct TestServer {
    pub dir: TempDir,
    pub handle: Option<ServerHandle>,
    pub addr: SocketAddr,
    pub fingerprint: [u8; 32],
}

async fn start_at(dir: &Path, listen: SocketAddr) -> std::io::Result<ServerHandle> {
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        format!("data_dir = \"data\"\nquic_listen = \"{listen}\"\nhttp_listen = \"127.0.0.1:0\"\n"),
    )?;
    let config = Config::load(&path).unwrap();
    let options = ServerOptions {
        auth_timeout: Duration::from_secs(10),
        ..ServerOptions::default()
    };
    vocal_server::start(config, options)
        .await
        .map_err(std::io::Error::other)
}

impl TestServer {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let handle = start_at(dir.path(), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        Self {
            addr: handle.local_addr(),
            fingerprint: handle.cert_fingerprint(),
            handle: Some(handle),
            dir,
        }
    }

    pub async fn stop(&mut self) {
        self.handle.take().unwrap().shutdown().await;
    }

    /// Starts again on the same port; the port may take a moment to be released.
    pub async fn restart(&mut self) {
        let deadline = tokio::time::Instant::now() + STEP;
        loop {
            match start_at(self.dir.path(), self.addr).await {
                Ok(handle) => {
                    assert_eq!(handle.cert_fingerprint(), self.fingerprint);
                    self.handle = Some(handle);
                    return;
                }
                Err(e) if tokio::time::Instant::now() < deadline => {
                    eprintln!("restart: {e}, retrying");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => panic!("cannot restart the server: {e}"),
            }
        }
    }

    pub fn handle(&self) -> &ServerHandle {
        self.handle.as_ref().expect("the server is stopped")
    }

    /// Password options for the Member account `username`, created if needed.
    pub async fn options(&self, username: &str) -> ConnectOptions {
        let created =
            vocal_server::accounts::create_user(self.handle().db(), username, PASSWORD, &[MEMBER])
                .await;
        assert!(
            matches!(created, Ok(_) | Err(AccountError::UsernameTaken)),
            "{created:?}"
        );
        ConnectOptions {
            server: self.addr.to_string(),
            trust: ServerTrust::Fingerprint(self.fingerprint),
            credentials: Credentials::Password {
                username: username.to_owned(),
                password: PASSWORD.to_owned(),
                device_name: "test".to_owned(),
            },
            chat: None,
        }
    }
}

pub async fn connect(options: ConnectOptions) -> (Client, mpsc::Receiver<ClientEvent>) {
    tokio::time::timeout(STEP, Client::connect(options))
        .await
        .expect("connect timed out")
        .unwrap()
}

pub async fn next_event(events: &mut mpsc::Receiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(STEP, events.recv())
        .await
        .expect("timed out waiting for an event")
        .expect("event channel closed")
}

/// Skips events until one matches `pred`.
pub async fn wait_event(
    events: &mut mpsc::Receiver<ClientEvent>,
    mut pred: impl FnMut(&ClientEvent) -> bool,
) -> ClientEvent {
    loop {
        let event = next_event(events).await;
        if pred(&event) {
            return event;
        }
    }
}

// ---------------------------------------------------------------- audio

pub const RATE: usize = 48_000;

/// Writes a mono 48 kHz WAV: a sine of `freq` Hz at `amplitude` for `seconds`.
pub fn write_tone(path: &Path, freq: f32, amplitude: f32, seconds: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let samples = (RATE as f32 * seconds) as usize;
    for i in 0..samples {
        let t = i as f32 / RATE as f32;
        writer
            .write_sample(amplitude * (2.0 * std::f32::consts::PI * freq * t).sin())
            .unwrap();
    }
    writer.finalize().unwrap();
}

/// Reads a 48 kHz float WAV, mixed down to mono.
pub fn read_mono(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, RATE as u32);
    let channels = usize::from(spec.channels);
    let samples: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Analysis window: 20 ms.
pub const WINDOW: usize = RATE / 50;

pub fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Share of the window's energy at `freq` (about 1 for a pure tone at that frequency).
pub fn tone_share(samples: &[f32], freq: f32) -> f32 {
    let w = 2.0 * std::f32::consts::PI * freq / RATE as f32;
    let (mut re, mut im) = (0.0f32, 0.0f32);
    for (i, s) in samples.iter().enumerate() {
        re += s * (w * i as f32).cos();
        im -= s * (w * i as f32).sin();
    }
    let energy: f32 = samples.iter().map(|s| s * s).sum();
    if energy <= f32::EPSILON {
        return 0.0;
    }
    (re * re + im * im) / (samples.len() as f32 / 2.0 * energy)
}

/// Number of 20 ms windows of `samples` that satisfy `pred`.
pub fn count_windows(samples: &[f32], pred: impl Fn(&[f32]) -> bool) -> usize {
    samples
        .as_chunks::<WINDOW>()
        .0
        .iter()
        .filter(|w| pred(w.as_slice()))
        .count()
}

/// Writes mono 48 kHz float samples to a WAV file.
pub fn write_samples(path: &Path, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for s in samples {
        writer.write_sample(*s).unwrap();
    }
    writer.finalize().unwrap();
}

/// `seconds` of a sine of `freq` Hz at `amplitude`.
pub fn tone(freq: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    (0..(RATE as f32 * seconds) as usize)
        .map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE as f32).sin())
        .collect()
}

// ---------------------------------------------------------------- chat

pub const LOBBY: u64 = 1;

/// A chat client: its own encrypted local store, events, and the recovery phrase if it
/// created the identity.
pub struct Chatter {
    pub client: Client,
    pub events: mpsc::Receiver<ClientEvent>,
    pub user_id: u64,
    pub options: ConnectOptions,
    pub phrase: Option<RecoveryPhrase>,
}

impl TestServer {
    /// Options with the chat enabled, its store in `store_dir`.
    pub async fn chat_options(&self, username: &str, store_dir: &Path) -> ConnectOptions {
        let mut options = self.options(username).await;
        options.chat = Some(ChatOptions {
            store_path: store_dir.join(format!("{username}.store")),
            store_key: Zeroizing::new([5; 32]),
            device_name: format!("{username}'s test device"),
            upload_pacer: Arc::new(Pacer::mib_per_second(0)),
        });
        options
    }

    /// Hides the lobby from `user_id` (a group with a `VIEW_CHANNEL` deny), then reloads
    /// permissions. Returns the group.
    pub async fn hide_lobby(&self, user_id: u64) -> u64 {
        let db = self.handle().db();
        let group = db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO groups (name, position, permissions) VALUES (?1, 10, 0)",
                    [format!("Hidden {user_id}")],
                )?;
                let group = conn.last_insert_rowid();
                conn.execute(
                    "INSERT INTO channel_overrides (channel_id, group_id, allow, deny)
                     VALUES (?1, ?2, 0, ?3)",
                    [
                        i64::try_from(LOBBY).unwrap(),
                        group,
                        i64::from(VIEW_CHANNEL),
                    ],
                )?;
                conn.execute(
                    "INSERT INTO user_groups (user_id, group_id) VALUES (?1, ?2)",
                    [i64::try_from(user_id).unwrap(), group],
                )?;
                Ok(u64::try_from(group).unwrap())
            })
            .await
            .unwrap();
        self.handle().reload_permissions().await.unwrap();
        group
    }

    /// Takes `user_id` out of `group` again, then reloads permissions.
    pub async fn leave_group(&self, user_id: u64, group: u64) {
        self.handle()
            .db()
            .call(move |conn| {
                conn.execute(
                    "DELETE FROM user_groups WHERE user_id = ?1 AND group_id = ?2",
                    [
                        i64::try_from(user_id).unwrap(),
                        i64::try_from(group).unwrap(),
                    ],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        self.handle().reload_permissions().await.unwrap();
    }
}

impl Chatter {
    /// Connects with the chat; a new account creates its identity. Returns once caught up.
    pub async fn join(server: &TestServer, username: &str, store_dir: &Path) -> Chatter {
        let options = server.chat_options(username, store_dir).await;
        let mut chatter = Chatter::connect(options).await;
        chatter.until_ready().await;
        chatter
    }

    /// Connects without waiting for the chat.
    pub async fn connect(options: ConnectOptions) -> Chatter {
        let (client, events) = connect(options.clone()).await;
        let user_id = client.user_id().unwrap();
        Chatter {
            client,
            events,
            user_id,
            options,
            phrase: None,
        }
    }

    /// Waits for `ChatReady`, creating the identity if the account has none.
    pub async fn until_ready(&mut self) {
        loop {
            match next_event(&mut self.events).await {
                ClientEvent::ChatReady => return,
                ClientEvent::IdentityNeeded(IdentityStatus::NeedsSetup) => {
                    self.phrase = Some(self.client.create_identity().await.unwrap());
                }
                ClientEvent::IdentityNeeded(status) => panic!("identity needed: {status:?}"),
                _ => {}
            }
        }
    }

    /// Sends a text message.
    pub async fn say(&self, text: &str) -> u64 {
        self.client
            .send_message(
                LOBBY,
                Draft {
                    text: text.to_owned(),
                    ..Draft::default()
                },
            )
            .await
            .unwrap()
    }

    /// Waits for the message `id` with this text.
    pub async fn hears(&mut self, id: u64, text: &str) -> ChatItem {
        let event = wait_event(&mut self.events, |e| {
            matches!(e, ClientEvent::Chat(item) if item.id == id && body_text(item) == Some(text))
        })
        .await;
        let ClientEvent::Chat(item) = event else {
            unreachable!()
        };
        item
    }

    /// The whole lobby history, oldest first.
    pub async fn lobby(&self) -> Vec<ChatItem> {
        let mut items = Vec::new();
        let mut before = 0;
        loop {
            let page = self.client.load_history(LOBBY, before).await.unwrap();
            let first = page.items.first().map(|i| i.id);
            items.splice(0..0, page.items);
            match first {
                Some(id) if page.has_more => before = id,
                _ => return items,
            }
        }
    }

    pub async fn close(self) {
        self.client.close().await;
    }
}

pub fn body_text(item: &ChatItem) -> Option<&str> {
    match &item.body {
        ChatBody::Content(content) => Some(content.text.as_str()),
        _ => None,
    }
}
