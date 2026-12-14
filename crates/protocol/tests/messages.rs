use prost::Message;
use vocal_protocol::{ALPN, PROTOCOL_VERSION, pb};

#[test]
fn client_message_round_trips() {
    let original = pb::ClientMessage {
        request_id: 7,
        body: Some(pb::client_message::Body::Hello(pb::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_version: "0.1.0".to_owned(),
        })),
    };

    let bytes = original.encode_to_vec();
    let decoded = pb::ClientMessage::decode(bytes.as_slice()).unwrap();

    assert_eq!(decoded, original);
}

#[test]
fn protocol_constants_match_spec() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(ALPN, b"vocal/1");
}
