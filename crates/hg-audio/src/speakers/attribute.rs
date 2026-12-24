//! Which word belongs to which voice.

use super::Turn;
use crate::asr::Word;
use crate::capture::Channel;

/// The model leaves out the pauses within a turn. On 16 AMI meetings, closing those up to a
/// second lowered the error from 27% to 14%.
const PAUSE_MS: u64 = 1_000;
/// A word this far from any turn belongs to nobody we know.
const NEAR_MS: u64 = 2_000;

/// One recorded piece of speech with its words, on the timeline of the turns.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Speech {
    pub channel: Channel,
    pub start_ms: u64,
    pub end_ms: u64,
    pub words: Vec<Word>,
}

/// Words in a row by one voice in one piece.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    /// Index of the piece.
    pub piece: usize,
    pub voice: Option<usize>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Closes short pauses of the same voice. In order of start.
pub(super) fn join_pauses(mut turns: Vec<Turn>) -> Vec<Turn> {
    turns.sort_by_key(|turn| (turn.voice, turn.start_ms));
    let mut joined: Vec<Turn> = Vec::with_capacity(turns.len());
    for turn in turns {
        match joined.last_mut() {
            Some(last) if last.voice == turn.voice && turn.start_ms <= last.end_ms + PAUSE_MS => {
                last.end_ms = last.end_ms.max(turn.end_ms);
            }
            _ => joined.push(turn),
        }
    }
    joined.sort_by_key(|turn| (turn.start_ms, turn.voice));
    joined
}

/// Splits each piece where the voice changes.
///
/// `sides` says for each voice where it is mainly heard. Without headphones the microphone
/// also hears the call, so its words by a voice from the call are dropped as an echo, if the
/// call was recorded at that time.
pub(super) fn lines(pieces: &[Speech], turns: &[Turn], sides: &[Channel]) -> Vec<Line> {
    let heard_on_call = |word: &Word| {
        pieces.iter().any(|piece| {
            piece.channel == Channel::Remote
                && piece.start_ms < word.end_ms + PAUSE_MS
                && word.start_ms < piece.end_ms + PAUSE_MS
        })
    };
    let mut lines: Vec<Line> = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        let mut before = None;
        for word in &piece.words {
            let voice = voice_of(word, turns, sides, piece.channel).or(before);
            before = voice;
            let from_call = voice.is_some_and(|voice| sides[voice] == Channel::Remote);
            if piece.channel == Channel::Microphone && from_call && heard_on_call(word) {
                continue;
            }
            match lines.last_mut() {
                Some(line) if line.piece == index && line.voice == voice => {
                    line.text.push(' ');
                    line.text.push_str(&word.text);
                    line.end_ms = line.end_ms.max(word.end_ms);
                }
                _ => lines.push(Line {
                    piece: index,
                    voice,
                    start_ms: word.start_ms,
                    end_ms: word.end_ms,
                    text: word.text.clone(),
                }),
            }
        }
    }
    lines
}

/// The voice that speaks during the word. When several do, one from the side the word was
/// recorded on, then the one that speaks longest. Else the nearest.
fn voice_of(word: &Word, turns: &[Turn], sides: &[Channel], channel: Channel) -> Option<usize> {
    // A word can have no length.
    let end_ms = word.end_ms.max(word.start_ms + 1);
    let speaking = turns
        .iter()
        .map(|turn| (turn, turn.overlap(word.start_ms, end_ms)))
        .filter(|(_, overlap)| *overlap > 0)
        .max_by_key(|(turn, overlap)| {
            (
                sides[turn.voice] == channel,
                *overlap,
                std::cmp::Reverse(turn.start_ms),
            )
        });
    let nearest = || {
        turns
            .iter()
            .map(|turn| {
                let after = word.start_ms.saturating_sub(turn.end_ms);
                (turn, after.max(turn.start_ms.saturating_sub(end_ms)))
            })
            .filter(|(_, distance)| *distance <= NEAR_MS)
            .min_by_key(|(_, distance)| *distance)
    };
    speaking.or_else(nearest).map(|(turn, _)| turn.voice)
}

/// Stretches of at least `shortest_ms` in which only `voice` speaks, longest first.
pub(super) fn alone(turns: &[Turn], voice: usize, shortest_ms: u64) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for own in turns.iter().filter(|turn| turn.voice == voice) {
        let mut start = own.start_ms;
        let mut others: Vec<&Turn> = turns
            .iter()
            .filter(|turn| turn.voice != voice && turn.overlap(own.start_ms, own.end_ms) > 0)
            .collect();
        others.sort_by_key(|turn| turn.start_ms);
        for other in others {
            found.push((start, other.start_ms));
            start = start.max(other.end_ms);
        }
        found.push((start, own.end_ms));
    }
    found.retain(|(start, end)| *end >= start + shortest_ms.max(1));
    found.sort_by_key(|(start, end)| std::cmp::Reverse(end - start));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use Channel::{Microphone, Remote};

    fn turn(voice: usize, start_ms: u64, end_ms: u64) -> Turn {
        Turn {
            voice,
            start_ms,
            end_ms,
        }
    }

    /// One word each half second.
    fn speech(channel: Channel, start_ms: u64, text: &str) -> Speech {
        let words: Vec<Word> = text
            .split(' ')
            .enumerate()
            .map(|(n, text)| Word {
                text: text.into(),
                start_ms: start_ms + n as u64 * 500,
                end_ms: start_ms + n as u64 * 500 + 400,
            })
            .collect();
        Speech {
            channel,
            start_ms,
            end_ms: words.last().unwrap().end_ms,
            words,
        }
    }

    fn said(lines: &[Line]) -> Vec<(Option<usize>, &str)> {
        lines.iter().map(|l| (l.voice, l.text.as_str())).collect()
    }

    #[test]
    fn a_line_is_split_where_the_voice_changes() {
        let turns = [turn(0, 0, 1_450), turn(1, 1_450, 3_000)];
        let piece = speech(Microphone, 0, "shall we ship? yes on Friday");
        let lines = lines(&[piece], &turns, &[Microphone; 2]);
        assert_eq!(
            said(&lines),
            [(Some(0), "shall we ship?"), (Some(1), "yes on Friday")]
        );
        assert_eq!((lines[1].start_ms, lines[1].end_ms), (1_500, 2_900));
    }

    #[test]
    fn when_both_sides_talk_at_once_each_word_goes_to_its_own_side() {
        let turns = [turn(0, 0, 3_000), turn(1, 0, 3_000)];
        let pieces = [
            speech(Microphone, 0, "sorry go on"),
            speech(Remote, 0, "I was saying"),
        ];
        let lines = lines(&pieces, &turns, &[Microphone, Remote]);
        assert_eq!(
            said(&lines),
            [(Some(0), "sorry go on"), (Some(1), "I was saying")]
        );
    }

    #[test]
    fn an_echo_of_the_call_is_dropped_but_never_words_only_the_microphone_has() {
        let turns = [
            turn(0, 0, 1_500),
            turn(1, 1_500, 3_000),
            turn(1, 60_000, 61_000),
        ];
        let sides = [Microphone, Remote];
        let pieces = [
            speech(Microphone, 0, "is it done? yes it is"),
            speech(Remote, 1_500, "yes it is"),
            speech(Microphone, 60_000, "all good"),
        ];
        let lines = lines(&pieces, &turns, &sides);
        assert_eq!(
            said(&lines),
            [
                (Some(0), "is it done?"),
                (Some(1), "yes it is"),
                (Some(1), "all good")
            ]
        );
    }

    #[test]
    fn a_word_between_turns_belongs_to_the_nearest_voice() {
        let turns = [turn(0, 0, 400), turn(1, 3_000, 4_000)];
        let near = lines(&[speech(Microphone, 500, "um")], &turns, &[Microphone; 2]);
        assert_eq!(said(&near), [(Some(0), "um")]);
        let far = lines(&[speech(Microphone, 9_000, "um")], &turns, &[Microphone; 2]);
        assert_eq!(said(&far), [(None, "um")]);
        assert_eq!(said(&lines(&[], &[], &[])), []);
    }

    #[test]
    fn short_pauses_are_part_of_a_turn() {
        let turns = vec![turn(0, 0, 500), turn(1, 600, 900), turn(0, 1_400, 2_000)];
        assert_eq!(join_pauses(turns), [turn(0, 0, 2_000), turn(1, 600, 900)]);
        let turns = vec![turn(0, 0, 500), turn(0, 1_501, 2_000)];
        assert_eq!(join_pauses(turns.clone()), turns);
    }

    #[test]
    fn a_voice_is_alone_where_no_other_speaks() {
        let turns = [
            turn(0, 0, 10_000),
            turn(1, 2_000, 3_000),
            turn(2, 2_500, 4_000),
            turn(1, 9_500, 12_000),
        ];
        assert_eq!(alone(&turns, 0, 1_000), [(4_000, 9_500), (0, 2_000)]);
        assert_eq!(alone(&turns, 1, 1_000), [(10_000, 12_000)]);
        assert_eq!(alone(&turns, 1, 5_000), []);
    }
}
