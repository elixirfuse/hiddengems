//! The map of documents (feature `docmap`): which ones are about the same thing, and where
//! they stand to each other. [`build`] works it out from the stored passages, without a model:
//!
//! 1. A document's vector is the mean of its passages, back at length 1. Documents without
//!    passages are not on the map, just as a search does not find them.
//! 2. [`projection::project`] places the vectors in three dimensions by PCA. UMAP would keep
//!    neighbors closer together, but it gives another map each time and has no maintained
//!    Rust library.
//! 3. [`cluster::cluster`] groups them by k-means, with the number of groups that separates
//!    them best (mean silhouette).
//! 4. [`labels`] names each group after the words that are typical of it.
//! 5. [`edges::similar_edges`] links each document to the ones most like it.
//!
//! [`DocumentMap::persist`] stores the result. The same library and seed always give the same
//! map, bit for bit: documents are taken in the order of their ids, sums run in a fixed order
//! in `f64`, and the random numbers come from `map.seed`.

mod cluster;
mod edges;
mod labels;
mod projection;

pub use edges::SimilarityEdge;

use crate::config::MapConfig;
use crate::error::Result;
use crate::store::{MapLinkRow, MapPointRow, MapTopicRow, Store};

/// Options for one map build; the numbers come from the `[map]` config section.
#[derive(Clone, Debug)]
pub struct MapOptions {
    pub edge_min_similarity: f32,
    pub k_min: u32,
    pub k_max: u32,
    pub seed: u64,
}

impl Default for MapOptions {
    fn default() -> Self {
        Self {
            edge_min_similarity: crate::config::DEFAULT_EDGE_MIN_SIMILARITY,
            k_min: crate::config::DEFAULT_K_MIN,
            k_max: crate::config::DEFAULT_K_MAX,
            seed: crate::config::DEFAULT_SEED,
        }
    }
}

impl From<&MapConfig> for MapOptions {
    fn from(config: &MapConfig) -> Self {
        Self {
            edge_min_similarity: config.edge_min_similarity,
            k_min: config.k_min,
            k_max: config.k_max,
            seed: config.seed,
        }
    }
}

/// One mapped document.
#[derive(Clone, Debug, PartialEq)]
pub struct MapPoint {
    pub document_id: String,
    pub document_name: Option<String>,
    /// The normalized mean of the document's chunk embeddings.
    pub embedding: Vec<f32>,
    /// Its place on the map.
    pub proj: [f64; 3],
    /// The k-means cluster index (into [`DocumentMap::clusters`]).
    pub cluster: u32,
}

/// One labeled cluster.
#[derive(Clone, Debug, PartialEq)]
pub struct MapCluster {
    /// `cluster-1 (3 docs: budget, rent)`; the number makes it unique.
    pub label: String,
    /// Member document ids, sorted.
    pub members: Vec<String>,
    /// The middle of its documents on the map.
    pub center: [f64; 3],
    /// Distance from `center` to its farthest document.
    pub radius: f64,
}

/// The whole computed map.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DocumentMap {
    /// The embedding space the map was computed in (invariant 1).
    pub embedding_model_id: String,
    /// Documents in `document_id` order.
    pub points: Vec<MapPoint>,
    pub clusters: Vec<MapCluster>,
    pub edges: Vec<SimilarityEdge>,
}

/// Builds the document map over the store's live documents. An empty index yields an
/// empty map; persisting it clears the map tables.
pub fn build(store: &Store, options: &MapOptions) -> Result<DocumentMap> {
    let mut embedding_model_id = String::new();
    let mut document_ids: Vec<String> = Vec::new();
    let mut document_names: Vec<Option<String>> = Vec::new();
    let mut embeddings: Vec<Vec<f32>> = Vec::new();
    let mut terms = labels::TermCounts::default();
    // The passages of each document are dropped here: together they can take gigabytes.
    store.for_each_map_document(crate::store::now_unix_seconds(), |document| {
        // Mean of chunk embeddings, re-normalized (invariant 2 at the doc level).
        embeddings.push(normalize_mean(&document.chunk_embeddings));
        terms.add(&document.chunk_texts);
        embedding_model_id = document.embedding_model_id;
        document_ids.push(document.document_id);
        document_names.push(document.document_name);
    })?;
    if document_ids.is_empty() {
        return Ok(DocumentMap::default());
    }

    let projections = projection::project(&embeddings);
    let clustering = cluster::cluster(&embeddings, options.k_min, options.k_max, options.seed);

    // Cluster order canonicalized by smallest member (documents are id-sorted), and
    // labels carry the 1-based ordinal of that order, which makes them unique.
    let mut order: Vec<Vec<usize>> = vec![Vec::new(); clustering.k as usize];
    for (index, label) in clustering.labels.iter().enumerate() {
        order[*label as usize].push(index);
    }
    let mut clusters = Vec::with_capacity(order.len());
    let mut labels_of: Vec<u32> = vec![0; order.len()];
    for (cluster_index, mut members) in order.into_iter().enumerate() {
        debug_assert!(!members.is_empty(), "k-means clusters are never empty");
        members.sort_by_key(|index| document_ids[*index].clone());
        let ordinal = clusters.len() + 1;
        let label = terms.cluster_label(ordinal, &members);
        let mut center = [0.0f64; 3];
        for index in &members {
            for (sum, value) in center.iter_mut().zip(projections[*index]) {
                *sum += value;
            }
        }
        for sum in &mut center {
            *sum /= members.len() as f64;
        }
        let radius = members
            .iter()
            .map(|index| {
                let offsets = projections[*index].iter().zip(&center);
                offsets
                    .map(|(at, mid)| (at - mid).powi(2))
                    .sum::<f64>()
                    .sqrt()
            })
            .fold(0.0f64, f64::max);
        clusters.push(MapCluster {
            label,
            members: members
                .iter()
                .map(|index| document_ids[*index].clone())
                .collect(),
            center,
            radius,
        });
        labels_of[cluster_index] = ordinal as u32 - 1;
    }

    let points: Vec<MapPoint> = document_names
        .into_iter()
        .enumerate()
        .map(|(index, document_name)| MapPoint {
            document_id: document_ids[index].clone(),
            document_name,
            embedding: embeddings[index].clone(),
            proj: projections[index],
            cluster: labels_of[clustering.labels[index] as usize],
        })
        .collect();

    let similarity_edges =
        edges::similar_edges(&document_ids, &embeddings, options.edge_min_similarity);

    Ok(DocumentMap {
        embedding_model_id,
        points,
        clusters,
        edges: similarity_edges,
    })
}

impl DocumentMap {
    /// Stores the map in the place of the one before.
    pub fn persist(&self, store: &Store) -> Result<()> {
        // The numbers in the names count from 1 as well.
        let topics: Vec<MapTopicRow> = (1..)
            .zip(&self.clusters)
            .map(|(id, cluster)| MapTopicRow {
                id,
                name: cluster.label.clone(),
                at: cluster.center,
                size: cluster.members.len() as u32,
            })
            .collect();
        let points: Vec<MapPointRow> = self
            .points
            .iter()
            .map(|point| MapPointRow {
                document_id: point.document_id.clone(),
                vector: point.embedding.clone(),
                at: point.proj,
                topic_id: point.cluster + 1,
            })
            .collect();
        let links: Vec<MapLinkRow> = self
            .edges
            .iter()
            .map(|edge| MapLinkRow {
                a: edge.source_document_id.clone(),
                b: edge.target_document_id.clone(),
                cosine: f64::from(edge.similarity),
            })
            .collect();
        store.replace_map(&self.embedding_model_id, &topics, &points, &links)
    }
}

/// Mean of L2-normalized vectors, re-normalized to unit length: with unit chunk rows
/// (invariant 2) the mean keeps the direction of the document and the re-normalization
/// keeps dot == cosine for the edge pass.
fn normalize_mean(chunk_embeddings: &[Vec<f32>]) -> Vec<f32> {
    debug_assert!(
        !chunk_embeddings.is_empty(),
        "the store yields only live docs"
    );
    let dims = chunk_embeddings[0].len();
    let mut mean = vec![0.0f64; dims];
    for chunk in chunk_embeddings {
        debug_assert_eq!(chunk.len(), dims, "chunks of one doc share one space");
        for (column, value) in mean.iter_mut().zip(chunk) {
            *column += f64::from(*value);
        }
    }
    let count = chunk_embeddings.len() as f64;
    for value in &mut mean {
        *value /= count;
    }
    let norm = mean.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm <= f64::EPSILON {
        return vec![0.0; dims];
    }
    mean.into_iter()
        .map(|value| (value / norm) as f32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_of_unit_vectors_is_renormalized() {
        let x = [vec![1.0, 0.0], vec![0.0, 1.0]];
        let mean = normalize_mean(&x);
        // 45-degree direction, unit length again.
        let norm: f32 = mean.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "{mean:?}");
        assert!((mean[0] - mean[1]).abs() < 1e-6);
    }

    #[test]
    fn options_default_to_the_config_defaults() {
        let options = MapOptions::default();
        assert_eq!(options.edge_min_similarity, 0.5);
        assert_eq!(options.k_min, 2);
        assert_eq!(options.k_max, 8);
        assert_eq!(options.seed, 0);

        let config = MapConfig {
            seed: 42,
            k_min: 1,
            ..MapConfig::default()
        };
        let options = MapOptions::from(&config);
        assert_eq!(options.seed, 42);
        assert_eq!(options.k_min, 1);
    }
}
