//! IDX-16 acceptance, part 2: the persisted-table view — the store round-trip, the
//! mixed-model refusal (invariant 1), TTL visibility and the empty index.

use hiddengems_core::config::MapConfig;
use hiddengems_core::error::Error;
use hiddengems_core::map::{self};
use hiddengems_core::store::{KV_MAP_MODEL, Store};

use crate::{DIMS, DOCS_PER_GROUP, GROUPS, MODEL, chunk, default_options, seed};

#[test]
fn persisted_rows_round_trip_through_the_right_columns() {
    let store = Store::open_in_memory().unwrap();
    seed(&store);
    let map = map::build(&store, &default_options()).unwrap();
    map.persist(&store).unwrap();

    let points = store.map_points().unwrap();
    assert_eq!(points.len(), map.points.len());
    let topics = store.map_topics().unwrap();
    assert_eq!(topics.len(), map.clusters.len());
    for (row, point) in points.iter().zip(&map.points) {
        assert_eq!(row.document_id, point.document_id);
        assert_eq!(row.vector, point.embedding);
        assert_eq!(row.at, point.proj);
        let topic = topics.iter().find(|topic| topic.id == row.topic_id);
        let cluster = &map.clusters[point.cluster as usize];
        assert_eq!(topic.unwrap().name, cluster.label);
    }
    let norm: f32 = points[0].vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "{norm}");
    assert_eq!(points[0].vector.len(), DIMS);

    for (row, cluster) in topics.iter().zip(&map.clusters) {
        assert_eq!(row.at, cluster.center);
        assert_eq!(row.size as usize, cluster.members.len());
    }

    let links = store.map_links().unwrap();
    assert_eq!(links.len(), map.edges.len());
    for (row, edge) in links.iter().zip(&map.edges) {
        assert_eq!(row.a, edge.source_document_id);
        assert_eq!(row.b, edge.target_document_id);
        assert!(row.a < row.b);
        assert!(row.cosine >= f64::from(MapConfig::default().edge_min_similarity));
    }

    // A second map replaces the first.
    map.persist(&store).unwrap();
    assert_eq!(store.map_points().unwrap(), points);
    assert_eq!(store.map_topics().unwrap(), topics);
    assert_eq!(store.recorded_map_model().unwrap().as_deref(), Some(MODEL));
    assert_eq!(
        store
            .kv_get(KV_MAP_MODEL)
            .unwrap()
            .and_then(|v| v.as_str().map(String::from)),
        Some(MODEL.to_string())
    );
}

#[test]
fn a_mixed_model_chunk_set_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("index.db")).unwrap();
    seed(&store);
    // The write path refuses a foreign-space chunk outright (invariant 1 at insert).
    let mut stray = chunk("topic-g0-d00", 7, crate::group_vector(0, 0, 0), None);
    stray.embedding_model_id = "other/model@8".into();
    let refused = store.insert_chunks(&[stray]).unwrap_err();
    assert!(
        matches!(&refused, Error::DimMismatch { got_model, .. } if got_model == "other/model@8"),
        "{refused}"
    );

    // Behind the store's back (the same way a corrupt index could look), the map
    // builder still refuses to project the mixed set into one visualization.
    let raw = rusqlite::Connection::open(dir.path().join("index.db")).unwrap();
    raw.execute(
        "UPDATE chunks SET embedding_model_id = 'other/model@8'
         WHERE document_id = 'topic-g0-d00' AND ordinal = 1",
        [],
    )
    .unwrap();
    let error = map::build(&store, &default_options()).unwrap_err();
    assert!(
        matches!(&error, Error::DimMismatch { got_model, .. } if got_model == "other/model@8"),
        "{error}"
    );
}

#[test]
fn expired_chunks_are_invisible_to_the_map() {
    let store = Store::open_in_memory().unwrap();
    seed(&store);
    // Every chunk of one document expires: the document vanishes from the map.
    let doomed = "topic-g2-d07";
    store.delete_chunks(doomed).unwrap();
    let past = 1_000i64;
    store
        .insert_chunks(&[
            chunk(doomed, 0, crate::group_vector(2, 7, 0), Some(past)),
            chunk(doomed, 1, crate::group_vector(2, 7, 1), Some(past)),
        ])
        .unwrap();
    // A mixed document keeps only its live chunks in the mean.
    let mixed = "topic-g1-d03";
    store
        .insert_chunks(&[chunk(mixed, 9, crate::group_vector(1, 3, 0), Some(past))])
        .unwrap();

    let map = map::build(&store, &default_options()).unwrap();
    assert_eq!(map.points.len(), GROUPS * DOCS_PER_GROUP - 1);
    assert!(map.points.iter().all(|p| p.document_id != doomed));
}

#[test]
fn an_empty_index_maps_to_nothing_and_persists_clean() {
    let store = Store::open_in_memory().unwrap();
    let map = map::build(&store, &default_options()).unwrap();
    assert!(map.points.is_empty() && map.clusters.is_empty() && map.edges.is_empty());
    map.persist(&store).unwrap();
    assert!(store.map_points().unwrap().is_empty());
    assert!(store.map_topics().unwrap().is_empty());
    assert!(store.map_links().unwrap().is_empty());
}
