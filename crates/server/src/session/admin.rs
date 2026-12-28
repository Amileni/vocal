//! Administration of channels: creation, settings, deletion. Needs `MANAGE_CHANNELS`.

use rusqlite::Connection;
use tracing::{info, warn};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::perm::MANAGE_CHANNELS;

use super::{Shared, error_body};
use crate::channels::{self, ChannelError};
use crate::perm;

pub(super) fn is_admin(body: &In) -> bool {
    matches!(
        body,
        In::CreateChannel(_) | In::UpdateChannel(_) | In::DeleteChannel(_)
    )
}

/// Why a request is refused.
enum Refusal {
    Forbidden,
    UnknownProfile,
    Channel(ChannelError),
}

impl<E: Into<ChannelError>> From<E> for Refusal {
    fn from(error: E) -> Self {
        Refusal::Channel(error.into())
    }
}

/// Changes the channels, then gives every session the new list.
pub(super) async fn respond(body: In, session: u32, shared: &Shared) -> Out {
    let Some(user_id) = shared.user_id(session) else {
        return error_body(pb::ErrorCode::Internal, "internal error");
    };
    let changed = {
        // No message or handshake is accepted for a channel while it is deleted.
        let _order = shared.chat_order.lock().await;
        shared
            .db
            .call(move |conn| Ok(change(conn, user_id, &body)))
            .await
    };
    let refusal = match changed {
        Ok(Ok(())) => {
            info!(user_id, "channels changed");
            return match shared.reload_permissions().await {
                Ok(()) => Out::Ok(pb::Ok {}),
                Err(error) => internal(&error),
            };
        }
        Ok(Err(refusal)) => refusal,
        Err(error) => return internal(&error),
    };
    match refusal {
        Refusal::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
        Refusal::UnknownProfile => error_body(pb::ErrorCode::BadRequest, "unknown audio profile"),
        Refusal::Channel(ChannelError::Db(error)) => internal(&error),
        Refusal::Channel(
            error @ (ChannelError::InvalidName
            | ChannelError::InvalidBitrate
            | ChannelError::TooDeep),
        ) => error_body(pb::ErrorCode::BadRequest, &error.to_string()),
        Refusal::Channel(ChannelError::NotFound(_)) => {
            error_body(pb::ErrorCode::NotFound, "unknown channel")
        }
    }
}

fn internal(error: &dyn std::fmt::Display) -> Out {
    warn!(%error, "cannot change the channels");
    error_body(pb::ErrorCode::Internal, "internal error")
}

fn change(conn: &Connection, user_id: u64, body: &In) -> Result<(), Refusal> {
    if perm::user_permissions(conn, user_id, None)? & MANAGE_CHANNELS == 0 {
        return Err(Refusal::Forbidden);
    }
    let profile = |value| pb::AudioProfile::try_from(value).map_err(|_| Refusal::UnknownProfile);
    match body {
        In::CreateChannel(c) => {
            channels::add(
                conn,
                &c.name,
                c.parent_id,
                profile(c.profile)?,
                c.bitrate_kbps,
            )?;
        }
        In::UpdateChannel(c) => channels::update(
            conn,
            c.channel_id,
            &c.name,
            profile(c.profile)?,
            c.bitrate_kbps,
        )?,
        In::DeleteChannel(c) => channels::remove(conn, c.channel_id)?,
        _ => {}
    }
    Ok(())
}
