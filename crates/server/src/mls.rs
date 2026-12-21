//! The MLS delivery service (`docs/spec/03-protocol.md`, MLS groups; decisions D2 and D3 of
//! the phase 3 plan).
//!
//! The server keeps one MLS group per text channel. It never holds a group secret: it follows
//! each group with an `openmls` [`PublicGroup`] built from the handshakes, which are MLS public
//! messages, and checks every commit before it becomes an event: the current epoch, the
//! committer's device, the proposals it carries, and the group info sent with it. It proposes
//! the removal of devices that must leave a group, as the group's only external sender.
//!
//! Every function here runs on the database thread, inside the caller's transaction.

mod store;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Context;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use openmls::messages::group_info::VerifiableGroupInfo;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::{
    BasicCredential, Ciphersuite, ContentType, Credential, ExternalProposal, ExternalSender,
    MlsMessageBodyIn, MlsMessageIn, ProcessedMessageContent, Proposal, ProposalOrRefType,
    ProposalStore, ProtocolMessage, PublicGroup, Sender, SenderExtensionIndex,
};
use openmls_rust_crypto::{OpenMlsRustCrypto, RustCrypto};
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use prost::Message as _;
use rusqlite::{Connection, OptionalExtension, params};
use vocal_protocol::pb;

use crate::channels::{self, Channel};
use crate::db::DbError;
use crate::devices::{self, BoundDevice, DeviceRow};
use crate::events::{self, Kind, from_sql, to_sql};

pub(crate) use store::has_pending_proposal;
use store::{MemoryRows, PublicStore, SqlRows, StoreError};

/// The only ciphersuite of vocal's groups (`docs/spec/06-security.md`).
pub const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
/// Largest group info (it carries the ratchet tree) and largest commit.
pub const MAX_GROUP_INFO: usize = 256 * 1024;
pub const MAX_COMMIT: usize = 256 * 1024;
/// Identity of the server's basic credential as external sender.
const SERVER_IDENTITY: &[u8] = b"vocal-server";
/// File in `data_dir` holding the external sender key (PKCS#8).
pub(crate) const SENDER_KEY_FILE: &str = "mls-external-sender.key";

/// Why an MLS, identity or device request is refused.
#[derive(Debug, thiserror::Error)]
pub enum MlsError {
    #[error("unknown channel, group or device")]
    NotFound,
    #[error("not allowed")]
    Forbidden,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    BadRequest(&'static str),
    #[error("payload too large")]
    TooLarge,
    #[error("internal error: {0}")]
    Internal(String),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for MlsError {
    fn from(error: rusqlite::Error) -> Self {
        MlsError::Db(DbError::from(error))
    }
}

impl From<StoreError> for MlsError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Sqlite(error) => error.into(),
            StoreError::Json(error) => MlsError::Internal(error.to_string()),
        }
    }
}

fn internal(error: impl std::fmt::Display) -> MlsError {
    MlsError::Internal(error.to_string())
}

/// The server's external sender: an Ed25519 key kept in `data_dir`, created at first start.
pub(crate) struct ServerSender {
    key: Ed25519KeyPair,
    /// TLS-encoded `ExternalSender`, sent in `AuthOk.mls_external_sender`.
    encoded: Vec<u8>,
}

impl ServerSender {
    pub(crate) fn load_or_create(data_dir: &Path) -> anyhow::Result<Self> {
        let path = data_dir.join(SENDER_KEY_FILE);
        if !path.is_file() {
            let document = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
                .map_err(|_| anyhow::anyhow!("cannot generate the MLS external sender key"))?;
            crate::tls::write_private(&path, document.as_ref())?;
        }
        let bytes =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let key = Ed25519KeyPair::from_pkcs8(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid MLS external sender key {}", path.display()))?;
        let encoded = ExternalSender::new(
            key.public_key().as_ref().to_vec().into(),
            BasicCredential::new(SERVER_IDENTITY.to_vec()).into(),
        )
        .tls_serialize_detached()
        .context("cannot encode the MLS external sender")?;
        Ok(Self { key, encoded })
    }

    pub(crate) fn encoded(&self) -> &[u8] {
        &self.encoded
    }
}

impl Signer for ServerSender {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.key.sign(payload).as_ref().to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

/// The event of a handshake.
pub(crate) fn handshake_event(
    seq: u64,
    channel_id: u64,
    epoch: u64,
    message: Vec<u8>,
) -> pb::MessageEvent {
    pb::MessageEvent {
        seq,
        event: Some(pb::message_event::Event::Handshake(pb::MlsHandshake {
            channel_id,
            epoch,
            message,
        })),
    }
}

struct GroupRow {
    group_id: Vec<u8>,
    epoch: u64,
}

fn group_row(conn: &Connection, channel_id: u64) -> Result<Option<GroupRow>, MlsError> {
    let row = conn
        .query_row(
            "SELECT group_id, epoch FROM mls_groups WHERE channel_id = ?1",
            [to_sql(channel_id)],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    Ok(row.map(|(group_id, epoch)| GroupRow {
        group_id,
        epoch: from_sql(epoch),
    }))
}

fn parse_group_info(bytes: &[u8]) -> Result<VerifiableGroupInfo, MlsError> {
    if bytes.len() > MAX_GROUP_INFO {
        return Err(MlsError::TooLarge);
    }
    let message = MlsMessageIn::tls_deserialize_exact(bytes)
        .map_err(|_| MlsError::BadRequest("invalid group info"))?;
    let MlsMessageBodyIn::GroupInfo(info) = message.extract() else {
        return Err(MlsError::BadRequest("not a group info"));
    };
    // Only X25519 and Ed25519: other suites would make the server verify NIST curve
    // signatures (deny.toml, RUSTSEC-2026-0387).
    if info.ciphersuite() != CIPHERSUITE {
        return Err(MlsError::BadRequest("unsupported ciphersuite"));
    }
    // Members join only by external commit: a stored group info must allow it.
    if info.extensions().external_pub().is_none() {
        return Err(MlsError::BadRequest(
            "the group info lacks the external public key",
        ));
    }
    Ok(info)
}

/// Builds a public group from a group info, in `rows`.
fn public_from_info<R: store::Rows>(
    info: VerifiableGroupInfo,
    store: &PublicStore<R>,
) -> Result<PublicGroup, MlsError> {
    let tree = info
        .extensions()
        .ratchet_tree()
        .ok_or(MlsError::BadRequest(
            "the group info lacks the ratchet tree",
        ))?
        .ratchet_tree()
        .clone();
    let (group, _) = PublicGroup::from_external(
        &RustCrypto::default(),
        store,
        tree,
        info,
        ProposalStore::new(),
    )
    .map_err(|_| MlsError::BadRequest("invalid group info"))?;
    Ok(group)
}

fn load_public<R: store::Rows>(
    store: &PublicStore<R>,
    group_id: &[u8],
) -> Result<PublicGroup, MlsError> {
    PublicGroup::load(store, &openmls::prelude::GroupId::from_slice(group_id))?
        .ok_or_else(|| internal("missing MLS group state"))
}

fn protocol_message(bytes: &[u8]) -> Result<ProtocolMessage, MlsError> {
    MlsMessageIn::tls_deserialize_exact(bytes)
        .ok()
        .and_then(|m| m.try_into_protocol_message().ok())
        .ok_or(MlsError::BadRequest("invalid MLS message"))
}

/// The registered device a leaf belongs to. With `exact`, the leaf's certificate must be the
/// one the device registered last; otherwise only its key and account must match (a device
/// keeps its leaf through `ResetIdentity` until it joins again).
fn leaf_device(
    conn: &Connection,
    credential: &Credential,
    signature_key: &[u8],
    exact: bool,
) -> Result<Option<DeviceRow>, MlsError> {
    let Ok(basic) = BasicCredential::try_from(credential.clone()) else {
        return Ok(None);
    };
    let Ok(certificate) = pb::DeviceCertificate::decode(basic.identity()) else {
        return Ok(None);
    };
    if certificate.device_key != signature_key {
        return Ok(None);
    }
    Ok(
        devices::device_by_key(conn, signature_key)?.filter(|device| {
            device.user_id == certificate.user_id && (!exact || device.certificate == certificate)
        }),
    )
}

/// Whether `leaf` is the session's device, registered with this very certificate.
fn is_session_device(
    conn: &Connection,
    credential: &Credential,
    signature_key: &[u8],
    device: BoundDevice,
) -> Result<bool, MlsError> {
    Ok(leaf_device(conn, credential, signature_key, true)?
        .is_some_and(|row| row.id == device.id && !row.revoked))
}

/// `CreateGroup`: the channel's group at epoch 0, whose only member is the session's device
/// and whose only external sender is the server.
pub(crate) fn create_group(
    conn: &Connection,
    sender: &ServerSender,
    channel_id: u64,
    device: BoundDevice,
    group_info: &[u8],
) -> Result<(), MlsError> {
    if group_row(conn, channel_id)?.is_some() {
        return Err(MlsError::Conflict("the channel already has a group"));
    }
    let info = parse_group_info(group_info)?;
    let group_id = info.group_id().as_slice().to_vec();
    let taken = conn
        .query_row(
            "SELECT 1 FROM mls_groups WHERE group_id = ?1",
            [&group_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if taken {
        return Err(MlsError::Conflict("this group id is taken"));
    }
    conn.execute(
        "INSERT INTO mls_groups (channel_id, group_id, epoch, group_info) VALUES (?1, ?2, 0, ?3)",
        params![to_sql(channel_id), group_id, group_info],
    )?;
    let store = PublicStore(SqlRows {
        conn,
        group_id: &group_id,
    });
    let public = public_from_info(info, &store)?;
    if public.group_context().epoch().as_u64() != 0 {
        return Err(MlsError::BadRequest("a new group starts at epoch 0"));
    }
    let senders = public
        .group_context()
        .extensions()
        .external_senders()
        .map(|senders| {
            senders
                .iter()
                .map(|s| s.tls_serialize_detached())
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map_err(internal)?;
    if senders.as_deref() != Some(&[sender.encoded().to_vec()][..]) {
        return Err(MlsError::BadRequest(
            "the server must be the group's only external sender",
        ));
    }
    let members: Vec<_> = public.members().collect();
    let [member] = members.as_slice() else {
        return Err(MlsError::BadRequest("a new group has one member"));
    };
    if !is_session_device(conn, &member.credential, &member.signature_key, device)? {
        return Err(MlsError::Forbidden);
    }
    Ok(())
}

/// `GetGroupInfo`.
pub(crate) fn group_info(conn: &Connection, channel_id: u64) -> Result<pb::GroupInfo, MlsError> {
    let row = conn
        .query_row(
            "SELECT epoch, group_info FROM mls_groups WHERE channel_id = ?1",
            [to_sql(channel_id)],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let (epoch, group_info) = row.ok_or(MlsError::NotFound)?;
    Ok(pb::GroupInfo {
        channel_id,
        epoch: from_sql(epoch),
        group_info,
    })
}

/// Stores a handshake and its event.
fn record_handshake(
    conn: &Connection,
    channel_id: u64,
    epoch: u64,
    message: Vec<u8>,
    now: i64,
) -> Result<pb::MessageEvent, MlsError> {
    conn.execute(
        "INSERT INTO mls_handshakes (channel_id, epoch, message, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![to_sql(channel_id), to_sql(epoch), message, now],
    )?;
    let id = from_sql(conn.last_insert_rowid());
    let seq = events::append(conn, channel_id, Kind::Handshake, id, now)?;
    Ok(handshake_event(seq, channel_id, epoch, message))
}

/// `Commit`: checks a commit on the group's current epoch, applies it, keeps its group info,
/// and returns its event followed by the removal proposals the new epoch needs.
///
/// Accepted proposals: removals proposed by the server, committed by reference; in an
/// external commit, `ExternalInit` and the removal of the joiner's own former leaf. Every
/// pending proposal must be committed, except by an external commit, which cannot refer to
/// proposals (RFC 9420): the server proposes the removals again on the new epoch.
pub(crate) fn commit(
    conn: &Connection,
    sender: &ServerSender,
    request: pb::Commit,
    device: BoundDevice,
    now: i64,
) -> Result<Vec<pb::MessageEvent>, MlsError> {
    let channel_id = request.channel_id;
    let row = group_row(conn, channel_id)?.ok_or(MlsError::NotFound)?;
    if request.epoch != row.epoch {
        return Err(MlsError::Conflict("stale epoch"));
    }
    if request.commit.len() > MAX_COMMIT {
        return Err(MlsError::TooLarge);
    }
    let message = protocol_message(&request.commit)?;
    if !matches!(message, ProtocolMessage::PublicMessage(_))
        || message.content_type() != ContentType::Commit
    {
        return Err(MlsError::BadRequest(
            "a commit must be an MLS public message",
        ));
    }
    if message.group_id().as_slice() != row.group_id || message.epoch().as_u64() != row.epoch {
        return Err(MlsError::BadRequest(
            "the commit is for another group or epoch",
        ));
    }
    let info = parse_group_info(&request.group_info)?;

    let store = PublicStore(SqlRows {
        conn,
        group_id: &row.group_id,
    });
    let mut public = load_public(&store, &row.group_id)?;
    let pending: Vec<_> = public
        .queued_proposals(&store)?
        .into_iter()
        .map(|(reference, _)| reference)
        .collect();
    let processed = public
        .process_message(&RustCrypto::default(), message)
        .map_err(|_| MlsError::BadRequest("invalid commit"))?;
    let committer = processed.sender().clone();
    let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
        return Err(MlsError::BadRequest("not a commit"));
    };
    let external = match committer {
        Sender::Member(index) => {
            let leaf = public
                .leaf(index)
                .ok_or(MlsError::BadRequest("unknown sender"))?;
            if !is_session_device(
                conn,
                leaf.credential(),
                leaf.signature_key().as_slice(),
                device,
            )? {
                return Err(MlsError::Forbidden);
            }
            false
        }
        Sender::NewMemberCommit => true,
        _ => return Err(MlsError::BadRequest("unexpected commit sender")),
    };
    match staged.update_path_leaf_node() {
        Some(leaf) => {
            if !is_session_device(
                conn,
                leaf.credential(),
                leaf.signature_key().as_slice(),
                device,
            )? {
                return Err(MlsError::Forbidden);
            }
        }
        None if external => return Err(MlsError::BadRequest("an external commit needs a path")),
        None => {}
    }
    let mut committed = Vec::new();
    for proposal in staged.queued_proposals() {
        let kind = match proposal.proposal() {
            Proposal::Remove(remove) => Effect::Remove {
                own_former_leaf: public
                    .leaf(remove.removed())
                    .is_some_and(|leaf| leaf.signature_key().as_slice() == device.key),
            },
            Proposal::ExternalInit(_) => Effect::ExternalInit,
            _ => Effect::Other,
        };
        let origin = match proposal.sender() {
            Sender::External(_) => Origin::Server,
            Sender::NewMemberCommit => Origin::Joiner,
            _ => Origin::Member,
        };
        let by_reference = proposal.proposal_or_ref_type() == ProposalOrRefType::Reference;
        if check_proposal(kind, origin, by_reference, external)? {
            committed.push(proposal.proposal_reference_ref().clone());
        }
    }
    if !external
        && pending
            .iter()
            .any(|reference| !committed.contains(reference))
    {
        return Err(MlsError::Conflict(
            "the commit leaves out a pending proposal",
        ));
    }
    public.merge_commit(&store, *staged).map_err(internal)?;

    // The group info must describe the epoch the commit creates: same context (epoch, tree
    // hash, transcript) and confirmation tag.
    let checked = public_from_info(info, &PublicStore(MemoryRows::default()))?;
    let same = |a: &PublicGroup, b: &PublicGroup| -> Result<bool, MlsError> {
        let encode = |group: &PublicGroup| -> Result<(Vec<u8>, Vec<u8>), MlsError> {
            Ok((
                group
                    .group_context()
                    .tls_serialize_detached()
                    .map_err(internal)?,
                group
                    .confirmation_tag()
                    .tls_serialize_detached()
                    .map_err(internal)?,
            ))
        };
        Ok(encode(a)? == encode(b)?)
    };
    if !same(&public, &checked)? {
        return Err(MlsError::Conflict(
            "the group info does not match the commit",
        ));
    }
    let new_epoch = public.group_context().epoch().as_u64();
    conn.execute(
        "UPDATE mls_groups SET epoch = ?2, group_info = ?3 WHERE channel_id = ?1",
        params![to_sql(channel_id), to_sql(new_epoch), request.group_info],
    )?;
    let mut events = vec![record_handshake(
        conn,
        channel_id,
        row.epoch,
        request.commit,
        now,
    )?];
    let channel_list = channels::list(conn)?;
    let mut stays = Stays::new(&channel_list);
    events.extend(propose_in_group(
        conn,
        sender,
        channel_id,
        &row.group_id,
        &mut public,
        &store,
        &mut stays,
        now,
    )?);
    Ok(events)
}

/// What a proposal of a commit does, for [`check_proposal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// `own_former_leaf`: the removed leaf has the committing device's key.
    Remove {
        own_former_leaf: bool,
    },
    ExternalInit,
    Other,
}

/// Who made a proposal of a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The server, as the group's external sender.
    Server,
    /// The joiner of an external commit, inline.
    Joiner,
    Member,
}

/// Whether a commit may carry this proposal; `Ok(true)` for a removal proposed by the
/// server, which counts towards the pending proposals the commit must include.
fn check_proposal(
    kind: Effect,
    origin: Origin,
    by_reference: bool,
    external: bool,
) -> Result<bool, MlsError> {
    match (kind, origin) {
        (Effect::Remove { .. }, Origin::Server) if by_reference => Ok(true),
        (
            Effect::Remove {
                own_former_leaf: true,
            },
            Origin::Joiner,
        ) if external => Ok(false),
        (Effect::ExternalInit, _) if external => Ok(false),
        (Effect::Remove { .. }, _) => Err(MlsError::Forbidden),
        _ => Err(MlsError::BadRequest("proposal not allowed in a commit")),
    }
}

/// Who may stay in which channel's group, computed once per account.
struct Stays<'a> {
    channels: &'a [Channel],
    access: HashMap<u64, Option<channels::Access>>,
}

impl<'a> Stays<'a> {
    fn new(channels: &'a [Channel]) -> Self {
        Self {
            channels,
            access: HashMap::new(),
        }
    }

    fn may_stay(
        &mut self,
        conn: &Connection,
        user_id: u64,
        channel_id: u64,
    ) -> Result<bool, MlsError> {
        if !self.access.contains_key(&user_id) {
            let disabled: Option<bool> = conn
                .query_row(
                    "SELECT disabled FROM users WHERE id = ?1",
                    [to_sql(user_id)],
                    |r| r.get(0),
                )
                .optional()?;
            let access = match disabled {
                Some(false) => Some(channels::access(conn, user_id, self.channels)?),
                _ => None,
            };
            self.access.insert(user_id, access);
        }
        Ok(self
            .access
            .get(&user_id)
            .and_then(Option::as_ref)
            .is_some_and(|access| access.can_see(channel_id)))
    }
}

/// Proposes, as external sender, the removal of every leaf of the group that must leave it
/// and has no removal pending: a revoked or unknown device, a disabled account, or an account
/// that cannot see the channel any more.
#[allow(clippy::too_many_arguments)]
fn propose_in_group(
    conn: &Connection,
    sender: &ServerSender,
    channel_id: u64,
    group_id: &[u8],
    public: &mut PublicGroup,
    store: &PublicStore<SqlRows<'_>>,
    stays: &mut Stays<'_>,
    now: i64,
) -> Result<Vec<pb::MessageEvent>, MlsError> {
    let pending: BTreeSet<u32> = public
        .queued_proposals(store)?
        .iter()
        .filter_map(|(_, queued)| match queued.proposal() {
            Proposal::Remove(remove) => Some(remove.removed().u32()),
            _ => None,
        })
        .collect();
    let members: Vec<_> = public.members().collect();
    let epoch = public.group_context().epoch();
    let mut events = Vec::new();
    for member in members {
        if pending.contains(&member.index.u32()) {
            continue;
        }
        let stays_in = match leaf_device(conn, &member.credential, &member.signature_key, false)? {
            Some(device) if !device.revoked => stays.may_stay(conn, device.user_id, channel_id)?,
            _ => false,
        };
        if stays_in {
            continue;
        }
        let proposal = ExternalProposal::new_remove::<OpenMlsRustCrypto>(
            member.index,
            openmls::prelude::GroupId::from_slice(group_id),
            epoch,
            sender,
            SenderExtensionIndex::new(0),
        )
        .map_err(internal)?
        .tls_serialize_detached()
        .map_err(internal)?;
        let processed = public
            .process_message(&RustCrypto::default(), protocol_message(&proposal)?)
            .map_err(internal)?;
        let ProcessedMessageContent::ProposalMessage(queued) = processed.into_content() else {
            return Err(internal("the removal proposal was not a proposal"));
        };
        public.add_proposal(store, *queued)?;
        events.push(record_handshake(
            conn,
            channel_id,
            epoch.as_u64(),
            proposal,
            now,
        )?);
    }
    Ok(events)
}

/// Proposes the removals every group needs now (after a permission change, a revoked device
/// or a reset identity), and returns their events in `seq` order.
pub(crate) fn propose_removals(
    conn: &Connection,
    sender: &ServerSender,
    now: i64,
) -> Result<Vec<pb::MessageEvent>, MlsError> {
    let groups: Vec<(u64, Vec<u8>)> = conn
        .prepare_cached("SELECT channel_id, group_id FROM mls_groups ORDER BY channel_id")?
        .query_map([], |r| Ok((from_sql(r.get(0)?), r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let channel_list = channels::list(conn)?;
    let mut stays = Stays::new(&channel_list);
    let mut events = Vec::new();
    for (channel_id, group_id) in groups {
        // One savepoint per group: a group whose state cannot be used is logged and left as
        // it is, and the others still get their removals.
        conn.execute_batch("SAVEPOINT group_removals")?;
        let result = (|| {
            let store = PublicStore(SqlRows {
                conn,
                group_id: &group_id,
            });
            let mut public = load_public(&store, &group_id)?;
            propose_in_group(
                conn,
                sender,
                channel_id,
                &group_id,
                &mut public,
                &store,
                &mut stays,
                now,
            )
        })();
        match result {
            Ok(proposed) => {
                conn.execute_batch("RELEASE group_removals")?;
                events.extend(proposed);
            }
            Err(MlsError::Db(error)) => return Err(MlsError::Db(error)),
            Err(error) => {
                conn.execute_batch("ROLLBACK TO group_removals; RELEASE group_removals")?;
                tracing::warn!(channel_id, %error, "cannot propose MLS removals in a group");
            }
        }
    }
    Ok(events)
}

/// Checks the MLS application message of `SendMessage` or `EditMessage`: the channel's group,
/// at its current epoch, with no proposal waiting for a commit; otherwise `Conflict`, and the
/// client commits or catches up before sending again.
pub(crate) fn check_application(
    conn: &Connection,
    channel_id: u64,
    mls_message: &[u8],
) -> Result<(), MlsError> {
    let message = protocol_message(mls_message)?;
    if !matches!(message, ProtocolMessage::PrivateMessage(_))
        || message.content_type() != ContentType::Application
    {
        return Err(MlsError::BadRequest("not an MLS application message"));
    }
    let row = group_row(conn, channel_id)?.ok_or(MlsError::Conflict("the channel has no group"))?;
    if message.group_id().as_slice() != row.group_id || message.epoch().as_u64() != row.epoch {
        return Err(MlsError::Conflict("stale epoch"));
    }
    if has_pending_proposal(conn, &row.group_id)? {
        return Err(MlsError::Conflict("a proposal is waiting for a commit"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_server_or_a_rejoining_device_removes_a_leaf() {
        let other = Effect::Remove {
            own_former_leaf: false,
        };
        let own = Effect::Remove {
            own_former_leaf: true,
        };
        // The server's removals, committed by reference, count as committed proposals.
        assert!(check_proposal(other, Origin::Server, true, false).unwrap());
        assert!(check_proposal(other, Origin::Server, true, true).unwrap());
        // An external commit may remove the joiner's own former leaf, and nothing else.
        assert!(!check_proposal(own, Origin::Joiner, false, true).unwrap());
        assert!(matches!(
            check_proposal(other, Origin::Joiner, false, true),
            Err(MlsError::Forbidden)
        ));
        assert!(matches!(
            check_proposal(own, Origin::Joiner, false, false),
            Err(MlsError::Forbidden)
        ));
        // A member never removes anyone, inline or by reference.
        for by_reference in [false, true] {
            assert!(matches!(
                check_proposal(other, Origin::Member, by_reference, false),
                Err(MlsError::Forbidden)
            ));
        }
        assert!(matches!(
            check_proposal(other, Origin::Server, false, false),
            Err(MlsError::Forbidden)
        ));
        // ExternalInit only in an external commit; nothing else at all.
        assert!(!check_proposal(Effect::ExternalInit, Origin::Joiner, false, true).unwrap());
        assert!(matches!(
            check_proposal(Effect::ExternalInit, Origin::Member, false, false),
            Err(MlsError::BadRequest(_))
        ));
        assert!(matches!(
            check_proposal(Effect::Other, Origin::Member, false, false),
            Err(MlsError::BadRequest(_))
        ));
    }
}
