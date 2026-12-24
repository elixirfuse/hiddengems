//! The crash-safe session manager (AUD-6): [`RecordingSession`] binds one or more
//! capture channels (microphone + loopback — the A1 mux seam) to a single event and
//! drives them pump -> ASR -> store:
//!
//! * **Incremental persistence**: every closed segment is diarized (AUD-4),
//!   transcribed, and committed to the AUD-5 store before the next one is processed.
//!   One WAL transaction covers the segment, the running transcript (rewritten in
//!   place) and the savings ledger, so they never disagree. A crash loses the open
//!   segment. With [`SessionConfig::keep_audio_in`], closed ones that still wait for
//!   transcription are on disk for [`recover`](crate::session::recover); without it they
//!   are lost too, and with a backend slower than real time that can be many.
//! * **Resume**: a session bound to an existing `event_id` continues that event, so a
//!   meeting with a break in it stays one meeting.
//!   All channels continue from the latest stored `end_ms` of any of them, so segment
//!   bounds stay on one event timeline and the channels stay in step. Resuming clears
//!   `ended_at`: the event is unfinished again until this run ends. `run()` errors
//!   leave the event un-finalized (open), which is exactly the resume state;
//!   `RecordingSession::resume` refuses a nonexistent event and `start` refuses an
//!   existing one.
//! * **Slow transcription** never holds up capture: closed segments queue in memory and
//!   nothing is dropped (`session::pump`).
//! * **A locked index** (another `hgem` writing) is waited out within
//!   [`SessionConfig::busy_retry`]; any other store error ends the session.
//! * **Clocks**: wall time comes from the injectable [`Clock`] (spec-20 ms epoch);
//!   audio timing stays sample-derived, so tests are deterministic.
//! * **Blocking work**: capture pulls, VAD and the optional embedding forward pass
//!   run on dedicated threads; store writes and embedding run through
//!   `spawn_blocking` — async workers never block on native calls or I/O.
//!
//! The CLI prints [`PAUSE_RESUME_HINT`] on pause and [`MEETING_ENDED_HINT`] on stop.

mod config;
pub(super) mod process;

pub use config::{
    BUSY_RETRY, Clock, FixedClock, MEETING_ENDED_HINT, PAUSE_RESUME_HINT, STOP_PATIENCE,
    SessionConfig, SessionSummary, SystemClock,
};

use config::validate_inputs;
use hiddengems_core::store::{EventRow, Store, retry_busy};
use process::spawn_blocking;
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::asr::AsrProvider;
use crate::error::Error;
use crate::session::kept::KeptAudio;
use crate::session::progress::Progress;
use crate::session::pump::{self, ChannelInput, Control, PumpEvent};

/// A running recording. Owns the pump threads; [`RecordingSession::run`] consumes it
/// and drives persistence until every channel ends. Dropping the `run` future
/// mid-flight is the crash path: the receiver disappears, the pumps' sends
/// fail, and every already-persisted segment stays in the WAL store.
pub struct RecordingSession {
    config: SessionConfig,
    store: Arc<Store>,
    asr: Arc<dyn AsrProvider>,
    started_at: i64,
    /// The stored transcript snapshot on resume (the accumulator continues it).
    transcript_base: String,
    control: Arc<Control>,
    progress: Arc<Progress>,
    /// A server failed after the recording was stopped, so the rest waits on disk.
    leave_rest: bool,
    kept: Option<Arc<KeptAudio>>,
    rx: mpsc::UnboundedReceiver<PumpEvent>,
    /// The pump threads with their channel labels, joined when the queue closes.
    pumps: Vec<(&'static str, std::thread::JoinHandle<()>)>,
}

impl RecordingSession {
    /// Starts a new event. Errors when the event already exists (use
    /// [`RecordingSession::resume`]).
    pub fn start(
        config: SessionConfig,
        store: Arc<Store>,
        asr: Arc<dyn AsrProvider>,
        inputs: Vec<ChannelInput>,
    ) -> Result<Self, Error> {
        config.validate()?;
        validate_inputs(&inputs)?;
        let budget = config.busy_retry;
        if retry_busy(budget, || store.event(&config.event_id))?.is_some() {
            return Err(Error::config(
                "audio.session",
                format!(
                    "event `{}` already exists; use RecordingSession::resume to continue it",
                    config.event_id
                ),
            ));
        }
        // Before the event is stored, or a folder that cannot be made leaves an empty one.
        let kept = keep_audio(&config)?;
        let started_at = config.clock.now_ms();
        retry_busy(budget, || {
            store.upsert_event(&EventRow {
                event_id: config.event_id.clone(),
                name: config.event_name.clone(),
                started_at,
                ended_at: None,
                attendees: Vec::new(),
            })
        })?;
        Self::open(
            config,
            store,
            asr,
            inputs,
            kept,
            started_at,
            0,
            String::new(),
        )
    }

    /// Resumes a crash-interrupted or stopped session on the same `event_id`: the
    /// original `started_at` anchors the timeline and every channel continues after the
    /// stored segments (one base offset, the latest `end_ms`: the devices restart
    /// together, whichever of them spoke last).
    pub fn resume(
        config: SessionConfig,
        store: Arc<Store>,
        asr: Arc<dyn AsrProvider>,
        inputs: Vec<ChannelInput>,
    ) -> Result<Self, Error> {
        config.validate()?;
        validate_inputs(&inputs)?;
        let budget = config.busy_retry;
        let event = retry_busy(budget, || store.event(&config.event_id))?.ok_or_else(|| {
            Error::config(
                "audio.session",
                format!(
                    "event `{}` does not exist; start a session first",
                    config.event_id
                ),
            )
        })?;
        let started_at = event.started_at;
        // First, as it locks the meeting. A piece that `recover` moves from the disk to the
        // store between the two reads would be in neither, and its time be given out again.
        let kept = keep_audio(&config)?;
        let segments = retry_busy(budget, || store.segments_of(&config.event_id))?;
        let waiting = kept.as_ref().map(|kept| kept.pieces()).transpose()?;
        let base_offset = segments
            .iter()
            .map(|row| row.end_ms.max(0) as u64)
            .chain(waiting.iter().flatten().map(|piece| piece.end_ms))
            .max()
            .unwrap_or(0);
        // The transcript accumulator continues the stored snapshot.
        let transcript_base = retry_busy(budget, || store.transcripts_of(&config.event_id))?
            .pop()
            .map(|row| row.transcript)
            .unwrap_or_default();
        // Only an open event tells a later reader that this run did not finish.
        retry_busy(budget, || store.reopen_event(&config.event_id))?;
        Self::open(
            config,
            store,
            asr,
            inputs,
            kept,
            started_at,
            base_offset,
            transcript_base,
        )
    }

    #[allow(clippy::too_many_arguments)] // Two callers, both above.
    fn open(
        config: SessionConfig,
        store: Arc<Store>,
        asr: Arc<dyn AsrProvider>,
        inputs: Vec<ChannelInput>,
        kept: Option<Arc<KeptAudio>>,
        started_at: i64,
        base_offset: u64,
        transcript_base: String,
    ) -> Result<Self, Error> {
        let control = Arc::new(Control::new());
        let (tx, rx) = mpsc::unbounded_channel();
        let mut pumps = Vec::with_capacity(inputs.len());
        for input in inputs {
            let label = input.source.channel().label();
            let handle = pump::spawn(
                input,
                config.vad_config.clone(),
                base_offset,
                kept.clone(),
                tx.clone(),
                Arc::clone(&control),
            )?;
            pumps.push((label, handle));
        }
        Ok(Self {
            config,
            store,
            asr,
            started_at,
            transcript_base,
            control,
            progress: Arc::default(),
            leave_rest: false,
            kept,
            rx,
            pumps,
        })
    }

    /// The pause/resume/stop control (the A3 CLI drives it from user input).
    pub fn control(&self) -> Arc<Control> {
        Arc::clone(&self.control)
    }

    /// Says while it runs whether speech is being written down.
    pub fn progress(&self) -> Arc<Progress> {
        Arc::clone(&self.progress)
    }

    /// The event's wall-clock start (ms epoch).
    pub fn started_at(&self) -> i64 {
        self.started_at
    }

    /// Drives the session until every channel ends (stream exhausted or stopped),
    /// then finalizes the event. ASR, diarizer and device errors go on the summary
    /// and the session keeps going (crash-safety bias); store errors abort, leaving
    /// the event open for [`RecordingSession::resume`].
    pub async fn run(mut self) -> Result<SessionSummary, Error> {
        let mut summary = SessionSummary {
            event_id: self.config.event_id.clone(),
            started_at: self.started_at,
            ended_at: 0,
            segments_persisted: 0,
            transcript: std::mem::take(&mut self.transcript_base),
            audio_ms: 0,
            channels_ended: 0,
            segments_waiting: 0,
            errors: Vec::new(),
        };
        while let Some(event) = self.rx.recv().await {
            match event {
                PumpEvent::Segment(segment, complete_since) => {
                    self.progress.begin(complete_since);
                    self.process_segment(segment, &mut summary).await?;
                }
                PumpEvent::Ended { .. } => summary.channels_ended += 1,
                PumpEvent::Failed { channel, message } => {
                    summary.errors.push(format!("{channel}: {message}"));
                    summary.channels_ended += 1;
                }
            }
            // With more in the queue, the delay goes on without a gap.
            if self.rx.is_empty() {
                self.progress.caught_up();
            }
        }
        // The queue is closed, so every pump is done. One that panicked never said so.
        for (channel, handle) in std::mem::take(&mut self.pumps) {
            if let Err(panic) = spawn_blocking("pump join", move || handle.join()).await? {
                let message = panic
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("unknown panic");
                summary
                    .errors
                    .push(format!("{channel}: capture thread panicked: {message}"));
                summary.channels_ended += 1;
            }
        }
        // The wall clock may have been set back meanwhile; an event cannot end before
        // it started (schema CHECK).
        let ended_at = self.config.clock.now_ms().max(self.started_at);
        let store = Arc::clone(&self.store);
        let event_id = self.config.event_id.clone();
        let budget = self.config.busy_retry;
        spawn_blocking("event finalize", move || {
            retry_busy(budget, || store.finalize_event(&event_id, ended_at))
        })
        .await??;
        summary.ended_at = ended_at;
        Ok(summary)
    }
}

/// The folder of this meeting, if audio is to be kept.
fn keep_audio(config: &SessionConfig) -> Result<Option<Arc<KeptAudio>>, Error> {
    let Some(root) = &config.keep_audio_in else {
        return Ok(None);
    };
    match KeptAudio::open(root, &config.event_id)? {
        Some(kept) => Ok(Some(Arc::new(kept))),
        None => Err(Error::config(
            "audio.session",
            format!("event `{}` is being recorded already", config.event_id),
        )),
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        // Ask the pumps to wind down; they also exit on their own when the receiver
        // (moved into `run`) is gone.
        self.control.stop();
    }
}

#[cfg(test)]
mod tests;
