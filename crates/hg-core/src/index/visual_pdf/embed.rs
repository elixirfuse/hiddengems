use super::{ChunkSpec, SpecKind};
use crate::contract::{
    Chunk, ChunkKind, EmbedInput, EmbeddingProvider, SourceRecord, TaskHint, UNASSIGNED_CHUNK_ID,
};
use crate::error::{Error, ProviderError, Result};
use crate::index::throttler::{ThrottlePolicy, pause};

pub(super) async fn rows(
    mut specs: Vec<ChunkSpec>,
    embedder: &dyn EmbeddingProvider,
    throttle: &dyn ThrottlePolicy,
    record: &SourceRecord,
    ordinal_base: u32,
    embed_calls: &mut usize,
) -> Result<Vec<Chunk>> {
    // Embed every spec (text rows and image rows together) in provider-sized batches.
    let model_id = embedder.id();
    let max_batch = embedder.max_batch().max(1);
    let mut embeddings: Vec<Vec<f32>> = Vec::with_capacity(specs.len());

    for batch in specs.chunks_mut(max_batch) {
        let batch_index = *embed_calls;
        let inputs: Vec<EmbedInput> = batch
            .iter_mut()
            .map(|spec| EmbedInput {
                text: Some(spec.text.clone()),
                image: spec.image.take(),
                audio: None,
                hint: TaskHint::Document,
                is_query: false,
            })
            .collect();
        let vectors = embedder.embed(&inputs).await.map_err(|error| {
            crate::index::report::wrap_embed_error(error, model_id.clone(), batch_index)
        })?;
        if vectors.len() != batch.len() {
            return Err(Error::Provider(ProviderError::new(
                model_id.clone(),
                format!(
                    "visual pdf batch {batch_index}: {} vectors for {} inputs",
                    vectors.len(),
                    batch.len()
                ),
            )));
        }
        embeddings.extend(vectors);
        *embed_calls += 1;
        pause(throttle.after_batch(batch_index, batch.len())).await;
    }

    specs
        .into_iter()
        .zip(embeddings)
        .enumerate()
        .map(|(index, (spec, embedding))| {
            let ordinal = ordinal_base
                .checked_add(u32::try_from(index).map_err(|_| {
                    Error::Store(crate::error::StoreError::InvalidWrite(
                        "visual pdf chunk ordinal exceeds u32::MAX".into(),
                    ))
                })?)
                .ok_or_else(|| {
                    Error::Store(crate::error::StoreError::InvalidWrite(
                        "visual pdf chunk ordinal overflows u32".into(),
                    ))
                })?;
            Ok(Chunk {
                chunk_id: UNASSIGNED_CHUNK_ID,
                document_id: record.document_id.clone(),
                ordinal,
                text: spec.text,
                embedding,
                kind: match spec.kind {
                    SpecKind::Text => ChunkKind::Text,
                    SpecKind::Image { vision_tokens } => ChunkKind::Image { vision_tokens },
                },
                metadata: spec.metadata,
                expires_at: None,
                embedding_model_id: model_id.clone(),
            })
        })
        .collect()
}
