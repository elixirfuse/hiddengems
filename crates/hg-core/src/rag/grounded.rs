//! The grounded tier's request, cut to what the answer model can read.

use std::collections::HashMap;
use std::sync::Arc;

use crate::contract::{ChatMessage, GenRequest, GenResponse, OnDelta, ScoredChunk, SourceType};
use crate::error::{Error, Result};
use crate::index::blocking;
use crate::rag::context::build_titled_context_block;
use crate::rag::{AnswerPipeline, date, prompts};
use crate::store::{SourceHead, Store};

/// A file name can be 255 bytes long, and every excerpt repeats it.
const MAX_TITLE_CHARS: usize = 120;

impl AnswerPipeline {
    /// Asks the model with every hit as an excerpt. While the prompt is too long for it, the
    /// weakest quarter of `hits` is dropped, so afterwards they are the ones it has read.
    pub(super) async fn generate_grounded(
        &self,
        query: &str,
        history: &[ChatMessage],
        json_mode: bool,
        hits: &mut Vec<ScoredChunk>,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let found = hits.len();
        let store = Arc::clone(&self.store);
        let ids: Vec<String> = hits
            .iter()
            .map(|hit| hit.chunk.document_id.clone())
            .collect();
        let titles = blocking(move || titles(&store, ids)).await?;
        loop {
            let block = build_titled_context_block(hits, &titles);
            let mut request = self.grounded_request(query, &block.text, history);
            request.json_mode = json_mode;
            match self.generator.generate_stream(request, on_delta).await {
                Err(Error::Provider(error)) if error.prompt_too_long && hits.len() > 1 => {
                    if hits.len() == found {
                        tracing::warn!(
                            "the answer model cannot read {found} passages, leaving out the weakest"
                        );
                    }
                    // Not one by one: each try can be a request to a server.
                    let dropped = hits.len().div_ceil(4);
                    hits.truncate(hits.len() - dropped);
                }
                result => return result,
            }
        }
    }

    fn grounded_request(
        &self,
        query: &str,
        context_block: &str,
        history: &[ChatMessage],
    ) -> GenRequest {
        GenRequest {
            prompt: prompts::rag::answer_user_message(
                query,
                context_block,
                self.options.response_language.as_deref(),
            ),
            system: Some(prompts::rag::answer_system_prompt(
                self.options.enable_web_search,
            )),
            history: history.to_vec(),
            max_tokens: self.options.max_tokens,
            temperature: self.options.temperature,
            stop_sequences: Vec::new(),
            json_mode: false,
            enable_web_search: self.options.enable_web_search,
        }
    }
}

fn titles(store: &Store, ids: Vec<String>) -> Result<HashMap<String, String>> {
    let mut titles = HashMap::new();
    for id in ids {
        if !titles.contains_key(&id)
            && let Some(title) = store.source_head(&id)?.and_then(title)
        {
            titles.insert(id, title);
        }
    }
    Ok(titles)
}

/// The name of a document on one line, and for a recording when it was made. A file has only
/// the time it was indexed, which the model would take for its date.
fn title(head: SourceHead) -> Option<String> {
    // Names come from anywhere too: no line breaks, and nothing that hides or reorders text.
    let hidden = |c: char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let name = head.document_name?.replace(hidden, "");
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let mut title: String = words.join(" ").chars().take(MAX_TITLE_CHARS).collect();
    if title.is_empty() {
        return None;
    }
    if head.source_type == SourceType::Transcript {
        title.push_str(", recorded ");
        title.push_str(&date::minute(head.timestamp.div_euclid(1000)));
    }
    Some(title)
}
