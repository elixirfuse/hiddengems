//! Deterministic clustering (IDX-16, feature `docmap`): seeded k-means over the doc
//! embeddings, with the cluster count chosen inside the configured `[map.k_min,
//! map.k_max]` bounds by mean silhouette score ([`silhouette`], ties to the smaller k).
//!
//! Determinism contract: the PRNG is splitmix64 ([`prng`], a pure-integer recursion —
//! no platform randomness), seeded once from `map.seed` and mixed with the candidate
//! k, so a given (seed, k, input order) always produces the same centers, assignments
//! and inertia. Distance math is fixed-order `f64`. When the silhouette cannot
//! discriminate (fewer than three documents, or a k range outside `2..n`), the
//! deterministic fallback is the smallest legal k — every document still lands in
//! exactly one cluster.
//!
//! The cluster label itself is built by the caller (`mod.rs`) from the members' chunk
//! terms. No language model takes part, so a rebuild gives the same map.

mod prng;
mod silhouette;

pub(super) use prng::SplitMix64;
use silhouette::Distances;

/// Lloyd iterations cap per candidate k; assignments converge long before this on
/// real data, and the cap only bounds degenerate oscillation.
const MAX_ITERATIONS: usize = 100;

/// k-means starts per candidate k. One start splits a topic and joins two others in about
/// four of ten small libraries; large ones are less prone to it and cost more per start.
fn starts(documents: usize) -> usize {
    (5000 / documents).clamp(1, 10)
}

/// The clustering outcome: one assignment per input row (in input order), the
/// centroids in the chosen k's order (which the builder canonicalizes by smallest
/// member), and the total within-cluster squared distance.
#[derive(Clone, Debug, PartialEq)]
pub struct Clustering {
    pub k: u32,
    pub labels: Vec<u32>,
    pub centroids: Vec<Vec<f32>>,
    pub inertia: f64,
}

/// Clusters `embeddings` into `k in [k_min, k_max]` (clamped to `1..=n`), picking the
/// k with the best mean silhouette; equal scores prefer the smaller k. `seed` drives
/// the k-means++ initialization.
pub fn cluster(embeddings: &[Vec<f32>], k_min: u32, k_max: u32, seed: u64) -> Clustering {
    let n = embeddings.len();
    if n == 0 {
        return Clustering {
            k: 0,
            labels: Vec::new(),
            centroids: Vec::new(),
            inertia: 0.0,
        };
    }
    let k_lo = k_min.max(1).min(n as u32);
    let k_hi = k_max.max(k_lo).min(n as u32);

    // Silhouette needs at least two clusters and one point left over to compare
    // against (`2 <= k <= n-1`); candidates outside that range fall back below.
    let distances = Distances::new(embeddings);
    let mut best: Option<(f64, u32, Clustering)> = None;
    for k in k_lo..=k_hi {
        let candidate = kmeans(embeddings, k, seed);
        if k >= 2 && k < n as u32 {
            let score = distances.mean_silhouette(&candidate.labels);
            let better = match &best {
                // Strictly greater wins; equal scores keep the earlier (smaller) k.
                Some((best_score, _, _)) => score > *best_score,
                None => true,
            };
            if better {
                best = Some((score, k, candidate));
            }
        } else if best.is_none() {
            best = Some((f64::NEG_INFINITY, k, candidate));
        }
    }
    best.map(|(_, _, clustering)| clustering)
        .unwrap_or_else(|| kmeans(embeddings, k_lo, seed))
}

/// Seeded k-means: the start with the lowest inertia, the earliest one on ties.
fn kmeans(embeddings: &[Vec<f32>], k: u32, seed: u64) -> Clustering {
    let mut prng = SplitMix64::new(seed ^ u64::from(k).wrapping_mul(0xA076_1D64_78BD_542F));
    let mut best = kmeans_once(embeddings, k, &mut prng);
    for _ in 1..starts(embeddings.len()) {
        let next = kmeans_once(embeddings, k, &mut prng);
        if next.inertia < best.inertia {
            best = next;
        }
    }
    best
}

/// One k-means run (k-means++ init, Lloyd iterations, empty-cluster repair).
fn kmeans_once(embeddings: &[Vec<f32>], k: u32, prng: &mut SplitMix64) -> Clustering {
    let n = embeddings.len();
    let mut centers = kmeans_plus_plus(embeddings, k as usize, prng);
    let mut labels = vec![0u32; n];

    for _ in 0..MAX_ITERATIONS {
        let mut changed = false;
        for (index, row) in embeddings.iter().enumerate() {
            let nearest = nearest_center(row, &centers);
            if labels[index] != nearest as u32 {
                labels[index] = nearest as u32;
                changed = true;
            }
        }
        centers = recompute_centers(embeddings, &mut labels, k as usize);
        if !changed {
            break;
        }
    }

    let mut inertia = 0.0f64;
    for (index, row) in embeddings.iter().enumerate() {
        let center = &centers[labels[index] as usize];
        inertia += squared_distance(row, center);
    }
    Clustering {
        k,
        labels,
        centroids: centers.into_iter().map(|center| to_f32(&center)).collect(),
        inertia,
    }
}

/// k-means++ seeding: the first center uniform at random, every next one with
/// probability proportional to its squared distance to the nearest chosen center.
fn kmeans_plus_plus(embeddings: &[Vec<f32>], k: usize, prng: &mut SplitMix64) -> Vec<Vec<f64>> {
    let n = embeddings.len();
    let mut centers: Vec<Vec<f64>> = Vec::with_capacity(k);
    let first = (prng.next_u64() % n as u64) as usize;
    centers.push(to_f64(&embeddings[first]));
    let mut distances = vec![f64::INFINITY; n];
    while centers.len() < k {
        let mut total = 0.0f64;
        for (index, row) in embeddings.iter().enumerate() {
            let nearest = centers
                .iter()
                .map(|center| squared_distance(row, center))
                .fold(f64::INFINITY, f64::min);
            distances[index] = nearest;
            total += nearest;
        }
        let next = if total <= 0.0 {
            // All remaining points coincide with chosen centers: any deterministic
            // pick keeps the run reproducible.
            (prng.next_u64() % n as u64) as usize
        } else {
            let threshold = prng.next_unit() * total;
            let mut walked = 0.0f64;
            let mut picked = n - 1;
            for (index, distance) in distances.iter().enumerate() {
                walked += distance;
                if walked >= threshold {
                    picked = index;
                    break;
                }
            }
            picked
        };
        centers.push(to_f64(&embeddings[next]));
    }
    centers
}

/// Mean centers of the current assignment; an empty cluster is re-seeded with the
/// point farthest from its center (lowest index on ties), which keeps every cluster
/// non-empty from the next iteration on. Repairs may re-assign points, so `labels`
/// is updated in place.
fn recompute_centers(embeddings: &[Vec<f32>], labels: &mut [u32], k: usize) -> Vec<Vec<f64>> {
    let dims = embeddings.first().map(Vec::len).unwrap_or(0);
    let mut sums = vec![vec![0.0f64; dims]; k];
    let mut counts = vec![0u64; k];
    for (row, label) in embeddings.iter().zip(labels.iter()) {
        counts[*label as usize] += 1;
        let sum = &mut sums[*label as usize];
        for (column, value) in sum.iter_mut().zip(row) {
            *column += *value as f64;
        }
    }
    let mut centers: Vec<Vec<f64>> = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| {
            if *count == 0 {
                Vec::new()
            } else {
                sum.iter().map(|value| value / *count as f64).collect()
            }
        })
        .collect();
    for cluster in 0..k {
        if !centers[cluster].is_empty() {
            continue;
        }
        // Deterministic repair: the point with the largest distance to its current
        // center moves here. The scan reads `centers` immutably; the re-assignment
        // happens after the winner is fixed.
        let mut worst: Option<(f64, usize)> = None;
        for (index, row) in embeddings.iter().enumerate() {
            let donor = labels[index] as usize;
            let own = &centers[donor];
            if own.is_empty() || donor == cluster || counts[donor] <= 1 {
                continue;
            }
            let distance = squared_distance(row, own);
            let better = match worst {
                Some((best, _)) => distance > best,
                None => true,
            };
            if better {
                worst = Some((distance, index));
            }
        }
        if let Some((_, index)) = worst {
            let old = labels[index] as usize;
            counts[old] -= 1;
            counts[cluster] += 1;
            centers[cluster] = to_f64(&embeddings[index]);
            labels[index] = cluster as u32;
        } else {
            // Degenerate (fewer distinct points than k): collapse onto a point.
            centers[cluster] = to_f64(&embeddings[cluster % embeddings.len()]);
        }
    }
    centers
}

fn nearest_center(row: &[f32], centers: &[Vec<f64>]) -> usize {
    let mut best = 0usize;
    let mut best_distance = f64::INFINITY;
    for (index, center) in centers.iter().enumerate() {
        let distance = squared_distance(row, center);
        // Strictly smaller wins: exact ties resolve to the LOWEST center index.
        if distance < best_distance {
            best_distance = distance;
            best = index;
        }
    }
    best
}

fn squared_distance(a: &[f32], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let difference = *x as f64 - y;
            difference * difference
        })
        .sum()
}

fn to_f64(vector: &[f32]) -> Vec<f64> {
    vector.iter().map(|value| *value as f64).collect()
}

fn to_f32(vector: &[f64]) -> Vec<f32> {
    vector.iter().map(|value| *value as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2-d point at (x, y).
    fn point(x: f32, y: f32) -> Vec<f32> {
        vec![x, y]
    }

    /// Three well-separated blobs.
    fn blobs() -> Vec<Vec<f32>> {
        let mut rows = Vec::new();
        for (cx, cy) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            for (dx, dy) in [(0.0, 0.0), (0.5, 0.0), (0.0, 0.5), (0.5, 0.5)] {
                rows.push(point(cx + dx, cy + dy));
            }
        }
        rows
    }

    #[test]
    fn separated_blobs_form_three_clusters_and_stay_reproducible() {
        let rows = blobs();
        let first = cluster(&rows, 2, 5, 7);
        assert_eq!(first.k, 3, "silhouette picks the three-blob structure");
        let second = cluster(&rows, 2, 5, 7);
        assert_eq!(first, second, "same seed, same clustering");
        // Every point in exactly one cluster, all clusters non-empty.
        assert_eq!(first.labels.len(), rows.len());
        let mut sizes = vec![0u64; first.k as usize];
        for label in &first.labels {
            sizes[*label as usize] += 1;
        }
        assert!(sizes.iter().all(|size| *size > 0));
        // Members of one blob share a label and no blob mixes with another.
        for group in 0..3 {
            let base = first.labels[group * 4];
            for offset in 0..4 {
                assert_eq!(first.labels[group * 4 + offset], base);
            }
        }
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            assert_ne!(first.labels[a * 4], first.labels[b * 4]);
        }
    }

    #[test]
    fn a_small_library_is_grouped_by_topic_not_split_into_singletons() {
        // Three topics with three documents each, spread about as far as real ones are.
        for seed in 0..50 {
            let mut random = SplitMix64::new(seed);
            let mut direction = |length: f64| -> Vec<f64> {
                let raw: Vec<f64> = (0..256).map(|_| random.next_unit() - 0.5).collect();
                let norm = raw.iter().map(|value| value * value).sum::<f64>().sqrt();
                raw.iter().map(|value| value * length / norm).collect()
            };
            let mut rows = Vec::new();
            for _ in 0..3 {
                let topic = direction(1.0);
                for _ in 0..3 {
                    let own = direction(0.7);
                    rows.push(
                        topic
                            .iter()
                            .zip(&own)
                            .map(|(a, b)| (a + b) as f32)
                            .collect(),
                    );
                }
            }
            assert_eq!(cluster(&rows, 2, 8, 0).k, 3, "seed {seed}");
        }
    }

    #[test]
    fn identical_documents_fill_every_cluster() {
        let same = vec![point(1.0, 1.0); 5];
        let result = cluster(&same, 3, 4, 3);
        for label in 0..result.k {
            assert!(result.labels.contains(&label), "{:?}", result.labels);
        }
    }

    #[test]
    fn bounds_are_respected_on_degenerate_sizes() {
        // Fewer documents than k_min: every document becomes its own cluster.
        let two = vec![point(0.0, 0.0), point(3.0, 4.0)];
        let result = cluster(&two, 2, 8, 1);
        assert_eq!(result.k, 2);
        assert_ne!(result.labels[0], result.labels[1]);

        let single = vec![point(1.0, 1.0)];
        assert_eq!(cluster(&single, 2, 8, 1).k, 1);
        assert!(cluster(&[], 2, 8, 1).labels.is_empty());

        // Identical points: k is clamped to the number of documents, clusters stay
        // non-empty, and the run is reproducible.
        let same = vec![point(1.0, 1.0); 5];
        let result = cluster(&same, 1, 4, 3);
        assert!(result.k >= 1 && result.k <= 4);
        let again = cluster(&same, 1, 4, 3);
        assert_eq!(result, again);
        let mut sizes = vec![0u64; result.k as usize];
        for label in &result.labels {
            sizes[*label as usize] += 1;
        }
        assert!(sizes.iter().all(|size| *size > 0));
    }

    #[test]
    fn every_seed_yields_a_valid_partition() {
        // Same input, same seed: identical clustering. A different seed may pick
        // different centers (and permute cluster indices), but the outcome is still
        // a k-way partition covering every point with non-empty clusters.
        let rows = blobs();
        assert_eq!(cluster(&rows, 2, 5, 7), cluster(&rows, 2, 5, 7));
        for seed in [0u64, 1, 1_000, u64::MAX] {
            let result = cluster(&rows, 3, 3, seed);
            assert_eq!(result.k, 3);
            let mut sizes = vec![0u64; 3];
            for label in &result.labels {
                sizes[*label as usize] += 1;
            }
            assert!(sizes.iter().all(|size| *size > 0), "seed {seed}: {sizes:?}");
        }
    }
}
