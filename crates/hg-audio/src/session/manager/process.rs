//! One closed segment through the session: speaker label, transcription, and the atomic
//! append to the store. Everything short of a store error is recorded on the summary and
//! the session goes on, because the recording matters more than any one annotation.

use std::sync::Arc;
use std::time::Duration;

use hiddengems_core::store::{SegmentRow, Store, TranscriptUpdate, retry_busy};

use super::{RecordingSession, SessionSummary};
use crate::asr::{TranscriptSegment, Word};
use crate::error::{AsrError, Error};
use crate::segmenter::AudioSegment;
use crate::session::ledger::{SAVINGS_KEY, add_savings};

impl RecordingSession {
    /// Diarizes one closed segment, transcribes it, and commits it with the running
    /// transcript and the savings ledger in a single transaction.
    pub(super) async fn process_segment(
        &mut self,
        segment: AudioSegment,
        summary: &mut SessionSummary,
    ) -> Result<(), Error> {
        let kept = self.kept.as_ref().is_some_and(|kept| kept.holds(&segment));
        if kept && self.leave_rest {
            summary.segments_waiting += 1;
            return Ok(());
        }
        let speaker = self.speaker_of(&segment, summary).await;

        // ASR is async (the provider owns its blocking decode strategy). A failure is
        // recorded, and the audio waits on disk. If it is not there, the segment persists
        // with empty text.
        let transcribed = self.transcribe(&segment, kept).await;
        // Silence costs a cloud service money too, so any success counts, text or not.
        let saved = transcribed.is_ok() && self.asr.is_local();
        let pieces = match transcribed {
            Ok(pieces) => {
                self.progress.wrote();
                pieces
            }
            Err(error) => {
                summary.errors.push(format!("asr: {error}"));
                self.progress.failed(error, kept);
                // An empty segment would say that nobody spoke here.
                if kept {
                    summary.segments_waiting += 1;
                    return Ok(());
                }
                Vec::new()
            }
        };
        let text = spoken(&pieces);
        let audio_ms = segment.duration_ms();
        let transcript = match (text.is_empty(), summary.transcript.is_empty()) {
            (true, _) => None,
            (false, true) => Some(text.clone()),
            (false, false) => Some(format!("{} {}", summary.transcript, text)),
        };

        let store = Arc::clone(&self.store);
        let timestamp = self.started_at;
        let row = SegmentRow {
            id: None,
            event_id: self.config.event_id.clone(),
            channel: segment.channel.label().to_owned(),
            start_ms: i64::try_from(segment.start_ms)
                .map_err(|_| Error::config("audio.session", "segment start_ms out of range"))?,
            end_ms: i64::try_from(segment.end_ms)
                .map_err(|_| Error::config("audio.session", "segment end_ms out of range"))?,
            text,
            speaker,
            confidence: mean_confidence(&pieces),
        };
        let (written, kept) = (transcript.clone(), self.kept.clone());
        let words = self.config.keep_for_speakers.then(|| timed_words(&pieces));
        let budget = self.config.busy_retry;
        let saved = saved.then_some(audio_ms);
        spawn_blocking("store write", move || -> Result<(), Error> {
            append(&store, budget, &row, timestamp, written.as_deref(), saved)?;
            if let Some(kept) = kept {
                kept.stored(&segment, words.as_deref());
            }
            Ok(())
        })
        .await??;

        summary.segments_persisted += 1;
        summary.audio_ms += audio_ms;
        if let Some(transcript) = transcript {
            summary.transcript = transcript;
        }
        Ok(())
    }

    /// Once the recording was stopped, a server that is slow or gone holds nobody up: the
    /// audio is on disk, and the next recovery sends it again.
    async fn transcribe(
        &mut self,
        segment: &AudioSegment,
        kept: bool,
    ) -> Result<Vec<TranscriptSegment>, Error> {
        let language = self.config.lang_hint.as_deref();
        let attempt = self
            .asr
            .transcribe(&segment.pcm, segment.sample_rate, language);
        if !kept || self.asr.is_local() {
            return attempt.await;
        }
        let heard = tokio::select! {
            heard = attempt => heard,
            () = self.control.stopped_for(self.config.stop_patience) => {
                Err(AsrError::Runtime("the server took too long after the end".into()).into())
            }
        };
        self.leave_rest = heard.is_err() && self.control.is_stopped();
        heard
    }

    /// The segment's speaker: the channel label, or an enrolled name when an embedder is
    /// attached. The embedding is a blocking forward pass, hence the blocking thread.
    async fn speaker_of(&self, segment: &AudioSegment, summary: &mut SessionSummary) -> String {
        let channel = segment.channel.label();
        if !self.config.diarizer.has_embedder() {
            return channel.to_owned();
        }
        let diarizer = Arc::clone(&self.config.diarizer);
        let segment = segment.clone();
        let labeled = spawn_blocking("diarization", move || diarizer.label(vec![segment])).await;
        match labeled.and_then(|labeled| labeled) {
            Ok(labeled) => labeled.into_iter().next().map(|entry| entry.speaker),
            Err(error) => {
                summary.errors.push(format!("diarization: {error}"));
                None
            }
        }
        .unwrap_or_else(|| channel.to_owned())
    }
}

/// Stores a segment, the running transcript that now includes it, and the savings: `saved`
/// is the length of audio that a local model transcribed.
pub(in crate::session) fn append(
    store: &Store,
    busy_retry: Duration,
    row: &SegmentRow,
    timestamp: i64,
    transcript: Option<&str>,
    saved: Option<u64>,
) -> Result<(), Error> {
    let text_chars = row.text.chars().count();
    retry_busy(busy_retry, || {
        store.append_segment(
            row,
            transcript.map(|transcript| TranscriptUpdate {
                timestamp,
                transcript,
            }),
            saved.map(|audio_ms| {
                (SAVINGS_KEY, move |value: &mut serde_json::Value| {
                    add_savings(value, text_chars, audio_ms);
                })
            }),
        )
    })?;
    Ok(())
}

/// Word-boundary re-join of the pieces (the deferred A1 note): one space between whisper's
/// piece boundaries.
pub(in crate::session) fn spoken(pieces: &[TranscriptSegment]) -> String {
    pieces
        .iter()
        .map(|piece| piece.text.trim())
        .filter(|piece| !piece.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words with their times. What a backend gives without them counts as one long word.
pub(in crate::session) fn timed_words(pieces: &[TranscriptSegment]) -> Vec<Word> {
    let mut words = Vec::new();
    for piece in pieces.iter().filter(|piece| !piece.text.trim().is_empty()) {
        if piece.words.is_empty() {
            words.push(Word {
                text: piece.text.trim().to_owned(),
                start_ms: piece.start_ms,
                end_ms: piece.end_ms.max(piece.start_ms),
            });
        } else {
            words.extend_from_slice(&piece.words);
        }
    }
    words
}

/// Runs a blocking closure on the blocking pool, mapping a join failure to an
/// [`Error::Io`] (the worker cannot proceed without the result).
pub(in crate::session) async fn spawn_blocking<T>(
    what: &'static str,
    closure: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(closure).await.map_err(|error| {
        Error::Io(std::io::Error::other(format!(
            "{what} task failed: {error}"
        )))
    })
}

/// Mean of the piece confidences when any are reported (`None` when the backend gave
/// none: whisper and the external endpoint do not). Values off the 0 to 1 scale (NaN, a
/// percentage, a log probability) say nothing usable, and the schema rejects them.
pub(in crate::session) fn mean_confidence(pieces: &[TranscriptSegment]) -> Option<f32> {
    let reported: Vec<f32> = pieces
        .iter()
        .filter_map(|piece| piece.confidence)
        .filter(|confidence| (0.0..=1.0).contains(confidence))
        .collect();
    if reported.is_empty() {
        None
    } else {
        Some(reported.iter().sum::<f32>() / reported.len() as f32)
    }
}
