//! Deterministic offline doubles (feature `mock`) for the CLI (`HG_EMBED_DUMMY=1`,
//! `HG_GEN_DUMMY=1`) and any test: SHA-256-folded embedder plus a scripted generator.
//! Not models — they exist so the full ingest -> search -> ask loop runs with zero
//! model files and zero network, and so fault-injection tests can script provider
//! failures precisely.
//!
//! Determinism is the contract: identical text always yields the identical vector, and
//! generator replies are fixed strings, so results rank and stream stably.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use sha2::{Digest, Sha256};

use hiddengems_core::contract::{
    EmbedInput, EmbeddingModelId, EmbeddingProvider, GenRequest, GenResponse, GenUsage,
    GenerationProvider, OnDelta, TaskHint,
};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::rag::NO_ANSWER_FOUND;

/// Dimensions of the mock space (recorded in the model id, invariant 1).
pub const MOCK_DIMS: u32 = 8;
/// The model id rows written by this embedder carry.
pub const MODEL_ID: &str = "mock/hash@8";

/// A scripted failure the mock doubles can emit.
#[derive(Clone, Debug)]
struct ScriptedFailure {
    message: String,
    retryable: bool,
}

impl ScriptedFailure {
    fn to_error(&self, provider: &str) -> Error {
        let mut error = ProviderError::new(provider, self.message.clone());
        if self.retryable {
            error = error.retryable();
        }
        Error::Provider(error)
    }
}

/// The deterministic embedder.
#[derive(Debug, Default)]
pub struct MockEmbedder {
    calls: AtomicUsize,
    dims: u32,
    failure: Option<ScriptedFailure>,
}

impl MockEmbedder {
    pub fn new() -> Self {
        Self::default()
    }

    /// An embedder with a non-default dimensionality (invariant-1 mismatch tests).
    pub fn with_dims(dims: u32) -> Self {
        Self {
            dims,
            ..Self::default()
        }
    }

    /// An embedder that always fails (fault injection).
    pub fn failing(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            failure: Some(ScriptedFailure {
                message: message.into(),
                retryable,
            }),
            ..Self::default()
        }
    }

    /// How many `embed` calls were made (tests assert zero re-embeds on hash skip).
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }

    /// The vector for `text`: SHA-256 bytes folded into `MOCK_DIMS` f32 lanes,
    /// L2-normalized.
    pub fn vector_for(text: &str) -> Vec<f32> {
        Self::vector_for_dims(text, MOCK_DIMS)
    }

    fn vector_for_dims(text: &str, dims: u32) -> Vec<f32> {
        let digest = Sha256::digest(text.as_bytes());
        let mut vector = vec![0f32; dims as usize];
        let lanes = vector.len();
        for (i, byte) in digest.iter().enumerate() {
            vector[i % lanes] += (*byte as f32 / 255.0) - 0.5 + (i as f32).mul_add(0.001, 0.0);
        }
        let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > f32::EPSILON {
            for value in &mut vector {
                *value /= norm;
            }
        }
        vector
    }
}

#[async_trait]
impl EmbeddingProvider for MockEmbedder {
    fn id(&self) -> EmbeddingModelId {
        format!("mock/hash@{}", self.dimensions())
    }

    fn dimensions(&self) -> u32 {
        if self.dims == 0 { MOCK_DIMS } else { self.dims }
    }

    fn max_batch(&self) -> usize {
        16
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(failure) = &self.failure {
            return Err(failure.to_error("mock"));
        }
        let dims = self.dimensions();
        Ok(inputs
            .iter()
            .map(|input| {
                // The query/document distinction matters to real models only; the mock
                // hashes the raw text either way, keeping the test space self-consistent.
                let _ = input.hint != TaskHint::Document || input.is_query;
                MockEmbedder::vector_for_dims(input.text.as_deref().unwrap_or(""), dims)
            })
            .collect())
    }
}

/// The deterministic generator. Default behavior: a grounded prompt (it contains the
/// context scaffold) is answered with a canned reply citing the first `(doc: id)` in
/// the context — so citation resolution is exercised end to end — and anything else is
/// answered with the exact `NO_ANSWER_FOUND` handoff literal. Scripted replies override
/// this for tier tests; scripted failures drive the chain's fault injection.
#[derive(Debug, Default)]
pub struct MockGenerator {
    calls: AtomicUsize,
    replies: Mutex<Vec<String>>,
    failure: Option<ScriptedFailure>,
    failures_first: usize,
}

impl MockGenerator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replies with the scripted strings in order (the last one repeats when the script
    /// runs out).
    pub fn with_replies(replies: Vec<String>) -> Self {
        Self {
            replies: Mutex::new(replies),
            ..Self::default()
        }
    }

    /// A generator that always fails (fault injection for the provider chain).
    pub fn failing(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            failure: Some(ScriptedFailure {
                message: message.into(),
                retryable,
            }),
            failures_first: usize::MAX,
            ..Self::default()
        }
    }

    /// Fails the first `failures` calls, then serves `reply` (breaker half-open probes).
    pub fn failing_then(
        failures: usize,
        message: impl Into<String>,
        retryable: bool,
        reply: impl Into<String>,
    ) -> Self {
        Self {
            replies: Mutex::new(vec![reply.into()]),
            failure: Some(ScriptedFailure {
                message: message.into(),
                retryable,
            }),
            failures_first: failures,
            ..Self::default()
        }
    }

    /// How many `generate_stream` calls were made.
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }

    fn next_reply(&self, req: &GenRequest) -> String {
        let script = self
            .replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !script.is_empty() {
            let index = self.call_count().saturating_sub(1).min(script.len() - 1);
            return script[index].clone();
        }
        // Default behavior: cite the first context document, else hand off.
        if let Some(document_id) = first_context_document(req) {
            return format!("Grounded mock answer based on [doc: {document_id}].");
        }
        NO_ANSWER_FOUND.to_owned()
    }
}

/// The first `(doc: <id>)` id in a grounded prompt (the context scaffold's layout).
fn first_context_document(req: &GenRequest) -> Option<String> {
    if !req
        .prompt
        .contains(hiddengems_core::rag::prompts::rag::CONTEXT_SCAFFOLD)
    {
        return None;
    }
    let start = req.prompt.find("(doc: ")? + "(doc: ".len();
    let end = req.prompt[start..].find(')')? + start;
    Some(req.prompt[start..end].to_owned())
}

#[async_trait]
impl GenerationProvider for MockGenerator {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(failure) = &self.failure
            && call < self.failures_first
        {
            return Err(failure.to_error("mock"));
        }
        let reply = self.next_reply(&req);
        // Stream in two deterministic halves so streaming paths are observable.
        let split = reply.floor_char_boundary(reply.len() / 2);
        on_delta(&reply[..split])?;
        on_delta(&reply[split..])?;
        Ok(GenResponse {
            text: reply,
            usage: GenUsage {
                input_tokens: (req.prompt.len() / 4) as u64,
                output_tokens: 4,
            },
            model: "mock/script".into(),
            ..GenResponse::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn identical_text_yields_identical_vectors_and_unit_norm() {
        let embedder = MockEmbedder::new();
        let input = |text: &str| EmbedInput {
            text: Some(text.to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::Document,
            is_query: false,
        };
        let vectors = embedder
            .embed(&[input("alpha"), input("alpha"), input("beta")])
            .await
            .unwrap();
        assert_eq!(vectors[0], vectors[1]);
        assert_ne!(vectors[0], vectors[2]);
        for vector in &vectors {
            let norm: f64 = vector
                .iter()
                .map(|v| (*v as f64) * (*v as f64))
                .sum::<f64>()
                .sqrt();
            assert!((norm - 1.0).abs() < 1e-6, "norm {norm}");
            assert_eq!(vector.len(), MOCK_DIMS as usize);
        }
        assert_eq!(embedder.call_count(), 1);
        assert_eq!(embedder.id(), "mock/hash@8");
    }

    #[tokio::test]
    async fn the_generator_cites_context_documents_and_hands_off_otherwise() {
        let generator = MockGenerator::new();
        let grounded = GenRequest::new(format!(
            "{} \n[1] (doc: budget-1) text",
            hiddengems_core::rag::prompts::rag::CONTEXT_SCAFFOLD
        ));
        let mut deltas = Vec::new();
        let response = {
            let mut sink = |delta: &str| {
                deltas.push(delta.to_owned());
                Ok(())
            };
            generator
                .generate_stream(grounded, &mut sink)
                .await
                .unwrap()
        };
        assert_eq!(
            response.text,
            "Grounded mock answer based on [doc: budget-1]."
        );
        assert_eq!(
            deltas.join(""),
            response.text,
            "deltas concatenate to the text"
        );

        let general = generator
            .generate_stream(GenRequest::new("plain question"), &mut |delta| {
                let _ = delta;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(general.text, NO_ANSWER_FOUND);
        assert_eq!(generator.call_count(), 2);
    }

    #[tokio::test]
    async fn scripted_replies_repeat_the_last_entry_and_failures_are_classified() {
        let generator = MockGenerator::with_replies(vec!["first".into(), "second".into()]);
        for expected in ["first", "second", "second"] {
            let response = generator
                .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
                .await
                .unwrap();
            assert_eq!(response.text, expected);
        }
        assert_eq!(generator.call_count(), 3);

        let failing = MockGenerator::failing("503", true);
        let error = failing
            .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Provider(e) if e.retryable),
            "retryable flag survives: {error}"
        );
    }
}
