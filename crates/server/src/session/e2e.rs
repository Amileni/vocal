//! Identity, device, MLS and key backup requests of an authenticated session
//! (`docs/spec/03-protocol.md`, identities and devices, MLS groups).

use rusqlite::Connection;
use tracing::{info, warn};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};

use super::{Shared, error_body, send_event};
use crate::accounts::now_ms;
use crate::channels::Access;
use crate::db::{Db, DbError};
use crate::devices::{self, BoundDevice};
use crate::mls::{self, MlsError};
use crate::{backups, events};

/// Whether [`respond`] handles this request.
pub(super) fn is_e2e(body: &In) -> bool {
    matches!(
        body,
        In::RegisterIdentity(_)
            | In::ResetIdentity(_)
            | In::RegisterDevice(_)
            | In::ListDevices(_)
            | In::RevokeDevice(_)
            | In::GetIdentities(_)
            | In::CreateGroup(_)
            | In::GetGroupInfo(_)
            | In::Commit(_)
            | In::PutKeyBackups(_)
            | In::GetSealedSecret(_)
            | In::PutSealedSecret(_)
    )
}

/// Runs `f` in a transaction, committed only if it succeeds.
pub(super) async fn transaction<T: Send + 'static>(
    db: &Db,
    f: impl FnOnce(&Connection) -> Result<T, MlsError> + Send + 'static,
) -> Result<T, MlsError> {
    db.call(move |conn| {
        let tx = conn.transaction()?;
        let result = f(&tx);
        if result.is_ok() {
            tx.commit()?;
        }
        Ok(result)
    })
    .await?
}

/// The session's device, still registered and not revoked; MLS requests need one.
fn active_device(conn: &Connection, device: Option<BoundDevice>) -> Result<BoundDevice, MlsError> {
    match device {
        Some(device) if devices::device_active(conn, device.id)? => Ok(device),
        _ => Err(MlsError::Forbidden),
    }
}

/// Handles a request. `None`: the reply was queued after the events it caused.
pub(super) async fn respond(
    body: In,
    request_id: u64,
    session: u32,
    shared: &Shared,
) -> Option<Out> {
    let Some((user_id, access, device)) = shared.e2e_viewer(session) else {
        return Some(error_body(pb::ErrorCode::Internal, "internal error"));
    };
    let result = handle(body, request_id, session, shared, user_id, access, device).await;
    result.unwrap_or_else(|error| Some(error_reply(&error)))
}

async fn handle(
    body: In,
    request_id: u64,
    session: u32,
    shared: &Shared,
    user_id: u64,
    access: Access,
    device: Option<BoundDevice>,
) -> Result<Option<Out>, MlsError> {
    let ok = Some(Out::Ok(pb::Ok {}));
    match body {
        In::RegisterIdentity(register) => {
            transaction(&shared.db, move |conn| {
                devices::register_identity(
                    conn,
                    user_id,
                    &register.public_key,
                    &register.sealed_secret,
                    now_ms(),
                )
            })
            .await?;
            Ok(ok)
        }
        In::ResetIdentity(reset) => {
            let keep = device.map(|d| d.id);
            let sender = shared.sender.clone();
            let _order = shared.chat_order.lock().await;
            let events = transaction(&shared.db, move |conn| {
                let now = now_ms();
                let Some(seq) = devices::reset_identity(
                    conn,
                    user_id,
                    &reset.public_key,
                    &reset.sealed_secret,
                    keep,
                    now,
                )?
                else {
                    return Ok(Vec::new());
                };
                let change = identity_event(conn, seq, user_id)?;
                let mut events = vec![change];
                events.extend(mls::propose_removals(conn, &sender, now)?);
                Ok(events)
            })
            .await?;
            if !events.is_empty() {
                info!(user_id, "identity key reset");
                shared.unbind_devices(user_id, |id| Some(id) != keep);
            }
            shared.broadcast_events(&events);
            shared.queue_reply(session, request_id, Out::Ok(pb::Ok {}));
            Ok(None)
        }
        In::GetSealedSecret(_) => {
            let sealed_secret = transaction(&shared.db, move |conn| {
                devices::sealed_secret(conn, user_id)
            })
            .await?;
            Ok(Some(Out::SealedSecret(pb::SealedSecret { sealed_secret })))
        }
        In::PutSealedSecret(put) => {
            transaction(&shared.db, move |conn| {
                devices::put_sealed_secret(conn, user_id, &put.public_key, &put.sealed_secret)
            })
            .await?;
            info!(user_id, "chat password set");
            Ok(ok)
        }
        In::RegisterDevice(register) => {
            let bound = transaction(&shared.db, move |conn| {
                devices::register_device(
                    conn,
                    user_id,
                    &register.certificate,
                    &register.name,
                    now_ms(),
                )
            })
            .await?;
            shared.bind_device(session, bound);
            Ok(Some(Out::DeviceRegistered(pb::DeviceRegistered {
                device_id: bound.id,
            })))
        }
        In::ListDevices(_) => {
            let current = device.map(|d| d.id);
            let list = transaction(&shared.db, move |conn| {
                devices::list_devices(conn, user_id, current)
            })
            .await?;
            Ok(Some(Out::DeviceList(pb::DeviceList { devices: list })))
        }
        In::RevokeDevice(revoke) => {
            let sender = shared.sender.clone();
            let device_id = revoke.device_id;
            let _order = shared.chat_order.lock().await;
            let events = transaction(&shared.db, move |conn| {
                let now = now_ms();
                devices::revoke_device(conn, user_id, device_id, now)?;
                mls::propose_removals(conn, &sender, now)
            })
            .await?;
            info!(user_id, device_id, "device revoked");
            shared.unbind_devices(user_id, |id| id == device_id);
            shared.broadcast_events(&events);
            shared.queue_reply(session, request_id, Out::Ok(pb::Ok {}));
            Ok(None)
        }
        In::GetIdentities(get) => {
            let identities = transaction(&shared.db, move |conn| {
                devices::identities(conn, &get.user_ids)
            })
            .await?;
            Ok(Some(Out::Identities(pb::Identities { identities })))
        }
        In::CreateGroup(create) => {
            let channel = create.channel_id;
            if !access.can_see(channel) {
                return Err(MlsError::NotFound);
            }
            let sender = shared.sender.clone();
            let _order = shared.chat_order.lock().await;
            transaction(&shared.db, move |conn| {
                let device = active_device(conn, device)?;
                mls::create_group(conn, &sender, channel, device, &create.group_info)
            })
            .await?;
            Ok(ok)
        }
        In::GetGroupInfo(get) => {
            let channel = get.channel_id;
            if !access.can_see(channel) {
                return Err(MlsError::NotFound);
            }
            let info = transaction(&shared.db, move |conn| {
                active_device(conn, device)?;
                mls::group_info(conn, channel)
            })
            .await?;
            Ok(Some(Out::GroupInfo(info)))
        }
        In::Commit(commit) => {
            if !access.can_see(commit.channel_id) {
                return Err(MlsError::NotFound);
            }
            let sender = shared.sender.clone();
            let _order = shared.chat_order.lock().await;
            let events = transaction(&shared.db, move |conn| {
                let device = active_device(conn, device)?;
                mls::commit(conn, &sender, commit, device, now_ms())
            })
            .await?;
            shared.broadcast_events(&events);
            shared.queue_reply(session, request_id, Out::Ok(pb::Ok {}));
            Ok(None)
        }
        In::PutKeyBackups(put) => {
            transaction(&shared.db, move |conn| {
                backups::put(conn, user_id, &put.backups, &access)
            })
            .await?;
            Ok(ok)
        }
        _ => Err(MlsError::BadRequest("not supported")),
    }
}

fn identity_event(conn: &Connection, seq: u64, user_id: u64) -> Result<pb::MessageEvent, MlsError> {
    let (public_key, changed_at_ms) = conn.query_row(
        "SELECT public_key, changed_at FROM identity_keys WHERE user_id = ?1",
        [events::to_sql(user_id)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(pb::MessageEvent {
        seq,
        event: Some(pb::message_event::Event::IdentityChange(
            pb::IdentityChange {
                user_id,
                public_key,
                changed_at_ms,
            },
        )),
    })
}

fn error_reply(error: &MlsError) -> Out {
    match error {
        MlsError::NotFound => {
            error_body(pb::ErrorCode::NotFound, "unknown channel, group or device")
        }
        MlsError::Forbidden => error_body(pb::ErrorCode::Forbidden, "not allowed"),
        MlsError::Conflict(reason) => error_body(pb::ErrorCode::Conflict, reason),
        MlsError::BadRequest(reason) => error_body(pb::ErrorCode::BadRequest, reason),
        MlsError::TooLarge => error_body(pb::ErrorCode::TooLarge, "payload too large"),
        MlsError::Internal(_) | MlsError::Db(_) => {
            warn!(%error, "end-to-end request failed");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    }
}

impl Shared {
    /// The session's user, permissions and device.
    pub(super) fn e2e_viewer(&self, session: u32) -> Option<(u64, Access, Option<BoundDevice>)> {
        self.state()
            .members
            .get(&session)
            .map(|m| (m.user_id, m.access.clone(), m.device))
    }

    fn bind_device(&self, session: u32, device: BoundDevice) {
        if let Some(member) = self.state().members.get_mut(&session) {
            member.device = Some(device);
        }
    }

    /// Unbinds the devices of `user_id` that `revoked` selects from their sessions.
    fn unbind_devices(&self, user_id: u64, revoked: impl Fn(u64) -> bool) {
        for member in self.state().members.values_mut() {
            if member.user_id == user_id && member.device.is_some_and(|d| revoked(d.id)) {
                member.device = None;
            }
        }
    }

    /// Queues a reply behind the events already queued for the session.
    pub(super) fn queue_reply(&self, session: u32, request_id: u64, body: Out) {
        let state = self.state();
        if let Some(member) = state.members.get(&session) {
            let msg = pb::ServerMessage {
                request_id,
                body: Some(body),
            };
            send_event(session, member, msg);
        }
    }

    /// Queues events, in order, for every live session that can see their channel (every
    /// live session for an identity change).
    pub(super) fn broadcast_events(&self, events: &[pb::MessageEvent]) {
        if events.is_empty() {
            return;
        }
        let state = self.state();
        for event in events {
            let channel = super::chat::event_channel(event);
            for (&id, member) in &state.members {
                if member.live && channel.is_none_or(|c| member.access.can_see(c)) {
                    let msg = pb::ServerMessage {
                        request_id: 0,
                        body: Some(Out::MessageEvent(event.clone())),
                    };
                    send_event(id, member, msg);
                }
            }
        }
    }

    /// Proposes the removals every group needs now and sends them to the live sessions.
    pub(crate) async fn propose_removals(&self) -> Result<(), DbError> {
        let sender = self.sender.clone();
        let _order = self.chat_order.lock().await;
        let events = transaction(&self.db, move |conn| {
            mls::propose_removals(conn, &sender, now_ms())
        })
        .await;
        match events {
            Ok(events) => {
                self.broadcast_events(&events);
                Ok(())
            }
            Err(MlsError::Db(error)) => Err(error),
            Err(error) => {
                warn!(%error, "cannot propose MLS removals");
                Ok(())
            }
        }
    }
}
