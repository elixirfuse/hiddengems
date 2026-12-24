//! Vector math shared by the providers: write-time L2 normalization (invariant 2).

/// Normalizes `vector` in place to unit length. The norm is accumulated in f64 — a plain
/// f32 sum over hundreds of dims drifts past the 1e-6 acceptance tolerance — while the
/// division stays f32. A zero vector is left as zeros (dot product 0 = "no similarity")
/// instead of NaN.
pub(crate) fn l2_normalize(vector: &mut [f32]) {
    let norm = (vector
        .iter()
        .map(|v| (*v as f64) * (*v as f64))
        .sum::<f64>())
    .sqrt();
    if norm > 0.0 && norm.is_finite() {
        for value in vector {
            *value = (*value as f64 / norm) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The norm of a vector, accumulated in f64 (an f32 sum over 768 dims drifts more
    /// than the tolerance under test).
    fn norm(vector: &[f32]) -> f64 {
        vector
            .iter()
            .map(|v| (*v as f64) * (*v as f64))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn l2_normalization_hits_unit_length_and_survives_zero_vectors() {
        let mut vector = vec![3.0, 4.0];
        l2_normalize(&mut vector);
        assert!((vector[0] - 0.6).abs() < 1e-6);
        assert!((vector[1] - 0.8).abs() < 1e-6);
        assert!((norm(&vector) - 1.0).abs() < 1e-6);

        // Zero vectors stay zero: no NaN leakage into the store.
        let mut zero = vec![0.0; 8];
        l2_normalize(&mut zero);
        assert!(zero.iter().all(|v| *v == 0.0));

        // A 768-d random-ish vector normalizes to 1.0 within 1e-6.
        let mut big: Vec<f32> = (0..768).map(|i| ((i * 37) % 23) as f32 - 11.0).collect();
        l2_normalize(&mut big);
        assert!((norm(&big) - 1.0).abs() < 1e-6, "norm {}", norm(&big));

        // Large finite values must not overflow `norm as f32` into infinity -> zeros.
        let mut huge = vec![3e38_f32, 3e38_f32];
        l2_normalize(&mut huge);
        assert!(huge.iter().all(|v| v.is_finite() && *v > 0.0));
        assert!((norm(&huge) - 1.0).abs() < 1e-6, "norm {}", norm(&huge));

        // Tiny non-zero vectors still normalize to unit length.
        let mut tiny = vec![1e-20_f32, 0.0];
        l2_normalize(&mut tiny);
        assert!((tiny[0] - 1.0).abs() < 1e-6);
    }
}
