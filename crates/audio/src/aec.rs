//! Echo cancellation with `aec3`, a Rust port of WebRTC's AEC3 (decision D8), on 10 ms mono
//! blocks. Unlike the other stages it allocates small buffers on each block (inside the crate):
//! it runs on the encoding thread, never in an audio callback.

use aec3::api::{EchoCanceller3Config, EchoControl};
use aec3::audio_processing::aec3::echo_canceller3::EchoCanceller3;
use aec3::audio_processing::audio_buffer::AudioBuffer;
use aec3::audio_processing::stream_config::StreamConfig;

use crate::SAMPLE_RATE;
use crate::process::BLOCK;

pub(crate) struct EchoCanceller {
    aec: EchoCanceller3,
    config: StreamConfig,
    render: AudioBuffer,
    capture: AudioBuffer,
}

impl EchoCanceller {
    pub(crate) fn new() -> Self {
        let rate = SAMPLE_RATE as usize;
        Self {
            aec: EchoCanceller3::new(EchoCanceller3Config::default(), SAMPLE_RATE as i32, 1, 1),
            config: StreamConfig::new(rate, 1, false),
            render: AudioBuffer::from_sample_rates(rate, 1, rate, 1, rate),
            capture: AudioBuffer::from_sample_rates(rate, 1, rate, 1, rate),
        }
    }

    /// One block of what the speakers played.
    pub(crate) fn render(&mut self, played: &[f32; BLOCK]) {
        self.render.copy_from(&[played], &self.config);
        self.render.split_into_frequency_bands();
        self.aec.analyze_render(&mut self.render);
    }

    /// One block of microphone signal, the echo removed in place.
    pub(crate) fn capture(&mut self, mic: &mut [f32; BLOCK]) {
        self.capture.copy_from(&[mic.as_slice()], &self.config);
        self.aec.analyze_capture(&mut self.capture);
        self.capture.split_into_frequency_bands();
        self.aec.process_capture(&mut self.capture, false);
        self.capture.merge_frequency_bands();
        self.capture
            .copy_to_stream(&self.config, &mut [mic.as_mut_slice()]);
    }
}
