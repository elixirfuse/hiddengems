//! Transcript enrichment / scribble enhancer pipeline (AUD-8).
//!
//! Takes user shorthand notes plus an event's indexed documents, retrieves and
//! deduplicates matching transcript excerpts per note item (`allowed_document_ids`),
//! includes remaining live chunks as `<other_excerpts>`, feeds prior
//! bullets as `<earlier>` on re-runs, generates clean Markdown bullets via
//! [`GenerationProvider`], and persists the result into `meeting_notes`.

mod fit;
mod notes;

pub use crate::rag::prompts::enhance::{NoteStyle, PromptExcerpt, PromptNoteItem};
pub use notes::{clean_enhanced_output, parse_enhanced_bullets, parse_scribbles};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::contract::{
    ChunkId, EmbedInput, EmbeddingProvider, GenRequest, GenerationProvider, OnDelta, SearchQuery,
    TaskHint,
};
use crate::error::{Error, ProviderError, Result, StoreError};
use crate::index::blocking;
use crate::rag::prompts::enhance as prompt;
use crate::store::{NoteRow, Store};

/// Per-pipeline tuning for [`EnhancePipeline`].
#[derive(Clone, Debug)]
pub struct EnhanceOptions {
    /// Maximum retrieved transcript excerpts attached to each shorthand note.
    pub excerpts_per_note: u32,
    /// Cosine similarity floor for per-note retrieval.
    pub min_similarity: f32,
    /// Maximum non-retrieved live excerpts included in `<other_excerpts>`.
    pub max_uncovered_excerpts: usize,
    /// Upper bound on generated tokens; `None` uses the provider default.
    pub max_tokens: Option<u32>,
    /// Sampling temperature; `None` uses the provider default.
    pub temperature: Option<f32>,
    /// Write the enhanced row into `meeting_notes` when true.
    pub persist: bool,
    /// Fixed wall clock (ms epoch) for deterministic tests; `None` uses system time.
    pub now_ms: Option<i64>,
}

impl Default for EnhanceOptions {
    fn default() -> Self {
        Self {
            excerpts_per_note: 3,
            min_similarity: 0.0,
            max_uncovered_excerpts: 10,
            max_tokens: None,
            temperature: None,
            persist: true,
            now_ms: None,
        }
    }
}

/// Inputs for one note-enhancement run.
#[derive(Clone, Debug)]
pub struct EnhanceRequest {
    pub note_id: String,
    pub event_id: Option<String>,
    pub title: String,
    pub shorthand_notes: String,
    pub style: NoteStyle,
    /// Explicit prior enhanced Markdown; if `None`, re-uses the stored note's
    /// `finished` text when present.
    pub previous_enhanced: Option<String>,
    /// Explicit document-ID scope; if `None`, resolves `store.documents_of_event(event_id)`.
    pub allowed_document_ids: Option<Vec<String>>,
}

/// Output of one enhancement run.
#[derive(Clone, Debug, PartialEq)]
pub struct EnhanceOutcome {
    /// The resulting `meeting_notes` row (persisted when [`EnhanceOptions::persist`] is true).
    pub note: NoteRow,
    pub enhanced_markdown: String,
    pub bullets: Vec<String>,
    /// Deduplicated excerpts sent to the model inside `<excerpts>`.
    pub relevant_excerpts: Vec<PromptExcerpt>,
    /// Non-retrieved live excerpts sent inside `<other_excerpts>`.
    pub uncovered_excerpts: Vec<String>,
    /// True when at least one `<earlier>` bullet was fed to the model.
    pub used_previous_enhanced: bool,
}

/// Enriches shorthand meeting notes against an event's indexed transcript documents.
pub struct EnhancePipeline {
    store: Arc<Store>,
    embedder: Arc<dyn EmbeddingProvider>,
    generator: Arc<dyn GenerationProvider>,
    options: EnhanceOptions,
}

impl EnhancePipeline {
    pub fn new(
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        generator: Arc<dyn GenerationProvider>,
    ) -> Self {
        Self::with_options(store, embedder, generator, EnhanceOptions::default())
    }

    pub fn with_options(
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        generator: Arc<dyn GenerationProvider>,
        options: EnhanceOptions,
    ) -> Self {
        Self {
            store,
            embedder,
            generator,
            options,
        }
    }

    pub fn options(&self) -> &EnhanceOptions {
        &self.options
    }

    /// Buffered wrapper over [`Self::enhance_stream`].
    pub async fn enhance(&self, req: &EnhanceRequest) -> Result<EnhanceOutcome> {
        let mut sink = |_: &str| Ok(());
        self.enhance_stream(req, &mut sink).await
    }

    /// Enhances `req.shorthand_notes` while streaming model deltas through `on_delta`.
    pub async fn enhance_stream(
        &self,
        req: &EnhanceRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<EnhanceOutcome> {
        if req.note_id.is_empty() {
            return Err(StoreError::InvalidWrite("note id must not be empty".into()).into());
        }
        let now_ms = self.options.now_ms.unwrap_or_else(now_epoch_ms);

        let (existing, doc_ids) = self.load_context(req).await?;
        let scribbles = parse_scribbles(&req.shorthand_notes);
        if scribbles.is_empty() {
            let note = build_note_row(req, existing.as_ref(), String::new(), now_ms);
            self.maybe_persist(&note).await?;
            return Ok(EnhanceOutcome {
                note,
                enhanced_markdown: String::new(),
                bullets: Vec::new(),
                relevant_excerpts: Vec::new(),
                uncovered_excerpts: Vec::new(),
                used_previous_enhanced: false,
            });
        }

        let prev_source = req
            .previous_enhanced
            .as_deref()
            .or_else(|| existing.as_ref().and_then(|n| n.finished.as_deref()));
        let previous = notes::previous_of_each(
            &scribbles,
            existing.as_ref().map(|n| parse_scribbles(&n.draft)),
            prev_source.map(parse_enhanced_bullets).unwrap_or_default(),
        );
        let used_previous_enhanced = previous.iter().any(Option::is_some);

        let (mut relevant, per_item_refs, mut uncovered) = if doc_ids.is_empty() {
            (Vec::new(), vec![Vec::new(); scribbles.len()], Vec::new())
        } else {
            self.gather_excerpts(&scribbles, &doc_ids).await?
        };

        let mut items: Vec<PromptNoteItem> = scribbles
            .into_iter()
            .enumerate()
            .map(|(idx, scribble)| PromptNoteItem {
                id: idx + 1,
                scribble,
                excerpt_refs: per_item_refs[idx].clone(),
                previous_enhanced: previous[idx].clone(),
            })
            .collect();

        let response = loop {
            let request = GenRequest {
                prompt: prompt::enhance_user_message(&relevant, &uncovered, &items),
                system: Some(prompt::enhance_system_prompt(req.style)),
                max_tokens: self.options.max_tokens,
                temperature: self.options.temperature,
                stop_sequences: vec![prompt::OUTPUT_STOP.to_owned()],
                ..GenRequest::default()
            };
            match self.generator.generate_stream(request, on_delta).await {
                Err(Error::Provider(error))
                    if error.prompt_too_long
                        && fit::drop_weakest(&mut relevant, &mut items, &mut uncovered) => {}
                result => break result?,
            }
        };
        let enhanced_markdown = clean_enhanced_output(&response.text);
        // It would replace what an earlier run saved.
        if response.truncated || enhanced_markdown.is_empty() {
            let message = "did not finish the enhanced note";
            return Err(ProviderError::new(response.model, message).into());
        }
        let bullets = parse_enhanced_bullets(&enhanced_markdown);
        let note = build_note_row(req, existing.as_ref(), enhanced_markdown.clone(), now_ms);
        self.maybe_persist(&note).await?;

        Ok(EnhanceOutcome {
            note,
            enhanced_markdown,
            bullets,
            relevant_excerpts: relevant,
            uncovered_excerpts: uncovered,
            used_previous_enhanced,
        })
    }

    async fn load_context(&self, req: &EnhanceRequest) -> Result<(Option<NoteRow>, Vec<String>)> {
        let store = Arc::clone(&self.store);
        let note_id = req.note_id.clone();
        let req_event_id = req.event_id.clone();
        let explicit_docs = req.allowed_document_ids.clone();
        blocking(move || {
            let existing = store.note(&note_id)?;
            let doc_ids = match explicit_docs {
                Some(ids) => ids,
                None => {
                    let event_id = req_event_id
                        .as_deref()
                        .or_else(|| existing.as_ref().and_then(|n| n.event_id.as_deref()));
                    match event_id {
                        Some(eid) => store.documents_of_event(eid)?,
                        None => Vec::new(),
                    }
                }
            };
            Ok((existing, doc_ids))
        })
        .await
    }

    async fn gather_excerpts(
        &self,
        scribbles: &[String],
        doc_ids: &[String],
    ) -> Result<(Vec<PromptExcerpt>, Vec<Vec<String>>, Vec<String>)> {
        let max_batch = self.embedder.max_batch().max(1);
        let mut embeddings = Vec::with_capacity(scribbles.len());
        for batch in scribbles.chunks(max_batch) {
            let inputs: Vec<EmbedInput> = batch
                .iter()
                .map(|text| EmbedInput {
                    text: Some(text.clone()),
                    image: None,
                    audio: None,
                    hint: TaskHint::Query,
                    is_query: true,
                })
                .collect();
            let vectors = self.embedder.embed(&inputs).await?;
            if vectors.len() != batch.len() {
                return Err(Error::Provider(ProviderError::new(
                    self.embedder.id(),
                    format!(
                        "returned {} vectors for {} note inputs",
                        vectors.len(),
                        batch.len()
                    ),
                )));
            }
            embeddings.extend(vectors);
        }

        let store = Arc::clone(&self.store);
        let scribbles = scribbles.to_vec();
        let doc_ids = doc_ids.to_vec();
        let model_id = self.embedder.id();
        let top_k = self.options.excerpts_per_note;
        let min_similarity = self.options.min_similarity;
        let max_uncovered = self.options.max_uncovered_excerpts;
        let now_secs = crate::store::now_unix_seconds();

        blocking(move || {
            let mut seen_chunk_ids: HashMap<ChunkId, String> = HashMap::new();
            let mut relevant: Vec<PromptExcerpt> = Vec::new();
            let mut per_item_refs: Vec<Vec<String>> = Vec::with_capacity(scribbles.len());

            for (scribble, embedding) in scribbles.into_iter().zip(embeddings) {
                let query = SearchQuery {
                    embedding,
                    top_k,
                    min_similarity,
                    allowed_document_ids: Some(doc_ids.clone()),
                    metadata_filter: None,
                    as_of: Some(now_secs),
                    embedding_model_id: Some(model_id.clone()),
                };
                let hits = store.search_with_words(&query, &scribble)?;
                let mut refs = Vec::new();
                let mut item_seen = HashSet::new();
                for hit in hits {
                    let id = seen_chunk_ids
                        .entry(hit.chunk.chunk_id)
                        .or_insert_with(|| {
                            let label = format!("E{}", relevant.len() + 1);
                            relevant.push(PromptExcerpt {
                                id: label.clone(),
                                text: hit.chunk.text.clone(),
                            });
                            label
                        })
                        .clone();
                    if item_seen.insert(id.clone()) {
                        refs.push(id);
                    }
                }
                per_item_refs.push(refs);
            }

            let mut uncovered = Vec::new();
            if max_uncovered > 0 {
                'docs: for doc_id in &doc_ids {
                    for chunk in store.chunks_of(doc_id)? {
                        if seen_chunk_ids.contains_key(&chunk.chunk_id) {
                            continue;
                        }
                        if chunk.expires_at.is_some_and(|exp| exp <= now_secs) {
                            continue;
                        }
                        let trimmed = chunk.text.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        uncovered.push(trimmed.to_owned());
                        if uncovered.len() >= max_uncovered {
                            break 'docs;
                        }
                    }
                }
            }

            Ok((relevant, per_item_refs, uncovered))
        })
        .await
    }

    async fn maybe_persist(&self, note: &NoteRow) -> Result<()> {
        if !self.options.persist {
            return Ok(());
        }
        let store = Arc::clone(&self.store);
        let note = note.clone();
        blocking(move || store.upsert_note(&note)).await
    }
}

fn build_note_row(
    req: &EnhanceRequest,
    existing: Option<&NoteRow>,
    enhanced_markdown: String,
    now_ms: i64,
) -> NoteRow {
    NoteRow {
        id: req.note_id.clone(),
        event_id: req
            .event_id
            .clone()
            .or_else(|| existing.and_then(|n| n.event_id.clone())),
        heading: req.title.clone(),
        draft: req.shorthand_notes.clone(),
        finished: Some(enhanced_markdown),
        style: Some(req.style.as_str().to_owned()),
        created_at: existing.map_or(now_ms, |n| n.created_at),
        finished_at: Some(now_ms),
        edited_at: existing.and_then(|n| n.edited_at),
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
