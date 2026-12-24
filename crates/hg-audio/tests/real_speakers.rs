//! A recorded meeting through the real models: speech, words, speakers. Needs the models
//! `silero-vad`, `parakeet` and `speakers` in `HG_MODELS_DIR`, ONNX Runtime (`HG_ORT_DYLIB`),
//! and 16 kHz mono meetings as `*.wav` in `HG_TEST_MEETINGS`:
//!
//! ```bash
//! cargo test --release -p hiddengems-audio --features vad,asr-parakeet,speakers \
//!     --test real_speakers -- --ignored --nocapture
//! ```
//!
//! `HG_TEST_OUT` gets a `<meeting>.json` with the lines, for scoring.
#![cfg(all(feature = "vad", feature = "asr-parakeet", feature = "speakers"))]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use hiddengems_audio::asr::parakeet::ParakeetAsr;
use hiddengems_audio::capture::{AudioFrame, CaptureSource, Channel, TARGET_SAMPLE_RATE};
use hiddengems_audio::error::Result;
use hiddengems_audio::session::{ChannelInput, RecordingSession, SessionConfig};
use hiddengems_audio::silero::SileroVad;
use hiddengems_audio::speakers::onnx::SpeakerModels;
use hiddengems_audio::speakers::{Memory, SAMPLES_DIR, identify};
use hiddengems_audio::wav::read_wav;
use hiddengems_core::store::Store;

struct Recording {
    samples: Vec<f32>,
    at: usize,
}

impl CaptureSource for Recording {
    fn channel(&self) -> Channel {
        Channel::Microphone
    }
    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }
    fn next_frame(&mut self) -> Option<Result<AudioFrame>> {
        let rest = &self.samples[self.at..];
        let samples = rest[..rest.len().min(1_600)].to_vec();
        let start_ms = self.at as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE);
        self.at += samples.len();
        (!samples.is_empty()).then_some(Ok(AudioFrame {
            channel: Channel::Microphone,
            sample_rate: TARGET_SAMPLE_RATE,
            start_ms,
            samples,
        }))
    }
}

fn folder(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set"))
        .into()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and recordings"]
async fn meetings_get_their_speakers() {
    let models = folder("HG_MODELS_DIR");
    let runtime = std::env::var_os("HG_ORT_DYLIB").map(PathBuf::from);
    let runtime = runtime.as_deref();
    let out = std::env::var_os("HG_TEST_OUT").map(PathBuf::from);
    let asr = Arc::new(ParakeetAsr::open(&models, runtime).unwrap());
    let mut speakers = SpeakerModels::open(&models, runtime).unwrap();
    let mut meetings: Vec<PathBuf> = std::fs::read_dir(folder("HG_TEST_MEETINGS"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wav"))
        .collect();
    meetings.sort();
    assert!(!meetings.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let (audio, voices) = (dir.path().join("audio"), dir.path().join(SAMPLES_DIR));
    let store = Arc::new(Store::open(dir.path().join("index.db")).unwrap());
    for path in meetings {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let (_, samples) = read_wav(&path).unwrap();
        let seconds = samples.len() as f32 / TARGET_SAMPLE_RATE as f32;
        let mut config = SessionConfig::new(&name);
        config.keep_audio_in = Some(audio.clone());
        config.keep_for_speakers = true;
        let vad = SileroVad::open_discovered(&models, runtime).unwrap();
        let input = ChannelInput::new(Box::new(Recording { samples, at: 0 }), Box::new(vad));
        let begun = Instant::now();
        let session =
            RecordingSession::start(config, store.clone(), asr.clone(), vec![input]).unwrap();
        session.run().await.unwrap();
        let transcribed = begun.elapsed();
        let memory = Memory::Voices { samples: &voices };
        let found = identify(&store, &mut speakers, &audio, &name, memory);
        let found = found.unwrap().expect("someone speaks");
        println!(
            "{name}: {seconds:.0} s, text in {:.1} s, {} speakers in {:.1} s",
            transcribed.as_secs_f32(),
            found.speakers,
            (begun.elapsed() - transcribed).as_secs_f32()
        );
        let lines = store.segments_of(&name).unwrap();
        let heard: HashSet<&str> = lines.iter().map(|line| &*line.speaker).collect();
        assert_eq!(heard.len(), found.speakers, "{heard:?}");
        assert!(!audio.join(&name).exists(), "the audio is deleted");
        if let Some(out) = &out {
            let profiles: Vec<_> = store.speakers_of(&name).unwrap();
            let profiles: Vec<_> = profiles
                .iter()
                .map(|s| (&s.speaker, &s.profile_id, s.talk_ms))
                .collect();
            let lines: Vec<_> = lines
                .iter()
                .map(|line| (&line.speaker, line.start_ms, line.end_ms, &line.text))
                .collect();
            let json = serde_json::json!({ "lines": lines, "speakers": profiles });
            std::fs::write(out.join(format!("{name}.json")), json.to_string()).unwrap();
        }
    }
}
