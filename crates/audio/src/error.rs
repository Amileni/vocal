/// Errors of the audio crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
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
    /// An audio file cannot be read or written.
    #[error("audio file: {0}")]
    File(String),
    /// The audio format is not supported (sample rate, channels, sample type).
    #[error("unsupported audio format: {0}")]
    Format(String),
    /// The audio device or its thread cannot be started.
    #[error("audio device: {0}")]
    Device(String),
}

impl From<hound::Error> for AudioError {
    fn from(error: hound::Error) -> Self {
        AudioError::File(error.to_string())
    }
}

impl From<opusic_c::ErrorCode> for AudioError {
    fn from(code: opusic_c::ErrorCode) -> Self {
        AudioError::Opus(code.message())
    }
}
