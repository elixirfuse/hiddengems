//! `hgem ask` / `hgem ask-stream` (IDX-14): retrieval through the IDX-13 `AnswerPipeline`
//! plus the configured generation chain, streamed to stdout.
//!
//! Display contract: the streaming commands write provider deltas as they arrive. Citation resolution needs the
//! full text, so after the stream completes the resolved `[doc: id]` citations are
//! printed as `source:` lines (document names via the store); `--json` takes the
//! buffered path instead and rewrites the citations into the answer text itself,
//! exactly as [`hiddengems_core::rag::CitationResolver`] resolves them. A
//! `NO_ANSWER_FOUND` handoff passes through to the output either way (exit code stays
//! 0: the contract answered).

use anyhow::Context;

use hiddengems::Engine;
use hiddengems_core::config::Config;
use hiddengems_core::contract::OnDelta;
use hiddengems_core::rag::{AnswerOptions, AnswerOutcome};

use super::stream::free_model;

/// Command-line tuning for one ask.
#[derive(clap::Args, Debug, Default)]
pub struct AskOptions {
    /// Upper bound on generated tokens
    #[arg(long = "max-tokens", value_name = "N")]
    pub max_tokens: Option<u32>,
    /// Sampling temperature override
    #[arg(long = "temperature", value_name = "F")]
    pub temperature: Option<f32>,
    /// Cosine similarity floor for the retrieval step
    #[arg(long = "min-sim", value_name = "F", allow_negative_numbers = true)]
    pub min_sim: Option<f32>,
    /// Answer in this language: a code such as en, de or pt-BR, or an English name
    #[arg(long = "language", value_name = "LANGUAGE")]
    pub language: Option<String>,
    /// Answer only from these document ids, never from general knowledge
    #[arg(long = "doc", value_name = "ID")]
    pub doc: Vec<String>,
}

/// Runs `hgem ask <question>`; returns the process exit code. `ask_stream` is the same
/// implementation under the `hgem ask-stream` spelling (roadmap command pair).
pub fn run(
    config: &Config,
    question: &str,
    json: bool,
    options: AskOptions,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if options.max_tokens == Some(0) {
        anyhow::bail!("`--max-tokens` must be greater than 0");
    }
    if let Some(temp) = options.temperature
        && !(temp.is_finite() && temp >= 0.0)
    {
        anyhow::bail!("`--temperature` must be a finite non-negative number");
    }
    if let Some(sim) = options.min_sim
        && !(sim.is_finite() && (-1.0..=1.0).contains(&sim))
    {
        anyhow::bail!("`--min-sim` must be a finite number between -1.0 and 1.0");
    }
    let language = options
        .language
        .as_deref()
        .map(super::language)
        .transpose()?;
    let engine = super::open_engine(config, offline)?;
    for id in &options.doc {
        if engine.store().source_head(id)?.is_none() {
            anyhow::bail!("no document {id} in the index (`hgem search` prints ids)");
        }
    }
    let defaults = engine.answer_options();
    let answer_options = AnswerOptions {
        max_tokens: options.max_tokens,
        temperature: options.temperature,
        min_similarity: options.min_sim.unwrap_or(defaults.min_similarity),
        response_language: language.map(|language| language.to_string()),
        document_ids: options.doc,
        ..defaults
    };

    if json {
        let mut ignore = |_: &str| Ok(());
        let outcome = super::block_on(engine.ask(question, &[], answer_options, &mut ignore))?;
        write_json(out, &outcome)?;
    } else {
        let outcome = super::block_on(stream(&engine, question, answer_options, out));
        if outcome.is_err() {
            // `hgem ask ... | head -1` ends here, with the model still at its next word.
            super::block_on(free_model(engine));
        }
        let outcome = outcome?;
        write_sources_footer(out, &outcome)?;
        writeln!(out).context("writing answer newline")?;
    }
    Ok(0)
}

/// Writes the answer to `out` as it is generated.
async fn stream(
    engine: &Engine,
    question: &str,
    options: AnswerOptions,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<AnswerOutcome> {
    let answer =
        async |on_delta: &mut OnDelta<'_>| engine.ask(question, &[], options, on_delta).await;
    super::stream::stream(out, answer).await
}

/// `--json`: `{outcome, text, citations}` with citations rewritten into the text.
fn write_json(out: &mut dyn std::io::Write, outcome: &AnswerOutcome) -> anyhow::Result<()> {
    let (kind, text, citations) = match outcome {
        AnswerOutcome::Grounded(resolved) => (
            "grounded",
            resolved.text.clone(),
            resolved
                .citations
                .iter()
                .map(|citation| {
                    serde_json::json!({
                        "document_id": citation.document_id,
                        "document_name": citation.document_name,
                    })
                })
                .collect::<Vec<_>>(),
        ),
        AnswerOutcome::General(text) => ("general", text.clone(), Vec::new()),
        AnswerOutcome::NoAnswer => (
            "no_answer",
            hiddengems_core::rag::NO_ANSWER_FOUND.to_owned(),
            Vec::new(),
        ),
    };
    let payload = serde_json::json!({
        "outcome": kind,
        "text": text,
        "citations": citations,
    });
    writeln!(
        out,
        "{}",
        serde_json::to_string_pretty(&payload).context("serializing answer")?
    )
    .context("writing answer")?;
    Ok(())
}

/// Streaming footer: the resolved document names behind the `[doc: id]` markers that
/// were streamed verbatim.
fn write_sources_footer(
    out: &mut dyn std::io::Write,
    outcome: &AnswerOutcome,
) -> anyhow::Result<()> {
    let AnswerOutcome::Grounded(resolved) = outcome else {
        // General answers carry no citations; `NO_ANSWER_FOUND` already streamed.
        return Ok(());
    };
    if resolved.citations.is_empty() {
        return Ok(());
    }
    writeln!(out).context("writing answer footer")?;
    for citation in &resolved.citations {
        let name = citation
            .document_name
            .as_deref()
            .unwrap_or(&citation.document_id);
        writeln!(out, "source: {name} ({})", citation.document_id).context("writing citation")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use hiddengems::EngineOptions;

    use super::*;

    /// Fails from the `limit`-th write on, like a closed pipe.
    struct Pipe {
        written: Vec<u8>,
        limit: usize,
    }

    impl std::io::Write for Pipe {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.limit == 0 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.limit -= 1;
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    async fn ask_into(limit: usize) -> (Pipe, anyhow::Result<AnswerOutcome>) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            data_dir: dir.path().to_path_buf(),
            ..Config::default()
        };
        let options = EngineOptions {
            fake_search_model: true,
            fake_answer_model: true,
            ..EngineOptions::default()
        };
        let engine = Engine::open(config, options).await.unwrap();
        let mut pipe = Pipe {
            written: Vec::new(),
            limit,
        };
        let answer = stream(
            &engine,
            "What is a kayak?",
            engine.answer_options(),
            &mut pipe,
        )
        .await;
        (pipe, answer)
    }

    #[tokio::test]
    async fn the_answer_goes_to_the_given_writer() {
        let (pipe, answer) = ask_into(usize::MAX).await;
        let shown = String::from_utf8(pipe.written).unwrap();
        assert!(!shown.is_empty());
        assert_eq!(shown, answer.unwrap().text());
    }

    #[tokio::test]
    async fn a_closed_pipe_ends_the_answer() {
        let (_, answer) = ask_into(0).await;
        assert!(format!("{:#}", answer.unwrap_err()).contains("writing answer"));
    }
}
