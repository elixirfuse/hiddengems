//! The models of the speaker pass on ONNX Runtime (feature `speakers`): NVIDIA's
//! Nemotron-3-Diarization says who speaks when (up to 8 voices), WeSpeaker's ResNet34-LM
//! makes the fingerprints. On 16 AMI meetings the first got 14% of the time wrong, pyannote
//! community-1 20%.

mod fbank;

use std::path::Path;

use ndarray::Array3;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use parakeet_rs::sortformer::{DiarizationConfig, Sortformer};

use super::{Models, Turn};
use crate::capture::TARGET_SAMPLE_RATE;
use crate::diarize::l2_normalize;
use crate::error::{DiarizeError, Result};

/// The folder in the models folder, as the catalog names it.
pub const MODEL_SUBDIR: &str = hiddengems_core::models::SPEAKERS_MODEL_NAME;
const TURNS: &str = "nemotron3_diar_v3.onnx";
const FINGERPRINT: &str = "voxceleb_resnet34_LM.onnx";
/// The computer is in use while this runs.
const THREADS: usize = 4;
/// Up to an hour of speech goes to the turns model at once: that is how the error above was
/// measured. It then holds the features of all of it, about 1.4 GB per hour. Longer
/// recordings go in window by window, which needs the same little for any length.
const AT_ONCE: usize = 60 * 60 * TARGET_SAMPLE_RATE as usize;
/// The 80 ms in which the turns model counts.
const FRAME: usize = TARGET_SAMPLE_RATE as usize * 80 / 1000;

pub struct SpeakerModels {
    turns: Sortformer,
    fingerprint: Session,
}

impl SpeakerModels {
    pub fn installed(models_dir: &Path) -> bool {
        let dir = models_dir.join(MODEL_SUBDIR);
        [TURNS, FINGERPRINT]
            .iter()
            .all(|file| dir.join(file).is_file())
    }

    /// Loads both. `ort_dylib` as in [`crate::silero::SileroVad::open`].
    pub fn open(models_dir: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let dir = models_dir.join(MODEL_SUBDIR);
        if !Self::installed(models_dir) {
            return Err(DiarizeError::ModelUnavailable {
                searched: dir.display().to_string(),
            }
            .into());
        }
        let environment =
            hiddengems_core::onnx::environment(ort_dylib).map_err(|e| failed("runtime", e))?;
        let turns = crate::execution::open(environment, THREADS, |config| {
            Sortformer::with_config(dir.join(TURNS), Some(config), DiarizationConfig::default())
        })
        .map_err(|e| failed("loading", e))?;
        let fingerprint = hiddengems_core::onnx::session(environment)
            .map_err(|e| failed("session", e))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| failed("session", e))?
            .with_intra_threads(THREADS)
            .map_err(|e| failed("session", e))?
            .commit_from_file(dir.join(FINGERPRINT))
            .map_err(|e| failed("loading", e))?;
        tracing::info!(target: "audio", model = %dir.display(), "speaker models loaded");
        Ok(Self { turns, fingerprint })
    }
}

fn failed(what: &str, error: impl std::fmt::Display) -> DiarizeError {
    DiarizeError::Runtime(format!("speakers {what}: {error}"))
}

/// How many windows of `stride` samples come before the last ones, if the model wants to hear
/// `ahead` samples more for each.
fn full_windows(samples: usize, stride: usize, ahead: usize) -> usize {
    samples.saturating_sub(ahead) / stride
}

impl SpeakerModels {
    /// `one_by_one` as described at [`AT_ONCE`]. A turn over the edge of a window comes in two
    /// parts, which [`identify`](super::identify) joins as it does with short pauses.
    fn find(&mut self, samples: &[f32], one_by_one: bool) -> Result<Vec<Turn>> {
        let profile = self.turns.profile();
        let (stride, ahead) = (profile.chunk_len * FRAME, profile.right_context * FRAME);
        let windows = if one_by_one {
            full_windows(samples.len(), stride, ahead)
        } else {
            0
        };
        let error = |e| failed("turns", e);
        self.turns.reset_state();
        let mut found = Vec::new();
        if windows > 0 {
            for part in samples[..windows * stride + ahead].chunks(stride) {
                found.extend(self.turns.feed(part).map_err(error)?);
            }
        }
        // Not `flush`, which leaves out what is past one stride.
        let rest = windows * stride;
        let last = self.turns.diarize_chunk(&samples[rest..]).map_err(error)?;
        found.extend(last.into_iter().map(|mut turn| {
            turn.start += rest as u64;
            turn.end += rest as u64;
            turn
        }));
        let ms = |samples: u64| samples * 1000 / u64::from(TARGET_SAMPLE_RATE);
        Ok(found
            .into_iter()
            .map(|turn| Turn {
                voice: turn.speaker_id,
                start_ms: ms(turn.start),
                end_ms: ms(turn.end),
            })
            .collect())
    }
}

impl Models for SpeakerModels {
    fn turns(&mut self, samples: &[f32]) -> Result<Vec<Turn>> {
        self.find(samples, samples.len() > AT_ONCE)
    }

    fn fingerprint(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        let bands = fbank::fbank(samples);
        let frames = bands.len() / fbank::BANDS;
        let input = Array3::from_shape_vec((1, frames, fbank::BANDS), bands)
            .map_err(|e| failed("input", e))?;
        let input =
            ort::value::TensorRef::from_array_view(input.view()).map_err(|e| failed("input", e))?;
        let outputs = self
            .fingerprint
            .run(ort::inputs![input])
            .map_err(|e| failed("fingerprint", e))?;
        let values = outputs[0]
            .try_extract_array::<f32>()
            .map_err(|e| failed("output", e))?;
        let mut print: Vec<f32> = values.iter().copied().collect();
        if print.len() != hiddengems_core::store::SPEAKER_EMBEDDING_DIMS {
            return Err(DiarizeError::Dimension { got: print.len() }.into());
        }
        if !print.iter().all(|value| value.is_finite()) {
            return Err(DiarizeError::Runtime("a fingerprint is not finite".into()).into());
        }
        l2_normalize(&mut print);
        Ok(print)
    }

    fn fingerprint_id(&self) -> String {
        "local/wespeaker-resnet34-lm@256".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::super::attribute::join_pauses;
    use super::*;

    #[test]
    fn windows_leave_a_rest_that_takes_little_memory_and_none_is_skipped() {
        let (stride, ahead) = (340 * FRAME, 40 * FRAME);
        // As the model cuts up audio that it gets at once: 10 ms steps, and one more.
        let at_once = |samples: usize| (samples / 160 + 1).div_ceil(stride / 160);
        for around in [
            ahead,
            stride,
            stride + ahead,
            5 * stride,
            5 * stride + ahead,
        ] {
            for samples in [around - 1, around, around + 1] {
                let windows = full_windows(samples, stride, ahead);
                let rest = samples - windows * stride;
                assert!(rest < stride + ahead, "{samples}");
                assert_eq!(windows + at_once(rest), at_once(samples), "{samples}");
            }
        }
    }

    /// Needs what `tests/real_speakers.rs` needs, except for speech recognition.
    #[test]
    #[ignore = "needs models and recordings"]
    fn real_windows_find_the_same_turns_as_all_at_once() {
        let folder = |name: &str| std::env::var_os(name).map(std::path::PathBuf::from);
        let runtime = folder("HG_ORT_DYLIB");
        let models = folder("HG_MODELS_DIR").expect("HG_MODELS_DIR");
        let mut models = SpeakerModels::open(&models, runtime.as_deref()).unwrap();
        let meetings = folder("HG_TEST_MEETINGS").expect("HG_TEST_MEETINGS");
        let (stride, ahead) = (340 * FRAME, 40 * FRAME);
        let mut compared = 0;
        for entry in std::fs::read_dir(meetings).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "wav") {
                continue;
            }
            let (_, samples) = crate::wav::read_wav(&path).unwrap();
            let edge = 10 * stride + ahead;
            for length in [edge - 1, edge, edge + 1, samples.len()] {
                let samples = &samples[..length.min(samples.len())];
                // Who speaks in each 10 ms.
                let mut heard = |one_by_one: bool| {
                    let mut heard = vec![0u8; samples.len() / 160 + 1];
                    for turn in join_pauses(models.find(samples, one_by_one).unwrap()) {
                        for at in turn.start_ms / 10..turn.end_ms / 10 {
                            heard[at as usize] |= 1 << turn.voice;
                        }
                    }
                    heard
                };
                let (windows, whole) = (heard(true), heard(false));
                let other = windows.iter().zip(&whole).filter(|(a, b)| a != b).count();
                let share = other as f32 / whole.len() as f32;
                println!("{}: {share:.4} differs", path.display());
                assert!(share < 0.01, "{}: {share}", path.display());
                compared += 1;
            }
        }
        assert!(compared > 0);
    }
}
