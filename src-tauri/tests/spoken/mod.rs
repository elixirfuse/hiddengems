//! A meeting spoken by macOS `say`, and a stand-in for the microphone that plays it.

use hiddengems_audio::capture::{AudioFrame, CaptureSource, Channel};
use hiddengems_audio::wav::read_wav;
use tokio::sync::oneshot;

pub const SAID: [&str; 3] = [
    "Good morning everyone. Let us start with the release.",
    "We agreed to move the launch to the second of March, because the payment test is late.",
    "Priya will call the bank on Friday and ask for a new test account.",
];

/// Plays samples as a microphone would, then ends.
pub struct Player {
    pub samples: Vec<f32>,
    pub at: usize,
    pub ended: Option<oneshot::Sender<()>>,
}

impl CaptureSource for Player {
    fn channel(&self) -> Channel {
        Channel::Microphone
    }

    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn next_frame(&mut self) -> Option<hiddengems_audio::Result<AudioFrame>> {
        let rest = &self.samples[self.at..];
        if rest.is_empty() {
            if let Some(ended) = self.ended.take() {
                let _ = ended.send(());
            }
            return None;
        }
        let samples = rest[..rest.len().min(512)].to_vec();
        let start_ms = self.at as u64 / 16;
        self.at += samples.len();
        Some(Ok(AudioFrame {
            channel: Channel::Microphone,
            sample_rate: 16_000,
            start_ms,
            samples,
        }))
    }
}

/// The sentences with 1.5 s of room noise around each: true silence never occurs.
pub fn speech() -> Vec<f32> {
    let dir = tempfile::tempdir().unwrap();
    let mut heard = Vec::new();
    let mut seed = 1_u32;
    let mut pause = |heard: &mut Vec<f32>| {
        heard.extend((0..24_000).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 65_536.0 * 0.002 - 0.001
        }));
    };
    pause(&mut heard);
    for (index, sentence) in SAID.iter().enumerate() {
        let file = dir.path().join(format!("{index}.wav"));
        let spoken = std::process::Command::new("say")
            .args(["-v", "Samantha", "--data-format=LEI16@16000", "-o"])
            .arg(&file)
            .arg(sentence)
            .status()
            .unwrap();
        assert!(spoken.success());
        heard.extend(read_wav(&file).unwrap().1);
        pause(&mut heard);
    }
    heard
}
