//! IDX-16 acceptance suite (feature `docmap`): the document map over a seeded index.
//!
//! The fixtures are 24 deterministic synthetic documents in three topic groups —
//! each document is one or two chunk rows whose embeddings sit around the group's
//! base direction with index-derived noise — written straight through the store API,
//! so the suite needs no embedder, no model files and no network. The map builder is
//! a pure function of those rows, which is what makes the bitwise-determinism
//! assertion meaningful. Split by concern under the 400-line rule: [`builder`] runs
//! the map-building acceptance, [`store_view`] the persisted-table round-trips.

mod builder;
mod store_view;

use hiddengems_core::config::MapConfig;
use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::map::MapOptions;
use hiddengems_core::store::Store;

pub(crate) const MODEL: &str = "local/docmap-test@8";
pub(crate) const DIMS: usize = 8;
/// Three topic groups of 8 documents each: 24 mapped documents.
pub(crate) const GROUPS: usize = 3;
pub(crate) const DOCS_PER_GROUP: usize = 8;
pub(crate) const GROUP_TERMS: [&str; 3] = ["budget", "recipe", "transit"];

/// A chunk embedding around group `group`'s base direction with per-document noise.
pub(crate) fn group_vector(group: usize, document: usize, chunk_index: usize) -> Vec<f32> {
    let mut vector = vec![0.0f32; DIMS];
    // The topic base spreads over the first dims of the group's third of the space.
    let base = group * 2;
    vector[base] = 1.0;
    vector[base + 1] = if chunk_index.is_multiple_of(2) {
        0.25
    } else {
        -0.25
    };
    // Deterministic noise keeps documents distinct without letting any cross the
    // topic boundary.
    let noise = ((document * 7 + chunk_index * 3) % 5) as f32 / 25.0 - 0.08;
    vector[(base + 2) % DIMS] = noise;
    let norm: f32 = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    vector.into_iter().map(|v| v / norm).collect()
}

pub(crate) fn source(id: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: format!("{id} body text"),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

pub(crate) fn chunk(
    document_id: &str,
    ordinal: u32,
    embedding: Vec<f32>,
    expires_at: Option<i64>,
) -> Chunk {
    let term = match document_index(document_id) {
        Some(index) => GROUP_TERMS[index / DOCS_PER_GROUP],
        None => "notes",
    };
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: format!("{term} notes chunk {ordinal} shared {term} context"),
        embedding,
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at,
        embedding_model_id: MODEL.into(),
    }
}

/// `topic-g<group>-d<doc>` -> the flat document index; fixture-shaped ids only.
pub(crate) fn document_index(document_id: &str) -> Option<usize> {
    let tail = document_id.strip_prefix("topic-g")?;
    let (group, doc) = tail.split_once("-d")?;
    Some(group.parse::<usize>().ok()? * DOCS_PER_GROUP + doc.parse::<usize>().ok()?)
}

/// Seeds the full 24-document fixture (plus optional extras decided by the caller).
pub(crate) fn seed(store: &Store) {
    for group in 0..GROUPS {
        for doc in 0..DOCS_PER_GROUP {
            let id = format!("topic-g{group}-d{doc:02}");
            store.insert_source(&source(&id), "h").unwrap();
            let mut chunks = Vec::new();
            for ordinal in 0..2 {
                chunks.push(chunk(
                    &id,
                    ordinal,
                    group_vector(group, doc, ordinal as usize),
                    None,
                ));
            }
            store.insert_chunks(&chunks).unwrap();
        }
    }
}

pub(crate) fn default_options() -> MapOptions {
    MapOptions::from(&MapConfig::default())
}
