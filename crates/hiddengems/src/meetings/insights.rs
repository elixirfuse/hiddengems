//! Questions about one meeting, and the answers that are kept with it.

use std::sync::Arc;

use hiddengems_core::contract::OnDelta;
use hiddengems_core::rag::insight::{MeetingText, ask_meeting};
use hiddengems_core::store::AnswerRow;

use super::{now_ms, transcript};
use crate::{Engine, Result, blocking};

/// What to ask about a meeting when nobody has a question of their own.
pub const QUESTIONS: [&str; 3] = [
    "What was this meeting about? Summarize it in a few sentences.",
    "What was decided?",
    "Who agreed to do what, and by when?",
];

impl Engine {
    /// Answers a question from what was said in a meeting, and from nothing else, and saves the
    /// answer with the meeting. `None` when the meeting does not answer it, or nobody said
    /// anything in it, or there is no such meeting; nothing is saved then.
    ///
    /// The answer model reads the whole transcript, in parts if it is too long to read at once,
    /// so a long meeting takes several times as long as an answer from [`Engine::ask`].
    /// `on_delta` receives the answer as it is written, and empty texts while the parts are
    /// read. An error from it stops the work.
    pub async fn insight(
        &self,
        event_id: &str,
        question: &str,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<Option<AnswerRow>> {
        let (store, id) = (Arc::clone(self.store()), event_id.to_owned());
        let meeting = blocking(move || {
            let Some(event) = store.event(&id)? else {
                return Ok(None);
            };
            let began = store.local_minute(event.started_at)?;
            Ok(Some((event.name, began, transcript(&store, &id)?)))
        });
        let Some((name, began, transcript)) = meeting.await?.filter(|(_, _, t)| !t.is_empty())
        else {
            return Ok(None);
        };
        let generator = self.answer_model().await?;
        let meeting = MeetingText {
            name: &name,
            began: &began,
            transcript: &transcript,
        };
        let Some(answer) = ask_meeting(&*generator, meeting, question, on_delta).await? else {
            return Ok(None);
        };
        let row = AnswerRow {
            event_id: event_id.to_owned(),
            asked_at: now_ms(),
            question: question.trim().to_owned(),
            answer,
        };
        let store = Arc::clone(self.store());
        blocking(move || {
            store.insert_answer(&row)?;
            Ok(Some(row))
        })
        .await
    }
}
