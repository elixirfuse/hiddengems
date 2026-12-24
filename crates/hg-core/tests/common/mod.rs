//! Shared offline doubles and fixtures for the rag integration tests (`rag_pipeline`,
//! `rag_citations`): a deterministic embedder, a scripted generator, and a three-
//! document store. No `hg-providers` code — the dependency direction forbids using it
//! from `hg-core`.
//!
//! Each test target uses a subset of these helpers, hence the blanket `allow`.

#![allow(dead_code)]

pub mod golden;
pub mod office_fixtures;
pub mod pdf_visual;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use hiddengems_core::Result;
use hiddengems_core::contract::{
    Chunk, ChunkKind, EmbedInput, EmbeddingProvider, GenRequest, GenResponse, GenUsage,
    GenerationProvider, OnDelta, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID,
};
use hiddengems_core::error::{Error, ProviderError};
use hiddengems_core::rag::{AnswerOptions, AnswerOutcome, AnswerPipeline, ResolvedAnswer};
use hiddengems_core::store::Store;

pub const MODEL: &str = "mock/embed@4";
pub const DIMS: u32 = 4;

/// Maps exact query texts to distinct unit vectors; anything else fails loudly.
pub struct MockEmbedder {
    table: Vec<(&'static str, usize)>,
}

#[async_trait]
impl EmbeddingProvider for MockEmbedder {
    fn id(&self) -> String {
        MODEL.to_owned()
    }

    fn dimensions(&self) -> u32 {
        DIMS
    }

    fn max_batch(&self) -> usize {
        8
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        inputs
            .iter()
            .map(|input| {
                let text = input.text.as_deref().ok_or_else(|| {
                    Error::Provider(ProviderError::new(MODEL, "no text in the embed input"))
                })?;
                let hot = self
                    .table
                    .iter()
                    .find(|(known, _)| *known == text)
                    .map(|(_, hot)| *hot)
                    .ok_or_else(|| {
                        Error::Provider(ProviderError::new(
                            MODEL,
                            format!("no vector for `{text}`"),
                        ))
                    })?;
                Ok(unit(hot))
            })
            .collect()
    }
}

/// Gives every input the same vector.
pub struct AnyEmbedder;

#[async_trait]
impl EmbeddingProvider for AnyEmbedder {
    fn id(&self) -> String {
        MODEL.to_owned()
    }

    fn dimensions(&self) -> u32 {
        DIMS
    }

    fn max_batch(&self) -> usize {
        8
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Ok(vec![unit(0); inputs.len()])
    }
}

/// Scripted generator: each call pops the next delta list (FIFO) and streams it through
/// the callback; every request is recorded for assertions.
pub struct MockGeneration {
    replies: Mutex<VecDeque<Vec<&'static str>>>,
    requests: Arc<Mutex<Vec<GenRequest>>>,
}

impl MockGeneration {
    /// Returns the mock plus the shared handle its recorded requests land in.
    pub fn with_replies(replies: &[&[&'static str]]) -> (Self, Arc<Mutex<Vec<GenRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mock = Self {
            replies: Mutex::new(replies.iter().map(|deltas| deltas.to_vec()).collect()),
            requests: Arc::clone(&requests),
        };
        (mock, requests)
    }
}

#[async_trait]
impl GenerationProvider for MockGeneration {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let mut replies = self.replies.lock().unwrap_or_else(|p| p.into_inner());
        let deltas = replies
            .pop_front()
            .unwrap_or_else(|| panic!("no scripted reply left for `{}`", req.prompt));
        drop(replies);
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(req);
        let mut text = String::new();
        for delta in deltas {
            on_delta(delta)?;
            text.push_str(delta);
        }
        Ok(GenResponse {
            text,
            usage: GenUsage {
                input_tokens: 1,
                output_tokens: 1,
            },
            ..GenResponse::default()
        })
    }
}

pub fn unit(hot: usize) -> Vec<f32> {
    let mut vector = vec![0.0; DIMS as usize];
    vector[hot] = 1.0;
    vector
}

pub fn source(document_id: &str, document_name: Option<&str>) -> SourceRecord {
    SourceRecord {
        document_id: document_id.into(),
        content: format!("content of {document_id}"),
        source_link: format!("/docs/{document_id}.txt"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: document_name.map(str::to_owned),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

pub fn chunk(document_id: &str, ordinal: u32, hot: usize) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: format!("chunk {ordinal} of {document_id}"),
        embedding: unit(hot),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: MODEL.into(),
    }
}

/// Two named documents + one unnamed, each with one chunk in its own embedding
/// direction. `ask budget` / `ask meeting` / `ask plain` map onto the matching
/// direction; `ask nothing` is orthogonal to all of them.
pub fn seed(store: &Store) -> Result<()> {
    store.insert_source(&source("budget-2026", Some("Budget 2026")), "h1")?;
    store.insert_source(&source("meeting-notes", Some("Meeting Notes")), "h2")?;
    store.insert_source(&source("plain", None), "h3")?;
    store.insert_chunks(&[
        chunk("budget-2026", 0, 0),
        chunk("meeting-notes", 0, 1),
        chunk("plain", 0, 2),
    ])?;
    Ok(())
}

pub fn embedder() -> MockEmbedder {
    MockEmbedder {
        table: vec![
            ("ask budget", 0),
            ("ask meeting", 1),
            ("ask plain", 2),
            ("ask nothing", 3),
        ],
    }
}

/// A pipeline over `store` whose generator replays `replies`; returns the shared handle
/// the recorded requests land in.
pub fn new_pipeline(
    store: Arc<Store>,
    options: AnswerOptions,
    replies: &[&[&'static str]],
) -> (AnswerPipeline, Arc<Mutex<Vec<GenRequest>>>) {
    let (generation, requests) = MockGeneration::with_replies(replies);
    let pipeline =
        AnswerPipeline::with_options(store, Arc::new(embedder()), Arc::new(generation), options);
    (pipeline, requests)
}

pub fn recorded(requests: &Arc<Mutex<Vec<GenRequest>>>) -> Vec<GenRequest> {
    requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub fn grounded(outcome: AnswerOutcome) -> ResolvedAnswer {
    match outcome {
        AnswerOutcome::Grounded(answer) => answer,
        other => panic!("expected a grounded answer, got {other:?}"),
    }
}

/// Builds a minimal uncompressed PDF with one page per entry: each content stream is a
/// single `BT /F1 24 Tf 72 720 Td (text) Tj ET` under a Helvetica/WinAnsi font, with a
/// correct xref table and trailer. An empty (or whitespace-only) entry produces a page
/// with no extractable text — the scanned/visual fixture case. PDF text is ASCII-safe
/// here; parentheses and backslashes are escaped like the PDF string syntax requires.
///
/// Fixtures are generated, not committed (IDX-9 convention; `.gitattributes` marks
/// `*.pdf` binary either way).
pub fn text_pdf(pages: &[&str]) -> Vec<u8> {
    text_pdf_with_banner(pages, "")
}

/// Same pages, different bytes: `banner` rides as a `%` comment line inside every
/// content stream (a no-op for PDF operators, invisible to the text layer) — the
/// "identical extracted text, different payload" fixture the byte-level hash-coverage
/// test needs (invariant 7, IDX-10).
pub fn text_pdf_with_banner(pages: &[&str], banner: &str) -> Vec<u8> {
    fn escape(text: &str) -> String {
        let mut escaped = String::with_capacity(text.len());
        for char in text.chars() {
            match char {
                '\\' | '(' | ')' => {
                    escaped.push('\\');
                    escaped.push(char);
                }
                _ => escaped.push(char),
            }
        }
        escaped
    }

    let page_count = pages.len();
    let first_page = 3usize;
    let font_number = first_page + 2 * page_count;
    let mut objects: Vec<String> = Vec::new();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());
    let kids: Vec<String> = (0..page_count)
        .map(|index| format!("{} 0 R", first_page + 2 * index))
        .collect();
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
        kids.join(" ")
    ));
    for (index, text) in pages.iter().enumerate() {
        let page_number = first_page + 2 * index;
        let content_number = page_number + 1;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents \
             {content_number} 0 R /Resources << /Font << /F1 {font_number} 0 R >> >> >>"
        ));
        let mut stream = format!("BT /F1 24 Tf 72 720 Td ({}) Tj ET", escape(text));
        if !banner.is_empty() {
            stream.push_str(&format!("\n% {banner}"));
        }
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
         /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    );

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// Flags a handcrafted PDF's trailer as encrypted (`/Encrypt N 0 R`) without doing any
/// actual crypto: enough for the parser's refuse-early scan.
pub fn mark_encrypted(pdf: &[u8]) -> Vec<u8> {
    let text = String::from_utf8(pdf.to_vec()).expect("handcrafted PDFs are ASCII");
    text.replacen("trailer\n<< /Size", "trailer\n<< /Encrypt 8 0 R /Size", 1)
        .into_bytes()
}
