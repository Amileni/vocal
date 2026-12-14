use vocal_protocol::{FrameDecoder, MAX_FRAME_LEN, ProtocolError, encode_frame, pb};

fn hello(request_id: u64) -> pb::ClientMessage {
    pb::ClientMessage {
        request_id,
        body: Some(pb::client_message::Body::Hello(pb::Hello {
            protocol_version: 1,
            client_version: "0.1.0".to_owned(),
        })),
    }
}

#[test]
fn frame_has_big_endian_length_prefix() {
    let msg = hello(1);
    let mut out = Vec::new();
    encode_frame(&msg, &mut out).unwrap();

    let len = u32::from_be_bytes([out[0], out[1], out[2], out[3]]) as usize;
    assert_eq!(len, out.len() - 4);
    assert_eq!(&out[4..], prost::Message::encode_to_vec(&msg).as_slice());
}

#[test]
fn encode_frame_appends_to_output() {
    let mut out = vec![0xFF];
    encode_frame(&hello(1), &mut out).unwrap();
    assert_eq!(out[0], 0xFF);

    let mut decoder = FrameDecoder::default();
    decoder.push(&out[1..]);
    assert_eq!(decoder.next::<pb::ClientMessage>().unwrap(), Some(hello(1)));
}

#[test]
fn frame_decoder_handles_split_input() {
    let msg = hello(42);
    let mut bytes = Vec::new();
    encode_frame(&msg, &mut bytes).unwrap();

    let mut decoder = FrameDecoder::default();
    let mut received = Vec::new();
    for (i, byte) in bytes.iter().enumerate() {
        decoder.push(std::slice::from_ref(byte));
        while let Some(m) = decoder.next::<pb::ClientMessage>().unwrap() {
            received.push((i, m));
        }
    }

    assert_eq!(received, vec![(bytes.len() - 1, msg)]);
}

#[test]
fn frame_decoder_returns_back_to_back_frames() {
    let mut bytes = Vec::new();
    encode_frame(&hello(1), &mut bytes).unwrap();
    encode_frame(&hello(2), &mut bytes).unwrap();

    let mut decoder = FrameDecoder::default();
    decoder.push(&bytes);
    assert_eq!(decoder.next::<pb::ClientMessage>().unwrap(), Some(hello(1)));
    assert_eq!(decoder.next::<pb::ClientMessage>().unwrap(), Some(hello(2)));
    assert_eq!(decoder.next::<pb::ClientMessage>().unwrap(), None);
}

#[test]
fn frame_decoder_accepts_max_length() {
    let mut decoder = FrameDecoder::default();
    decoder.push(&u32::try_from(MAX_FRAME_LEN).unwrap().to_be_bytes());
    // Length is allowed: the decoder waits for the body.
    assert_eq!(decoder.next::<pb::ClientMessage>(), Ok(None));
}

#[test]
fn frame_decoder_rejects_oversize_length() {
    let mut decoder = FrameDecoder::default();
    decoder.push(&[0x00, 0x10, 0x00, 0x01]);
    assert_eq!(
        decoder.next::<pb::ClientMessage>(),
        Err(ProtocolError::FrameTooLarge)
    );
}

#[test]
fn frame_decoder_reports_invalid_protobuf() {
    let mut decoder = FrameDecoder::default();
    // Field 1 with wire type 7, which does not exist.
    decoder.push(&[0, 0, 0, 1, 0x0F]);
    assert_eq!(
        decoder.next::<pb::ClientMessage>(),
        Err(ProtocolError::Decode)
    );
}

#[test]
fn encode_frame_rejects_oversize_message() {
    let msg = pb::ClientMessage {
        request_id: 1,
        body: Some(pb::client_message::Body::Hello(pb::Hello {
            protocol_version: 1,
            client_version: "x".repeat(MAX_FRAME_LEN),
        })),
    };
    let mut out = vec![0xAB];
    assert_eq!(
        encode_frame(&msg, &mut out),
        Err(ProtocolError::FrameTooLarge)
    );
    assert_eq!(out, vec![0xAB]);
}
