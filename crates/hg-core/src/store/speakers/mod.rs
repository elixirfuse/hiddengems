//! `speaker_profiles` (AUD-5): voices, with a name and, **only with consent**, a
//! fingerprint of 256 numbers by which the next meeting recognizes them. The schema CHECK
//! enforces the coupling and this module gives readable errors before SQLite sees the row.
//! Forgetting a voice erases the fingerprint.
//!
//! This is an embedding space of its own, disjoint from the document index, so invariant 1
//! is not at play. The model id records `<provider>/<model>@256` all the same.

mod events;

pub(super) use events::delete_unused;
pub use events::{EventSpeaker, FoundSpeakers};

use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result, StoreError};

/// The length of a fingerprint (floats). The blob stores `256 * 4` bytes.
pub const SPEAKER_EMBEDDING_DIMS: usize = 256;

/// One voice. `consent == false` profiles carry no centroid by schema
/// constraint (revocation clears it).
#[derive(Clone, Debug, PartialEq)]
pub struct SpeakerProfile {
    pub id: String,
    pub name: String,
    /// Someone chose the name. Otherwise it is a made-up nickname.
    pub named: bool,
    pub consent: bool,
    /// `<provider>/<model>@256` of the space the centroid was embedded in.
    pub embedding_model_id: String,
    /// L2-normalized 256-f32 centroid; `None` without (or after revoked) consent.
    pub centroid: Option<Vec<f32>>,
}

fn validate(profile: &SpeakerProfile) -> Result<()> {
    let fail = |message: String| -> Error { StoreError::InvalidWrite(message).into() };
    if profile.id.is_empty() {
        return Err(fail("speaker profile id must not be empty".into()));
    }
    if profile.name.is_empty() {
        return Err(fail("speaker profile name must not be empty".into()));
    }
    // The embedding_model_id shape the schema CHECK expects (`?*/?*@256`).
    let model_ok = {
        let parts: Vec<&str> = profile.embedding_model_id.splitn(2, '/').collect();
        match parts.as_slice() {
            [provider, tail] => {
                !provider.is_empty()
                    && tail.len() > 4
                    && tail.ends_with("@256")
                    && !tail.trim_end_matches("@256").is_empty()
            }
            _ => false,
        }
    };
    if !model_ok {
        return Err(fail(format!(
            "embedding_model_id must be `<provider>/<model>@256`, got `{}`",
            profile.embedding_model_id
        )));
    }
    match (&profile.centroid, profile.consent) {
        (Some(c), true) => {
            super::blob::validate_embedding(c)?;
            if c.len() != SPEAKER_EMBEDDING_DIMS {
                return Err(fail(format!(
                    "speaker centroid must be {SPEAKER_EMBEDDING_DIMS} floats, got {}",
                    c.len()
                )));
            }
        }
        (Some(_), false) => {
            return Err(fail(
                "voice-print storage requires consent=true: a profile without consent \
                 cannot carry a centroid"
                    .into(),
            ));
        }
        (None, false) => {}
        (None, true) => {
            return Err(fail(
                "a consenting speaker profile must carry a 256-float centroid".into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn upsert_profile(conn: &Connection, profile: &SpeakerProfile) -> Result<()> {
    validate(profile)?;
    let blob = profile
        .centroid
        .as_ref()
        .map(|c| super::blob::encode_f32_le(c));
    conn.execute(
        "INSERT INTO speaker_profiles (id, name, consent, embedding_model_id, centroid, named)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET
             name = excluded.name,
             consent = excluded.consent,
             embedding_model_id = excluded.embedding_model_id,
             centroid = excluded.centroid,
             named = excluded.named",
        rusqlite::params![
            profile.id,
            profile.name,
            profile.consent as i64,
            profile.embedding_model_id,
            blob,
            profile.named as i64
        ],
    )?;
    Ok(())
}

fn read_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpeakerProfile> {
    let consent: i64 = row.get(2)?;
    let blob: Option<Vec<u8>> = row.get(4)?;
    let centroid = blob.map(|blob| decode_centroid(&blob)).transpose()?;
    Ok(SpeakerProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        consent: consent != 0,
        embedding_model_id: row.get(3)?,
        centroid,
        named: row.get::<_, i64>(5)? != 0,
    })
}

/// Decodes a stored centroid, reporting a wrong-length blob as read corruption.
fn decode_centroid(blob: &[u8]) -> rusqlite::Result<Vec<f32>> {
    let values = super::blob::decode_f32_le(blob).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Blob, Box::new(error))
    })?;
    if values.len() != SPEAKER_EMBEDDING_DIMS {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Blob,
            format!(
                "speaker centroid must be {SPEAKER_EMBEDDING_DIMS} floats, got {}",
                values.len()
            )
            .into(),
        ));
    }
    Ok(values)
}

const PROFILE_COLUMNS: &str = "id, name, consent, embedding_model_id, centroid, named";

pub(super) fn read_by_id(conn: &Connection, id: &str) -> Result<Option<SpeakerProfile>> {
    conn.query_row(
        &format!("SELECT {PROFILE_COLUMNS} FROM speaker_profiles WHERE id = ?1"),
        [id],
        read_profile,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn list(conn: &Connection) -> Result<Vec<SpeakerProfile>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {PROFILE_COLUMNS} FROM speaker_profiles ORDER BY name, id"
    ))?;
    let rows = stmt.query_map([], read_profile)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

/// What became of a fingerprint that was to be forgotten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgotten {
    /// There is no such voice.
    Unknown,
    /// The bytes are gone from the files.
    Erased,
    /// It is not used any more, but a copy stays in the write-ahead log until every program
    /// that has the library open has closed it.
    ErasedLater,
}

fn revoke(conn: &Connection, id: &str) -> Result<Forgotten> {
    let changed = conn.execute(
        "UPDATE speaker_profiles SET consent = 0, centroid = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(if changed == 0 {
        Forgotten::Unknown
    } else if super::erase::clear_log(conn) {
        Forgotten::Erased
    } else {
        Forgotten::ErasedLater
    })
}

/// Runs a write that may drop a voiceprint so that the bytes leave the files as well, see
/// [`super::erase`].
fn erasing<T>(conn: &Connection, write: impl FnOnce() -> Result<T>) -> Result<T> {
    let written = write()?;
    super::erase::clear_log(conn);
    Ok(written)
}

use super::Store;

impl Store {
    /// Upserts a speaker profile. **Consent gate**: a profile with `consent == false`
    /// cannot carry a centroid, and a consenting profile must carry a valid
    /// 256-float one — rejected here with a readable error before the schema CHECK.
    pub fn upsert_speaker_profile(&self, profile: &SpeakerProfile) -> Result<()> {
        let conn = self.conn();
        erasing(&conn, || upsert_profile(&conn, profile))
    }

    pub fn speaker_profile(&self, id: &str) -> Result<Option<SpeakerProfile>> {
        read_by_id(&self.conn(), id)
    }

    pub fn speaker_profiles(&self) -> Result<Vec<SpeakerProfile>> {
        list(&self.conn())
    }

    /// Erases the fingerprint of a voice, so that no later meeting recognizes it. Its name
    /// stays in the meetings it was heard in.
    pub fn forget_speaker(&self, id: &str) -> Result<Forgotten> {
        revoke(&self.conn(), id)
    }
}
