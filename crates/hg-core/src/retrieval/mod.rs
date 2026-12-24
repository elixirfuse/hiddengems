//! Query execution kernels (IDX-6): the numeric side of brute-force retrieval.
//!
//! Every row is scored and sorted, without an approximate index: a hundred thousand passages
//! take well under a second and nothing is missed. The dot product is portable SIMD
//! (`wide`, 8 lanes; stable on x86_64 and aarch64, no nightly `std::simd`). Stored
//! vectors are L2-normalized at write time (invariant 2), so dot product == cosine and
//! no per-query normalization is needed.

use wide::f32x8;

/// The brute-force similarity kernel: dot product of two L2-normalized vectors.
///
/// Both slices must have the same length; a mismatch is a caller bug (dimension checks
/// against the stored rows happen in the store's `search`).
pub fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len(), "dot product of mismatched dimensions");
    let lanes = a.len().min(b.len());
    let mut acc = f32x8::ZERO;
    let mut i = 0;
    while i + 8 <= lanes {
        let av = f32x8::from([
            a[i],
            a[i + 1],
            a[i + 2],
            a[i + 3],
            a[i + 4],
            a[i + 5],
            a[i + 6],
            a[i + 7],
        ]);
        let bv = f32x8::from([
            b[i],
            b[i + 1],
            b[i + 2],
            b[i + 3],
            b[i + 4],
            b[i + 5],
            b[i + 6],
            b[i + 7],
        ]);
        acc += av * bv;
        i += 8;
    }
    let mut sum = acc.reduce_add();
    while i < lanes {
        sum += a[i] * b[i];
        i += 1;
    }
    sum
}

/// Zero-allocation dot product directly over a raw little-endian `f32` blob (`blob.len()
/// == query.len() * 4`). Avoids allocating a `Vec<f32>` per scanned row in brute-force
/// search.
pub fn dot_product_le_bytes(blob: &[u8], query: &[f32]) -> f32 {
    debug_assert_eq!(
        blob.len(),
        query.len() * 4,
        "blob length must match query.len() * 4"
    );
    let (words, _) = blob.as_chunks::<4>();
    let lanes = words.len().min(query.len());
    let mut acc = f32x8::ZERO;
    let mut i = 0;
    while i + 8 <= lanes {
        let av = f32x8::from([
            f32::from_le_bytes(words[i]),
            f32::from_le_bytes(words[i + 1]),
            f32::from_le_bytes(words[i + 2]),
            f32::from_le_bytes(words[i + 3]),
            f32::from_le_bytes(words[i + 4]),
            f32::from_le_bytes(words[i + 5]),
            f32::from_le_bytes(words[i + 6]),
            f32::from_le_bytes(words[i + 7]),
        ]);
        let bv = f32x8::from([
            query[i],
            query[i + 1],
            query[i + 2],
            query[i + 3],
            query[i + 4],
            query[i + 5],
            query[i + 6],
            query[i + 7],
        ]);
        acc += av * bv;
        i += 8;
    }
    let mut sum = acc.reduce_add();
    while i < lanes {
        sum += f32::from_le_bytes(words[i]) * query[i];
        i += 1;
    }
    sum
}

/// The scalar reference implementation, kept for the correctness test (IDX-6 compares
/// SIMD against this within a small relative tolerance).
pub fn dot_product_naive(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalize(vector: &mut [f32]) {
        let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        for value in vector {
            *value /= norm;
        }
    }

    #[test]
    fn simd_dot_matches_the_scalar_reference() {
        let a: Vec<f32> = (0..768)
            .map(|i| ((i * 7) % 13) as f32 / 13.0 - 0.5)
            .collect();
        let b: Vec<f32> = (0..768)
            .map(|i| ((i * 5) % 11) as f32 / 11.0 - 0.5)
            .collect();
        let simd = dot_product(&a, &b);
        let naive = dot_product_naive(&a, &b);
        let relative = ((simd - naive) / naive.abs().max(1e-9)).abs();
        assert!(relative < 1e-5, "simd {simd} vs naive {naive}");

        // Odd lengths exercise the scalar tail.
        let a = [1.0, 2.0, 3.0, 4.0, 5.0];
        let b = [2.0, 0.0, -1.0, 4.0, 0.5];
        assert_eq!(dot_product(&a, &b), dot_product_naive(&a, &b));

        // Stored vectors are unit length (invariant 2), so dot == cosine: orthogonal
        // vectors score 0, identical vectors 1.
        let mut u = vec![3.0f32, 4.0];
        let mut v = vec![-4.0f32, 3.0];
        normalize(&mut u);
        normalize(&mut v);
        assert!(dot_product(&u, &v).abs() < 1e-6);
        assert!((dot_product(&u, &u) - 1.0).abs() < 1e-6);
    }
}
