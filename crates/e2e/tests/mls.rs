//! MLS groups over the encrypted local store (T3.4), with a small delivery service written
//! here: it orders commits per epoch and keeps the latest group info, like the server will.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use ed25519_dalek::{Signer as _, SigningKey};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::{
    BasicCredential, CredentialWithKey, ExternalProposal, ExternalSender, GroupEpoch, GroupId,
    LeafNodeIndex, MIXED_PLAINTEXT_WIRE_FORMAT_POLICY, MlsGroup, MlsGroupJoinConfig,
    MlsMessageBodyIn, MlsMessageIn, ProposalStore, ProtocolMessage, PublicGroup,
    SenderExtensionIndex,
};
use openmls_rust_crypto::{OpenMlsRustCrypto, RustCrypto};
use openmls_traits::OpenMlsProvider as _;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use prost::Message as _;
use vocal_e2e::{Commit, ContentKey, Device, E2eError, IdentityKey, LocalStore, MembershipChange};

const CHANNEL: u64 = 7;

/// The server's external sender key, as the delivery service of T3.5 will hold it.
struct ServerSender(SigningKey);

impl Signer for ServerSender {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.0.sign(payload).to_bytes().to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

impl ServerSender {
    fn generate() -> Self {
        Self(SigningKey::from_bytes(&rand_seed()))
    }

    fn external_sender(&self) -> Vec<u8> {
        ExternalSender::new(
            self.0.verifying_key().to_bytes().to_vec().into(),
            BasicCredential::new(b"vocal-server".to_vec()).into(),
        )
        .tls_serialize_detached()
        .unwrap()
    }

    fn propose_remove(&self, group_id: &[u8], epoch: u64, leaf_index: u32) -> Vec<u8> {
        ExternalProposal::new_remove::<OpenMlsRustCrypto>(
            LeafNodeIndex::new(leaf_index),
            GroupId::from_slice(group_id),
            GroupEpoch::from(epoch),
            self,
            SenderExtensionIndex::new(0),
        )
        .unwrap()
        .tls_serialize_detached()
        .unwrap()
    }
}

/// 32 random bytes (a fresh content key is exactly that).
fn rand_seed() -> [u8; 32] {
    *ContentKey::generate().unwrap().as_bytes()
}

/// The delivery service of one channel.
struct Ds {
    server: ServerSender,
    group_info: Option<Vec<u8>>,
    epoch: u64,
    /// Handshakes in order: what the event log holds.
    log: Vec<Vec<u8>>,
}

impl Ds {
    fn new() -> Self {
        Self {
            server: ServerSender::generate(),
            group_info: None,
            epoch: 0,
            log: Vec::new(),
        }
    }

    /// Compare-and-set on the epoch, as the server does.
    fn commit(&mut self, commit: &Commit) -> Result<(), ()> {
        if commit.epoch != self.epoch {
            return Err(());
        }
        self.log.push(commit.commit.clone());
        self.group_info = Some(commit.group_info.clone());
        self.epoch += 1;
        Ok(())
    }

    fn propose_remove(&mut self, group_id: &[u8], leaf_index: u32) {
        let proposal = self.server.propose_remove(group_id, self.epoch, leaf_index);
        self.log.push(proposal);
    }
}

/// An account with one device, and how far it has read the log.
struct Member {
    user_id: u64,
    identity: IdentityKey,
    device: Device,
    read: usize,
}

fn store() -> LocalStore {
    LocalStore::open_in_memory(&[9; 32]).unwrap()
}

impl Member {
    fn new(user_id: u64) -> Self {
        Self::with_store(user_id, IdentityKey::generate().unwrap(), store())
    }

    fn with_store(user_id: u64, identity: IdentityKey, store: LocalStore) -> Self {
        let mut device = Device::open(store).unwrap();
        let certificate = identity.certify(&device.public_key(), user_id);
        device.set_certificate(certificate).unwrap();
        Self {
            user_id,
            identity,
            device,
            read: 0,
        }
    }

    fn device_key(&self) -> [u8; 32] {
        self.device.public_key()
    }

    /// Applies the log from where it stopped; returns the membership changes.
    fn catch_up(&mut self, ds: &Ds, book: &Book) -> Vec<MembershipChange> {
        let mut changes = Vec::new();
        while self.read < ds.log.len() {
            changes.extend(
                self.device
                    .apply_handshake(CHANNEL, &ds.log[self.read], book)
                    .unwrap(),
            );
            self.read += 1;
        }
        changes
    }

    fn create(&mut self, ds: &mut Ds) {
        let creation = self
            .device
            .create_group(CHANNEL, &ds.server.external_sender())
            .unwrap();
        ds.group_info = Some(creation.group_info);
    }

    fn join(&mut self, ds: &mut Ds, book: &Book) {
        let commit = self
            .device
            .join_external(CHANNEL, ds.group_info.as_ref().unwrap(), book)
            .unwrap();
        ds.commit(&commit).unwrap();
        self.read = ds.log.len();
    }

    fn send(&mut self, text: &[u8]) -> (Vec<u8>, ContentKey, [u8; 32]) {
        let key = ContentKey::generate().unwrap();
        let hash = *blake3::hash(text).as_bytes();
        let message = self.device.encrypt(CHANNEL, &key, &hash).unwrap();
        (message, key, hash)
    }
}

type Book = BTreeMap<u64, [u8; 32]>;

fn book(members: &[&Member]) -> Book {
    members
        .iter()
        .map(|m| (m.user_id, m.identity.public_key()))
        .collect()
}

/// Alice creates the group, Bob joins it.
fn alice_and_bob() -> (Ds, Member, Member, Book) {
    let mut ds = Ds::new();
    let mut alice = Member::new(1);
    let mut bob = Member::new(2);
    let book = book(&[&alice, &bob]);
    alice.create(&mut ds);
    bob.join(&mut ds, &book);
    alice.catch_up(&ds, &book);
    (ds, alice, bob, book)
}

fn assert_receives(receiver: &mut Member, sender: &Member, sent: &(Vec<u8>, ContentKey, [u8; 32])) {
    let received = receiver.device.decrypt(CHANNEL, &sent.0).unwrap();
    assert_eq!(received.content_key.as_bytes(), sent.1.as_bytes());
    assert_eq!(received.body_hash, sent.2);
    assert_eq!(received.sender.user_id, sender.user_id);
    assert_eq!(received.sender.device_key, sender.device_key());
}

#[test]
fn three_devices_exchange_messages() {
    let mut ds = Ds::new();
    let mut alice = Member::new(1);
    let mut bob = Member::new(2);
    let mut carol = Member::new(3);
    let book = book(&[&alice, &bob, &carol]);
    alice.create(&mut ds);
    bob.join(&mut ds, &book);
    carol.join(&mut ds, &book);
    let seen_by_alice = alice.catch_up(&ds, &book);
    assert_eq!(seen_by_alice.len(), 2);
    assert!(matches!(seen_by_alice[1], MembershipChange::Joined(s) if s.user_id == 3));
    let seen_by_bob = bob.catch_up(&ds, &book);
    assert!(matches!(seen_by_bob[..], [MembershipChange::Joined(s)] if s.user_id == 3));
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 3);

    let hello = alice.send(b"hello");
    assert_receives(&mut bob, &alice, &hello);
    assert_receives(&mut carol, &alice, &hello);
    let answer = carol.send(b"hi alice");
    assert_receives(&mut alice, &carol, &answer);
    assert_receives(&mut bob, &carol, &answer);
    let third = bob.send(b"me too");
    assert_receives(&mut alice, &bob, &third);
}

#[test]
fn handshakes_are_public_messages() {
    let (mut ds, mut alice, mut bob, book) = alice_and_bob();
    // The server follows the group with a PublicGroup built from the group info it keeps.
    let info = MlsMessageIn::tls_deserialize_exact(ds.group_info.as_ref().unwrap()).unwrap();
    let MlsMessageBodyIn::GroupInfo(info) = info.extract() else {
        panic!("not a group info")
    };
    let tree = info
        .extensions()
        .ratchet_tree()
        .unwrap()
        .ratchet_tree()
        .clone();
    let crypto = RustCrypto::default();
    let public_store = store();
    let (mut public, _) =
        PublicGroup::from_external(&crypto, &public_store, tree, info, ProposalStore::new())
            .unwrap();

    let commit = bob.device.commit_update(CHANNEL).unwrap();
    ds.commit(&commit).unwrap();
    let message = MlsMessageIn::tls_deserialize_exact(&commit.commit)
        .unwrap()
        .try_into_protocol_message()
        .unwrap();
    assert!(matches!(message, ProtocolMessage::PublicMessage(_)));
    let processed = public.process_message(&crypto, message).unwrap();
    let openmls::prelude::ProcessedMessageContent::StagedCommitMessage(staged) =
        processed.into_content()
    else {
        panic!("expected a commit")
    };
    public.merge_commit(&public_store, *staged).unwrap();
    assert_eq!(public.group_context().epoch().as_u64(), 2);
    bob.catch_up(&ds, &book);
    alice.catch_up(&ds, &book);

    let (sent, _, _) = alice.send(b"secret");
    let message = MlsMessageIn::tls_deserialize_exact(&sent)
        .unwrap()
        .try_into_protocol_message()
        .unwrap();
    assert!(matches!(message, ProtocolMessage::PrivateMessage(_)));
}

#[test]
fn external_join_checks_the_pinned_identity() {
    let (mut ds, mut alice, _bob, book) = alice_and_bob();
    // Mallory claims to be Bob's second device, with a certificate from another identity key.
    let mut mallory = Member::new(2);
    let commit = mallory
        .device
        .join_external(CHANNEL, ds.group_info.as_ref().unwrap(), &book)
        .unwrap();
    ds.commit(&commit).unwrap();
    let error = alice
        .device
        .apply_handshake(CHANNEL, ds.log.last().unwrap(), &book)
        .unwrap_err();
    assert!(matches!(error, E2eError::UncertifiedMember));
    // Nothing changed: Alice is still at the previous epoch, with two members.
    assert_eq!(alice.device.epoch(CHANNEL).unwrap(), 1);
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 2);

    // A joiner checks the members already there against its own pinned keys: with another
    // key pinned for Alice, Carol refuses to enter the group.
    let mut carol = Member::new(3);
    let mut wrong_book = book.clone();
    wrong_book.insert(1, IdentityKey::generate().unwrap().public_key());
    let refused = carol
        .device
        .join_external(CHANNEL, ds.group_info.as_ref().unwrap(), &wrong_book)
        .unwrap_err();
    assert!(matches!(refused, E2eError::UncertifiedMember));
    assert!(!carol.device.has_group(CHANNEL));
}

#[test]
fn uncertified_member_is_refused() {
    let (mut ds, mut alice, _bob, book) = alice_and_bob();
    let mut stranger = Member::new(99);
    let commit = stranger
        .device
        .join_external(CHANNEL, ds.group_info.as_ref().unwrap(), &book)
        .unwrap();
    ds.commit(&commit).unwrap();
    let error = alice
        .device
        .apply_handshake(CHANNEL, ds.log.last().unwrap(), &book)
        .unwrap_err();
    assert!(matches!(error, E2eError::UncertifiedMember));
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 2);
}

#[test]
fn removed_device_cannot_decrypt_after_commit() {
    let mut ds = Ds::new();
    let mut alice = Member::new(1);
    let mut bob = Member::new(2);
    let mut carol = Member::new(3);
    let book = book(&[&alice, &bob, &carol]);
    alice.create(&mut ds);
    bob.join(&mut ds, &book);
    carol.join(&mut ds, &book);
    alice.catch_up(&ds, &book);
    bob.catch_up(&ds, &book);

    let carol_leaf = alice
        .device
        .members(CHANNEL)
        .unwrap()
        .into_iter()
        .find(|m| m.device.user_id == 3)
        .unwrap()
        .leaf_index;
    let group_id = alice.device.group_id(CHANNEL).unwrap();
    ds.propose_remove(&group_id, carol_leaf);
    alice.catch_up(&ds, &book);
    // A pending proposal blocks sending until someone commits it.
    let key = ContentKey::generate().unwrap();
    assert!(alice.device.encrypt(CHANNEL, &key, &[0; 32]).is_err());
    let commit = alice.device.commit_pending(CHANNEL).unwrap().unwrap();
    ds.commit(&commit).unwrap();
    let changes = alice.catch_up(&ds, &book);
    assert!(
        matches!(changes[..], [MembershipChange::Removed(s)] if s.user_id == 3),
        "own commit: {changes:?}"
    );
    let seen_by_bob = bob.catch_up(&ds, &book);
    assert!(matches!(seen_by_bob[..], [MembershipChange::Removed(s)] if s.user_id == 3));
    carol.catch_up(&ds, &book);

    let after = alice.send(b"carol is gone");
    assert_receives(&mut bob, &alice, &after);
    assert!(carol.device.decrypt(CHANNEL, &after.0).is_err());
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 2);
}

#[test]
fn identity_change_blocks_sending() {
    let (_ds, mut alice, mut bob, _book) = alice_and_bob();
    alice.device.identity_changed(bob.user_id).unwrap();
    let key = ContentKey::generate().unwrap();
    let refused = alice.device.encrypt(CHANNEL, &key, &[0; 32]).unwrap_err();
    assert!(matches!(refused, E2eError::IdentityChangePending));
    alice.device.accept_identity_change(bob.user_id).unwrap();
    let sent = alice.send(b"accepted");
    assert_receives(&mut bob, &alice, &sent);
}

#[test]
fn state_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let key = [3u8; 32];
    let mut ds = Ds::new();
    let alice_identity = IdentityKey::generate().unwrap();
    let mut alice = Member::with_store(1, alice_identity, LocalStore::open(&path, &key).unwrap());
    let mut bob = Member::new(2);
    let mut carol = Member::new(3);
    let book = book(&[&alice, &bob, &carol]);
    alice.create(&mut ds);
    bob.join(&mut ds, &book);
    carol.join(&mut ds, &book);
    alice.catch_up(&ds, &book);
    bob.catch_up(&ds, &book);
    let group_id = bob.device.group_id(CHANNEL).unwrap();
    ds.propose_remove(&group_id, 2);
    bob.catch_up(&ds, &book);
    ds.commit(&bob.device.commit_pending(CHANNEL).unwrap().unwrap())
        .unwrap();
    bob.catch_up(&ds, &book);

    // Close and reopen Alice's store between two handshakes.
    let Member {
        user_id,
        identity,
        device,
        read,
    } = alice;
    let public_key = device.public_key();
    drop(device);
    let device = Device::open(LocalStore::open(&path, &key).unwrap()).unwrap();
    assert_eq!(device.public_key(), public_key);
    let mut alice = Member {
        user_id,
        identity,
        device,
        read,
    };
    alice.catch_up(&ds, &book);
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 2);
    let sent = bob.send(b"after reopen");
    assert_receives(&mut alice, &bob, &sent);
    let back = alice.send(b"still here");
    assert_receives(&mut bob, &alice, &back);
}

#[test]
fn store_file_reveals_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let key = [5u8; 32];
    let secret = b"a draft nobody should read";
    {
        let store = LocalStore::open(&path, &key).unwrap();
        store.put("draft/7", secret).unwrap();
        let device = Device::open(store).unwrap();
        let _ = device.public_key();
    }
    // Checkpoint the WAL into the main file, then read every byte the store left on disk.
    {
        let store = LocalStore::open(&path, &key).unwrap();
        assert_eq!(store.get("draft/7").unwrap().unwrap().as_slice(), secret);
    }
    let mut bytes = Vec::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        bytes.extend(std::fs::read(entry.unwrap().path()).unwrap());
    }
    let contains = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(!contains(secret));
    assert!(!contains(b"draft/7"));
    assert!(!contains(&key));
    assert!(!contains(b"device/signing-seed"));

    let wrong = LocalStore::open(&path, &[6u8; 32]).unwrap_err();
    assert!(matches!(wrong, E2eError::Decrypt));
}

#[test]
fn losing_a_commit_race_recovers() {
    let (mut ds, mut alice, mut bob, book) = alice_and_bob();
    let alice_commit = alice.device.commit_update(CHANNEL).unwrap();
    let bob_commit = bob.device.commit_update(CHANNEL).unwrap();
    ds.commit(&alice_commit).unwrap();
    assert!(
        ds.commit(&bob_commit).is_err(),
        "same epoch: the second loses"
    );
    // Bob applies the winner's commit, which drops his own, then commits again.
    alice.catch_up(&ds, &book);
    bob.catch_up(&ds, &book);
    let retry = bob.device.commit_update(CHANNEL).unwrap();
    ds.commit(&retry).unwrap();
    alice.catch_up(&ds, &book);
    bob.catch_up(&ds, &book);
    assert_eq!(alice.device.epoch(CHANNEL).unwrap(), 3);
    assert_eq!(bob.device.epoch(CHANNEL).unwrap(), 3);
    let sent = bob.send(b"after the race");
    assert_receives(&mut alice, &bob, &sent);
}

/// A certified member that drives `openmls` directly, to send what `Device` never sends.
struct RawMember {
    provider: OpenMlsRustCrypto,
    signer: ServerSender,
    group: MlsGroup,
}

impl RawMember {
    /// Joins with an external commit, certified by `identity` for `user_id`.
    fn join(ds: &mut Ds, identity: &IdentityKey, user_id: u64) -> Self {
        let provider = OpenMlsRustCrypto::default();
        let signer = ServerSender::generate();
        let key = signer.0.verifying_key().to_bytes();
        let certificate = identity.certify(&key, user_id);
        let credential = CredentialWithKey {
            credential: BasicCredential::new(certificate.encode_to_vec()).into(),
            signature_key: key.to_vec().into(),
        };
        let info = MlsMessageIn::tls_deserialize_exact(ds.group_info.as_ref().unwrap()).unwrap();
        let MlsMessageBodyIn::GroupInfo(info) = info.extract() else {
            panic!("not a group info")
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
        let group_info = bundle.group_info().cloned().unwrap();
        ds.commit(&Commit {
            epoch: group.epoch().as_u64() - 1,
            commit: bundle.commit().tls_serialize_detached().unwrap(),
            group_info: openmls::prelude::MlsMessageOut::from(group_info)
                .tls_serialize_detached()
                .unwrap(),
        })
        .unwrap();
        Self {
            provider,
            signer,
            group,
        }
    }
}

/// Alice, Bob and Carol in the group, Mallory (a certified member of account 4) joined last.
fn with_mallory() -> (Ds, Member, Member, RawMember, Book) {
    let mut ds = Ds::new();
    let mut alice = Member::new(1);
    let mut bob = Member::new(2);
    let mallory_identity = IdentityKey::generate().unwrap();
    let mut book = book(&[&alice, &bob]);
    book.insert(4, mallory_identity.public_key());
    alice.create(&mut ds);
    bob.join(&mut ds, &book);
    let mallory = RawMember::join(&mut ds, &mallory_identity, 4);
    alice.catch_up(&ds, &book);
    bob.catch_up(&ds, &book);
    (ds, alice, bob, mallory, book)
}

#[test]
fn removal_proposed_by_a_member_is_refused() {
    let (ds, mut alice, bob, mut mallory, book) = with_mallory();
    let bob_leaf = alice
        .device
        .members(CHANNEL)
        .unwrap()
        .into_iter()
        .find(|m| m.device.device_key == bob.device_key())
        .unwrap()
        .leaf_index;
    let (proposal, _) = mallory
        .group
        .propose_remove_member(
            &mallory.provider,
            &mallory.signer,
            LeafNodeIndex::new(bob_leaf),
        )
        .unwrap();
    let refused = alice
        .device
        .apply_handshake(CHANNEL, &proposal.tls_serialize_detached().unwrap(), &book)
        .unwrap_err();
    assert!(matches!(refused, E2eError::Mls(_)), "{refused:?}");
    // Nothing waits for a commit: Alice can still send.
    alice.send(b"still fine");
    drop(ds);
}

#[test]
fn removal_inside_a_member_commit_is_refused() {
    let (mut ds, mut alice, bob, mut mallory, book) = with_mallory();
    let bob_leaf = alice
        .device
        .members(CHANNEL)
        .unwrap()
        .into_iter()
        .find(|m| m.device.device_key == bob.device_key())
        .unwrap()
        .leaf_index;
    let bundle = mallory
        .group
        .commit_builder()
        .propose_removals([LeafNodeIndex::new(bob_leaf)])
        .load_psks(mallory.provider.storage())
        .unwrap()
        .build(
            mallory.provider.rand(),
            mallory.provider.crypto(),
            &mallory.signer,
            |_| true,
        )
        .unwrap()
        .stage_commit(&mallory.provider)
        .unwrap();
    let commit = Commit {
        epoch: mallory.group.epoch().as_u64(),
        commit: bundle.commit().tls_serialize_detached().unwrap(),
        group_info: Vec::new(),
    };
    ds.commit(&commit).unwrap();
    let refused = alice
        .device
        .apply_handshake(CHANNEL, ds.log.last().unwrap(), &book)
        .unwrap_err();
    assert!(matches!(refused, E2eError::Mls(_)), "{refused:?}");
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 3);
}

#[test]
fn external_commit_may_remove_the_joiners_former_leaf() {
    let (mut ds, mut alice, mut bob, book) = alice_and_bob();
    // Bob's device lost its state and joins again with the same signature key.
    bob.device.forget_group(CHANNEL).unwrap();
    bob.join(&mut ds, &book);
    let changes = alice.catch_up(&ds, &book);
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(matches!(changes[0], MembershipChange::Removed(s) if s.user_id == 2));
    assert!(matches!(changes[1], MembershipChange::Joined(s) if s.user_id == 2));
    assert_eq!(alice.device.members(CHANNEL).unwrap().len(), 2);
    let sent = bob.send(b"back");
    assert_receives(&mut alice, &bob, &sent);
}

#[test]
fn new_signing_key_replaces_the_device_identity() {
    let (_ds, mut alice, _bob, _book) = alice_and_bob();
    let old_key = alice.device_key();
    assert!(alice.device.certificate().is_some());
    alice.device.new_signing_key().unwrap();
    assert_ne!(alice.device.public_key(), old_key);
    assert!(alice.device.certificate().is_none());
    assert!(!alice.device.has_group(CHANNEL));
    let certificate = alice
        .identity
        .certify(&alice.device.public_key(), alice.user_id);
    alice.device.set_certificate(certificate.clone()).unwrap();
    assert_eq!(alice.device.certificate(), Some(&certificate));
}

#[test]
fn new_signing_key_is_kept_in_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let mut device = Device::open(LocalStore::open(&path, &[1; 32]).unwrap()).unwrap();
    device.new_signing_key().unwrap();
    let key = device.public_key();
    drop(device);
    let device = Device::open(LocalStore::open(&path, &[1; 32]).unwrap()).unwrap();
    assert_eq!(device.public_key(), key);
}

#[test]
fn group_channels_lists_the_groups_held() {
    let (_ds, mut alice, _bob, _book) = alice_and_bob();
    assert_eq!(alice.device.group_channels(), vec![CHANNEL]);
    alice.device.forget_group(CHANNEL).unwrap();
    assert!(alice.device.group_channels().is_empty());
}

#[test]
fn confirmed_commit_reports_its_removals() {
    let (mut ds, mut alice, mut bob, book) = alice_and_bob();
    let bob_leaf = alice
        .device
        .members(CHANNEL)
        .unwrap()
        .into_iter()
        .find(|m| m.device.user_id == bob.user_id)
        .unwrap()
        .leaf_index;
    let group_id = alice.device.group_id(CHANNEL).unwrap();
    ds.propose_remove(&group_id, bob_leaf);
    alice.catch_up(&ds, &book);
    let commit = alice.device.commit_pending(CHANNEL).unwrap().unwrap();
    ds.commit(&commit).unwrap();
    let changes = alice.device.confirm_commit(CHANNEL).unwrap();
    assert!(
        matches!(changes[..], [MembershipChange::Removed(s)] if s.user_id == 2),
        "{changes:?}"
    );
    // The commit, read back from the log, is not reported twice.
    assert!(alice.catch_up(&ds, &book).is_empty());
    bob.catch_up(&ds, &book);
}
