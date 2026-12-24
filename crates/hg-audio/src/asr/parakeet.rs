//! Parakeet on ONNX Runtime (AUD-3, feature `asr-parakeet`): the default transcriber.
//!
//! On 12 AMI meeting clips it got 21% of the words wrong, whisper small 33%. It also gives
//! the time of each word, which is needed to split a line between two speakers. It knows
//! 25 European languages; [`speaks`] says which, and whisper does the others.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use parakeet_rs::{ParakeetTDT, TimedToken, TimestampMode, Transcriber as _};

use crate::asr::{AsrProvider, TranscriptSegment, Word, language_code};
use crate::capture::TARGET_SAMPLE_RATE;
use crate::error::{AsrError, Result};

/// The folder in the models folder, as the catalog names it.
pub const MODEL_SUBDIR: &str = hiddengems_core::models::PARAKEET_MODEL_NAME;
const FILES: [&str; 3] = [
    "encoder-model.int8.onnx",
    "decoder_joint-model.int8.onnx",
    "vocab.txt",
];
const LANGUAGES: &str =
    "bg cs da de el en es et fi fr hr hu it lt lv mt nl pl pt ro ru sk sl sv uk";
/// Leaves the other cores to the call that is being recorded. 28 times faster than speech
/// with these on an M4 Max.
const THREADS: usize = 4;
/// The model has no frame for anything shorter.
const SHORTEST: usize = TARGET_SAMPLE_RATE as usize / 5;

/// Whether the model knows the language of a hint. Blank means "find out", which it does.
pub fn speaks(hint: &str) -> bool {
    language_code(hint).is_none_or(|code| code == "auto" || LANGUAGES.split(' ').any(|l| l == code))
}

pub struct ParakeetAsr {
    model: Arc<Mutex<ParakeetTDT>>,
}

impl ParakeetAsr {
    pub fn installed(models_dir: &Path) -> bool {
        let dir = models_dir.join(MODEL_SUBDIR);
        FILES.iter().all(|file| dir.join(file).is_file())
    }

    /// Loads the model. `ort_dylib` as in [`crate::silero::SileroVad::open`].
    pub fn open(models_dir: &Path, ort_dylib: Option<&Path>) -> Result<Self> {
        let dir = models_dir.join(MODEL_SUBDIR);
        if !Self::installed(models_dir) {
            return Err(AsrError::ModelUnavailable {
                model: MODEL_SUBDIR.to_owned(),
                searched: dir.display().to_string(),
            }
            .into());
        }
        let environment =
            hiddengems_core::onnx::environment(ort_dylib).map_err(|e| failed("runtime", e))?;
        let model = crate::execution::open(environment, THREADS, |config| {
            ParakeetTDT::from_pretrained(&dir, Some(config))
        })
        .map_err(|e| failed("loading", e))?;
        tracing::info!(target: "audio", model = %dir.display(), "Parakeet loaded");
        Ok(Self {
            model: Arc::new(Mutex::new(model)),
        })
    }
}

fn failed(what: &str, error: impl std::fmt::Display) -> AsrError {
    AsrError::Runtime(format!("parakeet {what}: {error}"))
}

#[async_trait]
impl AsrProvider for ParakeetAsr {
    fn id(&self) -> String {
        "parakeet/ultra-int8".to_owned()
    }

    fn supports_interim(&self) -> bool {
        true
    }

    /// The model recognizes the language itself, so the hint has no use here.
    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        if sample_rate != TARGET_SAMPLE_RATE {
            return Err(failed("input", format!("needs 16 kHz mono, got {sample_rate} Hz")).into());
        }
        if pcm.len() < SHORTEST {
            return Ok(Vec::new());
        }
        let (model, pcm) = (Arc::clone(&self.model), pcm.to_vec());
        let heard = tokio::task::spawn_blocking(move || {
            // A panic in an earlier call left nothing half done that this one would use.
            let mut model = model
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            model.transcribe_samples(pcm, sample_rate, 1, Some(TimestampMode::Words))
        })
        .await
        .map_err(|e| failed("task", e))?
        .map_err(|e| failed("decoding", e))?;
        Ok(sentences(&heard.tokens))
    }

    async fn transcribe_interim(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Option<String>> {
        let heard = self.transcribe(pcm, sample_rate, lang_hint).await?;
        let texts: Vec<String> = heard.into_iter().map(|segment| segment.text).collect();
        Ok(Some(texts.join(" ")))
    }
}

fn sentences(tokens: &[TimedToken]) -> Vec<TranscriptSegment> {
    let ms = |seconds: f32| (seconds.max(0.0) * 1000.0).round() as u64;
    let mut words: Vec<Word> = Vec::with_capacity(tokens.len());
    for token in tokens {
        let text = token.text.trim();
        // Punctuation arrives by itself, and takes no time to say.
        if text.chars().all(|c| ".,?!;:".contains(c))
            && let Some(before) = words.last_mut()
        {
            before.text.push_str(text);
        } else if !text.is_empty() {
            words.push(Word {
                text: text.to_owned(),
                start_ms: ms(token.start),
                end_ms: ms(token.end).max(ms(token.start)),
            });
        }
    }
    words
        .split_inclusive(|word| word.text.ends_with(['.', '?', '!']))
        .filter_map(|words| TranscriptSegment::from_words(words.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_sentences_with_times() {
        let token = |text: &str, start, end| TimedToken {
            text: text.into(),
            start,
            end,
        };
        let heard = sentences(&[
            token("We", 0.08, 0.2),
            token("ship", 0.24, 0.6),
            token(" ", 0.6, 0.6),
            token(".", 0.7, 0.9),
            token("When?", 1.2, 1.52),
            token("Fri", 2.0, 2.2),
        ]);
        let texts: Vec<&str> = heard.iter().map(|segment| &*segment.text).collect();
        assert_eq!(texts, ["We ship.", "When?", "Fri"]);
        assert_eq!((heard[0].start_ms, heard[0].end_ms), (80, 600));
        assert_eq!((heard[0].words[1].start_ms, heard[0].words.len()), (240, 2));
        assert!(sentences(&[]).is_empty());
    }

    #[test]
    fn languages_it_does_not_know_are_left_to_others() {
        for hint in ["", "auto", "en-US", "DE", "pt_BR"] {
            assert!(speaks(hint), "{hint:?}");
        }
        for hint in ["ja", "zh-CN", "ar", "e"] {
            assert!(!speaks(hint), "{hint:?}");
        }
    }

    #[test]
    fn a_missing_model_is_named() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!ParakeetAsr::installed(dir.path()));
        let error = ParakeetAsr::open(dir.path(), None).err().unwrap();
        assert!(error.to_string().contains("parakeet"), "{error}");
    }

    /// Run with `HG_MODELS_DIR=... HG_ORT_DYLIB=... HG_SPEECH_WAV=... cargo test -p
    /// hiddengems-audio --features asr-parakeet -- --ignored parakeet --nocapture`.
    #[tokio::test]
    #[ignore = "needs the downloaded model and a 16 kHz mono WAV file"]
    async fn the_real_parakeet_transcribes() {
        let var = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        let asr = ParakeetAsr::open(&var("HG_MODELS_DIR"), Some(&var("HG_ORT_DYLIB"))).unwrap();
        let (rate, pcm) = crate::wav::read_wav(&var("HG_SPEECH_WAV")).unwrap();
        let begun = std::time::Instant::now();
        let heard = asr.transcribe(&pcm, rate, None).await.unwrap();
        println!("{:?} for {} s", begun.elapsed(), pcm.len() / rate as usize);
        for segment in &heard {
            println!(
                "{:>6}-{:<6} {}",
                segment.start_ms, segment.end_ms, segment.text
            );
        }
        assert!(heard.iter().all(|segment| !segment.words.is_empty()));
        assert!(heard.windows(2).all(|two| two[0].end_ms <= two[1].start_ms));
        // What a short cough between two silences gives the model.
        for length in [SHORTEST, 4_000, 8_000] {
            asr.transcribe(&vec![0.001; length], rate, None)
                .await
                .unwrap();
        }
    }
}
