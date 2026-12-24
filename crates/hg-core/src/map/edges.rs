//! Similarity edges (IDX-16, feature `docmap`): each document links to its
//! [`MAX_NEIGHBORS`] most similar ones whose cosine similarity reaches the configured
//! `[map] edge_min_similarity`, as `map_links` rows. The floor alone kept all 2,145 of
//! 2,145 pairs of a real library, because the
//! texts of one embedding model are all somewhat alike, and pairs grow with the square of
//! the number of documents.
//!
//! Stored doc embeddings are L2-normalized by the builder, so the dot product IS the
//! cosine and comparisons run on `f64` accumulations of the `f32` components, in one
//! fixed order — the same determinism contract as the projection. Pairs are emitted
//! with the lexicographically smaller document id first, so the persist path's
//! `PRIMARY KEY (source, target, edge_type)` never depends on input order.

use std::cmp::Ordering;
use std::collections::BTreeSet;

/// The links a document may start. It can have more, from documents it is nearest to.
const MAX_NEIGHBORS: usize = 10;

/// One similarity edge between two documents; `source` < `target` lexicographically.
#[derive(Clone, Debug, PartialEq)]
pub struct SimilarityEdge {
    pub source_document_id: String,
    pub target_document_id: String,
    pub similarity: f32,
}

/// The nearest neighbors at or above `min_similarity` (the floor is inclusive: a pair
/// sitting exactly on the threshold is connected), in `(source, target)` order.
pub fn similar_edges(
    document_ids: &[String],
    embeddings: &[Vec<f32>],
    min_similarity: f32,
) -> Vec<SimilarityEdge> {
    debug_assert_eq!(document_ids.len(), embeddings.len());
    // Per document: (similarity, other document), most similar first, ties by id so the
    // input order does not matter.
    let mut nearest: Vec<Vec<(f32, usize)>> = vec![Vec::new(); embeddings.len()];
    let mut offer = |document: usize, similarity: f32, other: usize| {
        let list = &mut nearest[document];
        let position = list.partition_point(|(kept, id)| {
            let order = similarity.total_cmp(kept);
            order.then_with(|| document_ids[*id].cmp(&document_ids[other])) == Ordering::Less
        });
        if position < MAX_NEIGHBORS {
            list.insert(position, (similarity, other));
            list.truncate(MAX_NEIGHBORS);
        }
    };
    for i in 0..embeddings.len() {
        for j in (i + 1)..embeddings.len() {
            let similarity = cosine(document_ids, embeddings, i, j);
            if similarity >= min_similarity {
                offer(i, similarity, j);
                offer(j, similarity, i);
            }
        }
    }
    let mut linked = BTreeSet::new(); // two documents may name each other
    let mut edges = Vec::new();
    for (i, list) in nearest.iter().enumerate() {
        for &(similarity, j) in list {
            if !linked.insert((i.min(j), i.max(j))) {
                continue;
            }
            let (source, target) = if document_ids[i] <= document_ids[j] {
                (&document_ids[i], &document_ids[j])
            } else {
                (&document_ids[j], &document_ids[i])
            };
            edges.push(SimilarityEdge {
                source_document_id: source.clone(),
                target_document_id: target.clone(),
                similarity,
            });
        }
    }
    // Pair iteration is index-ordered; re-sorting on the emitted keys keeps the output
    // canonical even if the caller handed over unsorted ids.
    edges.sort_by(|a, b| {
        a.source_document_id
            .cmp(&b.source_document_id)
            .then_with(|| a.target_document_id.cmp(&b.target_document_id))
    });
    edges
}

/// Cosine similarity between rows `i` and `j`, accumulated in `f64`. Non-finite
/// component values would poison the comparison (`NaN >= t` is false), so a corrupt
/// pair simply produces no edge — the store's write-time validation already refuses
/// to persist such vectors in the first place.
fn cosine(document_ids: &[String], embeddings: &[Vec<f32>], i: usize, j: usize) -> f32 {
    let (a, b) = (&embeddings[i], &embeddings[j]);
    debug_assert_eq!(
        a.len(),
        b.len(),
        "dimension mismatch between {document_ids:?}"
    );
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm_a: f64 = a
        .iter()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        .sqrt();
    let norm_b: f64 = b
        .iter()
        .map(|y| f64::from(*y) * f64::from(*y))
        .sum::<f64>()
        .sqrt();
    if norm_a <= f64::EPSILON || norm_b <= f64::EPSILON {
        return 0.0;
    }
    (dot / (norm_a * norm_b)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn only_pairs_at_or_above_the_threshold_connect() {
        let document_ids = ids(&["a", "b", "c", "d"]);
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        let embeddings = vec![
            vec![1.0, 0.0],
            vec![1.0, 0.0],    // identical to a: cosine 1.0
            vec![diagonal; 2], // cosine FRAC_1_SQRT_2 (~0.707) vs a
            vec![-1.0, 0.0],   // cosine -1.0 vs a
        ];
        let edges = similar_edges(&document_ids, &embeddings, 0.5);
        // (a,b) at 1.0 and (a,c)/(b,c) at ~0.707 connect; d connects to nothing.
        assert_eq!(edges.len(), 3, "{edges:?}");
        assert!(edges.iter().all(|edge| edge.similarity >= 0.5));
        // Every edge names the lexicographically smaller id as source.
        for edge in &edges {
            assert!(edge.source_document_id < edge.target_document_id);
        }
        // Exact-threshold pairs are inclusive.
        let boundary = similar_edges(&document_ids, &embeddings, diagonal);
        assert_eq!(boundary.len(), 3);
        // At 0.8 only the identical pair (a,b) still connects.
        let strict = similar_edges(&document_ids, &embeddings, 0.8);
        assert_eq!(strict.len(), 1);
        assert_eq!(strict[0].source_document_id, "a");
        assert_eq!(strict[0].target_document_id, "b");
    }

    #[test]
    fn each_document_links_to_its_nearest_ones_only() {
        // Real embeddings of one library are all alike, so the floor alone keeps every
        // pair. Here every cosine is over 0.9 and neighbors in the list are the closest.
        let names: Vec<String> = (0..60).map(|index| format!("{index:02}")).collect();
        let embeddings: Vec<Vec<f32>> = (0..60)
            .map(|index| (index as f32 * 0.005).sin_cos())
            .map(|(sin, cos)| vec![cos, sin])
            .collect();
        let edges = similar_edges(&names, &embeddings, 0.5);
        assert!(edges.len() <= 60 * MAX_NEIGHBORS, "{}", edges.len());
        for pair in names.windows(2) {
            let linked = edges.iter().any(|edge| {
                edge.source_document_id == pair[0] && edge.target_document_id == pair[1]
            });
            assert!(linked, "{pair:?}");
        }
    }

    #[test]
    fn output_is_canonical_regardless_of_input_order() {
        let forward = ids(&["a", "b"]);
        let backward = ids(&["b", "a"]);
        let embeddings = vec![vec![1.0, 0.0], vec![0.5, 0.5]];
        let one = similar_edges(&forward, &embeddings, 0.5);
        let two = similar_edges(&backward, &embeddings, 0.5);
        assert_eq!(one, two);
        assert_eq!(one[0].source_document_id, "a");
        assert_eq!(one[0].target_document_id, "b");
    }

    #[test]
    fn empty_and_single_document_inputs_have_no_edges() {
        let one = ids(&["solo"]);
        assert!(similar_edges(&one, &[vec![1.0]], 0.0).is_empty());
        assert!(similar_edges(&[], &[], 0.0).is_empty());
    }
}
