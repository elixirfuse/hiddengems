//! A sound file as a meeting (feature `record`).

use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use hiddengems_audio::asr::parakeet::{self, ParakeetAsr};
use hiddengems_audio::session::{NewMeeting, import_wav};
use hiddengems_audio::silero::SileroVad;
use hiddengems_audio::{Error, Result};
use hiddengems_core::index::hex_digest_of_file;

use super::recording::{on_a_thread, reserve_vad};
use super::{audio_dir, now_ms};
use crate::Engine;

/// What [`Engine::add_recording`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedRecording {
    /// The meeting that has the words of the file.
    pub event_id: String,
    /// False when the same sound was added before, under any name.
    pub is_new: bool,
}

impl Engine {
    /// Makes a meeting out of a WAV file, which stays where it is. [`Engine::finish_meetings`]
    /// writes it down; call it also when the file is not new, because the first time may have
    /// been cut short.
    ///
    /// `name` is the title, else that of the file. The meeting ended when the file was last
    /// changed. An error when the file is not WAV, or when there is no speech model.
    pub async fn add_recording(&self, path: &Path, name: Option<&str>) -> Result<AddedRecording> {
        // Before the work, and before there is a meeting without words. Loading the model
        // takes seconds, so not if it is known to be there.
        let asr = &self.config().audio.asr;
        let ready = asr.provider.trim() == "parakeet"
            && parakeet::speaks(&asr.language)
            && ParakeetAsr::installed(&self.config().models_dir());
        if !ready {
            self.transcriber().await?;
        }
        let (config, store) = (Arc::clone(&self.config), Arc::clone(self.store()));
        let onnx = self.options.onnx_runtime.clone();
        let (path, name) = (path.to_owned(), name.map(str::to_owned));
        on_a_thread(move || {
            let mut head = [0; 12];
            let mut file = std::fs::File::open(&path)?;
            let is_wav = std::io::Read::read_exact(&mut file, &mut head).is_ok()
                && head.starts_with(b"RIFF")
                && head.ends_with(b"WAVE");
            if !is_wav {
                let message = format!("{} is not a WAV file", path.display());
                return Err(Error::config("audio.file", message));
            }
            let digest = hex_digest_of_file(&path)?;
            let event_id = format!("audio-{}", &digest[..16]);
            if store.event(&event_id)?.is_some() {
                let is_new = false;
                return Ok(AddedRecording { event_id, is_new });
            }
            let modified = file.metadata()?.modified()?.duration_since(UNIX_EPOCH);
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let meeting = NewMeeting {
                event_id: &event_id,
                name: name.as_deref().unwrap_or(&stem),
                ended_at: modified.map_or_else(|_| now_ms(), |since| since.as_millis() as i64),
            };
            let models_dir = config.models_dir();
            reserve_vad(&models_dir)?;
            let mut vad = SileroVad::open_discovered(&models_dir, onnx.as_deref())?;
            let root = audio_dir(&config);
            import_wav(&store, &root, &path, meeting, &mut vad, &config.audio.vad)?;
            let is_new = true;
            Ok(AddedRecording { event_id, is_new })
        })
        .await
    }
}
