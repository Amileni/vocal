use vocal_protocol::{
    MAX_VOICE_PAYLOAD, ProtocolError, VoiceHeader, decode_client_voice, decode_server_voice,
    encode_client_voice, encode_server_voice,
};

const HEADER: VoiceHeader = VoiceHeader {
    flags: 1,
    seq: 0x0102,
    timestamp: 0x0304_0506,
};

#[test]
fn client_voice_layout() {
    let mut out = Vec::new();
    encode_client_voice(HEADER, &[0xAA], &mut out).unwrap();
    assert_eq!(out, [1, 1, 1, 2, 3, 4, 5, 6, 0xAA]);

    assert_eq!(decode_client_voice(&out), Ok((HEADER, &[0xAA][..])));
}

#[test]
fn server_voice_layout() {
    let mut out = Vec::new();
    encode_server_voice(HEADER, 7, &[0xAA], &mut out).unwrap();
    assert_eq!(&out[..8], [1, 1, 1, 2, 3, 4, 5, 6]);
    assert_eq!(&out[8..12], [0, 0, 0, 7]);
    assert_eq!(&out[12..], [0xAA]);

    assert_eq!(decode_server_voice(&out), Ok((HEADER, 7, &[0xAA][..])));
}

#[test]
fn voice_encoders_replace_output() {
    let mut out = vec![9; 32];
    encode_client_voice(HEADER, &[0xAA], &mut out).unwrap();
    assert_eq!(out.len(), 9);
    encode_server_voice(HEADER, 7, &[0xAA], &mut out).unwrap();
    assert_eq!(out.len(), 13);
}

#[test]
fn unknown_flag_bits_are_kept() {
    let mut out = Vec::new();
    let header = VoiceHeader {
        flags: 0xFF,
        ..HEADER
    };
    encode_client_voice(header, &[1], &mut out).unwrap();
    assert_eq!(decode_client_voice(&out).unwrap().0.flags, 0xFF);
}

#[test]
fn voice_accepts_max_payload() {
    let payload = vec![0x55; MAX_VOICE_PAYLOAD];
    let mut out = Vec::new();
    encode_client_voice(HEADER, &payload, &mut out).unwrap();
    assert_eq!(
        decode_client_voice(&out).unwrap().1.len(),
        MAX_VOICE_PAYLOAD
    );
    encode_server_voice(HEADER, 1, &payload, &mut out).unwrap();
    assert_eq!(
        decode_server_voice(&out).unwrap().2.len(),
        MAX_VOICE_PAYLOAD
    );
}

fn client_datagram(version: u8, payload_len: usize) -> Vec<u8> {
    let mut d = vec![version, 0, 0, 0, 0, 0, 0, 0];
    d.resize(8 + payload_len, 0x55);
    d
}

#[test]
fn voice_rejects_invalid() {
    assert_eq!(
        decode_client_voice(&client_datagram(1, 0)),
        Err(ProtocolError::EmptyPayload)
    );
    assert_eq!(
        decode_client_voice(&client_datagram(1, 1001)),
        Err(ProtocolError::PayloadTooLarge)
    );
    assert_eq!(
        decode_client_voice(&client_datagram(2, 1)),
        Err(ProtocolError::BadVersion)
    );
    assert_eq!(decode_client_voice(&[1; 7]), Err(ProtocolError::Truncated));
}

#[test]
fn server_voice_rejects_invalid() {
    let mut d = vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7];
    assert_eq!(decode_server_voice(&d), Err(ProtocolError::EmptyPayload));
    d.resize(12 + 1001, 0x55);
    assert_eq!(decode_server_voice(&d), Err(ProtocolError::PayloadTooLarge));
    d.truncate(13);
    d[0] = 2;
    assert_eq!(decode_server_voice(&d), Err(ProtocolError::BadVersion));
    assert_eq!(decode_server_voice(&[1; 11]), Err(ProtocolError::Truncated));
}

#[test]
fn voice_encoders_reject_invalid_payload() {
    let mut out = vec![0xAB];
    assert_eq!(
        encode_client_voice(HEADER, &[], &mut out),
        Err(ProtocolError::EmptyPayload)
    );
    assert_eq!(
        encode_server_voice(HEADER, 7, &[0; 1001], &mut out),
        Err(ProtocolError::PayloadTooLarge)
    );
    assert_eq!(out, vec![0xAB]);
}
