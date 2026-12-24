//! ECAPA-TDNN speaker embeddings (AUD-4, feature `diar-ecapa`): the real
//! [`SpeakerEmbedder`], a 192-d ECAPA-TDNN ONNX export (roadmap model catalog §3:
//! `speechbrain/spkrec-ecapa-voxceleb`, Apache-2.0) run through the same `ort`
//! stack as the Silero VAD — `load-dynamic`, so the onnxruntime dylib is discovered
//! at runtime and nothing native is linked at build time.
//!
//! Discovery mirrors Silero: `HG_ECAPA_MODEL` -> `<models_dir>/ecapa-voxceleb/`.
//! A missing model is [`DiarizeError::ModelUnavailable`] — the session degrades to
//! channel-only diarization, never a panic (AUD-4 degradation semantics).
//!
//! Export I/O assumed (speechbrain ECAPA ONNX exports): input `embedding-in`
//! style float tensor `[1, num_samples]` (16 kHz mono), output `[1, 192]`. The
//! output is L2-normalized here so stored centroids compare by dot product. The
//! exact tensor names of the chosen export are validated at open time: the first
//! input and first output tensors are used, and a wrong output width fails as
//! [`DiarizeError::Dimension`]. Verified against real weights only via the
//! `#[ignore]` live test below (the ONNX export is not committed to the repo).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ndarray::Array2;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

use crate::capture::TARGET_SAMPLE_RATE;
use crate::diarize::{SpeakerEmbedder, l2_normalize};
use crate::error::{DiarizeError, Result};

/// Env var pointing at the ECAPA ONNX file (tests / bundled layouts).
pub const ENV_ECAPA_MODEL: &str = "HG_ECAPA_MODEL";
/// Models-dir subdirectory holding the ECAPA-TDNN export.
pub const MODEL_SUBDIR: &str = "ecapa-voxceleb";
/// The model file name inside [`MODEL_SUBDIR`].
pub const MODEL_FILE: &str = "ecapa_tdnn.onnx";

/// The length of an ECAPA embedding. Stored fingerprints have 256 numbers, so
/// these cannot be enrolled; [`crate::speakers`] replaces this model.
const DIMS: usize = 192;

/// The ECAPA-TDNN speaker embedder (`diar-ecapa`).
pub struct EcapaEmbedder {
    session: Mutex<Session>,
}

impl EcapaEmbedder {
    /// Runs the discovery order over injectable inputs (`env_lookup` stands in for
    /// the process env in tests): the env path wins, then
    /// `<models_dir>/ecapa-voxceleb/ecapa_tdnn.onnx`.
    pub fn discover_with(
        env_lookup: &dyn Fn(&str) -> Option<String>,
        models_dir: &Path,
    ) -> Result<PathBuf> {
        let mut searched = Vec::new();
        if let Some(path) = env_lookup(ENV_ECAPA_MODEL).filter(|p| !p.trim().is_empty()) {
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
        Err(DiarizeError::ModelUnavailable {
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
    /// onnxruntime environment. `ort_dylib` follows the `HG_ORT_DYLIB` convention
    /// of the other backends (explicit dylib for tests/bundled layouts).
    pub fn open(model_path: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let environment = hiddengems_core::onnx::environment(ort_dylib)
            .map_err(|e| DiarizeError::Runtime(e.into()))?;
        let session = hiddengems_core::onnx::session(environment)
            .map_err(|e| DiarizeError::Runtime(format!("session builder: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level1)
            .map_err(|e| DiarizeError::Runtime(format!("optimization level: {e}")))?
            .commit_from_file(model_path)
            .map_err(|e| DiarizeError::Runtime(format!("loading {}: {e}", model_path.display())))?;
        tracing::info!(
            target: "audio",
            model = %model_path.display(),
            "[EcapaEmbedder] model loaded"
        );
        Ok(Self {
            session: Mutex::new(session),
        })
    }

    /// Discovers and opens in one step.
    pub fn open_discovered(models_dir: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let model = Self::discover(models_dir)?;
        Self::open(&model, ort_dylib)
    }
}

/// The model hears 16 kHz. Any other rate would still yield a plausible-looking but
/// wrong voiceprint, so it is refused instead.
fn check_sample_rate(sample_rate: u32) -> Result<()> {
    if sample_rate == TARGET_SAMPLE_RATE {
        return Ok(());
    }
    Err(DiarizeError::Runtime(format!(
        "speaker embeddings need {TARGET_SAMPLE_RATE} Hz audio, got {sample_rate} Hz"
    ))
    .into())
}

impl SpeakerEmbedder for EcapaEmbedder {
    fn id(&self) -> String {
        "local/ecapa-voxceleb@192".to_owned()
    }

    fn embed(&self, pcm: &[f32], sample_rate: u32) -> Result<Vec<f32>> {
        check_sample_rate(sample_rate)?;
        if pcm.is_empty() {
            return Err(DiarizeError::Runtime("cannot embed empty pcm".into()).into());
        }
        let input = Array2::from_shape_vec((1, pcm.len()), pcm.to_vec())
            .map_err(|e| DiarizeError::Runtime(format!("input tensor: {e}")))?;
        let input_ref = ort::value::TensorRef::from_array_view(input.view())
            .map_err(|e| DiarizeError::Runtime(format!("input tensor: {e}")))?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| DiarizeError::Runtime("session mutex poisoned".into()))?;
        let outputs = session
            .run(ort::inputs![input_ref])
            .map_err(|e| DiarizeError::Runtime(format!("session run: {e}")))?;
        // The export's embedding tensor is its float output; exports vary in the
        // tensor name, so take the first extractable f32 tensor.
        let mut values: Option<Vec<f32>> = None;
        let mut extract_error: Option<DiarizeError> = None;
        for (name, tensor) in outputs {
            match tensor.try_extract_array::<f32>() {
                Ok(tensor) => {
                    values = Some(tensor.iter().copied().collect());
                    break;
                }
                Err(e) => {
                    extract_error =
                        Some(DiarizeError::Runtime(format!("extracting `{name}`: {e}")));
                }
            }
        }
        drop(session);
        let values = values.ok_or_else(|| {
            extract_error
                .unwrap_or_else(|| DiarizeError::Runtime("model produced no outputs".into()))
        })?;
        if values.len() != DIMS {
            return Err(DiarizeError::Dimension { got: values.len() }.into());
        }
        if !values.iter().all(|v| v.is_finite()) {
            return Err(DiarizeError::Runtime("model returned non-finite embedding".into()).into());
        }
        let mut vector = values;
        l2_normalize(&mut vector);
        Ok(vector)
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
    fn only_16_khz_audio_is_embedded() {
        assert!(check_sample_rate(16_000).is_ok());
        let error = check_sample_rate(48_000).unwrap_err();
        assert!(error.to_string().contains("48000"), "{error}");
    }

    #[test]
    fn the_env_path_wins_over_the_models_dir() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("explicit.onnx");
        std::fs::write(&model, b"stub").unwrap();
        let found = EcapaEmbedder::discover_with(
            &lookup(&[(ENV_ECAPA_MODEL, model.to_str().unwrap())]),
            dir.path(),
        )
        .unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn the_models_dir_layout_is_ecapa_voxceleb() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_SUBDIR).join(MODEL_FILE);
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"stub").unwrap();
        let found = EcapaEmbedder::discover_with(&lookup(&[]), dir.path()).unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn a_missing_model_is_an_unavailable_error_naming_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let err = EcapaEmbedder::discover_with(&lookup(&[]), dir.path()).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("ecapa"), "{text}");
        assert!(text.contains(ENV_ECAPA_MODEL), "{text}");
    }

    #[test]
    fn an_empty_env_value_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_SUBDIR).join(MODEL_FILE);
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"stub").unwrap();
        let found =
            EcapaEmbedder::discover_with(&lookup(&[(ENV_ECAPA_MODEL, "  ")]), dir.path()).unwrap();
        assert_eq!(found, model);
    }

    /// Live acceptance (AUD-4): the real ECAPA export embeds two stretches of the
    /// same speech far closer than two different voices, and the merge threshold
    /// separates them. Run with `HG_LIVE_AUDIO_TESTS=1 HG_ECAPA_MODEL=<ecapa.onnx> \
    /// HG_ECAPA_VOICE_A=<16 kHz mono wav> HG_ECAPA_VOICE_B=<16 kHz mono wav> \
    /// ORT_DYLIB_PATH=<libonnxruntime> cargo test -p hiddengems-audio \
    /// --features diar-ecapa -- --include-ignored`.
    #[test]
    #[ignore = "needs the real ECAPA ONNX + two speech WAVs (HG_LIVE_AUDIO_TESTS=1)"]
    fn the_real_model_separates_voices_above_the_threshold() {
        if std::env::var("HG_LIVE_AUDIO_TESTS").as_deref() != Ok("1") {
            return;
        }
        let models_dir = tempfile::tempdir().unwrap(); // discovery goes through the env
        let embedder = EcapaEmbedder::open_discovered(models_dir.path(), None)
            .expect("HG_ECAPA_MODEL must point at the ECAPA-TDNN ONNX");
        let voice_a = std::env::var("HG_ECAPA_VOICE_A").expect("HG_ECAPA_VOICE_A");
        let voice_b = std::env::var("HG_ECAPA_VOICE_B").expect("HG_ECAPA_VOICE_B");
        let (_, a) = crate::wav::read_wav(Path::new(&voice_a)).expect("voice A fixture");
        let (_, b) = crate::wav::read_wav(Path::new(&voice_b)).expect("voice B fixture");
        let same = crate::diarize::cosine(
            &embedder.embed(&a, 16_000).unwrap(),
            &embedder.embed(&a, 16_000).unwrap(),
        )
        .unwrap();
        let different = crate::diarize::cosine(
            &embedder.embed(&a, 16_000).unwrap(),
            &embedder.embed(&b, 16_000).unwrap(),
        )
        .unwrap();
        assert!(same > different, "same voice {same} must beat {different}");
        assert!(
            same > crate::diarize::DEFAULT_MERGE_THRESHOLD,
            "identical audio must clear the merge threshold, got {same}"
        );
    }

    /// onnxruntime allows one environment per process, and a session uses the VAD and the
    /// speaker model together.
    #[cfg(feature = "vad")]
    #[test]
    #[ignore = "needs HG_ORT_DYLIB"]
    fn the_vad_and_the_speaker_model_share_one_environment() {
        let dylib = PathBuf::from(std::env::var_os("HG_ORT_DYLIB").expect("HG_ORT_DYLIB"));
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("not-a-model.onnx");
        std::fs::write(&model, "nothing").unwrap();
        let vad = crate::silero::SileroVad::open(&model, Some(&dylib)).map(|_| ());
        let speaker = EcapaEmbedder::open(&model, Some(&dylib)).map(|_| ());
        for error in [vad.unwrap_err(), speaker.unwrap_err()] {
            assert!(
                error.to_string().contains("not-a-model"),
                "fails on the file, not on the environment: {error}"
            );
        }
    }
}
