//! [`Engine`]: one open index and the models that read it.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use hiddengems_core::config::Config;
use hiddengems_core::contract::{
    ChatMessage, Chunk, ChunkKind, EmbedInput, EmbeddingProvider, GenerationProvider, OnDelta,
    ScoredChunk, SearchQuery, SourceRecord, TaskHint,
};
use hiddengems_core::error::{ProviderError, Result};
use hiddengems_core::index::IndexStatus;
use hiddengems_core::rag::{AnswerOptions, AnswerOutcome, AnswerPipeline};
use hiddengems_core::store::{EverythingHit, SourceSummary, Store, now_unix_seconds};

use crate::embedder::{self, Embedder};
use crate::ingest::pipeline;
use crate::options::EngineOptions;
use crate::slot::Slot;
use crate::{blocking, generator};

/// An open index. Share one through an [`Arc`]; all methods take `&self`.
///
/// Models load on first use and stay loaded until [`Self::unload_models`]. Every method
/// needs a Tokio runtime with time and IO enabled. Dropping a returned future cancels it; a
/// document is written in one transaction, so it is then indexed completely or not at all. A
/// model that is loading goes on loading, for the next call.
pub struct Engine {
    pub(crate) config: Arc<Config>,
    pub(crate) store: Arc<Store>,
    pub(crate) options: EngineOptions,
    embedder: Slot<Arc<LoadedEmbedder>>,
    generator: Slot<Arc<dyn GenerationProvider>>,
}

pub(crate) struct LoadedEmbedder {
    chosen: Embedder,
    /// The same one behind the retry chain.
    pub(crate) provider: Arc<dyn EmbeddingProvider>,
    /// How much of `chosen.usage_tokens()` the ledger already holds.
    recorded: AtomicU64,
}

impl LoadedEmbedder {
    pub(crate) fn chosen_name(&self) -> &'static str {
        self.chosen.name()
    }
}

/// How to search. The default uses the `[retrieval]` settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchOptions {
    pub top_k: Option<u32>,
    /// -1 to 1.
    pub min_similarity: Option<f32>,
    /// Search only these documents. Empty means all.
    pub document_ids: Vec<String>,
}

/// One matching passage.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub document_id: String,
    pub document_name: Option<String>,
    /// Position of the passage in its document.
    pub ordinal: u32,
    pub text: String,
    /// Cosine similarity, also for a hit found by its words.
    pub score: f32,
    /// Set for a scanned page of a PDF that was found by what it shows. `text` then only
    /// names it.
    pub scanned_page: Option<u32>,
}

/// [`SearchHit::scanned_page`] for the passages that an answer is written from.
pub fn scanned_page(chunk: &Chunk) -> Option<u32> {
    // Photos are pictures too, but have no pages.
    let page = chunk.metadata["page"].as_u64();
    page.filter(|_| matches!(chunk.kind, ChunkKind::Image { .. }))
        .and_then(|page| page.try_into().ok())
}

impl Engine {
    /// Opens the index that `config` names, and creates it if there is none. Loads no model.
    pub async fn open(config: Config, options: EngineOptions) -> Result<Self> {
        let path = config.db_path();
        let store = blocking(move || Store::open(path)).await?;
        Ok(Self::with_store(config, Arc::new(store), options))
    }

    /// [`Self::open`] for a program that already has the index of `config` open.
    pub fn with_store(config: Config, store: Arc<Store>, options: EngineOptions) -> Self {
        Self {
            config: Arc::new(config),
            store,
            options,
            embedder: Slot::default(),
            generator: Slot::default(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The database, for what this type does not offer. Its methods block.
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// The search model, loaded if it was not. For vectors of your own; what they cost is
    /// added to the ledger with the next call of another method.
    pub async fn search_model(&self) -> Result<Arc<dyn EmbeddingProvider>> {
        Ok(Arc::clone(&self.embedder().await?.provider))
    }

    /// The answer model, loaded if it was not.
    pub async fn answer_model(&self) -> Result<Arc<dyn GenerationProvider>> {
        self.generator
            .get_or_load(|| {
                let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
                let options = self.options.clone();
                async move {
                    let chain = generator::build(&config, &options, store).await?;
                    Ok(chain as Arc<dyn GenerationProvider>)
                }
            })
            .await
    }

    /// Frees both models, once the calls that use them end. The next use loads them again,
    /// and so finds newly installed files.
    pub async fn unload_models(&self) {
        if let Some(embedder) = self.embedder.take().await {
            self.record_usage(&embedder).await;
        }
        self.generator.take().await;
    }

    /// Frees the answer model, and gives up a load that is running. Returns when nothing uses the model any more, so
    /// first stop the answers that are being written, or set a time limit. A program that is
    /// about to exit goes on with [`generator::free_for_exit`].
    pub async fn unload_answer_model(&self) {
        let Some(model) = self.generator.cancel().await else {
            return;
        };
        // The last one to drop it is this function, so it is really gone afterwards.
        while Arc::strong_count(&model) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The passages closest to `query` in meaning, joined with those that have its numbers,
    /// codes, names or most of its telling words. Best first, so the scores, which are for
    /// meaning alone, do not always fall. Pictures get lower scores than text and are placed
    /// as if they did not.
    pub async fn search(&self, query: &str, options: &SearchOptions) -> Result<Vec<SearchHit>> {
        let words = query.to_owned();
        let embedder = self.embedder().await?;
        let embedded = embedder
            .provider
            .embed(&[EmbedInput {
                text: Some(query.to_owned()),
                image: None,
                audio: None,
                hint: TaskHint::Query,
                is_query: true,
            }])
            .await;
        self.record_usage(&embedder).await;
        let embedding = embedded?.into_iter().next().ok_or_else(|| {
            ProviderError::new(embedder.chosen.name(), "returned no vector for the query")
        })?;

        let query = SearchQuery {
            embedding,
            top_k: options.top_k.unwrap_or(self.config.retrieval.top_k),
            min_similarity: options
                .min_similarity
                .unwrap_or(self.config.retrieval.min_similarity),
            allowed_document_ids: (!options.document_ids.is_empty())
                .then(|| options.document_ids.clone()),
            metadata_filter: None,
            as_of: Some(now_unix_seconds()),
            // Two models can share a width, so the length check alone would rank garbage.
            embedding_model_id: Some(embedder.provider.id()),
        };
        let store = Arc::clone(&self.store);
        blocking(move || {
            Ok(store
                .search_to_show(&query, &words)?
                .into_iter()
                .map(|hit| SearchHit {
                    scanned_page: scanned_page(&hit.chunk),
                    // Only a label, so a failure here must not lose the hit.
                    document_name: store.document_name(&hit.chunk.document_id).ok().flatten(),
                    document_id: hit.chunk.document_id,
                    ordinal: hit.chunk.ordinal,
                    text: hit.chunk.text,
                    score: hit.score,
                })
                .collect())
        })
        .await
    }

    /// The options [`Self::ask`] takes, filled from the `[retrieval]` settings.
    pub fn answer_options(&self) -> AnswerOptions {
        AnswerOptions {
            top_k: self.config.retrieval.top_k,
            min_similarity: self.config.retrieval.min_similarity,
            ..AnswerOptions::default()
        }
    }

    /// Answers `question` from the index. `history` holds the earlier turns, oldest first.
    /// `on_delta` receives the text as it is written; an error from it stops the answer.
    ///
    /// The streamed text has raw `[doc: id]` markers, and can contain the literal
    /// `NO_ANSWER_FOUND` when the files did not help. The returned outcome is the clean form.
    pub async fn ask(
        &self,
        question: &str,
        history: &[ChatMessage],
        options: AnswerOptions,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<AnswerOutcome> {
        self.ask_with_passages(question, history, options, &mut |_| (), on_delta)
            .await
    }

    /// [`Self::ask`] that also hands over the passages the answer is written from, once and
    /// before the first word. Every document the answer cites is among them.
    pub async fn ask_with_passages(
        &self,
        question: &str,
        history: &[ChatMessage],
        options: AnswerOptions,
        on_passages: &mut (dyn FnMut(&[ScoredChunk]) + Send),
        on_delta: &mut OnDelta<'_>,
    ) -> Result<AnswerOutcome> {
        let embedder = self.embedder().await?;
        let generator = self.answer_model().await?;
        let pipeline = AnswerPipeline::with_options(
            Arc::clone(&self.store),
            Arc::clone(&embedder.provider),
            generator,
            options,
        );
        let outcome = pipeline
            .answer_stream_with_hits(question, history, on_passages, on_delta)
            .await;
        self.record_usage(&embedder).await;
        outcome
    }

    /// Indexes text that is not a file on disk, such as a transcript. A document with the
    /// same id is replaced, or skipped when nothing changed. `record.embedding_model_id` is
    /// ignored. For files, [`Self::ingest`] chooses the id and notices changes.
    pub async fn index(&self, record: &SourceRecord) -> Result<IndexStatus> {
        let embedder = self.embedder().await?;
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        let provider = Arc::clone(&embedder.provider);
        let pipeline = blocking(move || Ok(pipeline(&config, store, provider))).await?;
        let status = pipeline.try_index_document(record, None).await;
        self.record_usage(&embedder).await;
        status
    }

    /// Instant unified full-text search across documents, transcripts, segments and notes
    /// (no embedding model loaded).
    pub async fn search_everything(&self, query: &str, limit: u32) -> Result<Vec<EverythingHit>> {
        let (store, query) = (Arc::clone(&self.store), query.to_owned());
        blocking(move || store.search_everything(&query, limit)).await
    }

    /// Every indexed document, the most recent first.
    pub async fn list(&self) -> Result<Vec<SourceSummary>> {
        let store = Arc::clone(&self.store);
        blocking(move || store.list_sources()).await
    }

    /// Takes a document out of the index; the file on disk stays. If it is in a watched folder,
    /// it comes back only when someone adds that file with [`Self::ingest`]. False when there
    /// is no document with this id.
    pub async fn remove(&self, document_id: &str) -> Result<bool> {
        let (store, id) = (Arc::clone(&self.store), document_id.to_owned());
        blocking(move || store.remove_document(&id)).await
    }

    pub(crate) async fn embedder(&self) -> Result<Arc<LoadedEmbedder>> {
        self.embedder
            .get_or_load(|| {
                let (config, options) = (Arc::clone(&self.config), self.options.clone());
                async move {
                    let chosen = embedder::build(&config, &options).await?;
                    Ok(Arc::new(LoadedEmbedder {
                        provider: chosen.provider(&config),
                        chosen,
                        recorded: AtomicU64::new(0),
                    }))
                }
            })
            .await
    }

    /// See [`embedder::record_usage`].
    pub(crate) async fn record_usage(&self, embedder: &LoadedEmbedder) {
        embedder::record_usage(&self.store, &embedder.chosen, &embedder.recorded).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The process may exit right after it, and llama.cpp aborts while an answer still holds
    /// the model.
    #[tokio::test]
    async fn unloading_the_answer_model_waits_for_an_answer_that_is_ending() {
        let options = EngineOptions {
            fake_answer_model: true,
            ..EngineOptions::default()
        };
        let store = Arc::new(Store::open_in_memory().unwrap());
        let engine = Engine::with_store(Config::default(), store, options);
        let answer = engine.answer_model().await.unwrap();
        let unloading = engine.unload_answer_model();
        tokio::pin!(unloading);
        let early = tokio::time::timeout(Duration::from_millis(50), &mut unloading).await;
        assert!(early.is_err(), "still in use");
        drop(answer);
        let unloaded = tokio::time::timeout(Duration::from_secs(20), unloading).await;
        unloaded.unwrap();
    }

    #[test]
    fn only_scanned_pages_are_told_apart_from_text() {
        let chunk = |kind, metadata| Chunk {
            chunk_id: 1,
            document_id: "a".into(),
            ordinal: 0,
            text: String::new(),
            embedding: Vec::new(),
            kind,
            metadata,
            expires_at: None,
            embedding_model_id: String::new(),
        };
        let picture = ChunkKind::Image { vision_tokens: 280 };
        let page = serde_json::json!({ "page": 3 });
        let scan = chunk(picture, page.clone());
        assert_eq!(scanned_page(&scan), Some(3));
        let read_by_ocr = chunk(ChunkKind::Text, page);
        assert_eq!(scanned_page(&read_by_ocr), None);
        let photo = chunk(picture, serde_json::json!({}));
        assert_eq!(scanned_page(&photo), None);
    }
}
