//! Identity keys and devices (T3.5).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use common::e2e::{E2e, new_device};
use common::*;
use prost::Message as _;
use vocal_e2e::IdentityKey;
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};

fn error_code(body: &S) -> pb::ErrorCode {
    match body {
        S::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn register_device_body(certificate: &pb::DeviceCertificate) -> C {
    C::RegisterDevice(pb::RegisterDevice {
        certificate: certificate.encode_to_vec(),
        name: "laptop".to_owned(),
    })
}

#[tokio::test]
async fn register_identity_once() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut alice_phone =
        E2e::another_device(&endpoint, &server, "alice", alice.identity.clone()).await;
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    bob.catch_up().await;

    let public_key = alice.identity.public_key().to_vec();
    let same = alice
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key,
            sealed_secret: Vec::new(),
        }))
        .await;
    assert_eq!(same, S::Ok(pb::Ok {}));
    let other = IdentityKey::generate().unwrap();
    let refused = alice
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key: other.public_key().to_vec(),
            sealed_secret: Vec::new(),
        }))
        .await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Conflict);
    let short = alice
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key: vec![1; 31],
            sealed_secret: Vec::new(),
        }))
        .await;
    assert_eq!(error_code(&short), pb::ErrorCode::BadRequest);

    // ResetIdentity replaces it: the account's other devices are revoked and every account
    // is told, live and in the event log.
    let reset = alice
        .request(C::ResetIdentity(pb::ResetIdentity {
            public_key: other.public_key().to_vec(),
            sealed_secret: Vec::new(),
        }))
        .await;
    assert_eq!(reset, S::Ok(pb::Ok {}));
    let live = loop {
        let msg = tokio::time::timeout(STEP, bob.next_event()).await.unwrap();
        if let Some(S::MessageEvent(event)) = msg.body {
            break event;
        }
    };
    let Some(pb::message_event::Event::IdentityChange(change)) = &live.event else {
        panic!("expected an identity change, got {live:?}");
    };
    assert_eq!(change.user_id, alice.user_id);
    assert_eq!(change.public_key, other.public_key());
    let S::SyncBatch(batch) = bob.request(C::Sync(pb::Sync { after_seq: 0 })).await else {
        panic!()
    };
    assert_eq!(batch.events, vec![live.clone()]);
    let user_ids = vec![alice.user_id, bob.user_id, 999];
    let S::Identities(keys) = bob
        .request(C::GetIdentities(pb::GetIdentities { user_ids }))
        .await
    else {
        panic!()
    };
    assert_eq!(keys.identities.len(), 2);
    assert_eq!(keys.identities[0].public_key, other.public_key());

    let S::DeviceList(list) = alice.request(C::ListDevices(pb::ListDevices {})).await else {
        panic!()
    };
    let phone = list
        .devices
        .iter()
        .find(|d| d.device_id == alice_phone.device_id)
        .unwrap();
    assert!(phone.revoked_at_ms > 0);
    let own = list
        .devices
        .iter()
        .find(|d| d.device_id == alice.device_id)
        .unwrap();
    assert!(own.current && own.revoked_at_ms == 0);
    // The revoked device's session lost its device: no MLS request any more.
    let denied = alice_phone
        .request(C::GetGroupInfo(pb::GetGroupInfo { channel_id: 1 }))
        .await;
    assert_eq!(error_code(&denied), pb::ErrorCode::Forbidden);
}

#[tokio::test]
async fn register_device_checks_certificate() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut carol = Client::login(&endpoint, &server, "carol").await;
    let identity = IdentityKey::generate().unwrap();
    let device = new_device();
    let certificate = identity.certify(&device.public_key(), carol.user_id);
    // No identity key yet.
    let refused = carol.request(register_device_body(&certificate)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    carol
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key: identity.public_key().to_vec(),
            sealed_secret: Vec::new(),
        }))
        .await;

    // Signed by another key, or for another account.
    let stranger = IdentityKey::generate().unwrap();
    let forged = stranger.certify(&device.public_key(), carol.user_id);
    let refused = carol.request(register_device_body(&forged)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let elsewhere = identity.certify(&device.public_key(), carol.user_id + 1);
    let refused = carol.request(register_device_body(&elsewhere)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let mut tampered = certificate.clone();
    tampered.device_key[0] ^= 1;
    let refused = carol.request(register_device_body(&tampered)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);

    let S::DeviceRegistered(first) = carol.request(register_device_body(&certificate)).await else {
        panic!()
    };
    // A known certificate gives back its id, from any session.
    let mut again = Client::login_existing(&endpoint, &server, "carol").await;
    let S::DeviceRegistered(second) = again.request(register_device_body(&certificate)).await
    else {
        panic!()
    };
    assert_eq!(first.device_id, second.device_id);

    // Another account cannot revoke it; once revoked, it cannot come back.
    let mut dave = Client::login(&endpoint, &server, "dave").await;
    let foreign = dave
        .request(C::RevokeDevice(pb::RevokeDevice {
            device_id: first.device_id,
        }))
        .await;
    assert_eq!(error_code(&foreign), pb::ErrorCode::NotFound);
    let revoked = carol
        .request(C::RevokeDevice(pb::RevokeDevice {
            device_id: first.device_id,
        }))
        .await;
    assert_eq!(revoked, S::Ok(pb::Ok {}));
    let refused = again.request(register_device_body(&certificate)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let denied = carol
        .request(C::GetGroupInfo(pb::GetGroupInfo { channel_id: 1 }))
        .await;
    assert_eq!(error_code(&denied), pb::ErrorCode::Forbidden);
}

#[tokio::test]
async fn device_list_is_per_account() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = E2e::login(&endpoint, &server, "alice").await;
    let mut alice_phone =
        E2e::another_device(&endpoint, &server, "alice", Arc::clone(&alice.identity)).await;
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    let S::DeviceList(list) = alice_phone
        .request(C::ListDevices(pb::ListDevices {}))
        .await
    else {
        panic!()
    };
    let ids: Vec<(u64, bool)> = list
        .devices
        .iter()
        .map(|d| (d.device_id, d.current))
        .collect();
    assert_eq!(
        ids,
        vec![(alice.device_id, false), (alice_phone.device_id, true)]
    );
    let S::DeviceList(list) = bob.request(C::ListDevices(pb::ListDevices {})).await else {
        panic!()
    };
    assert_eq!(list.devices.len(), 1);
}

async fn sealed(client: &mut Client) -> Vec<u8> {
    match client
        .request(C::GetSealedSecret(pb::GetSealedSecret {}))
        .await
    {
        S::SealedSecret(reply) => reply.sealed_secret,
        other => panic!("expected SealedSecret, got {other:?}"),
    }
}

#[tokio::test]
async fn sealed_secret_belongs_to_its_account_and_identity() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    assert!(sealed(&mut alice).await.is_empty());
    let first = IdentityKey::generate().unwrap().public_key().to_vec();
    let put = |public_key: &[u8], sealed_secret: Vec<u8>| {
        C::PutSealedSecret(pb::PutSealedSecret {
            public_key: public_key.to_vec(),
            sealed_secret,
        })
    };
    // No identity key yet.
    let refused = alice.request(put(&first, vec![1; 77])).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Conflict);
    let too_large = alice
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key: first.clone(),
            sealed_secret: vec![1; 257],
        }))
        .await;
    assert_eq!(error_code(&too_large), pb::ErrorCode::TooLarge);

    let registered = alice
        .request(C::RegisterIdentity(pb::RegisterIdentity {
            public_key: first.clone(),
            sealed_secret: vec![1; 77],
        }))
        .await;
    assert_eq!(registered, S::Ok(pb::Ok {}));
    assert_eq!(sealed(&mut alice).await, vec![1; 77]);
    // Never another account's.
    assert!(sealed(&mut bob).await.is_empty());

    // A change of password replaces it; an empty or oversized one does not.
    assert_eq!(
        alice.request(put(&first, vec![2; 77])).await,
        S::Ok(pb::Ok {})
    );
    let empty = alice.request(put(&first, Vec::new())).await;
    assert_eq!(error_code(&empty), pb::ErrorCode::BadRequest);
    let large = alice.request(put(&first, vec![3; 257])).await;
    assert_eq!(error_code(&large), pb::ErrorCode::TooLarge);
    assert_eq!(sealed(&mut alice).await, vec![2; 77]);

    // A reset replaces it with the key; a device still on the old identity cannot undo it.
    let second = IdentityKey::generate().unwrap().public_key().to_vec();
    let reset = alice
        .request(C::ResetIdentity(pb::ResetIdentity {
            public_key: second.clone(),
            sealed_secret: vec![4; 77],
        }))
        .await;
    assert_eq!(reset, S::Ok(pb::Ok {}));
    let stale = alice.request(put(&first, vec![2; 77])).await;
    assert_eq!(error_code(&stale), pb::ErrorCode::Conflict);
    assert_eq!(sealed(&mut alice).await, vec![4; 77]);
    // An older application resets without one: the old secret must not stay.
    let third = IdentityKey::generate().unwrap().public_key().to_vec();
    alice
        .request(C::ResetIdentity(pb::ResetIdentity {
            public_key: third,
            sealed_secret: Vec::new(),
        }))
        .await;
    assert!(sealed(&mut alice).await.is_empty());
}
