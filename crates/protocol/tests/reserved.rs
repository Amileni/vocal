//! Fields removed from `vocal.proto` stay reserved by number and by name (T3.1).

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use protox::prost_reflect::{DescriptorPool, MessageDescriptor};

fn pool() -> DescriptorPool {
    let proto_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../proto");
    let fds = protox::compile([proto_dir.join("vocal.proto")], [&proto_dir]).unwrap();
    DescriptorPool::from_file_descriptor_set(fds).unwrap()
}

fn message(pool: &DescriptorPool, name: &str) -> MessageDescriptor {
    pool.get_message_by_name(&format!("vocal.v1.{name}"))
        .unwrap_or_else(|| panic!("message {name} is missing"))
}

fn assert_reserved(pool: &DescriptorPool, msg: &str, number: u32, name: &str) {
    let descriptor = message(pool, msg);
    let proto = descriptor.descriptor_proto();
    let number = i32::try_from(number).unwrap();
    assert!(
        proto
            .reserved_range
            .iter()
            .any(|r| r.start() <= number && number < r.end()),
        "{msg}: field number {number} is not reserved"
    );
    assert!(
        proto.reserved_name.iter().any(|n| n == name),
        "{msg}: field name {name} is not reserved"
    );
    assert!(descriptor.get_field(number.unsigned_abs()).is_none());
}

#[test]
fn plaintext_chat_fields_are_reserved() {
    let pool = pool();
    assert_reserved(&pool, "ChatMessage", 4, "body");
    assert_reserved(&pool, "ChatMessage", 9, "attachments");
    assert_reserved(&pool, "SendMessage", 2, "body");
    assert_reserved(&pool, "EditMessage", 2, "body");
    assert!(pool.get_message_by_name("vocal.v1.Attachment").is_none());
}

#[test]
fn file_stream_fields_the_server_must_not_know_are_reserved() {
    let pool = pool();
    assert_reserved(&pool, "UploadRequest", 2, "name");
    assert_reserved(&pool, "DownloadRequest", 2, "thumbnail");
    assert_reserved(&pool, "DownloadHeader", 2, "mime");
}

#[test]
fn dev_auth_stays_reserved() {
    let pool = pool();
    assert_reserved(&pool, "ClientMessage", 11, "dev_auth");
}

#[test]
fn encryption_messages_use_fields_200_to_249() {
    let pool = pool();
    for (msg, names) in [
        (
            "ClientMessage",
            &[
                "register_identity",
                "reset_identity",
                "register_device",
                "list_devices",
                "revoke_device",
                "get_identities",
                "create_group",
                "get_group_info",
                "commit",
                "put_key_backups",
                "mark_read",
                "get_read_state",
            ][..],
        ),
        (
            "ServerMessage",
            &[
                "device_registered",
                "device_list",
                "identities",
                "group_info",
                "read_state",
            ][..],
        ),
    ] {
        let descriptor = message(&pool, msg);
        for name in names {
            let field = descriptor
                .get_field_by_name(name)
                .unwrap_or_else(|| panic!("{msg}.{name} is missing"));
            assert!(
                (200..250).contains(&field.number()),
                "{msg}.{name} has number {}",
                field.number()
            );
        }
    }
}

#[test]
fn typing_uses_field_35() {
    let pool = pool();
    assert_eq!(
        message(&pool, "ClientMessage")
            .get_field_by_name("typing")
            .unwrap()
            .number(),
        35
    );
    assert_eq!(
        message(&pool, "ServerMessage")
            .get_field_by_name("typing_event")
            .unwrap()
            .number(),
        35
    );
}
