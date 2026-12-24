//! EmbeddingGemma 2 on the Apple Neural Engine (ENG-5, feature `local-coreml`): the same
//! model and vector space as `local_onnx`, with ONNX kept as the fallback.
//!
//! The first time, macOS spends many seconds preparing the model and ONNX answers
//! meanwhile. Later launches load it in about a second and leave ONNX closed, which saves
//! several hundred megabytes. ONNX still opens for texts longer than the largest function
//! and whenever Core ML fails.
//!
//! Model: `FluidInference/embeddinggemma-2-coreml`, the bf16 set. Needs macOS 15.

mod compiled;
mod half;
mod model;
mod table;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use hiddengems_core::chunk::Tokenizer;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider, TaskHint};
use hiddengems_core::error::{Error, ProviderError, Result};

use self::compiled::{
    compiled_model, compiled_path, prepared, save_reference, saved_reference, set_prepared,
};
use self::half::f16_from_f32;
use self::model::Function;
use self::table::TokenTable;
use super::local_onnx::{DIMENSIONS, LocalOnnxProvider, MODEL_ID, token_ids};
use super::local_vision::{PICTURE, TOKEN_WIDTH, VisionEncoder, picture_ids};
use super::vectors::l2_normalize;

/// The files of the model set, relative to its directory.
pub const PACKAGE: &str = "EmbeddingGemma2Text.mlpackage";
pub const TOKEN_TABLE: &str = "embeddings.bf16";
/// Input lengths used, shortest first: questions, then chunks (480 tokens plus prefix and
/// frame). The package has more, but each costs its own Neural Engine compile.
const LENGTHS: [usize; 2] = [64, 512];
/// How closely each function must match ONNX before it is used.
const MIN_COSINE: f32 = 0.999;
/// `<pad>`, masked out of attention and pooling.
const PAD: i64 = 0;

/// How long after opening texts wait for a model that has loaded here before. Well above the usual
/// second, and short enough that a cleared macOS cache does not look like a hang.
const PATIENCE: Duration = Duration::from_secs(4);

/// How many texts a program that ends soon leaves to ONNX first. Loading Core ML takes about as
/// long as ONNX needs for this many passages, so one question is faster without it.
const TEXTS_BEFORE_LOADING: usize = 8;

struct Inner {
    tokenizer: Tokenizer,
    table: TokenTable,
    functions: [OnceLock<Function>; LENGTHS.len()],
    model_dir: PathBuf,
    /// ONNX's vector for the sample text, saved by the first successful setup.
    reference: Option<Vec<f32>>,
    /// This program has loaded the model before, so loading should be quick.
    prepared: bool,
    /// Set when the loading thread is done, whether or not it succeeded.
    settled: (Mutex<bool>, Condvar),
    /// When loading began.
    loading: OnceLock<Instant>,
    /// Texts so far, and how many of them do not start the loading.
    texts: AtomicUsize,
    onnx_first: usize,
    onnx: Mutex<Option<Arc<LocalOnnxProvider>>>,
    onnx_dir: PathBuf,
    ort_dylib: Option<PathBuf>,
    max_batch: usize,
    vision: Option<Arc<VisionEncoder>>,
}

/// The Neural Engine embedder with its ONNX fallback.
pub struct LocalCoreMlProvider {
    inner: Arc<Inner>,
}

impl LocalCoreMlProvider {
    /// Whether this Mac can run the model at all.
    pub fn supported() -> bool {
        model::supported()
    }

    /// Whether this program has done the slow first setup of the set in `model_dir`.
    pub fn prepared(model_dir: &Path) -> bool {
        Self::supported() && compiled_path(model_dir).is_ok_and(|compiled| prepared(&compiled))
    }

    /// Does that setup and waits for it, for programs that are not open long enough to do it on
    /// the side. One that is ended early leaves hundreds of megabytes in the cache of macOS.
    pub fn prepare(model_dir: &Path, onnx_dir: &Path, ort_dylib: Option<&Path>) -> Result<()> {
        Self::inner(model_dir, onnx_dir, ort_dylib, 1, None)?.load()
    }

    /// Opens the Core ML set in `model_dir` over the ONNX set in `onnx_dir`. Core ML loads
    /// on a background thread; the first time, ONNX is opened to answer until then. With
    /// `short_lived`, that thread only starts once there is enough to do.
    pub fn open(
        model_dir: &Path,
        onnx_dir: &Path,
        ort_dylib: Option<&Path>,
        max_batch: usize,
        vision: Option<Arc<VisionEncoder>>,
        short_lived: bool,
    ) -> Result<Self> {
        let mut inner = Self::inner(model_dir, onnx_dir, ort_dylib, max_batch, vision)?;
        if short_lived {
            inner.onnx_first = TEXTS_BEFORE_LOADING;
        }
        let inner = Arc::new(inner);
        inner.expect(0)?;
        Ok(Self { inner })
    }

    fn inner(
        model_dir: &Path,
        onnx_dir: &Path,
        ort_dylib: Option<&Path>,
        max_batch: usize,
        vision: Option<Arc<VisionEncoder>>,
    ) -> Result<Inner> {
        if !Self::supported() {
            return Err(provider_error("needs macOS 15 or newer"));
        }
        let compiled = compiled_path(model_dir)?;
        let reference = saved_reference(&compiled);
        let prepared = reference.is_some() && prepared(&compiled);
        let onnx = match prepared {
            true => None,
            false => Some(Arc::new(LocalOnnxProvider::open(
                onnx_dir,
                ort_dylib,
                max_batch,
                vision.clone(),
            )?)),
        };
        Ok(Inner {
            tokenizer: Tokenizer::open(onnx_dir.join("tokenizer.model"))?,
            table: TokenTable::open(&model_dir.join(TOKEN_TABLE))?,
            functions: Default::default(),
            model_dir: model_dir.to_owned(),
            reference,
            prepared,
            settled: Default::default(),
            loading: OnceLock::new(),
            texts: AtomicUsize::new(0),
            onnx_first: 0,
            onnx: Mutex::new(onnx),
            onnx_dir: onnx_dir.to_owned(),
            ort_dylib: ort_dylib.map(Path::to_owned),
            max_batch: max_batch.max(1),
            vision,
        })
    }

    /// Whether every Core ML function is loaded, so ONNX is out of the way.
    pub fn ready(&self) -> bool {
        self.inner.ready()
    }
}

impl Inner {
    fn ready(&self) -> bool {
        self.functions.iter().all(|slot| slot.get().is_some())
    }

    /// Starts to load Core ML if `more` texts make it worth it.
    fn expect(self: &Arc<Self>, more: usize) -> Result<()> {
        let texts = self.texts.fetch_add(more, Ordering::Relaxed) + more;
        let enough = self.onnx_first == 0 || texts > self.onnx_first;
        if !enough || self.loading.set(Instant::now()).is_err() {
            return Ok(());
        }
        let loading = Arc::clone(self);
        std::thread::Builder::new()
            .name("coreml-load".into())
            .spawn(move || {
                if let Err(error) = loading.load() {
                    tracing::warn!(target: "local_coreml", "staying on ONNX: {error}");
                }
                if let Ok(mut settled) = loading.settled.0.lock() {
                    *settled = true;
                }
                loading.settled.1.notify_all();
            })?;
        Ok(())
    }

    fn load(&self) -> Result<()> {
        let started = Instant::now();
        let compiled = compiled_model(&self.model_dir)?;
        let sample = EmbedInput {
            text: Some("The budget review moved to Tuesday afternoon.".to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::Document,
            is_query: false,
        };
        let ids = token_ids(&self.tokenizer, &sample)?;
        let expected = match &self.reference {
            Some(vector) => vector.clone(),
            None => self.onnx()?.embed_one(&sample)?,
        };
        // Longest first: the first setup takes about 25 s for each, and the longest one can run
        // every text. Shortest first left all passages on ONNX for twice as long.
        for (length, slot) in LENGTHS.iter().zip(&self.functions).rev() {
            let function = Function::load(&compiled, *length)?;
            // A Mac or macOS version that computes this model wrongly must not write to
            // the index, where its vectors would sit beside ONNX ones.
            let actual = self.run(&ids, &[], *length, &function)?;
            let cosine: f32 = actual.iter().zip(&expected).map(|(a, b)| a * b).sum();
            if !cosine.is_finite() || cosine < MIN_COSINE {
                return Err(provider_error(format!(
                    "embed_{length} disagrees with ONNX (cosine {cosine})"
                )));
            }
            // Set once, by this thread only.
            let _ = slot.set(function);
        }
        if self.reference.is_none() {
            save_reference(&compiled, &expected);
        }
        set_prepared(&compiled, true);
        self.close_onnx();
        tracing::info!(
            target: "local_coreml",
            seconds = started.elapsed().as_secs_f32(),
            "search now runs on the Neural Engine"
        );
        Ok(())
    }

    /// Waits for a load that is expected to be quick. The first setup is not: ONNX is open.
    fn wait_for_core_ml(&self) {
        if self.prepared
            && let Some(began) = self.loading.get()
            && let Ok(settled) = self.settled.0.lock()
        {
            // Counted from the start, so a slow load delays the first text and not every one.
            let left = PATIENCE.saturating_sub(began.elapsed());
            // On a timeout the functions are still empty and ONNX answers.
            let waited = self
                .settled
                .1
                .wait_timeout_while(settled, left, |settled| !*settled);
            // macOS has cleared its cache, so the next start must not wait for this either.
            if waited.is_ok_and(|(_, waited)| waited.timed_out())
                && let Ok(compiled) = compiled_path(&self.model_dir)
            {
                set_prepared(&compiled, false);
            }
        }
    }

    fn onnx(&self) -> Result<Arc<LocalOnnxProvider>> {
        let mut slot = self
            .onnx
            .lock()
            .map_err(|_| provider_error("fallback mutex poisoned"))?;
        if let Some(provider) = &*slot {
            return Ok(Arc::clone(provider));
        }
        let provider = Arc::new(LocalOnnxProvider::open(
            &self.onnx_dir,
            self.ort_dylib.as_deref(),
            self.max_batch,
            self.vision.clone(),
        )?);
        *slot = Some(Arc::clone(&provider));
        Ok(provider)
    }

    /// Drops our handle; a call still using ONNX keeps its own until it is done.
    fn close_onnx(&self) {
        if let Ok(mut slot) = self.onnx.lock() {
            *slot = None;
        }
    }

    /// Embeds one text or picture on the Neural Engine, or returns `None` when ONNX has to.
    /// A picture goes through the vision encoder on ONNX first either way.
    fn run_one(&self, input: &EmbedInput) -> Result<Option<Vec<f32>>> {
        let (ids, picture) = match (&input.image, &self.vision) {
            (Some(picture), Some(vision)) => {
                // Not before it is known that ONNX has to do all of it.
                if self.functions.iter().all(|slot| slot.get().is_none()) {
                    return Ok(None);
                }
                let tokens = vision.tokens(picture)?;
                (picture_ids(tokens.nrows()), tokens.into_iter().collect())
            }
            (Some(_), None) => return Err(provider_error("a picture without a vision encoder")),
            (None, _) => (token_ids(&self.tokenizer, input)?, Vec::new()),
        };
        let Some((length, function)) = LENGTHS
            .iter()
            .zip(&self.functions)
            .filter(|(length, _)| **length >= ids.len())
            .find_map(|(length, slot)| Some((*length, slot.get()?)))
        else {
            tracing::debug!(target: "local_coreml", tokens = ids.len(), "using ONNX");
            return Ok(None);
        };
        match self.run(&ids, &picture, length, function) {
            Ok(vector) => Ok(Some(vector)),
            Err(error) => {
                tracing::warn!(target: "local_coreml", "using ONNX for this text: {error}");
                Ok(None)
            }
        }
    }

    /// `picture` holds [`TOKEN_WIDTH`] numbers for each picture token in `ids`.
    fn run(
        &self,
        ids: &[i64],
        picture: &[f32],
        length: usize,
        function: &Function,
    ) -> Result<Vec<f32>> {
        let mut picture = picture.as_chunks::<TOKEN_WIDTH>().0.iter();
        let padding = std::iter::repeat_n(&PAD, length - ids.len());
        let mut embeddings = Vec::with_capacity(length * table::HIDDEN);
        for id in ids.iter().chain(padding) {
            // The encoder's tokens are ready as they are; only the table's need scaling.
            match (*id == PICTURE).then(|| picture.next()).flatten() {
                Some(token) => embeddings.extend(token.iter().map(|value| f16_from_f32(*value))),
                None => self.table.push(*id, &mut embeddings)?,
            }
        }
        let mut mask = vec![f16_from_f32(1.0); ids.len()];
        mask.resize(length, f16_from_f32(0.0));

        let mut vector = function.run(&embeddings, &mask)?;
        // Half precision can overflow, and a NaN must never reach the index.
        if vector.len() != DIMENSIONS as usize || !vector.iter().all(|value| value.is_finite()) {
            return Err(provider_error("the output is not a finite 768-d vector"));
        }
        l2_normalize(&mut vector);
        Ok(vector)
    }
}

fn provider_error(message: impl Into<String>) -> Error {
    Error::Provider(ProviderError::new("local-coreml", message))
}

#[async_trait]
impl EmbeddingProvider for LocalCoreMlProvider {
    /// The id names the vector space, which the parity test holds Core ML to.
    fn id(&self) -> EmbeddingModelId {
        MODEL_ID.to_owned()
    }

    fn dimensions(&self) -> u32 {
        DIMENSIONS
    }

    fn max_batch(&self) -> usize {
        self.inner.max_batch
    }

    fn vision_capacity(&self) -> Option<u32> {
        self.inner.vision.as_ref().map(|vision| vision.budget())
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let inner = Arc::clone(&self.inner);
        inner.expect(inputs.len())?;
        let owned = inputs.to_vec();
        tokio::task::spawn_blocking(move || {
            inner.wait_for_core_ml();
            // Asked again for each text: a batch can take ONNX longer than the rest of the
            // setup, and the other texts in it need not wait.
            let vectors = owned
                .iter()
                .map(|input| match inner.run_one(input)? {
                    Some(vector) => Ok(vector),
                    None => inner.onnx()?.embed_one(input),
                })
                .collect();
            if inner.ready() {
                inner.close_onnx();
            }
            vectors
        })
        .await
        .map_err(|e| provider_error(format!("inference task failed: {e}")))?
    }
}
