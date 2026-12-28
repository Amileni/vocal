//! The chat commands against a real local server, without a webview (T3.9).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::ImageEncoder;
use tempfile::TempDir;
use tokio::sync::mpsc;
use vocal_client_core::Crop;
use vocal_desktop::background::NotificationRequest;
use vocal_desktop::chat::{DraftView, MediaKind, MessageKind, SendRequest};
use vocal_desktop::profiles::{AvatarChange, ProfileRequest, parse_avatar_path};
use vocal_desktop::settings::{NotifyOn, Settings};
use vocal_desktop::{
    AudioDevices, AudioPair, ChatPasswordStatus, ChatPasswordView, ChatStatus, CommandError,
    ConnectRequest, Core, Emit, MemoryStore, UiEvent,
};
use vocal_server::perm::{ADMINISTRATOR, MEMBER};
use vocal_server::{Config, ServerHandle, ServerOptions};

const STEP: Duration = Duration::from_secs(20);
const PASSWORD: &str = "correct horse battery";
const CHAT_PASSWORD: &str = "marmotte 47 sous la neige";
const LOBBY: u64 = 1;

struct Server {
    _dir: TempDir,
    handle: ServerHandle,
}

impl Server {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\nhttp_listen = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        let handle = vocal_server::start(Config::load(&path).unwrap(), ServerOptions::default())
            .await
            .unwrap();
        for name in ["alice", "bob"] {
            vocal_server::accounts::create_user(handle.db(), name, PASSWORD, &[MEMBER])
                .await
                .unwrap();
        }
        Self { _dir: dir, handle }
    }

    fn request(&self, username: &str, password: &str) -> ConnectRequest {
        let fingerprint: String = self
            .handle
            .cert_fingerprint()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        ConnectRequest {
            server: self.handle.local_addr().to_string(),
            username: username.to_owned(),
            password: password.to_owned(),
            fingerprint,
        }
    }
}

#[derive(Default)]
struct NoAudio {
    /// How many times a sound wanted the output device.
    sounds: AtomicUsize,
}

impl AudioDevices for NoAudio {
    fn open(&self, _settings: &vocal_desktop::settings::AudioSettings) -> AudioPair {
        AudioPair::default()
    }

    fn open_playback(
        &self,
        _settings: &vocal_desktop::settings::AudioSettings,
    ) -> Option<Box<dyn vocal_audio::PlaybackBackend>> {
        self.sounds.fetch_add(1, Ordering::SeqCst);
        None
    }
}

struct App {
    core: Core,
    events: mpsc::UnboundedReceiver<UiEvent>,
    notifications: Arc<Mutex<Vec<NotificationRequest>>>,
    audio: Arc<NoAudio>,
    user_id: u64,
    _chat_dir: TempDir,
}

/// An application with the chat enabled, uploads not paced unless `upload_mib` is set.
fn app(upload_mib: u64) -> App {
    let (tx, events) = mpsc::unbounded_channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    let chat_dir = tempfile::tempdir().unwrap();
    let audio = Arc::new(NoAudio::default());
    let core = Core::new(Arc::new(MemoryStore::default()), audio.clone(), emit, None)
        .with_chat_dir(chat_dir.path().to_path_buf());
    core.update_settings(Settings {
        max_upload_mib_per_s: upload_mib,
        ..Settings::default()
    })
    .unwrap();
    let notifications = Arc::new(Mutex::new(Vec::new()));
    let seen = notifications.clone();
    core.set_notifier(Arc::new(move |request| seen.lock().unwrap().push(request)));
    App {
        core,
        events,
        audio,
        notifications,
        user_id: 0,
        _chat_dir: chat_dir,
    }
}

async fn wait(app: &mut App, mut pred: impl FnMut(&UiEvent) -> bool) -> UiEvent {
    tokio::time::timeout(STEP, async {
        loop {
            let event = app.events.recv().await.expect("event stream closed");
            if pred(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

/// Signs in, creating the identity if needed, and waits until the chat is caught up.
async fn sign_in(app: &mut App, server: &Server, name: &str, password: &str) {
    app.core
        .connect(server.request(name, password))
        .await
        .unwrap();
    loop {
        match wait(app, |e| {
            matches!(e, UiEvent::Chat { .. } | UiEvent::State { .. })
        })
        .await
        {
            UiEvent::State {
                members,
                session_id,
                ..
            } => {
                if let Some(me) = members.iter().find(|m| Some(m.session_id) == session_id) {
                    app.user_id = me.user_id;
                }
            }
            UiEvent::Chat {
                status: ChatStatus::Ready,
            } => return,
            UiEvent::Chat {
                status: ChatStatus::NeedsSetup,
            } => {
                app.core.create_identity(CHAT_PASSWORD).await.unwrap();
            }
            _ => {}
        }
    }
}

fn text(channel_id: u64, text: &str) -> SendRequest {
    SendRequest {
        channel_id,
        text: text.to_owned(),
        ..SendRequest::default()
    }
}

async fn message(app: &mut App, id: u64, edited: bool) -> vocal_desktop::chat::MessageView {
    let event = wait(app, |e| {
        matches!(e, UiEvent::Message { message }
            if message.id == id && (message.edited_at_ms != 0) == edited)
    })
    .await;
    let UiEvent::Message { message } = event else {
        unreachable!()
    };
    message
}

async fn unread(app: &mut App, count: u32, mentions: u32) {
    wait(app, |e| {
        matches!(e, UiEvent::Unread { channel_id: LOBBY, count: c, mentions: m }
            if *c == count && *m == mentions)
    })
    .await;
}

async fn two() -> (Server, App, App) {
    let server = Server::start().await;
    let mut alice = app(0);
    let mut bob = app(0);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    sign_in(&mut bob, &server, "bob", PASSWORD).await;
    (server, alice, bob)
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_edits_deletions_unread_and_typing() {
    let (_server, mut alice, mut bob) = two().await;

    let id = alice
        .core
        .send_message(SendRequest {
            mentions: vec![bob.user_id],
            ..text(LOBBY, "hi @bob")
        })
        .await
        .unwrap();
    let seen = message(&mut bob, id, false).await;
    assert_eq!(seen.author_name, "alice");
    assert_eq!(seen.kind, MessageKind::Content);
    assert_eq!(seen.text, "hi @bob");
    assert!(seen.mentions_me);
    assert_ne!(seen.seq, 0);
    unread(&mut bob, 1, 1).await;

    // Reading clears the counters on every device.
    bob.core.mark_read(LOBBY).await.unwrap();
    unread(&mut bob, 0, 0).await;

    let reply = bob
        .core
        .send_message(SendRequest {
            reply_to: id,
            ..text(LOBBY, "hello")
        })
        .await
        .unwrap();
    assert_eq!(message(&mut alice, reply, false).await.reply_to, id);

    alice
        .core
        .edit_message(id, "hi @bob!".to_owned())
        .await
        .unwrap();
    assert_eq!(message(&mut bob, id, true).await.text, "hi @bob!");
    // Only the author edits.
    assert!(bob.core.edit_message(id, "mine".to_owned()).await.is_err());

    alice.core.typing(LOBBY).await.unwrap();
    let typing = wait(&mut bob, |e| matches!(e, UiEvent::Typing { .. })).await;
    assert_eq!(
        typing,
        UiEvent::Typing {
            channel_id: LOBBY,
            user_id: alice.user_id,
            name: "alice".to_owned()
        }
    );

    // A member deletes only their own messages without MANAGE_MESSAGES.
    assert!(bob.core.delete_message(id).await.is_err());
    alice.core.delete_message(id).await.unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::MessageDeleted { channel_id: LOBBY, message_id } if *message_id == id)
    })
    .await;

    let page = bob.core.history(LOBBY, 0).await.unwrap();
    let ids: Vec<u64> = page
        .items
        .iter()
        .filter(|m| m.kind == MessageKind::Content)
        .map(|m| m.id)
        .collect();
    assert_eq!(ids, [reply]);
    assert!(!page.has_more);
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_survive_a_restart_and_go_once_sent() {
    let server = Server::start().await;
    let mut alice = app(0);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    assert_eq!(alice.core.draft(LOBBY).await.unwrap(), None);
    let draft = DraftView {
        text: "half a thought".to_owned(),
        reply_to: 0,
    };
    alice
        .core
        .save_draft(LOBBY, Some(draft.clone()))
        .await
        .unwrap();

    // Signed in again with the saved token: the same store opens.
    alice.core.disconnect().await;
    sign_in(&mut alice, &server, "alice", "").await;
    assert_eq!(alice.core.draft(LOBBY).await.unwrap(), Some(draft));

    alice
        .core
        .send_message(text(LOBBY, "half a thought"))
        .await
        .unwrap();
    assert_eq!(alice.core.draft(LOBBY).await.unwrap(), None);
}

fn photo() -> Vec<u8> {
    let image = image::RgbImage::from_fn(64, 32, |x, y| image::Rgb([x as u8 * 4, y as u8 * 8, 99]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .write_image(image.as_raw(), 64, 32, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn attachments_are_sent_shown_and_saved() {
    let (_server, mut alice, mut bob) = two().await;
    let photo_id = alice
        .core
        .attach_file("cat.jpg".to_owned(), photo())
        .unwrap();
    let text_id = alice
        .core
        .attach_file(r"..\..\evil.txt".to_owned(), b"plain words".to_vec())
        .unwrap();
    let id = alice
        .core
        .send_message(SendRequest {
            attachments: vec![photo_id, text_id],
            send_id: 7,
            ..text(LOBBY, "files")
        })
        .await
        .unwrap();
    // The last progress report says everything went out.
    let mut last = None;
    while let Ok(event) = alice.events.try_recv() {
        if let UiEvent::Upload {
            send_id: 7,
            sent,
            total,
        } = event
        {
            last = Some((sent, total));
        }
    }
    let (sent, total) = last.expect("no progress reported");
    assert_eq!(sent, total);
    // Attachments are used once.
    assert!(
        alice
            .core
            .send_message(SendRequest {
                attachments: vec![photo_id],
                ..text(LOBBY, "again")
            })
            .await
            .is_err()
    );

    let seen = message(&mut bob, id, false).await;
    assert_eq!(seen.attachments.len(), 2);
    let picture = &seen.attachments[0];
    assert_eq!(picture.name, "cat.jpg");
    assert!(picture.image);
    assert!(picture.thumbnail);
    assert_eq!((picture.width, picture.height), (64, 32));
    let words = &seen.attachments[1];
    assert!(!words.image);

    let thumbnail = bob.core.media(id, 0, MediaKind::Thumbnail).await.unwrap();
    assert_eq!(thumbnail.mime, "image/webp");
    let full = bob.core.media(id, 0, MediaKind::File).await.unwrap();
    assert_eq!(full.mime, "image/jpeg");
    // Twice: from the cache.
    assert_eq!(bob.core.media(id, 0, MediaKind::File).await.unwrap(), full);
    // Only pictures are served to the webview.
    assert!(bob.core.media(id, 1, MediaKind::File).await.is_err());
    assert!(bob.core.media(id, 5, MediaKind::File).await.is_err());

    let downloads = tempfile::tempdir().unwrap();
    let saved = bob
        .core
        .save_attachment(id, 1, downloads.path())
        .await
        .unwrap();
    assert_eq!(saved, downloads.path().join("evil.txt"));
    assert_eq!(std::fs::read(&saved).unwrap(), b"plain words");
    // A second save keeps the first file.
    let again = bob
        .core
        .save_attachment(id, 1, downloads.path())
        .await
        .unwrap();
    assert_eq!(again, downloads.path().join("evil (1).txt"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_can_be_cancelled() {
    let server = Server::start().await;
    let mut alice = app(1);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    let big: Vec<u8> = (0..3 * 1024 * 1024u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let file = alice.core.attach_file("big.bin".to_owned(), big).unwrap();
    let core = Arc::new(alice.core);
    let sender = core.clone();
    let sending = tokio::spawn(async move {
        sender
            .send_message(SendRequest {
                attachments: vec![file],
                send_id: 3,
                ..text(LOBBY, "big")
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    core.cancel_send(3);
    let result = tokio::time::timeout(STEP, sending).await.unwrap().unwrap();
    assert_eq!(result, Err(CommandError::Cancelled));
    assert!(core.history(LOBBY, 0).await.unwrap().items.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mentions_notify_unless_seen_and_focus_opens_the_channel() {
    let (_server, alice, mut bob) = two().await;
    let bob_id = bob.user_id;
    let mention = |text: &str| SendRequest {
        mentions: vec![bob_id],
        ..self::text(LOBBY, text)
    };

    // Window not focused: a notification without the text.
    let id = alice.core.send_message(mention("@bob one")).await.unwrap();
    message(&mut bob, id, false).await;
    let shown = bob.notifications.lock().unwrap().clone();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "alice mentioned you");
    assert_eq!(shown[0].body, "in #Lobby");
    assert!(bob.core.attention().has_dot());

    // Focus soon after opens that channel.
    bob.core.window_focus(true);
    wait(&mut bob, |e| {
        matches!(e, UiEvent::OpenChat { channel_id: LOBBY })
    })
    .await;

    // Looking at the channel: nothing.
    bob.core.set_open_chat(Some(LOBBY));
    let id = alice.core.send_message(mention("@bob two")).await.unwrap();
    message(&mut bob, id, false).await;
    assert_eq!(bob.notifications.lock().unwrap().len(), 1);

    // A sound for each, also for the one read at once.
    tokio::time::timeout(STEP, async {
        while bob.audio.sounds.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("two sounds");

    // "All messages", with the text.
    bob.core.window_focus(false);
    bob.core
        .update_settings(Settings {
            notify_on: NotifyOn::All,
            notification_text: true,
            ..bob.core.settings()
        })
        .unwrap();
    let id = alice
        .core
        .send_message(text(LOBBY, "plain news"))
        .await
        .unwrap();
    message(&mut bob, id, false).await;
    let shown = bob.notifications.lock().unwrap().clone();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1].title, "alice");
    assert_eq!(shown[1].body, "in #Lobby: plain news");
    // Own messages never notify.
    assert!(alice.notifications.lock().unwrap().is_empty());
    // With "Nothing", a mention is silent.
    bob.core
        .update_settings(Settings {
            notify_on: NotifyOn::Nothing,
            ..bob.core.settings()
        })
        .unwrap();
    let id = alice.core.send_message(mention("@bob 3")).await.unwrap();
    message(&mut bob, id, false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Neither that one nor the message without a mention made a sound.
    assert_eq!(bob.audio.sounds.load(Ordering::SeqCst), 2);
    assert_eq!(alice.audio.sounds.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_state_is_given_to_a_window_that_loads_later() {
    let (_server, alice, mut bob) = two().await;
    let id = alice
        .core
        .send_message(text(LOBBY, "while away"))
        .await
        .unwrap();
    message(&mut bob, id, false).await;
    unread(&mut bob, 1, 0).await;
    let summary = bob.core.chat_summary();
    assert_eq!(summary.status, ChatStatus::Ready);
    assert_eq!(summary.unread.len(), 1);
    assert_eq!(summary.unread[0].channel_id, LOBBY);
    assert_eq!(summary.unread[0].count, 1);
}

/// Signs in without answering the identity question; returns the status the chat asks for.
async fn sign_in_waiting(app: &mut App, server: &Server, name: &str) -> ChatStatus {
    app.core
        .connect(server.request(name, PASSWORD))
        .await
        .unwrap();
    loop {
        if let UiEvent::Chat { status } = wait(app, |e| matches!(e, UiEvent::Chat { .. })).await
            && status != ChatStatus::Waiting
        {
            return status;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_device_unlocks_with_the_chat_password_and_old_devices_can_be_revoked() {
    let server = Server::start().await;
    let mut first = app(0);
    assert_eq!(
        sign_in_waiting(&mut first, &server, "alice").await,
        ChatStatus::NeedsSetup
    );
    // The account password is refused: the server receives it.
    assert!(matches!(
        first.core.create_identity(PASSWORD).await,
        Err(CommandError::Invalid(_))
    ));
    first.core.create_identity(CHAT_PASSWORD).await.unwrap();
    wait(&mut first, |e| {
        matches!(
            e,
            UiEvent::Chat {
                status: ChatStatus::Ready
            }
        )
    })
    .await;
    let id = first
        .core
        .send_message(text(LOBBY, "before"))
        .await
        .unwrap();

    let mut second = app(0);
    assert_eq!(
        sign_in_waiting(&mut second, &server, "alice").await,
        ChatStatus::NeedsRecovery
    );
    assert_eq!(
        second.core.chat_password().await.unwrap(),
        ChatPasswordView {
            status: ChatPasswordStatus::Set,
            needs_current: true,
        }
    );
    // A wrong password or phrase is refused and changes nothing.
    assert!(matches!(
        second.core.unlock_identity("something else").await,
        Err(CommandError::Invalid(_))
    ));
    let wrong = "abandon ".repeat(23) + "art";
    assert!(matches!(
        second.core.recover_identity(&wrong, "").await,
        Err(CommandError::Invalid(_))
    ));
    assert!(matches!(
        second.core.recover_identity("not words", "").await,
        Err(CommandError::Invalid(_))
    ));
    second.core.unlock_identity(CHAT_PASSWORD).await.unwrap();
    wait(&mut second, |e| {
        matches!(
            e,
            UiEvent::Chat {
                status: ChatStatus::Ready
            }
        )
    })
    .await;
    let history = second.core.history(LOBBY, 0).await.unwrap();
    assert_eq!(
        history.items.last().map(|m| (m.id, m.text.as_str())),
        Some((id, "before"))
    );

    let devices = second.core.account_devices().await.unwrap();
    assert_eq!(devices.len(), 2);
    let old = devices.iter().find(|d| !d.current).unwrap();
    assert!(devices.iter().any(|d| d.current));
    second.core.revoke_device(old.device_id).await.unwrap();
    let devices = second.core.account_devices().await.unwrap();
    assert!(
        devices
            .iter()
            .find(|d| d.device_id == old.device_id)
            .unwrap()
            .revoked_at_ms
            > 0
    );
    // The own safety code is the same on both devices.
    let me = second.user_id;
    assert_eq!(
        second.core.safety_code(me).await.unwrap(),
        first.core.safety_code(me).await.unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_identity_reset_blocks_sending_until_accepted() {
    let (_server, mut alice, mut bob) = two().await;
    let hello = bob.core.send_message(text(LOBBY, "hello")).await.unwrap();
    message(&mut alice, hello, false).await;
    let old_code = alice.core.safety_code(bob.user_id).await.unwrap().unwrap();

    // Bob forgot his chat password.
    bob.core
        .reset_identity("sept renards bleus au quai")
        .await
        .unwrap();
    let changed = wait(&mut alice, |e| matches!(e, UiEvent::IdentityChanged { .. })).await;
    assert_eq!(
        changed,
        UiEvent::IdentityChanged {
            user_id: bob.user_id,
            name: "bob".to_owned()
        }
    );
    assert_eq!(
        alice.core.pending_identity_changes().await.unwrap().len(),
        1
    );
    assert_eq!(
        alice.core.send_message(text(LOBBY, "still there?")).await,
        Err(CommandError::IdentityChangePending)
    );
    let new_code = alice.core.safety_code(bob.user_id).await.unwrap().unwrap();
    assert_ne!(new_code, old_code);
    alice
        .core
        .accept_identity_change(bob.user_id)
        .await
        .unwrap();
    assert!(
        alice
            .core
            .pending_identity_changes()
            .await
            .unwrap()
            .is_empty()
    );
    let again = alice
        .core
        .send_message(text(LOBBY, "still there?"))
        .await
        .unwrap();
    message(&mut bob, again, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn joins_and_removals_reach_the_chat() {
    let server = Server::start().await;
    let mut alice = app(0);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    let mut bob = app(0);
    sign_in(&mut bob, &server, "bob", PASSWORD).await;
    let joined = wait(
        &mut alice,
        |e| matches!(e, UiEvent::Membership { joined: true, name, .. } if name == "bob"),
    )
    .await;
    let UiEvent::Membership {
        channel_id,
        user_id,
        ..
    } = joined
    else {
        unreachable!()
    };
    assert_eq!((channel_id, user_id), (LOBBY, bob.user_id));
    // Bob's only device is revoked from another session of his: it leaves the groups.
    let devices = bob.core.account_devices().await.unwrap();
    let mine = devices.iter().find(|d| d.current).unwrap().device_id;
    bob.core.revoke_device(mine).await.unwrap();
    // The server proposes the removal; the next sender commits it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    alice.core.send_message(text(LOBBY, "bye")).await.unwrap();
    wait(
        &mut alice,
        |e| matches!(e, UiEvent::Membership { joined: false, name, .. } if name == "bob"),
    )
    .await;
}

/// A channel created, changed or deleted by an administrator while people chat: the chat
/// stays ready, and the new channel is usable at once.
#[tokio::test(flavor = "multi_thread")]
async fn the_chat_goes_on_when_channels_change() {
    let (server, mut alice, mut bob) = two().await;
    vocal_server::accounts::create_user(server.handle.db(), "admin", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    let mut admin = app(0);
    sign_in(&mut admin, &server, "admin", PASSWORD).await;

    admin
        .core
        .create_channel(0, "Games", "lowLatency", 0)
        .await
        .unwrap();
    let event = wait(
        &mut alice,
        |e| matches!(e, UiEvent::State { channels, .. } if channels.len() == 4),
    )
    .await;
    let UiEvent::State {
        channels,
        new_connection,
        can_manage_channels,
        ..
    } = event
    else {
        unreachable!()
    };
    assert!(!new_connection);
    assert!(!can_manage_channels);
    let games = channels.iter().find(|c| c.name == "Games").unwrap();
    assert_eq!(games.profile, "lowLatency");

    // Alice's device enters the new channel's group in the background.
    let id = tokio::time::timeout(STEP, async {
        loop {
            match alice.core.send_message(text(games.id, "first")).await {
                Ok(id) => return id,
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(message(&mut alice, id, false).await.text, "first");

    admin.core.delete_channel(games.id).await.unwrap();
    // From the creation to the deletion, no event sent the chat back to waiting.
    wait(&mut bob, |e| {
        assert!(!matches!(e, UiEvent::Chat { status } if *status != ChatStatus::Ready));
        matches!(e, UiEvent::State { channels, .. } if channels.len() == 4)
    })
    .await;
    wait(&mut bob, |e| {
        assert!(!matches!(e, UiEvent::Chat { status } if *status != ChatStatus::Ready));
        matches!(e, UiEvent::State { channels, .. } if channels.len() == 3)
    })
    .await;
    let id = alice
        .core
        .send_message(text(LOBBY, "still here"))
        .await
        .unwrap();
    assert_eq!(message(&mut bob, id, false).await.text, "still here");
}

/// A picture of the user's own, prepared as the profile window does it.
async fn set_picture(app: &App) -> String {
    let avatar = app
        .core
        .crop_avatar(
            &photo(),
            Crop {
                x: 4,
                y: 0,
                side: 32,
            },
        )
        .unwrap();
    app.core
        .set_profile(ProfileRequest {
            personal_message: Some("Coffee ready".to_owned()),
            avatar: Some(AvatarChange::Picture {
                avatar: avatar.clone(),
            }),
            display_name: Some("Alice du 44".to_owned()),
        })
        .await
        .unwrap();
    avatar
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_away_can_be_mentioned() {
    let server = Server::start().await;
    // Bob has been there, then goes away before Alice comes: they never meet.
    let mut bob = app(0);
    sign_in(&mut bob, &server, "bob", PASSWORD).await;
    bob.core.disconnect().await;
    let mut alice = app(0);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    let members = alice.core.channel_members(LOBBY).await.unwrap();
    let names: Vec<&str> = members.iter().map(|m| m.display_name.as_str()).collect();
    assert_eq!(names, ["alice", "bob"]);
    let bob_id = members[1].user_id;
    alice
        .core
        .send_message(SendRequest {
            mentions: vec![bob_id],
            ..text(LOBBY, "@bob see you tonight")
        })
        .await
        .unwrap();

    // Bob finds the mention when he is back.
    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    unread(&mut bob, 1, 1).await;
    assert_eq!(bob.user_id, bob_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn names_of_absent_authors() {
    let server = Server::start().await;
    // Bob has been there, alone, then goes away.
    let mut bob = app(0);
    sign_in(&mut bob, &server, "bob", PASSWORD).await;
    bob.core.disconnect().await;

    // Meanwhile Alice writes and leaves: they never meet.
    let mut alice = app(0);
    sign_in(&mut alice, &server, "alice", PASSWORD).await;
    let avatar = set_picture(&alice).await;
    let id = alice
        .core
        .send_message(text(LOBBY, "anyone?"))
        .await
        .unwrap();
    alice.core.disconnect().await;

    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    // The message arrives while catching up, then who wrote it.
    let event = wait(&mut bob, |e| matches!(e, UiEvent::Profiles { .. })).await;
    let UiEvent::Profiles { profiles } = event else {
        unreachable!()
    };
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].user_id, alice.user_id);
    assert_eq!(profiles[0].display_name, "Alice du 44");
    assert_eq!(profiles[0].personal_message, "Coffee ready");
    assert_eq!(profiles[0].avatar, avatar);

    let page = bob.core.history(LOBBY, 0).await.unwrap();
    let shown = page.items.iter().find(|m| m.id == id).unwrap();
    assert_eq!(shown.author_name, "Alice du 44");
    assert_eq!(page.profiles, profiles);
    let path = format!("/avatar/{avatar}");
    let picture = bob
        .core
        .avatar(parse_avatar_path(&path).unwrap())
        .await
        .unwrap();
    assert!(picture.starts_with(&[0xFF, 0xD8, 0xFF]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_reaches_the_others_and_history_names_its_authors() {
    let (server, mut alice, mut bob) = two().await;
    let avatar = set_picture(&alice).await;
    let event = wait(
        &mut bob,
        |e| matches!(e, UiEvent::Member { member } if !member.avatar.is_empty()),
    )
    .await;
    let UiEvent::Member { member } = event else {
        unreachable!()
    };
    assert_eq!(member.avatar, avatar);
    assert_eq!(member.personal_message, "Coffee ready");

    let id = alice.core.send_message(text(LOBBY, "hello")).await.unwrap();
    message(&mut bob, id, false).await;
    let page = bob.core.history(LOBBY, 0).await.unwrap();
    assert!(
        page.profiles
            .iter()
            .any(|p| p.user_id == alice.user_id && p.avatar == avatar)
    );

    // A refused message says why; the picture goes away on its own.
    let refused = alice
        .core
        .set_profile(ProfileRequest {
            personal_message: Some("two\nlines".to_owned()),
            ..ProfileRequest::default()
        })
        .await;
    assert!(matches!(refused, Err(CommandError::Invalid(_))));
    alice
        .core
        .set_profile(ProfileRequest {
            avatar: Some(AvatarChange::Remove),
            ..ProfileRequest::default()
        })
        .await
        .unwrap();
    wait(&mut alice, |e| {
        matches!(e, UiEvent::Member { member }
            if member.avatar.is_empty() && member.personal_message == "Coffee ready")
    })
    .await;
    drop(server);
}
