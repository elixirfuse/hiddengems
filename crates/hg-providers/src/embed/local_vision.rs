//! The picture half of EmbeddingGemma 2: turns a picture into the tokens that the text model,
//! on either runtime, reads in place of words. An optional addition to the text model.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ndarray::{Array2, Array3};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::parse::{PATCH_VALUES, Patches};

/// The files of the model set, relative to its directory.
pub const ENCODER: &str = "vision_encoder_quantized.onnx";
/// How many tokens a picture can get: sizes the model was trained on. It knows larger ones,
/// but 1,120 took nine times as long as 280 and found no more.
const BUDGETS: [u32; 3] = [280, 140, 70];
/// Width of a token of a picture or sound in the text model.
pub(super) const TOKEN_WIDTH: usize = 512;
/// Pictures come in long runs in the background, like texts, but each takes far longer.
const INTRA_THREADS: usize = 4;

/// `<|image>`, `<|image|>` and `<image|>` in the tokenizer of EmbeddingGemma 2.
const PICTURE_START: i64 = 255_999;
pub(super) const PICTURE: i64 = 258_880;
const PICTURE_END: i64 = 258_882;
const BOS: i64 = 2;
const EOS: i64 = 1;

/// The vision encoder. Opened for the first picture, because searching never needs it.
pub struct VisionEncoder {
    path: PathBuf,
    tokens: u32,
    ort_dylib: Option<PathBuf>,
    session: Mutex<Option<Session>>,
}

impl VisionEncoder {
    /// `model_dir` holds [`ENCODER`] and its data file. Reads nothing yet. `tokens` is one of
    /// the sizes that [`budget`] gives.
    pub fn new(model_dir: &Path, ort_dylib: Option<&Path>, tokens: u32) -> Self {
        Self {
            tokens,
            path: model_dir.join(ENCODER),
            ort_dylib: ort_dylib.map(Path::to_owned),
            session: Mutex::new(None),
        }
    }

    /// The most tokens one picture gets.
    pub(super) fn budget(&self) -> u32 {
        self.tokens
    }

    /// One row of [`TOKEN_WIDTH`] numbers per token. Blocks for seconds. Fails with
    /// [`Error::Parse`] when the picture itself is at fault.
    pub(super) fn tokens(&self, picture: &[u8]) -> Result<Array2<f32>> {
        let patches = Patches::new(picture, self.tokens)?;
        let (columns, count) = (patches.columns, patches.columns * patches.rows);
        let values = Array3::from_shape_vec((1, count, PATCH_VALUES), patches.values)
            .map_err(|e| provider_error(format!("patch tensor shape: {e}")))?;
        // Column, then row.
        let places = Array3::from_shape_fn((1, count, 2), |(_, patch, axis)| {
            let place = [patch % columns, patch / columns][axis];
            place as i64
        });

        let mut slot = self
            .session
            .lock()
            .map_err(|_| provider_error("session mutex poisoned"))?;
        let session = match &mut *slot {
            Some(session) => session,
            empty => empty.insert(self.open()?),
        };
        let outputs = session
            .run(ort::inputs![
                "pixel_values" => TensorRef::from_array_view(values.view())
                    .map_err(|e| provider_error(format!("patch tensor: {e}")))?,
                "pixel_position_ids" => TensorRef::from_array_view(places.view())
                    .map_err(|e| provider_error(format!("place tensor: {e}")))?,
            ])
            .map_err(|e| provider_error(format!("session run: {e}")))?;
        let tokens = outputs
            .get("image_features")
            .ok_or_else(|| provider_error("model output missing `image_features` tensor"))?
            .try_extract_array::<f32>()
            .map_err(|e| provider_error(format!("extract: {e}")))?;
        match *tokens.shape() {
            [rows, TOKEN_WIDTH] if (1..=self.tokens as usize).contains(&rows) => {
                Array2::from_shape_vec((rows, TOKEN_WIDTH), tokens.iter().copied().collect())
                    .map_err(|e| provider_error(format!("token shape: {e}")))
            }
            _ => Err(provider_error(format!(
                "model returned shape {:?}, expected [1 to {}, {TOKEN_WIDTH}]",
                tokens.shape(),
                self.tokens
            ))),
        }
    }

    fn open(&self) -> Result<Session> {
        let environment = hiddengems_core::onnx::environment(self.ort_dylib.as_deref())
            .map_err(provider_error)?;
        hiddengems_core::onnx::session(environment)
            .map_err(|e| provider_error(format!("session builder: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level1)
            .map_err(|e| provider_error(format!("optimization level: {e}")))?
            .with_intra_threads(INTRA_THREADS)
            .map_err(|e| provider_error(format!("intra-op threads: {e}")))?
            // Idle workers must sleep, not burn a core waiting for the next picture.
            .with_intra_op_spinning(false)
            .map_err(|e| provider_error(format!("intra-op spinning: {e}")))?
            .with_memory_pattern(false)
            .map_err(|e| provider_error(format!("memory pattern: {e}")))?
            .commit_from_file(&self.path)
            .map_err(|e| provider_error(format!("loading {}: {e}", self.path.display())))
    }
}

/// The largest size within `wanted` tokens, or the smallest there is.
pub fn budget(wanted: u32) -> u32 {
    let [.., smallest] = BUDGETS;
    let fits = BUDGETS.into_iter().find(|size| *size <= wanted);
    fits.unwrap_or(smallest)
}

/// The text model's input for a picture of `tokens` tokens: no task prefix, as trained.
pub(super) fn picture_ids(tokens: usize) -> Vec<i64> {
    let mut ids = vec![BOS, PICTURE_START];
    ids.extend(std::iter::repeat_n(PICTURE, tokens));
    ids.extend([PICTURE_END, EOS]);
    ids
}

fn provider_error(message: impl Into<String>) -> Error {
    Error::Provider(ProviderError::new("local-vision", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_gets_a_size_the_model_knows() {
        let sizes = [768, 280, 279, 140, 71, 1].map(budget);
        assert_eq!(sizes, [280, 280, 140, 140, 70, 70]);
    }

    #[test]
    fn a_picture_stands_where_words_would() {
        assert_eq!(picture_ids(2), [2, 255_999, 258_880, 258_880, 258_882, 1]);
    }
}
