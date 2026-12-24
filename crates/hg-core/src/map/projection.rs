//! Deterministic 3D projection (IDX-16, feature `docmap`): PCA to the top three
//! components, computed with power iteration + deflation in `f64`.
//!
//! Principal component analysis restricted to three components. UMAP separates groups better,
//! but `umap-rs` does not exist on crates.io, `linfa`'s reduction stack is a large dependency
//! for an optional visualization, and a UMAP fit differs from run to run. PCA is
//! rotation-unique (up to sign) and, with the fixed conventions below, bit-for-bit
//! reproducible.
//!
//! Determinism contract (the acceptance: same seed -> bitwise-identical projections):
//!
//! - Inputs are consumed in the caller's order; the map builder sorts documents by
//!   `document_id` first, so equal inputs always see equal matrices.
//! - All arithmetic is sequential `f64` (`+ - * /`, `sqrt` only — no `fma`, no SIMD,
//!   no reassociation), so IEEE-754 semantics pin every bit on every platform.
//! - Each power iteration starts from the same pseudo-random direction (splitmix64 with a
//!   fixed seed), which is not orthogonal to a component the way a regular one can be.
//! - Iteration stops at a fixed epsilon or a fixed iteration cap. At the cap the last
//!   iterate is the axis: components of nearly equal size converge slowly, and then any
//!   direction between them shows the documents about equally well. Then the sign is
//!   canonicalized: the component with the largest magnitude (lowest index on ties)
//!   of each axis is made positive.

use super::cluster::SplitMix64;

/// Iteration cap per component, for components too close in size to converge.
const MAX_ITERATIONS: usize = 256;
/// Convergence threshold on the infinity norm of the iterates' difference.
const CONVERGENCE_EPSILON: f64 = 1e-9;
/// Variance below this share of the data's total energy is rounding noise: the component
/// is absent (its scores are zero) instead of a noise direction.
const RANK_EPSILON: f64 = 1e-12;

/// Projects `embeddings` (one row per document, equal lengths) onto its top three
/// principal components, returning `(x, y, z)` per row in input order. Fewer than two
/// rows, or a rank below three, yields zero-padded coordinates for the missing
/// directions rather than arbitrary noise axes.
pub fn project(embeddings: &[Vec<f32>]) -> Vec<[f64; 3]> {
    let dims = embeddings.first().map(Vec::len).unwrap_or(0);
    if embeddings.len() < 2 || dims == 0 {
        return vec![[0.0; 3]; embeddings.len()];
    }
    // f64 copies of the row data; the mean is subtracted in the same pass.
    let n = embeddings.len() as f64;
    let mut rows: Vec<Vec<f64>> = embeddings
        .iter()
        .map(|row| row.iter().map(|value| *value as f64).collect())
        .collect();
    let floor = energy(&rows) * RANK_EPSILON;
    let mut mean = vec![0.0f64; dims];
    for row in &rows {
        for (column, value) in row.iter().enumerate() {
            mean[column] += value;
        }
    }
    for value in &mut mean {
        *value /= n;
    }
    for row in &mut rows {
        for (column, value) in row.iter_mut().enumerate() {
            *value -= mean[column];
        }
    }

    // Deflation: each extracted component is subtracted from the centered data, so
    // the next power iteration sees the residual variance only. Scores are taken at
    // each stage, BEFORE the axis is deflated away.
    let mut scores_per_component: Vec<Vec<f64>> = Vec::with_capacity(3);
    for _ in 0..3 {
        let Some(axis) = dominant_component(&rows, dims, floor) else {
            break; // residual is (numerically) zero: remaining axes stay zeroed
        };
        // Per-row coordinate on the extracted axis (the axis is unit length).
        scores_per_component.push(rows.iter().map(|row| dot(row, &axis)).collect());
        for row in &mut rows {
            let projection = dot(row, &axis);
            for (value, basis) in row.iter_mut().zip(&axis) {
                *value -= projection * basis;
            }
        }
    }
    let mut projections = vec![[0.0f64; 3]; n as usize];
    for (component, scores) in scores_per_component.iter().enumerate() {
        for (projections_row, score) in projections.iter_mut().zip(scores) {
            projections_row[component] = *score;
        }
    }
    projections
}

/// One column of the projection matrix: unit length, canonical sign.
type Axis = Vec<f64>;

/// The dominant component of the (deflated) centered data, or `None` when the variance
/// that is left is at most `floor`.
fn dominant_component(rows: &[Vec<f64>], dims: usize, floor: f64) -> Option<Axis> {
    if energy(rows) <= floor {
        return None;
    }
    let mut random = SplitMix64::new(0);
    let start: Vec<f64> = (0..dims).map(|_| random.next_unit() - 0.5).collect();
    let mut vector = normalize(&start);
    for _ in 0..MAX_ITERATIONS {
        let next = normalize(&apply(rows, &vector));
        let delta: f64 = vector
            .iter()
            .zip(&next)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        vector = next;
        if delta <= CONVERGENCE_EPSILON {
            break;
        }
    }
    Some(canonical_sign(vector))
}

/// The sum of all squared values.
fn energy(rows: &[Vec<f64>]) -> f64 {
    rows.iter().map(|row| dot(row, row)).sum()
}

/// The centered-data product `X v` (the covariance times `v`, up to the constant
/// `1/(n-1)` that cancels in the normalized eigenvector).
fn apply(rows: &[Vec<f64>], vector: &[f64]) -> Vec<f64> {
    let mut product = vec![0.0f64; vector.len()];
    for row in rows {
        let coefficient = dot(row, vector);
        for (value, basis) in product.iter_mut().zip(row) {
            *value += coefficient * basis;
        }
    }
    product
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn normalize(vector: &[f64]) -> Vec<f64> {
    let norm = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm == 0.0 {
        return vector.to_vec();
    }
    vector.iter().map(|value| value / norm).collect()
}

/// The sign convention: the entry with the largest magnitude (lowest index on ties)
/// becomes positive, so the same eigenvector always serializes to the same numbers.
fn canonical_sign(mut vector: Vec<f64>) -> Vec<f64> {
    // max_by keeps the LAST equal element, so ties are resolved by handing the lower
    // index the `Greater` verdict: equal magnitudes prefer the earliest entry.
    let pivot = vector
        .iter()
        .enumerate()
        .max_by(|(index_a, a), (index_b, b)| {
            a.abs()
                .total_cmp(&b.abs())
                .then_with(|| index_b.cmp(index_a))
        })
        .map(|(index, value)| (index, *value));
    if let Some((_, value)) = pivot
        && value < 0.0
    {
        for value in &mut vector {
            *value = -*value;
        }
    }
    vector
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zero vector with `scale` placed on `axis`.
    fn along(dims: usize, axis: usize, scale: f32) -> Vec<f32> {
        let mut vector = vec![0.0f32; dims];
        vector[axis] = scale;
        vector
    }

    #[test]
    fn separated_axes_land_on_their_own_components() {
        // Dimension 0 carries far more variance than dimension 1, so the components
        // resolve to the axes themselves (up to the canonical sign): scores on the
        // first component are the centered dimension-0 values, the leftover variance
        // lands on the second.
        let mut embeddings = Vec::new();
        for step in -4..=4 {
            embeddings.push(along(4, 0, step as f32));
        }
        // Balanced steps keep dimension 1 zero-mean, so the centered covariance is
        // diagonal and the components resolve to the exact axes (up to sign).
        for step in [-3i32, -1, 1, 3] {
            embeddings.push(along(4, 1, step as f32));
        }
        let projected = project(&embeddings);
        // Dimension-0 points differ on x only; their y stays 0.
        for pair in [(0, 4), (0, 8)] {
            let (p, q) = (projected[pair.0], projected[pair.1]);
            assert!((p[0] - q[0]).abs() > 0.5, "{p:?} vs {q:?}");
            assert!(p[1].abs() < 1e-6 && q[1].abs() < 1e-6);
        }
        // Dimension-1 points score 0 on x and separate on y.
        let (a, b) = (projected[9], projected[11]);
        assert!(a[0].abs() < 1e-6 && b[0].abs() < 1e-6, "{a:?} vs {b:?}");
        assert!((a[1] - b[1]).abs() > 0.5, "{a:?} vs {b:?}");
        // Nothing spreads to the third component (rank 2 data).
        assert!(projected.iter().all(|p| p[2].abs() < 1e-6));
    }

    #[test]
    fn identical_runs_are_bitwise_deterministic() {
        let embeddings: Vec<Vec<f32>> = (0..24)
            .map(|i| {
                (0..16)
                    .map(|j| (((i * 31 + j * 7) % 13) as f32 / 13.0) - 0.5)
                    .collect()
            })
            .collect();
        let first = project(&embeddings);
        let second = project(&embeddings);
        assert_eq!(first, second, "same input, same bits");
        // Row order does not change the projection mathematically (the covariance is
        // order-free); bit-exactness is only guaranteed for a FIXED order, because the
        // f64 summations then run in one canonical sequence. The builder pins the
        // order by sorting on document_id; here a reordering may differ in the last
        // ulp, which this assertion bounds.
        let mut shuffled = embeddings.clone();
        shuffled.reverse();
        let mut reordered = project(&shuffled);
        reordered.reverse();
        for (reference, permuted) in first.iter().zip(&reordered) {
            for (a, b) in reference.iter().zip(permuted) {
                assert!((a - b).abs() < 1e-9, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn components_of_nearly_equal_size_are_kept() {
        // Every direction carries about the same variance, as in a library without clear
        // topics. Power iteration hardly converges then, but any axis is a good one.
        let mut random = crate::map::cluster::SplitMix64::new(3);
        let embeddings: Vec<Vec<f32>> = (0..200)
            .map(|_| (0..768).map(|_| random.next_unit() as f32 - 0.5).collect())
            .collect();
        let projected = project(&embeddings);
        let variance = |axis: usize| projected.iter().map(|p| p[axis] * p[axis]).sum::<f64>();
        // 200 * 768 / 12 in total, over the 199 directions that 200 documents can have.
        for axis in 0..3 {
            assert!(variance(axis) > 64.0, "axis {axis}: {}", variance(axis));
        }
    }

    #[test]
    fn degenerate_inputs_degrade_to_zeros() {
        assert!(project(&[]).is_empty());
        let single = vec![vec![1.0, 0.0, 0.0]];
        assert_eq!(project(&single), vec![[0.0; 3]; 1]);
        // Identical rows: centered data is zero, all projections are zero.
        let same = vec![vec![0.5f32; 4]; 6];
        assert_eq!(project(&same), vec![[0.0; 3]; 6]);
        // Rank-1 data: exactly one non-trivial axis, the rest stay zero.
        let mut rank_one = Vec::new();
        for step in -5..=5 {
            let mut row = along(8, 3, step as f32 * 2.0);
            row[0] = step as f32;
            rank_one.push(row);
        }
        let projected = project(&rank_one);
        assert!(
            projected
                .iter()
                .all(|p| p[1].abs() < 1e-6 && p[2].abs() < 1e-6)
        );
    }

    #[test]
    fn canonical_sign_fixes_the_pivot_positive() {
        assert_eq!(canonical_sign(vec![-2.0, 0.5]), vec![2.0, -0.5]);
        assert_eq!(canonical_sign(vec![0.5, -2.0]), vec![-0.5, 2.0]);
        // Ties resolve to the LOWEST index.
        assert_eq!(canonical_sign(vec![-1.0, 1.0]), vec![1.0, -1.0]);
        assert_eq!(canonical_sign(vec![1.0, -1.0]), vec![1.0, -1.0]);
    }
}
