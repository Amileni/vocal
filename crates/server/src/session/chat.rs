//! Chat requests of an authenticated session (`docs/spec/03-protocol.md`, chat and catch-up).

use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;
use tracing::warn;
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::perm::{ATTACH_FILES, SEND_MESSAGES};

use super::{Shared, error_body, send_event};
use crate::chat::{ChatError, Check, NewMessage, Payload};
use crate::devices::{self, BoundDevice};
use crate::mls;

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
    let Some((user_id, access, device)) = shared.e2e_viewer(session) else {
        return Some(error_body(pb::ErrorCode::Internal, "internal error"));
    };
    let result = match body {
        In::SendMessage(send) => {
            let channel = send.channel_id;
            if !access.can_see(channel) {
                Err(ChatError::NotFound)
            } else if !may_send(access.in_channel(channel), !send.file_ids.is_empty()) {
                Err(ChatError::Forbidden)
            } else if let Some(device) = device {
                let check = mls_check(device, send.mls_message.clone());
                let message = NewMessage {
                    channel_id: channel,
                    author_device_id: device.id,
                    reply_to: send.reply_to,
                    mentions: send.mentions,
                    mls_message: send.mls_message,
                    ciphertext: send.ciphertext,
                    file_ids: send.file_ids,
                };
                let _order = shared.chat_order.lock().await;
                shared
                    .chat
                    .send_checked(user_id, message, check)
                    .await
                    .map(|event| shared.publish(session, request_id, event))
            } else {
                Err(ChatError::Forbidden)
            }
        }
        In::EditMessage(edit) => match device {
            Some(device) => {
                let check = mls_check(device, edit.mls_message.clone());
                let payload = Payload {
                    mls_message: edit.mls_message,
                    ciphertext: edit.ciphertext,
                    mentions: edit.mentions,
                };
                let _order = shared.chat_order.lock().await;
                shared
                    .chat
                    .edit_checked(user_id, edit.message_id, payload, access, check)
                    .await
                    .map(|event| shared.publish(session, request_id, event))
            }
            None => Err(ChatError::Forbidden),
        },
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

/// The MLS checks of a message sent or edited by `device`: the device is still active and
/// the message fits the channel's group (`crate::mls::check_application`).
fn mls_check(device: BoundDevice, mls_message: Vec<u8>) -> Check {
    Box::new(move |conn, channel| {
        if !devices::device_active(conn, device.id)? {
            return Err(ChatError::Forbidden);
        }
        mls::check_application(conn, channel, &mls_message)?;
        Ok(())
    })
}

/// The channel of an event; `None` for an identity change, seen by every account.
pub(super) fn event_channel(event: &pb::MessageEvent) -> Option<u64> {
    match &event.event {
        Some(pb::message_event::Event::Message(message)) => Some(message.channel_id),
        Some(pb::message_event::Event::Handshake(handshake)) => Some(handshake.channel_id),
        _ => None,
    }
}

fn error_reply(error: &ChatError) -> Out {
    match error {
        ChatError::NotFound => error_body(pb::ErrorCode::NotFound, "unknown channel or message"),
        ChatError::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
        ChatError::TooLarge => error_body(pb::ErrorCode::TooLarge, "payload too large"),
        ChatError::BadRequest(reason) => error_body(pb::ErrorCode::BadRequest, reason),
        ChatError::Conflict(reason) => error_body(pb::ErrorCode::Conflict, reason),
        ChatError::Internal(_) | ChatError::Db(_) => {
            warn!(%error, "chat request failed");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    }
}

impl Shared {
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
        let channel = event_channel(&event);
        let state = self.state();
        for (&id, member) in &state.members {
            let request_id = if id == origin {
                request_id
            } else if member.live && channel.is_none_or(|c| member.access.can_see(c)) {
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

/// Sending needs SEND_MESSAGES, and ATTACH_FILES as well when the message refers to files.
fn may_send(bits: u32, with_files: bool) -> bool {
    bits & SEND_MESSAGES != 0 && (!with_files || bits & ATTACH_FILES != 0)
}
