//! Opus encoder and decoder at 48 kHz, `f32` interleaved samples.

use opusic_c::{Application, Bitrate, Channels, InbandFec, SampleRate};
use vocal_protocol::MAX_VOICE_PAYLOAD;

use crate::AudioError;
use crate::profile::{AudioProfile, OpusApplication, bitrate, settings};

/// Encodes frames of one profile.
pub struct Encoder {
    inner: opusic_c::Encoder,
    profile: AudioProfile,
    frame_len: usize,
}

impl Encoder {
    /// An encoder configured as in the profile table.
    pub fn new(profile: AudioProfile) -> Result<Self, AudioError> {
        Self::with_bitrate(profile, 0)
    }

    /// Like [`Encoder::new`], at the channel's bitrate (`0`: the profile's own).
    pub fn with_bitrate(profile: AudioProfile, kbps: u32) -> Result<Self, AudioError> {
        let s = settings(profile);
        let application = match s.application {
            OpusApplication::Voip => Application::Voip,
            OpusApplication::Audio => Application::Audio,
            OpusApplication::RestrictedLowDelay => Application::LowDelay,
        };
        let mut inner =
            opusic_c::Encoder::new(opus_channels(s.channels)?, SampleRate::Hz48000, application)?;
        inner.set_bitrate(Bitrate::Value(bitrate(profile, kbps)))?;
        inner.set_vbr(s.vbr)?;
        inner.set_complexity(s.complexity)?;
        match s.fec_loss_percent {
            Some(loss) => {
                inner.set_inband_fec(InbandFec::Mode1)?;
                inner.set_packet_loss(loss)?;
            }
            None => inner.set_inband_fec(InbandFec::Off)?,
        }
        Ok(Self {
            inner,
            profile,
            frame_len: s.frame_samples * usize::from(s.channels),
        })
    }

    /// Changes the bitrate from the next frame on (`0`: the profile's own). No allocation.
    pub fn set_bitrate(&mut self, kbps: u32) -> Result<(), AudioError> {
        self.inner
            .set_bitrate(Bitrate::Value(bitrate(self.profile, kbps)))?;
        Ok(())
    }

    /// Encodes exactly one frame (interleaved) into `out`, replacing its content. The packet
    /// never exceeds [`MAX_VOICE_PAYLOAD`] bytes. On error `out` is left unchanged.
    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), AudioError> {
        if pcm.len() != self.frame_len {
            return Err(AudioError::FrameLength {
                expected: self.frame_len,
                actual: pcm.len(),
            });
        }
        let mut packet = [0u8; MAX_VOICE_PAYLOAD];
        // libopus fits the packet in the buffer it is given.
        let len = self.inner.encode_float_to_slice(pcm, &mut packet)?;
        out.clear();
        out.extend_from_slice(packet.get(..len).unwrap_or_default());
        Ok(())
    }
}

/// Decodes packets of any profile with `channels` channels.
pub struct Decoder {
    inner: opusic_c::Decoder,
    channels: u16,
}

impl Decoder {
    /// A decoder for mono (1) or stereo (2) output at 48 kHz.
    pub fn new(channels: u16) -> Result<Self, AudioError> {
        Ok(Self {
            inner: opusic_c::Decoder::new(opus_channels(channels)?, SampleRate::Hz48000)?,
            channels,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Decodes into `out` (interleaved) and returns the samples per channel written.
    ///
    /// - `Some(packet)`, `fec = false`: the packet itself.
    /// - `Some(next)`, `fec = true`: the lost frame before `next`, from its in-band FEC (or
    ///   concealment if it has none). `out` must hold exactly the lost frame.
    /// - `None`: concealment of a lost frame; `out` gives its length. An empty packet is
    ///   treated the same way.
    pub fn decode(
        &mut self,
        packet: Option<&[u8]>,
        fec: bool,
        out: &mut [f32],
    ) -> Result<usize, AudioError> {
        Ok(self
            .inner
            .decode_float_to_slice(packet.unwrap_or_default(), out, fec)?)
    }
}

fn opus_channels(channels: u16) -> Result<Channels, AudioError> {
    match channels {
        1 => Ok(Channels::Mono),
        2 => Ok(Channels::Stereo),
        other => Err(AudioError::Channels(other)),
    }
}

#[cfg(test)]
mod tests {
    use opusic_c::{Application, Bitrate, InbandFec};

    use super::*;

    #[test]
    fn bitrate_follows_the_channel() {
        let of = |e: &mut Encoder| e.inner.get_bitrate().unwrap();
        let mut encoder = Encoder::with_bitrate(AudioProfile::Voice, 0).unwrap();
        assert_eq!(of(&mut encoder), Bitrate::Value(96_000), "0: the profile's");
        encoder.set_bitrate(160).unwrap();
        assert_eq!(of(&mut encoder), Bitrate::Value(160_000));
        encoder.set_bitrate(0).unwrap();
        assert_eq!(of(&mut encoder), Bitrate::Value(96_000));
        // Out of range (a newer server): the nearest limit.
        encoder.set_bitrate(1).unwrap();
        assert_eq!(of(&mut encoder), Bitrate::Value(16_000));
        encoder.set_bitrate(u32::MAX).unwrap();
        assert_eq!(of(&mut encoder), Bitrate::Value(384_000));
    }

    /// Reads the settings back from libopus.
    #[test]
    fn encoder_applies_profile_settings() {
        for (profile, bitrate, app, fec, loss) in [
            (
                AudioProfile::Voice,
                96_000,
                Application::Voip,
                InbandFec::Off,
                0,
            ),
            (
                AudioProfile::LowLatency,
                96_000,
                Application::LowDelay,
                InbandFec::Off,
                0,
            ),
            (
                AudioProfile::Eco,
                32_000,
                Application::Voip,
                InbandFec::Mode1,
                5,
            ),
            (
                AudioProfile::Music,
                192_000,
                Application::Audio,
                InbandFec::Off,
                0,
            ),
            (
                AudioProfile::Lossy,
                48_000,
                Application::Voip,
                InbandFec::Mode1,
                20,
            ),
        ] {
            let mut encoder = Encoder::new(profile).unwrap();
            let inner = &mut encoder.inner;
            assert_eq!(
                inner.get_bitrate().unwrap(),
                Bitrate::Value(bitrate),
                "{profile:?}"
            );
            assert_eq!(inner.get_application().unwrap(), app, "{profile:?}");
            assert_eq!(inner.get_inband_fec().unwrap(), fec, "{profile:?}");
            assert_eq!(inner.get_packet_loss().unwrap(), loss, "{profile:?}");
            assert!(inner.get_vbr().unwrap());
            assert_eq!(inner.get_complexity().unwrap(), 10);
        }
    }
}
