//! The methods of `hgem serve` about documents and search.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use hiddengems_core::contract::{
    EmbedInput, SearchQuery, SourceRecord, SourceType, TaskHint, VectorStore,
};
use hiddengems_core::error::Error;
use hiddengems_core::index::{IndexStatus, SkipReason, hex_digest_of};
use hiddengems_core::store::{Store, now_unix_seconds};
use tonic::{Code, Status};

use super::Stack;
use super::pb::put_document_response::Outcome;
use super::pb::search_request::Query;
use super::pb::search_response::Hit;
use super::pb::{
    Chunking, DeleteDocumentRequest, DeleteDocumentResponse, Embedding, GetServerInfoResponse,
    PutDocumentRequest, PutDocumentResponse, SearchRequest, SearchResponse,
};

/// The status of a failure, as the head of the `.proto` promises: a vector of another model is
/// the caller's mistake (`InvalidArgument`), a provider outage stays retryable (`Unavailable`), a
/// refusal that will repeat until the configuration changes is `FailedPrecondition`, everything
/// else is server-side (`Internal`).
pub(crate) fn status(error: &Error) -> Status {
    let message = error.to_string();
    match error {
        Error::DimMismatch { .. } => Status::new(Code::InvalidArgument, message),
        Error::Provider(error) if error.retryable => Status::new(Code::Unavailable, message),
        Error::Provider(_) | Error::Config { .. } => Status::new(Code::FailedPrecondition, message),
        _ => Status::new(Code::Internal, message),
    }
}

/// Milliseconds since the Unix epoch (`sources.timestamp`'s unit).
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The passage size and overlap for one request. An overlap that does not fit would step one
/// token per passage, so a requested one is refused, and a configured one that the caller never
/// asked for is dropped for passages this small.
pub(super) fn chunk_params(
    stack: &Stack,
    requested: Option<Chunking>,
) -> Result<(usize, usize), Status> {
    let requested = requested.unwrap_or_default();
    let configured = &stack.config.chunking;
    let max_tokens = match requested.max_tokens {
        Some(0) => return Err(Status::invalid_argument("max_tokens must be at least 1")),
        Some(tokens) => tokens as usize,
        None => configured.max_tokens_per_chunk,
    };
    match requested.overlap_tokens.map(|tokens| tokens as usize) {
        None if configured.chunk_overlap < max_tokens => Ok((max_tokens, configured.chunk_overlap)),
        None => Ok((max_tokens, 0)),
        Some(overlap) if overlap < max_tokens => Ok((max_tokens, overlap)),
        Some(overlap) => Err(Status::invalid_argument(format!(
            "overlap_tokens {overlap} must be smaller than max_tokens {max_tokens}"
        ))),
    }
}

pub(super) fn server_info(stack: &Stack) -> GetServerInfoResponse {
    GetServerInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        model: stack.provider.id(),
        embeds_images: stack.provider.vision_capacity().is_some(),
        has_tokenizer: stack.token_chunker.is_some(),
    }
}

/// The pipeline's delete-then-insert under one transaction (invariant 7). The request's chunk
/// params go into `doc_state` (invariant 6).
pub(super) async fn put_document(
    stack: &Stack,
    request: PutDocumentRequest,
) -> Result<PutDocumentResponse, Status> {
    let (max_tokens, overlap) = chunk_params(stack, request.chunking)?;
    let pipeline = stack.pipeline(max_tokens, overlap);

    // Pictures often come without any text, so they count too.
    let document_id = if request.document_id.trim().is_empty() {
        let mut content = vec![request.text.as_bytes(), &request.image];
        // Two users can add the same text, and each keeps their own.
        if !request.user_id.is_empty() {
            content.push(request.user_id.as_bytes());
        }
        format!("doc-{}", &hex_digest_of(&content)[..12])
    } else {
        request.document_id
    };
    tracing::info!(%document_id, "put_document");
    if !request.user_id.is_empty() {
        let owner = stack.store.document_user(&document_id);
        if owner
            .map_err(|error| status(&error))?
            .is_some_and(|owner| owner != request.user_id)
        {
            return Err(Status::already_exists(format!(
                "document {document_id} belongs to another user_id"
            )));
        }
    }
    let has_image = !request.image.is_empty();
    let record = SourceRecord {
        document_id: document_id.clone(),
        content: request.text,
        // The request names no file or address, only the id.
        source_link: String::new(),
        source_type: if has_image {
            SourceType::Image
        } else {
            SourceType::Text
        },
        timestamp: now_ms(),
        document_name: (!request.title.trim().is_empty()).then_some(request.title),
        image: has_image.then_some(request.image),
        mime_type: (!request.mime_type.trim().is_empty()).then_some(request.mime_type),
        user_id: request.user_id,
        embedding_model_id: pipeline.embedding_model_id(),
    };

    let result = pipeline.index_document(&record).await;
    // Before looking at the result: a failed document can have spent money too.
    stack.record_usage().await;
    let (outcome, passages) = match result.map_err(|error| status(&error))?.status {
        IndexStatus::Indexed { chunks, .. } => (Outcome::Indexed, chunks),
        IndexStatus::Skipped {
            reason: SkipReason::ContentUnchanged,
        } => (Outcome::Unchanged, 0),
        IndexStatus::Skipped { .. } => (Outcome::NotSearchable, 0),
        // The pipeline keeps only the text of the error, not what kind it was.
        IndexStatus::Failed { message } => return Err(Status::unknown(message)),
    };
    Ok(PutDocumentResponse {
        document_id,
        outcome: outcome.into(),
        passages: u32::try_from(passages).unwrap_or(u32::MAX),
    })
}

/// The delete cascades to passages, `doc_state`, `file_locations`, FTS entries and map rows
/// (foreign keys + triggers).
pub(super) fn delete_document(
    stack: &Stack,
    request: &DeleteDocumentRequest,
) -> Result<DeleteDocumentResponse, Status> {
    let document_id = &request.document_id;
    tracing::info!(%document_id, "delete_document");
    if document_id.trim().is_empty() {
        return Err(Status::invalid_argument("document_id must not be empty"));
    }
    // The document of someone else is as good as none.
    let theirs = request.user_id.is_empty()
        || stack
            .store
            .document_user(document_id)
            .map_err(|error| status(&error))?
            .is_some_and(|owner| owner == request.user_id);
    let deleted = theirs
        && stack
            .store
            .delete_source(document_id)
            .map_err(|error| status(&error))?;
    if !deleted {
        return Err(Status::not_found(format!("no document {document_id}")));
    }
    Ok(DeleteDocumentResponse {})
}

/// A vector of the caller. Its model has to be named, because a vector of another model with the
/// same width would give scores that mean nothing (invariant 1).
fn own_vector(embedding: Embedding) -> Result<(Vec<f32>, String), Status> {
    if embedding.model.trim().is_empty() {
        return Err(Status::invalid_argument(
            "embedding.model must name the model that made the vector",
        ));
    }
    if embedding.values.is_empty() || !embedding.values.iter().all(|value| value.is_finite()) {
        return Err(Status::invalid_argument(
            "embedding.values must be a vector of finite numbers",
        ));
    }
    Ok((embedding.values, embedding.model))
}

pub(super) async fn search(
    stack: &Stack,
    request: SearchRequest,
) -> Result<SearchResponse, Status> {
    let (embedding, model, words) = match request.query {
        Some(Query::Embedding(embedding)) => {
            let (values, model) = own_vector(embedding)?;
            (values, model, None)
        }
        Some(Query::Text(text)) if !text.trim().is_empty() => {
            let text = text.trim().to_owned();
            let embedding = stack
                .embed(EmbedInput {
                    text: Some(text.clone()),
                    image: None,
                    audio: None,
                    hint: if request.is_question {
                        TaskHint::QuestionAnswering
                    } else {
                        TaskHint::Query
                    },
                    is_query: true,
                })
                .await?;
            (embedding, stack.provider.id(), Some(text))
        }
        _ => {
            return Err(Status::invalid_argument(
                "query must have a text or an embedding",
            ));
        }
    };

    let configured = &stack.config.retrieval;
    let mut search = SearchQuery {
        embedding,
        top_k: match request.limit {
            0 => configured.top_k,
            limit => limit,
        },
        min_similarity: request.min_score.unwrap_or(configured.min_similarity),
        allowed_document_ids: (!request.document_ids.is_empty()).then_some(request.document_ids),
        metadata_filter: None,
        as_of: Some(now_unix_seconds()),
        embedding_model_id: Some(model),
    };
    let store = Arc::clone(&stack.store);
    let user_id = request.user_id;
    let search = move || {
        if !user_id.is_empty() {
            let mut theirs = store.documents_of_user(&user_id)?;
            if let Some(allowed) = &search.allowed_document_ids {
                let allowed: HashSet<&String> = allowed.iter().collect();
                theirs.retain(|id| allowed.contains(id));
            }
            search.allowed_document_ids = Some(theirs);
        }
        find(&store, &search, words.as_deref())
    };
    let hits = tokio::task::spawn_blocking(search)
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(|error| status(&error))?;
    Ok(SearchResponse { hits })
}

/// Blocks. Many hits can be in one document, so its type is looked up once.
fn find(store: &Store, search: &SearchQuery, words: Option<&str>) -> Result<Vec<Hit>, Error> {
    let found = match words {
        Some(words) => store.search_with_words(search, words)?,
        None => store.search(search)?,
    };
    let mut types: HashMap<String, String> = HashMap::new();
    let mut hits = Vec::with_capacity(found.len());
    for hit in found {
        let document_id = hit.chunk.document_id;
        let mime_type = match types.get(&document_id) {
            Some(known) => known.clone(),
            None => {
                let found = store.document_mime(&document_id)?.unwrap_or_default();
                types.insert(document_id.clone(), found.clone());
                found
            }
        };
        hits.push(Hit {
            document_id,
            text: hit.chunk.text,
            score: hit.score,
            mime_type,
        });
    }
    Ok(hits)
}
