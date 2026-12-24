//! Translations of documents, saved beside the original.

mod detect;
mod language;
mod text;

use std::sync::Arc;

use hiddengems_core::error::{ParseError, ParseErrorKind, Result};
use hiddengems_core::store::Translation;

use crate::{Engine, blocking};

pub use language::Language;

/// Longest translation of one piece, in tokens. Several times what a piece needs.
const MAX_TOKENS: u32 = 2_048;

/// What [`Engine::translate`] and [`Engine::add_translation`] did.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum TranslateOutcome {
    /// Written by the answer model now, and saved.
    Made(Translation),
    /// Saved earlier and up to date.
    Saved(Translation),
    /// The document is in this language already. There is no second copy of it.
    SameLanguage,
    /// Only from [`Engine::add_translation`]: too few words to tell the language.
    UnknownLanguage,
    /// There is no document with this id.
    NotFound,
}

impl Engine {
    /// Translates a document into `language` and saves the result. A saved translation is used
    /// without loading a model, unless the text has changed since. A document that is in the
    /// language already is not copied. `again` skips both checks.
    ///
    /// `on_text` gets the text in this language in order, a page or so at a time, also when it
    /// is the original; an error from it stops the work. Until all of it is done nothing is
    /// saved, and an earlier translation stays.
    ///
    /// Search does not read translations. It finds the original from other languages.
    pub async fn translate(
        &self,
        document_id: &str,
        language: &Language,
        again: bool,
        mut on_text: impl FnMut(&str) -> Result<()>,
    ) -> Result<TranslateOutcome> {
        let (store, id) = (Arc::clone(&self.store), document_id.to_owned());
        let code = language.code().to_owned();
        let (saved, source) =
            blocking(move || Ok((store.translation(&id, &code)?, store.source(&id)?))).await?;
        if let Some(saved) = saved.filter(|saved| saved.current && !again) {
            on_text(&saved.text)?;
            return Ok(TranslateOutcome::Saved(saved));
        }
        let Some(source) = source else {
            return Ok(TranslateOutcome::NotFound);
        };
        let original = source.record.content;
        if !again && Language::detect(&original).is_some_and(|found| found.is_same(language)) {
            on_text(&original)?;
            return Ok(TranslateOutcome::SameLanguage);
        }
        if original.trim().is_empty() {
            let name = source.record.document_name;
            return Err(ParseError::new(
                ParseErrorKind::Unsupported,
                name.unwrap_or_else(|| document_id.to_owned()),
                "it has no text to translate",
            )
            .into());
        }

        let generator = self.answer_model().await?;
        // Half of the context, so that the piece has room beside its translation.
        let context = self.config.providers.local_llama.context_tokens;
        let translated = text::translate(
            generator.as_ref(),
            &original,
            language,
            MAX_TOKENS.min(context / 2).max(1),
            &mut on_text,
        )
        .await?;

        let (store, id) = (Arc::clone(&self.store), document_id.to_owned());
        let code = language.code().to_owned();
        let saved = blocking(move || {
            store.save_translation(
                &id,
                &code,
                &original,
                &translated.text,
                &translated.model_id,
            )
        })
        .await?;
        // Removed while the model was writing.
        Ok(saved.map_or(TranslateOutcome::NotFound, TranslateOutcome::Made))
    }

    /// Like [`translate`](Self::translate), for many documents one after the other: it leaves
    /// alone what has no clear language, such as a list of numbers, instead of handing it to the
    /// answer model.
    pub async fn add_translation(
        &self,
        document_id: &str,
        language: &Language,
    ) -> Result<TranslateOutcome> {
        let (store, id) = (Arc::clone(&self.store), document_id.to_owned());
        let code = language.code().to_owned();
        let clear = blocking(move || {
            if store
                .translation(&id, &code)?
                .is_some_and(|saved| saved.current)
            {
                return Ok(true);
            }
            let source = store.source(&id)?;
            Ok(source.is_none_or(|source| Language::detect(&source.record.content).is_some()))
        })
        .await?;
        if !clear {
            return Ok(TranslateOutcome::UnknownLanguage);
        }
        self.translate(document_id, language, false, |_| Ok(()))
            .await
    }
}
