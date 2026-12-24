//! Shared contracts: the types and traits every crate codes against.
//!
//! Mirrors `scratch/docs/20-rust-spec.md`, section "Shared contracts". Keep this file in
//! sync with the spec: its types and traits are verbatim. Anything the spec leaves unnamed
//! carries a `not in spec 20` note so the additions stay auditable. The generation
//! contracts (finalized by IDX-13/14) live in [`generation`].

mod debug;
mod generation;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;

pub(crate) use generation::quote_excerpt;
pub use generation::{
    ChatMessage, ChatRole, GenRequest, GenResponse, GenUsage, GenerationProvider, OnDelta,
    grounded_request,
};

pub type DocumentId = String; // caller-supplied or slug; unique
pub type ChunkId = u64; // rowid

/// `chunk_id` of a [`Chunk`] that has not been inserted yet. SQLite rowids start at 1, so
/// 0 can never collide with a stored chunk. (not in spec 20)
pub const UNASSIGNED_CHUNK_ID: ChunkId = 0;

/// `user_id` partition used when a caller does not supply one. (not in spec 20)
pub const DEFAULT_USER_ID: &str = "local_user";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskHint {
    Query,
    QuestionAnswering,
    FactVerification,
    CodeRetrieval,
    Document,
}
// What an embedding is for. The local provider converts it to a prefix.

/// Raw image / audio payload. (not in spec 20)
pub type ImageBytes = Vec<u8>;
pub type AudioBytes = Vec<u8>;

/// Identifies one embedding space: `"<provider>/<model>@<dimensions>"`, e.g.
/// `local/embeddinggemma-2@768`. Rows and queries from different ids are never
/// compared (invariant 1). (not in spec 20)
pub type EmbeddingModelId = String;

/// What kind of thing a document is, stored as a number. The numbers must stay: libraries
/// hold them. Anything else round-trips through [`SourceType::Other`]. (not in spec 20)
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum SourceType {
    Text,
    File,
    Image,
    Pdf,
    Transcript,
    Asset,
    Note,
    DriveFile,
    Other(u8),
}

impl SourceType {
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Text => 0,
            Self::File => 1,
            Self::Image => 2,
            Self::Pdf => 3,
            Self::Transcript => 4,
            Self::Asset => 5,
            Self::Note => 6,
            Self::DriveFile => 7,
            Self::Other(value) => value,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Text,
            1 => Self::File,
            2 => Self::Image,
            3 => Self::Pdf,
            4 => Self::Transcript,
            5 => Self::Asset,
            6 => Self::Note,
            7 => Self::DriveFile,
            other => Self::Other(other),
        }
    }

    /// Maps overlapping `Other(0..=7)` values to their named variant.
    pub const fn canonical(self) -> Self {
        Self::from_u8(self.to_u8())
    }
}

impl PartialEq for SourceType {
    fn eq(&self, other: &Self) -> bool {
        self.to_u8() == other.to_u8()
    }
}

impl Eq for SourceType {}

impl std::hash::Hash for SourceType {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.to_u8().hash(state);
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceRecord {
    // one row of `documents`, one content copy
    pub document_id: DocumentId,
    pub content: String,     // extracted text (may be empty for pure-image docs)
    pub source_link: String, // origin: path/URI/"note:..."/"asset:..."
    pub source_type: SourceType, // enum: Text|File|Image|Pdf|Note|Transcript|DriveFile|Asset|Other(u8)
    pub timestamp: i64,          // ms epoch
    pub document_name: Option<String>,
    pub image: Option<ImageBytes>, // original bytes ONLY for image/pdf-page docs (deviation: read while indexing, not stored)
    pub mime_type: Option<String>,
    pub user_id: String,            // partition key, default "local_user"
    pub embedding_model_id: String, // provider id + model + dims, populated on index
}

/// `Chunk.kind`: how a chunk was embedded. Serialized as `"Text"`, `"Audio"` or
/// `{"Image":{"vision_tokens":N}}`. (not in spec 20)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChunkKind {
    Text,
    Image { vision_tokens: u32 },
    Audio,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub chunk_id: ChunkId,
    pub document_id: DocumentId,
    pub ordinal: u32, // position within document
    pub text: String, // self-describing (invariant 4)
    pub embedding: Vec<f32>,
    pub kind: ChunkKind,             // Text | Image{vision_tokens} | Audio
    pub metadata: serde_json::Value, // free KV, SQL-filterable (json_extract)
    pub expires_at: Option<i64>,     // unix seconds; None = no TTL
    pub embedding_model_id: String,
}

/// A search hit: the chunk and its cosine similarity (dot product of L2-normalized
/// vectors). (not in spec 20)
#[derive(Clone, Debug, PartialEq)]
pub struct ScoredChunk {
    pub chunk: Chunk,
    pub score: f32,
}

#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn id(&self) -> EmbeddingModelId; // "local/embeddinggemma-2@768" etc
    fn dimensions(&self) -> u32;
    fn max_batch(&self) -> usize;
    /// The largest per-image vision-token budget this provider can embed, or `None`
    /// when it accepts no image input at all, as most do. The local ones do with the
    /// optional vision encoder. Image ingestion (IDX-9) clamps the configured budget to
    /// it. Text-only providers must never receive an [`EmbedInput`] with `image` set.
    /// (not in spec 20)
    fn vision_capacity(&self) -> Option<u32> {
        None
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>>;
}

#[derive(Clone, PartialEq)]
pub struct EmbedInput {
    pub text: Option<String>,
    pub image: Option<ImageBytes>,
    pub audio: Option<AudioBytes>,
    pub hint: TaskHint,
    pub is_query: bool,
}

// `GenerationProvider` and its request/response/streaming types live in [`generation`];
// the provisional IDX-0 shapes were finalized there by IDX-13/14 (not in spec 20).

pub trait Chunker: Send + Sync {
    fn chunk(&self, text: &str, max_tokens: usize, overlap: usize) -> Vec<String>;
    /// What `max_tokens` counts, recorded per document: `tokens`, `characters`, `words`.
    /// (not in spec 20)
    fn unit(&self) -> &'static str;
}
// impls: TokenChunker (SentencePiece), CharChunker (fallback)

pub trait VectorStore: Send + Sync {
    fn upsert_chunks(&mut self, doc: &SourceRecord, chunks: &[Chunk]) -> Result<()>;
    fn delete_document(&mut self, document_id: &str) -> Result<()>;
    fn search(&self, q: &SearchQuery) -> Result<Vec<ScoredChunk>>;
}

#[derive(Clone, PartialEq)]
pub struct SearchQuery {
    pub embedding: Vec<f32>,
    pub top_k: u32,          // default 5
    pub min_similarity: f32, // default 0.0
    pub allowed_document_ids: Option<Vec<String>>,
    pub metadata_filter: Option<Vec<(String, String)>>, /* (json_path, value) */
    pub as_of: Option<i64>,                             /* TTL view */
    /// The embedding space the caller believes the index holds. When it names a model
    /// the stored rows disagree with, `search` refuses with `DimMismatch` (invariant 1).
    /// `None` keeps the P1 dim-length-only guard. (not in spec 20, roadmap P2 contract
    /// refinement)
    pub embedding_model_id: Option<EmbeddingModelId>,
}

impl SearchQuery {
    /// Query with the retrieval defaults (`top_k = 5`, `min_similarity = 0.0`) and
    /// no filters. (not in spec 20)
    pub fn new(embedding: Vec<f32>) -> Self {
        Self {
            embedding,
            top_k: 5,
            min_similarity: 0.0,
            allowed_document_ids: None,
            metadata_filter: None,
            as_of: None,
            embedding_model_id: None,
        }
    }
}

pub trait Parser: Send + Sync {
    // per mime; see track 21
    fn supports(&self, mime: &str, ext: &str) -> bool;
    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument>;
}

/// One image produced by a parser: a page render, an embedded figure, or the whole input
/// for image files. (not in spec 20)
#[derive(Clone, PartialEq)]
pub struct ImageAsset {
    pub bytes: ImageBytes,
    pub mime: Option<String>,
}

#[derive(Clone, PartialEq)]
pub struct ParsedDocument {
    pub text: String,
    pub images: Vec<ImageAsset>, /* page renders / embedded images */
    pub title: Option<String>,
    pub meta: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_type_round_trips_through_its_storage_int() {
        for value in 0u8..=9 {
            assert_eq!(SourceType::from_u8(value).to_u8(), value);
        }
        // Libraries hold these numbers.
        assert_eq!(SourceType::from_u8(5), SourceType::Asset);
        assert_eq!(SourceType::from_u8(6), SourceType::Note);
        assert_eq!(SourceType::from_u8(42), SourceType::Other(42));

        // Overlapping `Other(0..=7)` values compare and hash identically to named variants.
        use std::hash::{DefaultHasher, Hash, Hasher};
        let hash = |st: SourceType| {
            let mut h = DefaultHasher::new();
            st.hash(&mut h);
            h.finish()
        };
        assert_eq!(SourceType::Other(5), SourceType::Asset);
        assert_eq!(hash(SourceType::Other(5)), hash(SourceType::Asset));
        for v in 0u8..=255 {
            assert_eq!(
                SourceType::from_u8(SourceType::Other(v).to_u8()),
                SourceType::Other(v)
            );
        }
    }

    #[test]
    fn source_type_and_chunk_kind_round_trip_through_serde() {
        for kind in [SourceType::Text, SourceType::Pdf, SourceType::Other(9)] {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(serde_json::from_str::<SourceType>(&json).unwrap(), kind);
        }

        for kind in [
            ChunkKind::Text,
            ChunkKind::Image { vision_tokens: 256 },
            ChunkKind::Audio,
        ] {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(serde_json::from_str::<ChunkKind>(&json).unwrap(), kind);
        }
        assert_eq!(
            serde_json::to_string(&ChunkKind::Image { vision_tokens: 256 }).unwrap(),
            r#"{"Image":{"vision_tokens":256}}"#
        );
    }

    #[test]
    fn source_record_and_chunk_round_trip_through_serde() {
        let record = SourceRecord {
            document_id: "doc-1".into(),
            content: "hello".into(),
            source_link: "asset:lib/assets/about.txt".into(),
            source_type: SourceType::Asset,
            timestamp: 1_797_773_774_000,
            document_name: Some("About".into()),
            image: Some(vec![0x89, 0x50, 0x4e, 0x47]),
            mime_type: Some("text/plain".into()),
            user_id: DEFAULT_USER_ID.into(),
            embedding_model_id: "local/embeddinggemma-2-onnx@768".into(),
        };
        let json = serde_json::to_string(&record).unwrap();
        assert_eq!(serde_json::from_str::<SourceRecord>(&json).unwrap(), record);

        let chunk = Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: "doc-1".into(),
            ordinal: 0,
            text: "hello".into(),
            embedding: vec![0.5, -0.5],
            kind: ChunkKind::Text,
            metadata: serde_json::json!({ "page": 1 }),
            expires_at: None,
            embedding_model_id: "local/embeddinggemma-2-onnx@768".into(),
        };
        let json = serde_json::to_string(&chunk).unwrap();
        assert_eq!(serde_json::from_str::<Chunk>(&json).unwrap(), chunk);
    }

    #[test]
    fn search_query_has_the_retrieval_defaults() {
        let query = SearchQuery::new(vec![1.0]);
        assert_eq!(query.top_k, 5);
        assert_eq!(query.min_similarity, 0.0);
        assert!(query.allowed_document_ids.is_none());
        assert!(query.metadata_filter.is_none());
        assert!(query.as_of.is_none());
    }
}
