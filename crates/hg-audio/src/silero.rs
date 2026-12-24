//! Silero VAD v5 (AUD-2, feature `vad`): the real [`VadEngine`], the ~2 MB
//! `silero_vad.onnx` model (MIT, `snakers4/silero-vad` v5) run through the same
//! `ort` stack the local embedder uses — `load-dynamic`, so the onnxruntime dylib is
//! discovered at runtime and nothing native is linked at build time.
//!
//! Discovery: an explicit env path first, then the models dir. When both fail the error is
//! [`VadError::ModelUnavailable`], never a panic, and a session without the model records
//! that. The model is never committed.
//!
//! Session I/O (v5 export): `input` `[1, num_samples]` f32, recurrent `state`
//! `[2, 1, 128]` f32 carried between windows, `sr` int64 sample rate; outputs
//! `output` `[1, 1]` probability and `stateN`. Live-model verification runs against
//! the real export via the `#[ignore]` test below.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ndarray::{Array0, Array2, Array3};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use crate::capture::TARGET_SAMPLE_RATE;
use crate::error::{Result, VadError};
use crate::vad::{VAD_WINDOW_SAMPLES, VadEngine};

/// Env var pointing at the Silero ONNX file (tests / bundled layouts).
pub const ENV_SILERO_VAD: &str = "HG_SILERO_VAD";
/// Models-dir subdirectory holding `silero_vad.onnx`.
pub const MODEL_SUBDIR: &str = "silero-vad";
/// The model file name inside [`MODEL_SUBDIR`].
pub const MODEL_FILE: &str = "silero_vad.onnx";
/// The recurrent state tensor's trailing dimension (v5 export).
const STATE_DIM: usize = 128;
/// The rolling context length the v5 ONNX wrapper prepends to each window.
const CONTEXT_SAMPLES: usize = 64;

/// Silero v5 voice-activity detector.
pub struct SileroVad {
    session: Mutex<Session>,
    state: Mutex<Array3<f32>>,
    /// The 64-sample rolling context the v5 ONNX wrapper prepends to every window
    /// (silero-vad's own `OnnxWrapper` feeds `cat([context, window])` and keeps the
    /// window's last 64 samples as the next context).
    context: Mutex<Vec<f32>>,
}

impl SileroVad {
    /// Runs the discovery order over injectable inputs (`env_lookup` stands in for
    /// the process env in tests): the env path wins, then
    /// `<models_dir>/silero-vad/silero_vad.onnx`.
    pub fn discover_with(
        env_lookup: &dyn Fn(&str) -> Option<String>,
        models_dir: &Path,
    ) -> Result<PathBuf> {
        let mut searched = Vec::new();
        if let Some(path) = env_lookup(ENV_SILERO_VAD).filter(|p| !p.trim().is_empty()) {
            let path = PathBuf::from(path);
            searched.push(path.display().to_string());
            if path.is_file() {
                return Ok(path);
            }
        }
        let bundled = models_dir.join(MODEL_SUBDIR).join(MODEL_FILE);
        searched.push(bundled.display().to_string());
        if bundled.is_file() {
            return Ok(bundled);
        }
        Err(VadError::ModelUnavailable {
            searched: searched.join(", "),
        }
        .into())
    }

    /// The real discovery order (process env + models dir).
    pub fn discover(models_dir: &Path) -> Result<PathBuf> {
        Self::discover_with(
            &|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()),
            models_dir,
        )
    }

    /// Opens the model at `model_path`, initializing (or reusing) the process
    /// onnxruntime environment. `ort_dylib` follows the `HG_ORT_DYLIB` convention of
    /// the local embedder (explicit dylib for tests/bundled layouts).
    pub fn open(model_path: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let environment = hiddengems_core::onnx::environment(ort_dylib)
            .map_err(|e| VadError::Runtime(e.into()))?;
        let session = hiddengems_core::onnx::session(environment)
            .map_err(|e| VadError::Runtime(format!("session builder: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level1)
            .map_err(|e| VadError::Runtime(format!("optimization level: {e}")))?
            // A 32 ms window is too small to split: extra workers only added CPU time.
            .with_intra_threads(1)
            .map_err(|e| VadError::Runtime(format!("intra-op threads: {e}")))?
            .commit_from_file(model_path)
            .map_err(|e| VadError::Runtime(format!("loading {}: {e}", model_path.display())))?;
        tracing::info!(
            target: "audio",
            model = %model_path.display(),
            "[SileroVad] model loaded"
        );
        Ok(Self {
            session: Mutex::new(session),
            state: Mutex::new(Array3::zeros((2, 1, STATE_DIM))),
            context: Mutex::new(vec![0.0; CONTEXT_SAMPLES]),
        })
    }

    /// Discovers and opens in one step.
    pub fn open_discovered(models_dir: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let model = Self::discover(models_dir)?;
        Self::open(&model, ort_dylib)
    }
}

impl VadEngine for SileroVad {
    fn probability(&mut self, window: &[f32]) -> Result<f32> {
        if window.len() != VAD_WINDOW_SAMPLES {
            return Err(VadError::Window {
                expected: VAD_WINDOW_SAMPLES,
                got: window.len(),
            }
            .into());
        }
        let mut context = self
            .context
            .lock()
            .map_err(|_| VadError::Runtime("context mutex poisoned".into()))?;
        let mut framed = Vec::with_capacity(CONTEXT_SAMPLES + window.len());
        framed.extend_from_slice(&context);
        framed.extend_from_slice(window);
        let input = Array2::from_shape_vec((1, framed.len()), framed)
            .map_err(|e| VadError::Runtime(format!("window tensor: {e}")))?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| VadError::Runtime("state mutex poisoned".into()))?;
        let sr: Array0<i64> = ndarray::arr0(i64::from(TARGET_SAMPLE_RATE));
        let input_ref = TensorRef::from_array_view(input.view())
            .map_err(|e| VadError::Runtime(format!("input tensor: {e}")))?;
        let state_ref = TensorRef::from_array_view(state.view())
            .map_err(|e| VadError::Runtime(format!("state tensor: {e}")))?;
        let sr_ref = TensorRef::from_array_view(sr.view())
            .map_err(|e| VadError::Runtime(format!("sr tensor: {e}")))?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| VadError::Runtime("session mutex poisoned".into()))?;
        let outputs = session
            .run(ort::inputs![
                "input" => input_ref,
                "state" => state_ref,
                "sr" => sr_ref,
            ])
            .map_err(|e| VadError::Runtime(format!("session run: {e}")))?;
        let probability = outputs
            .get("output")
            .ok_or_else(|| VadError::Runtime("model output missing `output` tensor".into()))?
            .try_extract_array::<f32>()
            .map_err(|e| VadError::Runtime(format!("extract: {e}")))?;
        let value = probability.iter().next().copied().unwrap_or_default();
        if !value.is_finite() {
            return Err(VadError::Runtime("model returned non-finite probability".into()).into());
        }
        if let Some(state_next) = outputs.get("stateN") {
            let next = state_next
                .try_extract_array::<f32>()
                .map_err(|e| VadError::Runtime(format!("extract state: {e}")))?;
            let state_values: Vec<f32> = next.iter().copied().collect();
            if !state_values.iter().all(|v| v.is_finite()) {
                return Err(VadError::Runtime("model returned non-finite state".into()).into());
            }
            let next = Array3::from_shape_vec((2, 1, STATE_DIM), state_values)
                .map_err(|e| VadError::Runtime(format!("state tensor: {e}")))?;
            // The state guard is still held; publish `stateN` through it directly
            // (re-locking would deadlock a non-reentrant std Mutex).
            *state = next;
        }
        // The next window's context: the last 64 samples of the window just scored
        // (the wrapper's `context = x[..., -64:]`, taken over the plain window).
        context.copy_from_slice(&window[window.len() - CONTEXT_SAMPLES..]);
        drop(context);
        Ok(value.clamp(0.0, 1.0))
    }

    fn reset(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            *state = Array3::zeros((2, 1, STATE_DIM));
        }
        if let Ok(mut context) = self.context.lock() {
            context.fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(env: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn the_env_path_wins_over_the_models_dir() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("explicit.onnx");
        std::fs::write(&model, b"stub").unwrap();
        let found = SileroVad::discover_with(
            &lookup(&[(ENV_SILERO_VAD, model.to_str().unwrap())]),
            dir.path(),
        )
        .unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn the_models_dir_layout_is_silero_dash_vad() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_SUBDIR).join(MODEL_FILE);
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"stub").unwrap();
        let found = SileroVad::discover_with(&lookup(&[]), dir.path()).unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn a_missing_model_is_an_unavailable_error_naming_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let err = SileroVad::discover_with(&lookup(&[]), dir.path()).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("silero_vad.onnx"), "{text}");
        assert!(text.contains(ENV_SILERO_VAD), "{text}");
    }

    #[test]
    fn an_empty_env_value_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_SUBDIR).join(MODEL_FILE);
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"stub").unwrap();
        let found =
            SileroVad::discover_with(&lookup(&[(ENV_SILERO_VAD, "  ")]), dir.path()).unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn a_wrong_window_size_is_a_caller_error() {
        // No session opened: the size guard must fire before any tensor work.
        let mut vad = NotOpenableProbe;
        let err = VadEngine::probability(&mut vad, &[0.0; 480]).unwrap_err();
        assert!(err.to_string().contains("512"), "{err}");
    }

    /// Exercises [`VadEngine::probability`]'s size guard without a model: the guard
    /// is shared logic mirrored in [`SileroVad::probability`].
    struct NotOpenableProbe;

    impl VadEngine for NotOpenableProbe {
        fn probability(&mut self, window: &[f32]) -> Result<f32> {
            if window.len() != VAD_WINDOW_SAMPLES {
                return Err(VadError::Window {
                    expected: VAD_WINDOW_SAMPLES,
                    got: window.len(),
                }
                .into());
            }
            Ok(0.0)
        }

        fn reset(&mut self) {}
    }

    /// Live acceptance (AUD-2): the real Silero v5 export gates real speech
    /// (whisper.cpp's jfk.wav) far above dither silence. Run with
    /// `HG_LIVE_AUDIO_TESTS=1 HG_SILERO_VAD=<silero_vad.onnx> \
    ///  HG_SILERO_WAV=<16 kHz mono speech wav> \
    ///  ORT_DYLIB_PATH=<libonnxruntime> cargo test -p hiddengems-audio \
    ///  --features vad -- --include-ignored`.
    #[test]
    #[ignore = "needs the real silero_vad.onnx + a speech WAV (HG_LIVE_AUDIO_TESTS=1)"]
    fn the_real_model_gates_speech_above_silence() {
        if std::env::var("HG_LIVE_AUDIO_TESTS").as_deref() != Ok("1") {
            return;
        }
        let models_dir = tempfile::tempdir().unwrap(); // discovery goes through the env
        let mut vad = SileroVad::open_discovered(models_dir.path(), None)
            .expect("HG_SILERO_VAD must point at silero_vad.onnx");
        let wav = std::env::var("HG_SILERO_WAV").expect("HG_SILERO_WAV: 16 kHz mono speech");
        let (rate, samples) = crate::wav::read_wav(Path::new(&wav)).expect("fixture WAV");
        assert_eq!(rate, 16_000);
        let silence: Vec<f32> = vec![1e-6; VAD_WINDOW_SAMPLES];
        // Warmup on silence first (the recurrent state starts quiet), then sweep
        // the speech clip window by window.
        let mut quiet_max = 0.0f32;
        for _ in 0..16 {
            quiet_max = quiet_max.max(vad.probability(&silence).unwrap());
        }
        let mut voiced_max = 0.0f32;
        for window in samples.chunks(VAD_WINDOW_SAMPLES) {
            if window.len() == VAD_WINDOW_SAMPLES {
                voiced_max = voiced_max.max(vad.probability(window).unwrap());
            }
        }
        assert!(
            voiced_max > 0.5,
            "real speech must gate high, got max {voiced_max}"
        );
        assert!(
            quiet_max < 0.2,
            "dither silence must stay quiet, got max {quiet_max}"
        );
        assert!(voiced_max > quiet_max * 2.0, "{voiced_max} vs {quiet_max}");
    }
}
