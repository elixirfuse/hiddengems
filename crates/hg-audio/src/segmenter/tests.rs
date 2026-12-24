//! Segmenter acceptance (AUD-2): synthetic frame streams produce segments honoring
//! the prefill/silence/max timings. Everything runs on the sample clock at 16 kHz:
//! one "frame" is 512 samples (32 ms, the Silero window) and each push carries an
//! explicit probability from a scripted VAD — no sleeps, no wall clock, no model.

use super::{AudioSegment, SegmentEvent, Segmenter, SegmenterParams};
use crate::capture::{Channel, TARGET_SAMPLE_RATE};

const WINDOW: usize = 512; // 32 ms at 16 kHz
/// The default timings, in samples at 16 kHz.
const PREFILL: u64 = 3_200; // 200 ms
const SILENCE_CLOSE: u64 = 12_800; // 800 ms
const MAX_SEGMENT: u64 = 480_000; // 30 s

fn params(start_threshold: f32, end_threshold: f32) -> SegmenterParams {
    SegmenterParams {
        start_threshold,
        end_threshold,
        prefill_samples: PREFILL,
        silence_close_samples: SILENCE_CLOSE,
        max_segment_samples: MAX_SEGMENT,
    }
}

fn new_segmenter(start_threshold: f32, end_threshold: f32) -> Segmenter {
    Segmenter::new(
        Channel::Microphone,
        TARGET_SAMPLE_RATE,
        params(start_threshold, end_threshold),
    )
}

/// One 32 ms window of quiet dither.
fn window() -> Vec<f32> {
    vec![1e-6; WINDOW]
}

/// Pushes `count` windows at `probability`, collecting every event.
fn feed(segmenter: &mut Segmenter, count: usize, probability: f32) -> Vec<SegmentEvent> {
    let mut events = Vec::new();
    for _ in 0..count {
        events.extend(segmenter.push(probability, &window()));
    }
    events
}

fn closed_segments(events: &[SegmentEvent]) -> Vec<&AudioSegment> {
    events
        .iter()
        .filter_map(|event| match event {
            SegmentEvent::Closed(segment) => Some(segment),
            SegmentEvent::Started { .. } => None,
        })
        .collect()
}

#[test]
fn pure_silence_never_opens_a_segment() {
    let mut segmenter = new_segmenter(0.5, 0.35);
    assert!(feed(&mut segmenter, 100, 0.02).is_empty());
    assert!(segmenter.flush().is_empty());
}

#[test]
fn a_speech_burst_produces_one_segment_with_the_prefill_backoff() {
    // 500 ms silence, 640 ms speech, then enough silence to close.
    let mut segmenter = new_segmenter(0.5, 0.35);
    let mut events = Vec::new();
    events.extend(feed(&mut segmenter, 16, 0.05)); // 512 ms silence
    let started = feed(&mut segmenter, 20, 0.9); // 640 ms speech
    events.extend(started);
    assert_eq!(
        events,
        vec![SegmentEvent::Started {
            // Onset at 512 ms minus the 200 ms prefill.
            start_ms: 312
        }]
    );
    events.extend(feed(&mut segmenter, 45, 0.05)); // 1440 ms silence
    let segments = closed_segments(&events);
    assert_eq!(segments.len(), 1, "{events:?}");
    let segment = segments[0];
    assert_eq!(segment.channel, Channel::Microphone);
    assert_eq!(segment.sample_rate, TARGET_SAMPLE_RATE);
    assert_eq!(segment.start_ms, 312, "onset backtracked by the prefill");
    assert_eq!(
        segment.end_ms,
        512 + 640,
        "trimmed at the last voiced frame"
    );
    assert_eq!(segment.duration_ms(), 840);
    // The PCM carries exactly [start_ms, end_ms) of audio.
    assert_eq!(segment.pcm.len(), 13_440);
    assert!(segmenter.flush().is_empty(), "nothing left open");
}

#[test]
fn speech_shorter_than_the_prefill_still_produces_a_segment() {
    // One voiced window (32 ms) immediately followed by closing silence.
    let mut segmenter = new_segmenter(0.5, 0.35);
    let mut events = feed(&mut segmenter, 1, 0.9);
    events.extend(feed(&mut segmenter, 30, 0.02)); // 960 ms silence
    let segments = closed_segments(&events);
    assert_eq!(segments.len(), 1, "{events:?}");
    // Prefill (200 ms, clamped to the stream start at 0) + the single 32 ms window.
    assert_eq!(segments[0].start_ms, 0);
    assert_eq!(segments[0].end_ms, 32);
    assert_eq!(segments[0].pcm.len(), WINDOW);
}

#[test]
fn silence_hysteresis_holds_the_segment_through_the_gray_band() {
    let mut segmenter = new_segmenter(0.5, 0.35);
    feed(&mut segmenter, 8, 0.05);
    feed(&mut segmenter, 10, 0.9);
    // 1.2 s in the hysteresis band (>= end_threshold): neither a new onset nor
    // silence — the segment must stay open and keep counting as voiced.
    let band_events = feed(&mut segmenter, 38, 0.4);
    assert!(
        band_events.is_empty(),
        "no close inside the band: {band_events:?}"
    );
    assert!(segmenter.is_open());
    // Real silence now closes it, trimmed at the band's end (last voiced frame).
    let close_events = feed(&mut segmenter, 26, 0.02);
    let segments = closed_segments(&close_events);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].start_ms, 8 * 32 - 200);
    // 8 windows silence + 10 speech + 38 band = 56 windows voiced = 1792 ms.
    assert_eq!(segments[0].end_ms, 1792);
}

#[test]
fn a_30s_stream_force_closes_and_reopens_mid_speech() {
    let mut segmenter = new_segmenter(0.5, 0.35);
    // 32.5 s of continuous speech -> one 30 s segment, one 2.5 s continuation.
    let events = feed(&mut segmenter, 1016, 0.9);
    let segments = closed_segments(&events);
    assert_eq!(
        segments.len(),
        1,
        "force-close fires inside the run: {events:?}"
    );
    assert_eq!(segments[0].start_ms, 0); // onset in the first window, prefill clamps
    assert_eq!(segments[0].end_ms, 30_000);
    assert_eq!(segments[0].pcm.len(), MAX_SEGMENT as usize);
    let started: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            SegmentEvent::Started { start_ms } => Some(*start_ms),
            SegmentEvent::Closed(_) => None,
        })
        .collect();
    assert_eq!(
        started,
        vec![0, 30_000],
        "onset, then the continuation opens at the split point"
    );
    // The rest of the stream closes normally.
    let events = feed(&mut segmenter, 30, 0.02);
    let segments = closed_segments(&events);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].start_ms, 30_000);
    assert_eq!(segments[0].end_ms, 32_512);
    assert!(segmenter.flush().is_empty());
}

#[test]
fn flush_closes_a_still_open_segment_and_drops_silent_remainders() {
    let mut segmenter = new_segmenter(0.5, 0.35);
    feed(&mut segmenter, 8, 0.05);
    feed(&mut segmenter, 10, 0.9);
    let events = segmenter.flush();
    let segments = closed_segments(&events);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].end_ms, 18 * 32);
    assert!(!segmenter.is_open());
    // Flushing again is a no-op.
    assert!(segmenter.flush().is_empty());
}

#[test]
fn a_zero_prefill_config_starts_segments_at_the_onset_frame() {
    let mut segmenter = Segmenter::new(
        Channel::Microphone,
        TARGET_SAMPLE_RATE,
        SegmenterParams {
            start_threshold: 0.5,
            end_threshold: 0.35,
            prefill_samples: 0,
            silence_close_samples: SILENCE_CLOSE,
            max_segment_samples: MAX_SEGMENT,
        },
    );
    feed(&mut segmenter, 4, 0.05);
    let events = feed(&mut segmenter, 2, 0.9);
    assert_eq!(
        events,
        vec![SegmentEvent::Started { start_ms: 128 }],
        "no prefill: the segment starts at the onset frame"
    );
    let events = feed(&mut segmenter, 40, 0.02);
    let segments = closed_segments(&events);
    assert_eq!(segments[0].start_ms, 128);
    assert_eq!(segments[0].pcm.len(), 2 * WINDOW, "onset frames kept");
}

#[test]
fn the_config_section_converts_to_sample_params() {
    let config = hiddengems_core::config::VadConfig::default();
    let converted = SegmenterParams::from_config(&config, TARGET_SAMPLE_RATE);
    assert_eq!(converted.prefill_samples, PREFILL);
    assert_eq!(converted.silence_close_samples, SILENCE_CLOSE);
    assert_eq!(converted.max_segment_samples, MAX_SEGMENT);
    assert_eq!(converted.start_threshold, 0.5);
    assert_eq!(converted.end_threshold, 0.35);
}

#[test]
fn a_from_config_segmenter_reproduces_the_default_timings() {
    let config = hiddengems_core::config::VadConfig::default();
    let mut segmenter = Segmenter::from_config(Channel::Remote, TARGET_SAMPLE_RATE, &config);
    feed(&mut segmenter, 16, 0.05);
    let mut events = feed(&mut segmenter, 20, 0.9);
    assert_eq!(
        events,
        vec![SegmentEvent::Started { start_ms: 312 }],
        "from_config keeps the default prefill"
    );
    events.extend(feed(&mut segmenter, 45, 0.05));
    let segments = closed_segments(&events);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].channel, Channel::Remote, "channel is carried");
}

#[test]
fn the_segment_debug_is_redacted() {
    let segment = AudioSegment::from_samples(
        Channel::Microphone,
        TARGET_SAMPLE_RATE,
        0,
        WINDOW as u64,
        window(),
    );
    let text = format!("{segment:?}");
    assert!(text.contains("<512 f32>"), "{text}");
    assert!(!text.contains("0.000001"), "pcm values must not print");
}

/// Total samples across the closed segments.
fn closed_samples(events: &[SegmentEvent]) -> usize {
    closed_segments(events).iter().map(|s| s.pcm.len()).sum()
}

#[test]
fn a_forced_split_in_the_gray_band_keeps_the_rest_of_the_speech() {
    // Hysteresis: anything at or above `end_threshold` keeps a segment alive, so a
    // split there must continue it. It used to close and wait for a fresh onset.
    let mut segmenter = Segmenter::new(
        Channel::Microphone,
        TARGET_SAMPLE_RATE,
        SegmenterParams {
            max_segment_samples: 1_000, // splits inside the second window
            ..params(0.5, 0.35)
        },
    );
    let mut events = feed(&mut segmenter, 1, 0.9);
    events.extend(feed(&mut segmenter, 3, 0.4));
    events.extend(segmenter.flush());
    assert_eq!(closed_samples(&events), 4 * WINDOW, "no speech is lost");
}

#[test]
fn a_forced_split_during_silence_keeps_the_tail_as_prefill() {
    let mut segmenter = Segmenter::new(
        Channel::Microphone,
        TARGET_SAMPLE_RATE,
        SegmenterParams {
            max_segment_samples: 1_000,
            ..params(0.5, 0.35)
        },
    );
    let mut events = feed(&mut segmenter, 1, 0.9);
    events.extend(feed(&mut segmenter, 1, 0.1)); // splits here, 24 samples past the max
    assert!(!segmenter.is_open());
    events.extend(feed(&mut segmenter, 1, 0.9));
    events.extend(segmenter.flush());
    let second = closed_segments(&events)[1];
    assert_eq!(
        second.pcm.len(),
        24 + WINDOW,
        "the tail backs the next onset"
    );
}

#[test]
fn segments_longer_than_the_maximum_split_instead_of_panicking() {
    // A prefill or a single VAD window can exceed a small maximum on its own.
    for prefill_samples in [0, PREFILL] {
        let mut segmenter = Segmenter::new(
            Channel::Microphone,
            TARGET_SAMPLE_RATE,
            SegmenterParams {
                prefill_samples,
                max_segment_samples: 160,
                ..params(0.5, 0.35)
            },
        );
        let mut events = feed(&mut segmenter, 10, 0.1);
        events.extend(feed(&mut segmenter, 3, 0.9));
        events.extend(segmenter.flush());
        assert_eq!(
            closed_samples(&events),
            prefill_samples as usize + 3 * WINDOW
        );
        assert!(closed_segments(&events).iter().all(|s| s.pcm.len() <= 160));
    }
}

#[test]
fn speech_right_after_a_close_keeps_its_lead_in() {
    let mut segmenter = new_segmenter(0.5, 0.35);
    let mut events = feed(&mut segmenter, 10, 0.9);
    events.extend(feed(&mut segmenter, 25, 0.02)); // exactly 800 ms: closes here
    assert!(!segmenter.is_open());
    events.extend(feed(&mut segmenter, 5, 0.9));
    events.extend(segmenter.flush());
    let second = closed_segments(&events)[1];
    assert_eq!(second.start_ms, 35 * 32 - 200, "200 ms before the onset");
    assert_eq!(second.pcm.len(), PREFILL as usize + 5 * WINDOW);
}
