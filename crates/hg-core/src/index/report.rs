//! Per-document outcomes for one indexing run (split out of `index/mod.rs` to keep
//! every file under the 400-line rule; the re-exports keep the public paths stable).

/// Why a document was left as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipReason {
    /// No parser reads this format.
    UnsupportedFormat,
    /// The file was ingested before and says the same.
    FileUnchanged,
    /// The document is indexed with this content.
    ContentUnchanged,
    /// Stored, but search cannot find it: there is no text in it.
    NoText,
    /// The same for a PDF, which is then usually a scan.
    NoTextInPdf,
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnsupportedFormat => "unsupported format",
            Self::FileUnchanged => "uri + content hash match",
            Self::ContentUnchanged => "content hash matches",
            Self::NoText => "it has no text",
            Self::NoTextInPdf => "visual pdf: no text pages (no renderer available)",
        })
    }
}

/// How a document fared.
#[derive(Clone, Debug, PartialEq)]
pub enum IndexStatus {
    /// `doc_state` matched the content hash and model: nothing was re-embedded.
    Skipped { reason: SkipReason },
    /// Freshly chunked + embedded; `chunks` rows were written in `embed_calls` batches.
    Indexed { chunks: usize, embed_calls: usize },
    /// This document failed; the pipeline continued with the rest.
    Failed { message: String },
}

/// One document's outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentResult {
    pub document_id: String,
    pub status: IndexStatus,
}

impl DocumentResult {
    /// The one-line form the CLI prints (IDX-8).
    pub fn summary(&self) -> String {
        match &self.status {
            IndexStatus::Skipped { reason } => {
                format!("skipped {} ({reason})", self.document_id)
            }
            IndexStatus::Indexed {
                chunks,
                embed_calls,
            } => {
                format!(
                    "indexed {} ({chunks} chunks, {embed_calls} embed calls)",
                    self.document_id
                )
            }
            IndexStatus::Failed { message } => {
                format!("failed {}: {message}", self.document_id)
            }
        }
    }
}

/// The outcome of a multi-document ingest: per-document results, never an abort.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexReport {
    pub results: Vec<DocumentResult>,
}

impl IndexReport {
    /// Counts by status, for the CLI summary line.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut indexed = 0;
        let mut skipped = 0;
        let mut failed = 0;
        for result in &self.results {
            match result.status {
                IndexStatus::Indexed { .. } => indexed += 1,
                IndexStatus::Skipped { .. } => skipped += 1,
                IndexStatus::Failed { .. } => failed += 1,
            }
        }
        (indexed, skipped, failed)
    }
}

/// Adds batch context to an embedding error while preserving [`ProviderError`] metadata
/// (`unreachable`, `retryable`, `retry_after`, `source`) and [`Error::DimMismatch`].
pub(crate) fn wrap_embed_error(
    error: crate::error::Error,
    model_id: String,
    batch_index: usize,
) -> crate::error::Error {
    use crate::error::{Error, ProviderError};
    match error {
        Error::Provider(mut provider) => {
            provider.message = format!("batch {batch_index}: {}", provider.message);
            Error::Provider(provider)
        }
        Error::DimMismatch { .. } => error,
        other => Error::Provider(ProviderError::new(
            model_id,
            format!("batch {batch_index}: {other}"),
        )),
    }
}
