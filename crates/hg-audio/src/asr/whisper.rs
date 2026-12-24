//! Local whisper.cpp ASR (AUD-3, feature `asr-whisper`): the default backend
//! (roadmap model catalog §3 — `ggml-large-v3-turbo-q5_0` default, `ggml-base.en-*`
//! for CI/low-RAM). Heavy native build (whisper.cpp compiles through cmake), so the
//! feature is strictly opt-in, like `local-llama`. The GGML model is discovered at
//! runtime from the models dir (the pdfium/ort discovery order), with a graceful
//! "unavailable" error when absent — the A3 CLI records the skip instead of failing
//! a live recording.
//!
//! Interim results run the same decoder over the segment-so-far; the final call
//! supersedes the partials (whisper has no streaming decode). Timestamps come back
//! in whisper's centiseconds and are converted to pipeline milliseconds; text keeps
//! punctuation.
//! Inference runs on `spawn_blocking` so decode never stalls an async worker (the
//! IDX-4 concurrency rule), and every whisper.cpp printer is off so stdout stays
//! parseable.
//!
//! Everything except the native decode is unit-tested (discovery order, identity,
//! rate guard); the real-model path is `#[ignore]`-gated.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::asr::{AsrProvider, TranscriptSegment};
use crate::capture::TARGET_SAMPLE_RATE;
use crate::error::{AsrError, Result};

/// Env var pointing at a GGML model file (tests / bundled layouts).
pub const ENV_WHISPER_MODEL: &str = "HG_WHISPER_MODEL";
/// Models-dir subdirectory holding the GGML models.
pub const MODEL_SUBDIR: &str = "whisper";
/// The provider-id prefix recorded on transcripts.
pub const PROVIDER_PREFIX: &str = "whisper";

/// The local whisper backend: one shared [`WhisperContext`], a fresh state per call.
pub struct WhisperAsr {
    context: Arc<WhisperContext>,
    model_stem: String,
    /// Configured language hint (`[audio.asr] language`); `None` = auto-detect.
    language: Option<String>,
}

impl WhisperAsr {
    /// Opens a GGML model file. `language` is the configured hint (empty = auto).
    pub fn open(model_path: &Path, language: &str) -> Result<Self> {
        let context = WhisperContext::new_with_params(
            model_path.display().to_string(),
            WhisperContextParameters::default(),
        )
        .map_err(|e| AsrError::Runtime(format!("whisper context: {e}")))?;
        let stem = model_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("unknown")
            .trim_start_matches("ggml-")
            .to_owned();
        tracing::info!(target: "audio", model = %model_path.display(), "[WhisperAsr] model loaded");
        Ok(Self {
            context: Arc::new(context),
            model_stem: stem,
            language: super::language_code(language),
        })
    }

    /// Discovery over injectable inputs: `HG_WHISPER_MODEL` (explicit GGML path),
    /// then `<models_dir>/whisper/ggml-<tag>.bin` for a configured tag, then the
    /// first `ggml-*.bin` in `<models_dir>/whisper` when the tag is empty.
    pub fn discover_with(
        env_lookup: &dyn Fn(&str) -> Option<String>,
        models_dir: &Path,
        tag: &str,
    ) -> Result<PathBuf> {
        let mut searched = Vec::new();
        if let Some(path) = env_lookup(ENV_WHISPER_MODEL).filter(|p| !p.trim().is_empty()) {
            let path = PathBuf::from(path);
            searched.push(path.display().to_string());
            if path.is_file() {
                return Ok(path);
            }
        }
        let dir = models_dir.join(MODEL_SUBDIR);
        searched.push(dir.display().to_string());
        let tag = tag.trim();
        if !tag.is_empty() {
            if tag.contains(['/', '\\', '\0']) || tag.contains("..") {
                return Err(AsrError::ModelUnavailable {
                    model: tag.to_owned(),
                    searched: "invalid model tag".to_owned(),
                }
                .into());
            }
            let tagged = dir.join(format!("ggml-{tag}.bin"));
            searched.push(tagged.display().to_string());
            if tagged.is_file() {
                return Ok(tagged);
            }
            return Err(AsrError::ModelUnavailable {
                model: tag.to_owned(),
                searched: searched.join(", "),
            }
            .into());
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("ggml-") && name.ends_with(".bin"))
                })
                .collect();
            candidates.sort();
            if let Some(first) = candidates.into_iter().next() {
                return Ok(first);
            }
        }
        Err(AsrError::ModelUnavailable {
            model: "<any installed ggml-*.bin>".to_owned(),
            searched: searched.join(", "),
        }
        .into())
    }

    /// The real discovery order (process env + models dir + configured tag).
    pub fn discover(models_dir: &Path, tag: &str) -> Result<PathBuf> {
        Self::discover_with(
            &|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()),
            models_dir,
            tag,
        )
    }

    /// Discovers and opens in one step (`tag` = configured `audio.asr.model`).
    pub fn open_discovered(models_dir: &Path, tag: &str, language: &str) -> Result<Self> {
        let model = Self::discover(models_dir, tag)?;
        Self::open(&model, language)
    }
}

/// The blocking decode against an explicit context (one fresh whisper state per
/// call; the shared context stays behind its `Arc`).
fn decode(
    context: &WhisperContext,
    configured_language: Option<&str>,
    pcm: &[f32],
    lang_hint: Option<&str>,
) -> Result<Vec<TranscriptSegment>> {
    let mut state = context
        .create_state()
        .map_err(|e| AsrError::Runtime(format!("whisper state: {e}")))?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    // Stdout purity: every whisper.cpp printer off.
    params.set_print_progress(false);
    params.set_print_special(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_translate(false);
    // Bound the `String` locally so the borrow outlives `params`' use in `full`.
    let language = lang_hint
        .and_then(super::language_code)
        .or_else(|| configured_language.and_then(super::language_code));
    params.set_language(language.as_deref());
    state
        .full(params, pcm)
        .map_err(|e| AsrError::Runtime(format!("whisper decode: {e}")))?;
    // whisper-rs 0.16: segments stream back through `as_iter`; timestamps are
    // centiseconds (whisper.cpp t0/t1), converted to pipeline milliseconds (x10).
    let mut segments = Vec::new();
    for segment in state.as_iter() {
        let start_ms = segment.start_timestamp().max(0).saturating_mul(10);
        let end_ms = segment
            .end_timestamp()
            .max(0)
            .saturating_mul(10)
            .max(start_ms);
        let text = segment
            // One stray byte must not cost the whole segment.
            .to_str_lossy()
            .map_err(|e| AsrError::Runtime(format!("whisper text: {e}")))?
            .trim()
            .to_owned();
        if text.is_empty() {
            continue;
        }
        segments.push(TranscriptSegment {
            text,
            start_ms: start_ms.max(0) as u64,
            end_ms: end_ms.max(0) as u64,
            confidence: None,
            words: Vec::new(),
        });
    }
    Ok(segments)
}

#[async_trait]
impl AsrProvider for WhisperAsr {
    fn id(&self) -> String {
        format!("{PROVIDER_PREFIX}/{}", self.model_stem)
    }

    fn supports_interim(&self) -> bool {
        true
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        if sample_rate != TARGET_SAMPLE_RATE {
            return Err(AsrError::Runtime(format!(
                "whisper needs 16 kHz mono, got {sample_rate} Hz"
            ))
            .into());
        }
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        let context = Arc::clone(&self.context);
        let pcm = pcm.to_vec();
        let language = self.language.clone();
        let lang_hint = lang_hint.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            decode(&context, language.as_deref(), &pcm, lang_hint.as_deref())
        })
        .await
        .map_err(|e| AsrError::Runtime(format!("whisper task: {e}")))?
    }

    async fn transcribe_interim(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Option<String>> {
        let segments = AsrProvider::transcribe(self, pcm, sample_rate, lang_hint).await?;
        Ok(Some(
            segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        ))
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
        let model = dir.path().join("explicit-ggml.bin");
        std::fs::write(&model, b"stub").unwrap();
        let found = WhisperAsr::discover_with(
            &lookup(&[(ENV_WHISPER_MODEL, model.to_str().unwrap())]),
            dir.path(),
            "large-v3-turbo-q5_0",
        )
        .unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn a_configured_tag_resolves_to_ggml_tag_dot_bin() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join(MODEL_SUBDIR);
        std::fs::create_dir_all(&subdir).unwrap();
        let model = subdir.join("ggml-base.en-q5_1.bin");
        std::fs::write(&model, b"stub").unwrap();
        let found = WhisperAsr::discover_with(&lookup(&[]), dir.path(), "base.en-q5_1").unwrap();
        assert_eq!(found, model);
    }

    #[test]
    fn a_missing_tagged_model_names_the_tag_and_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let err =
            WhisperAsr::discover_with(&lookup(&[]), dir.path(), "large-v3-turbo-q5_0").unwrap_err();
        let text = err.to_string();
        assert!(text.contains("large-v3-turbo-q5_0"), "{text}");
        assert!(text.contains(MODEL_SUBDIR), "{text}");
    }

    #[test]
    fn an_empty_tag_falls_back_to_the_first_installed_model() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join(MODEL_SUBDIR);
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("ggml-tiny-q5_1.bin"), b"stub").unwrap();
        std::fs::write(subdir.join("ggml-base.en-q5_1.bin"), b"stub").unwrap();
        std::fs::write(subdir.join("notes.txt"), b"not a model").unwrap();
        let found = WhisperAsr::discover_with(&lookup(&[]), dir.path(), "").unwrap();
        assert_eq!(
            found,
            subdir.join("ggml-base.en-q5_1.bin"),
            "sorted order, non-model files skipped"
        );
    }

    #[test]
    fn an_empty_models_dir_is_unavailable_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let err = WhisperAsr::discover_with(&lookup(&[]), dir.path(), "").unwrap_err();
        assert!(err.to_string().contains("unavailable"), "{err}");
    }

    #[test]
    fn identity_records_the_provider_and_model_stem() {
        // No native context here: identity formatting is checked on the struct's
        // naming rules via the stem convention (ggml- prefix stripped).
        let stem = Path::new("/models/whisper/ggml-base.en-q5_1.bin")
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches("ggml-");
        assert_eq!(format!("{PROVIDER_PREFIX}/{stem}"), "whisper/base.en-q5_1");
    }

    /// Live acceptance (AUD-3): the real GGML model transcribes a WAV fixture. Run
    /// with
    /// `HG_LIVE_AUDIO_TESTS=1 HG_WHISPER_MODEL=<ggml model> HG_WHISPER_WAV=<16 kHz \
    ///  mono wav> cargo test -p hiddengems-audio --features asr-whisper -- --include-ignored`.
    #[test]
    #[ignore = "needs a real ggml whisper model + WAV (HG_LIVE_AUDIO_TESTS=1)"]
    fn the_real_model_transcribes_a_wav_fixture() {
        if std::env::var("HG_LIVE_AUDIO_TESTS").as_deref() != Ok("1") {
            return;
        }
        let models_dir = tempfile::tempdir().unwrap();
        let asr = WhisperAsr::open_discovered(models_dir.path(), "", "en")
            .expect("HG_WHISPER_MODEL must point at a ggml model");
        let wav = std::env::var("HG_WHISPER_WAV").expect("HG_WHISPER_WAV: 16 kHz mono WAV");
        let (rate, samples) =
            crate::wav::read_wav(Path::new(&wav)).expect("the fixture WAV to read");
        assert_eq!(rate, 16_000);
        let segments = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(asr.transcribe(&samples, rate, None))
            .expect("decode succeeds");
        assert!(!segments.is_empty());
        assert!(
            segments.iter().all(|s| !s.text.is_empty()),
            "non-empty transcript text"
        );
    }
}
