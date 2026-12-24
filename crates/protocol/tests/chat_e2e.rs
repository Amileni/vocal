//! Phase 3 contract: chat, end-to-end encryption and typing messages (T3.1).
//!
//! Every new message kind goes through a frame and comes back unchanged.

#![allow(clippy::unwrap_used)]

use prost::Message;
use vocal_protocol::{FrameDecoder, encode_frame, pb};

fn round_trip_client(body: pb::client_message::Body) {
    let original = pb::ClientMessage {
        request_id: 42,
        body: Some(body),
    };
    let mut out = Vec::new();
    encode_frame(&original, &mut out).unwrap();
    let mut decoder = FrameDecoder::default();
    decoder.push(&out);
    let decoded: pb::ClientMessage = decoder.next().unwrap().unwrap();
    assert_eq!(decoded, original);
}

fn round_trip_server(body: pb::server_message::Body) {
    let original = pb::ServerMessage {
        request_id: 0,
        body: Some(body),
    };
    let mut out = Vec::new();
    encode_frame(&original, &mut out).unwrap();
    let mut decoder = FrameDecoder::default();
    decoder.push(&out);
    let decoded: pb::ServerMessage = decoder.next().unwrap().unwrap();
    assert_eq!(decoded, original);
}

fn chat_message() -> pb::ChatMessage {
    pb::ChatMessage {
        id: 9,
        channel_id: 1,
        author_id: 3,
        reply_to: 8,
        created_at_ms: 1_000,
        edited_at_ms: 2_000,
        deleted: false,
        mls_message: vec![1, 2, 3],
        ciphertext: vec![4, 5, 6],
        mentions: vec![4, 5],
        file_ids: vec![11, 12],
        key_backup: vec![7; 60],
        author_device_id: 2,
    }
}

#[test]
fn chat_client_messages_round_trip() {
    use pb::client_message::Body;
    round_trip_client(Body::SendMessage(pb::SendMessage {
        channel_id: 1,
        reply_to: 8,
        file_ids: vec![11, 12],
        mls_message: vec![1; 40],
        ciphertext: vec![2; 80],
        mentions: vec![4],
    }));
    round_trip_client(Body::EditMessage(pb::EditMessage {
        message_id: 9,
        mls_message: vec![1; 40],
        ciphertext: vec![2; 80],
        mentions: vec![5],
    }));
    round_trip_client(Body::DeleteMessage(pb::DeleteMessage { message_id: 9 }));
    round_trip_client(Body::Sync(pb::Sync { after_seq: 500 }));
    round_trip_client(Body::GetHistory(pb::GetHistory {
        channel_id: 1,
        before_message_id: 100,
        limit: 50,
    }));
    round_trip_client(Body::Typing(pb::Typing { channel_id: 1 }));
}

#[test]
fn chat_server_messages_round_trip() {
    use pb::server_message::Body;
    round_trip_server(Body::MessageEvent(pb::MessageEvent {
        seq: 77,
        event: Some(pb::message_event::Event::Message(chat_message())),
    }));
    round_trip_server(Body::SyncBatch(pb::SyncBatch {
        events: vec![
            pb::MessageEvent {
                seq: 1,
                event: Some(pb::message_event::Event::Handshake(pb::MlsHandshake {
                    channel_id: 1,
                    epoch: 4,
                    message: vec![9; 100],
                })),
            },
            pb::MessageEvent {
                seq: 2,
                event: Some(pb::message_event::Event::IdentityChange(
                    pb::IdentityChange {
                        user_id: 3,
                        public_key: vec![1; 32],
                        changed_at_ms: 5,
                    },
                )),
            },
        ],
        has_more: true,
        last_seq: 2,
    }));
    round_trip_server(Body::History(pb::History {
        messages: vec![chat_message()],
        has_more: false,
    }));
    round_trip_server(Body::TypingEvent(pb::TypingEvent {
        channel_id: 1,
        user_id: 3,
    }));
}

#[test]
fn identity_and_device_messages_round_trip() {
    use pb::client_message::Body as C;
    use pb::server_message::Body as S;
    round_trip_client(C::RegisterIdentity(pb::RegisterIdentity {
        public_key: vec![1; 32],
        sealed_secret: vec![3; 77],
    }));
    round_trip_client(C::ResetIdentity(pb::ResetIdentity {
        public_key: vec![2; 32],
        sealed_secret: vec![3; 77],
    }));
    round_trip_client(C::GetSealedSecret(pb::GetSealedSecret {}));
    round_trip_client(C::PutSealedSecret(pb::PutSealedSecret {
        public_key: vec![2; 32],
        sealed_secret: vec![3; 77],
    }));
    round_trip_server(S::SealedSecret(pb::SealedSecret {
        sealed_secret: vec![3; 77],
    }));
    round_trip_client(C::RegisterDevice(pb::RegisterDevice {
        certificate: pb::DeviceCertificate {
            user_id: 3,
            device_key: vec![3; 32],
            signature: vec![4; 64],
        }
        .encode_to_vec(),
        name: "Desktop".to_owned(),
    }));
    round_trip_client(C::ListDevices(pb::ListDevices {}));
    round_trip_client(C::RevokeDevice(pb::RevokeDevice { device_id: 2 }));
    round_trip_client(C::GetIdentities(pb::GetIdentities {
        user_ids: vec![3, 4],
    }));
    round_trip_server(S::DeviceRegistered(pb::DeviceRegistered { device_id: 2 }));
    round_trip_server(S::DeviceList(pb::DeviceList {
        devices: vec![pb::DeviceInfo {
            device_id: 2,
            name: "Desktop".to_owned(),
            created_at_ms: 1,
            revoked_at_ms: 0,
            current: true,
        }],
    }));
    round_trip_server(S::Identities(pb::Identities {
        identities: vec![pb::IdentityKey {
            user_id: 3,
            public_key: vec![1; 32],
            changed_at_ms: 1,
        }],
    }));
}

#[test]
fn mls_group_messages_round_trip() {
    use pb::client_message::Body as C;
    use pb::server_message::Body as S;
    round_trip_client(C::CreateGroup(pb::CreateGroup {
        channel_id: 1,
        group_info: vec![5; 300],
    }));
    round_trip_client(C::GetGroupInfo(pb::GetGroupInfo { channel_id: 1 }));
    round_trip_client(C::Commit(pb::Commit {
        channel_id: 1,
        epoch: 3,
        commit: vec![6; 200],
        group_info: vec![5; 300],
    }));
    round_trip_server(S::GroupInfo(pb::GroupInfo {
        channel_id: 1,
        epoch: 4,
        group_info: vec![5; 300],
    }));
}

#[test]
fn backup_and_read_state_messages_round_trip() {
    use pb::client_message::Body as C;
    use pb::server_message::Body as S;
    round_trip_client(C::PutKeyBackups(pb::PutKeyBackups {
        backups: vec![pb::KeyBackup {
            message_id: 9,
            encrypted_key: vec![7; 60],
        }],
    }));
    round_trip_client(C::MarkRead(pb::MarkRead {
        channel_id: 1,
        last_read_seq: 77,
    }));
    round_trip_client(C::GetReadState(pb::GetReadState {}));
    round_trip_server(S::ReadState(pb::ReadState {
        channels: vec![pb::ChannelRead {
            channel_id: 1,
            last_read_seq: 77,
        }],
    }));
}

#[test]
fn hello_ok_carries_history_id_and_auth_ok_the_external_sender() {
    use pb::server_message::Body;
    round_trip_server(Body::HelloOk(pb::HelloOk {
        protocol_version: 1,
        server_version: "0.3.0".to_owned(),
        history_id: vec![8; 16],
    }));
    round_trip_server(Body::AuthOk(pb::AuthOk {
        session_id: 1,
        user_id: 3,
        token: Vec::new(),
        global_permissions: 0,
        mls_external_sender: vec![9; 80],
    }));
}

#[test]
fn conflict_error_code_is_nine() {
    assert_eq!(pb::ErrorCode::Conflict as i32, 9);
}

#[test]
fn encrypted_payload_messages_round_trip() {
    let content = pb::MessageContent {
        text: "hello".to_owned(),
        attachments: vec![pb::ContentAttachment {
            file_id: 11,
            file_key: vec![1; 32],
            name: "photo.jpg".to_owned(),
            mime: "image/jpeg".to_owned(),
            size: 1234,
            width: 640,
            height: 480,
            thumbnail_file_id: 12,
            thumbnail_key: vec![2; 32],
            thumbnail_width: 640,
            thumbnail_height: 480,
            animated: false,
        }],
    };
    let bytes = content.encode_to_vec();
    assert_eq!(
        pb::MessageContent::decode(bytes.as_slice()).unwrap(),
        content
    );

    let backup = pb::KeyBackupPayload {
        content_key: vec![3; 32],
        body_hash: vec![4; 32],
        author_id: 3,
        author_device_key: vec![5; 32],
    };
    let bytes = backup.encode_to_vec();
    assert_eq!(
        pb::KeyBackupPayload::decode(bytes.as_slice()).unwrap(),
        backup
    );

    let sealed = pb::SealedContentKey {
        content_key: vec![3; 32],
        body_hash: vec![4; 32],
    };
    let bytes = sealed.encode_to_vec();
    assert_eq!(
        pb::SealedContentKey::decode(bytes.as_slice()).unwrap(),
        sealed
    );
}

#[test]
fn file_stream_messages_carry_no_name_or_type() {
    let request = pb::UploadRequest {
        channel_id: 1,
        size: 10,
        blake3: vec![0; 32],
    };
    let bytes = request.encode_to_vec();
    assert_eq!(
        pb::UploadRequest::decode(bytes.as_slice()).unwrap(),
        request
    );
    let download = pb::DownloadRequest { file_id: 11 };
    assert_eq!(
        pb::DownloadRequest::decode(download.encode_to_vec().as_slice()).unwrap(),
        download
    );
    let header = pb::DownloadHeader { size: 10 };
    assert_eq!(
        pb::DownloadHeader::decode(header.encode_to_vec().as_slice()).unwrap(),
        header
    );
}

#[test]
fn file_stream_frames_round_trip() {
    round_trip_client(pb::client_message::Body::UploadRequest(pb::UploadRequest {
        channel_id: 1,
        size: 1024,
        blake3: vec![7; 32],
    }));
    round_trip_client(pb::client_message::Body::DownloadRequest(
        pb::DownloadRequest { file_id: 9 },
    ));
    round_trip_server(pb::server_message::Body::UploadAccepted(
        pb::UploadAccepted {},
    ));
    round_trip_server(pb::server_message::Body::UploadDone(pb::UploadDone {
        file_id: 9,
    }));
    round_trip_server(pb::server_message::Body::DownloadHeader(
        pb::DownloadHeader { size: 1024 },
    ));
}
