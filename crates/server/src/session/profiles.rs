//! Profile requests of an authenticated session (`docs/spec/03-protocol.md`, profiles).

use std::time::Instant;

use tracing::{info, warn};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};

use super::{Shared, error_body};
use crate::profiles::{self, Change, Profile, ProfileError};

/// Whether [`respond`] handles this request.
pub(super) fn is_profile(body: &In) -> bool {
    matches!(
        body,
        In::SetProfile(_) | In::GetProfiles(_) | In::GetAvatar(_) | In::ListMembers(_)
    )
}

pub(super) async fn respond(body: In, session: u32, shared: &Shared) -> Out {
    let reply = match body {
        In::SetProfile(request) => set(request, session, shared).await,
        In::GetProfiles(request) => get(request, shared).await,
        In::GetAvatar(request) => avatar(request, shared).await,
        In::ListMembers(request) => members(request, session, shared).await,
        _ => Err(ProfileError::BadRequest("not supported")),
    };
    reply.unwrap_or_else(|error| match error {
        ProfileError::BadRequest(reason) => error_body(pb::ErrorCode::BadRequest, reason),
        ProfileError::TooLarge => error_body(pb::ErrorCode::TooLarge, &error.to_string()),
        ProfileError::Db(error) => {
            warn!(%error, "cannot handle a profile request");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    })
}

async fn set(request: pb::SetProfile, session: u32, shared: &Shared) -> Result<Out, ProfileError> {
    let change = Change::check(request)?;
    let Some(user_id) = shared.user_id(session) else {
        return Ok(error_body(pb::ErrorCode::Internal, "internal error"));
    };
    if !shared.profile_limiter().allow(user_id, Instant::now()) {
        return Ok(error_body(
            pb::ErrorCode::RateLimited,
            "too many profile changes, try again in a minute",
        ));
    }
    // The change stored last is also the last one shown.
    let _order = shared.profile_order.lock().await;
    let profile = shared
        .db
        .call(move |conn| Ok(profiles::apply(conn, user_id, &change)))
        .await??;
    shared.show_profile(user_id, &profile);
    info!(user_id, "profile changed");
    Ok(Out::Ok(pb::Ok {}))
}

async fn get(request: pb::GetProfiles, shared: &Shared) -> Result<Out, ProfileError> {
    let profiles = shared
        .db
        .call(move |conn| Ok(profiles::list(conn, &request.user_ids)))
        .await??;
    Ok(Out::Profiles(pb::Profiles { profiles }))
}

async fn avatar(request: pb::GetAvatar, shared: &Shared) -> Result<Out, ProfileError> {
    let found = shared
        .db
        .call(move |conn| Ok(profiles::avatar(conn, &request.hash)))
        .await??;
    Ok(match found {
        Some(data) => Out::Avatar(pb::Avatar { data }),
        None => error_body(pb::ErrorCode::NotFound, "unknown picture"),
    })
}

async fn members(
    request: pb::ListMembers,
    session: u32,
    shared: &Shared,
) -> Result<Out, ProfileError> {
    let channel_id = request.channel_id;
    let visible = shared
        .state()
        .members
        .get(&session)
        .is_some_and(|m| m.access.can_see(channel_id));
    if !visible {
        return Ok(error_body(pb::ErrorCode::NotFound, "unknown channel"));
    }
    let profiles = shared
        .db
        .call(move |conn| profiles::of_channel(conn, channel_id))
        .await?;
    Ok(Out::Profiles(pb::Profiles { profiles }))
}

impl Shared {
    /// Gives a new profile to every session of the account and tells everyone. A login that
    /// read the profile before this change reads it again, like after a reload.
    fn show_profile(&self, user_id: u64, profile: &Profile) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.generation = state.generation.wrapping_add(1);
        let mut changed = Vec::new();
        for (&id, member) in &mut state.members {
            if member.user_id == user_id {
                member.profile = profile.clone();
                changed.push(id);
            }
        }
        for id in changed {
            state.announce(id);
        }
    }
}
