//! Speaker diarization (AUD-4). The capture channel is the one thing about a speaker that is
//! certain, so it comes first: segments from the microphone get the role **"Microphone"**,
//! what the computer plays gets **"Remote"** ([`crate::capture::Channel`]). That is the
//! default and always on. Voice fingerprints are optional:
//!
//! * [`SpeakerEmbedder`] — the injectable seam (256-d embeddings, one per segment);
//!   [`FakeEmbedder`] scripts deterministic vectors so merging and enrollment are
//!   testable with zero models. The real ECAPA-TDNN backend is [`crate::ecapa`]
//!   (feature `diar-ecapa`).
//! * [`Diarizer`] — labels segments channel-first; with an embedder and enrolled
//!   speakers, a segment whose embedding clears the cosine threshold against a
//!   consented centroid gets the enrolled name (roles yield to enrolled names —
//!   spec 20: "enrolled names optional").
//! * [`merge_turns`] — consecutive same-speaker segments whose embeddings clear
//!   [`DEFAULT_MERGE_THRESHOLD`] (0.75) join one speaker turn; below it they split.
//!   Without embeddings nothing merges: a shared channel label alone is not evidence
//!   of one utterance.
//! * [`enroll_speaker`] — the consent-gated enrollment API. `consent=false` refuses
//!   before any embedding is computed or stored; consented voiceprints persist via
//!   the `hg-core` `speaker_profiles` store API (schema-enforced consent coupling).
//!   The `hgem enroll` CLI command lands in A3 on top of this.
//!
//! Without the feature or model, every path degrades gracefully to channel-only
//! labels (documented AUD-4 semantics) — diarization is never a hard failure.

use std::sync::{Arc, Mutex};

use hiddengems_core::store::{SPEAKER_EMBEDDING_DIMS, SpeakerProfile, Store};

use crate::error::{DiarizeError, Result};
use crate::segmenter::AudioSegment;

/// Cosine above which two segments carry the same voice.
pub const DEFAULT_MERGE_THRESHOLD: f32 = 0.75;

/// Produces one 256-d speaker embedding per closed segment. Implementations are
/// blocking (onnxruntime forward pass) and stateless across calls, so callers may
/// run them on a blocking thread.
pub trait SpeakerEmbedder: Send + Sync {
    /// The embedding-space identity, recorded on stored centroids as
    /// `<provider>/<model>@256`.
    fn id(&self) -> String;

    /// Embeds one segment of mono PCM at `sample_rate` (the pipeline rate).
    /// Returns exactly [`SPEAKER_EMBEDDING_DIMS`] values, L2-normalized.
    fn embed(&self, pcm: &[f32], sample_rate: u32) -> Result<Vec<f32>>;
}

/// L2-normalizes a vector in place (dot product == cosine for comparisons).
pub(crate) fn l2_normalize(vector: &mut [f32]) {
    let norm = vector
        .iter()
        .map(|v| (*v as f64) * (*v as f64))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 && norm.is_finite() {
        for value in vector {
            *value = (*value as f64 / norm) as f32;
        }
    }
}

/// Cosine similarity of two equal-length vectors; an error on mismatched lengths.
pub fn cosine(a: &[f32], b: &[f32]) -> Result<f32> {
    if a.len() != b.len() {
        return Err(DiarizeError::Runtime(format!(
            "cosine of {}-d and {}-d vectors",
            a.len(),
            b.len()
        ))
        .into());
    }
    let (dot, norm_a, norm_b) =
        a.iter()
            .zip(b)
            .fold((0.0f64, 0.0f64, 0.0f64), |(dot, na, nb), (x, y)| {
                let (x, y) = (*x as f64, *y as f64);
                (dot + x * y, na + x * x, nb + y * y)
            });
    let denominator = norm_a.sqrt() * norm_b.sqrt();
    Ok(
        if denominator > 0.0 && denominator.is_finite() && dot.is_finite() {
            (dot / denominator) as f32
        } else {
            0.0
        },
    )
}

/// An enrolled speaker as the labeler sees it: a consented centroid in memory.
#[derive(Clone, Debug, PartialEq)]
pub struct EnrolledSpeaker {
    pub id: String,
    pub name: String,
    pub centroid: Vec<f32>,
}

impl TryFrom<&SpeakerProfile> for EnrolledSpeaker {
    type Error = DiarizeError;

    fn try_from(profile: &SpeakerProfile) -> std::result::Result<Self, Self::Error> {
        let centroid = profile
            .centroid
            .clone()
            .ok_or(DiarizeError::Runtime(format!(
                "speaker profile `{}` carries no centroid (consent revoked)",
                profile.id
            )))?;
        Ok(Self {
            id: profile.id.clone(),
            name: profile.name.clone(),
            centroid,
        })
    }
}

/// Loads the consented voiceprints made with `embedding_model_id` (the labeling
/// embedder's [`SpeakerEmbedder::id`]). Those of any other model live in another
/// embedding space, where a cosine would name people at random (invariant 1).
pub fn load_enrolled(store: &Store, embedding_model_id: &str) -> Result<Vec<EnrolledSpeaker>> {
    Ok(store
        .speaker_profiles()?
        .iter()
        .filter(|profile| profile.consent && profile.centroid.is_some())
        .filter(|profile| profile.embedding_model_id == embedding_model_id)
        .map(EnrolledSpeaker::try_from)
        .collect::<std::result::Result<Vec<_>, _>>()?)
}

/// The scripted test double: hands out pre-arranged vectors in order, then repeats
/// the last one. Vectors need not be normalized (the labeler compares cosines).
#[derive(Default)]
pub struct FakeEmbedder {
    vectors: Mutex<Vec<Vec<f32>>>,
    cursor: Mutex<usize>,
}

impl FakeEmbedder {
    /// Vectors popped front-to-back per `embed` call; the last repeats forever.
    pub fn scripted(vectors: Vec<Vec<f32>>) -> Self {
        Self {
            vectors: Mutex::new(vectors),
            cursor: Mutex::new(0),
        }
    }

    /// A deterministic unit vector: 1.0 at position `position` (of the 256-d space),
    /// 0.0 elsewhere. Two different positions are orthogonal (cosine 0).
    pub fn unit(position: usize) -> Vec<f32> {
        let mut vector = vec![0.0; SPEAKER_EMBEDDING_DIMS];
        vector[position % SPEAKER_EMBEDDING_DIMS] = 1.0;
        vector
    }

    /// [`FakeEmbedder::unit`] nudged toward another direction by `tilt` — cosine
    /// `1 / sqrt(1 + tilt^2)` against the unit vector (e.g. tilt 0.1 -> 0.995).
    pub fn tilted(position: usize, tilt: f32) -> Vec<f32> {
        let mut vector = Self::unit(position);
        let other = (position + 1) % SPEAKER_EMBEDDING_DIMS;
        vector[other] = tilt;
        l2_normalize(&mut vector);
        vector
    }
}

impl SpeakerEmbedder for FakeEmbedder {
    fn id(&self) -> String {
        "fake/speaker-embed@256".to_owned()
    }

    fn embed(&self, _pcm: &[f32], _sample_rate: u32) -> Result<Vec<f32>> {
        let vectors = self
            .vectors
            .lock()
            .map_err(|_| DiarizeError::Runtime("vectors mutex poisoned".into()))?;
        let mut cursor = self
            .cursor
            .lock()
            .map_err(|_| DiarizeError::Runtime("cursor mutex poisoned".into()))?;
        if vectors.is_empty() {
            return Ok(vec![0.0; SPEAKER_EMBEDDING_DIMS]);
        }
        let index = (*cursor).min(vectors.len() - 1);
        *cursor += 1;
        Ok(vectors[index].clone())
    }
}

/// One labeled segment: the channel-first speaker (or an enrolled name), plus the
/// embedding when an embedder was attached (the turn-merge evidence).
#[derive(Clone, Debug, PartialEq)]
pub struct LabeledSegment {
    pub segment: AudioSegment,
    pub speaker: String,
    /// Profile id when an enrolled speaker's centroid matched.
    pub matched_enrollment: Option<String>,
    pub embedding: Option<Vec<f32>>,
}

/// One merged run of same-speaker audio (for transcript assembly; the session
/// manager persists segments individually).
#[derive(Clone, Debug, PartialEq)]
pub struct SpeakerTurn {
    pub speaker: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// How many labeled segments the turn merged.
    pub segments: usize,
}

/// The channel-first diarizer. Build [`Diarizer::channel_only`] for the default
/// roles, or attach an embedder (and optionally consented centroids) for
/// embedding-based reassignment.
pub struct Diarizer {
    embedder: Option<Arc<dyn SpeakerEmbedder>>,
    enrolled: Vec<EnrolledSpeaker>,
    merge_threshold: f32,
}

impl Diarizer {
    /// The default: roles by capture channel, no embeddings.
    pub fn channel_only() -> Self {
        Self {
            embedder: None,
            enrolled: Vec::new(),
            merge_threshold: DEFAULT_MERGE_THRESHOLD,
        }
    }

    /// Attaches an embedder (blocking `embed`) and enrolled centroids loaded via
    /// [`load_enrolled`].
    pub fn with_embedder(
        embedder: Arc<dyn SpeakerEmbedder>,
        enrolled: Vec<EnrolledSpeaker>,
    ) -> Self {
        Self {
            embedder: Some(embedder),
            enrolled,
            merge_threshold: DEFAULT_MERGE_THRESHOLD,
        }
    }

    /// Overrides the merge/reassignment threshold (default 0.75).
    pub fn with_threshold(mut self, threshold: f32) -> Self {
        self.merge_threshold = threshold;
        self
    }

    /// Whether [`Diarizer::label`] will run a (blocking) embedding forward pass.
    pub fn has_embedder(&self) -> bool {
        self.embedder.is_some()
    }

    /// Labels segments in order. Each segment's speaker starts as its channel's
    /// role label; with an embedder, a cosine above the threshold against the
    /// nearest enrolled centroid renames the speaker to the enrolled one.
    pub fn label(&self, segments: Vec<AudioSegment>) -> Result<Vec<LabeledSegment>> {
        segments
            .into_iter()
            .map(|segment| {
                let mut speaker = segment.channel.label().to_owned();
                let mut matched = None;
                let mut embedding = None;
                if let Some(embedder) = &self.embedder {
                    let vector = embedder.embed(&segment.pcm, segment.sample_rate)?;
                    if vector.len() != SPEAKER_EMBEDDING_DIMS {
                        return Err(DiarizeError::Dimension { got: vector.len() }.into());
                    }
                    let mut best: Option<(f32, &EnrolledSpeaker)> = None;
                    for profile in &self.enrolled {
                        let similarity = cosine(&vector, &profile.centroid)?;
                        if similarity > self.merge_threshold
                            && best.is_none_or(|(top, _)| similarity > top)
                        {
                            best = Some((similarity, profile));
                        }
                    }
                    if let Some((_, profile)) = best {
                        speaker = profile.name.clone();
                        matched = Some(profile.id.clone());
                    }
                    embedding = Some(vector);
                }
                Ok(LabeledSegment {
                    segment,
                    speaker,
                    matched_enrollment: matched,
                    embedding,
                })
            })
            .collect()
    }
}

/// Merges consecutive labeled segments into speaker turns: adjacent entries with
/// equal speakers whose embeddings clear `threshold` join one turn; a lower cosine
/// (or a missing embedding, or a speaker change) splits. Labels stay per segment —
/// turns never merge across different speakers, and a shared channel label alone is
/// never merge evidence.
pub fn merge_turns(labeled: &[LabeledSegment], threshold: f32) -> Result<Vec<SpeakerTurn>> {
    struct Run {
        turn: SpeakerTurn,
        last_embedding: Option<Vec<f32>>,
    }
    let mut runs: Vec<Run> = Vec::new();
    for entry in labeled {
        let joins_last = match runs.last_mut() {
            Some(run) if run.turn.speaker == entry.speaker => {
                match (run.last_embedding.as_deref(), entry.embedding.as_deref()) {
                    (Some(previous), Some(current)) => {
                        cosine(previous, current).is_ok_and(|similarity| similarity > threshold)
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if joins_last {
            let run = runs.last_mut().expect("checked above");
            run.turn.end_ms = entry.segment.end_ms.max(run.turn.end_ms);
            run.turn.segments += 1;
            run.last_embedding = entry.embedding.clone();
        } else {
            runs.push(Run {
                turn: SpeakerTurn {
                    speaker: entry.speaker.clone(),
                    start_ms: entry.segment.start_ms,
                    end_ms: entry.segment.end_ms,
                    segments: 1,
                },
                last_embedding: entry.embedding.clone(),
            });
        }
    }
    Ok(runs.into_iter().map(|run| run.turn).collect())
}

/// Enrolls a voice-print from `pcm`: computes the embedding with `embedder` and
/// stores the centroid via the `speaker_profiles` store API. **Consent gate**:
/// `consent = false` fails with [`DiarizeError::ConsentRequired`] before any
/// embedding is computed or stored — no voiceprint exists without it.
pub fn enroll_speaker(
    store: &Store,
    embedder: &dyn SpeakerEmbedder,
    id: &str,
    name: &str,
    consent: bool,
    pcm: &[f32],
    sample_rate: u32,
) -> Result<()> {
    if !consent {
        return Err(DiarizeError::ConsentRequired.into());
    }
    let centroid = embedder.embed(pcm, sample_rate)?;
    if centroid.len() != SPEAKER_EMBEDDING_DIMS {
        return Err(DiarizeError::Dimension {
            got: centroid.len(),
        }
        .into());
    }
    store.upsert_speaker_profile(&SpeakerProfile {
        id: id.to_owned(),
        name: name.to_owned(),
        named: true,
        consent: true,
        embedding_model_id: embedder.id(),
        centroid: Some(centroid),
    })?;
    Ok(())
}

#[cfg(test)]
mod tests;
