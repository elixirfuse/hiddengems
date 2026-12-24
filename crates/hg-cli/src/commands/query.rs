//! `hgem search` / `hgem stats` / `hgem status` (IDX-8): the query surface over the index.

use anyhow::Context;

use hiddengems::{SearchHit, SearchOptions};
use hiddengems_core::config::Config;
use hiddengems_core::contract::SourceType;
#[cfg(feature = "cuda")]
use hiddengems_core::onnx;
use hiddengems_core::store::Store;

/// The provider names the embed cost ledger keys can exist for (IDX-5/8:
/// `ledger/embed/<name>`).
const LEDGER_PROVIDERS: [&str; 5] = ["openai", "gemini", "ollama", "external", "mock"];
/// The provider names the generation ledger can exist for (IDX-14:
/// `ledger/gen/<name>`). `llama-server` is gone, but what it was used for still counts.
const GEN_LEDGER_PROVIDERS: [&str; 6] = [
    "local-llama",
    "llama-server",
    "openai",
    "gemini",
    "external",
    "mock",
];

/// Runs `hgem search <query>`; returns the process exit code.
#[allow(clippy::too_many_arguments)]
pub fn search(
    config: &Config,
    query: &str,
    k: Option<u32>,
    doc: &[String],
    min_sim: Option<f32>,
    json: bool,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if k == Some(0) {
        anyhow::bail!("`-k` must be greater than 0");
    }
    if let Some(sim) = min_sim
        && !(sim.is_finite() && (-1.0..=1.0).contains(&sim))
    {
        anyhow::bail!("`--min-sim` must be a finite number between -1.0 and 1.0");
    }
    let engine = super::open_engine(config, offline)?;
    let options = SearchOptions {
        top_k: k,
        min_similarity: min_sim,
        document_ids: doc.to_vec(),
    };
    let hits = super::block_on(engine.search(query, &options))?;

    if json {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .enumerate()
            .map(|(index, hit)| {
                serde_json::json!({
                    "rank": index + 1,
                    "score": hit.score,
                    "document_name": display_name(hit),
                    "document_id": hit.document_id,
                    "snippet": snippet(&hit.text),
                })
            })
            .collect();
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&rows).context("serializing hits")?
        )
        .context("writing hits")?;
    } else {
        for (index, hit) in hits.iter().enumerate() {
            writeln!(
                out,
                "{}. {:.4}  {:<24} {}",
                index + 1,
                hit.score,
                display_name(hit),
                snippet(&hit.text),
            )
            .context("writing hits")?;
        }
        if hits.is_empty() {
            writeln!(out, "(no hits)").context("writing hits")?;
        }
    }
    Ok(0)
}

/// Runs `hgem search --everything <query>`: unified FTS5 search without loading a model.
pub fn everything(
    config: &Config,
    query: &str,
    k: Option<u32>,
    doc: &[String],
    min_sim: Option<f32>,
    json: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if k == Some(0) {
        anyhow::bail!("`-k` must be greater than 0");
    }
    if !doc.is_empty() {
        anyhow::bail!("`--doc` cannot be used with `--everything`");
    }
    if min_sim.is_some() {
        anyhow::bail!("`--min-sim` cannot be used with `--everything`");
    }
    let store = Store::open(config.db_path()).context("opening the index")?;
    let limit = k.unwrap_or(config.retrieval.top_k);
    let hits = store.search_everything(query, limit)?;
    if json {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .enumerate()
            .map(|(index, hit)| {
                serde_json::json!({
                    "rank": index + 1,
                    "kind": hit.kind,
                    "id": hit.id,
                    "at": hit.at,
                    "snippet": snippet(&hit.text),
                })
            })
            .collect();
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&rows).context("serializing hits")?
        )
        .context("writing hits")?;
    } else {
        for (index, hit) in hits.iter().enumerate() {
            writeln!(
                out,
                "{}. {:<10} {:<24} {}",
                index + 1,
                hit.kind,
                hit.id,
                snippet(&hit.text),
            )
            .context("writing hits")?;
        }
        if hits.is_empty() {
            writeln!(out, "(no hits)").context("writing hits")?;
        }
    }
    Ok(0)
}

/// The name of a hit's document, falling back to its id.
fn display_name(hit: &SearchHit) -> &str {
    hit.document_name.as_deref().unwrap_or(&hit.document_id)
}

/// A single-line snippet: first ~120 chars, newlines collapsed to spaces.
fn snippet(text: &str) -> String {
    let mut line: String = text
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    if line.chars().count() > 120 {
        let cut = line.char_indices().nth(117).map_or(line.len(), |(i, _)| i);
        line.truncate(cut);
        line.push_str("...");
    }
    line
}

/// `hgem stats`: counts, database size, and the provider cost ledger from `kv`.
pub fn stats(config: &Config, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let store = Store::open(config.db_path()).context("opening the index")?;
    let chunks = store.chunk_count(None)?;
    let sources = store.source_counts()?;
    let source_count: u64 = sources.iter().map(|(_, count)| count).sum();
    let db_size = std::fs::metadata(config.db_path())
        .map(|meta| meta.len())
        .unwrap_or(0);
    let db = store.db_size().context("measuring the database size")?;

    writeln!(out, "chunks:          {chunks}").context("writing stats")?;
    writeln!(out, "documents:       {source_count}").context("writing stats")?;
    writeln!(out, "index size:      {}", human_bytes(db_size)).context("writing stats")?;
    writeln!(out, "index location:  {}", config.db_path().display()).context("writing stats")?;

    // IDX-15: where the bytes sit. Per-table numbers are payload estimates;
    // `hgem gc` + VACUUM is what shrinks the free part.
    writeln!(out, "database:").context("writing stats")?;
    writeln!(
        out,
        "  pages:            {} x {} B",
        db.page_count, db.page_size
    )
    .context("writing stats")?;
    writeln!(out, "  total:            {}", human_bytes(db.total_bytes))
        .context("writing stats")?;
    writeln!(
        out,
        "  free pages:       {} ({})",
        db.freelist_pages,
        human_bytes(db.free_bytes)
    )
    .context("writing stats")?;
    writeln!(
        out,
        "  sources:          {} (content + image bytes)",
        human_bytes(db.sources_bytes)
    )
    .context("writing stats")?;
    writeln!(
        out,
        "  chunk embeddings: {} (raw LE f32)",
        human_bytes(db.chunks_embedding_bytes)
    )
    .context("writing stats")?;
    writeln!(
        out,
        "  chunk text:       {} (text + metadata)",
        human_bytes(db.chunks_text_bytes)
    )
    .context("writing stats")?;
    writeln!(
        out,
        "  fts index:        {} (estimated)",
        human_bytes(db.fts_bytes)
    )
    .context("writing stats")?;

    writeln!(out, "ledger:").context("writing stats")?;
    for provider in LEDGER_PROVIDERS {
        let key = format!("ledger/embed/{provider}");
        if let Some(value) = store.kv_get(&key)? {
            writeln!(out, "  {provider}: {value}").context("writing stats")?;
        }
    }
    // Only once something was written down here (`hiddengems_audio::session::ledger`).
    if let Some(value) = store.kv_get("ledger/savings/local-asr")? {
        writeln!(out, "written down on this computer:\n  local-asr: {value}")
            .context("writing stats")?;
    }
    writeln!(out, "generation ledger:").context("writing stats")?;
    for provider in GEN_LEDGER_PROVIDERS {
        let key = format!("ledger/gen/{provider}");
        if let Some(value) = store.kv_get(&key)? {
            writeln!(out, "  {provider}: {value}").context("writing stats")?;
        }
    }
    Ok(0)
}

/// `hgem status`: where the index lives, schema version, embedding space, doc counts.
pub fn status(config: &Config, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let store = Store::open(config.db_path()).context("opening the index")?;
    writeln!(out, "index:           {}", config.db_path().display()).context("writing status")?;
    writeln!(out, "schema version:  {}", store.schema_version()?).context("writing status")?;
    match store.index_model_id()? {
        Some(model) => writeln!(out, "embedding model: {model}").context("writing status")?,
        None => writeln!(out, "embedding model: (index is empty)").context("writing status")?,
    }
    let sources = store.source_counts()?;
    let total: u64 = sources.iter().map(|(_, count)| count).sum();
    writeln!(out, "documents:       {total}").context("writing status")?;
    for (kind, count) in sources {
        writeln!(out, "  {:<10} {count}", source_type_name(kind)).context("writing status")?;
    }
    writeln!(out, "embedder:        {}", config.embedding_provider).context("writing status")?;
    match hiddengems::setup::core_ml_prepared(config, &super::engine_options()) {
        Some(true) => writeln!(out, "search runs on:  Neural Engine"),
        Some(false) => writeln!(out, "search runs on:  CPU, until `hgem setup` has run"),
        None => Ok(()),
    }
    .context("writing status")?;
    match hiddengems::generator::local_device(config) {
        Ok(Some(device)) => writeln!(out, "answers run on:  {device}"),
        Ok(None) => Ok(()),
        Err(error) => writeln!(out, "answers run on:  nothing: {error}"),
    }
    .context("writing status")?;
    #[cfg(feature = "cuda")]
    {
        let runtime = hiddengems::EngineOptions::from_env().onnx_runtime;
        let usable = onnx::environment(runtime.as_deref()).and_then(onnx::nvidia);
        match usable {
            Ok(()) => writeln!(out, "NVIDIA card:     used by hgem record"),
            Err(reason) => writeln!(out, "NVIDIA card:     not used: {reason}"),
        }
        .context("writing status")?;
    }
    Ok(0)
}

/// Human-readable byte count, shared by `hgem stats` and `hgem gc`.
pub(crate) fn human_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value >= KIB * KIB * KIB {
        format!("{:.1} GiB", value / (KIB * KIB * KIB))
    } else if value >= KIB * KIB {
        format!("{:.1} MiB", value / (KIB * KIB))
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn source_type_name(kind: u8) -> &'static str {
    match SourceType::from_u8(kind) {
        SourceType::Text => "text",
        SourceType::File => "file",
        SourceType::Image => "image",
        SourceType::Pdf => "pdf",
        SourceType::Transcript => "transcript",
        SourceType::Asset => "asset",
        SourceType::Note => "note",
        SourceType::DriveFile => "drive",
        SourceType::Other(_) => "other",
    }
}
