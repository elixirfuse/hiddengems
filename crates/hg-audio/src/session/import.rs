//! Making a meeting out of a sound file (AUD-10).
//!
//! The speech is cut out of the file and kept like that of a recording that was interrupted
//! before it had any text, so [`super::recover`] writes it down, and a second attempt goes on
//! where the first one ended. The file is read piece by piece: a day of sound takes no more
//! memory than a minute.

use std::path::Path;

use hiddengems_core::config::VadConfig;
use hiddengems_core::store::{EventRow, Store, retry_busy};

use super::BUSY_RETRY;
use super::kept::{KeptAudio, discard_audio};
use crate::capture::resample::RateConverter;
use crate::capture::{Channel, TARGET_SAMPLE_RATE};
use crate::error::{Error, Result};
use crate::segmenter::{SegmentEvent, Segmenter};
use crate::vad::{VAD_WINDOW_SAMPLES, VadEngine};
use crate::wav::WavFile;

/// The meeting that a sound file becomes.
#[derive(Clone, Copy, Debug)]
pub struct NewMeeting<'a> {
    /// ASCII letters, digits, `-` and `_`.
    pub event_id: &'a str,
    pub name: &'a str,
    /// ms epoch.
    pub ended_at: i64,
}

/// Keeps the speech of the WAV file at `path` in `root` and stores the meeting. Nobody in it
/// counts as the user, who may not even have been there.
///
/// The meeting comes last. A file that cannot be read, or a program that ends too early, leaves
/// only speech without a meeting, which the next [`super::recover`] deletes.
pub fn import_wav(
    store: &Store,
    root: &Path,
    path: &Path,
    meeting: NewMeeting<'_>,
    vad: &mut dyn VadEngine,
    vad_config: &VadConfig,
) -> Result<()> {
    let mut file = WavFile::open(path)?;
    let Some(kept) = KeptAudio::open(root, meeting.event_id)? else {
        let message = "this file is being written down by another program";
        return Err(Error::config("audio.session", message));
    };
    let duration_ms = match keep_speech(&mut file, &kept, vad, vad_config) {
        Ok(duration_ms) => duration_ms,
        Err(error) => {
            // Half of a file is of no use, and the next attempt begins at the start.
            drop(kept);
            discard_audio(root, meeting.event_id)?;
            return Err(error);
        }
    };
    retry_busy(BUSY_RETRY, || {
        store.upsert_event(&EventRow {
            event_id: meeting.event_id.to_owned(),
            name: meeting.name.to_owned(),
            started_at: meeting.ended_at - duration_ms as i64,
            ended_at: Some(meeting.ended_at),
            attendees: Vec::new(),
        })
    })?;
    Ok(())
}

/// Returns the length of the file in ms.
fn keep_speech(
    file: &mut WavFile,
    kept: &KeptAudio,
    vad: &mut dyn VadEngine,
    vad_config: &VadConfig,
) -> Result<u64> {
    // From an attempt that never got to its end.
    kept.pieces()?.iter().for_each(|piece| kept.remove(piece));
    let mut converter = RateConverter::new(file.sample_rate())?;
    let mut segmenter = Segmenter::from_config(Channel::Remote, TARGET_SAMPLE_RATE, vad_config);
    let keep = |events: Vec<SegmentEvent>| {
        events.into_iter().try_for_each(|event| match event {
            SegmentEvent::Closed(segment) => kept.keep(&segment),
            SegmentEvent::Started { .. } => Ok(()),
        })
    };
    let (mut waiting, mut heard) = (Vec::new(), 0u64);
    loop {
        // About a second.
        let samples = file.read(file.sample_rate() as usize)?;
        let last = samples.is_empty();
        waiting.extend(match last {
            false => converter.push(&samples)?,
            true => converter.flush()?,
        });
        let (windows, rest) = waiting.as_chunks::<VAD_WINDOW_SAMPLES>();
        for window in windows {
            keep(segmenter.push(vad.probability(window)?, window))?;
            heard += window.len() as u64;
        }
        waiting = rest.to_vec();
        if last {
            break;
        }
    }
    let real = waiting.len();
    if real > 0 {
        waiting.resize(VAD_WINDOW_SAMPLES, 0.0);
        keep(segmenter.push(vad.probability(&waiting)?, &waiting[..real]))?;
        heard += real as u64;
    }
    keep(segmenter.flush())?;
    Ok(heard * 1000 / u64::from(TARGET_SAMPLE_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vad::FakeVad;
    use crate::wav::write_wav;

    const MEETING: NewMeeting<'_> = NewMeeting {
        event_id: "audio-1",
        name: "Interview",
        ended_at: 1_000_000,
    };

    #[test]
    fn a_file_becomes_a_meeting_whose_speech_waits_for_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let (root, path) = (dir.path().join("audio"), dir.path().join("a.wav"));
        // 100 windows at twice the rate, with speech in windows 10 to 29.
        write_wav(&path, 32_000, &vec![0.25; 100 * 1_024]).unwrap();
        let script = [vec![0.05; 10], vec![0.9; 20], vec![0.05; 70]].concat();
        let store = Store::open_in_memory().unwrap();
        let mut vad = FakeVad::scripted(script);
        let config = VadConfig::default();
        import_wav(&store, &root, &path, MEETING, &mut vad, &config).unwrap();

        let event = store.event("audio-1").unwrap().unwrap();
        assert_eq!(
            (&*event.name, event.ended_at),
            ("Interview", Some(1_000_000))
        );
        assert_eq!(event.started_at, 1_000_000 - 3_200);
        let kept = KeptAudio::open(&root, "audio-1").unwrap().unwrap();
        let pieces = kept.pieces().unwrap();
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].channel, Channel::Remote);
        assert_eq!((pieces[0].start_ms, pieces[0].end_ms), (120, 960));
    }

    #[test]
    fn a_file_that_ends_too_early_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let (root, path) = (dir.path().join("audio"), dir.path().join("a.wav"));
        write_wav(&path, 16_000, &vec![0.25; 64_000]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        let store = Store::open_in_memory().unwrap();
        // It closes a segment before the end of the file.
        let mut vad = FakeVad::scripted([vec![0.9; 20], vec![0.05; 70]].concat());
        let config = VadConfig::default();
        import_wav(&store, &root, &path, MEETING, &mut vad, &config).unwrap_err();
        assert_eq!(store.event("audio-1").unwrap(), None);
        assert!(!root.join("audio-1").exists());
    }
}
