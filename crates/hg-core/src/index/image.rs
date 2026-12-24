//! Image-document indexing (IDX-9): one image file = one chunk.
//!
//! Without the optional vision encoder, the path embeds the cleaned filename as a text
//! chunk (`Picture: <name>`) in the shared 768-d space (invariant 1). The original bytes only
//! count for the content hash and are not stored. When the configured provider reports a
//! vision capacity ([`EmbeddingProvider::vision_capacity`]), the bytes are embedded whole
//! instead, with the filename text riding along as context, and the configured budget is
//! clamped to that capacity with a warning.
//!
//! Either way the document has exactly one chunk — the filename text is never
//! duplicated (the IDX-9 acceptance criterion).

use crate::contract::{
    Chunk, ChunkKind, EmbedInput, EmbeddingProvider, ImageAsset, SourceRecord, TaskHint,
    UNASSIGNED_CHUNK_ID,
};
use crate::error::{Error, ProviderError, Result};
use crate::index::throttler::{self, ThrottlePolicy};
use crate::parse::MAX_EMBEDDED_IMAGES;

/// The chunk text for an image document. It says that this is a picture, because the text is
/// all that a person or a language model gets to see of the hit.
pub fn picture_text(cleaned_name: &str) -> String {
    format!("Picture: {cleaned_name}")
}

/// The image document's display name: the cleaned filename from the parse, else the
/// document name, else a bare "image".
fn image_name(record: &SourceRecord) -> &str {
    let name = record.content.trim();
    if !name.is_empty() {
        return name;
    }
    if let Some(name) = record
        .document_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        return name;
    }
    "image"
}

/// What is hashed for a document with original bytes (invariant 7): the extracted text
/// followed by those bytes, so two photos sharing a cleaned filename never hash-skip each
/// other.
pub(super) fn payload(record: &SourceRecord) -> [&[u8]; 2] {
    [
        record.content.as_bytes(),
        record.image.as_deref().unwrap_or_default(),
    ]
}

/// Chunks + embeds one image document into exactly one chunk row.
///
/// * text-only provider (`vision_capacity() == None`): the chunk is [`ChunkKind::Text`]
///   over the wrapped filename; the bytes are not vector-embedded, recorded
///   in the chunk metadata.
/// * vision-capable provider: the chunk is [`ChunkKind::Image`] embedding the bytes
///   (filename text as `EmbedInput.text` context), budget clamped to capacity.
pub(super) async fn index_image_document(
    embedder: &dyn EmbeddingProvider,
    record: &SourceRecord,
    vision_tokens_requested: u32,
) -> Result<Vec<Chunk>> {
    let name = image_name(record);
    let text = picture_text(name);
    let image = record.image.clone().ok_or_else(|| {
        crate::error::Error::Store(crate::error::StoreError::InvalidWrite(format!(
            "document `{}` is not an image document",
            record.document_id
        )))
    })?;
    let model_id = embedder.id();

    let (kind, mut input, metadata) = match embedder.vision_capacity() {
        Some(capacity) => {
            let vision_tokens = vision_tokens_requested.min(capacity);
            if vision_tokens_requested > capacity {
                // The default asks for more than the encoder gives, so this is no warning.
                tracing::debug!(
                    target: "index",
                    "vision_tokens_per_image is {vision_tokens_requested}, but the model takes \
                     at most {capacity}; using that"
                );
            }
            (
                ChunkKind::Image { vision_tokens },
                EmbedInput {
                    text: Some(text.clone()),
                    image: Some(image),
                    audio: None,
                    hint: TaskHint::Document,
                    is_query: false,
                },
                serde_json::json!({
                    "image": true,
                    "vision_embedded": true,
                    "vision_tokens": vision_tokens,
                    "filename": name,
                }),
            )
        }
        None => (
            ChunkKind::Text,
            EmbedInput {
                text: Some(text.clone()),
                image: None,
                audio: None,
                hint: TaskHint::Document,
                is_query: false,
            },
            serde_json::json!({
                "image": true,
                "vision_embedded": false,
                "filename": name,
            }),
        ),
    };

    let mut kind = kind;
    let mut metadata = metadata;
    let mut embedded = embedder.embed(std::slice::from_ref(&input)).await;
    if let (Some(_), Err(Error::Parse(error))) = (&input.image, &embedded) {
        // The file has a valid header, so it was taken. It stays findable by its name.
        tracing::warn!(target: "index", "`{name}` is only searchable by its name: {error}");
        input.image = None;
        kind = ChunkKind::Text;
        metadata = serde_json::json!({
            "image": true,
            "vision_embedded": false,
            "filename": name,
        });
        embedded = embedder.embed(std::slice::from_ref(&input)).await;
    }
    let vectors =
        embedded.map_err(|error| super::report::wrap_embed_error(error, model_id.clone(), 0))?;
    let [embedding] = vectors.as_slice() else {
        return Err(Error::Provider(ProviderError::new(
            &model_id,
            format!("image chunk: {} vectors for 1 input", vectors.len()),
        )));
    };

    Ok(vec![Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: record.document_id.clone(),
        ordinal: 0,
        text,
        embedding: embedding.clone(),
        kind,
        metadata,
        expires_at: None,
        embedding_model_id: model_id,
    }])
}

/// Embeds raster images extracted from a container document (DOCX/PPTX/XLSX/ODF/EPUB/EML/ZIP)
/// when the provider reports a vision encoder. Text-only providers skip silently (zero calls).
pub(super) async fn index_embedded_images(
    embedder: &dyn EmbeddingProvider,
    throttle: &dyn ThrottlePolicy,
    record: &SourceRecord,
    images: &[ImageAsset],
    vision_tokens_requested: u32,
    ordinal_base: u32,
) -> Result<(Vec<Chunk>, usize)> {
    let Some(capacity) = embedder.vision_capacity() else {
        return Ok((Vec::new(), 0));
    };
    if images.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let vision_tokens = vision_tokens_requested.min(capacity);
    let doc_name = record
        .document_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&record.document_id);
    let model_id = embedder.id();
    let mut rows = Vec::new();
    let mut calls = 0usize;
    for (idx, asset) in images.iter().take(MAX_EMBEDDED_IMAGES).enumerate() {
        let ordinal = ordinal_base.checked_add(rows.len() as u32).ok_or_else(|| {
            crate::error::StoreError::InvalidWrite("embedded image ordinal overflow".into())
        })?;
        let text = format!("[Embedded image {} in {doc_name}]", idx + 1);
        let input = EmbedInput {
            text: Some(text.clone()),
            image: Some(asset.bytes.clone()),
            audio: None,
            hint: TaskHint::Document,
            is_query: false,
        };
        let vectors = match embedder.embed(std::slice::from_ref(&input)).await {
            Ok(vectors) => vectors,
            Err(Error::Parse(error)) => {
                tracing::warn!(
                    target: "index",
                    "`{doc_name}` embedded image {} skipped: {error}",
                    idx + 1
                );
                continue;
            }
            Err(error) => {
                return Err(super::report::wrap_embed_error(error, model_id, idx));
            }
        };
        calls += 1;
        let [embedding] = vectors.as_slice() else {
            return Err(Error::Provider(ProviderError::new(
                &model_id,
                format!(
                    "embedded image {}: {} vectors for 1 input",
                    idx + 1,
                    vectors.len()
                ),
            )));
        };
        rows.push(Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: record.document_id.clone(),
            ordinal,
            text,
            embedding: embedding.clone(),
            kind: ChunkKind::Image { vision_tokens },
            metadata: serde_json::json!({
                "embedded_image": true,
                "image": true,
                "vision_embedded": true,
                "vision_tokens": vision_tokens,
                "image_index": idx + 1,
                "mime": asset.mime,
            }),
            expires_at: None,
            embedding_model_id: model_id.clone(),
        });
        throttler::pause(throttle.after_batch(idx, 1)).await;
    }
    Ok((rows, calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(content: &str, image: Option<Vec<u8>>) -> SourceRecord {
        SourceRecord {
            document_id: "img-1".into(),
            content: content.into(),
            source_link: "/photos/beach.png".into(),
            source_type: crate::contract::SourceType::Image,
            timestamp: 1_797_773_774_000,
            document_name: Some("beach.png".into()),
            image,
            mime_type: Some("image/png".into()),
            user_id: String::new(),
            embedding_model_id: String::new(),
        }
    }

    #[test]
    fn the_text_says_that_it_is_a_picture() {
        assert_eq!(picture_text("beach sunset"), "Picture: beach sunset");
    }

    #[test]
    fn the_name_prefers_cleaned_content_then_document_name() {
        let with_content = record("beach sunset", None);
        assert_eq!(image_name(&with_content), "beach sunset");
        let unnamed = SourceRecord {
            content: "  ".into(),
            document_name: Some(" shore.png ".into()),
            ..record("", None)
        };
        assert_eq!(image_name(&unnamed), "shore.png");
        let bare = SourceRecord {
            content: String::new(),
            document_name: None,
            ..record("", None)
        };
        assert_eq!(image_name(&bare), "image");
    }

    #[test]
    fn the_payload_hash_covers_the_image_bytes() {
        let with_a = record("same name", Some(vec![1, 2, 3]));
        let with_b = record("same name", Some(vec![9, 9]));
        let text_only = record("same name", None);
        assert_ne!(
            crate::index::hex_digest_of(&payload(&with_a)),
            crate::index::hex_digest_of(&payload(&with_b)),
            "different pixels must not share a hash"
        );
        assert_ne!(
            crate::index::hex_digest_of(&payload(&with_a)),
            crate::index::hex_digest_of(&payload(&text_only)),
            "the bytes must separate image docs from text-only content"
        );
    }

    #[tokio::test]
    async fn a_non_image_record_is_refused_loudly() {
        struct TextOnly;
        #[async_trait::async_trait]
        impl EmbeddingProvider for TextOnly {
            fn id(&self) -> String {
                "mock/text@4".into()
            }
            fn dimensions(&self) -> u32 {
                4
            }
            fn max_batch(&self) -> usize {
                8
            }
            async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
                Ok(inputs.iter().map(|_| vec![1.0, 0.0, 0.0, 0.0]).collect())
            }
        }
        let error = index_image_document(&TextOnly, &record("x", None), 768)
            .await
            .unwrap_err();
        assert!(
            matches!(error, crate::error::Error::Store(_)),
            "non-image records never reach the image path: {error:?}"
        );
    }
}
