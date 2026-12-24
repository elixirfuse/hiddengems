//! The speaker pass over one meeting.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use hiddengems_core::store::{
    EventSpeaker, FoundSpeakers, SegmentRow, SpeakerProfile, Store, retry_busy,
};

use super::attribute::{Line, alone, join_pauses, lines};
use super::nickname::{new_voice_id, nickname};
use super::timeline::{Timeline, talk_ms};
use super::{Models, Turn};
use crate::capture::{Channel, TARGET_SAMPLE_RATE};
use crate::error::Result;
use crate::session::BUSY_RETRY;
use crate::session::kept::{KeptAudio, save_wav};

/// The label and the name of whoever uses this computer.
pub const YOU: &str = "You";
/// The id of their voice.
pub const YOU_ID: &str = "you";
/// The folder in the data folder with a few seconds of each voice that has no name yet.
pub const SAMPLES_DIR: &str = "voices";

/// From here on, two fingerprints are of one person. Among 53 voices in 16 AMI meetings it
/// recognized 93% of those that came again, and never took one person for another.
const SAME: f32 = 0.65;
/// Speech a fingerprint needs, and how much of it is used.
const ENOUGH_MS: u64 = 5_000;
const PLENTY_MS: u64 = 30_000;
/// The parts it is made of.
const SHORTEST_MS: u64 = 1_000;
const LONGEST_MS: u64 = 10_000;
const SAMPLE_MS: u64 = 5_000;
/// Audio that ended the program this often is given up. The lines keep their channel. Quitting
/// the app during the work counts too.
const MAX_ATTEMPTS: u32 = 5;

/// What may be remembered about voices.
#[derive(Clone, Copy, Debug)]
pub enum Memory<'a> {
    /// Nothing: voices are "Speaker 1" and "Speaker 2" within a meeting.
    ThisMeeting,
    /// Fingerprints, and a few seconds to listen to in `samples`, until a voice has a name.
    Voices { samples: &'a Path },
}

/// What [`identify`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identified {
    pub speakers: usize,
}

/// Where the few seconds of a voice are.
pub fn sample_path(samples: &Path, profile_id: &str) -> PathBuf {
    samples.join(format!("{profile_id}.wav"))
}

/// Works out who spoke in `event_id`, stores it, and deletes the kept audio in `root`.
///
/// `None` when there is nothing to do: no kept audio, a meeting that is still recorded or
/// that has speech without text, or one in which no voice was found. After an error the audio
/// stays for another attempt. Blocks for about a minute per half hour of speech.
pub fn identify(
    store: &Store,
    models: &mut dyn Models,
    root: &Path,
    event_id: &str,
    memory: Memory<'_>,
) -> Result<Option<Identified>> {
    let Some(kept) = KeptAudio::open(root, event_id)? else {
        return Ok(None);
    };
    let pieces = kept.transcribed_pieces()?;
    if !kept.pieces()?.is_empty() {
        return Ok(None);
    }
    if pieces.is_empty() {
        // The program can end while it deletes, when the audio is gone and the words are not.
        kept.discard_transcribed()?;
        return Ok(None);
    }
    // Stored already, and the program ended before the audio was deleted.
    let stored = !store.speakers_of(event_id)?.is_empty();
    if stored || store.event(event_id)?.is_none() {
        kept.discard_transcribed()?;
        return Ok(None);
    }
    if kept.begin_attempt()? > MAX_ATTEMPTS {
        tracing::error!(event_id, "gave up working out who spoke");
        kept.discard_transcribed()?;
        return Ok(None);
    }

    let mut timeline = Timeline::new(&kept, pieces)?;
    let turns = join_pauses(models.turns(&timeline.mixed)?);
    timeline.mixed = Vec::new();
    let count = turns.iter().map(|turn| turn.voice + 1).max().unwrap_or(0);
    let sides: Vec<Channel> = (0..count)
        .map(|voice| timeline.side(&own_time(&turns, voice)))
        .collect();
    let lines = lines(&timeline.speech, &turns, &sides);
    let mut voices: Vec<usize> = Vec::new();
    for voice in first_said(&lines) {
        if !voices.contains(&voice) {
            voices.push(voice);
        }
    }
    if voices.is_empty() {
        kept.discard_transcribed()?;
        return Ok(None);
    }

    let mut found = FoundSpeakers {
        replaced: (0..timeline.speech.len())
            .map(|index| {
                let piece = timeline.piece(index);
                let (start, end) = (piece.start_ms as i64, piece.end_ms as i64);
                (piece.channel.label().to_owned(), start, end)
            })
            .collect(),
        ..FoundSpeakers::default()
    };
    let on_a_call = sides.contains(&Channel::Remote);
    let mut you = voices
        .iter()
        .copied()
        .filter(|voice| on_a_call && sides[*voice] == Channel::Microphone)
        .max_by_key(|voice| talk_ms(&turns, *voice));

    let mut profiles: Vec<Option<String>> = vec![None; count];
    if let Memory::Voices { samples } = memory {
        let mut prints = Vec::with_capacity(voices.len());
        for &voice in &voices {
            let parts = alone(&turns, voice, SHORTEST_MS);
            let print = fingerprint(models, &timeline, &kept, sides[voice], &parts)?;
            prints.push((voice, print));
        }
        let mut memory = Known::load(store, models.fingerprint_id())?;
        memory.recognize(&prints, &mut you, &mut profiles);
        for (voice, print) in prints {
            let Some(print) = print.filter(|_| profiles[voice].is_none()) else {
                continue;
            };
            let profile = memory.introduce(print, you == Some(voice));
            if let Some(&(start, end)) = alone(&turns, voice, SHORTEST_MS).first()
                && you != Some(voice)
            {
                let part = (start, end.min(start + SAMPLE_MS));
                let heard = timeline.recorded(&kept, sides[voice], part)?;
                save_wav(
                    &sample_path(samples, &profile.id),
                    TARGET_SAMPLE_RATE,
                    &heard,
                )?;
            }
            profiles[voice] = Some(profile.id.clone());
            found.new_profiles.push(profile);
        }
    }

    let mut others = 0;
    let mut labels = vec![String::new(); count];
    for &voice in &voices {
        labels[voice] = if you == Some(voice) {
            YOU.to_owned()
        } else {
            others += 1;
            format!("Speaker {others}")
        };
        found.speakers.push(EventSpeaker {
            speaker: labels[voice].clone(),
            profile_id: profiles[voice].take(),
            talk_ms: talk_ms(&turns, voice) as i64,
        });
    }
    found.lines = lines
        .into_iter()
        .map(|line| {
            let channel = timeline.piece(line.piece).channel.label();
            SegmentRow {
                id: None,
                event_id: event_id.to_owned(),
                channel: channel.to_owned(),
                start_ms: timeline.in_meeting(line.piece, line.start_ms) as i64,
                end_ms: timeline.in_meeting(line.piece, line.end_ms) as i64,
                text: line.text,
                speaker: line
                    .voice
                    .map_or(channel, |voice| &labels[voice])
                    .to_owned(),
                confidence: None,
            }
        })
        .collect();
    // Minutes of work, and one of a few attempts: a large ingest must not cost them.
    retry_busy(BUSY_RETRY, || store.store_speakers(event_id, &found))?;
    kept.discard_transcribed()?;
    Ok(Some(Identified {
        speakers: voices.len(),
    }))
}

/// Where a voice speaks alone, or where it speaks at all if it never does.
fn own_time(turns: &[Turn], voice: usize) -> Vec<(u64, u64)> {
    let alone = alone(turns, voice, 1);
    if !alone.is_empty() {
        return alone;
    }
    let own = turns.iter().filter(|turn| turn.voice == voice);
    own.map(|turn| (turn.start_ms, turn.end_ms)).collect()
}

/// The voices in the order in which they first say something.
fn first_said(lines: &[Line]) -> impl Iterator<Item = usize> {
    let mut lines: Vec<&Line> = lines.iter().collect();
    lines.sort_by_key(|line| line.start_ms);
    let voices: Vec<usize> = lines.iter().filter_map(|line| line.voice).collect();
    voices.into_iter()
}

/// The fingerprint of a voice from the longest `parts` in which it speaks alone, weighted by
/// their length. `None` when it said too little.
fn fingerprint(
    models: &mut dyn Models,
    timeline: &Timeline,
    kept: &KeptAudio,
    side: Channel,
    parts: &[(u64, u64)],
) -> Result<Option<Vec<f32>>> {
    let (mut sum, mut used) = (Vec::<f32>::new(), 0);
    for &(start, end) in parts {
        if used >= PLENTY_MS {
            break;
        }
        let part = (start, end.min(start + LONGEST_MS));
        let heard = timeline.recorded(kept, side, part)?;
        let ms = heard.len() as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE);
        if ms < SHORTEST_MS {
            continue;
        }
        let print = models.fingerprint(&heard)?;
        sum.resize(print.len(), 0.0);
        for (sum, value) in sum.iter_mut().zip(print) {
            *sum += value * ms as f32;
        }
        used += ms;
    }
    let length = sum.iter().map(|value| value * value).sum::<f32>().sqrt();
    Ok((used >= ENOUGH_MS && length > 0.0)
        .then(|| sum.iter().map(|value| value / length).collect()))
}

/// The voices of earlier meetings.
struct Known {
    model: String,
    prints: Vec<(String, Vec<f32>)>,
    /// Every name, also of voices without a fingerprint.
    names: HashSet<String>,
}

impl Known {
    fn load(store: &Store, model: String) -> Result<Self> {
        let profiles = store.speaker_profiles()?;
        Ok(Self {
            names: profiles
                .iter()
                .map(|profile| profile.name.clone())
                .collect(),
            prints: profiles
                .into_iter()
                .filter(|profile| profile.consent && profile.embedding_model_id == model)
                .filter_map(|profile| Some((profile.id, profile.centroid?)))
                .collect(),
            model,
        })
    }

    /// Gives voices the profile they match best. Each profile goes to one voice only: one
    /// person with two names is easily put right, two people with one name are not.
    ///
    /// On a call `you` is known already. In a room it is the voice that matches.
    fn recognize(
        &self,
        prints: &[(usize, Option<Vec<f32>>)],
        you: &mut Option<usize>,
        profiles: &mut [Option<String>],
    ) {
        let mut taken = HashSet::new();
        if let Some(voice) = *you {
            taken.insert(YOU_ID);
            if self.prints.iter().any(|(id, _)| id == YOU_ID) {
                profiles[voice] = Some(YOU_ID.to_owned());
            }
        }
        let mut pairs: Vec<(f32, usize, &str)> = Vec::new();
        for (voice, print) in prints {
            let Some(print) = print.as_ref().filter(|_| *you != Some(*voice)) else {
                continue;
            };
            for (id, known) in &self.prints {
                let alike: f32 = print.iter().zip(known).map(|(a, b)| a * b).sum();
                if alike >= SAME {
                    pairs.push((alike, *voice, id));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, voice, id) in pairs {
            if profiles[voice].is_none() && taken.insert(id) {
                profiles[voice] = Some(id.to_owned());
                if id == YOU_ID {
                    *you = Some(voice);
                }
            }
        }
    }

    /// A profile for a voice nobody has heard before.
    fn introduce(&mut self, print: Vec<f32>, you: bool) -> SpeakerProfile {
        let id = if you {
            YOU_ID.to_owned()
        } else {
            new_voice_id()
        };
        let name = if you {
            YOU.to_owned()
        } else {
            nickname(&id, &self.names)
        };
        self.names.insert(name.clone());
        SpeakerProfile {
            id,
            name,
            named: you,
            consent: true,
            embedding_model_id: self.model.clone(),
            centroid: Some(print),
        }
    }
}

#[cfg(test)]
mod tests;
