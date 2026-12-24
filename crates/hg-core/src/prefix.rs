//! Task instruction prefixes (invariant 3): the ONE module that owns the strings, shared
//! by the local provider (which applies them) and the retrieval pipeline.
//!
//! Scheme per the EmbeddingGemma 2 model card: the model was trained with these texts, so
//! they must stay exactly as they are.
//! Queries carry a task instruction (`task: search result | query: {q}`), documents carry
//! the retrieval-document format (`title: {title | none} | text: {content}`). API
//! providers ignore hints entirely (no-op) — this module is only consulted for local
//! embeddings.

use std::borrow::Cow;

use crate::contract::{EmbedInput, TaskHint};

/// `RETRIEVAL_QUERY`.
pub const QUERY_SEARCH_RESULT: &str = "task: search result | query: ";
/// `QUESTION_ANSWERING`.
pub const QUERY_QUESTION_ANSWERING: &str = "task: question answering | query: ";
/// `FACT_VERIFICATION` (the model card's "fact checking" task).
pub const QUERY_FACT_CHECKING: &str = "task: fact checking | query: ";
/// `CODE_RETRIEVAL`.
pub const QUERY_CODE_RETRIEVAL: &str = "task: code retrieval | query: ";
/// `RETRIEVAL_DOCUMENT` for untitled documents: the model card's `title: none` form.
pub const DOCUMENT_NO_TITLE: &str = "title: none | text: ";

/// The query instruction for `hint`. The [`TaskHint::Document`] hint is not a query task;
/// callers embedding documents use [`document_prefix`] instead.
pub const fn query_prefix(hint: TaskHint) -> &'static str {
    match hint {
        TaskHint::Query | TaskHint::Document => QUERY_SEARCH_RESULT,
        TaskHint::QuestionAnswering => QUERY_QUESTION_ANSWERING,
        TaskHint::FactVerification => QUERY_FACT_CHECKING,
        TaskHint::CodeRetrieval => QUERY_CODE_RETRIEVAL,
    }
}

/// The document-side prefix (`RETRIEVAL_DOCUMENT` style). Titles that exist are spelled
/// out; `None` produces the model card's `title: none` default.
pub fn document_prefix(title: Option<&str>) -> String {
    match title {
        Some(title) if !title.trim().is_empty() => format!("title: {} | text: ", title.trim()),
        _ => DOCUMENT_NO_TITLE.to_owned(),
    }
}

/// Applies the prefix an [`EmbedInput`] calls for, per invariant 3:
///
/// - `is_query = true`: `task: ... | query: {text}` for the input's hint;
/// - otherwise: the document format. The prefix itself is what the model was trained
///   with, so the text is only *steered*, never replaced.
///
/// `text` is required: multimodal inputs (image/audio) are embedded without prefixes
/// (the model card: prefixes apply to text only) and arrive here as a no-op on `None`.
pub fn apply_prefix(input: &EmbedInput) -> Result<Cow<'_, str>, crate::error::Error> {
    let Some(text) = input.text.as_deref() else {
        return Err(crate::error::Error::config(
            "embedding_input",
            "no text to embed; multimodal inputs bypass text prefixes",
        ));
    };
    if input.is_query {
        Ok(Cow::Owned(format!("{}{}", query_prefix(input.hint), text)))
    } else {
        Ok(Cow::Owned(format!("{}{}", DOCUMENT_NO_TITLE, text)))
    }
}
