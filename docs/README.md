# hiddengems

Search the files, notes, and meetings on your computer by meaning and ask questions about them — locally, with EmbeddingGemma 2 and retrieval-augmented generation (RAG).

`hiddengems` ships as two developer-facing interfaces over the same SQLite index and local models:

- **CLI (`hgem`)** — index folders, run semantic or full-text search, ask questions, translate documents, and manage models from your terminal.
- **Rust library (`hiddengems-engine`)** — embed the full indexing, search, and RAG pipeline in your own Rust application (`use hiddengems::Engine`).

## Quickstart

### CLI (`hgem`)

Install with Homebrew (macOS Apple silicon & Linux x86_64) or download a release archive from [GitHub Releases](https://github.com/elixirfuse/hiddengems/releases/latest):

```bash
brew install elixirfuse/tap/hiddengems
```

Download the local models once, then index and query offline:

```bash
hgem setup
hgem ingest ~/Documents/contracts notes.md
hgem search "how do we end the lease"
hgem ask "How much vacation do I have?"
```

See [The `hgem` command](cli.md) for every command, flag, and configuration option, or [A tour of `hgem`](demo.md) for a 10-minute walkthrough.

### Rust library (`hiddengems-engine`)

Add `hiddengems-engine` to `Cargo.toml` (the crate is imported as `hiddengems`):

```toml
[dependencies]
hiddengems-engine = "0.1"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

Open an index, ingest files, and search:

```rust,no_run
use std::ops::ControlFlow;
use hiddengems::{Config, Engine, EngineOptions, IngestEvent, SearchOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let engine = Engine::open(Config::default(), EngineOptions::default()).await?;

    engine
        .ingest(&["contracts".into()], |event| {
            if let IngestEvent::Finished(file) = event {
                println!("{}: {:?}", file.path.display(), file.outcome);
            }
            ControlFlow::Continue(())
        })
        .await?;

    for hit in engine.search("how do we end the lease", &SearchOptions::default()).await? {
        println!("{:.2} {}", hit.score, hit.text);
    }
    Ok(())
}
```

See [The `hiddengems` library](library.md) for the full API guide, feature flags, and custom model providers.

## Where to go next

| Guide | Focus |
|---|---|
| [A tour of `hgem`](demo.md) | Ten-minute hands-on walkthrough of CLI indexing, search, Q&A, and meetings |
| [CLI examples & recipes](cli-examples.md) | Copy-paste recipes for local RAG, recursive ingest, Q&A, translations, and APIs |
| [The `hgem` command](cli.md) | Complete CLI reference: install, commands, providers, settings, exit codes |
| [Environment variables](env.md) | All `HG_*` environment overrides and precedence rules |
| [The `hiddengems` library](library.md) | Rust library API, feature flags, folder watching, and custom servers |
| [Library examples](library-examples.md) | End-to-end Rust examples for RAG, recursive ingest, Q&A, translations, and APIs |
| [How PDFs are read](pdf.md) | Text extraction, scanned page rendering, and OCR details |
| [Benchmarks & timings](benchmarks.md) | Model and indexing performance measurements |
