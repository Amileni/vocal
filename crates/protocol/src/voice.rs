//! Voice datagram header (see `docs/spec/03-protocole.md`). All integers are big-endian.

use crate::ProtocolError;

/// Largest Opus payload in a voice datagram, in bytes.
pub const MAX_VOICE_PAYLOAD: usize = 1000;

/// Voice datagram format version (byte 0).
pub const VOICE_VERSION: u8 = 1;

/// Flag: last packet of a talk spurt.
pub const FLAG_END_OF_TALK: u8 = 0x01;

/// Flag: stereo payload.
pub const FLAG_STEREO: u8 = 0x02;

const HEADER_LEN: usize = 8;
const SPEAKER_LEN: usize = 4;

/// Header fields shared by client and server voice datagrams.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VoiceHeader {
    /// Flags byte; unknown bits are carried as is and ignored by readers.
    pub flags: u8,
    /// Sequence number, +1 per packet, wrapping.
    pub seq: u16,
    /// Timestamp in 48 kHz samples, wrapping.
    pub timestamp: u32,
}

/// Writes a client → server datagram into `out`, replacing its content.
/// On error `out` is left unchanged.
pub fn encode_client_voice(
    h: VoiceHeader,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    check_payload(payload)?;
    out.clear();
    write_header(h, out);
    out.extend_from_slice(payload);
    Ok(())
}

/// Reads a client → server datagram: header and Opus payload.
pub fn decode_client_voice(datagram: &[u8]) -> Result<(VoiceHeader, &[u8]), ProtocolError> {
    let (header, payload) = datagram
        .split_first_chunk::<HEADER_LEN>()
        .ok_or(ProtocolError::Truncated)?;
    let header = read_header(header)?;
    check_payload(payload)?;
    Ok((header, payload))
}

/// Writes a server → client datagram into `out`, replacing its content.
/// On error `out` is left unchanged.
pub fn encode_server_voice(
    h: VoiceHeader,
    speaker: u32,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    check_payload(payload)?;
    out.clear();
    write_header(h, out);
    out.extend_from_slice(&speaker.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// Reads a server → client datagram: header, speaker session id and Opus payload.
pub fn decode_server_voice(datagram: &[u8]) -> Result<(VoiceHeader, u32, &[u8]), ProtocolError> {
    let (header, rest) = datagram
        .split_first_chunk::<HEADER_LEN>()
        .ok_or(ProtocolError::Truncated)?;
    let (speaker, payload) = rest
        .split_first_chunk::<SPEAKER_LEN>()
        .ok_or(ProtocolError::Truncated)?;
    let header = read_header(header)?;
    check_payload(payload)?;
    Ok((header, u32::from_be_bytes(*speaker), payload))
}

fn check_payload(payload: &[u8]) -> Result<(), ProtocolError> {
    if payload.is_empty() {
        Err(ProtocolError::EmptyPayload)
    } else if payload.len() > MAX_VOICE_PAYLOAD {
        Err(ProtocolError::PayloadTooLarge)
    } else {
        Ok(())
    }
}

fn write_header(h: VoiceHeader, out: &mut Vec<u8>) {
    out.push(VOICE_VERSION);
    out.push(h.flags);
    out.extend_from_slice(&h.seq.to_be_bytes());
    out.extend_from_slice(&h.timestamp.to_be_bytes());
}

fn read_header(b: &[u8; HEADER_LEN]) -> Result<VoiceHeader, ProtocolError> {
    let [version, flags, s0, s1, t0, t1, t2, t3] = *b;
    if version != VOICE_VERSION {
        return Err(ProtocolError::BadVersion);
    }
    Ok(VoiceHeader {
        flags,
        seq: u16::from_be_bytes([s0, s1]),
        timestamp: u32::from_be_bytes([t0, t1, t2, t3]),
    })
}
