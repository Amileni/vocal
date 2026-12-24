//! A test client with an identity key and an MLS device (`vocal-e2e`, a dev-dependency only:
//! the server itself never depends on it).

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use quinn::Endpoint;
use vocal_e2e::{Commit, ContentKey, Device, IdentityKey, LocalStore, body_hash};
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};
use vocal_server::ServerHandle;

use super::Client;

/// A signed-in client with a registered device.
pub struct E2e {
    pub client: Client,
    pub identity: Arc<IdentityKey>,
    pub device: Device,
    pub device_id: u64,
    /// Identity keys pinned so far, by user id.
    pub book: BTreeMap<u64, [u8; 32]>,
    /// Last event `seq` applied.
    pub seq: u64,
}

impl Deref for E2e {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
    }
}

impl DerefMut for E2e {
    fn deref_mut(&mut self) -> &mut Client {
        &mut self.client
    }
}

pub fn new_device() -> Device {
    Device::open(LocalStore::open_in_memory(&[7; 32]).unwrap()).unwrap()
}

impl E2e {
    /// Creates the account, signs in, registers a new identity key and a device.
    pub async fn login(endpoint: &Endpoint, server: &ServerHandle, username: &str) -> E2e {
        let client = Client::login(endpoint, server, username).await;
        let identity = Arc::new(IdentityKey::generate().unwrap());
        let mut e2e = E2e::with_identity(client, identity).await;
        let public_key = e2e.identity.public_key().to_vec();
        let reply = e2e
            .client
            .request(C::RegisterIdentity(pb::RegisterIdentity {
                public_key,
                sealed_secret: Vec::new(),
            }))
            .await;
        assert_eq!(reply, S::Ok(pb::Ok {}));
        e2e.register_device().await;
        e2e
    }

    /// Another device of an account that already has `identity`.
    pub async fn another_device(
        endpoint: &Endpoint,
        server: &ServerHandle,
        username: &str,
        identity: Arc<IdentityKey>,
    ) -> E2e {
        let client = Client::login_existing(endpoint, server, username).await;
        let mut e2e = E2e::with_identity(client, identity).await;
        e2e.register_device().await;
        e2e
    }

    async fn with_identity(client: Client, identity: Arc<IdentityKey>) -> E2e {
        let mut book = BTreeMap::new();
        book.insert(client.user_id, identity.public_key());
        E2e {
            client,
            identity,
            device: new_device(),
            device_id: 0,
            book,
            seq: 0,
        }
    }

    /// Certifies the device and registers it on this session.
    pub async fn register_device(&mut self) {
        let certificate = self
            .identity
            .certify(&self.device.public_key(), self.client.user_id);
        self.device.set_certificate(certificate.clone()).unwrap();
        let reply = self
            .client
            .request(C::RegisterDevice(pb::RegisterDevice {
                certificate: prost::Message::encode_to_vec(&certificate),
                name: "test device".to_owned(),
            }))
            .await;
        let S::DeviceRegistered(registered) = reply else {
            panic!("expected DeviceRegistered, got {reply:?}");
        };
        self.device_id = registered.device_id;
    }

    /// Pins the identity keys of these accounts.
    pub async fn learn(&mut self, user_ids: &[u64]) {
        let reply = self
            .client
            .request(C::GetIdentities(pb::GetIdentities {
                user_ids: user_ids.to_vec(),
            }))
            .await;
        let S::Identities(identities) = reply else {
            panic!("expected Identities, got {reply:?}");
        };
        for key in identities.identities {
            self.book
                .insert(key.user_id, key.public_key.try_into().unwrap());
        }
    }

    /// Pins the identity keys of every account of a test server (ids 1 to 20).
    pub async fn learn_everyone(&mut self) {
        let ids: Vec<u64> = (1..=20).collect();
        self.learn(&ids).await;
    }

    /// The channel's group info, `None` if it has no group.
    pub async fn group_info(&mut self, channel_id: u64) -> Option<pb::GroupInfo> {
        match self
            .client
            .request(C::GetGroupInfo(pb::GetGroupInfo { channel_id }))
            .await
        {
            S::GroupInfo(info) => Some(info),
            S::Error(e) if e.code() == pb::ErrorCode::NotFound => None,
            other => panic!("expected GroupInfo, got {other:?}"),
        }
    }

    /// Creates the channel's group on the server.
    pub async fn create_group(&mut self, channel_id: u64) -> S {
        let creation = self
            .device
            .create_group(channel_id, &self.client.external_sender)
            .unwrap();
        self.client
            .request(C::CreateGroup(pb::CreateGroup {
                channel_id,
                group_info: creation.group_info,
            }))
            .await
    }

    /// Builds an external commit into the channel's group, from the server's group info.
    pub async fn join_commit(&mut self, channel_id: u64) -> Commit {
        self.learn_everyone().await;
        let info = self.group_info(channel_id).await.expect("no group");
        self.device
            .join_external(channel_id, &info.group_info, &self.book)
            .unwrap()
    }

    pub async fn send_commit(&mut self, channel_id: u64, commit: &Commit) -> S {
        self.client
            .request(C::Commit(pb::Commit {
                channel_id,
                epoch: commit.epoch,
                commit: commit.commit.clone(),
                group_info: commit.group_info.clone(),
            }))
            .await
    }

    /// Creates the channel's group, or joins it.
    pub async fn enter(&mut self, channel_id: u64) {
        if self.group_info(channel_id).await.is_none() {
            assert_eq!(self.create_group(channel_id).await, S::Ok(pb::Ok {}));
            return;
        }
        let commit = self.join_commit(channel_id).await;
        assert_eq!(
            self.send_commit(channel_id, &commit).await,
            S::Ok(pb::Ok {})
        );
    }

    /// Applies the handshakes of the event log since the last call.
    pub async fn catch_up(&mut self) {
        self.learn_everyone().await;
        loop {
            let reply = self
                .client
                .request(C::Sync(pb::Sync {
                    after_seq: self.seq,
                }))
                .await;
            let S::SyncBatch(batch) = reply else {
                panic!("expected SyncBatch, got {reply:?}");
            };
            for event in &batch.events {
                self.apply(event);
            }
            self.seq = self.seq.max(batch.last_seq);
            if !batch.has_more {
                break;
            }
        }
    }

    /// Applies one event (handshakes only).
    pub fn apply(&mut self, event: &pb::MessageEvent) {
        if let Some(pb::message_event::Event::Handshake(handshake)) = &event.event
            && event.seq > self.seq
            && self.device.has_group(handshake.channel_id)
        {
            self.device
                .apply_handshake(handshake.channel_id, &handshake.message, &self.book)
                .unwrap();
        }
        self.seq = self.seq.max(event.seq);
    }

    /// An MLS application message for the channel, at the device's current epoch.
    pub fn encrypt(&mut self, channel_id: u64, ciphertext: &[u8]) -> Vec<u8> {
        let key = ContentKey::generate().unwrap();
        self.device
            .encrypt(channel_id, &key, &body_hash(ciphertext))
            .unwrap()
    }

    /// `SendMessage` with `ciphertext`, after entering the channel's group if needed.
    pub async fn send_text(&mut self, channel_id: u64, ciphertext: &[u8]) -> S {
        self.send_files(channel_id, ciphertext, &[]).await
    }

    /// [`E2e::send_text`] referring to uploaded files.
    pub async fn send_files(&mut self, channel_id: u64, ciphertext: &[u8], file_ids: &[u64]) -> S {
        if !self.device.has_group(channel_id) {
            self.enter(channel_id).await;
        }
        let mls_message = self.encrypt(channel_id, ciphertext);
        self.client
            .request(C::SendMessage(pb::SendMessage {
                channel_id,
                reply_to: 0,
                file_ids: file_ids.to_vec(),
                mls_message,
                ciphertext: ciphertext.to_vec(),
                mentions: Vec::new(),
            }))
            .await
    }
}
