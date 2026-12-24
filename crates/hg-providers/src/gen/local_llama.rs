//! The local GGUF generation runtime (IDX-14, feature `local-llama`): Gemma GGUF via
//! `llama-cpp-2` (llama.cpp), streamed over the [`GenerationProvider`] callback
//! contract.
//!
//! Concurrency model (roadmap §3): the decode loop runs on a dedicated blocking thread
//! (`tokio::task::spawn_blocking`) and pushes UTF-8-safe text pieces over a
//! `tokio::sync::mpsc` channel that the async side forwards to [`OnDelta`]. Dropping
//! the receiver (a callback error, or the caller's future being cancelled) makes the
//! next `blocking_send` fail, so generation stops at the next token boundary, or after the
//! current batch while the prompt is still being read.
//!
//! Prompt formatting, stop handling and the context-window truncation guard live in
//! [`super::llama_prompt`]. This module is the only consumer of `llama-cpp-2`; the
//! default build never compiles it (the crate builds llama.cpp through cmake).

mod in_memory;
mod processor;

use std::path::Path;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use hiddengems_core::config::LocalLlamaConfig;
use hiddengems_core::contract::{GenRequest, GenResponse, GenUsage, GenerationProvider, OnDelta};
use hiddengems_core::error::Result;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::token::LlamaToken;
use tokio::sync::mpsc::Sender;

pub use in_memory::free_for_exit;
use in_memory::{Held, LoadedModel, is_exiting};
pub use processor::card_name;

use super::finish::{self, Ending};
use super::llama_prompt::{
    context_params, drain_utf8, fit_prompt, flush_utf8, model_name, prefill, sampler_chain,
    stop_start, tokenize,
};

/// Overrides the GGUF path for live-model tests (`HG_LIVE_MODEL_TESTS=1`).
pub const ENV_MODEL_FILE: &str = "HG_TEST_LLAMA_MODEL";
/// Generated-token default when `GenRequest::max_tokens` is `None`.
pub const DEFAULT_MAX_TOKENS: u32 = 512;

/// llama.cpp wants exactly one backend per process; the pinned `llama-cpp-2` marks
/// `LlamaBackend` `Send + Sync` automatically, so the single instance is shared as
/// `&'static`. The whole initialization (native log routing + backend init +
/// publication) runs exactly once inside [`backend`] — concurrent first callers block
/// until the initializing caller finishes, and none of them touches the native logger
/// globals before that (concurrency follow-up: logging and init used to run before
/// publication, so racing first callers could install the logger twice and a loser
/// could error out before the winner published).
fn backend() -> Result<&'static LlamaBackend> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    static BACKEND: OnceLock<LlamaBackend> = OnceLock::new();
    match INIT.get_or_init(|| {
        // llama.cpp writes its device/kernel logs to stdout by default, which would
        // pollute `hgem ask --json`; route them into `tracing` (the CLI sends those to
        // stderr). Only the one initializer ever reaches this line.
        llama_cpp_2::send_logs_to_tracing(llama_cpp_2::LogOptions::default());
        #[cfg(feature = "llama-modules")]
        processor::load_modules()?;
        match LlamaBackend::init() {
            Ok(backend) => {
                // The sole initializer cannot lose the `set`; nothing else writes.
                BACKEND
                    .set(backend)
                    .expect("the single initializer publishes the backend");
                Ok(())
            }
            Err(error) => Err(format!("llama.cpp backend init: {error}")),
        }
    }) {
        Ok(()) => Ok(BACKEND
            .get()
            .expect("a successful init published the backend")),
        Err(message) => Err(ProviderError::new("local-llama", message.clone()).into()),
    }
}

use hiddengems_core::error::ProviderError;

/// A loaded GGUF model ready to answer [`GenRequest`]s.
pub struct LocalLlamaProvider {
    backend: &'static LlamaBackend,
    model: Arc<LoadedModel>,
    context_tokens: u32,
    n_threads: i32,
    default_max_tokens: u32,
    name: String,
}

impl LocalLlamaProvider {
    /// Loads `path` (a `.gguf` file). RAM preflight is the caller's job
    /// ([`super::preflight`]); this only loads.
    pub fn load(path: &Path, options: &LocalLlamaConfig) -> Result<Self> {
        let backend = backend()?;
        let held = Held::begin()
            .ok_or_else(|| ProviderError::new("local-llama", "the program is exiting"))?;
        let model = processor::load(backend, path, options).map_err(|error| {
            ProviderError::new(
                "local-llama",
                format!("loading {}: {error}", path.display()),
            )
        })?;
        let threads = std::thread::available_parallelism()
            .map(|threads| threads.get() as i32)
            .unwrap_or(1);
        Ok(Self {
            backend,
            model: Arc::new(LoadedModel { model, _held: held }),
            context_tokens: options.context_tokens,
            n_threads: threads,
            default_max_tokens: DEFAULT_MAX_TOKENS,
            name: format!("local-llama/{}", model_name(path)),
        })
    }

    /// The model's reported context window (`n_ctx_train`), for diagnostics.
    pub fn model_context(&self) -> u32 {
        self.model.n_ctx_train()
    }
}

/// What the blocking decode thread sends back to the async stream.
enum StreamEvent {
    Delta(String),
}

/// The blocking decode loop returns the full (stop-trimmed) text plus token usage.
type DecodeResult = std::result::Result<GenResponse, ProviderError>;

#[async_trait]
impl GenerationProvider for LocalLlamaProvider {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let max_tokens = req.max_tokens.unwrap_or(self.default_max_tokens);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamEvent>(16);
        let model = Arc::clone(&self.model);
        let backend = self.backend;
        let context_tokens = self.context_tokens;
        let n_threads = self.n_threads;
        let temperature = req.temperature;
        let stops = req.stop_sequences.clone();
        let worker = tokio::task::spawn_blocking(move || {
            decode(
                model,
                backend,
                context_tokens,
                n_threads,
                max_tokens,
                temperature,
                stops,
                req,
                tx,
            )
        });

        // Forward deltas live; a callback error returns immediately and drops `rx`,
        // which makes the worker's next `blocking_send` fail and cancels generation.
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Delta(delta) => on_delta(&delta)?,
            }
        }
        let response = worker.await.map_err(|error| {
            ProviderError::new("local-llama", format!("decode thread: {error}"))
        })??;
        Ok(GenResponse {
            model: self.name.clone(),
            ..response
        })
    }
}

fn cancelled() -> ProviderError {
    ProviderError::new("local-llama", "generation cancelled")
}

/// Fails when nobody waits for the answer any more.
fn still_wanted(tx: &Sender<StreamEvent>) -> std::result::Result<(), ProviderError> {
    if tx.is_closed() {
        return Err(cancelled());
    }
    Ok(())
}

/// [`prefill`] that ends when nobody waits for the answer any more. Without a GPU, a long
/// prompt takes many seconds.
fn read_prompt(
    tokens: &[LlamaToken],
    limit: u32,
    tx: &Sender<StreamEvent>,
    mut decode: impl FnMut(&mut LlamaBatch<'_>) -> std::result::Result<(), ProviderError>,
) -> std::result::Result<LlamaBatch<'static>, ProviderError> {
    prefill(tokens, limit, |batch| {
        still_wanted(tx)?;
        decode(batch)
    })
}

/// The blocking decode loop: prompt fit guard -> prefill -> incremental sampling.
#[allow(clippy::too_many_arguments)]
fn decode(
    model: Arc<LoadedModel>,
    backend: &LlamaBackend,
    context_tokens: u32,
    n_threads: i32,
    max_tokens: u32,
    temperature: Option<f32>,
    stops: Vec<String>,
    req: GenRequest,
    tx: Sender<StreamEvent>,
) -> DecodeResult {
    let prompt = fit_prompt(&model, &req, context_tokens, max_tokens)?;
    still_wanted(&tx)?;
    let mut ctx = model
        .new_context(backend, context_params(context_tokens, n_threads))
        .map_err(|error| ProviderError::new("local-llama", format!("context: {error}")))?;

    let tokens = tokenize(&model, &prompt);
    let input_tokens = tokens.len() as u64;
    let mut batch = read_prompt(&tokens, ctx.n_batch(), &tx, |batch| {
        ctx.decode(batch)
            .map_err(|error| ProviderError::new("local-llama", format!("prefill decode: {error}")))
    })?;

    let mut sampler = sampler_chain(temperature);
    let mut full = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut emitted = 0usize;
    let mut n_cur = tokens.len() as i32;
    let mut generated: u64 = 0;
    // Bytes of a possible partial stop sequence are held back before emission.
    let hold_back = stops
        .iter()
        .map(String::len)
        .max()
        .unwrap_or(0)
        .saturating_sub(1);

    let emit = |text: &str, tx: &Sender<StreamEvent>| {
        if text.is_empty() {
            return Ok(());
        }
        tx.blocking_send(StreamEvent::Delta(text.to_owned()))
            .map_err(|_| cancelled())
    };

    let mut ending = Ending::Complete;
    loop {
        // Text that is held back for a stop sequence is not sent, so sending alone would
        // notice this late.
        still_wanted(&tx)?;
        if generated >= u64::from(max_tokens) {
            ending = Ending::Truncated;
            break;
        }
        let token = sampler.sample(&ctx, batch.n_tokens() - 1);
        sampler.accept(token);
        if model.vocab().is_eog(token) {
            break;
        }
        let piece = model.vocab().token_to_piece(token, true, None);
        pending.extend_from_slice(&piece);
        full.push_str(&drain_utf8(&mut pending));

        // Stop sequences end generation at their first byte; only the text before the
        // stop is emitted.
        if let Some(cut) = stop_start(&full, &stops) {
            let cut = full.floor_char_boundary(cut);
            emit(&full[emitted..cut], &tx)?;
            emitted = cut;
            full.truncate(cut);
            // Half a character after the stop is not part of the answer.
            pending.clear();
            break;
        }
        // Hold back anything that could still complete a stop sequence.
        let safe = full.floor_char_boundary(full.len().saturating_sub(hold_back));
        if safe > emitted {
            emit(&full[emitted..safe], &tx)?;
            emitted = safe;
        }

        generated += 1;
        if generated >= u64::from(max_tokens) {
            ending = Ending::Truncated;
            break;
        }
        batch.clear();
        batch
            .add(token, n_cur, &[0], true)
            .map_err(|error| ProviderError::new("local-llama", format!("batch: {error}")))?;
        n_cur += 1;
        ctx.decode(&mut batch)
            .map_err(|error| ProviderError::new("local-llama", format!("decode: {error}")))?;
    }

    // Flush whatever complete text is still un-emitted (minus a trailing stop). Only
    // the un-emitted tail is whitespace-trimmed: `emitted` marks bytes already sent,
    // and `full` must never shrink below it.
    full.push_str(&flush_utf8(&mut pending));
    if let Some(cut) = stop_start(&full[emitted..], &stops) {
        full.truncate(full.floor_char_boundary(emitted + cut));
    }
    let tail_len = full[emitted..].trim_end().len();
    emit(&full[emitted..emitted + tail_len], &tx)?;
    full.truncate(emitted + tail_len);
    let limit = (ending == Ending::Truncated).then_some("max_tokens");
    let truncated = finish::check("local-llama", limit, |_| Ending::Truncated, &full)?;
    Ok(GenResponse {
        text: full,
        usage: GenUsage {
            input_tokens,
            output_tokens: generated,
        },
        truncated,
        ..GenResponse::default()
    })
}

#[cfg(test)]
mod tests;
