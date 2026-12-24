//! The pass with scripted models. A voice is a constant tone: its fingerprint says which.

use hiddengems_core::store::EventRow;

use super::*;
use crate::asr::Word;
use crate::segmenter::AudioSegment;
use crate::session::meetings_with_audio;

/// Finds the turns it is told, and takes the loudness of audio for the voice.
struct Script(Vec<Turn>);

impl Models for Script {
    fn turns(&mut self, _: &[f32]) -> Result<Vec<Turn>> {
        Ok(self.0.clone())
    }
    fn fingerprint(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        let mean = samples.iter().sum::<f32>() / samples.len() as f32;
        let mut print = vec![0.0; 256];
        print[(mean * 10.0).round() as usize] = 1.0;
        Ok(print)
    }
    fn fingerprint_id(&self) -> String {
        "test/voice@256".into()
    }
}

struct Meeting {
    dir: tempfile::TempDir,
    store: Store,
}

impl Meeting {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Store::open_in_memory().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("audio")
    }

    fn samples(&self) -> PathBuf {
        self.dir.path().join(SAMPLES_DIR)
    }

    /// One second of voice `level` for each word, as a session stores it.
    fn says(&self, event: &str, channel: Channel, start_ms: u64, level: f32, text: &str) {
        self.store
            .upsert_event(&EventRow {
                event_id: event.into(),
                name: "Call".into(),
                started_at: 1,
                ended_at: None,
                attendees: Vec::new(),
            })
            .unwrap();
        let words: Vec<Word> = (0..)
            .zip(text.split(' '))
            .map(|(n, text)| Word {
                text: text.into(),
                start_ms: n * 1_000 + 100,
                end_ms: n * 1_000 + 900,
            })
            .collect();
        let segment = AudioSegment {
            channel,
            start_ms,
            end_ms: start_ms + words.len() as u64 * 1_000,
            sample_rate: TARGET_SAMPLE_RATE,
            pcm: vec![level; words.len() * 16_000],
        };
        self.store
            .insert_segment(&SegmentRow {
                id: None,
                event_id: event.into(),
                channel: channel.label().into(),
                start_ms: segment.start_ms as i64,
                end_ms: segment.end_ms as i64,
                text: text.into(),
                speaker: channel.label().into(),
                confidence: None,
            })
            .unwrap();
        let kept = KeptAudio::open(&self.root(), event).unwrap().unwrap();
        kept.keep(&segment).unwrap();
        kept.stored(&segment, Some(&words));
    }

    fn identify(&self, event: &str, turns: &[(usize, u64, u64)], remember: bool) -> usize {
        let turns = turns.iter().map(|&(voice, start_ms, end_ms)| Turn {
            voice,
            start_ms,
            end_ms,
        });
        let samples = self.samples();
        let memory = if remember {
            Memory::Voices { samples: &samples }
        } else {
            Memory::ThisMeeting
        };
        let mut models = Script(turns.collect());
        identify(&self.store, &mut models, &self.root(), event, memory)
            .unwrap()
            .map_or(0, |found| found.speakers)
    }

    fn lines(&self, event: &str) -> Vec<(String, String)> {
        let lines = self.store.segments_of(event).unwrap();
        lines.into_iter().map(|l| (l.speaker, l.text)).collect()
    }
}

fn line(speaker: &str, text: &str) -> (String, String) {
    (speaker.into(), text.into())
}

/// You and two others, ten minutes in, with an echo in the microphone.
fn call(meeting: &Meeting, event: &str, remember: bool) -> usize {
    let at = 600_000;
    meeting.says(event, Channel::Microphone, at, 0.1, "is it done or not yet");
    meeting.says(
        event,
        Channel::Remote,
        at + 6_000,
        0.2,
        "it is done since last week",
    );
    meeting.says(
        event,
        Channel::Microphone,
        at + 6_000,
        0.2,
        "it is done since last week",
    );
    meeting.says(
        event,
        Channel::Remote,
        at + 12_000,
        0.3,
        "no it is not done yet",
    );
    // The silence before the first word shrinks to a second.
    let turns = [(0, 1_000, 7_000), (1, 7_000, 13_000), (2, 13_000, 19_000)];
    meeting.identify(event, &turns, remember)
}

#[test]
fn a_call_gets_you_and_the_others_without_the_echo() {
    let meeting = Meeting::new();
    assert_eq!(call(&meeting, "m1", false), 3);
    assert_eq!(
        meeting.lines("m1"),
        [
            line(YOU, "is it done or not yet"),
            line("Speaker 1", "it is done since last week"),
            line("Speaker 2", "no it is not done yet"),
        ]
    );
    let rows = meeting.store.segments_of("m1").unwrap();
    assert_eq!((rows[1].start_ms, rows[1].end_ms), (606_100, 611_900));
    // Nothing about a voice is stored without permission, and the audio is gone.
    assert!(meeting.store.speaker_profiles().unwrap().is_empty());
    assert!(!meeting.samples().exists());
    assert!(!meeting.root().join("m1").exists());
}

#[test]
fn a_voice_is_recognized_in_the_next_meeting() {
    let meeting = Meeting::new();
    call(&meeting, "m1", true);
    let profiles = meeting.store.speaker_profiles().unwrap();
    assert_eq!(profiles.len(), 3);
    let first = meeting.store.speakers_of("m1").unwrap();
    let ana = first.iter().find(|s| s.speaker == "Speaker 1").unwrap();
    let ana = ana.profile_id.clone().unwrap();
    // A few seconds to listen to, of the others only.
    assert!(sample_path(&meeting.samples(), &ana).exists());
    assert!(!sample_path(&meeting.samples(), YOU_ID).exists());
    meeting.store.rename_speaker(&ana, "Ana").unwrap();

    // One microphone in a room: Ana, you, and someone new.
    meeting.says(
        "m2",
        Channel::Microphone,
        0,
        0.2,
        "we met before I think so",
    );
    meeting.says(
        "m2",
        Channel::Microphone,
        6_000,
        0.1,
        "yes we did I am sure",
    );
    meeting.says(
        "m2",
        Channel::Microphone,
        12_000,
        0.5,
        "I do not know you two",
    );
    let turns = [(0, 0, 6_000), (1, 6_000, 12_000), (2, 12_000, 18_000)];
    assert_eq!(meeting.identify("m2", &turns, true), 3);
    let names = meeting.store.speaker_names("m2").unwrap();
    assert_eq!(names["Speaker 1"], "Ana");
    assert_eq!(names[YOU], YOU);
    assert_eq!(meeting.store.speaker_profiles().unwrap().len(), 4);
    assert_eq!(meeting.lines("m2")[1].0, YOU);
}

#[test]
fn a_voice_that_says_little_gets_no_fingerprint() {
    let meeting = Meeting::new();
    meeting.says("m1", Channel::Microphone, 0, 0.1, "hello there");
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], true), 1);
    assert!(meeting.store.speaker_profiles().unwrap().is_empty());
    // One microphone and an unknown voice: it could be anyone.
    assert_eq!(meeting.lines("m1"), [line("Speaker 1", "hello there")]);
}

#[test]
fn it_waits_for_speech_without_text() {
    let meeting = Meeting::new();
    meeting.says("m1", Channel::Microphone, 0, 0.1, "hello there");
    let kept = KeptAudio::open(&meeting.root(), "m1").unwrap().unwrap();
    let waiting = AudioSegment {
        channel: Channel::Microphone,
        start_ms: 5_000,
        end_ms: 6_000,
        sample_rate: TARGET_SAMPLE_RATE,
        pcm: vec![0.1; 16_000],
    };
    kept.keep(&waiting).unwrap();
    // The meeting is still open.
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], false), 0);
    drop(kept);
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], false), 0);
    assert_eq!(meeting.lines("m1"), [line("Microphone", "hello there")]);
    assert_eq!(meetings_with_audio(&meeting.root()).unwrap(), ["m1"]);
    let kept = KeptAudio::open(&meeting.root(), "m1").unwrap().unwrap();
    kept.stored(&waiting, None);
    drop(kept);
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], false), 1);
}

#[test]
fn it_gives_up_on_a_meeting_that_fails_each_time() {
    struct Broken;
    impl Models for Broken {
        fn turns(&mut self, _: &[f32]) -> Result<Vec<Turn>> {
            Err(crate::error::DiarizeError::Runtime("broken".into()).into())
        }
        fn fingerprint(&mut self, _: &[f32]) -> Result<Vec<f32>> {
            unreachable!()
        }
        fn fingerprint_id(&self) -> String {
            unreachable!()
        }
    }
    let meeting = Meeting::new();
    meeting.says("m1", Channel::Microphone, 0, 0.1, "hello there");
    let once = || {
        let memory = Memory::ThisMeeting;
        identify(&meeting.store, &mut Broken, &meeting.root(), "m1", memory)
    };
    for _ in 0..MAX_ATTEMPTS {
        assert!(once().is_err());
        assert!(meeting.root().join("m1").exists());
    }
    assert_eq!(once().unwrap(), None);
    assert!(!meeting.root().join("m1").exists());
    assert_eq!(meeting.lines("m1"), [line("Microphone", "hello there")]);
}

/// The program ended, or a file could not be deleted, after the audio was gone.
#[test]
fn it_finishes_an_interrupted_clean_up() {
    let meeting = Meeting::new();
    meeting.says("m1", Channel::Microphone, 0, 0.1, "hello there");
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], false), 1);
    let folder = meeting.root().join("m1");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("0000000000-0000002000-Microphone-done.json"),
        "[]",
    )
    .unwrap();
    std::fs::write(folder.join("attempts"), "1").unwrap();
    assert_eq!(meeting.identify("m1", &[], false), 0);
    assert!(!folder.exists(), "no words are left on disk");
    assert_eq!(meeting.lines("m1"), [line("Speaker 1", "hello there")]);
}

#[test]
#[ignore = "waits out the 5 s SQLite lock timeout"]
fn a_long_locked_index_does_not_lose_the_work() {
    let mut meeting = Meeting::new();
    let path = meeting.dir.path().join("index.db");
    meeting.store = Store::open(&path).unwrap();
    meeting.says("m1", Channel::Microphone, 0, 0.1, "hello there");
    let other = Store::open(&path).unwrap();
    let (locked, is_locked) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        other.update_kv("other", |_| {
            locked.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5_500));
        })
    });
    is_locked.recv().unwrap();
    assert_eq!(meeting.identify("m1", &[(0, 0, 2_000)], false), 1);
    writer.join().unwrap().unwrap();
    assert!(!meeting.root().join("m1").exists());
}
