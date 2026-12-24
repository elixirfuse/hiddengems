//! Matches while typing, and streamed answers.

use std::sync::Arc;

use hiddengems::{AnswerOptions, AnswerOutcome, ChatMessage, ChatRole, ScoredChunk, SearchOptions};
use hiddengems_core::rag::NO_ANSWER_FOUND;
use serde::{Deserialize, Serialize};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult};
use crate::state::App;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    /// Names and dates come from the library list the page already holds.
    pub document_id: String,
    pub ordinal: u32,
    pub text: String,
    /// Set for a scanned page, which has no words to show.
    pub scanned_page: Option<u32>,
}

#[tauri::command]
pub async fn search(
    app: State<'_, Arc<App>>,
    query: String,
    documents: Vec<String>,
) -> UiResult<Vec<Match>> {
    matches(&app, &query, documents).await
}

/// Looks in every document when `documents` is empty.
pub async fn matches(app: &Arc<App>, query: &str, documents: Vec<String>) -> UiResult<Vec<Match>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let options = SearchOptions {
        document_ids: documents,
        ..SearchOptions::default()
    };
    let hits = app.search_engine().await?.search(query, &options).await?;
    Ok(hits
        .into_iter()
        .map(|hit| Match {
            document_id: hit.document_id,
            ordinal: hit.ordinal,
            text: hit.text,
            scanned_page: hit.scanned_page,
        })
        .collect())
}

#[derive(Deserialize)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AnswerEvent {
    /// What the answer is written from, before its first word. A search for the same
    /// question ranks differently, so a cited passage could be missing from its matches.
    Passages {
        matches: Vec<Match>,
    },
    Text {
        text: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    /// `library` (cites your documents), `general` (does not) or `none`.
    pub basis: &'static str,
    /// Keeps its `[doc: id]` markers; the page draws them as numbers.
    pub text: String,
}

#[tauri::command]
pub async fn ask(
    app: State<'_, Arc<App>>,
    question: String,
    history: Vec<Turn>,
    language: Option<String>,
    documents: Vec<String>,
    on_event: Channel<AnswerEvent>,
) -> UiResult<Answer> {
    answer(
        &app,
        &question,
        history,
        language,
        documents,
        move |event| {
            // A closed page is not an error in the answer.
            let _ = on_event.send(event);
        },
    )
    .await
}

/// `language` is the name of the one to answer in. The page leaves it out for a translation or
/// an exact quote, because it would win over the question. Only `documents` are read, or all when
/// it is empty.
pub async fn answer(
    app: &Arc<App>,
    question: &str,
    history: Vec<Turn>,
    language: Option<String>,
    documents: Vec<String>,
    on_event: impl Fn(AnswerEvent) + Send + Sync,
) -> UiResult<Answer> {
    // Register the stop waiter BEFORE loading the model so clicking Stop during load works.
    let stopped = app.stop_answer.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let engine = tokio::select! {
        engine = app.answer_engine() => engine?,
        () = &mut stopped => return Err(UiError::new("stopped", "Stopped.")),
    };
    let options = AnswerOptions {
        // The page does that, with the names it already holds.
        resolve_citations: false,
        response_language: language,
        document_ids: documents,
        ..engine.answer_options()
    };
    let history: Vec<ChatMessage> = history
        .into_iter()
        .flat_map(|turn| {
            [
                ChatMessage::new(ChatRole::User, turn.question),
                ChatMessage::new(ChatRole::Assistant, turn.answer),
            ]
        })
        .collect();

    let mut filter = HandoffFilter::default();
    let mut forward = |delta: &str| {
        if let Some(text) = filter.push(delta) {
            on_event(AnswerEvent::Text { text });
        }
        Ok(())
    };
    let mut show = |hits: &[ScoredChunk]| {
        let matches = hits.iter().map(|hit| Match {
            document_id: hit.chunk.document_id.clone(),
            ordinal: hit.chunk.ordinal,
            text: hit.chunk.text.clone(),
            scanned_page: hiddengems::scanned_page(&hit.chunk),
        });
        on_event(AnswerEvent::Passages {
            matches: matches.collect(),
        });
    };
    let answering = engine.ask_with_passages(question, &history, options, &mut show, &mut forward);
    let outcome = tokio::select! {
        outcome = answering => outcome?,
        // Dropping the stream stops the model at its next word.
        () = &mut stopped => {
            return Err(UiError::new("stopped", "Stopped."));
        }
    };
    let (basis, text) = match outcome {
        AnswerOutcome::Grounded(answer) => ("library", without_literal(&answer.text)),
        AnswerOutcome::General(text) => ("general", without_literal(&text)),
        AnswerOutcome::NoAnswer => ("none", String::new()),
    };
    Ok(Answer {
        basis: if text.is_empty() { "none" } else { basis },
        text,
    })
}

/// Small models write the literal beside an answer, or with a full stop after it, which the
/// pipeline does not take for "no answer". Empty when nothing else was said.
fn without_literal(text: &str) -> String {
    let rest = text.replace(NO_ANSWER_FOUND, "");
    if rest.contains(char::is_alphanumeric) {
        rest.trim().to_owned()
    } else {
        String::new()
    }
}

#[tauri::command]
pub fn stop_answer(app: State<'_, Arc<App>>) {
    app.stop_answer.notify_waiters();
}

/// The pipeline streams the literal `NO_ANSWER_FOUND` when the grounded tier gives up,
/// then the next tier's text. Readers must never see that literal, so text is held back
/// for as long as it could still turn out to be one.
#[derive(Default)]
struct HandoffFilter {
    held: String,
    open: bool,
}

impl HandoffFilter {
    fn push(&mut self, delta: &str) -> Option<String> {
        if self.open {
            return Some(delta.to_owned());
        }
        self.held.push_str(delta);
        while let Some(rest) = self.held.trim_start().strip_prefix(NO_ANSWER_FOUND) {
            self.held = rest.to_owned();
        }
        let text = self.held.trim_start();
        if NO_ANSWER_FOUND.starts_with(text) {
            return None;
        }
        self.open = true;
        Some(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(deltas: &[&str]) -> String {
        let mut filter = HandoffFilter::default();
        deltas
            .iter()
            .filter_map(|delta| filter.push(delta))
            .collect()
    }

    #[test]
    fn the_handoff_literal_never_shows() {
        assert_eq!(
            stream(&["NO_ANS", "WER_FOUND", "\n", "Water ", "boils."]),
            "Water boils."
        );
        assert_eq!(stream(&["NO_ANSWER_FOUND", "NO_ANSWER_FOUND"]), "");
        assert_eq!(stream(&["NO_ANSWER_FOUNDWater"]), "Water");
    }

    #[test]
    fn the_finished_text_has_no_literal_either() {
        assert_eq!(without_literal("NO_ANSWER_FOUND."), "");
        assert_eq!(
            without_literal("The rent is due. [doc: a]\n\nNO_ANSWER_FOUND"),
            "The rent is due. [doc: a]"
        );
    }

    #[test]
    fn ordinary_text_that_starts_alike_is_released() {
        assert_eq!(stream(&["N", "O", " one signed it."]), "NO one signed it.");
        assert_eq!(stream(&["The rent ", "is due."]), "The rent is due.");
    }
}
