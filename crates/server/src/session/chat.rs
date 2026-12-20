//! Chat requests of an authenticated session (`docs/spec/03-protocol.md`, chat and catch-up).

use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;
use tracing::warn;
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::perm::SEND_MESSAGES;

use super::{Shared, error_body, send_event};
use crate::channels::Access;
use crate::chat::{ChatError, NewMessage, Payload};

/// One `Typing` per channel and session in this interval; the others are dropped.
const TYPING_INTERVAL: Duration = Duration::from_secs(2);

/// When this session last relayed `Typing`, per channel.
#[derive(Debug, Default)]
pub(super) struct TypingLimit {
    last: HashMap<u64, Instant>,
}

impl TypingLimit {
    fn allow(&mut self, channel: u64, now: Instant) -> bool {
        // Only visible channels get here, so the map stays as small as the channel list.
        match self.last.get(&channel) {
            Some(&last) if now.saturating_duration_since(last) < TYPING_INTERVAL => false,
            _ => {
                self.last.insert(channel, now);
                true
            }
        }
    }
}

/// Whether [`respond`] handles this request.
pub(super) fn is_chat(body: &In) -> bool {
    matches!(
        body,
        In::SendMessage(_)
            | In::EditMessage(_)
            | In::DeleteMessage(_)
            | In::Sync(_)
            | In::GetHistory(_)
            | In::Typing(_)
            | In::MarkRead(_)
            | In::GetReadState(_)
    )
}

/// Handles a chat request. `None`: nothing to send now, either because the reply was queued
/// with the event it carries (so that it keeps its place in `seq` order) or because the
/// request has no reply (`Typing`).
pub(super) async fn respond(
    body: In,
    request_id: u64,
    session: u32,
    shared: &Shared,
    typing: &mut TypingLimit,
) -> Option<Out> {
    let Some((user_id, access)) = shared.viewer(session) else {
        return Some(error_body(pb::ErrorCode::Internal, "internal error"));
    };
    let result = match body {
        In::SendMessage(send) => {
            let channel = send.channel_id;
            if !access.can_see(channel) {
                Err(ChatError::NotFound)
            } else if access.in_channel(channel) & SEND_MESSAGES == 0 {
                Err(ChatError::Forbidden)
            } else if !send.file_ids.is_empty() {
                // Files come with the transfers (T3.7).
                Err(ChatError::BadRequest("files are not supported yet"))
            } else {
                let message = NewMessage {
                    channel_id: channel,
                    // Set from the session's device once devices exist (T3.5).
                    author_device_id: 0,
                    reply_to: send.reply_to,
                    mentions: send.mentions,
                    mls_message: send.mls_message,
                    ciphertext: send.ciphertext,
                };
                let _order = shared.chat_order.lock().await;
                shared
                    .chat
                    .send(user_id, message)
                    .await
                    .map(|event| shared.publish(session, request_id, event))
            }
        }
        In::EditMessage(edit) => {
            let payload = Payload {
                mls_message: edit.mls_message,
                ciphertext: edit.ciphertext,
                mentions: edit.mentions,
            };
            let _order = shared.chat_order.lock().await;
            shared
                .chat
                .edit(user_id, edit.message_id, payload, access)
                .await
                .map(|event| shared.publish(session, request_id, event))
        }
        In::DeleteMessage(delete) => {
            let _order = shared.chat_order.lock().await;
            shared
                .chat
                .delete(user_id, delete.message_id, access)
                .await
                .map(|event| shared.publish(session, request_id, event))
        }
        In::Sync(sync) => {
            // Under the chat lock: no event is written between this batch and the switch to
            // live events, so the session misses none and gets none twice.
            let _order = shared.chat_order.lock().await;
            shared
                .chat
                .events_after(user_id, sync.after_seq, access.visible())
                .await
                .map(|batch| {
                    if !batch.has_more {
                        shared.set_live(session);
                    }
                    Some(Out::SyncBatch(batch))
                })
        }
        In::GetHistory(get) => {
            if access.can_see(get.channel_id) {
                shared
                    .chat
                    .history(user_id, get.channel_id, get.before_message_id, get.limit)
                    .await
                    .map(|history| Some(Out::History(history)))
            } else {
                Err(ChatError::NotFound)
            }
        }
        In::Typing(typing_in) => {
            let channel = typing_in.channel_id;
            let allowed = access.can_see(channel)
                && access.in_channel(channel) & SEND_MESSAGES != 0
                && typing.allow(channel, Instant::now());
            if allowed {
                shared.typing(user_id, channel);
            }
            Ok(None)
        }
        In::MarkRead(mark) => {
            let channel = mark.channel_id;
            if access.can_see(channel) {
                shared
                    .chat
                    .mark_read(user_id, channel, mark.last_read_seq)
                    .await
                    .map(|seq| {
                        shared.push_read_state(session, user_id, channel, seq);
                        Some(Out::Ok(pb::Ok {}))
                    })
            } else {
                Err(ChatError::NotFound)
            }
        }
        In::GetReadState(_) => shared
            .chat
            .read_state(user_id, access.visible())
            .await
            .map(|channels| Some(Out::ReadState(pb::ReadState { channels }))),
        _ => Err(ChatError::BadRequest("not supported")),
    };
    result.unwrap_or_else(|error| Some(error_reply(&error)))
}

fn error_reply(error: &ChatError) -> Out {
    match error {
        ChatError::NotFound => error_body(pb::ErrorCode::NotFound, "unknown channel or message"),
        ChatError::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
        ChatError::TooLarge => error_body(pb::ErrorCode::TooLarge, "payload too large"),
        ChatError::BadRequest(reason) => error_body(pb::ErrorCode::BadRequest, reason),
        ChatError::Db(db) => {
            warn!(error = %db, "chat request failed");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    }
}

impl Shared {
    /// The session's user and permissions.
    fn viewer(&self, session: u32) -> Option<(u64, Access)> {
        self.state()
            .members
            .get(&session)
            .map(|m| (m.user_id, m.access.clone()))
    }

    /// From now on the session gets live chat events.
    fn set_live(&self, session: u32) {
        if let Some(member) = self.state().members.get_mut(&session) {
            member.live = true;
        }
    }

    /// Queues a chat event for every session that can see its channel and has caught up: the
    /// session that made the change gets it as the reply to `request_id`, the others as an
    /// event.
    /// Returns `None`: the reply is already queued.
    fn publish(&self, origin: u32, request_id: u64, event: pb::MessageEvent) -> Option<Out> {
        let channel = match &event.event {
            Some(pb::message_event::Event::Message(message)) => message.channel_id,
            _ => 0,
        };
        let state = self.state();
        for (&id, member) in &state.members {
            let request_id = if id == origin {
                request_id
            } else if member.live && member.access.can_see(channel) {
                0
            } else {
                continue;
            };
            let msg = pb::ServerMessage {
                request_id,
                body: Some(Out::MessageEvent(event.clone())),
            };
            send_event(id, member, msg);
        }
        None
    }

    /// Relays a typing indicator to the channel's viewers, except the typist's own sessions.
    fn typing(&self, user_id: u64, channel: u64) {
        let msg = pb::ServerMessage {
            request_id: 0,
            body: Some(Out::TypingEvent(pb::TypingEvent {
                channel_id: channel,
                user_id,
            })),
        };
        let state = self.state();
        for (&id, member) in &state.members {
            if member.user_id != user_id && member.access.can_see(channel) {
                send_event(id, member, msg.clone());
            }
        }
    }

    /// Tells the user's other sessions its new read position in a channel.
    fn push_read_state(&self, origin: u32, user_id: u64, channel: u64, seq: u64) {
        let msg = pb::ServerMessage {
            request_id: 0,
            body: Some(Out::ReadState(pb::ReadState {
                channels: vec![pb::ChannelRead {
                    channel_id: channel,
                    last_read_seq: seq,
                }],
            })),
        };
        let state = self.state();
        for (&id, member) in &state.members {
            if id != origin && member.user_id == user_id {
                send_event(id, member, msg.clone());
            }
        }
    }
}
