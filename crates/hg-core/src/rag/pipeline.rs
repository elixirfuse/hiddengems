//! The RAG answer pipeline (IDX-13): retrieve -> numbered context block -> generation,
//! with the two-tier `NO_ANSWER_FOUND` handoff.
//!
//! Tier order in this pipeline: the grounded RAG prompt runs first over the retrieved
//! context; when retrieval finds nothing or the model replies with the exact
//! [`crate::rag::NO_ANSWER_FOUND`] literal, the Tier-1 general-knowledge prompt
//! ([`crate::rag::prompts::general`]) takes over; if that tier also answers nothing,
//! [`AnswerOutcome::NoAnswer`] surfaces the literal to the caller. (Doc 03 numbers the
//! tiers the other way around — its Tier 1 *is* our general fallback — the contract is
//! the same handoff.)
//!
//! Streaming: [`AnswerPipeline::answer_stream`] forwards provider deltas through the
//! [`OnDelta`] callback. A tier that ends up handing off has already streamed its
//! literal by the time the fallback starts — inherent to streaming, since the literal
//! is how the provider speaks the handoff. The returned [`AnswerOutcome`] names the
//! tier whose text is final, and [`AnswerPipeline::answer`] buffers instead.
//!
//! Structured output: [`AnswerPipeline::answer_json`] runs the grounded tier in JSON
//! mode and repairs the result with [`crate::rag::json_repair`]. There is deliberately
//! no general-tier fallback here: the Tier-1 prompt itself forbids JSON wrappers.

use std::sync::Arc;

use crate::contract::{
    ChatMessage, EmbedInput, EmbeddingProvider, GenRequest, GenerationProvider, OnDelta,
    ScoredChunk, SearchQuery, TaskHint,
};
use crate::error::{Error, ProviderError, Result};
use crate::index::blocking;
use crate::rag::context::{CitationResolver, ResolvedAnswer};
use crate::rag::{date, prompts};
use crate::store::Store;

/// Per-call tuning; the defaults are those of the configuration (`top_k = 5`,
/// `min_similarity = 0.0`).
#[derive(Clone, Debug)]
pub struct AnswerOptions {
    /// Search hits folded into the context block.
    pub top_k: u32,
    /// Cosine similarity floor for retrieval.
    pub min_similarity: f32,
    /// Upper bound on generated tokens, applied to every tier call.
    pub max_tokens: Option<u32>,
    /// Sampling temperature; `None` = the provider's default.
    pub temperature: Option<f32>,
    /// Include the `google_search` directive and set the
    /// request's web-search flag for providers with a native tool.
    pub enable_web_search: bool,
    /// The language to answer in, by its English name, such as `German`. It wins over one that
    /// the question asks for. `None` leaves it to the model, which often takes that of the
    /// documents.
    pub response_language: Option<String>,
    /// History at least this many messages long is compressed into a Context Memo
    /// before the tiers run; `0` disables compression.
    pub compression_threshold: usize,
    /// Rewrite `[doc: id]` markers to document names in grounded answers.
    pub resolve_citations: bool,
    /// `[Today: ...]` for the general tier; `None` uses today's UTC date.
    pub current_date: Option<String>,
    /// Answer only from these documents; empty means from all. General knowledge then never
    /// answers: it would look like something the chosen documents say.
    pub document_ids: Vec<String>,
}

impl Default for AnswerOptions {
    fn default() -> Self {
        Self {
            top_k: crate::config::DEFAULT_TOP_K,
            min_similarity: crate::config::DEFAULT_MIN_SIMILARITY,
            max_tokens: None,
            temperature: None,
            enable_web_search: false,
            response_language: None,
            // Ours (not in spec 20): twelve turns before the history is compressed.
            compression_threshold: 24,
            resolve_citations: true,
            current_date: None,
            document_ids: Vec::new(),
        }
    }
}

/// The final answer and the tier that produced it.
#[derive(Clone, Debug, PartialEq)]
pub enum AnswerOutcome {
    /// The grounded RAG answer, citations resolved to document names.
    Grounded(ResolvedAnswer),
    /// The general-knowledge fallback answered (retrieval found nothing, or the
    /// grounded tier handed off).
    General(String),
    /// Both tiers replied `NO_ANSWER_FOUND`; [`AnswerOutcome::text`] carries the
    /// literal.
    NoAnswer,
}

impl AnswerOutcome {
    /// The user-facing text of the final tier.
    pub fn text(&self) -> &str {
        match self {
            Self::Grounded(answer) => &answer.text,
            Self::General(text) => text,
            Self::NoAnswer => prompts::general::NO_ANSWER_FOUND,
        }
    }

    pub fn is_no_answer(&self) -> bool {
        matches!(self, Self::NoAnswer)
    }
}

/// Retrieves over a [`Store`] and answers questions through a [`GenerationProvider`].
pub struct AnswerPipeline {
    pub(super) store: Arc<Store>,
    embedder: Arc<dyn EmbeddingProvider>,
    pub(super) generator: Arc<dyn GenerationProvider>,
    pub(super) options: AnswerOptions,
}

/// The exact handoff literal, trimmed.
fn is_no_answer(text: &str) -> bool {
    text.trim() == prompts::general::NO_ANSWER_FOUND
}

impl AnswerPipeline {
    pub fn new(
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        generator: Arc<dyn GenerationProvider>,
    ) -> Self {
        Self::with_options(store, embedder, generator, AnswerOptions::default())
    }

    pub fn with_options(
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        generator: Arc<dyn GenerationProvider>,
        options: AnswerOptions,
    ) -> Self {
        Self {
            store,
            embedder,
            generator,
            options,
        }
    }

    pub fn options(&self) -> &AnswerOptions {
        &self.options
    }

    /// Answers `query` without conversation history.
    pub async fn answer(&self, query: &str) -> Result<AnswerOutcome> {
        self.answer_with_history(query, &[]).await
    }

    /// Non-streaming [`answer_stream`].
    pub async fn answer_with_history(
        &self,
        query: &str,
        history: &[ChatMessage],
    ) -> Result<AnswerOutcome> {
        let mut sink = |_: &str| Ok(());
        self.answer_stream(query, history, &mut sink).await
    }

    /// The full two-tier pipeline with token streaming. See the module docs for the
    /// handoff-visible-through-the-stream semantics.
    pub async fn answer_stream(
        &self,
        query: &str,
        history: &[ChatMessage],
        on_delta: &mut OnDelta<'_>,
    ) -> Result<AnswerOutcome> {
        self.answer_stream_with_hits(query, history, &mut |_| (), on_delta)
            .await
    }

    /// [`Self::answer_stream`] that also hands over what was retrieved, before the first
    /// word. A search of the caller's own can rank differently, and then a citation points
    /// to a passage that it does not have.
    pub async fn answer_stream_with_hits(
        &self,
        query: &str,
        history: &[ChatMessage],
        on_hits: &mut (dyn FnMut(&[ScoredChunk]) + Send),
        on_delta: &mut OnDelta<'_>,
    ) -> Result<AnswerOutcome> {
        let history = self.effective_history(history).await?;
        // Tier A: grounded RAG answer (skipped entirely when nothing was retrieved).
        let mut hits = self.retrieve(query).await?;
        on_hits(&hits);
        if !hits.is_empty() {
            let response = self
                .generate_grounded(query, &history, false, &mut hits, on_delta)
                .await?;
            if !is_no_answer(&response.text) {
                return self.finish_grounded(response.text, &hits).await;
            }
        }
        if !self.options.document_ids.is_empty() {
            if hits.is_empty() {
                // As the model would have said it.
                on_delta(prompts::general::NO_ANSWER_FOUND)?;
            }
            return Ok(AnswerOutcome::NoAnswer);
        }
        // Tier B: general knowledge with the handoff rule.
        let request = self.general_request(query, &history);
        let response = self.generator.generate_stream(request, on_delta).await?;
        if is_no_answer(&response.text) {
            Ok(AnswerOutcome::NoAnswer)
        } else {
            Ok(AnswerOutcome::General(response.text))
        }
    }

    /// Structured output: grounded answer in JSON mode, repaired by the deterministic
    /// JSON repair pass. `None` when nothing was retrieved or the grounded tier handed
    /// off (the Tier-1 prompt forbids JSON wrappers, so it is not consulted here).
    pub async fn answer_json(
        &self,
        query: &str,
        history: &[ChatMessage],
    ) -> Result<Option<serde_json::Value>> {
        let history = self.effective_history(history).await?;
        let mut hits = self.retrieve(query).await?;
        if hits.is_empty() {
            return Ok(None);
        }
        let response = self
            .generate_grounded(query, &history, true, &mut hits, &mut |_| Ok(()))
            .await?;
        if is_no_answer(&response.text) {
            return Ok(None);
        }
        crate::rag::json_repair::repair_parse(&response.text).map(Some)
    }

    /// Compresses a conversation into a bulleted Context Memo. Runs automatically inside the answer calls when the
    /// history reaches [`AnswerOptions::compression_threshold`].
    pub async fn compress_history(&self, history: &[ChatMessage]) -> Result<String> {
        let request = GenRequest {
            prompt: prompts::memo::memo_user_message(history),
            system: Some(prompts::memo::MEMO_PROMPT.to_owned()),
            max_tokens: self.options.max_tokens,
            temperature: self.options.temperature,
            ..GenRequest::default()
        };
        let response = self.generator.generate(request).await?;
        Ok(response.text)
    }

    /// Histories past the compression threshold ride along as a single Context Memo
    /// message instead of their raw turns; an unusable memo falls back to the raw turns.
    async fn effective_history(&self, history: &[ChatMessage]) -> Result<Vec<ChatMessage>> {
        let threshold = self.options.compression_threshold;
        if threshold == 0 || history.len() < threshold {
            return Ok(history.to_vec());
        }
        let memo = self.compress_history(history).await?;
        if memo.trim().is_empty() || is_no_answer(&memo) {
            return Ok(history.to_vec());
        }
        Ok(vec![prompts::memo::memo_history_message(&memo)])
    }

    /// Embeds the query (`task: question answering` steering, invariant 3) and searches
    /// the store in the embedder's own embedding space (invariant 1).
    async fn retrieve(&self, query: &str) -> Result<Vec<ScoredChunk>> {
        let input = EmbedInput {
            text: Some(query.to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::QuestionAnswering,
            is_query: true,
        };
        let vectors = self.embedder.embed(std::slice::from_ref(&input)).await?;
        let embedding = vectors.into_iter().next().ok_or_else(|| {
            Error::Provider(ProviderError::new(
                self.embedder.id(),
                "returned no embedding for the query",
            ))
        })?;
        let search = SearchQuery {
            embedding,
            top_k: self.options.top_k,
            min_similarity: self.options.min_similarity,
            allowed_document_ids: (!self.options.document_ids.is_empty())
                .then(|| self.options.document_ids.clone()),
            metadata_filter: None,
            as_of: Some(crate::store::now_unix_seconds()),
            embedding_model_id: Some(self.embedder.id()),
        };
        let (store, words) = (Arc::clone(&self.store), query.to_owned());
        blocking(move || store.search_with_words(&search, &words)).await
    }

    fn general_request(&self, query: &str, history: &[ChatMessage]) -> GenRequest {
        let current_date = self
            .options
            .current_date
            .clone()
            .unwrap_or_else(date::today);
        GenRequest {
            prompt: prompts::general::general_user_message(
                query,
                &current_date,
                self.options.response_language.as_deref(),
            ),
            system: Some(prompts::general::GENERAL_KNOWLEDGE_PROMPT.to_owned()),
            history: history.to_vec(),
            max_tokens: self.options.max_tokens,
            temperature: self.options.temperature,
            stop_sequences: Vec::new(),
            json_mode: false,
            enable_web_search: false,
        }
    }

    /// Citation resolution is scoped to the retrieved hits (review finding 5): the
    /// hit list used to be dropped before the resolver ran, so a model-generated
    /// `[doc: x]` marker resolved against the whole store — even naming a document the
    /// answer never saw.
    async fn finish_grounded(&self, text: String, hits: &[ScoredChunk]) -> Result<AnswerOutcome> {
        let resolved = if self.options.resolve_citations {
            let store = Arc::clone(&self.store);
            let retrieved: Vec<String> = hits
                .iter()
                .map(|hit| hit.chunk.document_id.clone())
                .collect();
            blocking(move || CitationResolver::new(&store).resolve(&text, &retrieved)).await?
        } else {
            ResolvedAnswer {
                text,
                citations: Vec::new(),
            }
        };
        Ok(AnswerOutcome::Grounded(resolved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_have_the_retrieval_defaults() {
        let options = AnswerOptions::default();
        assert_eq!(options.top_k, 5);
        assert_eq!(options.min_similarity, 0.0);
        assert_eq!(options.compression_threshold, 24);
        assert!(options.current_date.is_none());
        assert!(options.resolve_citations);
        assert!(!options.enable_web_search);
    }

    #[test]
    fn the_handoff_literal_is_detected_trimmed_and_outcome_text_carries_it() {
        assert!(is_no_answer("NO_ANSWER_FOUND\n"));
        assert!(!is_no_answer("no_answer_found"));
        assert!(!is_no_answer("NO_ANSWER_FOUND, but ..."));

        let outcome = AnswerOutcome::NoAnswer;
        assert_eq!(outcome.text(), "NO_ANSWER_FOUND");
        assert!(outcome.is_no_answer());
        assert_eq!(
            AnswerOutcome::General("hello".into()).text(),
            "hello",
            "General carries its text"
        );
    }
}
