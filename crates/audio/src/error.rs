/// Errors of the audio crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    /// The PCM buffer does not hold exactly one frame of the profile.
    #[error("wrong frame length: expected {expected} samples, got {actual}")]
    FrameLength {
        /// Interleaved samples of one frame.
        expected: usize,
        /// Interleaved samples received.
        actual: usize,
    },
    /// Only mono and stereo are supported.
    #[error("unsupported channel count: {0}")]
    Channels(u16),
    /// libopus refused the call.
    #[error("opus: {0}")]
    Opus(&'static str),
}

impl From<opusic_c::ErrorCode> for AudioError {
    fn from(code: opusic_c::ErrorCode) -> Self {
        AudioError::Opus(code.message())
    }
}
