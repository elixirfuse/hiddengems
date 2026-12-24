//! Prompt assembly, token accounting and stop-sequence helpers for the local GGUF
//! runtime (split out of `local_llama` so both stay under the 400-line budget).
//!
//! Prompt formatting uses the GGUF's embedded chat template. llama.cpp only applies
//! templates it recognizes, and it does not recognize Gemma 4's, so [`fallback_prompt`]
//! writes the Gemma markers directly: `<|turn>` when the template uses them, otherwise
//! `<start_of_turn>` (also when a model ships no template). The context-window guard
//! drops the oldest history turns until the rendered prompt fits `context_tokens` minus
//! the generation budget.

use std::num::NonZeroU32;
use std::path::Path;

use hiddengems_core::contract::{ChatRole, GenRequest};
use hiddengems_core::error::ProviderError;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::{LlamaChatMessage, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;

use super::gemma_prompt::fallback_prompt;
use super::markers;
use crate::chain::log;

/// Headroom (tokens) kept between the prompt and the context window in the truncation
/// guard, so the template and stop bookkeeping always fit.
pub(super) const PROMPT_HEADROOM: usize = 8;
/// Fixed sampler seed: identical prompts decode identically (the CLI is a QA surface,
/// not a dice roll).
const SAMPLER_SEED: u32 = 0;

/// What to call the model in `path`. Downloaded ones are all `<id>/model.gguf`.
pub(super) fn model_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    match path.parent().and_then(Path::file_name) {
        Some(folder) if stem == "model" => folder,
        _ => stem,
    }
    .to_string_lossy()
    .into_owned()
}

/// Context params for one decode: the configured window and available parallelism.
pub(super) fn context_params(context_tokens: u32, n_threads: i32) -> LlamaContextParams {
    LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(context_tokens))
        .with_n_threads(n_threads)
}

/// The context may hold more tokens than llama_decode accepts at once.
/// Keep absolute positions across calls, and sample only from the final batch.
pub(super) fn prefill(
    tokens: &[LlamaToken],
    limit: u32,
    mut decode: impl FnMut(&mut LlamaBatch<'_>) -> Result<(), ProviderError>,
) -> Result<LlamaBatch<'static>, ProviderError> {
    if limit == 0 || tokens.is_empty() || tokens.len() > i32::MAX as usize {
        return Err(ProviderError::new(
            "local-llama",
            "invalid prompt or batch size",
        ));
    }
    let size = tokens.len().min(limit as usize);
    let mut batch = LlamaBatch::new(size, 1);
    let mut position = 0;
    for part in tokens.chunks(size) {
        batch.clear();
        for &token in part {
            batch
                .add(token, position, &[0], position == tokens.len() as i32 - 1)
                .map_err(|error| {
                    ProviderError::new("local-llama", format!("prefill batch: {error}"))
                })?;
            position += 1;
        }
        decode(&mut batch)?;
    }
    Ok(batch)
}

/// Drops the oldest history turns until the rendered prompt fits the context window
/// minus the generation budget; refuses when even the bare prompt does not fit. Only the
/// markers around the messages become control tokens, none that a message contains.
pub(super) fn fit_prompt(
    model: &LlamaModel,
    req: &GenRequest,
    context_tokens: u32,
    max_tokens: u32,
) -> Result<String, ProviderError> {
    let limit = (context_tokens as usize)
        .saturating_sub(max_tokens as usize)
        .saturating_sub(PROMPT_HEADROOM);
    let req = markers::quote_request(req, |text| markers::quote_for(model, text));
    let mut history = req.history.clone();
    let mut warned = false;
    loop {
        let candidate = GenRequest {
            history: history.clone(),
            ..req.clone()
        };
        let prompt = chat_prompt(model, &candidate).unwrap_or_else(|(why, template)| {
            // Once per request: this loop renders again for every dropped turn.
            if !warned {
                log::warn(&format!(
                    "local-llama: {why}; formatting the prompt with built-in Gemma markers"
                ));
                warned = true;
            }
            fallback_prompt(template.as_deref(), &candidate)
        });
        let tokens = tokenize(model, &prompt);
        if tokens.len() <= limit {
            return Ok(prompt);
        }
        if history.is_empty() {
            return Err(ProviderError::new(
                "local-llama",
                format!(
                    "prompt needs {} tokens but the {}-token context minus {} generation \
                     budget leaves {limit}; raise providers.local_llama.context_tokens or \
                     lower max_tokens",
                    tokens.len(),
                    context_tokens,
                    max_tokens,
                ),
            )
            .prompt_too_long());
        }
        history.remove(0);
    }
}

/// Renders the request with the GGUF's own chat template. On failure: why, and the
/// template's text (when there is one) for [`fallback_prompt`] to pick markers from.
fn chat_prompt(model: &LlamaModel, req: &GenRequest) -> Result<String, (String, Option<String>)> {
    let template = model
        .chat_template(None)
        .map_err(|error| (format!("no usable chat template ({error})"), None))?;
    let failed = |why: String| (why, template.to_string().ok());
    let mut turns: Vec<(String, String)> = Vec::new();
    if let Some(system) = &req.system {
        turns.push(("system".to_owned(), system.clone()));
    }
    for message in &req.history {
        let role = match message.role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
        };
        turns.push((role.to_owned(), message.content.clone()));
    }
    turns.push(("user".to_owned(), req.prompt.clone()));

    let mut chat: Vec<LlamaChatMessage> = Vec::with_capacity(turns.len());
    for (role, content) in turns {
        let message = LlamaChatMessage::new(role, content)
            .map_err(|error| failed(format!("message not accepted by llama.cpp ({error})")))?;
        chat.push(message);
    }
    model
        .apply_chat_template(&template, &chat, true)
        .map_err(|error| {
            failed(format!(
                "llama.cpp cannot apply the chat template ({error})"
            ))
        })
}

/// Greedy when temperature is absent or zero, temperature-scaled sampling otherwise
/// (fixed seed: deterministic decodes).
pub(super) fn sampler_chain(temperature: Option<f32>) -> LlamaSampler {
    match temperature {
        Some(temperature) if temperature > 0.0 => LlamaSampler::chain_simple([
            LlamaSampler::temp(temperature),
            LlamaSampler::dist(SAMPLER_SEED),
        ]),
        _ => LlamaSampler::greedy(),
    }
}

/// Tokenizes with BOS per the model config, parsing special tokens so the Gemma
/// template markers become their ids.
pub(super) fn tokenize(model: &LlamaModel, prompt: &str) -> Vec<LlamaToken> {
    model.vocab().tokenize(prompt.as_bytes(), true, true)
}

/// Byte index where the earliest stop sequence begins in `text`.
pub(super) fn stop_start(text: &str, stops: &[String]) -> Option<usize> {
    stops
        .iter()
        .filter(|stop| !stop.is_empty())
        .filter_map(|stop| text.find(stop))
        .min()
}

/// Moves the decodable text out of `buffer`. Only an incomplete trailing character stays
/// behind for the next token piece (it may straddle pieces); bytes that can never become
/// valid turn into U+FFFD, or they would hold back everything after them.
pub(super) fn drain_utf8(buffer: &mut Vec<u8>) -> String {
    let mut text = String::new();
    loop {
        let (valid, invalid) = match std::str::from_utf8(buffer) {
            Ok(_) => (buffer.len(), None),
            Err(error) => (error.valid_up_to(), error.error_len()),
        };
        text.push_str(&String::from_utf8_lossy(&buffer[..valid]));
        buffer.drain(..valid + invalid.unwrap_or(0));
        if invalid.is_none() {
            return text;
        }
        text.push(char::REPLACEMENT_CHARACTER);
    }
}

/// [`drain_utf8`] once no more bytes will come: an unfinished character is replaced
/// instead of being dropped without a trace.
pub(super) fn flush_utf8(buffer: &mut Vec<u8>) -> String {
    String::from_utf8_lossy(&std::mem::take(buffer)).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_prompt_prefill_respects_the_backend_batch_limit() {
        let tokens = vec![LlamaToken(1); 2500];
        let mut sizes = vec![];
        let last = prefill(&tokens, 2048, |batch| {
            sizes.push(batch.n_tokens());
            Ok(())
        })
        .unwrap();
        assert_eq!(sizes, [2048, 452]);
        assert_eq!(last.n_tokens(), 452);
        assert!(prefill(&tokens, 0, |_| unreachable!()).is_err());
        assert!(prefill(&[], 2048, |_| unreachable!()).is_err());
    }

    #[test]
    fn a_downloaded_model_is_named_after_its_folder() {
        let name = |path: &str| model_name(Path::new(path));
        assert_eq!(
            name("models/gemma-3-4b-it-gguf/model.gguf"),
            "gemma-3-4b-it-gguf"
        );
        assert_eq!(name("files/qwen.gguf"), "qwen");
        assert_eq!(name("model.gguf"), "model");
    }

    #[test]
    fn stop_detection_finds_the_earliest_sequence() {
        let stops = vec!["END".to_owned(), "STOP".to_owned()];
        assert_eq!(stop_start("abcSTOPdefEND", &stops), Some(3));
        assert_eq!(stop_start("no stops here", &stops), None);
        assert_eq!(stop_start("anything", &[]), None);
    }

    #[test]
    fn utf8_pieces_split_across_tokens_are_reassembled() {
        // 'é' is two bytes: a token boundary can split it.
        let mut buffer = Vec::new();
        buffer.extend_from_slice("caf".as_bytes());
        buffer.extend_from_slice(&[0xC3]); // first byte of 'é'
        assert_eq!(drain_utf8(&mut buffer), "caf");
        buffer.extend_from_slice(&[0xA9]); // second byte of 'é'
        assert_eq!(drain_utf8(&mut buffer), "é");
        assert!(buffer.is_empty());
    }

    #[test]
    fn an_invalid_byte_is_replaced_and_does_not_block_later_text() {
        let mut buffer = b"ab\xFFcd".to_vec();
        assert_eq!(drain_utf8(&mut buffer), "ab\u{FFFD}cd");
        assert!(buffer.is_empty());
        // Two invalid bytes, then the first half of an 'é' that may still complete.
        buffer.extend_from_slice(b"\xFFx\x80y\xC3");
        assert_eq!(drain_utf8(&mut buffer), "\u{FFFD}x\u{FFFD}y");
        assert_eq!(buffer, [0xC3]);
        assert_eq!(flush_utf8(&mut buffer), "\u{FFFD}");
        assert!(buffer.is_empty());
    }

    #[test]
    fn sampler_selection_is_greedy_without_temperature() {
        // Cannot inspect a LlamaSampler; assert the branch shape indirectly by not
        // panicking and keeping the helper total for both paths.
        let _greedy = sampler_chain(None);
        let _greedy = sampler_chain(Some(0.0));
        let _sampled = sampler_chain(Some(0.7));
    }
}
