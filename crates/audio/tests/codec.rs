//! Opus encoder and decoder against the profile table of `docs/spec/04-audio.md`.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use vocal_audio::{
    AudioError, AudioProfile, Decoder, Encoder, OpusApplication, channels, frame_samples, settings,
};
use vocal_protocol::{MAX_BITRATE_KBPS, MAX_VOICE_PAYLOAD, MIN_BITRATE_KBPS};

const RATE: usize = 48_000;
const PROFILES: [AudioProfile; 5] = [
    AudioProfile::Voice,
    AudioProfile::LowLatency,
    AudioProfile::Eco,
    AudioProfile::Music,
    AudioProfile::Lossy,
];

#[test]
fn profile_table_matches_spec() {
    let table: Vec<_> = PROFILES
        .iter()
        .map(|&p| {
            let s = settings(p);
            (
                frame_samples(p),
                channels(p),
                s.bitrate,
                s.application,
                s.fec_loss_percent,
            )
        })
        .collect();
    assert_eq!(
        table,
        [
            (480, 1, 96_000, OpusApplication::Voip, None),
            (240, 1, 96_000, OpusApplication::RestrictedLowDelay, None),
            (960, 1, 32_000, OpusApplication::Voip, Some(5)),
            (960, 2, 192_000, OpusApplication::Audio, None),
            (960, 1, 48_000, OpusApplication::Voip, Some(20)),
        ]
    );
    for p in PROFILES {
        assert!(settings(p).vbr);
        assert_eq!(settings(p).complexity, 10);
    }
}

/// `seconds` of a 440 Hz sine at amplitude 0.5, interleaved over `channels`.
fn sine(channels: u16, seconds: f32) -> Vec<f32> {
    let frames = (RATE as f32 * seconds) as usize;
    (0..frames)
        .flat_map(|i| {
            let v = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE as f32).sin();
            std::iter::repeat_n(v, usize::from(channels))
        })
        .collect()
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Encodes then decodes `pcm` frame by frame, returning the payload sizes and the output.
fn round_trip(profile: AudioProfile, pcm: &[f32]) -> (Vec<usize>, Vec<f32>) {
    let ch = usize::from(channels(profile));
    let frame = frame_samples(profile) * ch;
    let mut encoder = Encoder::new(profile).unwrap();
    let mut decoder = Decoder::new(channels(profile)).unwrap();
    let mut packet = Vec::new();
    let mut decoded = vec![0.0; frame];
    let mut sizes = Vec::new();
    let mut output = Vec::with_capacity(pcm.len());
    for chunk in pcm.chunks_exact(frame) {
        encoder.encode(chunk, &mut packet).unwrap();
        sizes.push(packet.len());
        let n = decoder.decode(Some(&packet), false, &mut decoded).unwrap();
        assert_eq!(n, frame_samples(profile));
        output.extend_from_slice(&decoded);
    }
    (sizes, output)
}

#[test]
fn sine_survives_round_trip() {
    for profile in PROFILES {
        let ch = usize::from(channels(profile));
        let pcm = sine(channels(profile), 1.0);
        let (_, out) = round_trip(profile, &pcm);
        let skip = RATE / 20 * ch; // first 50 ms
        let input = rms(&pcm[skip..out.len()]);
        let output = rms(&out[skip..]);
        let db = 20.0 * (output / input).log10();
        assert!(db.abs() <= 3.0, "{profile:?}: {db:.2} dB");
    }
}

#[test]
fn payload_never_exceeds_1000_bytes() {
    // Full-scale white noise from a fixed-seed xorshift generator.
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut noise = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    };
    for profile in PROFILES {
        let ch = usize::from(channels(profile));
        let pcm: Vec<f32> = (0..2 * RATE * ch).map(|_| noise()).collect();
        let (sizes, _) = round_trip(profile, &pcm);
        assert!(!sizes.is_empty());
        let max = sizes.iter().copied().max().unwrap();
        assert!(
            sizes.iter().all(|&n| (1..=MAX_VOICE_PAYLOAD).contains(&n)),
            "{profile:?}: largest payload {max} bytes"
        );
    }
}

#[test]
fn wrong_frame_length_is_an_error() {
    let mut encoder = Encoder::new(AudioProfile::Voice).unwrap();
    let mut out = vec![0xAB];
    assert_eq!(
        encoder.encode(&[0.0; 479], &mut out),
        Err(AudioError::FrameLength {
            expected: 480,
            actual: 479
        })
    );
    // Stereo profile: 960 samples per channel, interleaved.
    let mut music = Encoder::new(AudioProfile::Music).unwrap();
    assert_eq!(
        music.encode(&[0.0; 960], &mut out),
        Err(AudioError::FrameLength {
            expected: 1920,
            actual: 960
        })
    );
    assert_eq!(out, [0xAB]);
    assert!(music.encode(&[0.0; 1920], &mut out).is_ok());
}

#[test]
fn decoder_rejects_unsupported_channel_count() {
    assert_eq!(Decoder::new(0).err(), Some(AudioError::Channels(0)));
    assert_eq!(Decoder::new(3).err(), Some(AudioError::Channels(3)));
}

#[test]
fn concealment_and_fec_fill_a_frame() {
    let profile = AudioProfile::Eco;
    let frame = frame_samples(profile);
    let pcm = sine(1, 0.2);
    let mut encoder = Encoder::new(profile).unwrap();
    let mut decoder = Decoder::new(1).unwrap();
    let mut packets = Vec::new();
    for chunk in pcm.chunks_exact(frame) {
        let mut packet = Vec::new();
        encoder.encode(chunk, &mut packet).unwrap();
        packets.push(packet);
    }
    let mut out = vec![0.0; frame];
    for packet in &packets[..5] {
        decoder.decode(Some(packet), false, &mut out).unwrap();
    }
    // Packet 5 is lost: recover it from packet 6's in-band FEC, then decode 6 itself.
    assert_eq!(
        decoder.decode(Some(&packets[6]), true, &mut out).unwrap(),
        frame
    );
    assert!(rms(&out) > 0.05, "FEC frame is silent");
    assert_eq!(
        decoder.decode(Some(&packets[6]), false, &mut out).unwrap(),
        frame
    );
    // Packet 7 is lost with nothing after it: concealment.
    assert_eq!(decoder.decode(None, false, &mut out).unwrap(), frame);
}

/// Every profile at every limit: packets fit in a datagram and the size follows the bitrate.
#[test]
fn channel_bitrate_changes_the_packet_size() {
    for profile in PROFILES {
        let size = |kbps| {
            let frame = frame_samples(profile) * usize::from(channels(profile));
            let mut encoder = Encoder::with_bitrate(profile, kbps).unwrap();
            let mut seed = 1u32;
            let noise: Vec<f32> = (0..frame * 50)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 16) as f32 / 65_536.0 - 0.5
                })
                .collect();
            let mut packet = Vec::new();
            noise
                .chunks_exact(frame)
                .map(|pcm| {
                    encoder.encode(pcm, &mut packet).unwrap();
                    assert!(packet.len() <= MAX_VOICE_PAYLOAD);
                    packet.len()
                })
                .sum::<usize>()
        };
        let (low, high) = (size(MIN_BITRATE_KBPS), size(MAX_BITRATE_KBPS));
        assert!(high > 3 * low, "{profile:?}: {low} then {high} bytes");
    }
}
