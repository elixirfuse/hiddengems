//! What was said just before Stop, while the source was still a little behind.

use super::*;

/// Someone presses Stop (after a pause, if `paused`) while the first frame is read. `behind`
/// frames were heard by then, but not delivered.
struct Behind {
    control: Arc<std::sync::OnceLock<Arc<Control>>>,
    paused: bool,
    behind: usize,
}

impl Behind {
    fn frame() -> AudioFrame {
        AudioFrame {
            channel: Channel::Microphone,
            sample_rate: TARGET_SAMPLE_RATE,
            start_ms: 0,
            samples: vec![0.1; crate::vad::VAD_WINDOW_SAMPLES],
        }
    }
}

impl CaptureSource for Behind {
    fn channel(&self) -> Channel {
        Channel::Microphone
    }

    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn next_frame(&mut self) -> Option<crate::error::Result<AudioFrame>> {
        let control = self.control.wait();
        if self.paused {
            control.pause();
        }
        control.stop();
        Some(Ok(Self::frame()))
    }

    fn rest(&mut self) -> Option<crate::error::Result<AudioFrame>> {
        self.behind = self.behind.checked_sub(1)?;
        Some(Ok(Self::frame()))
    }
}

async fn recorded_ms(paused: bool) -> i64 {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let control = Arc::new(std::sync::OnceLock::new());
    let source = Behind {
        control: Arc::clone(&control),
        paused,
        behind: 20,
    };
    let session = RecordingSession::start(
        fixed_config(EVENT, Arc::new(FixedClock::new(0))),
        store.clone(),
        Arc::new(ScriptedAsr::with_finals(vec![vec![piece("the last word")]])),
        vec![ChannelInput::new(
            Box::new(source),
            Box::new(FakeVad::constant(0.9)),
        )],
    )
    .unwrap();
    assert!(control.set(session.control()).is_ok());
    session.run().await.unwrap();
    let lines = store.segments_of(EVENT).unwrap();
    lines.last().map_or(0, |line| line.end_ms)
}

#[tokio::test]
async fn stopping_keeps_what_was_heard_before() {
    assert_eq!(recorded_ms(false).await, 21 * 32);
}

#[tokio::test]
async fn stopping_during_a_pause_keeps_nothing_of_it() {
    assert_eq!(recorded_ms(true).await, 0);
}
