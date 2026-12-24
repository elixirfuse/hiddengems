//! IDX-16 acceptance, part 1: the map-building outcomes — cluster coverage within
//! the k bounds, bitwise determinism, the normalized chunk mean, links
//! above the threshold.

use hiddengems_core::config::MapConfig;
use hiddengems_core::map::{self, MapOptions};
use hiddengems_core::store::Store;

use crate::{DIMS, DOCS_PER_GROUP, GROUPS, MODEL, default_options, seed};

#[test]
fn clusters_cover_every_document_within_the_k_bounds() {
    let store = Store::open_in_memory().unwrap();
    seed(&store);
    let config = MapConfig::default();
    let map = map::build(&store, &MapOptions::from(&config)).unwrap();

    assert_eq!(map.embedding_model_id, MODEL);
    assert_eq!(map.points.len(), GROUPS * DOCS_PER_GROUP);
    // k within the configured bounds.
    assert!(
        (config.k_min as usize..=config.k_max as usize).contains(&map.clusters.len()),
        "k = {} outside [{}, {}]",
        map.clusters.len(),
        config.k_min,
        config.k_max
    );
    // Every document in exactly one cluster; members match the points.
    let mut assigned: Vec<&str> = Vec::new();
    for cluster in &map.clusters {
        assert!(!cluster.members.is_empty());
        assigned.extend(cluster.members.iter().map(String::as_str));
    }
    assigned.sort();
    assigned.dedup();
    assert_eq!(
        assigned.len(),
        map.points.len(),
        "no document in two clusters"
    );
    for point in &map.points {
        let cluster = &map.clusters[point.cluster as usize];
        assert!(cluster.members.contains(&point.document_id));
    }
    // Cluster labels are unique and deterministic-shaped.
    let mut labels: Vec<&str> = map.clusters.iter().map(|c| c.label.as_str()).collect();
    labels.sort();
    labels.dedup();
    assert_eq!(labels.len(), map.clusters.len(), "labels are UNIQUE");
    assert!(
        map.clusters
            .iter()
            .all(|c| c.label.starts_with("cluster-") && c.label.contains(" docs"))
    );
    // Clusters separate the synthetic topics: no cluster mixes groups (the topic
    // bases are far apart, and silhouette/k-means keep them whole at these bounds).
    for cluster in &map.clusters {
        let groups: std::collections::BTreeSet<usize> = cluster
            .members
            .iter()
            .map(|id| crate::document_index(id).unwrap() / DOCS_PER_GROUP)
            .collect();
        assert_eq!(
            groups.len(),
            1,
            "cluster {} mixes topics: {groups:?}",
            cluster.label
        );
    }
}

#[test]
fn the_projection_is_bitwise_deterministic_across_runs() {
    let store = Store::open_in_memory().unwrap();
    seed(&store);
    let options = default_options();
    let first = map::build(&store, &options).unwrap();
    let second = map::build(&store, &options).unwrap();
    assert_eq!(first, second, "same seed and index -> identical map");
    // A different seed may re-partition borderline documents but the projection
    // itself never moves (it is seed-free PCA).
    let other_seed = MapOptions {
        seed: 0xDEAD_BEEF,
        ..options.clone()
    };
    let third = map::build(&store, &other_seed).unwrap();
    for (a, b) in first.points.iter().zip(&third.points) {
        assert_eq!(a.proj, b.proj, "projection must not depend on the seed");
    }
    // So are the stored rows.
    first.persist(&store).unwrap();
    let stored = store.map_points().unwrap();
    second.persist(&store).unwrap();
    let re_stored = store.map_points().unwrap();
    assert_eq!(stored, re_stored);
}

#[test]
fn the_doc_embedding_is_the_normalized_chunk_mean() {
    let store = Store::open_in_memory().unwrap();
    let a = vec![1.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let b = vec![0.0f32, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    store
        .insert_source(&crate::source("mean-doc"), "h")
        .unwrap();
    store
        .insert_chunks(&[
            crate::chunk("mean-doc", 0, a.clone(), None),
            crate::chunk("mean-doc", 1, b.clone(), None),
        ])
        .unwrap();
    let map = map::build(&store, &default_options()).unwrap();
    let point = map
        .points
        .iter()
        .find(|p| p.document_id == "mean-doc")
        .unwrap();
    // Mean of the two unit vectors is (0.5, 0.5, ...) -> normalized 45 degrees.
    let diagonal = 1.0f32 / (2.0f32).sqrt();
    let mut expected = vec![0.0f32; DIMS];
    expected[0] = diagonal;
    expected[1] = diagonal;
    assert_eq!(point.embedding.len(), DIMS);
    for (got, want) in point.embedding.iter().zip(&expected) {
        assert!((got - want).abs() < 1e-6, "{got} vs {want}");
    }
}

#[test]
fn edges_follow_the_configured_threshold() {
    let store = Store::open_in_memory().unwrap();
    seed(&store);
    // At -1 every document links to its ten nearest; near 1 only near-identical ones link.
    let all = MapOptions {
        edge_min_similarity: -1.0,
        ..default_options()
    };
    let map = map::build(&store, &all).unwrap();
    let n = map.points.len();
    assert!(n > 11 && map.edges.len() <= n * 10, "{}", map.edges.len());
    for point in &map.points {
        let linked = |edge: &&hiddengems_core::map::SimilarityEdge| {
            [&edge.source_document_id, &edge.target_document_id].contains(&&point.document_id)
        };
        assert!(map.edges.iter().filter(linked).count() >= 10);
    }

    let strict = MapOptions {
        edge_min_similarity: 0.999,
        ..default_options()
    };
    let map = map::build(&store, &strict).unwrap();
    assert!(
        map.edges.iter().all(|edge| edge.similarity >= 0.999),
        "no edge below the threshold"
    );
}
