//! The kept pieces of both channels on one timeline, without the long silences.
//!
//! Only speech is on disk. Leaving the silence between out saves the model the time, and an
//! hour with little talk the memory.

use super::Turn;
use super::attribute::Speech;
use crate::asr::Word;
use crate::capture::{Channel, TARGET_SAMPLE_RATE};
use crate::error::Result;
use crate::session::kept::{KeptAudio, Piece};

const PER_MS: usize = TARGET_SAMPLE_RATE as usize / 1000;
/// Silence longer than this shrinks to this.
const GAP_MS: u64 = 1_000;
/// The length of a frame for which it is decided whether the computer played something.
const FRAME_MS: u64 = 20;
/// About -50 dB. A call without anyone talking is digital silence or far below.
const AUDIBLE: f32 = 0.003;

pub(super) struct Timeline {
    /// 16 kHz mono, both channels mixed.
    pub mixed: Vec<f32>,
    /// The pieces in the time of `mixed`.
    pub speech: Vec<Speech>,
    pieces: Vec<Piece>,
    /// What to add to the time of `mixed` to get the meeting's, for each piece.
    offsets: Vec<u64>,
    /// For each frame, whether the computer played something.
    played: Vec<bool>,
}

impl Timeline {
    /// `pieces` in order of start.
    pub fn new(kept: &KeptAudio, pieces: Vec<(Piece, Vec<Word>)>) -> Result<Self> {
        let mut timeline = Self {
            mixed: Vec::new(),
            speech: Vec::with_capacity(pieces.len()),
            pieces: Vec::with_capacity(pieces.len()),
            offsets: Vec::with_capacity(pieces.len()),
            played: Vec::new(),
        };
        // Time cut out so far, and where the last speech ended.
        let (mut cut, mut end) = (0, 0);
        for (piece, words) in pieces {
            let silence = piece.start_ms.saturating_sub(end);
            cut += silence.saturating_sub(GAP_MS);
            end = end.max(piece.end_ms);
            let start_ms = piece.start_ms - cut;
            let samples = kept.read(&piece)?.pcm;
            timeline.mix(piece.channel, start_ms, &samples);
            timeline.speech.push(Speech {
                channel: piece.channel,
                start_ms,
                end_ms: piece.end_ms - cut,
                words: words
                    .into_iter()
                    .map(|word| Word {
                        start_ms: start_ms + word.start_ms,
                        end_ms: start_ms + word.end_ms,
                        ..word
                    })
                    .collect(),
            });
            timeline.offsets.push(cut);
            timeline.pieces.push(piece);
        }
        Ok(timeline)
    }

    fn mix(&mut self, channel: Channel, start_ms: u64, samples: &[f32]) {
        let start = start_ms as usize * PER_MS;
        let length = self.mixed.len().max(start + samples.len());
        self.mixed.resize(length, 0.0);
        for (mixed, sample) in self.mixed[start..].iter_mut().zip(samples) {
            *mixed = (*mixed + sample).clamp(-1.0, 1.0);
        }
        if channel == Channel::Remote {
            let first = (start_ms / FRAME_MS) as usize;
            for (n, frame) in samples.chunks(FRAME_MS as usize * PER_MS).enumerate() {
                let power = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
                if power.sqrt() > AUDIBLE {
                    let at = first + n;
                    self.played.resize(self.played.len().max(at + 1), false);
                    self.played[at] = true;
                }
            }
        }
    }

    /// Where a voice is heard: on the call if the computer mostly played something while it
    /// spoke. A call does not play one's own voice back, so this needs no comparison of how
    /// loud the two channels are, which says more about the volume than about the speaker.
    pub fn side(&self, stretches: &[(u64, u64)]) -> Channel {
        let frames = stretches
            .iter()
            .flat_map(|(start, end)| start / FRAME_MS..end.div_ceil(FRAME_MS));
        let (mut all, mut playing) = (0usize, 0usize);
        for frame in frames {
            all += 1;
            playing += usize::from(self.played.get(frame as usize).copied().unwrap_or(false));
        }
        if playing * 2 > all {
            Channel::Remote
        } else {
            Channel::Microphone
        }
    }

    /// The meeting's time of a moment in piece `index`.
    pub fn in_meeting(&self, index: usize, ms: u64) -> u64 {
        ms + self.offsets[index]
    }

    pub fn piece(&self, index: usize) -> &Piece {
        &self.pieces[index]
    }

    /// What one channel recorded in a stretch, so that a fingerprint is not of the mix. The
    /// first piece that covers its start.
    pub fn recorded(
        &self,
        kept: &KeptAudio,
        channel: Channel,
        (start_ms, end_ms): (u64, u64),
    ) -> Result<Vec<f32>> {
        let found = self.speech.iter().position(|speech| {
            speech.channel == channel && speech.start_ms <= start_ms && start_ms < speech.end_ms
        });
        let Some(index) = found else {
            return Ok(Vec::new());
        };
        let samples = kept.read(&self.pieces[index])?.pcm;
        let at = |ms: u64| {
            let ms = ms.saturating_sub(self.speech[index].start_ms) as usize;
            (ms * PER_MS).min(samples.len())
        };
        Ok(samples[at(start_ms)..at(end_ms)].to_vec())
    }
}

/// How long each voice talks.
pub(super) fn talk_ms(turns: &[Turn], voice: usize) -> u64 {
    turns
        .iter()
        .filter(|turn| turn.voice == voice)
        .map(|turn| turn.end_ms - turn.start_ms)
        .sum()
}
