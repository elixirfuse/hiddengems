//! What someone wrote down during a meeting, and the version that a model fills in from what
//! was said.

use std::sync::Arc;

use hiddengems_core::contract::OnDelta;
use hiddengems_core::error::StoreError;
use hiddengems_core::rag::{EnhanceOptions, EnhancePipeline, EnhanceRequest};
use hiddengems_core::store::{NoteRow, Store};

pub use hiddengems_core::rag::NoteStyle;

use super::{now_ms, transcript_document};
use crate::{Engine, IndexStatus, Result, blocking};

/// The notes of one meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notes {
    /// As they were written, one thought per line.
    pub text: String,
    pub enhanced: Option<EnhancedNotes>,
}

/// Notes with what the transcript adds to them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnhancedNotes {
    /// Markdown.
    pub text: String,
    pub style: NoteStyle,
    /// False when the notes were edited since.
    pub current: bool,
}

impl From<NoteRow> for Notes {
    fn from(row: NoteRow) -> Self {
        let current = row.finished_at > row.edited_at;
        let style = row.style.as_deref();
        let style = style.and_then(NoteStyle::parse).unwrap_or_default();
        Self {
            text: row.draft,
            enhanced: row.finished.map(|text| EnhancedNotes {
                text,
                style,
                current,
            }),
        }
    }
}

/// The notes of a meeting. `None` when it has none.
pub fn notes(store: &Store, event_id: &str) -> Result<Option<Notes>> {
    Ok(store.note(event_id)?.map(Notes::from))
}

/// Saves the notes of a meeting, which may still be recorded. Blank text deletes them. An
/// enhanced version stays until [`Engine::enhance_notes`] writes a new one.
pub fn save_notes(store: &Store, event_id: &str, text: &str) -> Result<()> {
    if text.trim().is_empty() {
        store.delete_note(event_id)?;
        return Ok(());
    }
    let Some(event) = store.event(event_id)? else {
        return Err(refused("there is no such meeting"));
    };
    store.save_note_text(event_id, Some(event_id), &event.name, text, now_ms())?;
    Ok(())
}

fn refused(message: &str) -> crate::Error {
    StoreError::InvalidWrite(message.to_owned()).into()
}

impl Engine {
    /// Has the answer model complete the notes of a meeting from its transcript, and saves the
    /// result beside them. `on_delta` receives the text as it is written; an error from it stops
    /// the work. `None` when the meeting has no notes.
    ///
    /// Indexes the meeting first if it is not in the index. An error when the notes are edited
    /// meanwhile: the result would not belong to them. What was saved before then stays.
    pub async fn enhance_notes(
        &self,
        event_id: &str,
        style: NoteStyle,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<Option<Notes>> {
        let (store, id) = (Arc::clone(self.store()), event_id.to_owned());
        let Some(note) = blocking(move || store.note(&id)).await? else {
            return Ok(None);
        };
        self.index_if_missing(event_id).await?;
        let embedder = self.embedder().await?;
        let generator = self.answer_model().await?;
        let pipeline = EnhancePipeline::with_options(
            Arc::clone(self.store()),
            Arc::clone(&embedder.provider),
            generator,
            EnhanceOptions {
                // Saved below, and only if the notes are still the same.
                persist: false,
                ..EnhanceOptions::default()
            },
        );
        let edited = note.edited_at >= note.finished_at;
        let request = EnhanceRequest {
            note_id: note.id,
            event_id: note.event_id,
            title: note.heading,
            shorthand_notes: note.draft.clone(),
            style,
            // Nobody knows anymore which old line belongs to which note.
            previous_enhanced: edited.then(String::new),
            allowed_document_ids: None,
        };
        let outcome = pipeline.enhance_stream(&request, on_delta).await;
        self.record_usage(&embedder).await;
        let enhanced = outcome?.enhanced_markdown;
        let (store, id) = (Arc::clone(self.store()), event_id.to_owned());
        blocking(move || {
            let (text, style) = (&note.draft, style.as_str());
            if !store.save_finished_note(&id, text, &enhanced, style, now_ms())? {
                return Err(refused(
                    "the notes were changed while they were being enhanced; try again",
                ));
            }
            notes(&store, &id)
        })
        .await
    }

    /// Puts the transcript in the index if it is not there. False when nobody said anything.
    pub(super) async fn index_if_missing(&self, event_id: &str) -> Result<bool> {
        let (store, id) = (Arc::clone(self.store()), event_id.to_owned());
        if blocking(move || transcript_document(&store, &id))
            .await?
            .is_some()
        {
            return Ok(true);
        }
        match self.index_meeting(event_id).await? {
            Some(IndexStatus::Failed { message }) => Err(refused(&message)),
            status => Ok(status.is_some()),
        }
    }
}
