//! The local ONNX embedding provider (IDX-4, feature `local-onnx`): the offline-first
//! default (invariant 9).
//!
//! Runs `onnx-community/embeddinggemma-2-ONNX` (`onnx/model.onnx` + `_data`) through
//! `ort` with `load-dynamic`, so nothing is linked at build time: the onnxruntime dylib
//! is user-provided (or found by name in the usual library paths). Text is task-prefixed
//! (`hiddengems_core::prefix`, invariant 3), tokenized with the same SentencePiece model
//! the chunker uses, and the 768-d `sentence_embedding` output is L2-normalized here
//! (invariant 2), making stored dot products equal cosine.
//!
//! Real-weights tests are `#[ignore]`d so `cargo test --workspace` never needs the
//! ~1 GB model: run them with
//! `cargo test -p hiddengems-providers --features local-onnx -- --include-ignored`
//! after setting `HG_TEST_MODEL_DIR` (directory with `model.onnx`, `model.onnx_data`,
//! `tokenizer.model`) and `HG_ORT_DYLIB` (path to `libonnxruntime.dylib`).

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ndarray::Array2;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use hiddengems_core::chunk::Tokenizer;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider, TaskHint};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::prefix;

use super::local_vision::{TOKEN_WIDTH, VisionEncoder, picture_ids};
use super::vectors::l2_normalize;

/// The provider id (invariant 1: recorded on every embedding row). It names the vector
/// space, not the runtime. `local/embeddinggemma-2-onnx@768` is retired: those vectors
/// were computed without `<bos>`/`<eos>` and must never be compared with these.
pub const MODEL_ID: &str = "local/embeddinggemma-2@768";
/// The HF repo the ONNX export is pinned to (08-models HF map).
pub const HF_REPO: &str = "onnx-community/embeddinggemma-2-ONNX";
/// Native output dimension of EmbeddingGemma 2.
pub const DIMENSIONS: u32 = 768;
/// Texts accepted per `embed` call, which also paces the indexing throttle. Not the
/// tensor batch: the session always runs one text at a time (see [`LocalOnnxInner`]).
pub const DEFAULT_MAX_BATCH: usize = 32;
/// Indexing runs in the background. On an M4 Max, two threads embedded a 480-token chunk
/// about as fast as onnxruntime's one-per-core default for a third of the CPU time.
const INTRA_THREADS: usize = 2;
/// `HG_*`-style test overrides, documented in the module docs.
pub const ENV_MODEL_DIR: &str = "HG_TEST_MODEL_DIR";
pub const ENV_ORT_DYLIB: &str = "HG_ORT_DYLIB";

/// Runs one text per session call. Batching 32 chunks was no faster per text on CPU and
/// peaked at several GB, because activations scale with batch x longest sequence.
struct LocalOnnxInner {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    vision: Option<Arc<VisionEncoder>>,
}

/// The local embedder: one ONNX session + one SentencePiece tokenizer.
pub struct LocalOnnxProvider {
    inner: Arc<LocalOnnxInner>,
    max_batch: usize,
}

impl LocalOnnxProvider {
    /// Opens the model set in `model_dir`: `model.onnx`, `model.onnx_data` and
    /// `tokenizer.model`, as `models::ensure_model` (IDX-4) lays it out.
    /// With `vision` it takes pictures too.
    pub fn open(
        model_dir: &Path,
        ort_dylib: Option<&Path>,
        max_batch: usize,
        vision: Option<Arc<VisionEncoder>>,
    ) -> Result<Self> {
        let environment = hiddengems_core::onnx::environment(ort_dylib).map_err(provider_error)?;
        let model_path = model_dir.join("model.onnx");
        let session = hiddengems_core::onnx::session(environment)
            .map_err(|e| provider_error(format!("session builder: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level1)
            .map_err(|e| provider_error(format!("optimization level: {e}")))?
            .with_intra_threads(INTRA_THREADS)
            .map_err(|e| provider_error(format!("intra-op threads: {e}")))?
            // Idle workers must sleep, not burn a core waiting for the next chunk.
            .with_intra_op_spinning(false)
            .map_err(|e| provider_error(format!("intra-op spinning: {e}")))?
            // Input length varies per text, so a cached allocation plan only costs memory.
            .with_memory_pattern(false)
            .map_err(|e| provider_error(format!("memory pattern: {e}")))?
            .commit_from_file(&model_path)
            .map_err(|e| provider_error(format!("loading {}: {e}", model_path.display())))?;
        let tokenizer = Tokenizer::open(model_dir.join("tokenizer.model"))?;
        tracing::info!(
            target: "local_onnx",
            model = %model_path.display(),
            vocab = tokenizer.vocab_size(),
            max_batch,
            "[LocalOnnxProvider] model loaded"
        );
        Ok(Self {
            inner: Arc::new(LocalOnnxInner {
                session: Mutex::new(session),
                tokenizer,
                vision,
            }),
            max_batch: max_batch.max(1),
        })
    }

    /// Embeds one input on the calling thread.
    #[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
    pub(super) fn embed_one(&self, input: &EmbedInput) -> Result<Vec<f32>> {
        self.inner.run_one(input)
    }
}

/// The ids the model sees for one input: `<bos>` + prefixed text + `<eos>`, the framing
/// EmbeddingGemma 2 was trained with (`post_processor` in its `tokenizer.json`).
pub(super) fn token_ids(tokenizer: &Tokenizer, input: &EmbedInput) -> Result<Vec<i64>> {
    let (Some(bos), Some(eos)) = (tokenizer.bos_id(), tokenizer.eos_id()) else {
        return Err(provider_error("tokenizer.model defines no <bos>/<eos>"));
    };
    let mut body = tokenizer.encode(&prefix::apply_prefix(input)?)?;
    if body.len() > MAX_SEQUENCE - 2 {
        tracing::warn!(
            target: "local_onnx",
            "the model reads {MAX_SEQUENCE} tokens, the rest of a text with {} is not searchable",
            body.len()
        );
        body.truncate(MAX_SEQUENCE - 2);
    }
    let framed = std::iter::once(bos).chain(body).chain(std::iter::once(eos));
    Ok(framed.map(i64::from).collect())
}

impl LocalOnnxInner {
    /// Embeds one text or picture and returns its L2-normalized vector.
    fn run_one(&self, input: &EmbedInput) -> Result<Vec<f32>> {
        let Some(picture) = &input.image else {
            let ids = token_ids(&self.tokenizer, input)?;
            return self.run(ids, Array2::zeros((0, TOKEN_WIDTH)));
        };
        // Its text is left out: the model was trained on pictures alone, and a name such as
        // `scan0012.pdf` says nothing. Search finds names by their words.
        let vision = self
            .vision
            .as_ref()
            .ok_or_else(|| provider_error("a picture without a vision encoder"))?;
        let tokens = vision.tokens(picture)?;
        self.run(picture_ids(tokens.nrows()), tokens)
    }

    /// `picture` holds one row for each picture token in `ids`.
    fn run(&self, ids: Vec<i64>, picture: Array2<f32>) -> Result<Vec<f32>> {
        let ids = Array2::from_shape_vec((1, ids.len()), ids)
            .map_err(|e| provider_error(format!("id tensor shape: {e}")))?;
        let mask = Array2::<i64>::ones(ids.raw_dim());
        let ids_ref = TensorRef::from_array_view(ids.view())
            .map_err(|e| provider_error(format!("id tensor: {e}")))?;
        let mask_ref = TensorRef::from_array_view(mask.view())
            .map_err(|e| provider_error(format!("mask tensor: {e}")))?;
        // Every run has to name the multimodal inputs: the merge node requires them, so
        // what is not there is fed as zero tokens.
        let no_video = Array2::<f32>::zeros((0, TOKEN_WIDTH));
        let no_audio = Array2::<f32>::zeros((0, TOKEN_WIDTH));
        let image_ref = TensorRef::from_array_view(picture.view())
            .map_err(|e| provider_error(format!("image tensor: {e}")))?;
        let video_ref = TensorRef::from_array_view(no_video.view())
            .map_err(|e| provider_error(format!("video tensor: {e}")))?;
        let audio_ref = TensorRef::from_array_view(no_audio.view())
            .map_err(|e| provider_error(format!("audio tensor: {e}")))?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| provider_error("session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs![
                "input_ids" => ids_ref,
                "attention_mask" => mask_ref,
                "image_features" => image_ref,
                "video_features" => video_ref,
                "audio_features" => audio_ref,
            ])
            .map_err(|e| provider_error(format!("session run: {e}")))?;
        let output = outputs
            .get("sentence_embedding")
            .ok_or_else(|| provider_error("model output missing `sentence_embedding` tensor"))?;
        let embedding = output
            .try_extract_array::<f32>()
            .map_err(|e| provider_error(format!("extract: {e}")))?;

        if embedding.shape() != [1, DIMENSIONS as usize] {
            return Err(provider_error(format!(
                "model returned shape {:?}, expected [1, {DIMENSIONS}]",
                embedding.shape()
            )));
        }
        let mut vector: Vec<f32> = embedding.iter().copied().collect();
        if !vector.iter().all(|v| v.is_finite()) {
            return Err(provider_error("output contains non-finite float values"));
        }
        l2_normalize(&mut vector);
        Ok(vector)
    }
}

/// EmbeddingGemma 2's 8k-token context (model card); chunks are far smaller.
const MAX_SEQUENCE: usize = 8_192;

fn provider_error(message: impl Into<String>) -> Error {
    Error::Provider(ProviderError::new("local-onnx", message))
}

#[async_trait]
impl EmbeddingProvider for LocalOnnxProvider {
    fn id(&self) -> EmbeddingModelId {
        MODEL_ID.to_owned()
    }

    fn dimensions(&self) -> u32 {
        DIMENSIONS
    }

    fn max_batch(&self) -> usize {
        self.max_batch
    }

    fn vision_capacity(&self) -> Option<u32> {
        self.inner.vision.as_ref().map(|vision| vision.budget())
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let inner = Arc::clone(&self.inner);
        let owned: Vec<EmbedInput> = inputs.to_vec();
        let vectors = tokio::task::spawn_blocking(move || -> Result<Vec<Vec<f32>>> {
            owned.iter().map(|input| inner.run_one(input)).collect()
        })
        .await
        .map_err(|e| provider_error(format!("inference task failed: {e}")))??;
        tracing::debug!(
            target: "local_onnx",
            inputs = inputs.len(),
            dims = DIMENSIONS,
            "[LocalOnnxProvider] embedded {} inputs at {}-d",
            inputs.len(),
            DIMENSIONS
        );
        Ok(vectors)
    }
}

/// Query-side hint used by the CLI (`search`); documents never carry this.
pub const DEFAULT_QUERY_HINT: TaskHint = TaskHint::Query;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_wiring_matches_the_contract() {
        // Constants the store records per row (invariant 1) must agree with spec 20.
        assert_eq!(DIMENSIONS, 768);
        assert!(MODEL_ID.starts_with("local/"));
        assert!(MODEL_ID.ends_with("@768"));
        assert_eq!(DEFAULT_MAX_BATCH, 32);
        assert_eq!(DEFAULT_QUERY_HINT, TaskHint::Query);
    }

    /// `<bos>` and `<eos>` as `google/embeddinggemma-2`'s `tokenizer.json` numbers them.
    const BOS: i64 = 2;
    const EOS: i64 = 1;

    fn tokenizer() -> Tokenizer {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/tokenizer.model"
        );
        Tokenizer::open(path).expect("the committed tokenizer fixture")
    }

    fn document(text: &str) -> EmbedInput {
        EmbedInput {
            text: Some(text.to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::Document,
            is_query: false,
        }
    }

    #[test]
    fn every_text_is_framed_after_prefixing() {
        let tokenizer = tokenizer();
        let input = document("quarterly budget review");
        let ids = token_ids(&tokenizer, &input).unwrap();
        assert_eq!(ids.first(), Some(&BOS));
        assert_eq!(ids.last(), Some(&EOS));
        let body: Vec<u32> = ids[1..ids.len() - 1].iter().map(|id| *id as u32).collect();
        let prefixed = prefix::apply_prefix(&input).unwrap();
        assert_eq!(body, tokenizer.encode(&prefixed).unwrap());
    }

    #[test]
    fn an_over_long_text_keeps_its_frame_within_the_context() {
        let ids = token_ids(&tokenizer(), &document(&"budget ".repeat(9_000))).unwrap();
        assert_eq!(ids.len(), MAX_SEQUENCE);
        assert_eq!(ids.first(), Some(&BOS));
        assert_eq!(ids.last(), Some(&EOS));
    }
}
