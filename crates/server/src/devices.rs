//! Identity keys and devices (`docs/spec/03-protocol.md`, identities and devices).
//!
//! Each account has one Ed25519 identity key; each device has an MLS signature key certified
//! by it. The server checks certificates so that only certified, non-revoked devices of an
//! account enter its channels' groups; clients check them again against the keys they pinned.

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use prost::Message as _;
use rusqlite::{Connection, OptionalExtension, params};
use vocal_protocol::pb;

use crate::events::{self, Kind, from_sql, to_sql};
use crate::mls::MlsError;

/// Length of an Ed25519 public key.
pub const KEY_LEN: usize = 32;
/// Longest device name, in characters.
pub const MAX_DEVICE_NAME: usize = 64;
/// Largest sealed account secret: 77 bytes in the first layout, with room for others.
pub const MAX_SEALED_SECRET: usize = 256;
/// Most user ids in one `GetIdentities`.
pub const MAX_IDENTITY_QUERY: usize = 1000;

const CERTIFICATE_LABEL: &[u8] = b"vocal-device-certificate-v1";

/// A registered device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceRow {
    pub id: u64,
    pub user_id: u64,
    pub certificate: pb::DeviceCertificate,
    pub revoked: bool,
}

/// The device bound to a session by `RegisterDevice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundDevice {
    pub id: u64,
    pub key: [u8; KEY_LEN],
}

fn key_of(bytes: &[u8]) -> Result<[u8; KEY_LEN], MlsError> {
    bytes
        .try_into()
        .map_err(|_| MlsError::BadRequest("a key must be 32 bytes"))
}

/// The signed bytes of a certificate (same layout as `vocal_e2e::certificate_message`).
fn certificate_message(user_id: u64, device_key: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(CERTIFICATE_LABEL.len() + 8 + device_key.len());
    message.extend_from_slice(CERTIFICATE_LABEL);
    message.extend_from_slice(&user_id.to_be_bytes());
    message.extend_from_slice(device_key);
    message
}

/// Whether `identity` signed `certificate`.
pub(crate) fn certificate_valid(certificate: &pb::DeviceCertificate, identity: &[u8]) -> bool {
    certificate.device_key.len() == KEY_LEN
        && UnparsedPublicKey::new(&ED25519, identity)
            .verify(
                &certificate_message(certificate.user_id, &certificate.device_key),
                &certificate.signature,
            )
            .is_ok()
}

/// The account's identity key, if it registered one.
pub(crate) fn identity_key(conn: &Connection, user_id: u64) -> Result<Option<Vec<u8>>, MlsError> {
    Ok(conn
        .query_row(
            "SELECT public_key FROM identity_keys WHERE user_id = ?1",
            [to_sql(user_id)],
            |r| r.get(0),
        )
        .optional()?)
}

/// The sealed secret as stored: `None` when the client sent none.
fn sealed_of(sealed: &[u8]) -> Result<Option<&[u8]>, MlsError> {
    if sealed.len() > MAX_SEALED_SECRET {
        return Err(MlsError::TooLarge);
    }
    Ok((!sealed.is_empty()).then_some(sealed))
}

/// The account's sealed secret, empty if it has none.
pub(crate) fn sealed_secret(conn: &Connection, user_id: u64) -> Result<Vec<u8>, MlsError> {
    Ok(conn
        .query_row(
            "SELECT sealed_secret FROM identity_keys WHERE user_id = ?1",
            [to_sql(user_id)],
            |r| r.get::<_, Option<Vec<u8>>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or_default())
}

/// Replaces the account's sealed secret; `public_key` must be the registered identity key, so
/// that a device still on an old identity cannot overwrite the secret of the new one.
pub(crate) fn put_sealed_secret(
    conn: &Connection,
    user_id: u64,
    public_key: &[u8],
    sealed: &[u8],
) -> Result<(), MlsError> {
    let key = key_of(public_key)?;
    let sealed = sealed_of(sealed)?.ok_or(MlsError::BadRequest("empty sealed secret"))?;
    let changed = conn.execute(
        "UPDATE identity_keys SET sealed_secret = ?3 WHERE user_id = ?1 AND public_key = ?2",
        params![to_sql(user_id), key.as_slice(), sealed],
    )?;
    if changed == 0 {
        return Err(MlsError::Conflict("not the account's identity key"));
    }
    Ok(())
}

/// Registers the account's first identity key with its sealed secret; the same key again is
/// accepted and changes nothing, another one is a `Conflict`.
pub(crate) fn register_identity(
    conn: &Connection,
    user_id: u64,
    public_key: &[u8],
    sealed: &[u8],
    now: i64,
) -> Result<(), MlsError> {
    let key = key_of(public_key)?;
    let sealed = sealed_of(sealed)?;
    match identity_key(conn, user_id)? {
        Some(existing) if existing == key => Ok(()),
        Some(_) => Err(MlsError::Conflict(
            "the account already has an identity key",
        )),
        None => {
            conn.execute(
                "INSERT INTO identity_keys (user_id, public_key, changed_at, sealed_secret)
                 VALUES (?1, ?2, ?3, ?4)",
                params![to_sql(user_id), key.as_slice(), now, sealed],
            )?;
            Ok(())
        }
    }
}

/// Replaces the account's identity key and sealed secret, and revokes its devices except `keep` (the device of
/// the session asking). Returns the `seq` of the identity change event, `None` if the key was
/// already this one or the account had none (then it is simply registered).
pub(crate) fn reset_identity(
    conn: &Connection,
    user_id: u64,
    public_key: &[u8],
    sealed: &[u8],
    keep: Option<u64>,
    now: i64,
) -> Result<Option<u64>, MlsError> {
    let key = key_of(public_key)?;
    let new_sealed = sealed_of(sealed)?;
    match identity_key(conn, user_id)? {
        None => {
            register_identity(conn, user_id, &key, sealed, now)?;
            return Ok(None);
        }
        Some(existing) if existing == key => return Ok(None),
        Some(_) => {}
    }
    conn.execute(
        "UPDATE identity_keys SET public_key = ?2, changed_at = ?3, sealed_secret = ?4
         WHERE user_id = ?1",
        params![to_sql(user_id), key.as_slice(), now, new_sealed],
    )?;
    conn.execute(
        "UPDATE devices SET revoked_at = ?3
         WHERE user_id = ?1 AND revoked_at IS NULL AND id IS NOT ?2",
        params![to_sql(user_id), keep.map(to_sql), now],
    )?;
    let seq = events::append(conn, 0, Kind::Identity, user_id, now)?;
    Ok(Some(seq))
}

fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, Vec<u8>, bool)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get::<_, Option<i64>>(3)?.is_some(),
    ))
}

/// The device whose MLS signature key is `key`, revoked or not.
pub(crate) fn device_by_key(conn: &Connection, key: &[u8]) -> Result<Option<DeviceRow>, MlsError> {
    let row = conn
        .query_row(
            "SELECT id, user_id, certificate, revoked_at FROM devices WHERE signature_key = ?1",
            [key],
            device_from_row,
        )
        .optional()?;
    row.map(|(id, user_id, certificate, revoked)| {
        Ok(DeviceRow {
            id: from_sql(id),
            user_id: from_sql(user_id),
            certificate: pb::DeviceCertificate::decode(certificate.as_slice())
                .map_err(|_| MlsError::Internal("invalid stored certificate".to_owned()))?,
            revoked,
        })
    })
    .transpose()
}

/// Whether the device exists and is not revoked.
pub(crate) fn device_active(conn: &Connection, device_id: u64) -> Result<bool, MlsError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM devices WHERE id = ?1 AND revoked_at IS NULL",
            [to_sql(device_id)],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Registers a device of `user_id`, or finds it again. The certificate must name the account
/// and verify with its identity key; a revoked device, or a key of another account, is
/// refused. A known device gets its certificate (it changes after `ResetIdentity`) and name
/// updated.
pub(crate) fn register_device(
    conn: &Connection,
    user_id: u64,
    certificate: &[u8],
    name: &str,
    now: i64,
) -> Result<BoundDevice, MlsError> {
    if name.chars().count() > MAX_DEVICE_NAME {
        return Err(MlsError::TooLarge);
    }
    let decoded = pb::DeviceCertificate::decode(certificate)
        .map_err(|_| MlsError::BadRequest("invalid certificate"))?;
    let identity = identity_key(conn, user_id)?.ok_or(MlsError::Forbidden)?;
    if decoded.user_id != user_id || !certificate_valid(&decoded, &identity) {
        return Err(MlsError::Forbidden);
    }
    let key = key_of(&decoded.device_key)?;
    let encoded = decoded.encode_to_vec();
    if let Some(existing) = device_by_key(conn, &key)? {
        if existing.revoked || existing.user_id != user_id {
            return Err(MlsError::Forbidden);
        }
        conn.execute(
            "UPDATE devices SET certificate = ?2, name = ?3 WHERE id = ?1",
            params![to_sql(existing.id), encoded, name],
        )?;
        return Ok(BoundDevice {
            id: existing.id,
            key,
        });
    }
    conn.execute(
        "INSERT INTO devices (user_id, name, signature_key, certificate, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![to_sql(user_id), name, key.as_slice(), encoded, now],
    )?;
    Ok(BoundDevice {
        id: from_sql(conn.last_insert_rowid()),
        key,
    })
}

/// The account's devices, oldest first; `current` marks the session's own.
pub(crate) fn list_devices(
    conn: &Connection,
    user_id: u64,
    current: Option<u64>,
) -> Result<Vec<pb::DeviceInfo>, MlsError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, created_at, revoked_at FROM devices WHERE user_id = ?1 ORDER BY id",
    )?;
    let devices = stmt
        .query_map([to_sql(user_id)], |r| {
            let id = from_sql(r.get(0)?);
            Ok(pb::DeviceInfo {
                device_id: id,
                name: r.get(1)?,
                created_at_ms: r.get(2)?,
                revoked_at_ms: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                current: Some(id) == current,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(devices)
}

/// Revokes one of the account's own devices; another account's device is `NotFound`.
/// Revoking a revoked device again changes nothing.
pub(crate) fn revoke_device(
    conn: &Connection,
    user_id: u64,
    device_id: u64,
    now: i64,
) -> Result<(), MlsError> {
    let owner: Option<i64> = conn
        .query_row(
            "SELECT user_id FROM devices WHERE id = ?1",
            [to_sql(device_id)],
            |r| r.get(0),
        )
        .optional()?;
    if owner.map(from_sql) != Some(user_id) {
        return Err(MlsError::NotFound);
    }
    conn.execute(
        "UPDATE devices SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![to_sql(device_id), now],
    )?;
    Ok(())
}

/// The identity keys of the accounts that have one.
pub(crate) fn identities(
    conn: &Connection,
    user_ids: &[u64],
) -> Result<Vec<pb::IdentityKey>, MlsError> {
    if user_ids.len() > MAX_IDENTITY_QUERY {
        return Err(MlsError::TooLarge);
    }
    let mut stmt =
        conn.prepare_cached("SELECT public_key, changed_at FROM identity_keys WHERE user_id = ?1")?;
    let mut keys = Vec::new();
    for &user_id in user_ids {
        let found = stmt
            .query_row([to_sql(user_id)], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((public_key, changed_at_ms)) = found {
            keys.push(pb::IdentityKey {
                user_id,
                public_key,
                changed_at_ms,
            });
        }
    }
    Ok(keys)
}
