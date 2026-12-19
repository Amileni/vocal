//! Noise suppression with `nnnoiseless` (RNNoise), on 10 ms mono blocks.

use nnnoiseless::DenoiseState;

use crate::process::{AudioStage, BLOCK};

/// `nnnoiseless` works on 16-bit sample values stored as `f32`.
const SCALE: f32 = 32_768.0;

pub(crate) struct NoiseSuppressor {
    pub(crate) enabled: bool,
    state: Box<DenoiseState<'static>>,
    input: [f32; BLOCK],
    output: [f32; BLOCK],
}

impl NoiseSuppressor {
    pub(crate) fn new() -> Self {
        Self {
            enabled: true,
            state: DenoiseState::new(),
            input: [0.0; BLOCK],
            output: [0.0; BLOCK],
        }
    }
}

impl AudioStage for NoiseSuppressor {
    fn name(&self) -> &str {
        "noise suppression"
    }

    fn process(&mut self, frame: &mut [f32], channels: u16) {
        if !self.enabled || channels != 1 || frame.len() != BLOCK {
            return;
        }
        for (dst, src) in self.input.iter_mut().zip(frame.iter()) {
            *dst = *src * SCALE;
        }
        self.state.process_frame(&mut self.output, &self.input);
        for (dst, src) in frame.iter_mut().zip(self.output.iter()) {
            *dst = (*src / SCALE).clamp(-1.0, 1.0);
        }
    }
}
