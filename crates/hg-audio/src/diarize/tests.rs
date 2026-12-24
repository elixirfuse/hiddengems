use super::*;

use crate::capture::synthetic::{Span, SyntheticCapture};
use crate::capture::{CaptureSource, Channel, TARGET_SAMPLE_RATE};
use crate::segmenter::Segmenter;
use crate::vad::{FakeVad, VAD_WINDOW_SAMPLES, VadEngine};
use hiddengems_core::config::VadConfig;
use hiddengems_core::store::Store;

/// Runs one synthetic capture through the fake VAD + segmenter, returning the
/// closed segments — the same pump path the session manager uses, minus ASR.
fn segment_synthetically(source: &mut dyn CaptureSource, vad: &mut FakeVad) -> Vec<AudioSegment> {
    let mut segmenter = Segmenter::from_config(
        source.channel(),
        source.sample_rate(),
        &VadConfig::default(),
    );
    let mut segments = Vec::new();
    let mut window = Vec::with_capacity(VAD_WINDOW_SAMPLES);
    while let Some(frame) = source.next_frame() {
        for &sample in frame.unwrap().samples.iter() {
            window.push(sample);
            if window.len() == VAD_WINDOW_SAMPLES {
                for event in segmenter.push(vad.probability(&window).unwrap(), &window) {
                    if let crate::segmenter::SegmentEvent::Closed(segment) = event {
                        segments.push(segment);
                    }
                }
                window.clear();
            }
        }
    }
    for event in segmenter.flush() {
        if let crate::segmenter::SegmentEvent::Closed(segment) = event {
            segments.push(segment);
        }
    }
    segments
}

/// `bursts` speech bursts (tone + 800 ms silence each) on `channel`, each closing
/// exactly one segment: silence 512 ms (16 quiet windows), tone 640 ms (20 voiced
/// windows), silence 1440 ms (45 windows — the segment closes at the 25th).
fn burst_segments(channel: Channel, seed: u64, bursts: usize) -> Vec<AudioSegment> {
    let mut script = Vec::new();
    let mut probabilities = Vec::new();
    for _ in 0..bursts {
        script.extend([
            Span::silence(512),
            Span::tone(640, 220.0),
            Span::silence(1440),
        ]);
        probabilities.extend([vec![0.05; 16], vec![0.9; 20], vec![0.05; 45]].concat());
    }
    let mut source = Box::new(
        SyntheticCapture::new(seed)
            .with_channel(channel)
            .with_frame_samples(VAD_WINDOW_SAMPLES)
            .with_script(script),
    );
    let mut vad = FakeVad::scripted(probabilities);
    segment_synthetically(source.as_mut(), &mut vad)
}

/// AUD-4 acceptance, default path: a two-channel fixture attributes every segment
/// by capture channel — "Microphone" for mic streams, "Remote" for loopback.
#[test]
fn channel_first_labels_on_synthetic_two_channel_input() {
    let mut mic = burst_segments(Channel::Microphone, 9, 2);
    let remote = burst_segments(Channel::Remote, 11, 1);
    assert!(
        !mic.is_empty() && !remote.is_empty(),
        "both channels segment"
    );

    let diarizer = Diarizer::channel_only();
    mic.extend(remote);
    let labeled = diarizer.label(mic).unwrap();
    assert_eq!(labeled.len(), 3);
    for (index, labeled) in labeled.iter().enumerate() {
        let expected = if index < 2 { "Microphone" } else { "Remote" };
        assert_eq!(labeled.speaker, expected);
        assert!(labeled.matched_enrollment.is_none());
        assert!(
            labeled.embedding.is_none(),
            "channel-only mode embeds nothing"
        );
    }

    // Channel-only turns never merge: a shared role label is not utterance evidence.
    let turns = merge_turns(&labeled, DEFAULT_MERGE_THRESHOLD).unwrap();
    assert_eq!(turns.len(), 3);
    assert!(turns.iter().all(|turn| turn.segments == 1));
}

/// With a (fake) embedder, consecutive same-speaker segments whose embeddings clear
/// 0.75 merge into one turn; below the threshold they split. The channel role
/// labels never change — merging only assembles turns.
#[test]
fn cosine_above_threshold_merges_and_below_splits() {
    let segments = burst_segments(Channel::Microphone, 5, 4);
    assert_eq!(segments.len(), 4, "four bursts close four segments");

    // Voices: v1a/v1b (cosine ~0.995 to each other — same voice), v2 (orthogonal).
    // Embeddings assigned per segment: v1a, v1b, v2, v2.
    let voice_one_a = FakeEmbedder::tilted(7, 0.1);
    let voice_one_b = FakeEmbedder::tilted(7, 0.2);
    let voice_two = FakeEmbedder::unit(50);
    let embedder =
        FakeEmbedder::scripted(vec![voice_one_a, voice_one_b, voice_two.clone(), voice_two]);
    let diarizer = Diarizer::with_embedder(std::sync::Arc::new(embedder), Vec::new());

    let labeled = diarizer.label(segments).unwrap();
    assert!(
        labeled.iter().all(|l| l.speaker == "Microphone"),
        "embeddings alone never change the channel role"
    );
    assert!(labeled.iter().all(|l| l.embedding.is_some()));

    let turns = merge_turns(&labeled, DEFAULT_MERGE_THRESHOLD).unwrap();
    assert_eq!(turns.len(), 2, "same voice merges, different voice splits");
    assert_eq!(turns[0].segments, 2);
    assert_eq!(turns[1].segments, 2);
    assert_eq!(turns[0].end_ms, labeled[1].segment.end_ms);
    assert_eq!(turns[1].start_ms, labeled[2].segment.start_ms);

    // A stricter threshold splits v1a/v1b (cosine ~0.995 < 0.999) while the
    // identical v2 pair still merges.
    let turns = merge_turns(&labeled, 0.999).unwrap();
    assert_eq!(turns.len(), 3, "1 + 1 + 2");
    assert_eq!(turns[2].segments, 2);
}

/// A segment whose embedding clears the threshold against an enrolled centroid is
/// renamed to the enrolled speaker; below it stays the channel role.
#[test]
fn enrolled_names_override_channel_roles_above_the_threshold() {
    let store = Store::open_in_memory().unwrap();
    let enrollment_voice = FakeEmbedder::scripted(vec![FakeEmbedder::unit(7)]);
    enroll_speaker(
        &store,
        &enrollment_voice,
        "alice",
        "Alice",
        true,
        &[0.0; 1600],
        TARGET_SAMPLE_RATE,
    )
    .unwrap();
    let enrolled = load_enrolled(&store, &FakeEmbedder::default().id()).unwrap();
    assert_eq!(enrolled.len(), 1);
    assert_eq!(enrolled[0].name, "Alice");

    let segments = burst_segments(Channel::Remote, 3, 2);
    let embedder = FakeEmbedder::scripted(vec![FakeEmbedder::unit(7), FakeEmbedder::unit(8)]);
    let diarizer = Diarizer::with_embedder(std::sync::Arc::new(embedder), enrolled);
    let labeled = diarizer.label(segments).unwrap();
    assert_eq!(labeled[0].speaker, "Alice");
    assert_eq!(
        labeled[0].matched_enrollment.as_deref(),
        Some("alice"),
        "role yields to the matched enrolled speaker"
    );
    assert_eq!(
        labeled[1].speaker, "Remote",
        "below the threshold: the role stays"
    );
    assert_eq!(labeled[1].matched_enrollment, None);
}

/// The AUD-4 consent gate: enrollment without `consent = true` errors before any
/// embedding is computed or stored; a revoked profile drops its centroid.
#[test]
fn enrollment_requires_consent_and_revocation_clears_the_voiceprint() {
    let store = Store::open_in_memory().unwrap();
    let embedder = FakeEmbedder::scripted(vec![FakeEmbedder::unit(7)]);

    let err = enroll_speaker(
        &store,
        &embedder,
        "bob",
        "Bob",
        false,
        &[0.0; 1600],
        TARGET_SAMPLE_RATE,
    )
    .unwrap_err();
    assert!(err.to_string().contains("consent"), "{err}");
    assert!(
        store.speaker_profiles().unwrap().is_empty(),
        "nothing stored without consent"
    );
    assert!(
        load_enrolled(&store, &FakeEmbedder::default().id())
            .unwrap()
            .is_empty()
    );

    let consented = FakeEmbedder::scripted(vec![FakeEmbedder::unit(7)]);
    enroll_speaker(
        &store,
        &consented,
        "bob",
        "Bob",
        true,
        &[0.0; 1600],
        TARGET_SAMPLE_RATE,
    )
    .unwrap();
    let profiles = store.speaker_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert!(profiles[0].consent);
    assert_eq!(profiles[0].centroid.as_ref().unwrap().len(), 256);
    assert_eq!(
        profiles[0].embedding_model_id, "fake/speaker-embed@256",
        "the centroid records its embedding space"
    );
    assert_eq!(
        load_enrolled(&store, &FakeEmbedder::default().id())
            .unwrap()
            .len(),
        1
    );

    // Revocation clears the centroid; the labeler no longer sees the voice.
    assert_eq!(
        store.forget_speaker("bob").unwrap(),
        hiddengems_core::store::Forgotten::Erased
    );
    assert!(
        load_enrolled(&store, &FakeEmbedder::default().id())
            .unwrap()
            .is_empty()
    );
}

/// An embedder returning a wrong-dimensional vector is a caller-facing error, never
/// a mislabel.
#[test]
fn a_non_192_embedding_is_rejected() {
    let segments = burst_segments(Channel::Microphone, 1, 1);
    let embedder = FakeEmbedder::scripted(vec![vec![0.5; 64]]);
    let diarizer = Diarizer::with_embedder(std::sync::Arc::new(embedder), Vec::new());
    let err = diarizer.label(segments).unwrap_err();
    assert!(err.to_string().contains("192"), "{err}");
}

/// Cosines across embedding spaces mean nothing (invariant 1), so a voiceprint from
/// another model must not name anyone.
#[test]
fn voiceprints_from_another_embedding_model_are_not_loaded() {
    let store = Store::open_in_memory().unwrap();
    for (id, model) in [
        ("old", "local/other-model@256"),
        ("new", "local/this-model@256"),
    ] {
        store
            .upsert_speaker_profile(&SpeakerProfile {
                id: id.into(),
                name: id.into(),
                named: true,
                consent: true,
                embedding_model_id: model.into(),
                centroid: Some(FakeEmbedder::unit(0)),
            })
            .unwrap();
    }
    let enrolled = load_enrolled(&store, "local/this-model@256").unwrap();
    let ids: Vec<_> = enrolled.iter().map(|speaker| speaker.id.as_str()).collect();
    assert_eq!(ids, ["new"]);
}
