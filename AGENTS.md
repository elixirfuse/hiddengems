# AGENTS.md

## Project overview

**hiddengems** is a cross-platform (macOS/Linux/Windows, macOS-first) Rust library + CLI (`hgem`) that searches, answers from and records on the user's own computer: a single offline-first process with optional API providers. A Tauri desktop app over the same library is in `src-tauri/` (Rust) and `ui/` (Svelte).

The documentation site, <https://elixirfuse.github.io/hiddengems/>, is `docs/` built with mdBook (`book.toml`, `theme/`). [pages.yml](.github/workflows/pages.yml) publishes it when those change on `main`. A new page needs a line in [docs/SUMMARY.md](docs/SUMMARY.md). From a page, link to files outside `docs/` with their full GitHub address, because a relative link breaks on the site.

For users: [docs/cli.md](docs/cli.md) documents every `hgem` command, setting and exit code, [docs/demo.md](docs/demo.md) is a tour of them, [docs/cli-examples.md](docs/cli-examples.md) has recipes, [docs/env.md](docs/env.md) every environment variable, [docs/library.md](docs/library.md) the library, `hiddengems-engine` on crates.io, [docs/pdf.md](docs/pdf.md) how PDFs are read and embedded, and [docs/benchmarks.md](docs/benchmarks.md) has model timings. Update `docs/cli.md` in the same change as a command or option, and `docs/env.md` in the same change as an `HG_*` variable. Update `docs/library.md` in the same change as the public API of `crates/hiddengems`; `cargo test` compiles its examples, and those in [docs/library-examples.md](docs/library-examples.md) and [docs/README.md](docs/README.md), the front page of the site. Add what users will notice to `Unreleased` in [CHANGELOG.md](CHANGELOG.md). [docs/release.md](docs/release.md) is how to release.

Use [schema/](schema/README.md) as the source of truth for storage and configuration formats. Project specs and planning docs live in `scratch/docs/` (gitignored, separate repo).
- `scratch/docs/20-rust-spec.md` — hard invariants, shared contracts, config precedence, feature flags (read first).
- `scratch/docs/roadmap.md` — phase sequencing, crate layout, known defects & gaps, progress log.
- `scratch/docs/21-track-file-indexing.md` — Track A (`IDX-0..22`).
- `scratch/docs/22-track-audio.md` — Track B (`AUD-0..11`).
- `scratch/docs/23-track-engine.md` — inference engines (`ENG-*`): Core ML, ONNX Runtime, llama.cpp choices and measurements.
- `scratch/docs/01-13` — research notes and model pins (`08-models.md`). They describe another product: never copy names or text from them.

## Schema changes

- Read [schema/README.md](schema/README.md) before changing persistence or configuration. `schema/sqlite.sql` reflects applied migrations. `schema/sqlite.target.sql` includes proposed Track B additions. A proposal does not authorize implementation.
- Get explicit user permission before changing a schema, adding a migration or changing a persisted format. If the user already authorized the specific change, proceed. Otherwise, explain the proposed change and its effect on existing data, then wait for approval.
- For approved SQLite changes, add a new `crates/hg-core/migrations/V{n}__{name}.sql` file. Never edit an applied migration. Follow the [regeneration and test commands](schema/README.md#updating-sqlite) to refresh both snapshots. Only edit the proposal below the Track B marker by hand.
- Update the affected `schema/config.schema.json`, `schema/manifest.schema.json`, `schema/kv-keys.md` and `schema/README.md` files alongside the implementation and tests in the same change set.

## Workspace layout & dependencies

Cargo workspace (`edition = "2024"`, `resolver = "3"`):

| Path | Package | Role |
|---|---|---|
| `crates/hiddengems` | `hiddengems-engine` (code says `hiddengems::`) | The library a program uses: `Engine` (ingest, index, search, ask, translate, list, remove, watch folders) over core and providers, and the code that builds the providers |
| `crates/hg-core` | `hiddengems-core` | Domain types, contracts, errors, config, parser registry, chunkers, SQLite store, models, index, rag, shared ONNX environment (feature `onnx`) |
| `crates/hg-providers` | `hiddengems-providers` | `EmbeddingProvider` / `GenerationProvider` impls + `ProviderChain`. Core ML embedder behind `local-coreml` (Apple silicon) |
| `crates/hg-audio` | `hiddengems-audio` | Capture (microphone and system sound), VAD, ASR, who spoke, crash-safe sessions |
| `crates/hg-cli` | `hiddengems` | Binary `hgem`: ingest, remove, ignore, search, ask, translate, reindex, config, setup, models, status, stats, gc, plus `record`, `transcribe`, `meetings`, `insights` and `speakers` (feature `audio`), `map` (feature `docmap`) and `serve` (feature `serve`, needs `protoc`). Prints what `hiddengems` returns. |
| `ui/` | `hiddengems-ui` (npm) | Desktop interface. Read [ui/README.md](ui/README.md) before changing it |
| `src-tauri/` | separate Cargo workspace | Desktop shell and its commands, see its `README.md` |
| `docs/`, `theme/` | | User documentation, also the source and look of the documentation site |
| `schema/` | | SQLite snapshots, config and model manifest schemas, key-value registry |
| `crates/hg-core/migrations/` | | Checksum-verified SQL migrations applied by `refinery` |
| `tests/golden/` | — | Byte-exact fixtures (LF-preserved via `.gitattributes`). |

Dependency direction:
- `hg-cli`, `src-tauri` -> `hiddengems` -> `hg-providers`, `hg-audio` (feature `meetings`), `hg-core` (never reverse, and never `src-tauri` -> `hg-cli`)
- `hg-providers` -> `hg-core` (never reverse)
- `hg-audio` -> `hg-core` (never reverse)

Do not declare unused dependencies in `Cargo.toml` — add crates with the task that uses them. `rusqlite` is pinned to `0.40` because `refinery 0.10` requires `<=0.40` and both must share one `Connection` type; `features = ["bundled"]` already includes FTS5.

## Hard invariants (do not violate)

1. **One embedding space per index**: every row records `<provider>/<model>@<dims>`; reject mismatches with `Error::DimMismatch`.
2. **L2 normalization at write time** for local embedders (dot product == cosine). API providers normalize only if the API does not already.
3. **Task prefixes on local embeddings** live in one constant module; API providers ignore `TaskHint`.
4. **Self-describing chunk rows**: chunk text is stored beside its embedding, joined by `document_id`.
5. **`document_id` is the universal join key** across documents, chunks, citations, meetings, and map.
6. **Persist per-document chunk params** (`max_tokens_per_chunk = 480`, `chunk_overlap = 5` defaults) in `doc_state`, and what the limit counted (`chunker`).
7. **Re-index is delete-then-insert under one transaction**, guarded by `content_hash` per `(rag_engine, embedding_model_id)`.
8. **Vector blobs are raw little-endian `f32`** (no header).
9. **Local-first**: no network call at index time unless an API provider is configured.
10. **Content is stored once** in `documents`; `fts` is an external-content FTS5 table kept in sync via triggers (`documents_fts_insert/update/delete`).
11. **Cross-platform core**: no OS-only APIs in `hg-core`; platform-specific capture/keyring live behind traits.

## Key conventions

- **Contracts (`crates/hg-core/src/contract.rs`)**: mirror `20-rust-spec.md` verbatim. Mark any spec additions with `not in spec 20`.
- **Errors (`crates/hg-core/src/error.rs`)**: `thiserror` enum with six sources (`Io`, `Parse`, `Provider`, `Store`, `DimMismatch`, `Config`). Do not swallow unknown binary formats — fail with `ParseErrorKind::Unsupported`.
- **Config (`crates/hg-core/src/config/`)**: precedence is CLI flags > `HG_*` env > nearest ancestor `hiddengems.toml` > user config dir > defaults. Unknown keys are rejected (`deny_unknown_fields`); layers apply atomically.
- **Timestamps**: ms epoch everywhere except `chunks.expires_at`, which is unix seconds.
- **Line endings**: LF everywhere (`.gitattributes`). Keep golden fixtures byte-exact.
- **File size limit (<= 400 lines)**: keep every `.rs` file under **400 lines**. If a file approaches or exceeds 400 lines, stop and refactor it into focused submodules (e.g., splitting a file into a module directory with `mod.rs` + cohesive submodules, or splitting integration tests by concern) before adding more code.
- **Task protocol**: one `IDX-*` / `AUD-*` task per change set; record deviations in the track doc's `Notes` section and update `scratch/docs/roadmap.md`.

## Gotchas

Interface gotchas, with the reasons, are in [ui/README.md](ui/README.md).

- **More than one agent may be working in this checkout.** Run `git status` before you start and before you commit. Stage explicit paths, never `git add -A`. Leave files you did not change alone, and do not switch branches without telling the other session.
- **Looking at a library creates one.** `hgem status` writes an empty database when the data directory has none. For experiments set `HG_DATA_DIR` to a temporary folder and `HG_MODELS_DIR` to the real models.
- **`cargo test --workspace` does not cover `src-tauri/`, `ui/`, or optional features.** Run their own checks, below.
- **Run cargo for the app from inside `src-tauri/`.** Its `.cargo/config.toml` keeps the two copies of ggml (whisper.cpp and llama.cpp) apart.
- **Only `--config tauri.release.conf.json` bundles ONNX Runtime**, debug bundles included. Without it, a normally opened app cannot search.
- **Core ML falls back to ONNX silently**, by design: during its first setup (about 25 s for each new program, then passages and questions both work), over 512 tokens, and after any error. A benchmark or test must prove which one answered, for example by comparing vectors: a bit-identical vector came from ONNX. `RUST_LOG=local_coreml=debug` also shows it.
- **Never copy text from another product into the repository,** neither prompts, documents, log messages nor names of tables and functions: it belongs to someone else, and this repository and its crates are published. Write our own, and compare the answers of the real model before and after.
- **New behavior belongs in `crates/hiddengems`, not in a command.** `hg-cli` parses arguments and prints. Code in `hiddengems` never prints, reads no `HG_*` variable outside `EngineOptions::from_env`, and never blocks an async caller (use `blocking`).
- **The app shows its own words for some failures.** `src-tauri/src/ingest.rs` matches on `SkipReason`, `ParseErrorKind` and `ENCRYPTED_PDF`, never on printed text. Keep it that way.
- **A parser that gives other text for the same file needs `PARSERS` raised** in `crates/hiddengems/src/ingest/stamp.rs`. Watched folders skip files whose size and time did not change, so without it they keep the old text.
- **A folder can be gone for a while.** An unplugged drive or a refused permission must never look like deleted files. Use `Engine::prune_watched`, which knows the difference.
- **macOS holds the call that first opens a folder until someone answers its prompt.** For watched folders that is `Engine::watch_changes`. Tell the page what is going on before such a call, and hold no lock during it.
- **In the app, take `app.user_turn()` before changing the library**, never `importing` or `writing` directly. Background reading makes room for it.
- **`hgem` uses Core ML only after `hgem setup`, and only for more than 8 passages** (`EngineOptions::short_lived`). Never let a command start the first setup on the side: each one that ends early leaves 260 MB in `~/Library/Caches/<program>`, and loading takes a second, longer than a search on ONNX.
- **Open ONNX sessions with `hiddengems_core::onnx::session`,** never with `Session::builder`. `parakeet-rs` turns on `api-22` of `ort` for the whole program, and a session then chooses Core ML on macOS, which cannot run the search model. Only the `real_*` tests notice.
- **A published crate holds only its own folder.** A file that non-test code reads at build time has to be inside the crate. `cargo package --workspace` finds the ones that are not.
- **Never write a version by hand.** `scripts/release-version.sh set X.Y.Z` knows all the places. See [docs/release.md](docs/release.md).
- **llama.cpp is in the default features of `hiddengems`.** Building the workspace needs cmake and libclang, and on macOS `export SDKROOT=$(xcrun --show-sdk-path)`.
- **`llama-modules` needs `mkdir -p target/<profile>/build/deps` first.** `llama-cpp-sys-2` 0.1.161 copies its libraries there, and cargo 1.100 no longer makes that folder. The releases for Windows and Linux are built this way.
- **`hgem models gc` deletes every downloaded model without a reference.** Code that loads a model from the models folder must call `models::reserve` first.
- **The browser preview is not the app.** It is Chromium with sample data. Test window, permission and theme changes in the real webview.
- **Every Tauri window call needs its own permission** in `src-tauri/capabilities/default.json`. Check whether `core:window:default` already has it. A missing one only rejects the promise, which is easy to miss.
- **The webview floor is Safari 16 (macOS 13).** Check newer CSS and JavaScript features against that.
- **[DESIGN.md](DESIGN.md) is the source for the interface's look.** Update it in the same change as `ui/src/app.css`. `.impeccable/design.json` is generated.

## Verification commands

Run before concluding any change. On macOS first run `export SDKROOT=$(xcrun --show-sdk-path)`:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

After touching how PDF pages are drawn. On macOS the block above leaves out the renderer for Windows and Linux:

```bash
cargo clippy -p hiddengems-core --all-targets --features pdf-pages,ocr -- -D warnings
cargo test -p hiddengems-core --features pdf-pages,ocr --lib pdf_
```

After touching `map`, `serve` or shared CLI code:

```bash
cargo clippy -p hiddengems --all-targets --features docmap,serve -- -D warnings
cargo test -p hiddengems-core --features docmap --test docmap
cargo test -p hiddengems --features docmap,serve --test map_cli --test serve_cli
```

After touching `crates/hiddengems` (needs cmake; on macOS first run `export SDKROOT=$(xcrun --show-sdk-path)`), and also the `src-tauri/` checks below:

```bash
cargo clippy -p hiddengems-engine --all-targets --features local-llama,ocr,keyring,local-coreml,watch -- -D warnings
cargo test -p hiddengems-engine --features local-llama
cargo test -p hiddengems-engine --features watch
```

After touching meetings, recording or `hg-audio`:

```bash
cargo clippy -p hiddengems-audio --all-targets --features audio,asr-parakeet,asr-external,speakers,diar-ecapa -- -D warnings
cargo test -p hiddengems-audio --features audio,asr-parakeet,asr-external,speakers,diar-ecapa
cargo clippy -p hiddengems --all-targets --features cuda -- -D warnings
cargo test -p hiddengems-engine --features record
cargo test -p hiddengems --features audio --test speakers_cli
```

After touching `docs/` or `theme/` (writes the ignored `book/`; needs mdBook 0.5.4):

```bash
mdbook build
cargo test -p hiddengems-engine --doc
```

After touching model downloads:

```bash
cargo clippy -p hiddengems --all-targets --features pirateface -- -D warnings
cargo test -p hiddengems --features pirateface --lib pirateface
```

For `src-tauri/`, from inside that folder. On macOS first run `export SDKROOT=$(xcrun --show-sdk-path)`:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`src-tauri/tests/real_*.rs` run the real models and are ignored by default. Each file says what it needs.

For `ui/`:

```bash
npm --prefix ui run check
npm --prefix ui test
npm --prefix ui run build
```

CI (`.github/workflows/ci.yml`) runs the first block, `cargo build --workspace`, the `watch` tests and the provider features on `macos-15`, `ubuntu-24.04`, and `windows-2022`. It only compiles `ocr`, `audio` and `asr-external`. `docmap` and `serve` are tested on Linux, `ui/` and `src-tauri/` on macOS. It does not check `vulkan` and `llama-modules` (only `release.yml` builds those), `pirateface`, `speakers` or `record`.
