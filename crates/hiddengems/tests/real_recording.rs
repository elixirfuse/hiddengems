//! A call through everything `hgem record` does, with files in place of the microphone and the
//! system sound. Needs the models `silero-vad`, `parakeet` and `speakers` in `HG_MODELS_DIR`,
//! ONNX Runtime (`HG_ORT_DYLIB`), and two 16 kHz mono recordings of one call:
//! `HG_TEST_MICROPHONE` (the user, with or without an echo of the others) and
//! `HG_TEST_SYSTEM` (the others).
//!
//! ```bash
//! cargo test --release -p hiddengems --features record --test real_recording \
//!     -- --ignored --nocapture
//! ```
#![cfg(feature = "record")]

use std::path::{Path, PathBuf};

use hiddengems::meetings::{self, Sources};
use hiddengems::{Config, Engine, EngineOptions};
use hiddengems_audio::capture::{AudioFrame, CaptureSource, Channel, TARGET_SAMPLE_RATE};
use hiddengems_audio::wav::read_wav;

struct Recording {
    channel: Channel,
    samples: Vec<f32>,
    at: usize,
}

impl CaptureSource for Recording {
    fn channel(&self) -> Channel {
        self.channel
    }
    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }
    fn next_frame(&mut self) -> Option<hiddengems_audio::Result<AudioFrame>> {
        let rest = &self.samples[self.at..];
        let samples = rest[..rest.len().min(1_600)].to_vec();
        let start_ms = self.at as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE);
        self.at += samples.len();
        (!samples.is_empty()).then_some(Ok(AudioFrame {
            channel: self.channel,
            sample_rate: TARGET_SAMPLE_RATE,
            start_ms,
            samples,
        }))
    }
}

fn path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set"))
        .into()
}

fn source(file: &Path, channel: Channel) -> Option<Box<dyn CaptureSource>> {
    let (rate, samples) = read_wav(file).unwrap();
    assert_eq!(rate, TARGET_SAMPLE_RATE);
    Some(Box::new(Recording {
        channel,
        samples,
        at: 0,
    }))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and recordings"]
async fn a_call_is_written_down_and_its_voices_are_known_the_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        data_dir: dir.path().to_owned(),
        models_dir_override: Some(path("HG_MODELS_DIR")),
        embedding_provider: "mock".into(),
        ..Config::default()
    };
    config.audio.asr.provider = "parakeet".into();
    config.audio.speakers = "remember".into();
    let options = EngineOptions {
        onnx_runtime: Some(path("HG_ORT_DYLIB")),
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();

    let mut heard = Vec::new();
    for name in ["First call", "Second call"] {
        let (recorder, no_system) = engine
            .record(name, |_| {
                Ok(Sources {
                    microphone: source(&path("HG_TEST_MICROPHONE"), Channel::Microphone),
                    system: source(&path("HG_TEST_SYSTEM"), Channel::Remote),
                    no_system: None,
                })
            })
            .await
            .unwrap();
        assert_eq!(no_system, None);
        let event = recorder.event_id().to_owned();
        let summary = recorder.run().await.unwrap();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        let finished = engine.finish_meetings(&event).await.unwrap();
        assert!(finished.problems.is_empty(), "{:?}", finished.problems);
        assert_eq!(finished.speakers, std::slice::from_ref(&event));
        assert_eq!(finished.indexed, std::slice::from_ref(&event));
        println!(
            "{event}\n{}\n",
            meetings::transcript(engine.store(), &event).unwrap()
        );
        let speakers = engine.store().speakers_of(&event).unwrap();
        assert!(speakers.iter().any(|speaker| speaker.speaker == "You"));
        assert!(speakers.len() > 1);
        let mut voices: Vec<_> = speakers.into_iter().filter_map(|s| s.profile_id).collect();
        voices.sort();
        heard.push(voices);
        // Nothing but short samples of voices without a name stays on disk.
        assert!(!meetings::audio_dir(engine.config()).join(&event).exists());
    }
    assert!(heard[0].len() > 1);
    assert_eq!(heard[0], heard[1], "the same voices were not recognized");
}
