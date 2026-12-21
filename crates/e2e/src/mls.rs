//! A device's MLS groups, one per text channel (`docs/spec/06-security.md`).
//!
//! Ciphersuite `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`. Handshakes are public messages
//! and application messages are encrypted (decision D3); a device enters a group by itself
//! with an external commit (decision D2). Every member's credential is a
//! [`pb::DeviceCertificate`], checked against the identity key the client has pinned for the
//! account ([`IdentityBook`]), never against a key that comes with the join.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use ed25519_dalek::{Signer as _, SigningKey};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use prost::Message as _;
use vocal_protocol::pb;
use zeroize::Zeroizing;

use crate::cert::verify_certificate;
use crate::content::ContentKey;
use crate::store::LocalStore;
use crate::{E2eError, random};

/// The only ciphersuite vocal uses.
pub const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;

/// Names of the device's own values in the local store.
const SIGNING_SEED: &str = "device/signing-seed";
const CERTIFICATE: &str = "device/certificate";
const CHANNELS: &str = "device/channels";
const IDENTITY_CHANGES: &str = "device/identity-changes";

/// The identity keys the client has pinned, per account (from `GetIdentities`, then each
/// accepted `IdentityChange`).
pub trait IdentityBook {
    fn identity_key(&self, user_id: u64) -> Option<[u8; 32]>;
}

impl IdentityBook for BTreeMap<u64, [u8; 32]> {
    fn identity_key(&self, user_id: u64) -> Option<[u8; 32]> {
        self.get(&user_id).copied()
    }
}

/// A member device, as its certificate names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sender {
    pub user_id: u64,
    pub device_key: [u8; 32],
}

/// A device in a group and its place in the ratchet tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupMember {
    pub leaf_index: u32,
    pub device: Sender,
}

/// What a handshake changed, to show in the channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipChange {
    Joined(Sender),
    Removed(Sender),
}

/// A new group: its id and the group info to upload with `CreateGroup`.
#[derive(Debug, Clone)]
pub struct GroupCreation {
    pub group_id: Vec<u8>,
    pub group_info: Vec<u8>,
}

/// A commit to send with `Commit`: `epoch` is the epoch it applies to, `group_info` the group
/// info of the epoch it creates.
#[derive(Debug, Clone)]
pub struct Commit {
    pub epoch: u64,
    pub commit: Vec<u8>,
    pub group_info: Vec<u8>,
}

/// Decrypted content of an application message.
#[derive(Debug)]
pub struct Received {
    pub content_key: ContentKey,
    pub body_hash: [u8; 32],
    pub sender: Sender,
}

/// An Ed25519 key that signs for `openmls`.
struct Ed25519Signer(SigningKey);

impl Signer for Ed25519Signer {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.0.sign(payload).to_bytes().to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

impl Ed25519Signer {
    fn public_key(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }
}

/// `openmls` providers: RustCrypto, and the local store for the state.
struct Provider {
    crypto: RustCrypto,
    store: LocalStore,
}

impl OpenMlsProvider for Provider {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = LocalStore;

    fn storage(&self) -> &LocalStore {
        &self.store
    }

    fn crypto(&self) -> &RustCrypto {
        &self.crypto
    }

    fn rand(&self) -> &RustCrypto {
        &self.crypto
    }
}

fn mls_error(error: impl fmt::Display) -> E2eError {
    E2eError::Mls(error.to_string())
}

fn encode(message: &MlsMessageOut) -> Result<Vec<u8>, E2eError> {
    message.tls_serialize_detached().map_err(mls_error)
}

/// The device: its signature key, certificate and groups, over a [`LocalStore`].
pub struct Device {
    provider: Provider,
    signer: Ed25519Signer,
    certificate: Option<pb::DeviceCertificate>,
    /// Channel id → MLS group id.
    channels: BTreeMap<u64, Vec<u8>>,
    /// Groups loaded from the store.
    groups: HashMap<u64, MlsGroup>,
    /// Accounts whose identity changed and the user has not accepted yet.
    identity_changes: BTreeSet<u64>,
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("channels", &self.channels.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Device {
    /// Opens the device kept in `store`, creating its signature key the first time.
    pub fn open(store: LocalStore) -> Result<Self, E2eError> {
        let seed = match store.get(SIGNING_SEED)? {
            Some(seed) => {
                let seed: [u8; 32] = seed.as_slice().try_into().map_err(|_| E2eError::BadKey)?;
                Zeroizing::new(seed)
            }
            None => {
                let mut seed = Zeroizing::new([0u8; 32]);
                random::fill(seed.as_mut())?;
                store.put(SIGNING_SEED, seed.as_slice())?;
                seed
            }
        };
        let certificate = match store.get(CERTIFICATE)? {
            Some(bytes) => Some(
                pb::DeviceCertificate::decode(bytes.as_slice()).map_err(|_| E2eError::Malformed)?,
            ),
            None => None,
        };
        let channels = match store.get(CHANNELS)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| E2eError::Malformed)?,
            None => BTreeMap::new(),
        };
        let identity_changes = match store.get(IDENTITY_CHANGES)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| E2eError::Malformed)?,
            None => BTreeSet::new(),
        };
        Ok(Self {
            provider: Provider {
                crypto: RustCrypto::default(),
                store,
            },
            signer: Ed25519Signer(SigningKey::from_bytes(&seed)),
            certificate,
            channels,
            groups: HashMap::new(),
            identity_changes,
        })
    }

    /// The local store, for the application's own values.
    pub fn store(&self) -> &LocalStore {
        &self.provider.store
    }

    /// The device's MLS signature public key, to certify.
    pub fn public_key(&self) -> [u8; 32] {
        self.signer.public_key()
    }

    /// Sets the certificate the account's identity key made for this device.
    /// The certificate given with [`Device::set_certificate`], if any.
    pub fn certificate(&self) -> Option<&pb::DeviceCertificate> {
        self.certificate.as_ref()
    }

    /// Replaces the signature key with a new random one, after the server revoked this device
    /// (its account's identity was reset elsewhere): the certificate and every group go, since
    /// they belong to the old key.
    pub fn new_signing_key(&mut self) -> Result<(), E2eError> {
        self.forget_groups()?;
        let mut seed = Zeroizing::new([0u8; 32]);
        random::fill(seed.as_mut())?;
        self.provider.store.begin()?;
        let saved = self
            .provider
            .store
            .put(SIGNING_SEED, seed.as_slice())
            .and_then(|()| self.provider.store.delete(CERTIFICATE));
        match saved {
            Ok(()) => self.provider.store.commit()?,
            Err(error) => {
                self.provider.store.rollback();
                return Err(error);
            }
        }
        self.signer = Ed25519Signer(SigningKey::from_bytes(&seed));
        self.certificate = None;
        Ok(())
    }

    pub fn set_certificate(&mut self, certificate: pb::DeviceCertificate) -> Result<(), E2eError> {
        if certificate.device_key != self.public_key() {
            return Err(E2eError::BadCertificate);
        }
        self.provider
            .store
            .put(CERTIFICATE, &certificate.encode_to_vec())?;
        self.certificate = Some(certificate);
        Ok(())
    }

    fn credential(&self) -> Result<CredentialWithKey, E2eError> {
        let certificate = self.certificate.as_ref().ok_or(E2eError::BadCertificate)?;
        Ok(CredentialWithKey {
            credential: BasicCredential::new(certificate.encode_to_vec()).into(),
            signature_key: self.public_key().to_vec().into(),
        })
    }

    fn save_channels(&self) -> Result<(), E2eError> {
        let bytes = serde_json::to_vec(&self.channels).map_err(|_| E2eError::Malformed)?;
        self.provider.store.put(CHANNELS, &bytes)
    }

    fn save_identity_changes(&self) -> Result<(), E2eError> {
        let bytes = serde_json::to_vec(&self.identity_changes).map_err(|_| E2eError::Malformed)?;
        self.provider.store.put(IDENTITY_CHANGES, &bytes)
    }

    /// Whether the device holds a group for the channel.
    /// The channels this device holds a group for.
    pub fn group_channels(&self) -> Vec<u64> {
        self.channels.keys().copied().collect()
    }

    pub fn has_group(&self, channel_id: u64) -> bool {
        self.channels.contains_key(&channel_id)
    }

    fn group(&mut self, channel_id: u64) -> Result<&mut MlsGroup, E2eError> {
        if !self.groups.contains_key(&channel_id) {
            let group_id = self
                .channels
                .get(&channel_id)
                .ok_or(E2eError::UnknownGroup)?;
            let group = MlsGroup::load(&self.provider.store, &GroupId::from_slice(group_id))
                .map_err(mls_error)?
                .ok_or(E2eError::UnknownGroup)?;
            self.groups.insert(channel_id, group);
        }
        self.groups
            .get_mut(&channel_id)
            .ok_or(E2eError::UnknownGroup)
    }

    /// The group's id and current epoch.
    pub fn epoch(&mut self, channel_id: u64) -> Result<u64, E2eError> {
        Ok(self.group(channel_id)?.epoch().as_u64())
    }

    pub fn group_id(&mut self, channel_id: u64) -> Result<Vec<u8>, E2eError> {
        Ok(self.group(channel_id)?.group_id().as_slice().to_vec())
    }

    /// The devices in the channel's group. Their certificates were checked when they joined.
    pub fn members(&mut self, channel_id: u64) -> Result<Vec<GroupMember>, E2eError> {
        let group = self.group(channel_id)?;
        group
            .members()
            .map(|member| {
                Ok(GroupMember {
                    leaf_index: member.index.u32(),
                    device: unchecked_sender(&member.credential, &member.signature_key)?,
                })
            })
            .collect()
    }

    /// Runs `f` in one store transaction; on failure the cached group is dropped, so the next
    /// call reloads the state the store kept.
    fn atomically<T>(
        &mut self,
        channel_id: u64,
        f: impl FnOnce(&mut Self) -> Result<T, E2eError>,
    ) -> Result<T, E2eError> {
        self.provider.store.begin()?;
        match f(self) {
            Ok(value) => {
                self.provider.store.commit()?;
                Ok(value)
            }
            Err(error) => {
                self.provider.store.rollback();
                self.groups.remove(&channel_id);
                Err(error)
            }
        }
    }

    /// Creates the channel's group, with the server as its only external sender
    /// (`server_sender`: a TLS-encoded `ExternalSender`, from `AuthOk.mls_external_sender`).
    pub fn create_group(
        &mut self,
        channel_id: u64,
        server_sender: &[u8],
    ) -> Result<GroupCreation, E2eError> {
        if self.has_group(channel_id) {
            return Err(E2eError::Mls("the channel already has a group".to_owned()));
        }
        let sender = ExternalSender::tls_deserialize_exact(server_sender).map_err(mls_error)?;
        let credential = self.credential()?;
        self.atomically(channel_id, |this| {
            let extensions =
                Extensions::single(Extension::ExternalSenders(vec![sender])).map_err(mls_error)?;
            let config = MlsGroupCreateConfig::builder()
                .ciphersuite(CIPHERSUITE)
                .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
                .use_ratchet_tree_extension(true)
                .with_group_context_extensions(extensions)
                .build();
            let group = MlsGroup::new(&this.provider, &this.signer, &config, credential)
                .map_err(mls_error)?;
            let group_info = group
                .export_group_info(this.provider.crypto(), &this.signer, true)
                .map_err(mls_error)?;
            let group_id = group.group_id().as_slice().to_vec();
            this.channels.insert(channel_id, group_id.clone());
            this.save_channels()?;
            this.groups.insert(channel_id, group);
            Ok(GroupCreation {
                group_id,
                group_info: encode(&group_info)?,
            })
        })
    }

    /// Enters the channel's group with an external commit, from the group info the server
    /// keeps. Every member already in the group must be certified. The commit is applied at
    /// once: if the server refuses it, call [`Device::forget_group`] and join again.
    pub fn join_external(
        &mut self,
        channel_id: u64,
        group_info: &[u8],
        book: &dyn IdentityBook,
    ) -> Result<Commit, E2eError> {
        let message = MlsMessageIn::tls_deserialize_exact(group_info).map_err(mls_error)?;
        let MlsMessageBodyIn::GroupInfo(group_info) = message.extract() else {
            return Err(E2eError::Mls("not a group info".to_owned()));
        };
        if group_info.ciphersuite() != CIPHERSUITE {
            return Err(E2eError::Mls("unexpected ciphersuite".to_owned()));
        }
        let credential = self.credential()?;
        self.forget_group(channel_id)?;
        self.atomically(channel_id, |this| {
            let join_config = MlsGroupJoinConfig::builder()
                .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
                .use_ratchet_tree_extension(true)
                .build();
            let (group, bundle) = MlsGroup::external_commit_builder()
                .with_config(join_config)
                .build_group(&this.provider, group_info, credential)
                .map_err(mls_error)?
                .load_psks(this.provider.storage())
                .map_err(mls_error)?
                .build(
                    this.provider.rand(),
                    this.provider.crypto(),
                    &this.signer,
                    |_| true,
                )
                .map_err(mls_error)?
                .finalize(&this.provider)
                .map_err(mls_error)?;
            let own_key = this.public_key();
            for member in group.members().filter(|m| m.signature_key != own_key) {
                certified_sender(&member.credential, &member.signature_key, book)?;
            }
            let epoch = group.epoch().as_u64().saturating_sub(1);
            let group_info = bundle
                .group_info()
                .cloned()
                .ok_or_else(|| E2eError::Mls("no group info with the commit".to_owned()))?;
            let commit = Commit {
                epoch,
                commit: encode(bundle.commit())?,
                group_info: encode(&MlsMessageOut::from(group_info))?,
            };
            this.channels
                .insert(channel_id, group.group_id().as_slice().to_vec());
            this.save_channels()?;
            this.groups.insert(channel_id, group);
            Ok(commit)
        })
    }

    /// Commits the proposals waiting in the group (removals proposed by the server), if any.
    /// The commit stays pending until the server accepts it: then [`Device::apply_handshake`]
    /// with the accepted commit, or [`Device::confirm_commit`]; if it is refused, apply the
    /// winner's commit, which discards this one.
    pub fn commit_pending(&mut self, channel_id: u64) -> Result<Option<Commit>, E2eError> {
        if self.group(channel_id)?.pending_proposals().next().is_none() {
            return Ok(None);
        }
        self.commit(channel_id, false).map(Some)
    }

    /// Commits a key update of this device, with any waiting proposals.
    pub fn commit_update(&mut self, channel_id: u64) -> Result<Commit, E2eError> {
        self.commit(channel_id, true)
    }

    fn commit(&mut self, channel_id: u64, force_update: bool) -> Result<Commit, E2eError> {
        self.atomically(channel_id, |this| {
            let Device {
                provider,
                signer,
                groups,
                ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            let epoch = group.epoch().as_u64();
            let bundle = group
                .commit_builder()
                .consume_proposal_store(true)
                .force_self_update(force_update)
                .load_psks(provider.storage())
                .map_err(mls_error)?
                .build(provider.rand(), provider.crypto(), signer, |_| true)
                .map_err(mls_error)?
                .stage_commit(provider)
                .map_err(mls_error)?;
            let group_info = bundle
                .group_info()
                .cloned()
                .ok_or_else(|| E2eError::Mls("no group info with the commit".to_owned()))?;
            Ok(Commit {
                epoch,
                commit: encode(bundle.commit())?,
                group_info: encode(&MlsMessageOut::from(group_info))?,
            })
        })
    }

    /// Applies this device's pending commit, once the server accepted it.
    /// Applies this device's commit once the server accepted it; returns the removals it
    /// made, to show in the channel.
    pub fn confirm_commit(&mut self, channel_id: u64) -> Result<Vec<MembershipChange>, E2eError> {
        self.group(channel_id)?;
        self.atomically(channel_id, |this| {
            let Device {
                provider, groups, ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            let changes = own_commit_changes(group)?;
            group.merge_pending_commit(provider).map_err(mls_error)?;
            Ok(changes)
        })
    }

    /// Drops this device's pending commit, refused by the server.
    pub fn discard_commit(&mut self, channel_id: u64) -> Result<(), E2eError> {
        self.group(channel_id)?;
        self.atomically(channel_id, |this| {
            let Device {
                provider, groups, ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            group
                .clear_pending_commit(provider.storage())
                .map_err(mls_error)
        })
    }

    /// Applies a handshake of the channel's event log (a commit, or a proposal of the
    /// server), in `seq` order. A handshake of an epoch already passed is ignored. A commit
    /// that brings in a device not certified by its account's pinned identity key is refused
    /// with [`E2eError::UncertifiedMember`] and changes nothing.
    pub fn apply_handshake(
        &mut self,
        channel_id: u64,
        message: &[u8],
        book: &dyn IdentityBook,
    ) -> Result<Vec<MembershipChange>, E2eError> {
        let message = MlsMessageIn::tls_deserialize_exact(message)
            .map_err(mls_error)?
            .try_into_protocol_message()
            .map_err(mls_error)?;
        if !message.is_handshake_message() {
            return Err(E2eError::Mls("not a handshake".to_owned()));
        }
        let current = self.group(channel_id)?.epoch();
        if message.epoch() < current {
            return Ok(Vec::new());
        }
        self.atomically(channel_id, |this| {
            let Device {
                provider, groups, ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            let processed = group
                .process_message(provider, message)
                .map_err(mls_error)?;
            match processed.into_content() {
                ProcessedMessageContent::ProposalMessage(proposal) => {
                    check_proposal(&proposal)?;
                    group
                        .store_pending_proposal(provider.storage(), *proposal)
                        .map_err(mls_error)?;
                    Ok(Vec::new())
                }
                ProcessedMessageContent::StagedCommitMessage(staged) => {
                    let changes = check_commit(group, &staged, book)?;
                    group
                        .merge_staged_commit(provider, *staged)
                        .map_err(mls_error)?;
                    Ok(changes)
                }
                ProcessedMessageContent::OwnPendingCommit => {
                    let changes = own_commit_changes(group)?;
                    group.merge_pending_commit(provider).map_err(mls_error)?;
                    Ok(changes)
                }
                _ => Err(E2eError::Mls("unexpected handshake".to_owned())),
            }
        })
    }

    /// Encrypts a content key and body hash for the channel. Refused while the channel has a
    /// member whose identity change was not accepted, and while proposals wait for a commit.
    pub fn encrypt(
        &mut self,
        channel_id: u64,
        content_key: &ContentKey,
        body_hash: &[u8; 32],
    ) -> Result<Vec<u8>, E2eError> {
        let pending = &self.identity_changes.clone();
        if !pending.is_empty()
            && self
                .members(channel_id)?
                .iter()
                .any(|m| pending.contains(&m.device.user_id))
        {
            return Err(E2eError::IdentityChangePending);
        }
        let payload = Zeroizing::new(
            pb::SealedContentKey {
                content_key: content_key.as_bytes().to_vec(),
                body_hash: body_hash.to_vec(),
            }
            .encode_to_vec(),
        );
        self.group(channel_id)?;
        self.atomically(channel_id, |this| {
            let Device {
                provider,
                signer,
                groups,
                ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            let message = group
                .create_message(provider, signer, &payload)
                .map_err(mls_error)?;
            encode(&message)
        })
    }

    /// Decrypts an application message of the channel.
    pub fn decrypt(&mut self, channel_id: u64, message: &[u8]) -> Result<Received, E2eError> {
        let message = MlsMessageIn::tls_deserialize_exact(message)
            .map_err(mls_error)?
            .try_into_protocol_message()
            .map_err(mls_error)?;
        self.group(channel_id)?;
        self.atomically(channel_id, |this| {
            let Device {
                provider, groups, ..
            } = this;
            let group = groups.get_mut(&channel_id).ok_or(E2eError::UnknownGroup)?;
            let processed = group
                .process_message(provider, message)
                .map_err(mls_error)?;
            let sender = match processed.sender() {
                openmls::prelude::Sender::Member(index) => group
                    .member_at(*index)
                    .ok_or(E2eError::UncertifiedMember)
                    .and_then(|m| unchecked_sender(&m.credential, &m.signature_key))?,
                _ => return Err(E2eError::Mls("not sent by a member".to_owned())),
            };
            let ProcessedMessageContent::ApplicationMessage(application) = processed.into_content()
            else {
                return Err(E2eError::Mls("not an application message".to_owned()));
            };
            let bytes = Zeroizing::new(application.into_bytes());
            let sealed =
                pb::SealedContentKey::decode(bytes.as_slice()).map_err(|_| E2eError::Malformed)?;
            let content_key = ContentKey::from_slice(&sealed.content_key)?;
            let body_hash: [u8; 32] = sealed
                .body_hash
                .as_slice()
                .try_into()
                .map_err(|_| E2eError::Malformed)?;
            Ok(Received {
                content_key,
                body_hash,
                sender,
            })
        })
    }

    /// Records that an account's identity key changed: sending is refused in every channel
    /// where it has a device until [`Device::accept_identity_change`].
    pub fn identity_changed(&mut self, user_id: u64) -> Result<(), E2eError> {
        self.identity_changes.insert(user_id);
        self.save_identity_changes()
    }

    pub fn accept_identity_change(&mut self, user_id: u64) -> Result<(), E2eError> {
        self.identity_changes.remove(&user_id);
        self.save_identity_changes()
    }

    /// Deletes the channel's group, after a lost join race or a lost access.
    pub fn forget_group(&mut self, channel_id: u64) -> Result<(), E2eError> {
        if !self.has_group(channel_id) {
            return Ok(());
        }
        let loaded = self.group(channel_id).is_ok();
        self.atomically(channel_id, |this| {
            if loaded && let Some(mut group) = this.groups.remove(&channel_id) {
                group.delete(this.provider.storage()).map_err(mls_error)?;
            }
            this.channels.remove(&channel_id);
            this.save_channels()
        })
    }

    /// Deletes every group, after a restore of the server (decision D12).
    pub fn forget_groups(&mut self) -> Result<(), E2eError> {
        let channels: Vec<u64> = self.channels.keys().copied().collect();
        for channel_id in channels {
            self.forget_group(channel_id)?;
        }
        Ok(())
    }
}

/// The certificate in a credential, decoded but not checked.
fn certificate_of(credential: &Credential) -> Result<pb::DeviceCertificate, E2eError> {
    let basic =
        BasicCredential::try_from(credential.clone()).map_err(|_| E2eError::UncertifiedMember)?;
    pb::DeviceCertificate::decode(basic.identity()).map_err(|_| E2eError::UncertifiedMember)
}

/// The device named by a member's credential, which was checked when it joined.
fn unchecked_sender(credential: &Credential, signature_key: &[u8]) -> Result<Sender, E2eError> {
    let certificate = certificate_of(credential)?;
    let device_key: [u8; 32] = signature_key
        .try_into()
        .map_err(|_| E2eError::UncertifiedMember)?;
    if certificate.device_key != device_key {
        return Err(E2eError::UncertifiedMember);
    }
    Ok(Sender {
        user_id: certificate.user_id,
        device_key,
    })
}

/// Checks a credential against the identity key pinned for its account and the leaf's
/// signature key.
fn certified_sender(
    credential: &Credential,
    signature_key: &[u8],
    book: &dyn IdentityBook,
) -> Result<Sender, E2eError> {
    let sender = unchecked_sender(credential, signature_key)?;
    let certificate = certificate_of(credential)?;
    let identity = book
        .identity_key(sender.user_id)
        .ok_or(E2eError::UncertifiedMember)?;
    verify_certificate(&certificate, &identity).map_err(|_| E2eError::UncertifiedMember)?;
    Ok(sender)
}

/// The removals of this device's pending commit (its member commits only commit the
/// server's removals).
fn own_commit_changes(group: &MlsGroup) -> Result<Vec<MembershipChange>, E2eError> {
    let Some(staged) = group.pending_commit() else {
        return Ok(Vec::new());
    };
    staged
        .remove_proposals()
        .map(|remove| {
            let member = group
                .member_at(remove.remove_proposal().removed())
                .ok_or_else(|| E2eError::Mls("removal of an empty leaf".to_owned()))?;
            Ok(MembershipChange::Removed(unchecked_sender(
                &member.credential,
                &member.signature_key,
            )?))
        })
        .collect()
}

/// Proposals a member keeps for the next commit: removals proposed by the server, the
/// group's only external sender.
fn check_proposal(proposal: &QueuedProposal) -> Result<(), E2eError> {
    match (proposal.proposal(), proposal.sender()) {
        (Proposal::Remove(_), openmls::prelude::Sender::External(_)) => Ok(()),
        _ => Err(E2eError::Mls(
            "only the server may propose, and only removals".to_owned(),
        )),
    }
}

/// Checks every leaf a commit brings in, and lists the joins and removals it makes. A
/// removal must come from the server (proposed, then committed by reference), except in an
/// external commit that removes the joiner's own former leaf (same signature key).
fn check_commit(
    group: &MlsGroup,
    staged: &StagedCommit,
    book: &dyn IdentityBook,
) -> Result<Vec<MembershipChange>, E2eError> {
    let new_leaf_key = staged
        .update_path_leaf_node()
        .map(|leaf| leaf.signature_key().as_slice().to_vec());
    let external = staged
        .queued_proposals()
        .any(|p| matches!(p.proposal(), Proposal::ExternalInit(_)));
    let mut changes = Vec::new();
    for proposal in staged.queued_proposals() {
        match proposal.proposal() {
            Proposal::Remove(remove) => {
                let member = group
                    .member_at(remove.removed())
                    .ok_or_else(|| E2eError::Mls("removal of an empty leaf".to_owned()))?;
                let allowed = match proposal.sender() {
                    openmls::prelude::Sender::External(_) => true,
                    openmls::prelude::Sender::NewMemberCommit => {
                        external && new_leaf_key.as_deref() == Some(member.signature_key.as_slice())
                    }
                    _ => false,
                };
                if !allowed {
                    return Err(E2eError::Mls(
                        "removal not proposed by the server".to_owned(),
                    ));
                }
                changes.push(MembershipChange::Removed(unchecked_sender(
                    &member.credential,
                    &member.signature_key,
                )?));
            }
            Proposal::ExternalInit(_) => {}
            Proposal::Add(add) => {
                let leaf = add.key_package().leaf_node();
                let sender =
                    certified_sender(leaf.credential(), leaf.signature_key().as_slice(), book)?;
                changes.push(MembershipChange::Joined(sender));
            }
            Proposal::Update(update) => {
                let leaf = update.leaf_node();
                certified_sender(leaf.credential(), leaf.signature_key().as_slice(), book)?;
            }
            _ => return Err(E2eError::Mls("unexpected proposal in a commit".to_owned())),
        }
    }
    if let Some(leaf) = staged.update_path_leaf_node() {
        let sender = certified_sender(leaf.credential(), leaf.signature_key().as_slice(), book)?;
        if external {
            changes.push(MembershipChange::Joined(sender));
        }
    }
    Ok(changes)
}
