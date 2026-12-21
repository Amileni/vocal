//! The server's `openmls` public group state (decision D4 of the phase 3 plan): one
//! [`PublicStore`] holds the state of one group, as JSON values, either in the
//! `mls_public_state` table or in memory (to check a group info without keeping it).

use std::cell::RefCell;
use std::collections::BTreeMap;

use openmls_traits::public_storage::PublicStorageProvider;
use openmls_traits::storage::{CURRENT_VERSION, traits};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

const TREE: &str = "tree";
const CONTEXT: &str = "context";
const INTERIM_TRANSCRIPT_HASH: &str = "interim_transcript_hash";
const CONFIRMATION_TAG: &str = "confirmation_tag";
const PROPOSAL: &str = "proposal/";

#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cannot encode the MLS state: {0}")]
    Json(#[from] serde_json::Error),
}

/// Key-value rows of one group.
pub(crate) trait Rows {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError>;
    fn put(&self, key: &str, value: &[u8]) -> Result<(), StoreError>;
    fn delete(&self, key: &str) -> Result<(), StoreError>;
    /// Values whose key starts with `prefix`, in insertion order.
    fn list(&self, prefix: &str) -> Result<Vec<Vec<u8>>, StoreError>;
    fn delete_all(&self, prefix: &str) -> Result<(), StoreError>;
}

/// The rows of one group in `mls_public_state`.
pub(crate) struct SqlRows<'a> {
    pub conn: &'a Connection,
    pub group_id: &'a [u8],
}

/// `LIKE` pattern for keys starting with `prefix` (the prefixes used here hold no wildcard).
fn like(prefix: &str) -> String {
    format!("{prefix}%")
}

impl Rows for SqlRows<'_> {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM mls_public_state WHERE group_id = ?1 AND key = ?2",
                params![self.group_id, key],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO mls_public_state (group_id, key, value) VALUES (?1, ?2, ?3)",
            params![self.group_id, key, value],
        )?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM mls_public_state WHERE group_id = ?1 AND key = ?2",
            params![self.group_id, key],
        )?;
        Ok(())
    }

    fn list(&self, prefix: &str) -> Result<Vec<Vec<u8>>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT value FROM mls_public_state WHERE group_id = ?1 AND key LIKE ?2 ORDER BY rowid",
        )?;
        let values = stmt
            .query_map(params![self.group_id, like(prefix)], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(values)
    }

    fn delete_all(&self, prefix: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM mls_public_state WHERE group_id = ?1 AND key LIKE ?2",
            params![self.group_id, like(prefix)],
        )?;
        Ok(())
    }
}

/// Rows kept in memory, for a state that is only checked.
#[derive(Default)]
pub(crate) struct MemoryRows(RefCell<BTreeMap<String, Vec<u8>>>);

impl Rows for MemoryRows {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.borrow().get(key).cloned())
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.0.borrow_mut().insert(key.to_owned(), value.to_vec());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.0.borrow_mut().remove(key);
        Ok(())
    }

    fn list(&self, prefix: &str) -> Result<Vec<Vec<u8>>, StoreError> {
        Ok(self
            .0
            .borrow()
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(_, value)| value.clone())
            .collect())
    }

    fn delete_all(&self, prefix: &str) -> Result<(), StoreError> {
        self.0
            .borrow_mut()
            .retain(|key, _| !key.starts_with(prefix));
        Ok(())
    }
}

/// The public state of one group. The group id that `openmls` passes is ignored: a store
/// never holds more than one group.
pub(crate) struct PublicStore<R>(pub R);

impl<R: Rows> PublicStore<R> {
    fn write(&self, key: &str, value: &impl Serialize) -> Result<(), StoreError> {
        self.0.put(key, &serde_json::to_vec(value)?)
    }

    fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StoreError> {
        self.0
            .get(key)?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()
            .map_err(StoreError::from)
    }

    fn proposal_key(proposal_ref: &impl Serialize) -> Result<String, StoreError> {
        let encoded = serde_json::to_vec(proposal_ref)?;
        let hex: String = encoded.iter().map(|b| format!("{b:02x}")).collect();
        Ok(format!("{PROPOSAL}{hex}"))
    }
}

impl<R: Rows> PublicStorageProvider<CURRENT_VERSION> for PublicStore<R> {
    type PublicError = StoreError;

    fn write_tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        tree: &TreeSync,
    ) -> Result<(), StoreError> {
        self.write(TREE, tree)
    }

    fn write_interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        interim_transcript_hash: &InterimTranscriptHash,
    ) -> Result<(), StoreError> {
        self.write(INTERIM_TRANSCRIPT_HASH, interim_transcript_hash)
    }

    fn write_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        group_context: &GroupContext,
    ) -> Result<(), StoreError> {
        self.write(CONTEXT, group_context)
    }

    fn write_confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        confirmation_tag: &ConfirmationTag,
    ) -> Result<(), StoreError> {
        self.write(CONFIRMATION_TAG, confirmation_tag)
    }

    fn queue_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        proposal_ref: &ProposalRef,
        proposal: &QueuedProposal,
    ) -> Result<(), StoreError> {
        self.write(
            &Self::proposal_key(proposal_ref)?,
            &(proposal_ref, proposal),
        )
    }

    fn queued_proposals<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<Vec<(ProposalRef, QueuedProposal)>, StoreError> {
        self.0
            .list(PROPOSAL)?
            .iter()
            .map(|bytes| serde_json::from_slice(bytes).map_err(StoreError::from))
            .collect()
    }

    fn tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<Option<TreeSync>, StoreError> {
        self.read(TREE)
    }

    fn group_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<Option<GroupContext>, StoreError> {
        self.read(CONTEXT)
    }

    fn interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<Option<InterimTranscriptHash>, StoreError> {
        self.read(INTERIM_TRANSCRIPT_HASH)
    }

    fn confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<Option<ConfirmationTag>, StoreError> {
        self.read(CONFIRMATION_TAG)
    }

    fn delete_tree<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        _group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.0.delete(TREE)
    }

    fn delete_confirmation_tag<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        _group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.0.delete(CONFIRMATION_TAG)
    }

    fn delete_context<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        _group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.0.delete(CONTEXT)
    }

    fn delete_interim_transcript_hash<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        _group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.0.delete(INTERIM_TRANSCRIPT_HASH)
    }

    fn remove_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
        proposal_ref: &ProposalRef,
    ) -> Result<(), StoreError> {
        self.0.delete(&Self::proposal_key(proposal_ref)?)
    }

    fn clear_proposal_queue<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        _group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.0.delete_all(PROPOSAL)
    }
}

/// Whether the group has a proposal waiting for a commit.
pub(crate) fn has_pending_proposal(conn: &Connection, group_id: &[u8]) -> Result<bool, StoreError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM mls_public_state WHERE group_id = ?1 AND key LIKE ?2 LIMIT 1",
            params![group_id, like(PROPOSAL)],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}
