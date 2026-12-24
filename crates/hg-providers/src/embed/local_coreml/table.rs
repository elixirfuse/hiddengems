//! The token table. The export keeps it outside the model, so the host looks tokens up.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use hiddengems_core::error::Result;

use super::half::{f16_from_f32, f32_from_bf16};
use super::provider_error;

/// Width of one token row, and of the model's input.
pub(super) const HIDDEN: usize = 512;
const ROWS: usize = 262_144;
const ROW_BYTES: usize = HIDDEN * 2;

/// `embeddings.bf16`: one bfloat16 row per token. Read a row at a time, because a text
/// touches at most 512 of 262,144 rows and the file cache keeps the common ones.
pub(super) struct TokenTable(File);

impl TokenTable {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        if size != (ROWS * ROW_BYTES) as u64 {
            return Err(provider_error(format!(
                "{} has {size} bytes, expected {}",
                path.display(),
                ROWS * ROW_BYTES
            )));
        }
        Ok(Self(file))
    }

    /// Appends the model input for `token`: its row times sqrt([`HIDDEN`]), as f16 bits.
    pub(super) fn push(&self, token: i64, out: &mut Vec<u16>) -> Result<()> {
        let row = usize::try_from(token)
            .ok()
            .filter(|row| *row < ROWS)
            .ok_or_else(|| provider_error(format!("token {token} is not in the table")))?;
        let mut bytes = [0u8; ROW_BYTES];
        self.0.read_exact_at(&mut bytes, (row * ROW_BYTES) as u64)?;
        let scale = (HIDDEN as f32).sqrt();
        out.extend(
            bytes
                .as_chunks()
                .0
                .iter()
                .map(|pair| f16_from_f32(f32_from_bf16(u16::from_le_bytes(*pair)) * scale)),
        );
        Ok(())
    }
}
