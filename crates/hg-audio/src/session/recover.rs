//! Transcribes what an earlier run recorded and did not get to: see [`super::kept`].

use std::path::Path;
use std::sync::Arc;

use hiddengems_core::store::{SegmentRow, Store, retry_busy};

use super::BUSY_RETRY;
use super::kept::{KeptAudio, Piece};
use super::manager::process::{append, mean_confidence, spawn_blocking, spoken, timed_words};
use crate::asr::{AsrProvider, Word};
use crate::error::{Error, Result};

/// Audio that ended the program this often while a local model transcribed it is given up.
/// Otherwise the app could never be opened again. A server cannot do that: a program that
/// ends meanwhile was closed by someone who did not want to wait.
const MAX_TRIES: u32 = 3;

/// What [`recover`] did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recovered {
    /// Segments added to the transcript that have words.
    pub with_words: usize,
    /// Segments that failed again. Their audio is still there.
    pub waiting: usize,
    /// Why they failed.
    pub errors: Vec<String>,
}

/// Transcribes the kept audio of `event_id` in `root` and puts it at its place in the
/// transcript. Does nothing while the meeting is being recorded or recovered elsewhere, and
/// deletes the audio of a meeting that no longer exists.
///
/// `keep_for_speakers` as in [`SessionConfig`](super::SessionConfig).
///
/// Asks `go_on` before each segment, about every 30 s of speech; the rest stays for the
/// next time.
pub async fn recover(
    store: &Arc<Store>,
    asr: &dyn AsrProvider,
    root: &Path,
    event_id: &str,
    lang_hint: Option<&str>,
    keep_for_speakers: bool,
    go_on: impl Fn() -> bool,
) -> Result<Recovered> {
    let mut recovered = Recovered::default();
    let (root, id) = (root.to_owned(), event_id.to_owned());
    let kept = spawn_blocking("audio folder", move || KeptAudio::open(&root, &id)).await??;
    let Some(kept) = kept.map(Arc::new) else {
        return Ok(recovered);
    };
    let (db, audio, id) = (Arc::clone(store), Arc::clone(&kept), event_id.to_owned());
    let (started_at, pieces) = spawn_blocking("audio list", move || -> Result<_> {
        let event = retry_busy(BUSY_RETRY, || db.event(&id))?;
        let pieces = audio.pieces()?;
        if event.is_none() {
            pieces.iter().for_each(|piece| audio.remove(piece));
        }
        // Kept for the speakers of a meeting that is gone, or before that was turned off.
        if event.is_none() || !keep_for_speakers {
            audio.discard_transcribed()?;
        }
        Ok((event.map(|event| event.started_at), pieces))
    })
    .await??;
    let Some(started_at) = started_at else {
        return Ok(recovered);
    };

    let local = asr.is_local();
    for piece in pieces {
        if !go_on() {
            break;
        }
        let (db, audio, id) = (Arc::clone(store), Arc::clone(&kept), event_id.to_owned());
        let next = spawn_blocking("audio read", move || {
            begin(&db, &audio, &id, started_at, piece, local)
        });
        let Some((piece, segment)) = next.await?? else {
            continue;
        };
        let heard = asr
            .transcribe(&segment.pcm, segment.sample_rate, lang_hint)
            .await;
        let (db, audio) = (Arc::clone(store), Arc::clone(&kept));
        match heard {
            Ok(heard) => {
                let row = SegmentRow {
                    text: spoken(&heard),
                    confidence: mean_confidence(&heard),
                    ..row(event_id, &piece)?
                };
                recovered.with_words += usize::from(!row.text.is_empty());
                let words = keep_for_speakers.then(|| timed_words(&heard));
                let saved = asr.is_local().then(|| segment.duration_ms());
                spawn_blocking("store write", move || {
                    insert(&db, &audio, started_at, &piece, row, saved, words)
                })
                .await??;
            }
            Err(error) => {
                recovered.waiting += 1;
                recovered.errors.push(format!("asr: {error}"));
                if local {
                    // It came back, so it was not a crash.
                    spawn_blocking("audio rename", move || {
                        audio.set_tries(&piece, piece.tries - 1)
                    })
                    .await??;
                }
            }
        }
    }
    Ok(recovered)
}

/// The audio of `piece`, noted as being tried if `local`. `None` if there is nothing to transcribe.
fn begin(
    store: &Store,
    kept: &KeptAudio,
    event_id: &str,
    started_at: i64,
    piece: Piece,
    local: bool,
) -> Result<Option<(Piece, crate::segmenter::AudioSegment)>> {
    let empty = row(event_id, &piece)?;
    // The program ended between storing the text and deleting the audio.
    let has_text = retry_busy(BUSY_RETRY, || store.segments_of(event_id))?
        .iter()
        .any(|row| {
            (row.start_ms, row.end_ms) == (empty.start_ms, empty.end_ms)
                && row.channel == empty.channel
        });
    if has_text {
        kept.remove(&piece);
        return Ok(None);
    }
    if local && piece.tries >= MAX_TRIES {
        tracing::error!(
            event_id,
            "gave up on audio that ended the program each time"
        );
        insert(store, kept, started_at, &piece, empty, None, None)?;
        return Ok(None);
    }
    match kept.read(&piece) {
        Ok(segment) if local => Ok(Some((kept.set_tries(&piece, piece.tries + 1)?, segment))),
        Ok(segment) => Ok(Some((piece, segment))),
        Err(error) => {
            // Complete files only get their name when they are written, so this is a damaged
            // disk or a power cut, and will not get better.
            tracing::error!(event_id, "kept audio cannot be read: {error}");
            kept.remove(&piece);
            Ok(None)
        }
    }
}

fn row(event_id: &str, piece: &Piece) -> Result<SegmentRow> {
    let ms = |value: u64| {
        i64::try_from(value)
            .map_err(|_| Error::config("audio.session", "segment bounds out of range"))
    };
    Ok(SegmentRow {
        id: None,
        event_id: event_id.to_owned(),
        channel: piece.channel.label().to_owned(),
        start_ms: ms(piece.start_ms)?,
        end_ms: ms(piece.end_ms)?,
        text: String::new(),
        speaker: piece.channel.label().to_owned(),
        confidence: None,
    })
}

/// Stores the text and then deletes the audio. Later segments may have their text already,
/// so the running transcript is put together again in the order of the meeting.
fn insert(
    store: &Store,
    kept: &KeptAudio,
    started_at: i64,
    piece: &Piece,
    row: SegmentRow,
    saved: Option<u64>,
    words: Option<Vec<Word>>,
) -> Result<()> {
    let mut rows = retry_busy(BUSY_RETRY, || store.segments_of(&row.event_id))?;
    rows.push(row.clone());
    rows.sort_by_key(|row| row.start_ms);
    let texts: Vec<&str> = rows
        .iter()
        .map(|row| row.text.as_str())
        .filter(|text| !text.is_empty())
        .collect();
    let transcript = (!row.text.is_empty()).then(|| texts.join(" "));
    append(
        store,
        BUSY_RETRY,
        &row,
        started_at,
        transcript.as_deref(),
        saved,
    )?;
    kept.finish(piece, words.as_deref());
    Ok(())
}
