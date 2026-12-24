//! IDX-9 acceptance: ingest a photo -> the source row keeps no copy of the bytes, a
//! single text chunk carries the cleaned filename (`Picture: <name>`), a filename query
//! scores the chunk > 0, and re-ingest
//! hash-skips. Also proves the pluggable vision path: a text-only embedder never
//! receives image bytes, a vision-capable one embeds them whole with the budget
//! clamped to its capacity.

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use hiddengems_core::contract::{
    ChunkKind, EmbedInput, EmbeddingModelId, EmbeddingProvider, SearchQuery, SourceRecord,
    SourceType, TaskHint, VectorStore,
};
use hiddengems_core::error::{Error, ParseError, ParseErrorKind, ProviderError, Result};
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::store::Store;

/// The filename the photo is ingested under; the cleaned form goes into the chunk.
const FILENAME: &str = "beach_sunset.png";
const CLEANED: &str = "beach sunset";
/// The chunk text of the test's picture.
const CHUNK_TEXT: &str = "Picture: beach sunset";

/// A tiny 3x2 RGB png generated in-process (no binary fixtures committed for IDX-9).
fn photo() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(3, 2)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// Deterministic offline embedder with a configurable vision capacity, for the
/// two real-world configurations: text-only (the catalog's ONNX export) and
/// vision-capable (a future CoreML/LiteRT-LM provider).
///
/// Mapping: text mentioning `beach`/`sunset` shares direction 0 with every image
/// embedding, so filename queries match image chunks; everything else lands orthogonally in
/// direction 1.
struct PhotoEmbedder {
    capacity: Option<u32>,
    batches: Mutex<Vec<usize>>,
}

impl PhotoEmbedder {
    fn text_only() -> Arc<Self> {
        Arc::new(Self {
            capacity: None,
            batches: Mutex::new(Vec::new()),
        })
    }
    fn vision(capacity: u32) -> Arc<Self> {
        Arc::new(Self {
            capacity: Some(capacity),
            batches: Mutex::new(Vec::new()),
        })
    }
    fn call_count(&self) -> usize {
        self.batches.lock().unwrap().len()
    }
}

#[async_trait]
impl EmbeddingProvider for PhotoEmbedder {
    fn id(&self) -> EmbeddingModelId {
        "mock/photo@2".to_owned()
    }
    fn dimensions(&self) -> u32 {
        2
    }
    fn max_batch(&self) -> usize {
        8
    }
    fn vision_capacity(&self) -> Option<u32> {
        self.capacity
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.batches.lock().unwrap().push(inputs.len());
        inputs
            .iter()
            .map(|input| match &input.image {
                // A text-only provider must never be handed bytes (IDX-9 pipeline
                // guarantee), so the mock fails loudly instead of faking a vector.
                Some(_) if self.capacity.is_none() => Err(Error::Provider(ProviderError::new(
                    "mock/photo",
                    "no vision encoder: image input refused",
                ))),
                Some(bytes) if bytes == DAMAGED => {
                    Err(ParseError::new(ParseErrorKind::Unsupported, "picture", "damaged").into())
                }
                Some(_) => Ok(vec![1.0, 0.0]),
                None => {
                    let text = input.text.as_deref().unwrap_or("");
                    Ok(if text.contains("beach") || text.contains("sunset") {
                        vec![1.0, 0.0]
                    } else {
                        vec![0.0, 1.0]
                    })
                }
            })
            .collect()
    }
}

fn photo_record(image: Vec<u8>) -> SourceRecord {
    SourceRecord {
        document_id: "beach-sunset-abc123".into(),
        content: CLEANED.into(), // the parser's cleaned filename
        source_link: "/photos/beach_sunset.png".into(),
        source_type: SourceType::Image,
        timestamp: 1_797_773_774_000,
        document_name: Some(FILENAME.into()),
        image: Some(image),
        mime_type: Some("image/png".into()),
        user_id: String::new(),
        embedding_model_id: String::new(), // populated on index
    }
}

fn pipeline(store: Arc<Store>, embedder: Arc<PhotoEmbedder>, vision_tokens: u32) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(hiddengems_core::chunk::CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions {
            vision_tokens_per_image: vision_tokens,
            ..IndexOptions::default()
        },
    )
}

async fn query_scores(
    store: &Store,
    embedder: &PhotoEmbedder,
    query: &str,
) -> hiddengems_core::Result<Vec<hiddengems_core::contract::ScoredChunk>> {
    let embedding = embedder
        .embed(&[EmbedInput {
            text: Some(query.to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::Query,
            is_query: true,
        }])
        .await
        .unwrap()
        .pop()
        .unwrap();
    store.search(&SearchQuery {
        embedding,
        embedding_model_id: Some(embedder.id()),
        ..SearchQuery::new(Vec::new())
    })
}

#[tokio::test]
async fn a_photo_indexes_one_filename_chunk_and_no_copy_of_the_bytes() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = PhotoEmbedder::text_only();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder), 768);
    let record = photo_record(photo());

    let result = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 1,
            embed_calls: 1
        },
        "{result:?}"
    );

    // The file on disk is the only copy. Its bytes still count for the hash, see below.
    let source = store.source("beach-sunset-abc123").unwrap().unwrap();
    assert_eq!(source.record.image, None);
    assert_eq!(source.record.source_type, SourceType::Image);
    assert_eq!(source.record.content, CLEANED);

    // Exactly one chunk: the filename text is not duplicated and
    // the bytes were not vector-embedded by the text-only provider (recorded instead).
    let chunks = store.chunks_of("beach-sunset-abc123").unwrap();
    assert_eq!(chunks.len(), 1, "no duplicate filename chunks");
    let chunk = &chunks[0];
    assert_eq!(chunk.text, CHUNK_TEXT);
    assert_eq!(chunk.kind, ChunkKind::Text);
    assert_eq!(chunk.metadata["image"], serde_json::json!(true));
    assert_eq!(chunk.metadata["vision_embedded"], serde_json::json!(false));
    assert_eq!(chunk.metadata["filename"], serde_json::json!(CLEANED));

    // Acceptance: a text query matching the filename scores the chunk > 0.
    let hits = query_scores(&store, &embedder, "beach sunset photo")
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "the filename chunk is retrievable");
    assert!(
        hits[0].score > 0.0,
        "score must be positive: {}",
        hits[0].score
    );
    assert_eq!(hits[0].chunk.text, CHUNK_TEXT);

    // An unrelated query never scores the chunk positively (the mock maps it to the
    // orthogonal direction; min_similarity 0.0 keeps non-negative scores).
    let hits = query_scores(&store, &embedder, "quarterly budget")
        .await
        .unwrap();
    assert!(
        hits.iter().all(|hit| hit.score <= 0.0),
        "unrelated queries must not score: {hits:?}"
    );

    // Re-ingest hash-skips: zero embed calls, the single chunk stays single. (The
    // queries above used the embedder too, so compare against the count so far.)
    let calls_before_reingest = embedder.call_count();
    let again = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
    assert_eq!(
        embedder.call_count(),
        calls_before_reingest,
        "zero embed calls on the skip"
    );
    assert_eq!(store.chunk_count(Some("beach-sunset-abc123")).unwrap(), 1);
}

#[tokio::test]
async fn changed_pixels_reindex_under_the_same_filename() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = PhotoEmbedder::text_only();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder), 768);

    pipeline
        .index_document(&photo_record(photo()))
        .await
        .unwrap();
    // Same cleaned filename, different bytes: the payload hash must not skip this.
    let mut edited = photo();
    edited[54] ^= 0xff; // flip a byte inside the IDAT payload
    let result = pipeline
        .index_document(&photo_record(edited))
        .await
        .unwrap();
    assert!(
        matches!(result.status, IndexStatus::Indexed { chunks: 1, .. }),
        "changed image bytes must re-embed: {result:?}"
    );
    assert_eq!(store.chunk_count(Some("beach-sunset-abc123")).unwrap(), 1);
}

#[tokio::test]
async fn a_vision_capable_embedder_embeds_the_bytes_with_a_clamped_budget() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = PhotoEmbedder::vision(256); // capacity below the requested budget
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder), 768);

    let result = pipeline
        .index_document(&photo_record(photo()))
        .await
        .unwrap();
    assert!(
        matches!(result.status, IndexStatus::Indexed { chunks: 1, .. }),
        "{result:?}"
    );

    let chunks = store.chunks_of("beach-sunset-abc123").unwrap();
    assert_eq!(chunks.len(), 1, "one image is one chunk");
    let chunk = &chunks[0];
    // The budget was clamped to the encoder capacity.
    assert_eq!(
        chunk.kind,
        ChunkKind::Image { vision_tokens: 256 },
        "768 requested > 256 capacity -> clamped"
    );
    assert_eq!(chunk.text, CHUNK_TEXT, "the filename rides as context");
    assert_eq!(chunk.metadata["vision_embedded"], serde_json::json!(true));
    assert_eq!(chunk.metadata["vision_tokens"], serde_json::json!(256));

    // The chunk is retrievable by a filename query through the image embedding itself.
    let hits = query_scores(&store, &embedder, "beach sunset")
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].score > 0.0, "{}", hits[0].score);
}

#[tokio::test]
async fn a_budget_within_capacity_is_passed_through_unclamped() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = PhotoEmbedder::vision(2048);
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder), 768);
    pipeline
        .index_document(&photo_record(photo()))
        .await
        .unwrap();
    let chunks = store.chunks_of("beach-sunset-abc123").unwrap();
    assert_eq!(chunks[0].kind, ChunkKind::Image { vision_tokens: 768 });
}

#[tokio::test]
async fn an_empty_image_document_still_records_state_for_reingest() {
    // Degenerate guard: an image document whose record lost its bytes falls into the
    // generic no-content path (records a skip state instead of looping forever).
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = PhotoEmbedder::text_only();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder), 768);
    let mut record = photo_record(photo());
    record.image = None;
    record.content = String::new();

    let result = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::NoText
        }
    );
    assert_eq!(embedder.call_count(), 0);
}

/// Stands for a file with a good header and nothing readable behind it.
const DAMAGED: &[u8] = b"damaged pixels";

#[tokio::test]
async fn a_new_vision_encoder_reads_known_photos_again_once() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let record = photo_record(photo());
    let index = async |embedder: Arc<PhotoEmbedder>| {
        let pipeline = pipeline(Arc::clone(&store), embedder, 280);
        pipeline.try_index_document(&record, None).await.unwrap()
    };
    let indexed = |status| matches!(status, IndexStatus::Indexed { .. });
    let kind = || store.chunks_of(&record.document_id).unwrap()[0].kind;

    assert!(indexed(index(PhotoEmbedder::text_only()).await));
    assert_eq!(kind(), ChunkKind::Text);
    assert!(indexed(index(PhotoEmbedder::vision(280)).await));
    assert_eq!(kind(), ChunkKind::Image { vision_tokens: 280 });
    assert!(!indexed(index(PhotoEmbedder::vision(280)).await));
}

#[tokio::test]
async fn a_photo_that_cannot_be_decoded_is_still_found_by_its_name() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let record = photo_record(DAMAGED.to_vec());
    let status = pipeline(Arc::clone(&store), PhotoEmbedder::vision(280), 280)
        .try_index_document(&record, None)
        .await
        .unwrap();
    assert!(matches!(status, IndexStatus::Indexed { chunks: 1, .. }));
    let chunk = &store.chunks_of(&record.document_id).unwrap()[0];
    assert_eq!(chunk.kind, ChunkKind::Text);
    assert_eq!(chunk.metadata["vision_embedded"], false);
    assert_eq!(chunk.embedding, [1.0, 0.0], "the vector of the name");
}
