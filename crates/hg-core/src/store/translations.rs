//! Saved translations of documents, one per language beside the original.

use rusqlite::OptionalExtension;

use crate::error::Result;
use crate::index::hex_digest;

use super::{Store, now_ms, write_tx};

/// A saved translation of a document.
#[derive(Clone, Debug, PartialEq)]
pub struct Translation {
    pub document_id: String,
    /// BCP-47, such as `en` or `pt-BR`.
    pub language: String,
    pub text: String,
    /// `<provider>/<model>` that wrote it.
    pub model_id: String,
    /// ms epoch.
    pub created_at: i64,
    /// False when the text of the document has changed since.
    pub current: bool,
}

impl Store {
    /// The saved translation of a document into `language`.
    pub fn translation(&self, document_id: &str, language: &str) -> Result<Option<Translation>> {
        self.conn()
            .query_row(
                "SELECT t.text, t.model_id, t.created_at, t.source_text_hash, s.text
                 FROM translations t JOIN documents s USING (document_id)
                 WHERE t.document_id = ?1 AND t.language = ?2",
                [document_id, language],
                |row| {
                    let made_from: String = row.get(3)?;
                    let original: String = row.get(4)?;
                    Ok(Translation {
                        document_id: document_id.to_owned(),
                        language: language.to_owned(),
                        text: row.get(0)?,
                        model_id: row.get(1)?,
                        created_at: row.get(2)?,
                        current: made_from == hex_digest(original.as_bytes()),
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Saves `text` as the translation of `original`, in place of an earlier one into the
    /// same language, and returns it as stored. `None` when the document is gone by now: a
    /// translation takes minutes, and must not bring deleted text back.
    pub fn save_translation(
        &self,
        document_id: &str,
        language: &str,
        original: &str,
        text: &str,
        model_id: &str,
    ) -> Result<Option<Translation>> {
        {
            let conn = self.conn();
            let tx = write_tx(&conn)?;
            tx.execute(
                "INSERT INTO translations (document_id, language, text, source_text_hash,
                                           model_id, created_at)
                 SELECT document_id, ?2, ?3, ?4, ?5, ?6 FROM documents WHERE document_id = ?1
                 ON CONFLICT (document_id, language) DO UPDATE SET
                     text          = excluded.text,
                     source_text_hash = excluded.source_text_hash,
                     model_id         = excluded.model_id,
                     created_at       = excluded.created_at",
                rusqlite::params![
                    document_id,
                    language,
                    text,
                    hex_digest(original.as_bytes()),
                    model_id,
                    now_ms(),
                ],
            )?;
            tx.commit()?;
        }
        self.translation(document_id, language)
    }
}
