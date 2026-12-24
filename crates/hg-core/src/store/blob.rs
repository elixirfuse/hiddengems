//! Embedding blob layout (invariant 8): raw little-endian f32, no header.
//!
//! Dimensions are implied by the length (`bytes / 4`) and recorded per row in
//! `embedding_model_id`.
//!
//! A stored embedding is always non-empty and finite: a 0-d vector scores 0 against
//! everything, and a NaN / ±Inf component turns every dot product it touches into NaN,
//! which slips past `score < min_similarity` and poisons the ranking sort.
//! [`validate_embedding`] guards the write path and [`decode_f32_le`] the read path.

use crate::error::{Result, StoreError};

/// Serializes `values` as little-endian f32. Pure layout: callers that persist the
/// bytes run [`validate_embedding`] first.
pub fn encode_f32_le(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Rejects an embedding the index must never hold: empty (0-d) or carrying a NaN /
/// infinite component.
pub fn validate_embedding(values: &[f32]) -> Result<()> {
    if values.is_empty() {
        return Err(StoreError::InvalidEmbedding("embedding has 0 dimensions".into()).into());
    }
    if let Some(index) = values.iter().position(|value| !value.is_finite()) {
        return Err(StoreError::InvalidEmbedding(format!(
            "embedding component {index} is {} (must be finite)",
            values[index]
        ))
        .into());
    }
    Ok(())
}

/// Parses a blob written by [`encode_f32_le`]. Empty blobs and non-finite components
/// are reported as corruption: the write path never produces them.
pub fn decode_f32_le(bytes: &[u8]) -> Result<Vec<f32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err(StoreError::Corrupt(format!(
            "embedding blob of {} bytes is not a non-empty multiple of 4",
            bytes.len()
        ))
        .into());
    }
    // The remainder is empty after the length check.
    let (words, _) = bytes.as_chunks::<4>();
    let mut values = Vec::with_capacity(words.len());
    for (index, word) in words.iter().enumerate() {
        let value = f32::from_le_bytes(*word);
        if !value.is_finite() {
            return Err(
                StoreError::Corrupt(format!("embedding component {index} is {value}")).into(),
            );
        }
        values.push(value);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    #[test]
    fn one_is_the_expected_little_endian_bytes() {
        assert_eq!(encode_f32_le(&[1.0]), [0x00, 0x00, 0x80, 0x3F]);
        assert_eq!(encode_f32_le(&[-2.0]), [0x00, 0x00, 0x00, 0xC0]);
        assert_eq!(encode_f32_le(&[]), Vec::<u8>::new());
    }

    #[test]
    fn round_trips_and_rejects_truncated_blobs() {
        let values = [0.25, -1.5, 3.5e-5, f32::MAX, f32::MIN_POSITIVE];
        let decoded = decode_f32_le(&encode_f32_le(&values)).unwrap();
        assert_eq!(decoded, values);

        let err = decode_f32_le(&[0, 0, 0x80, 0x3F, 0x00]).unwrap_err();
        assert!(matches!(err, Error::Store(StoreError::Corrupt(_))));
    }

    #[test]
    fn empty_and_non_finite_vectors_are_rejected_both_ways() {
        for bad in [
            vec![],
            vec![f32::NAN],
            vec![0.5, f32::INFINITY],
            vec![f32::NEG_INFINITY, 0.5],
        ] {
            assert!(
                matches!(
                    validate_embedding(&bad),
                    Err(Error::Store(StoreError::InvalidEmbedding(_)))
                ),
                "{bad:?}"
            );
            assert!(
                matches!(
                    decode_f32_le(&encode_f32_le(&bad)),
                    Err(Error::Store(StoreError::Corrupt(_)))
                ),
                "{bad:?}"
            );
        }
        validate_embedding(&[0.0, -1.0, f32::MAX]).unwrap();
    }
}
