# Library Examples (`hiddengems-engine`)

Complete Rust examples for `hiddengems-engine` (imported in code as `hiddengems`), covering local RAG, recursive vs. non-recursive ingestion, asking questions, translations, and cloud/custom API providers.

For the full API overview and feature flags, see [The `hiddengems` library](library.md).

```toml
[dependencies]
hiddengems-engine = "0.1"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

---

## 1. Local RAG: open, ingest, search, and ask

```rust,no_run
use std::ops::ControlFlow;
use hiddengems::{
    AnswerOutcome, Config, Engine, EngineOptions, FileOutcome, IngestEvent, SearchOptions,
};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let config = Config {
        data_dir: "/tmp/hiddengems-local".into(),
        offline: true, // Guarantee local-only models
        ..Config::default()
    };
    let engine = Engine::open(config, EngineOptions::default()).await?;

    // 1. Ingest a folder (recursive by default)
    let report = engine
        .ingest(&["./contracts".into()], |event| {
            if let IngestEvent::Finished(file) = event {
                if let FileOutcome::Indexed { document_id, chunks, .. } = &file.outcome {
                    println!("Indexed {} ({chunks} chunks) as {document_id}", file.path.display());
                }
            }
            ControlFlow::Continue(())
        })
        .await?;

    for (path, failure) in report.failures() {
        eprintln!("Failed {}: {}", path.display(), failure.error);
    }

    // 2. Semantic search
    let hits = engine
        .search("termination notice period", &SearchOptions {
            top_k: Some(5),
            min_similarity: Some(0.25),
            ..SearchOptions::default()
        })
        .await?;
    for hit in &hits {
        println!("[{:.2}] {} — {}", hit.score, hit.document_id, hit.text);
    }

    // 3. Ask a question with streaming output
    let answer = engine
        .ask("How much notice is required to end the lease?", &[], engine.answer_options(), &mut |delta| {
            print!("{delta}");
            Ok(())
        })
        .await?;

    if let AnswerOutcome::Grounded(resolved) = answer {
        println!("\n\nSources:");
        for c in resolved.citations {
            println!("- {} ({})", c.document_name.as_deref().unwrap_or("unknown"), c.document_id);
        }
    }
    Ok(())
}
```

---

## 2. Recursive vs. non-recursive ingestion & pruning

`Engine::ingest` recurses into subdirectories by default. Use `Engine::ingest_with_options` with `IngestOptions { recursive: false }` to ingest only top-level files in a directory.

```rust,no_run
use std::ops::ControlFlow;
use hiddengems::{Config, Engine, EngineOptions, IgnoreRule, IngestOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let engine = Engine::open(Config::default(), EngineOptions::default()).await?;

    // Non-recursive: only files directly inside ./inbox
    let inbox_opts = IngestOptions { recursive: false };
    let _report = engine
        .ingest_with_options(&["./inbox".into()], inbox_opts, |_| ControlFlow::Continue(()))
        .await?;

    // Recursive (default): ./archive and all subdirectories
    let archive_paths = vec!["./archive".into()];
    let _report = engine
        .ingest(&archive_paths, |_| ControlFlow::Continue(()))
        .await?;

    // Remove index entries for files deleted from ./archive
    let pruned = engine.prune(&archive_paths).await?;
    println!("Pruned {} deleted documents", pruned.removed.len());

    // Ignore all CSVs going forward (and remove existing CSV entries from the index)
    engine.ignore(&IgnoreRule::Pattern("*.csv".into())).await?;

    Ok(())
}
```

---

## 3. Asking questions: history, scoping, and passages

Use `AnswerOptions` to scope questions to specific documents, set a response language, or adjust sampling. Use `ask_with_passages` if you want to inspect the retrieved chunks before generation starts, and `ChatMessage` for multi-turn conversation history.

```rust,no_run
use hiddengems::{
    AnswerOptions, AnswerOutcome, ChatMessage, ChatRole, Config, Engine, EngineOptions,
};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let engine = Engine::open(Config::default(), EngineOptions::default()).await?;

    let history = vec![
        ChatMessage::new(ChatRole::User, "What is the office lease end date?"),
        ChatMessage::new(ChatRole::Assistant, "The office lease ends on 30 June 2029."),
    ];

    let options = AnswerOptions {
        document_ids: vec!["lease-e0572754db09".into()],
        response_language: Some("German".into()),
        temperature: Some(0.1),
        max_tokens: Some(512),
        ..engine.answer_options()
    };

    let outcome = engine
        .ask_with_passages(
            "And what is the notice period?",
            &history,
            options,
            &mut |passages| {
                eprintln!("Retrieved {} passages", passages.len());
            },
            &mut |delta| {
                print!("{delta}");
                Ok(())
            },
        )
        .await?;

    match outcome {
        AnswerOutcome::Grounded(ans) => println!("\n[Grounded, {} citations]", ans.citations.len()),
        AnswerOutcome::General(text) => println!("\n[General knowledge]: {text}"),
        AnswerOutcome::NoAnswer => println!("\nNo relevant answer found."),
    }
    Ok(())
}
```

---

## 4. Translating documents

`Engine::translate` streams a translation and caches it in SQLite; `Engine::add_translation` runs non-streaming batch translations.

```rust,no_run
use hiddengems::{Config, Engine, EngineOptions, Language, TranslateOutcome};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let engine = Engine::open(Config::default(), EngineOptions::default()).await?;
    let german = Language::new("de").expect("valid language");

    // Stream translation (set `again = true` to bypass cached translation)
    let outcome = engine
        .translate("lease-e0572754db09", &german, false, |chunk| {
            print!("{chunk}");
            Ok(())
        })
        .await?;

    match outcome {
        TranslateOutcome::Made(t) => println!("\nTranslated with {}", t.model_id),
        TranslateOutcome::Saved(t) => println!("\nReused cached translation ({} chars)", t.text.len()),
        TranslateOutcome::SameLanguage => println!("\nDocument is already in German"),
        TranslateOutcome::UnknownLanguage => println!("\nCould not detect source language"),
        TranslateOutcome::NotFound => eprintln!("\nDocument ID not found"),
        _ => {}
    }

    Ok(())
}
```

---

## 5. Using cloud APIs & custom OpenAI-compatible servers

Configure providers directly in `Config` and pass API keys via `EngineOptions` (or load them from `HG_*` environment variables with `EngineOptions::from_env()`).

### OpenAI or Google Gemini

```rust,no_run
use hiddengems::{Config, Engine, EngineOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    // OpenAI for both embeddings and answers
    let openai_cfg = Config {
        data_dir: "/tmp/hiddengems-openai".into(),
        embedding_provider: "openai".into(),
        generation_provider: "openai".into(),
        ..Config::default()
    };
    let openai_opts = EngineOptions {
        openai_api_key: std::env::var("HG_OPENAI_API_KEY").ok(),
        openai_answer_model: Some("gpt-4o".into()),
        ..EngineOptions::default()
    };
    let _openai_engine = Engine::open(openai_cfg, openai_opts).await?;

    // Gemini for both embeddings and answers
    let gemini_cfg = Config {
        data_dir: "/tmp/hiddengems-gemini".into(),
        embedding_provider: "gemini".into(),
        generation_provider: "gemini".into(),
        ..Config::default()
    };
    let gemini_opts = EngineOptions {
        gemini_api_key: std::env::var("HG_GEMINI_API_KEY").ok(),
        gemini_answer_model: Some("gemini-2.5-pro".into()),
        ..EngineOptions::default()
    };
    let _gemini_engine = Engine::open(gemini_cfg, gemini_opts).await?;

    Ok(())
}
```

### Custom OpenAI-compatible server (Ollama `/v1`, LM Studio, vLLM, llama.cpp)

```rust,no_run
use hiddengems::{Config, Engine, EngineOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let mut config = Config {
        data_dir: "/tmp/hiddengems-external".into(),
        embedding_provider: "external".into(),
        generation_provider: "external".into(),
        ..Config::default()
    };

    config.providers.external_embedding.base_url = Some("http://127.0.0.1:1234/v1".into());
    config.providers.external_embedding.model = Some("text-embedding-nomic-embed-text-v1.5".into());

    config.providers.external_answers.base_url = Some("http://127.0.0.1:1234/v1".into());
    config.providers.external_answers.model = Some("qwen2.5-7b-instruct".into());

    let options = EngineOptions {
        embedding_api_key: None, // Set if your server requires a bearer token
        answer_api_key: None,
        ..EngineOptions::default()
    };

    let _engine = Engine::open(config, options).await?;
    Ok(())
}
```
