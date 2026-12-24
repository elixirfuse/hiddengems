//! The capture pump (AUD-6): one dedicated OS thread per capture channel running the
//! blocking half of the pipeline — [`CaptureSource::next_frame`] pulls, VAD window
//! scoring, [`crate::segmenter::Segmenter`] pushes — and handing **closed segments**
//! to the async session manager over an *unbounded* channel.
//!
//! Slow transcription must never hold up capture: audio the device delivers while nobody
//! reads is gone. So the backlog waits in memory, where an hour of speech takes about
//! 230 MB (16 kHz `f32`), and nothing is dropped. With [`super::kept`] it is also on disk,
//! so a crash loses only the open segment.
//!
//! The pump applies the session's event-timeline base offset (0 for a fresh start,
//! the latest stored `end_ms` when resuming), so every [`PumpEvent::Segment`] carries
//! bounds relative to the event start — one shared timeline across channels and
//! across a crash + resume, as the store requires.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use hiddengems_core::config::VadConfig;

use super::kept::KeptAudio;
use crate::capture::CaptureSource;
use crate::segmenter::{AudioSegment, SegmentEvent, Segmenter};
use crate::vad::{VAD_WINDOW_SAMPLES, VadEngine};

/// What one pump thread reports to the session manager.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PumpEvent {
    /// A closed segment with event-timeline bounds (base offset applied), and when it closed.
    Segment(AudioSegment, Instant),
    /// The channel's stream ended naturally (or via stop); its open segment was
    /// flushed first. One per channel.
    Ended { channel: &'static str },
    /// The capture device (or the VAD) failed; the channel is finished — its open
    /// segment was flushed first, so everything audible so far is persisted.
    Failed {
        channel: &'static str,
        message: String,
    },
}

/// Start/stop/pause control shared between the session manager, its pumps and the
/// caller (the A3 CLI drives `pause`/`resume`/`stop` from user input; the resume /
/// meeting-ended prompt strings live in [`crate::session::manager`]).
#[derive(Debug, Default)]
pub struct Control {
    stopped: AtomicBool,
    paused: AtomicBool,
}

impl Control {
    /// A fresh, running control.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests a clean stop: pumps flush their open segment and end.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Pauses: pumps flush the open segment (a clean boundary), reset their VAD and
    /// discard incoming audio until resumed. The stream clock keeps advancing, so
    /// event-timeline offsets stay wall-consistent across the pause.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    /// Ends a pause; the next speech onset opens a fresh segment.
    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Returns `after` that long, counted from the stop or, if that was before, from now.
    pub(super) async fn stopped_for(&self, after: Duration) {
        while !self.is_stopped() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(after).await;
    }

    pub(super) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

/// One capture channel's blocking pipeline half: the source and its own VAD engine
/// (streaming state is per stream).
pub struct ChannelInput {
    pub source: Box<dyn CaptureSource>,
    pub vad: Box<dyn VadEngine>,
}

impl ChannelInput {
    /// Pairs a capture source with a VAD engine for the session.
    pub fn new(source: Box<dyn CaptureSource>, vad: Box<dyn VadEngine>) -> Self {
        Self { source, vad }
    }
}

/// Why a pump stops before its stream does.
enum Halt {
    /// The manager's receiver is gone (the crash path): nobody is left to tell.
    ReceiverGone,
    /// The capture device or the VAD failed.
    Failed(String),
}

/// The state of one pump thread.
struct Pump {
    input: ChannelInput,
    segmenter: Segmenter,
    /// Audio not scored yet, always short of one full VAD window.
    window: Vec<f32>,
    base_offset_ms: u64,
    kept: Option<Arc<KeptAudio>>,
    tx: UnboundedSender<PumpEvent>,
}

impl Pump {
    /// Runs until the stream ends, the control stops, or something fails, then flushes
    /// the open segment and reports how the channel ended.
    fn run(mut self, control: &Control) {
        let channel = self.input.source.channel().label();
        let last = match self.drive(control) {
            Ok(()) => PumpEvent::Ended { channel },
            Err(Halt::Failed(message)) => PumpEvent::Failed { channel, message },
            Err(Halt::ReceiverGone) => return,
        };
        let events = self.segmenter.flush();
        if self.emit(events).is_ok() {
            // A receiver that vanishes right here has nothing left to miss.
            let _ = self.tx.send(last);
        }
    }

    fn drive(&mut self, control: &Control) -> Result<(), Halt> {
        loop {
            if control.is_stopped() {
                return self.finish(control.is_paused());
            }
            let frame = match self.input.source.next_frame() {
                None => return self.score_window(),
                Some(Err(error)) => {
                    self.score_window()?;
                    return Err(Halt::Failed(error.to_string()));
                }
                Some(Ok(frame)) => frame,
            };
            if control.is_paused() {
                // Clean boundary once (both steps are idempotent when idle), then keep
                // the VAD cold until resumed. The discarded audio still advances the
                // segmenter's sample clock, so event-timeline bounds stay
                // wall-consistent across the pause, but as silence: the segmenter keeps
                // recent samples as prefill, and nothing said during a pause may
                // surface in the segment after it.
                self.score_window()?;
                let events = self.segmenter.flush();
                self.emit(events)?;
                self.input.vad.reset();
                let silence = vec![0.0; frame.samples.len()];
                let events = self.segmenter.push(0.0, &silence);
                self.emit(events)?;
                continue;
            }
            self.hear(frame.samples)?;
        }
    }

    /// The last words after a stop, unless they were said during a pause.
    fn finish(&mut self, paused: bool) -> Result<(), Halt> {
        while !paused && let Some(frame) = self.input.source.rest() {
            match frame {
                Ok(frame) => self.hear(frame.samples)?,
                // The recording ends anyway, and only this moment is missing.
                Err(error) => {
                    tracing::warn!("the last moment was not recorded: {error}");
                    break;
                }
            }
        }
        self.score_window()
    }

    fn hear(&mut self, samples: Vec<f32>) -> Result<(), Halt> {
        for sample in samples {
            self.window.push(sample);
            if self.window.len() == VAD_WINDOW_SAMPLES {
                self.score_window()?;
            }
        }
        Ok(())
    }

    /// Scores the buffered audio and hands it to the segmenter. A window cut short by a
    /// boundary is zero-padded for the VAD only, so segment bounds and the sample clock
    /// follow the real audio.
    fn score_window(&mut self) -> Result<(), Halt> {
        let real = self.window.len();
        if real == 0 {
            return Ok(());
        }
        self.window.resize(VAD_WINDOW_SAMPLES, 0.0);
        let probability = self
            .input
            .vad
            .probability(&self.window)
            .map_err(|error| Halt::Failed(error.to_string()))?;
        let events = self.segmenter.push(probability, &self.window[..real]);
        self.window.clear();
        self.emit(events)
    }

    /// Sends the closed segments among `events` with the event-timeline offset applied.
    fn emit(&self, events: Vec<SegmentEvent>) -> Result<(), Halt> {
        for event in events {
            if let SegmentEvent::Closed(mut segment) = event {
                segment.start_ms += self.base_offset_ms;
                segment.end_ms += self.base_offset_ms;
                // Before anything else can go wrong. A full disk must not end the
                // recording, whose text needs far less room.
                if let Some(kept) = &self.kept
                    && let Err(error) = kept.keep(&segment)
                {
                    tracing::warn!("this segment is only in memory: {error}");
                }
                self.tx
                    .send(PumpEvent::Segment(segment, Instant::now()))
                    .map_err(|_| Halt::ReceiverGone)?;
            }
        }
        Ok(())
    }
}

/// Spawns the pump on its own named OS thread.
pub(super) fn spawn(
    input: ChannelInput,
    vad_config: VadConfig,
    base_offset_ms: u64,
    kept: Option<Arc<KeptAudio>>,
    tx: UnboundedSender<PumpEvent>,
    control: Arc<Control>,
) -> crate::error::Result<std::thread::JoinHandle<()>> {
    let name = format!("hg-audio-pump-{}", input.source.channel().label());
    Ok(std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            let source = &input.source;
            let segmenter =
                Segmenter::from_config(source.channel(), source.sample_rate(), &vad_config);
            let pump = Pump {
                input,
                segmenter,
                window: Vec::with_capacity(VAD_WINDOW_SAMPLES),
                base_offset_ms,
                kept,
                tx,
            };
            pump.run(&control);
        })
        .map_err(|error| crate::error::CaptureError::Device {
            device: "pump".into(),
            message: format!("spawning capture pump thread: {error}"),
        })?)
}
