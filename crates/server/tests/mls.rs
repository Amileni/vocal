//! The MLS delivery service (T3.5): groups, commits, the server's removal proposals,
//! application message checks and key backups.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use common::e2e::E2e;
use common::*;
use openmls::messages::group_info::GroupInfo;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::{
    BasicCredential, CredentialWithKey, LeafNodeIndex, MIXED_PLAINTEXT_WIRE_FORMAT_POLICY,
    MlsGroup, MlsGroupJoinConfig, MlsMessageBodyIn, MlsMessageIn, MlsMessageOut,
};
use openmls::prelude::{Extension, Extensions};
use openmls_rust_crypto::OpenMlsRustCrypto;
use openmls_traits::OpenMlsProvider as _;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use prost::Message as _;
use vocal_e2e::IdentityKey;
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};
use vocal_protocol::perm::VIEW_CHANNEL;
use vocal_server::ServerHandle;

const LOBBY: u64 = 1;
const MUSIC: u64 = 3;

fn error_code(body: &S) -> pb::ErrorCode {
    match body {
        S::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn ok() -> S {
    S::Ok(pb::Ok {})
}

/// The next live handshake event that the client has not applied yet.
async fn next_handshake(client: &mut E2e) -> (u64, pb::MlsHandshake) {
    loop {
        let msg = tokio::time::timeout(STEP, client.next_event())
            .await
            .expect("timed out waiting for a handshake");
        if let Some(S::MessageEvent(pb::MessageEvent {
            seq,
            event: Some(pb::message_event::Event::Handshake(handshake)),
        })) = msg.body
            && seq > client.seq
        {
            return (seq, handshake);
        }
    }
}

/// Whether an MLS message is a proposal (the server's removals) rather than a commit.
fn is_proposal(message: &[u8]) -> bool {
    let message = MlsMessageIn::tls_deserialize_exact(message)
        .unwrap()
        .try_into_protocol_message()
        .unwrap();
    message.content_type() == openmls::prelude::ContentType::Proposal
}

async fn count(server: &ServerHandle, table: &'static str) -> i64 {
    server
        .db()
        .call(move |conn| {
            Ok(conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)
        })
        .await
        .unwrap()
}

async fn send_message(client: &mut E2e, channel_id: u64, mls_message: Vec<u8>) -> S {
    client
        .request(C::SendMessage(pb::SendMessage {
            channel_id,
            reply_to: 0,
            file_ids: Vec::new(),
            mls_message,
            ciphertext: b"ciphertext".to_vec(),
            mentions: Vec::new(),
        }))
        .await
}

/// Alice created the Lobby's group and Bob joined it; both caught up and live.
async fn alice_and_bob(server: &ServerHandle) -> (E2e, E2e) {
    let endpoint = client_endpoint(server);
    let mut alice = E2e::login(&endpoint, server, "alice").await;
    let mut bob = E2e::login(&endpoint, server, "bob").await;
    alice.learn(&[bob.user_id]).await;
    bob.learn(&[alice.user_id]).await;
    alice.enter(LOBBY).await;
    bob.enter(LOBBY).await;
    alice.catch_up().await;
    bob.catch_up().await;
    assert_eq!(alice.device.members(LOBBY).unwrap().len(), 2);
    (alice, bob)
}

#[tokio::test]
async fn create_group_only_once() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    assert!(!alice.client.external_sender.is_empty());
    assert_eq!(alice.external_sender, bob.external_sender);

    // Without a registered device, no MLS request.
    let mut nobody = Client::login(&endpoint, &server, "nobody").await;
    let creation = bob
        .device
        .create_group(MUSIC, &bob.client.external_sender)
        .unwrap();
    let refused = nobody
        .request(C::CreateGroup(pb::CreateGroup {
            channel_id: MUSIC,
            group_info: creation.group_info.clone(),
        }))
        .await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    // The only member must be the session's own device.
    let refused = alice
        .request(C::CreateGroup(pb::CreateGroup {
            channel_id: MUSIC,
            group_info: creation.group_info,
        }))
        .await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    // The server must be the external sender.
    let stranger = Ed25519KeyPair::generate().unwrap();
    let other_sender = openmls::prelude::ExternalSender::new(
        stranger.public_key().as_ref().to_vec().into(),
        BasicCredential::new(b"vocal-server".to_vec()).into(),
    )
    .tls_serialize_detached()
    .unwrap();
    let wrong = alice.device.create_group(MUSIC, &other_sender).unwrap();
    let refused = alice
        .request(C::CreateGroup(pb::CreateGroup {
            channel_id: MUSIC,
            group_info: wrong.group_info,
        }))
        .await;
    assert_eq!(error_code(&refused), pb::ErrorCode::BadRequest);
    let garbage = alice
        .request(C::CreateGroup(pb::CreateGroup {
            channel_id: MUSIC,
            group_info: vec![1, 2, 3],
        }))
        .await;
    assert_eq!(error_code(&garbage), pb::ErrorCode::BadRequest);

    assert_eq!(alice.create_group(LOBBY).await, ok());
    let info = alice.group_info(LOBBY).await.unwrap();
    assert_eq!(info.epoch, 0);
    assert_eq!(
        error_code(&bob.create_group(LOBBY).await),
        pb::ErrorCode::Conflict
    );
    assert!(bob.group_info(MUSIC).await.is_none());
}

#[tokio::test]
async fn commit_with_stale_epoch_gets_conflict() {
    let (_dir, server) = start_server().await;
    let (mut alice, mut bob) = alice_and_bob(&server).await;
    let endpoint = client_endpoint(&server);
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.learn(&[alice.user_id, bob.user_id]).await;

    // Carol's join and Alice's update are both on epoch 1: the first one wins.
    let join = carol.join_commit(LOBBY).await;
    let update = alice.device.commit_update(LOBBY).unwrap();
    assert_eq!((join.epoch, update.epoch), (1, 1));
    assert_eq!(alice.send_commit(LOBBY, &update).await, ok());
    assert_eq!(
        error_code(&carol.send_commit(LOBBY, &join).await),
        pb::ErrorCode::Conflict
    );

    // The accepted commit is an event, and its group info is kept.
    let (seq, handshake) = next_handshake(&mut bob).await;
    assert_eq!(handshake.epoch, 1);
    assert_eq!(handshake.message, update.commit);
    let info = carol.group_info(LOBBY).await.unwrap();
    assert_eq!((info.epoch, &info.group_info), (2, &update.group_info));
    bob.apply(&pb::MessageEvent {
        seq,
        event: Some(pb::message_event::Event::Handshake(handshake)),
    });
    assert_eq!(bob.device.epoch(LOBBY).unwrap(), 2);

    // The loser joins again from the new group info.
    carol.device.forget_group(LOBBY).unwrap();
    carol.enter(LOBBY).await;
    bob.catch_up().await;
    assert_eq!(bob.device.members(LOBBY).unwrap().len(), 3);
}

#[tokio::test]
async fn external_join_requires_view_channel() {
    let (_dir, server) = start_server().await;
    let (_alice, mut bob) = alice_and_bob(&server).await;
    let endpoint = client_endpoint(&server);
    let hidden = new_permission_group(&server, "Hidden").await;
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    let lobby = bob.group_info(LOBBY).await.unwrap();
    set_channel_override(&server, LOBBY, hidden, 0, VIEW_CHANNEL).await;
    add_to_group(&server, carol.user_id, hidden).await;
    server.reload_permissions().await.unwrap();

    assert!(carol.group_info(LOBBY).await.is_none());
    carol.learn(&[bob.user_id, _alice.user_id]).await;
    let join = carol
        .device
        .join_external(LOBBY, &lobby.group_info, &carol.book)
        .unwrap();
    assert_eq!(
        error_code(&carol.send_commit(LOBBY, &join).await),
        pb::ErrorCode::NotFound
    );

    // The joiner's leaf must be the session's own registered device.
    let mut dave = E2e::login(&endpoint, &server, "dave").await;
    let join = dave.join_commit(LOBBY).await;
    let mut dave_laptop =
        E2e::another_device(&endpoint, &server, "dave", dave.identity.clone()).await;
    assert_eq!(
        error_code(&dave_laptop.send_commit(LOBBY, &join).await),
        pb::ErrorCode::Forbidden
    );
    // A revoked device cannot join either.
    let device_id = dave.device_id;
    let revoked = dave
        .request(C::RevokeDevice(pb::RevokeDevice { device_id }))
        .await;
    assert_eq!(revoked, ok());
    assert_eq!(
        error_code(&dave.send_commit(LOBBY, &join).await),
        pb::ErrorCode::Forbidden
    );
}

#[tokio::test]
async fn commit_carries_its_group_info() {
    let (_dir, server) = start_server().await;
    let (mut alice, _bob) = alice_and_bob(&server).await;
    let before = alice.group_info(LOBBY).await.unwrap();
    let mut update = alice.device.commit_update(LOBBY).unwrap();
    let good = update.group_info.clone();

    // The group info of the epoch before does not match the commit.
    update.group_info = before.group_info;
    assert_eq!(
        error_code(&alice.send_commit(LOBBY, &update).await),
        pb::ErrorCode::Conflict
    );
    update.group_info = vec![0; 10];
    assert_eq!(
        error_code(&alice.send_commit(LOBBY, &update).await),
        pb::ErrorCode::BadRequest
    );
    // Nothing changed meanwhile.
    assert_eq!(alice.group_info(LOBBY).await.unwrap().epoch, before.epoch);
    update.group_info = good;
    assert_eq!(alice.send_commit(LOBBY, &update).await, ok());
    assert_eq!(
        alice.group_info(LOBBY).await.unwrap().epoch,
        before.epoch + 1
    );
}

/// Hides the Lobby from `user_id` and reloads the permissions.
async fn hide_lobby(server: &ServerHandle, user_id: u64) {
    let hidden = new_permission_group(server, &format!("Hidden {user_id}")).await;
    set_channel_override(server, LOBBY, hidden, 0, VIEW_CHANNEL).await;
    add_to_group(server, user_id, hidden).await;
    server.reload_permissions().await.unwrap();
}

#[tokio::test]
async fn commit_must_include_pending_proposals() {
    let (_dir, server) = start_server().await;
    let (mut alice, bob) = alice_and_bob(&server).await;
    // Alice prepares an update before the server proposes Bob's removal.
    let update = alice.device.commit_update(LOBBY).unwrap();
    hide_lobby(&server, bob.user_id).await;
    assert!(is_proposal(&next_handshake(&mut alice).await.1.message));
    assert_eq!(
        error_code(&alice.send_commit(LOBBY, &update).await),
        pb::ErrorCode::Conflict
    );

    // An external commit cannot refer to proposals: it is accepted, and the server proposes
    // the removal again on the new epoch.
    let endpoint = client_endpoint(&server);
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.learn(&[alice.user_id, bob.user_id]).await;
    carol.enter(LOBBY).await;
    let (join_seq, join) = next_handshake(&mut alice).await;
    assert!(!is_proposal(&join.message));
    let (_, again) = next_handshake(&mut alice).await;
    assert!(is_proposal(&again.message));
    assert_eq!(again.epoch, join.epoch + 1);

    // A member commit on the new epoch that leaves the new proposal out is refused too.
    alice.device.discard_commit(LOBBY).unwrap();
    alice.learn_everyone().await;
    alice.apply(&pb::MessageEvent {
        seq: join_seq,
        event: Some(pb::message_event::Event::Handshake(join)),
    });
    let without = alice.device.commit_update(LOBBY).unwrap();
    assert_eq!(without.epoch, again.epoch);
    assert_eq!(
        error_code(&alice.send_commit(LOBBY, &without).await),
        pb::ErrorCode::Conflict
    );

    // Once Alice has the proposal, her commit includes it.
    alice.device.discard_commit(LOBBY).unwrap();
    alice.catch_up().await;
    let commit = alice.device.commit_pending(LOBBY).unwrap().unwrap();
    assert_eq!(alice.send_commit(LOBBY, &commit).await, ok());
    alice.catch_up().await;
    let members = alice.device.members(LOBBY).unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|m| m.device.user_id != bob.user_id));
}

#[tokio::test]
async fn device_rejoins_in_place_of_its_former_leaf() {
    let (_dir, server) = start_server().await;
    let (mut alice, mut bob) = alice_and_bob(&server).await;
    // Bob's device lost its group state: its external commit removes its own former leaf.
    bob.device.forget_group(LOBBY).unwrap();
    bob.enter(LOBBY).await;
    alice.catch_up().await;
    let members = alice.device.members(LOBBY).unwrap();
    assert_eq!(members.len(), 2);
    let bob_key = bob.device.public_key();
    assert_eq!(
        members
            .iter()
            .filter(|m| m.device.device_key == bob_key)
            .count(),
        1
    );
    // The group info the server keeps agrees: a newcomer finds Alice, Bob and itself.
    let endpoint = client_endpoint(&server);
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.enter(LOBBY).await;
    assert_eq!(carol.device.members(LOBBY).unwrap().len(), 3);
    bob.catch_up().await;
    let mls_message = bob.encrypt(LOBBY, b"back");
    assert!(matches!(
        send_message(&mut bob, LOBBY, mls_message).await,
        S::MessageEvent(_)
    ));
}

#[tokio::test]
async fn losing_view_channel_proposes_removal() {
    let (_dir, server) = start_server().await;
    let (mut alice, bob) = alice_and_bob(&server).await;
    let endpoint = client_endpoint(&server);
    let mut bob_phone = E2e::another_device(&endpoint, &server, "bob", bob.identity.clone()).await;
    bob_phone.learn(&[alice.user_id]).await;
    bob_phone.enter(LOBBY).await;
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.learn(&[alice.user_id, bob.user_id]).await;
    carol.enter(LOBBY).await;
    let mut dave = E2e::login(&endpoint, &server, "dave").await;
    dave.learn(&[alice.user_id, bob.user_id, carol.user_id])
        .await;
    dave.enter(LOBBY).await;
    alice.catch_up().await;
    assert_eq!(alice.device.members(LOBBY).unwrap().len(), 5);

    // Bob loses the channel: both his devices are proposed for removal.
    hide_lobby(&server, bob.user_id).await;
    for _ in 0..2 {
        assert!(is_proposal(&next_handshake(&mut alice).await.1.message));
    }
    // A disabled account, and a revoked device.
    let carol_id = carol.user_id;
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "UPDATE users SET disabled = 1 WHERE id = ?1",
                [i64::try_from(carol_id).unwrap()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    server.reload_permissions().await.unwrap();
    assert!(is_proposal(&next_handshake(&mut alice).await.1.message));
    let device_id = dave.device_id;
    let revoked = dave
        .request(C::RevokeDevice(pb::RevokeDevice { device_id }))
        .await;
    assert_eq!(revoked, ok());
    assert!(is_proposal(&next_handshake(&mut alice).await.1.message));
    // A reload proposes nothing twice.
    server.reload_permissions().await.unwrap();
    assert_eq!(count(&server, "mls_handshakes").await, 4 + 4);

    alice.catch_up().await;
    let commit = alice.device.commit_pending(LOBBY).unwrap().unwrap();
    assert_eq!(alice.send_commit(LOBBY, &commit).await, ok());
    alice.catch_up().await;
    assert_eq!(alice.device.members(LOBBY).unwrap().len(), 1);
}

#[tokio::test]
async fn application_message_needs_current_epoch_and_no_pending_proposal() {
    let (_dir, server) = start_server().await;
    let (mut alice, mut bob) = alice_and_bob(&server).await;

    let early = bob.encrypt(LOBBY, b"ciphertext");
    let update = alice.device.commit_update(LOBBY).unwrap();
    assert_eq!(alice.send_commit(LOBBY, &update).await, ok());
    assert_eq!(
        error_code(&send_message(&mut bob, LOBBY, early).await),
        pb::ErrorCode::Conflict
    );
    bob.catch_up().await;
    let current = bob.encrypt(LOBBY, b"ciphertext");
    assert!(matches!(
        send_message(&mut bob, LOBBY, current).await,
        S::MessageEvent(_)
    ));

    // The Music channel has no group: a message of the Lobby's group does not fit.
    let elsewhere = bob.encrypt(LOBBY, b"ciphertext");
    assert_eq!(
        error_code(&send_message(&mut bob, MUSIC, elsewhere).await),
        pb::ErrorCode::Conflict
    );
    // Not an application message.
    assert_eq!(
        error_code(&send_message(&mut bob, LOBBY, update.commit.clone()).await),
        pb::ErrorCode::BadRequest
    );

    // While a removal waits for a commit, nothing is sent.
    let endpoint = client_endpoint(&server);
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.learn(&[alice.user_id, bob.user_id]).await;
    carol.enter(LOBBY).await;
    bob.catch_up().await;
    // Encrypted before Bob applies the server's proposal (his client would refuse after).
    hide_lobby(&server, carol.user_id).await;
    let blocked = bob.encrypt(LOBBY, b"ciphertext");
    assert_eq!(
        error_code(&send_message(&mut bob, LOBBY, blocked).await),
        pb::ErrorCode::Conflict
    );
    bob.catch_up().await;
    let commit = bob.device.commit_pending(LOBBY).unwrap().unwrap();
    assert_eq!(bob.send_commit(LOBBY, &commit).await, ok());
    bob.catch_up().await;
    let after = bob.encrypt(LOBBY, b"ciphertext");
    assert!(matches!(
        send_message(&mut bob, LOBBY, after).await,
        S::MessageEvent(_)
    ));
}

fn history_backups(body: S) -> Vec<Vec<u8>> {
    let S::History(history) = body else {
        panic!("expected History, got {body:?}");
    };
    history.messages.into_iter().map(|m| m.key_backup).collect()
}

fn get_history() -> C {
    C::GetHistory(pb::GetHistory {
        channel_id: LOBBY,
        before_message_id: 0,
        limit: 10,
    })
}

fn put(message_id: u64, key: &[u8]) -> C {
    C::PutKeyBackups(pb::PutKeyBackups {
        backups: vec![pb::KeyBackup {
            message_id,
            encrypted_key: key.to_vec(),
        }],
    })
}

#[tokio::test]
async fn key_backups_are_per_user() {
    let (_dir, server) = start_server().await;
    let (mut alice, mut bob) = alice_and_bob(&server).await;
    let S::MessageEvent(pb::MessageEvent {
        event: Some(pb::message_event::Event::Message(message)),
        ..
    }) = alice.send_text(LOBBY, b"hello").await
    else {
        panic!()
    };
    assert_eq!(message.author_device_id, alice.device_id);
    assert_eq!(alice.request(put(message.id, b"alice key")).await, ok());
    assert_eq!(bob.request(put(message.id, b"bob key")).await, ok());
    assert_eq!(
        history_backups(alice.request(get_history()).await),
        vec![b"alice key".to_vec()]
    );
    assert_eq!(
        history_backups(bob.request(get_history()).await),
        vec![b"bob key".to_vec()]
    );
    // A new upload replaces the previous one.
    assert_eq!(bob.request(put(message.id, b"bob key 2")).await, ok());
    assert_eq!(
        history_backups(bob.request(get_history()).await),
        vec![b"bob key 2".to_vec()]
    );

    // Someone who cannot read the channel stores nothing and reads nothing.
    let endpoint = client_endpoint(&server);
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    hide_lobby(&server, carol.user_id).await;
    assert_eq!(carol.request(put(message.id, b"carol key")).await, ok());
    assert_eq!(count(&server, "key_backups").await, 2);
    assert_eq!(
        error_code(&carol.request(get_history()).await),
        pb::ErrorCode::NotFound
    );

    // Limits.
    let too_many = C::PutKeyBackups(pb::PutKeyBackups {
        backups: vec![
            pb::KeyBackup {
                message_id: message.id,
                encrypted_key: vec![1],
            };
            501
        ],
    });
    assert_eq!(
        error_code(&alice.request(too_many).await),
        pb::ErrorCode::TooLarge
    );
    assert_eq!(
        error_code(&alice.request(put(message.id, &[0; 1025])).await),
        pb::ErrorCode::TooLarge
    );

    // An edit replaces the backups of the message.
    let mls_message = alice.encrypt(LOBBY, b"hello, edited");
    let edited = alice
        .request(C::EditMessage(pb::EditMessage {
            message_id: message.id,
            mls_message,
            ciphertext: b"hello, edited".to_vec(),
            mentions: Vec::new(),
        }))
        .await;
    assert!(matches!(edited, S::MessageEvent(_)));
    assert_eq!(
        history_backups(bob.request(get_history()).await),
        vec![Vec::<u8>::new()]
    );
}

#[tokio::test]
async fn group_removed_with_channel() {
    let (_dir, server) = start_server().await;
    let (_alice, _bob) = alice_and_bob(&server).await;
    assert_eq!(count(&server, "mls_groups").await, 1);
    assert!(count(&server, "mls_public_state").await > 0);
    assert_eq!(count(&server, "mls_handshakes").await, 1);
    server
        .db()
        .call(|conn| {
            vocal_server::channels::remove(conn, LOBBY).unwrap();
            Ok(())
        })
        .await
        .unwrap();
    for table in ["mls_groups", "mls_public_state", "mls_handshakes"] {
        assert_eq!(count(&server, table).await, 0, "{table}");
    }
}

/// An Ed25519 signer for a hand-made MLS member.
struct TestSigner(Ed25519KeyPair);

impl Signer for TestSigner {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.0.sign(payload).as_ref().to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

/// A member that drives openmls directly, with a certified, registered device.
struct RawMember {
    provider: OpenMlsRustCrypto,
    signer: TestSigner,
    group: MlsGroup,
}

impl RawMember {
    /// Registers a new device on `client`'s session and joins the Lobby with it.
    async fn join(client: &mut E2e) -> RawMember {
        let provider = OpenMlsRustCrypto::default();
        let signer = TestSigner(Ed25519KeyPair::generate().unwrap());
        let key: [u8; 32] = signer.0.public_key().as_ref().try_into().unwrap();
        let identity: &IdentityKey = &client.identity;
        let certificate = identity.certify(&key, client.user_id);
        let reply = client
            .request(C::RegisterDevice(pb::RegisterDevice {
                certificate: certificate.encode_to_vec(),
                name: "raw".to_owned(),
            }))
            .await;
        assert!(matches!(reply, S::DeviceRegistered(_)));
        let info = client.group_info(LOBBY).await.unwrap();
        let MlsMessageBodyIn::GroupInfo(info) =
            MlsMessageIn::tls_deserialize_exact(&info.group_info)
                .unwrap()
                .extract()
        else {
            panic!()
        };
        let credential = CredentialWithKey {
            credential: BasicCredential::new(certificate.encode_to_vec()).into(),
            signature_key: key.to_vec().into(),
        };
        let config = MlsGroupJoinConfig::builder()
            .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        let (group, bundle) = MlsGroup::external_commit_builder()
            .with_config(config)
            .build_group(&provider, info, credential)
            .unwrap()
            .load_psks(provider.storage())
            .unwrap()
            .build(provider.rand(), provider.crypto(), &signer, |_| true)
            .unwrap()
            .finalize(&provider)
            .unwrap();
        let join = pb::Commit {
            channel_id: LOBBY,
            epoch: group.epoch().as_u64() - 1,
            commit: bundle.commit().tls_serialize_detached().unwrap(),
            group_info: MlsMessageOut::from(bundle.group_info().cloned().unwrap())
                .tls_serialize_detached()
                .unwrap(),
        };
        assert_eq!(client.request(C::Commit(join)).await, ok());
        RawMember {
            provider,
            signer,
            group,
        }
    }
}

/// The same group info without its external public key, signed again by `signer` (as a
/// faulty or malicious member's client could).
fn without_external_pub(group_info: &[u8], signer: &TestSigner) -> Vec<u8> {
    use openmls::prelude::tls_codec::VLBytes;
    let MlsMessageBodyIn::GroupInfo(info) = MlsMessageIn::tls_deserialize_exact(group_info)
        .unwrap()
        .extract()
    else {
        panic!()
    };
    let encoded = info.tls_serialize_detached().unwrap();
    let (header, body) = group_info.split_at(group_info.len() - encoded.len());
    assert_eq!(body, encoded);
    let extensions = info.extensions().tls_serialize_detached().unwrap();
    let tree = info.extensions().ratchet_tree().unwrap().clone();
    let stripped: Extensions<GroupInfo> =
        Extensions::from_vec(vec![Extension::RatchetTree(tree)]).unwrap();
    let stripped = stripped.tls_serialize_detached().unwrap();
    // The payload is everything before the signature (64 bytes behind a 2-byte length).
    let payload = &body[..body.len() - 66];
    let at = payload
        .windows(extensions.len())
        .position(|w| w == extensions)
        .unwrap();
    let payload = [&payload[..at], &stripped, &payload[at + extensions.len()..]].concat();
    let content = [
        VLBytes::new(b"MLS 1.0 GroupInfoTBS".to_vec())
            .tls_serialize_detached()
            .unwrap(),
        VLBytes::new(payload.clone())
            .tls_serialize_detached()
            .unwrap(),
    ]
    .concat();
    let signature = VLBytes::new(signer.sign(&content).unwrap())
        .tls_serialize_detached()
        .unwrap();
    [header, &payload, &signature].concat()
}

#[tokio::test]
async fn group_info_must_allow_external_joins() {
    let (_dir, server) = start_server().await;
    let (_alice, _bob) = alice_and_bob(&server).await;
    let endpoint = client_endpoint(&server);
    let mut mallory = E2e::login(&endpoint, &server, "mallory").await;
    let mut raw = RawMember::join(&mut mallory).await;
    let bundle = raw
        .group
        .commit_builder()
        .force_self_update(true)
        .load_psks(raw.provider.storage())
        .unwrap()
        .build(
            raw.provider.rand(),
            raw.provider.crypto(),
            &raw.signer,
            |_| true,
        )
        .unwrap()
        .stage_commit(&raw.provider)
        .unwrap();
    let group_info = MlsMessageOut::from(bundle.group_info().cloned().unwrap())
        .tls_serialize_detached()
        .unwrap();
    let mut commit = pb::Commit {
        channel_id: LOBBY,
        epoch: raw.group.epoch().as_u64(),
        commit: bundle.commit().tls_serialize_detached().unwrap(),
        group_info: without_external_pub(&group_info, &raw.signer),
    };
    // Correctly signed and matching the commit, but no one could join from it.
    assert_eq!(
        error_code(&mallory.request(C::Commit(commit.clone())).await),
        pb::ErrorCode::BadRequest
    );
    commit.group_info = group_info;
    assert_eq!(mallory.request(C::Commit(commit)).await, ok());
    // A newcomer still joins.
    let mut carol = E2e::login(&endpoint, &server, "carol").await;
    carol.enter(LOBBY).await;
}

#[tokio::test]
async fn member_cannot_remove_another_member() {
    let (_dir, server) = start_server().await;
    let (alice, bob) = alice_and_bob(&server).await;
    let endpoint = client_endpoint(&server);
    let mut mallory = E2e::login(&endpoint, &server, "mallory").await;
    let RawMember {
        provider,
        signer,
        mut group,
    } = RawMember::join(&mut mallory).await;

    // An inline removal of Bob in Mallory's own commit is refused.
    let bob_leaf = group
        .members()
        .find(|m| m.signature_key == bob.device.public_key())
        .unwrap()
        .index;
    let (commit, _, group_info) = group
        .remove_members(&provider, &signer, &[LeafNodeIndex::new(bob_leaf.u32())])
        .unwrap();
    let removal = pb::Commit {
        channel_id: LOBBY,
        epoch: group.epoch().as_u64(),
        commit: commit.tls_serialize_detached().unwrap(),
        group_info: MlsMessageOut::from(group_info.unwrap())
            .tls_serialize_detached()
            .unwrap(),
    };
    assert_eq!(
        error_code(&mallory.request(C::Commit(removal)).await),
        pb::ErrorCode::Forbidden
    );
    drop(alice);
}
