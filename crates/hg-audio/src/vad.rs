//! The voice-activity seam (AUD-2): [`VadEngine`] produces one speech probability per
//! fixed window, the [`crate::segmenter::Segmenter`] turns probabilities into
//! segments. The real engine is [`crate::silero::SileroVad`] (feature `vad`, Silero
//! v5 via `ort`); [`FakeVad`] scripts probabilities so gating, hysteresis and the
//! segment timings are testable with zero models.
//!
//! Window sizes are fixed by Silero v5: exactly 512 samples of 16 kHz mono (32 ms), produced
//! by the pipeline driver when it slices capture frames.

/// The window size `VadEngine` implementations receive (samples of 16 kHz mono).
pub const VAD_WINDOW_SAMPLES: usize = 512;

use crate::Result;

/// One window in, one probability out. `probability` is speech confidence in
/// `[0.0, 1.0]`; implementations are streaming (internal state carries across calls)
/// and state is reset with [`VadEngine::reset`].
pub trait VadEngine: Send {
    /// Speech probability for the next 512-sample 16 kHz window.
    fn probability(&mut self, window: &[f32]) -> Result<f32>;

    /// Clears the engine's streaming state (new stream, or a seek/jump).
    fn reset(&mut self);
}

/// The deterministic test double: replays a scripted probability per window and
/// holds the last one once the script runs out. `reset` rewinds the script.
#[derive(Debug)]
pub struct FakeVad {
    script: Vec<f32>,
    cursor: usize,
}

impl FakeVad {
    /// Scripts one probability per window; when exhausted, the last value repeats.
    pub fn scripted(script: Vec<f32>) -> Self {
        Self { script, cursor: 0 }
    }

    /// A constant probability forever.
    pub fn constant(probability: f32) -> Self {
        Self::scripted(vec![probability])
    }

    fn next_probability(&mut self) -> f32 {
        if self.script.is_empty() {
            return 0.0;
        }
        let value = self.script[self.cursor.min(self.script.len() - 1)];
        if self.cursor < self.script.len() {
            self.cursor += 1;
        }
        value
    }
}

impl VadEngine for FakeVad {
    fn probability(&mut self, _window: &[f32]) -> Result<f32> {
        Ok(self.next_probability())
    }

    fn reset(&mut self) {
        self.cursor = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scripted_vad_replays_then_holds_the_last_probability() {
        let mut vad = FakeVad::scripted(vec![0.1, 0.9]);
        assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.1);
        assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.9);
        assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.9);
        vad.reset();
        assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.1);
    }

    #[test]
    fn a_constant_vad_never_moves() {
        let mut vad = FakeVad::constant(0.75);
        for _ in 0..5 {
            assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.75);
        }
    }

    #[test]
    fn an_empty_script_reports_silence_forever() {
        let mut vad = FakeVad::scripted(Vec::new());
        assert_eq!(vad.probability(&[0.0; VAD_WINDOW_SAMPLES]).unwrap(), 0.0);
    }
}
