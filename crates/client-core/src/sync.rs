//! Catch-up and the server's events (`03-protocol.md`, "Catch-up"): applied in `seq` order,
//! handshakes before the messages that follow them, so the device always holds the epoch of
//! the next application message.

use tracing::{debug, warn};
use vocal_e2e::{body_hash, decrypt_content};
use vocal_protocol::pb::{self, client_message::Body as Out, server_message::Body as In};

use crate::chat::{ChatBody, ChatState, LocalMessage, UnreadEntry, item, record_body};
use crate::connection::server_error;
use crate::{ClientError, ClientEvent};

impl ChatState {
    /// `Sync` from the last applied event until the server has no more; live events follow.
    pub(crate) async fn catch_up(&mut self) -> Result<(), ClientError> {
        loop {
            let reply = self
                .request(Out::Sync(pb::Sync {
                    after_seq: self.last_seq,
                }))
                .await?;
            let batch = match reply {
                In::SyncBatch(batch) => batch,
                In::Error(error) => return Err(server_error(error)),
                _ => return Err(ClientError::Unexpected("expected SyncBatch")),
            };
            for event in batch.events {
                self.apply_event(event).await?;
            }
            if batch.last_seq > self.last_seq {
                self.last_seq = batch.last_seq;
                self.dirty = true;
            }
            self.finish_batch().await?;
            if !batch.has_more {
                self.live = true;
                return Ok(());
            }
        }
    }

    /// One event of the log; one already applied is skipped.
    pub(crate) async fn apply_event(&mut self, event: pb::MessageEvent) -> Result<(), ClientError> {
        if event.seq <= self.last_seq {
            return Ok(());
        }
        match event.event {
            Some(pb::message_event::Event::Message(message)) => {
                self.apply_message(&message, event.seq).await?;
            }
            Some(pb::message_event::Event::Handshake(handshake)) => {
                self.apply_handshake(&handshake).await?;
            }
            Some(pb::message_event::Event::IdentityChange(change)) => {
                self.apply_identity_change(&change).await?;
            }
            None => {}
        }
        self.last_seq = event.seq;
        self.dirty = true;
        Ok(())
    }

    async fn apply_message(
        &mut self,
        message: &pb::ChatMessage,
        seq: u64,
    ) -> Result<(), ClientError> {
        let user_id = self.user_id()?;
        if message.deleted {
            self.forget_message(message.id)?;
            self.drop_unread(|e| e.message_id == message.id);
            self.emit(ClientEvent::ChatDeleted {
                channel_id: message.channel_id,
                message_id: message.id,
            })
            .await;
            return Ok(());
        }
        let known = self.message(message.id)?;
        let body = self.read_live(message, known.as_ref())?;
        if known.is_none()
            && message.author_id != user_id
            && seq > self.read.get(&message.channel_id).copied().unwrap_or(0)
            && !self.unread.iter().any(|e| e.message_id == message.id)
        {
            self.unread.push(UnreadEntry {
                channel_id: message.channel_id,
                message_id: message.id,
                seq,
                mention: message.mentions.contains(&user_id),
            });
            self.unread_changed.insert(message.channel_id);
        }
        self.emit(ClientEvent::Chat(item(message, seq, body))).await;
        Ok(())
    }

    /// A message from the log: from this device's record if it already read this version,
    /// else decrypted with the channel's group, then recorded and backed up.
    fn read_live(
        &mut self,
        message: &pb::ChatMessage,
        known: Option<&LocalMessage>,
    ) -> Result<ChatBody, ClientError> {
        let hash = body_hash(&message.ciphertext);
        if let Some(record) = known
            && record.body_hash == hash
            && record.author_id == message.author_id
        {
            return Ok(record_body(record));
        }
        if !self.device.has_group(message.channel_id) {
            return Ok(ChatBody::Unreadable);
        }
        let received = match self
            .device
            .decrypt(message.channel_id, &message.mls_message)
        {
            Ok(received) => received,
            Err(error) => {
                debug!(message_id = message.id, %error, "message not decryptable");
                return Ok(ChatBody::Unreadable);
            }
        };
        if received.sender.user_id != message.author_id || received.body_hash != hash {
            warn!(
                message_id = message.id,
                "message does not match its encrypted author or hash"
            );
            return Ok(ChatBody::Unreadable);
        }
        let Ok(content) = decrypt_content(&received.content_key, &message.ciphertext) else {
            warn!(message_id = message.id, "message body not decryptable");
            return Ok(ChatBody::Unreadable);
        };
        let record = LocalMessage {
            channel_id: message.channel_id,
            author_id: received.sender.user_id,
            author_device_key: received.sender.device_key.to_vec(),
            content_key: received.content_key.as_bytes().to_vec(),
            body_hash: hash.to_vec(),
            mentions: message.mentions.clone(),
            content: Some(content),
        };
        self.save_message(message.id, &record)?;
        self.queue_backup(message.id, &record)?;
        Ok(record_body(&record))
    }

    /// A commit or a proposal of a group this device is in. One it cannot apply leaves the
    /// group: the device joins it again by external commit.
    async fn apply_handshake(&mut self, handshake: &pb::MlsHandshake) -> Result<(), ClientError> {
        let channel_id = handshake.channel_id;
        if !self.device.has_group(channel_id) {
            return Ok(());
        }
        let applied = self
            .with_book(|device, book| device.apply_handshake(channel_id, &handshake.message, book))
            .await;
        match applied {
            Ok(changes) => {
                for change in changes {
                    self.emit(ClientEvent::Membership { channel_id, change })
                        .await;
                }
            }
            Err(ClientError::NotConnected | ClientError::ConnectionLost) => {
                return Err(ClientError::ConnectionLost);
            }
            Err(error) => {
                warn!(channel_id, %error, "handshake not applied, joining the group again");
                self.device.forget_group(channel_id)?;
                self.groups_dirty = true;
            }
        }
        Ok(())
    }

    /// Read positions from the server: they only move forward.
    pub(crate) fn apply_read_state(&mut self, read: &pb::ReadState) {
        for channel in &read.channels {
            let position = self.read.entry(channel.channel_id).or_insert(0);
            if channel.last_read_seq > *position {
                *position = channel.last_read_seq;
                self.unread_changed.insert(channel.channel_id);
            }
        }
        let read = &self.read;
        let before = self.unread.len();
        self.unread
            .retain(|e| e.seq > read.get(&e.channel_id).copied().unwrap_or(0));
        if self.unread.len() != before {
            self.dirty = true;
        }
    }

    fn drop_unread(&mut self, mut f: impl FnMut(&UnreadEntry) -> bool) {
        let mut changed = Vec::new();
        self.unread.retain(|e| {
            let drop = f(e);
            if drop {
                changed.push(e.channel_id);
            }
            !drop
        });
        if !changed.is_empty() {
            self.dirty = true;
            self.unread_changed.extend(changed);
        }
    }

    /// Reports the unread counts that changed.
    pub(crate) async fn report_unread(&mut self) {
        let changed = std::mem::take(&mut self.unread_changed);
        for channel_id in changed {
            if !self.channels.contains_key(&channel_id) {
                continue;
            }
            let (count, mentions) = self
                .unread
                .iter()
                .filter(|e| e.channel_id == channel_id)
                .fold((0u32, 0u32), |(count, mentions), e| {
                    (
                        count.saturating_add(1),
                        mentions.saturating_add(u32::from(e.mention)),
                    )
                });
            self.emit(ClientEvent::Unread {
                channel_id,
                count,
                mentions,
            })
            .await;
        }
    }
}
