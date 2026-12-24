//! The cluster-count selection metric (IDX-16, feature `docmap`): the mean
//! silhouette score over a k-means assignment.
//!
//! Clustering quality is measured on Euclidean distances over the (unit) doc
//! embeddings, accumulated in `f64` in one fixed order — the same determinism
//! contract as the projection. A singleton cluster contributes `s = 0` by
//! convention, and a point with no other cluster to compare against contributes
//! nothing.

use std::collections::BTreeMap;

/// Documents compared with each other. The table grows with the square of this: 8 MB.
const MAX_SAMPLE: usize = 1000;

/// The distances between the documents, or between an even sample of a large library.
/// They are the same for every candidate k.
pub(super) struct Distances {
    /// The input row of each table row.
    sample: Vec<usize>,
    table: Vec<Vec<f64>>,
}

impl Distances {
    pub(super) fn new(embeddings: &[Vec<f32>]) -> Self {
        let n = embeddings.len();
        let size = n.min(MAX_SAMPLE);
        let sample: Vec<usize> = (0..size).map(|index| index * n / size).collect();
        let mut table = vec![vec![0.0f64; size]; size];
        for i in 0..size {
            for j in (i + 1)..size {
                let distance = distance(&embeddings[sample[i]], &embeddings[sample[j]]);
                table[i][j] = distance;
                table[j][i] = distance;
            }
        }
        Self { sample, table }
    }

    /// Mean silhouette over the assignment, given for all input rows.
    pub(super) fn mean_silhouette(&self, labels: &[u32]) -> f64 {
        let n = self.sample.len();
        if n < 2 {
            return 0.0;
        }
        let label = |i: usize| labels[self.sample[i]];
        let mut total = 0.0f64;
        for (i, distances) in self.table.iter().enumerate() {
            let mut own_sum = 0.0f64;
            let mut own_count = 0u64;
            let mut others: BTreeMap<u32, (f64, u64)> = BTreeMap::new();
            for (j, distance) in distances.iter().enumerate().filter(|(j, _)| *j != i) {
                if label(j) == label(i) {
                    own_sum += distance;
                    own_count += 1;
                } else {
                    let entry = others.entry(label(j)).or_insert((0.0, 0));
                    entry.0 += distance;
                    entry.1 += 1;
                }
            }
            if own_count == 0 {
                // Scoring it 1, as the formula would, makes a cluster for each document
                // the best grouping of any small library.
                continue;
            }
            let a = own_sum / own_count as f64;
            let Some(b) = others
                .values()
                .map(|(sum, count)| sum / *count as f64)
                .min_by(|x, y| x.total_cmp(y))
            else {
                // No other cluster exists for this point; the silhouette term is 0.
                continue;
            };
            let denominator = a.max(b);
            if denominator > 0.0 {
                total += (b - a) / denominator;
            }
        }
        total / n as f64
    }
}

/// The Euclidean distance. Not its square, which would exaggerate the gap between near
/// and far documents and so favor small clusters.
fn distance(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let difference = *x as f64 - *y as f64;
            difference * difference
        })
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean_silhouette(embeddings: &[Vec<f32>], labels: &[u32]) -> f64 {
        Distances::new(embeddings).mean_silhouette(labels)
    }

    #[test]
    fn a_singleton_scores_zero_and_distances_are_not_squared() {
        let embeddings = vec![vec![0.0f32], vec![1.0], vec![4.0]];
        // (4 - 1) / 4 for the first point, (3 - 1) / 3 for the second, 0 for the third.
        let expected = (0.75 + 2.0 / 3.0) / 3.0;
        let score = mean_silhouette(&embeddings, &[0, 0, 1]);
        assert!((score - expected).abs() < 1e-12, "{score}");
    }

    #[test]
    fn a_large_library_is_sampled_evenly() {
        let rows: Vec<Vec<f32>> = (0..2500).map(|index| vec![index as f32]).collect();
        let distances = Distances::new(&rows);
        assert_eq!(distances.table.len(), MAX_SAMPLE);
        assert_eq!((distances.sample[0], distances.sample[999]), (0, 2497));
        let halves: Vec<u32> = (0..2500).map(|index| index / 1250).collect();
        assert!(distances.mean_silhouette(&halves) > 0.5);
    }

    #[test]
    fn well_separated_blobs_score_higher_than_mixed_assignments() {
        let embeddings = vec![
            vec![0.0f32, 0.0],
            vec![0.1, 0.0],
            vec![10.0, 0.0],
            vec![10.1, 0.0],
        ];
        let separated = [0u32, 0, 1, 1];
        let mixed = [0u32, 1, 0, 1];
        assert!(
            mean_silhouette(&embeddings, &separated) > mean_silhouette(&embeddings, &mixed),
            "separated {:?} vs mixed {:?}",
            mean_silhouette(&embeddings, &separated),
            mean_silhouette(&embeddings, &mixed)
        );
    }

    #[test]
    fn degenerate_assignments_score_zero() {
        let single = vec![vec![1.0f32, 2.0]];
        assert_eq!(mean_silhouette(&single, &[0]), 0.0);
        // Identical points in two clusters: every term collapses to 0.
        let same = vec![vec![1.0f32], vec![1.0], vec![1.0]];
        assert_eq!(mean_silhouette(&same, &[0, 1, 1]), 0.0);
        assert_eq!(mean_silhouette(&[], &[]), 0.0);
    }
}
