//! `hgem insights`: questions about a meeting, answered from its transcript.

use std::io::Write;

use anyhow::Context;

use hiddengems::Engine;
use hiddengems::meetings::QUESTIONS;
use hiddengems_core::config::Config;
use hiddengems_core::contract::OnDelta;
use hiddengems_core::rag::NO_ANSWER_FOUND;

/// Runs `hgem insights <MEETING> [QUESTION]...`; returns the process exit code.
pub fn run(
    config: &Config,
    meeting: &str,
    questions: &[String],
    offline: bool,
    out: &mut dyn Write,
) -> anyhow::Result<i32> {
    let engine = super::open_engine(config, offline)?;
    let done = super::block_on(answer(&engine, meeting, questions, out));
    if done.is_err() {
        super::block_on(super::stream::free_model(engine));
    }
    done?;
    Ok(crate::EXIT_OK)
}

async fn answer(
    engine: &Engine,
    meeting: &str,
    questions: &[String],
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    let questions: Vec<&str> = match questions {
        [] => QUESTIONS.to_vec(),
        own => own.iter().map(String::as_str).collect(),
    };
    let store = engine.store();
    for event in super::meetings::some(store, meeting)? {
        let began = store.local_minute(event.started_at)?;
        writeln!(out, "# {} ({began})", event.name)?;
        for question in &questions {
            writeln!(out, "\n## {question}\n")?;
            let id = &event.event_id;
            let work =
                async |on_delta: &mut OnDelta<'_>| engine.insight(id, question, on_delta).await;
            let mut held = Held {
                out: &mut *out,
                text: Some(Vec::new()),
            };
            let found = super::stream::stream(&mut held, work)
                .await
                .with_context(|| format!("asking about {id}"))?;
            if found.is_some() {
                held.release()?;
                writeln!(out)?;
            } else {
                writeln!(out, "The meeting does not say.")?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}

/// Keeps the text back while it may be the word for "no answer", which is not for people.
struct Held<'a> {
    out: &'a mut dyn Write,
    /// `None` once it is something else.
    text: Option<Vec<u8>>,
}

impl Held<'_> {
    fn release(&mut self) -> std::io::Result<()> {
        match self.text.take() {
            Some(text) => self.out.write_all(&text),
            None => Ok(()),
        }
    }
}

impl Write for Held<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let Some(text) = &mut self.text else {
            self.out.write_all(bytes)?;
            return Ok(bytes.len());
        };
        text.extend_from_slice(bytes);
        let (text, word) = (text.trim_ascii_start(), NO_ANSWER_FOUND.as_bytes());
        if !word.starts_with(text) && !text.starts_with(word) {
            self.release()?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_word_for_no_answer_is_kept_back() {
        let shown = |parts: &[&str], answered: bool| {
            let mut out = Vec::new();
            let mut held = Held {
                out: &mut out,
                text: Some(Vec::new()),
            };
            for part in parts {
                held.write_all(part.as_bytes()).unwrap();
            }
            if answered {
                held.release().unwrap();
            }
            String::from_utf8(out).unwrap()
        };
        assert_eq!(shown(&["", "NO_ANS", "WER_FOUND", "."], false), "");
        assert_eq!(shown(&["NO", "BODY knows"], true), "NOBODY knows");
        assert_eq!(shown(&["NO"], true), "NO");
        assert_eq!(shown(&["Ben ", "and Ana"], true), "Ben and Ana");
    }
}
