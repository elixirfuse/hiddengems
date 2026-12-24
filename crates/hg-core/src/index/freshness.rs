//! Whether an already indexed document still matches this pipeline's settings
//! (invariant 7: the hash skip is guarded per `(rag_engine, embedding_model_id)`, and
//! invariant 6: per document chunk params). Shared by the pipeline's own hash skip and
//! the `file_locations` shortcut in `hgem ingest`, so the two can never disagree.

use sha2::{Digest, Sha256};

use super::{FORMAT_VERSION, IndexPipeline, image};
use crate::chunk::CharChunker;
use crate::contract::{SourceRecord, SourceType};
use crate::error::{Error, Result};
use crate::store::DocState;

/// Recorded in place of a [`Chunker::unit`](crate::contract::Chunker::unit) for a document
/// that is one passage whatever the chunker: an image.
pub(super) const WHOLE: &str = "whole";

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Error::Io(std::io::Error::other(error)))?
}

/// The hash recorded for a document whose OCR failed on some page: never the hash of the
/// payload itself, so the next run re-indexes instead of skipping.
pub(super) fn retry_hash(content_hash: &str) -> String {
    hex_digest(format!("{content_hash}/ocr-incomplete").as_bytes())
}

/// Part of the hash of whatever is embedded by its looks: with a vision encoder that was not
/// there before, an unchanged photo must be read again.
pub fn vision_fingerprint(tokens: u32) -> String {
    format!(";vision={tokens}")
}

/// The part of `record` that the store keeps. It keeps no copy of a picture or PDF, so the
/// bytes, up to 1 GB, are not copied for it either.
fn stored_record(record: &SourceRecord, embedding_model_id: &str) -> SourceRecord {
    SourceRecord {
        document_id: record.document_id.clone(),
        content: record.content.clone(),
        source_link: record.source_link.clone(),
        source_type: record.source_type,
        timestamp: record.timestamp,
        document_name: record.document_name.clone(),
        image: match record.source_type {
            SourceType::Image | SourceType::Pdf => None,
            _ => record.image.clone(),
        },
        mime_type: record.mime_type.clone(),
        user_id: record.user_id.clone(),
        // What the caller put there does not matter: this model made the vectors.
        embedding_model_id: embedding_model_id.to_owned(),
    }
}

impl IndexPipeline {
    /// The hash the skip check compares. Documents that come with their original bytes
    /// (image files, IDX-9; PDFs, IDX-10) hash the bytes with the text, so two payloads that
    /// extract identically never hash-skip each other (invariant 7). PDFs fold in the
    /// extraction-capability fingerprint (review finding 6): enabling OCR or changing the
    /// render settings must re-index a scanned PDF that earlier indexed zero chunks, and a
    /// third unchanged run skips again.
    pub(super) fn payload_hash(
        &self,
        record: &SourceRecord,
        embedded_images: &[crate::contract::ImageAsset],
    ) -> String {
        let [text, bytes] = image::payload(record);
        let mut capability = String::new();
        if record.image.is_some() && record.source_type == SourceType::Pdf {
            capability = self
                .visual_pdf
                .capability_fingerprint(self.options.pdf_render_dpi, &self.options.ocr_language);
        }
        // Added only when there is something to add, so that libraries without a vision
        // encoder keep their hashes.
        let shown = (record.image.is_some()
            && match record.source_type {
                SourceType::Image => true,
                SourceType::Pdf => !self.visual_pdf.is_empty(),
                _ => false,
            })
            || !embedded_images.is_empty();
        if let Some(tokens) = self.embedder.vision_capacity().filter(|_| shown) {
            capability.push_str(&vision_fingerprint(tokens));
        }
        let mut parts = vec![text, bytes];
        parts.extend(embedded_images.iter().map(|asset| asset.bytes.as_slice()));
        parts.push(capability.as_bytes());
        hex_digest_of(&parts)
    }

    /// What this pipeline records about `record`.
    pub(super) fn new_state(&self, record: &SourceRecord, content_hash: &str) -> Result<DocState> {
        let small = |value: usize, key: &str| {
            u32::try_from(value).map_err(|_| Error::config(key, "must fit in u32"))
        };
        let (limit, overlap) = (
            self.options.max_tokens_per_chunk,
            self.options.chunk_overlap,
        );
        Ok(DocState {
            document_id: record.document_id.clone(),
            rag_engine: self.options.rag_engine.clone(),
            content_hash: content_hash.to_owned(),
            embedding_model_id: self.embedder.id(),
            format_version: FORMAT_VERSION,
            max_tokens_per_chunk: small(limit, "chunking.max_tokens_per_chunk")?,
            chunk_overlap: small(overlap, "chunking.chunk_overlap")?,
            chunker: Some(self.chunker.unit().to_owned()),
        })
    }

    /// `true` when `state` was written with this pipeline's embedding model and chunk
    /// params. Says nothing about the content; callers compare the hash themselves.
    pub(super) fn settings_match(&self, state: &DocState) -> bool {
        state.embedding_model_id == self.embedder.id()
            && state.max_tokens_per_chunk as usize == self.options.max_tokens_per_chunk
            && state.chunk_overlap as usize == self.options.chunk_overlap
            && self.cut_is_current(state.chunker.as_deref())
    }

    /// Characters are what is left without a tokenizer, so they never replace another cut:
    /// a tokenizer that is missing for one run must not undo the better passages.
    fn cut_is_current(&self, recorded: Option<&str>) -> bool {
        let unit = self.chunker.unit();
        unit == CharChunker::UNIT || recorded == Some(unit) || recorded == Some(WHOLE)
    }

    /// Refuses `document_id` when the rest of the index holds another embedding space
    /// (invariant 1). The store write checks this too, but only after everything has been
    /// embedded; this runs first so a refusal costs no model time or API money.
    pub(super) async fn check_space_async(&self, document_id: &str) -> Result<()> {
        let store = std::sync::Arc::clone(&self.store);
        let id = document_id.to_owned();
        let got_model = self.embedder.id();
        let got_dims = self.embedder.dimensions();
        blocking(move || match store.space_besides(&id)? {
            Some((expected_model, expected)) if expected_model != got_model => {
                Err(Error::DimMismatch {
                    expected_model,
                    expected,
                    got_model,
                    got: got_dims,
                })
            }
            _ => Ok(()),
        })
        .await
    }

    /// Commits the document replacement transaction off the async executor.
    pub(super) async fn commit_doc(
        &self,
        record: &SourceRecord,
        content_hash: &str,
        chunk_rows: Vec<crate::contract::Chunk>,
        state: DocState,
        file_location: Option<(&str, &str)>,
    ) -> Result<()> {
        let store = std::sync::Arc::clone(&self.store);
        let record = stored_record(record, &state.embedding_model_id);
        let content_hash = content_hash.to_owned();
        let file_location = file_location.map(|(uri, hash)| (uri.to_owned(), hash.to_owned()));
        blocking(move || {
            let uri_ref = file_location
                .as_ref()
                .map(|(uri, hash)| (uri.as_str(), hash.as_str()));
            store.replace_document_with_uri(
                &record,
                &content_hash,
                &chunk_rows,
                &state,
                uri_ref,
            )?;
            Ok(())
        })
        .await
    }

    /// `true` when `document_id` is indexed under this pipeline's current settings. A
    /// caller holding its own content hash still needs this before skipping: matching
    /// bytes indexed with another model or chunk size are stale. (not in spec 20)
    pub fn indexed_with_current_settings(&self, document_id: &str) -> Result<bool> {
        Ok(self
            .store
            .doc_state(document_id, &self.options.rag_engine)?
            .is_some_and(|state| self.settings_match(&state)))
    }
}

/// sha256 of `bytes`, hex-encoded (the `content_hash` format everywhere in the store).
pub fn hex_digest(bytes: &[u8]) -> String {
    hex_digest_of(&[bytes])
}

/// [`hex_digest`] of `parts` as if they were one. Joining them first would hold a large file
/// in memory once more.
pub fn hex_digest_of(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// [`hex_digest`] of a file of any size.
pub fn hex_digest_of_file(path: &std::path::Path) -> std::io::Result<String> {
    let mut file = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
    let mut hasher = Sha256::new();
    loop {
        let bytes = std::io::BufRead::fill_buf(&mut file)?;
        if bytes.is_empty() {
            break;
        }
        hasher.update(bytes);
        let read = bytes.len();
        std::io::BufRead::consume(&mut file, read);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::store::Store;

    #[test]
    fn only_bytes_that_the_store_keeps_are_copied() {
        let store = Store::open_in_memory().unwrap();
        for value in 0..=8 {
            let record = SourceRecord {
                document_id: format!("doc-{value}"),
                content: "words".into(),
                source_link: "/a".into(),
                source_type: SourceType::from_u8(value),
                timestamp: 7,
                document_name: Some("a".into()),
                image: Some(vec![1, 2, 3]),
                mime_type: Some("image/png".into()),
                user_id: "someone".into(),
                embedding_model_id: "whatever".into(),
            };
            let made = stored_record(&record, "m@2");
            let seen = matches!(record.source_type, SourceType::Image | SourceType::Pdf);
            assert_eq!(made.image.is_none(), seen, "{:?}", record.source_type);

            // The store decides by a list of its own. A difference would lose bytes.
            let whole = SourceRecord {
                embedding_model_id: "m@2".into(),
                ..record
            };
            store.insert_source(&whole, "h").unwrap();
            let row = store.source(&whole.document_id).unwrap().unwrap();
            assert!(row.record == made, "{:?}", whole.source_type);
        }
    }

    #[test]
    fn a_file_has_the_digest_of_its_bytes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "abc").unwrap();
        let digest = super::hex_digest_of_file(file.path()).unwrap();
        assert_eq!(digest, super::hex_digest(b"abc"));
    }
}
