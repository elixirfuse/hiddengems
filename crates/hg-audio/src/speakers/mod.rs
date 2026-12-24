//! Works out who spoke, after a meeting (AUD-4). The live transcript only knows the channel:
//! "Microphone" or "Remote".
//!
//! [`identify`] takes the speech that the session kept (see `session::kept`), puts it back on
//! one timeline ([`timeline`]), asks a model who speaks when, gives every word to a speaker
//! ([`attribute`]), and replaces the meeting's lines. With permission it also stores a
//! fingerprint of each voice, by which the next meeting recognizes it.
//!
//! The models are behind [`Models`], so all of this is tested without them. [`onnx`]
//! (feature `speakers`) has the real ones.

mod attribute;
mod identify;
mod nickname;
#[cfg(feature = "speakers")]
pub mod onnx;
mod timeline;

pub use identify::{Identified, Memory, SAMPLES_DIR, YOU, YOU_ID, identify, sample_path};
pub use nickname::new_voice_id;

use crate::error::Result;

/// A stretch in which one voice speaks. Several can overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    /// Counted from 0, only meaningful within one meeting.
    pub voice: usize,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Turn {
    fn overlap(&self, start_ms: u64, end_ms: u64) -> u64 {
        self.end_ms
            .min(end_ms)
            .saturating_sub(self.start_ms.max(start_ms))
    }
}

/// What the speaker pass needs to hear. Both calls block.
pub trait Models: Send {
    /// Who speaks when in 16 kHz mono audio.
    fn turns(&mut self, samples: &[f32]) -> Result<Vec<Turn>>;

    /// The fingerprint of the one voice in 16 kHz mono audio: 256 numbers of length 1, so
    /// that the dot product of two says how alike they are.
    fn fingerprint(&mut self, samples: &[f32]) -> Result<Vec<f32>>;

    /// `<provider>/<model>@256` of the fingerprints. Others cannot be compared with them.
    fn fingerprint_id(&self) -> String;
}
