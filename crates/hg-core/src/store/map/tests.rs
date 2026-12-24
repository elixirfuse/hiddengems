use super::*;
use crate::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};

/// Documents `a`, `b` and `c` with two passages each.
fn store() -> Store {
    let store = Store::open_in_memory().unwrap();
    for id in ["b", "a", "c"] {
        let record = SourceRecord {
            document_id: id.into(),
            content: id.into(),
            source_link: format!("/{id}.txt"),
            source_type: SourceType::Text,
            timestamp: 1,
            document_name: Some(format!("{id}.txt")),
            image: None,
            mime_type: None,
            user_id: String::new(),
            embedding_model_id: "m@2".into(),
        };
        store.insert_source(&record, "h").unwrap();
        let chunk = |ordinal: u32, embedding| Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: id.into(),
            ordinal,
            text: format!("{id}{ordinal}"),
            embedding,
            kind: ChunkKind::Text,
            metadata: serde_json::json!({}),
            expires_at: None,
            embedding_model_id: "m@2".into(),
        };
        store
            .insert_chunks(&[chunk(1, vec![0.0, 1.0]), chunk(0, vec![1.0, 0.0])])
            .unwrap();
    }
    store
}

#[test]
fn visiting_gives_what_the_list_gives() {
    let store = store();
    let mut visited = Vec::new();
    store
        .for_each_map_document(0, |document| visited.push(document))
        .unwrap();
    assert_eq!(visited, store.map_documents(0).unwrap());
    let ids: Vec<&str> = visited.iter().map(|d| d.document_id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
    assert_eq!(visited[2].chunk_texts, ["c0", "c1"]);
    assert_eq!(visited[2].chunk_embeddings, [[1.0, 0.0], [0.0, 1.0]]);
}

#[test]
fn documents_are_handed_over_while_later_ones_are_still_unread() {
    let store = store();
    store
        .conn()
        .execute(
            "UPDATE chunks SET embedding_model_id = 'other@2'
             WHERE document_id = 'c' AND ordinal = 1",
            [],
        )
        .unwrap();
    let mut visited = Vec::new();
    let error = store
        .for_each_map_document(0, |document| visited.push(document.document_id))
        .unwrap_err();
    assert!(
        matches!(&error, Error::DimMismatch { got_model, .. } if got_model == "other@2"),
        "{error}"
    );
    assert_eq!(visited, ["a", "b"], "read one by one, not all at once");
    assert!(store.map_documents(0).is_err());
}
