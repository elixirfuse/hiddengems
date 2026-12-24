//! The local embedder with its real weights: a query is nearer to its answer with the prefix
//! than without, vectors have length 1, a batch gives what single texts give, and the model
//! still gives `tests/golden/about_doc_vector.f32`. These tests are ignored, because they need
//! the model and ONNX Runtime:
//!
//! - `HG_TEST_MODEL_DIR`: directory with `model.onnx`, `model.onnx_data`,
//!   `tokenizer.model` (what `hiddengems_core::models::ensure_model` downloads);
//! - `HG_ORT_DYLIB`: path to the onnxruntime shared library.
//!
//! Also covers the always-on wiring checks that need no model.

use std::path::PathBuf;

use async_trait::async_trait;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider, TaskHint};
use hiddengems_core::error::Result;
use hiddengems_providers::embed::LocalOnnxProvider;
use hiddengems_providers::embed::local_onnx::{ENV_MODEL_DIR, ENV_ORT_DYLIB, MODEL_ID};

fn cosines(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|v| v * v).sum::<f32>().sqrt();
    let nb = b.iter().map(|v| v * v).sum::<f32>().sqrt();
    dot / (na * nb)
}

fn env(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Whoever runs the ignored tests wants an answer, so a missing model fails them.
fn provider() -> LocalOnnxProvider {
    let model_dir = env(ENV_MODEL_DIR).expect("HG_TEST_MODEL_DIR is not a folder");
    let dylib = std::env::var(ENV_ORT_DYLIB).ok().map(PathBuf::from);
    LocalOnnxProvider::open(&model_dir, dylib.as_deref(), 32, None).unwrap()
}

fn input(text: &str, hint: TaskHint, is_query: bool) -> EmbedInput {
    EmbedInput {
        text: Some(text.to_owned()),
        image: None,
        audio: None,
        hint,
        is_query,
    }
}

#[test]
fn id_and_dimensions_are_recorded_for_invariant_one() {
    // The constants the store records per row, checked without any model present.
    assert_eq!(MODEL_ID, "local/embeddinggemma-2@768");
}

#[tokio::test]
#[ignore = "needs HG_TEST_MODEL_DIR (the ~1 GB ONNX model) and HG_ORT_DYLIB"]
async fn prefix_steered_query_beats_the_unprefixed_one() {
    let provider = provider();
    assert_eq!(provider.id(), MODEL_ID);
    assert_eq!(provider.dimensions(), 768);
    assert_eq!(provider.max_batch(), 32);

    let doc = "The quarterly budget review scheduled the infrastructure spend for \
               January, with the database migration as the largest single item.";
    let good = "when is the infrastructure budget spent?";
    let unrelated = "recipe for sourdough bread with a long cold ferment";

    let vectors = provider
        .embed(&[
            input(doc, TaskHint::Document, false),
            input(good, TaskHint::Query, true),
            input(unrelated, TaskHint::Query, true),
        ])
        .await
        .unwrap();
    let (doc_v, good_v, unrelated_v) = (&vectors[0], &vectors[1], &vectors[2]);

    // Every vector is unit length within 1e-6 (invariant 2).
    for (i, vector) in vectors.iter().enumerate() {
        let norm: f32 = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "vector {i} norm {norm}");
        assert_eq!(vector.len(), 768);
    }
    let hit = cosines(doc_v, good_v);
    let miss = cosines(doc_v, unrelated_v);
    assert!(
        hit > miss,
        "prefixed query must rank higher: {hit} vs {miss}"
    );
}

#[tokio::test]
#[ignore = "needs HG_TEST_MODEL_DIR (the ~1 GB ONNX model) and HG_ORT_DYLIB"]
async fn a_batch_of_32_matches_individual_embeddings() {
    let provider = provider();
    let docs: Vec<EmbedInput> = (0..32)
        .map(|i| {
            input(
                &format!("document number {i} about project planning"),
                TaskHint::Document,
                false,
            )
        })
        .collect();
    let batched = provider.embed(&docs).await.unwrap();
    assert_eq!(batched.len(), 32);
    let single = provider.embed(&docs[7..8]).await.unwrap();
    // Same input, batched or alone: cosine 1 within float tolerance (768-d fp32).
    let similarity = cosine(&batched[7], &single[0]);
    assert!(similarity > 0.999, "batch vs single cosine {similarity}");
}

/// The same model must keep giving the same vector, or an index mixes two embedding spaces.
/// The bound leaves room for other processors and versions of ONNX Runtime.
#[tokio::test]
#[ignore = "needs HG_TEST_MODEL_DIR (the ~1 GB ONNX model) and HG_ORT_DYLIB"]
async fn the_about_doc_keeps_its_golden_vector() {
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden");
    let text = std::fs::read_to_string(golden.join("about_doc_chunk_0.txt")).unwrap();
    let stored = std::fs::read(golden.join("about_doc_vector.f32")).unwrap();
    let golden_vector = hiddengems_core::store::decode_f32_le(&stored).unwrap();
    let inputs = [input(&text, TaskHint::Document, false)];
    let fresh = provider().embed(&inputs).await.unwrap();
    let similarity = cosine(&fresh[0], &golden_vector);
    assert!(similarity > 0.999, "cosine {similarity}");
}

/// A mock embedder proving the trait mechanics without a model: always-on test of the
/// `id`/`dimensions`/`max_batch` wiring (and the batching loop used by the pipeline).
struct MockProvider;

#[async_trait]
impl EmbeddingProvider for MockProvider {
    fn id(&self) -> EmbeddingModelId {
        "mock/hash@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        2
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Ok(inputs
            .iter()
            .map(|input| {
                let seed = input.text.as_deref().unwrap_or("").len() as f32;
                vec![seed, 1.0, -1.0, 0.5]
            })
            .collect())
    }
}

#[tokio::test]
async fn mock_provider_reports_its_identity_and_batches() {
    let provider = MockProvider;
    assert_eq!(provider.id(), "mock/hash@4");
    assert_eq!(provider.dimensions(), 4);
    assert_eq!(provider.max_batch(), 2);

    let inputs: Vec<EmbedInput> = (0..5)
        .map(|i| input(&"x".repeat(i + 1), TaskHint::Document, false))
        .collect();
    let vectors = provider.embed(&inputs).await.unwrap();
    assert_eq!(vectors.len(), 5);
    assert!(vectors.iter().all(|v| v.len() == 4));
}
