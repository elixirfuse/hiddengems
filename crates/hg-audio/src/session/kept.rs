//! Recorded speech on disk until its text is stored, so that a crash or a failed
//! transcription does not lose it.
//!
//! `<root>/<event_id>/` holds one 16-bit WAV file for each closed segment that has no text
//! yet, readable only by the user. The name says everything the store needs to know:
//! `<start_ms>-<end_ms>-<channel>-<tries>.wav`. A file goes away in the moment after its text
//! is committed, and the folder with its last file.
//!
//! To work out who spoke, the speech of the whole meeting is needed. If that is wanted, a file
//! with text stays as `<start_ms>-<end_ms>-<channel>-done.wav`, with its words and their times
//! in a `.json` of the same name, until [`crate::speakers::identify`] is done. `attempts` in
//! the folder counts how often that was begun.
//!
//! `lock` in the folder is held by whoever records or recovers the meeting. The system
//! releases it when that program ends, however it ends, so a second program never takes a
//! running meeting for an abandoned one.

use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::asr::Word;
use crate::capture::Channel;
use crate::error::{Error, Result};
use crate::segmenter::AudioSegment;
use crate::wav::{encode_wav_bytes, read_wav};

const LOCK: &str = "lock";
const PIECE: &str = "wav";
const WORDS: &str = "json";
const ATTEMPTS: &str = "attempts";
const DONE: &str = "done";
/// A file being written. What a crash leaves of it cannot be read, so it is removed.
const PARTIAL: &str = "part";

/// The kept audio of one meeting, locked for this program.
pub(crate) struct KeptAudio {
    dir: PathBuf,
    lock: Option<File>,
}

/// One segment on disk.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Piece {
    pub channel: Channel,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Attempts to transcribe it after a crash that never came to an end.
    pub tries: u32,
    /// Its text is stored.
    pub done: bool,
}

impl Piece {
    fn of(segment: &AudioSegment) -> Self {
        Self {
            channel: segment.channel,
            start_ms: segment.start_ms,
            end_ms: segment.end_ms,
            tries: 0,
            done: false,
        }
    }

    /// The zeros sort the files by time for a person looking into the folder.
    fn file_name(&self) -> String {
        let state = if self.done {
            DONE.to_owned()
        } else {
            self.tries.to_string()
        };
        format!(
            "{:010}-{:010}-{}-{state}.{PIECE}",
            self.start_ms,
            self.end_ms,
            self.channel.label(),
        )
    }

    fn parse(name: &str) -> Option<Self> {
        let mut parts = name.strip_suffix(PIECE)?.strip_suffix('.')?.split('-');
        let (start, end) = (parts.next()?, parts.next()?);
        let (channel, state) = (parts.next()?, parts.next()?);
        let done = state == DONE;
        let channel = [Channel::Microphone, Channel::Remote]
            .into_iter()
            .find(|known| known.label() == channel)?;
        let piece = Self {
            channel,
            start_ms: start.parse().ok()?,
            end_ms: end.parse().ok()?,
            tries: if done { 0 } else { state.parse().ok()? },
            done,
        };
        (parts.next().is_none() && piece.start_ms <= piece.end_ms).then_some(piece)
    }
}

/// The meetings in `root` with audio that has no text yet, or that are being recorded.
pub fn meetings_with_audio(root: &Path) -> Result<Vec<String>> {
    let mut meetings = Vec::new();
    for entry in entries(root)? {
        if entry.file_type()?.is_dir()
            && let Ok(name) = entry.file_name().into_string()
            && check_name(&name).is_ok()
        {
            meetings.push(name);
        }
    }
    meetings.sort();
    Ok(meetings)
}

/// Deletes the audio of a meeting that is itself being deleted.
pub fn discard_audio(root: &Path, event_id: &str) -> Result<()> {
    check_name(event_id)?;
    ignore_missing(fs::remove_dir_all(root.join(event_id)))
}

impl KeptAudio {
    /// The folder of a meeting, made if necessary. `None` while another recording or
    /// recovery has it.
    pub fn open(root: &Path, event_id: &str) -> Result<Option<Self>> {
        check_name(event_id)?;
        let dir = root.join(event_id);
        create_private_dir(&dir)?;
        let lock = private_file().open(dir.join(LOCK))?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => return Ok(None),
            // A file system without locks: only a second program at the same time is a risk.
            Err(TryLockError::Error(error)) => tracing::warn!("no lock on {dir:?}: {error}"),
            Ok(()) => {}
        }
        for entry in entries(&dir)? {
            if entry.path().extension().is_some_and(|ext| ext == PARTIAL) {
                ignore_missing(fs::remove_file(entry.path()))?;
            }
        }
        Ok(Some(Self {
            dir,
            lock: Some(lock),
        }))
    }

    /// Writes one segment. It appears under its name only when it is complete.
    pub fn keep(&self, segment: &AudioSegment) -> Result<()> {
        let bytes = encode_wav_bytes(segment.sample_rate, &segment.pcm)?;
        Ok(write_whole(&self.path(&Piece::of(segment)), &bytes)?)
    }

    pub fn holds(&self, segment: &AudioSegment) -> bool {
        self.path(&Piece::of(segment)).is_file()
    }

    /// The text of a segment is stored, so its audio goes, or stays with `words` until the
    /// speakers are known.
    pub fn stored(&self, segment: &AudioSegment, words: Option<&[Word]>) {
        self.finish(&Piece::of(segment), words);
    }

    /// As [`Self::stored`]. A failure is only reported: recovery finds the text, and removes
    /// the file then.
    pub fn finish(&self, piece: &Piece, words: Option<&[Word]>) {
        if let Some(words) = words {
            let done = Piece {
                done: true,
                ..piece.clone()
            };
            // The words first: audio that is done always has them.
            let kept = serde_json::to_vec(words)
                .map_err(std::io::Error::from)
                .and_then(|words| write_whole(&self.path(&done).with_extension(WORDS), &words))
                .and_then(|()| fs::rename(self.path(piece), self.path(&done)));
            match kept {
                Ok(()) => return,
                Err(error) => tracing::warn!("audio could not be kept for the speakers: {error}"),
            }
        }
        self.remove(piece);
    }

    /// Audio with text, and its words, in the order it was said.
    pub fn transcribed_pieces(&self) -> Result<Vec<(Piece, Vec<Word>)>> {
        let mut found = Vec::new();
        for piece in self.all_pieces()?.into_iter().filter(|piece| piece.done) {
            match fs::read(self.path(&piece).with_extension(WORDS))
                .and_then(|words| Ok(serde_json::from_slice(&words)?))
            {
                Ok(words) => found.push((piece, words)),
                Err(error) => {
                    tracing::warn!("kept words cannot be read: {error}");
                    self.remove(&piece);
                }
            }
        }
        Ok(found)
    }

    /// Notes another attempt at the speakers, where a crash cannot undo it. Returns the count.
    pub fn begin_attempt(&self) -> Result<u32> {
        let path = self.dir.join(ATTEMPTS);
        let before = fs::read_to_string(&path).ok();
        let count = before.and_then(|count| count.parse().ok()).unwrap_or(0u32) + 1;
        write_whole(&path, count.to_string().as_bytes())?;
        Ok(count)
    }

    /// The speakers are known, or will not be. The audio first: words alone say nothing.
    pub fn discard_transcribed(&self) -> Result<()> {
        for piece in self.all_pieces()?.into_iter().filter(|piece| piece.done) {
            ignore_missing(fs::remove_file(self.path(&piece)))?;
        }
        for entry in entries(&self.dir)? {
            if entry.path().extension().is_some_and(|ext| ext == WORDS) {
                ignore_missing(fs::remove_file(entry.path()))?;
            }
        }
        ignore_missing(fs::remove_file(self.dir.join(ATTEMPTS)))
    }

    pub fn remove(&self, piece: &Piece) {
        if let Err(error) = ignore_missing(fs::remove_file(self.path(piece))) {
            tracing::warn!("transcribed audio could not be deleted: {error}");
        }
    }

    /// What has no text yet, in the order it was said.
    pub fn pieces(&self) -> Result<Vec<Piece>> {
        let mut pieces = self.all_pieces()?;
        pieces.retain(|piece| !piece.done);
        Ok(pieces)
    }

    fn all_pieces(&self) -> Result<Vec<Piece>> {
        let mut pieces: Vec<Piece> = entries(&self.dir)?
            .iter()
            .filter_map(|entry| Piece::parse(entry.file_name().to_str()?))
            .collect();
        pieces.sort_by_key(|piece| (piece.start_ms, piece.channel.label()));
        Ok(pieces)
    }

    pub fn read(&self, piece: &Piece) -> Result<AudioSegment> {
        let (sample_rate, pcm) = read_wav(&self.path(piece))?;
        Ok(AudioSegment {
            channel: piece.channel,
            sample_rate,
            start_ms: piece.start_ms,
            end_ms: piece.end_ms,
            pcm,
        })
    }

    /// Notes in the file name how often it was tried, where a crash cannot undo it.
    pub fn set_tries(&self, piece: &Piece, tries: u32) -> Result<Piece> {
        let renamed = Piece {
            tries,
            ..piece.clone()
        };
        fs::rename(self.path(piece), self.path(&renamed))?;
        Ok(renamed)
    }

    fn path(&self, piece: &Piece) -> PathBuf {
        self.dir.join(piece.file_name())
    }
}

impl Drop for KeptAudio {
    fn drop(&mut self) {
        // Closed first: Windows does not remove a folder with an open file.
        drop(self.lock.take());
        if self.all_pieces().is_ok_and(|pieces| pieces.is_empty()) {
            let _ = fs::remove_file(self.dir.join(LOCK));
            // Fails, as it should, if there is a file in it that is not ours.
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

/// Writes audio that only the user can read, and its folder.
pub(crate) fn save_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    Ok(write_whole(path, &encode_wav_bytes(sample_rate, samples)?)?)
}

/// The file appears under its name only when it is complete.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension(PARTIAL);
    let written = private_file()
        .open(&partial)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| fs::rename(&partial, path));
    if written.is_err() {
        // On a full disk, half a file would only take up more room.
        let _ = fs::remove_file(&partial);
    }
    written
}

/// The id becomes a folder name, so it must not lead anywhere else.
pub(super) fn check_name(event_id: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if event_id.is_empty() || event_id.len() > 200 || !event_id.chars().all(plain) {
        return Err(Error::config(
            "audio.session",
            "to keep audio, event_id must be ASCII letters, digits, `-` and `_`",
        ));
    }
    Ok(())
}

fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    match fs::read_dir(dir) {
        Ok(entries) => Ok(entries.collect::<std::io::Result<_>>()?),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn ignore_missing(result: std::io::Result<()>) -> Result<()> {
    match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(dir)?)
}

fn private_file() -> fs::OpenOptions {
    let mut options = File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}
