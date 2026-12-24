//! Who spoke in which meeting (`meeting_speakers`).

use std::collections::HashMap;

use rusqlite::Connection;

use super::super::audio::{SegmentRow, insert_segment, segments_of};
use super::super::{Store, write_tx};
use super::{SpeakerProfile, upsert_profile};
use crate::error::Result;

/// One voice of a meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSpeaker {
    /// The label in [`SegmentRow::speaker`].
    pub speaker: String,
    /// The profile that names it.
    pub profile_id: Option<String>,
    pub talk_ms: i64,
}

/// What was found out about a meeting; see [`Store::store_speakers`].
#[derive(Clone, Debug, Default)]
pub struct FoundSpeakers {
    /// Channel, start and end of the segments that `lines` replace.
    pub replaced: Vec<(String, i64, i64)>,
    pub lines: Vec<SegmentRow>,
    pub speakers: Vec<EventSpeaker>,
    /// Voices that were not known before.
    pub new_profiles: Vec<SpeakerProfile>,
}

impl Store {
    /// Replaces the lines of a meeting by lines with speakers, all or nothing. The running
    /// transcript follows; summaries stay. Segments that are not named in `replaced` stay
    /// too: their audio may have been lost.
    pub fn store_speakers(&self, event_id: &str, found: &FoundSpeakers) -> Result<()> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        for profile in &found.new_profiles {
            upsert_profile(&tx, profile)?;
        }
        for (channel, start_ms, end_ms) in &found.replaced {
            tx.execute(
                "DELETE FROM segments
                 WHERE meeting_id = ?1 AND channel = ?2 AND start_ms = ?3 AND end_ms = ?4",
                rusqlite::params![event_id, channel, start_ms, end_ms],
            )?;
        }
        for line in &found.lines {
            insert_segment(&tx, line)?;
        }
        tx.execute(
            "DELETE FROM meeting_speakers WHERE meeting_id = ?1",
            [event_id],
        )?;
        for speaker in &found.speakers {
            tx.execute(
                "INSERT INTO meeting_speakers (meeting_id, speaker, profile_id, talk_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    event_id,
                    speaker.speaker,
                    speaker.profile_id,
                    speaker.talk_ms
                ],
            )?;
        }
        let texts: Vec<String> = segments_of(&tx, event_id)?
            .into_iter()
            .map(|line| line.text)
            .filter(|text| !text.is_empty())
            .collect();
        tx.execute(
            "UPDATE meeting_texts SET text = ?2 WHERE meeting_id = ?1
             AND started_at = (SELECT max(started_at) FROM meeting_texts WHERE meeting_id = ?1)",
            rusqlite::params![event_id, texts.join(" ")],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The voices of a meeting, who talked most first. Empty until they were worked out.
    pub fn speakers_of(&self, event_id: &str) -> Result<Vec<EventSpeaker>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT speaker, profile_id, talk_ms FROM meeting_speakers
             WHERE meeting_id = ?1 ORDER BY talk_ms DESC, speaker",
        )?;
        let rows = stmt.query_map([event_id], |row| {
            Ok(EventSpeaker {
                speaker: row.get(0)?,
                profile_id: row.get(1)?,
                talk_ms: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The names to show for the labels in a meeting's lines. A label without a profile is
    /// absent, and shown as it is.
    pub fn speaker_names(&self, event_id: &str) -> Result<HashMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT e.speaker, p.name FROM meeting_speakers e
             JOIN speaker_profiles p ON p.id = e.profile_id WHERE e.meeting_id = ?1",
        )?;
        let rows = stmt.query_map([event_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The meetings a voice was heard in.
    pub fn events_of_speaker(&self, profile_id: &str) -> Result<Vec<String>> {
        events_of(&self.conn(), profile_id)
    }

    /// Gives a voice another name, in every meeting. Returns whether there is such a voice.
    pub fn rename_speaker(&self, profile_id: &str, name: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE speaker_profiles SET name = ?2, named = 1 WHERE id = ?1",
            [profile_id, name],
        )?;
        Ok(changed > 0)
    }

    /// Makes `profile` the voice behind a label in one meeting: a name for a voice that had
    /// none, or another person than the one recognized. Returns whether the meeting has
    /// such a label.
    ///
    /// A profile that is stored already stays as it is, and a new one gets no fingerprint:
    /// `profile` may be a copy from before someone erased, renamed or merged that voice.
    pub fn assign_speaker(
        &self,
        event_id: &str,
        speaker: &str,
        profile: &SpeakerProfile,
    ) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        if super::read_by_id(&tx, &profile.id)?.is_none() {
            let new = SpeakerProfile {
                consent: false,
                centroid: None,
                ..profile.clone()
            };
            upsert_profile(&tx, &new)?;
        }
        let changed = tx.execute(
            "UPDATE meeting_speakers SET profile_id = ?3 WHERE meeting_id = ?1 AND speaker = ?2",
            [event_id, speaker, &profile.id],
        )?;
        if changed > 0 {
            tx.commit()?;
        }
        Ok(changed > 0)
    }

    /// The speaker has no known voice in this meeting any more. Returns whether the meeting
    /// has such a label.
    pub fn unassign_speaker(&self, event_id: &str, speaker: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE meeting_speakers SET profile_id = NULL WHERE meeting_id = ?1 AND speaker = ?2",
            [event_id, speaker],
        )?;
        Ok(changed > 0)
    }

    /// Two voices are one person: `from` goes, and its meetings belong to `into`, which takes
    /// over its fingerprint if it has none. Returns whether both exist.
    pub fn merge_speakers(&self, from: &str, into: &str) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let (Some(old), Some(mut kept)) =
            (super::read_by_id(&tx, from)?, super::read_by_id(&tx, into)?)
        else {
            return Ok(false);
        };
        if from == into {
            return Ok(true);
        }
        tx.execute(
            "UPDATE meeting_speakers SET profile_id = ?2 WHERE profile_id = ?1",
            [from, into],
        )?;
        tx.execute("DELETE FROM speaker_profiles WHERE id = ?1", [from])?;
        if kept.centroid.is_none() && old.centroid.is_some() {
            kept.consent = true;
            kept.centroid = old.centroid;
            kept.embedding_model_id = old.embedding_model_id;
        }
        if old.named && !kept.named {
            (kept.name, kept.named) = (old.name, true);
        }
        upsert_profile(&tx, &kept)?;
        tx.commit()?;
        super::super::erase::clear_log(&conn);
        Ok(true)
    }
}

/// Deletes voices that nobody named and that no meeting has any more.
pub(in crate::store) fn delete_unused(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM speaker_profiles WHERE named = 0
         AND id NOT IN (SELECT profile_id FROM meeting_speakers WHERE profile_id IS NOT NULL)",
        [],
    )?)
}

fn events_of(conn: &Connection, profile_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT meeting_id FROM meeting_speakers WHERE profile_id = ?1 ORDER BY meeting_id",
    )?;
    let rows = stmt.query_map([profile_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
