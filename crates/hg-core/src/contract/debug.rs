//! Redacted `Debug` implementations for contract types holding full document text,
//! embeddings, or raw image/audio bytes, so `{:?}` logs never leak payloads or bloat.

use std::fmt;

use super::{Chunk, EmbedInput, ImageAsset, ParsedDocument, SearchQuery, SourceRecord};

fn opt_bytes_summary(opt: &Option<Vec<u8>>) -> String {
    match opt {
        Some(bytes) => format!("Some(<{} bytes>)", bytes.len()),
        None => "None".to_owned(),
    }
}

fn opt_text_summary(opt: &Option<String>) -> String {
    match opt {
        Some(text) => format!("Some(<{} bytes>)", text.len()),
        None => "None".to_owned(),
    }
}

impl fmt::Debug for SourceRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceRecord")
            .field("document_id", &self.document_id)
            .field("content", &format_args!("<{} bytes>", self.content.len()))
            .field("source_link", &self.source_link)
            .field("source_type", &self.source_type)
            .field("timestamp", &self.timestamp)
            .field("document_name", &self.document_name)
            .field("image", &format_args!("{}", opt_bytes_summary(&self.image)))
            .field("mime_type", &self.mime_type)
            .field("user_id", &self.user_id)
            .field("embedding_model_id", &self.embedding_model_id)
            .finish()
    }
}

impl fmt::Debug for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chunk")
            .field("chunk_id", &self.chunk_id)
            .field("document_id", &self.document_id)
            .field("ordinal", &self.ordinal)
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .field(
                "embedding",
                &format_args!("<{} dims>", self.embedding.len()),
            )
            .field("kind", &self.kind)
            .field("metadata", &self.metadata)
            .field("expires_at", &self.expires_at)
            .field("embedding_model_id", &self.embedding_model_id)
            .finish()
    }
}

impl fmt::Debug for EmbedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbedInput")
            .field("text", &format_args!("{}", opt_text_summary(&self.text)))
            .field("image", &format_args!("{}", opt_bytes_summary(&self.image)))
            .field("audio", &format_args!("{}", opt_bytes_summary(&self.audio)))
            .field("hint", &self.hint)
            .field("is_query", &self.is_query)
            .finish()
    }
}

impl fmt::Debug for SearchQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchQuery")
            .field(
                "embedding",
                &format_args!("<{} dims>", self.embedding.len()),
            )
            .field("top_k", &self.top_k)
            .field("min_similarity", &self.min_similarity)
            .field("allowed_document_ids", &self.allowed_document_ids)
            .field("metadata_filter", &self.metadata_filter)
            .field("as_of", &self.as_of)
            .field("embedding_model_id", &self.embedding_model_id)
            .finish()
    }
}

impl fmt::Debug for ImageAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageAsset")
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .field("mime", &self.mime)
            .finish()
    }
}

impl fmt::Debug for ParsedDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedDocument")
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .field("images", &self.images)
            .field("title", &self.title)
            .field("meta", &self.meta)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{ChunkKind, DEFAULT_USER_ID, SourceType, TaskHint, UNASSIGNED_CHUNK_ID};

    #[test]
    fn debug_redacts_text_embeddings_and_raw_media_bytes() {
        let secret = "super-secret-document-body";
        let record = SourceRecord {
            document_id: "doc-1".into(),
            content: secret.into(),
            source_link: "/doc.txt".into(),
            source_type: SourceType::Text,
            timestamp: 1,
            document_name: Some("doc.txt".into()),
            image: Some(vec![0xDE, 0xAD, 0xBE, 0xEF]),
            mime_type: Some("text/plain".into()),
            user_id: DEFAULT_USER_ID.into(),
            embedding_model_id: "mock/m@2".into(),
        };
        let rendered = format!("{record:?}");
        assert!(!rendered.contains(secret), "{rendered}");
        assert!(!rendered.contains("222"), "{rendered}");
        assert!(
            rendered.contains(&format!("<{} bytes>", secret.len())),
            "{rendered}"
        );
        assert!(rendered.contains("Some(<4 bytes>)"), "{rendered}");

        let chunk = Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: "doc-1".into(),
            ordinal: 0,
            text: secret.into(),
            embedding: vec![0.123456, -0.654321],
            kind: ChunkKind::Text,
            metadata: serde_json::json!({}),
            expires_at: None,
            embedding_model_id: "mock/m@2".into(),
        };
        let rendered = format!("{chunk:?}");
        assert!(!rendered.contains(secret), "{rendered}");
        assert!(!rendered.contains("0.123456"), "{rendered}");
        assert!(rendered.contains("<2 dims>"), "{rendered}");

        let input = EmbedInput {
            text: Some(secret.into()),
            image: Some(vec![1, 2, 3]),
            audio: Some(vec![4, 5]),
            hint: TaskHint::Query,
            is_query: true,
        };
        let rendered = format!("{input:?}");
        assert!(!rendered.contains(secret), "{rendered}");
        assert!(rendered.contains("Some(<3 bytes>)"), "{rendered}");
        assert!(rendered.contains("Some(<2 bytes>)"), "{rendered}");

        let query = SearchQuery::new(vec![0.123456, 0.789]);
        let rendered = format!("{query:?}");
        assert!(!rendered.contains("0.123456"), "{rendered}");
        assert!(rendered.contains("<2 dims>"), "{rendered}");

        let parsed = ParsedDocument {
            text: secret.into(),
            images: vec![ImageAsset {
                bytes: vec![9, 8, 7, 6],
                mime: Some("image/png".into()),
            }],
            title: Some("Title".into()),
            meta: serde_json::json!({}),
        };
        let rendered = format!("{parsed:?}");
        assert!(!rendered.contains(secret), "{rendered}");
        assert!(rendered.contains("<4 bytes>"), "{rendered}");
    }
}
