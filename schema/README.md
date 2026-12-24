# Storage formats

[Refinery migrations](../crates/hg-core/migrations/) define the live SQLite database. The files here let you inspect the current store in a disposable database.

| File | Scope |
| --- | --- |
| [sqlite.sql](sqlite.sql) | Generated schema after V0001, the only migration so far |
| [sqlite.target.sql](sqlite.target.sql) | Standalone copy of the current schema followed by any proposed-but-unapplied additions (none at the moment) |
| [config.schema.json](config.schema.json) | JSON Schema for a parsed `hiddengems.toml` layer |
| [manifest.schema.json](manifest.schema.json) | JSON Schema for `models/manifest.json` |
| [kv-keys.md](kv-keys.md) | Keys, value shapes, units and implementation status |

## Updating SQLite

Add a migration for any live change. Refinery verifies checksums of applied migrations. Both snapshots omit migration history, SQLite internals, implicit indexes and FTS5 shadow tables. Use `Store::open` for application databases. To inspect either file, enable foreign keys on a fresh SQLite connection with FTS5 and load just that file.

From the repository root, regenerate and verify after a migration change.

```sh
cargo test -p hiddengems-core --test store_schema regenerate_sqlite_snapshots -- --ignored --exact
cargo test -p hiddengems-core --test store_schema --test schema_target
```

The [drift test](../crates/hg-core/tests/store_schema.rs) migrates an in-memory store and compares the version and ordered `sqlite_master` SQL with the snapshot. Regeneration preserves everything below the Track B marker in the target. Edit only that section by hand. Remove any definitions promoted to migrations before checking the target again.

## Tables

| Tables | What they hold |
| --- | --- |
| `documents`, `fts` | One copy of the text of each document, and the full-text index over it. |
| `chunks`, `doc_state` | Passages, each with its vector, and how a document was cut and embedded. |
| `file_locations`, `file_stamps`, `watched_folders`, `ignored` | Which file a document came from, what files in watched folders looked like, and what stays out. |
| `translations` | Saved translations of documents. |
| `meetings`, `segments`, `meeting_texts`, `meeting_files` | A meeting, its lines, its whole text, and the documents that belong to it. |
| `meeting_notes`, `meeting_answers` | Notes as written (`draft`) and as finished by a model (`finished`), and questions asked about a meeting. |
| `speaker_profiles`, `meeting_speakers` | Voices, and who spoke in which meeting. |
| `map_points`, `map_topics`, `map_links` | The document map of `hgem map` (IDX-16, feature `docmap`). A rebuild replaces all three in one transaction and records the embedding space under the [`map/embedding_model_id`](kv-keys.md) kv key. |
| `everything_rows`, `everything_text`, `everything_fts` | Search over documents, lines, meetings and notes together. |
| `kv` | JSON values, see [kv-keys.md](kv-keys.md). |

A library from before the first release has other tables and is refused, because its migrations are not in this program.

## Storage rules

- Join document data by `document_id`. Re-index in one transaction, checking the content hash, engine, model, chunk settings and chunker. Defaults are 480 tokens and 5 overlap.
- `doc_state.chunker` says what the chunk limit counted: `tokens`, `characters` (the fallback without a tokenizer), `words`, or `whole` for an image, which is one passage. NULL is unknown. A document is indexed again when its chunker differs from the current one, except that `characters` never replaces another.
- Keep one embedding space per index, identified by `<provider>/<model>@<dims>`. Normalize local embeddings at write time. Store raw little-endian f32 values, four bytes each.
- `documents.picture` is NULL for pictures and PDFs: they are read from disk when indexed.
- `watched_folders` lists the folders to keep up to date, by canonical path. None is inside another. The list is not in `hiddengems.toml`, because a project's settings file must not be able to add a folder to read.
- `ignored` lists what stays out of the library: a `path` (canonical, with everything below it) or a `pattern` (one name as in a gitignore file, at any depth, without regard to letter case). `kind` is stored because a folder can be called `[2024]`. Like `watched_folders` it is not in `hiddengems.toml`.
- `file_stamps` says what a file in a watched folder looked like when it was last read: size, modified time in nanoseconds (taken before reading), and `reader`, the settings that decide what reading gives. A file that still matches is not opened. `outcome` is `indexed`, `unreadable`, or `removed` for one that was taken out of the library by hand and must not come back by itself. An `indexed` row counts only while `file_locations` has the file too. Rows go when the file is gone or its folder is no longer watched.
- `translations` holds at most one translation of a document per language and goes with it. `documents` keeps the original. `source_text_hash` is the sha256 of the `documents.text` it was made from, not of the file: when they differ the translation is out of date. No full-text or vector index covers it, so the original does not come up twice.
- Use epoch milliseconds except for `chunks.expires_at` (epoch seconds). Segment start and end are offsets in milliseconds from the event start.

## Meetings and search

A meeting can exist without indexed files. Deleting it removes its segments, text, answers and links to documents. Notes survive with a null `meeting_id`. Indexed documents have their own lifecycle. `meeting_notes.style` is `short`, `normal` or `detailed`. A voice's fingerprint (256 floats) needs consent, and forgetting it clears the centroid but keeps the name. `named` is 0 while the name is a made-up nickname. `meeting_speakers` says who spoke in a meeting: `speaker` is the label in `segments.speaker` (`You`, `Speaker 1`), `profile_id` the voice that names it, so a new name reaches every meeting without touching a segment. A meeting without rows has not been worked out, and its lines carry the channel. Deleting a meeting deletes the voices that only it had, unless someone named them.

`everything_fts` indexes documents, segment text, meeting texts and the headings, drafts and finished text of notes. `everything_rows` gives each of them a row ID, and the `everything_text` view supplies the text for display and rebuilds. Triggers keep the index in step. Links between meetings and documents carry no text and need no fifth kind. The index of documents alone, `fts`, stays available. [Tests](../crates/hg-core/tests/schema_target.rs) cover edits, cascades, rebuilds and voiceprint constraints; segments are insert-only through the store API.

## JSON Schema limits

Both schemas use Draft 2020-12. [Config](../crates/hg-core/src/config/settings.rs) rejects unknown keys. CLI flags override environment, project file, user file and defaults in that order. Rust handles project trust, TOML types and cross-field checks such as overlap below chunk size and backoff cap at least the base delay.

## Generation selection

By default, `hgem ask` uses only `local-llama`. Credentials alone never enable cloud fallback. Set `generation_provider` or `HG_GENERATION_PROVIDER` to pin a single generator. To permit fallback, explicitly set `providers.chain.generation` to the ordered list of permitted providers. The highest layer that sets either selector wins. A single provider wins a tie within one layer. The built-in list describes the available default order and stays inactive until explicitly configured.

`--offline` excludes HTTP providers, including Ollama and `external` servers, even on loopback. Local GGUF generation requires the `local-llama` build feature, which `hgem` has by default. Under `providers.local_llama`, configure a tier or explicit GGUF path. Files that still name the removed provider `llama-server`, `server_url` or `server_binary` are refused with a message that says what to use instead. Relative `model_path` values resolve beside the declaring configuration file. Generation usage lands in the `ledger/gen/<provider>` [kv keys](kv-keys.md).

## External servers

`embedding_provider = "external"` uses `[providers.external_embedding]`, `generation_provider = "external"` uses `[providers.external_answers]`, and `audio.asr.provider = "external"` uses `[providers.external_speech]`: any server with the OpenAI `/embeddings`, `/chat/completions` or `/audio/transcriptions` API. The sections are optional and hold `base_url` and `model`; the first also takes `dimensions`. Vectors are normalized on arrival and recorded as `external/<model>@<dims>+norm`, without the address, so the same model can move to another server. After changing the model, `hgem reindex` replaces every vector in one transaction. An automatically discovered project file can set neither these sections, the provider keys nor `audio.asr.provider`, because they decide where files and recordings go. `HG_EMBEDDING_URL`, `HG_ANSWER_URL` and their options also select the provider, unless the same layer names another. API keys are never in this file: they come from the system keychain (service `hiddengems`, account `server <address>`, only with the `keyring` feature), else from `HG_EMBEDDING_API_KEY`, `HG_ANSWER_API_KEY` or `HG_SPEECH_API_KEY`.

`hgem config set` and the desktop app write the user file through `config::edit_file`, which keeps comments and unrelated keys and refuses a result that does not load.

## Indexing and model settings

The `indexing.vision_tokens_per_image` key (IDX-9) is the requested per-image vision-token budget for image embedding (default 768, the largest budget the model card lists). The pipeline clamps it to the configured embedding provider's encoder capacity and says so. The local search model uses 70, 140 or 280, the largest within this number, once the optional `embeddinggemma-2-vision` set is installed. It is unused while a provider in the chain is text-only.

The `indexing.pdf_render_dpi` (default 150, capped at 600) and `indexing.ocr_language` (default `eng`) keys (IDX-11) drive the visual-PDF path: text-less pages are drawn at the DPI, the model `embeddinggemma-2-vision` embeds the pictures, and tesseract reads them with the language model. Both keys are read regardless of build features. The DPI takes effect when that model or tesseract is there, the language only with tesseract, which needs the `ocr` feature and is found through `HG_TESSERACT_BIN`, then the `PATH`. Drawing needs nothing installed: macOS does it itself, other systems use the built-in `hayro`. With the `ocr` feature a pdfium library is preferred when there is one (`HG_PDFIUM_PATH`/`PDFIUM_PATH`, `<data_dir>/lib`, beside the binary, then the OS library path). A missing engine is a message in the log, never an error.

## Audio settings

The `[audio]` keys (track 22, AUD-0) are read regardless of build features and take effect when hgem is built with the `audio` feature. `audio.device` (default empty = OS default input) selects the capture device by case-insensitive substring. `[audio.vad]` carries the segmenter's numbers: `start_threshold` (0.5) opens a segment, `end_threshold` (0.35, hysteresis) starts counting silence, `prefill_ms` (200) keeps audio before an onset, `silence_close_ms` (800) closes a segment, `max_segment_ms` (30000) force-closes mid-speech. `[audio.asr]` selects the backend: `provider` (`parakeet` default, which gives way to whisper.cpp where only that is installed or for a language it does not know; `whisper`; `external` with its own [settings](#external-servers), `litertlm` P6 stub), `model` (backend discovery selector, empty = discover), `language` (empty = auto-detect), `interim` (emit partials while a segment is open). `speakers` decides what happens to voices after a meeting: `meeting` tells them apart as Speaker 1 and 2 and stores nothing about them, `remember` stores a fingerprint of each so that the next meeting knows them, `off` keeps the channel labels. Empty means that nobody has decided yet, and works like `meeting`. A project file that was found automatically cannot set it. Backends are built by `hiddengems-audio` from the models dir; a missing model is an explicit "unavailable" error or event, never a panic. Rendered page bytes are derived artifacts and are not persisted, and neither is the original file.

### Recorded audio

The desktop app keeps recorded speech in `<data_dir>/audio/<event_id>/` until its text is stored: 16-bit mono WAV files named `<start_ms>-<end_ms>-<channel>-<tries>.wav`, and a `lock` file held by the program that records or recovers the meeting. On Unix only the user can read them. A file is deleted right after its text is committed, the folder after its last file, and both when the meeting is deleted. After a crash or a failed transcription, the app transcribes what is left the next time it opens. Audio that ends the program three times while it is transcribed is deleted. Deleting is an ordinary file deletion: the bytes are not overwritten, and a backup made in between has a copy.

The `[map]` keys (IDX-16) steer the document map: `edge_min_similarity` (default 0.5) is the cosine floor for links, of which each document starts at most ten, to its nearest documents, `k_min`/`k_max` (2/8) bound the seeded k-means cluster count chosen by mean silhouette (ties to the smaller k), and `seed` (0) drives the splitmix64 k-means initialization, so equal seeds reproduce the clusters bit for bit. The projection itself is a deterministic PCA (no usable Rust UMAP exists, and PCA is bit-reproducible). Like the `[indexing]` keys these are read regardless of build features and take effect under the `docmap` feature. There are no `HG_*` variables for them.

The `[serve]` keys (IDX-19) configure the `hgem serve` gRPC surface (contract `crates/hg-cli/proto/hiddengems.proto`, feature `serve`): `bind` (default `127.0.0.1`) and `port` (default 50051) address a TCP loopback listener — `Config::validate` refuses any non-loopback bind because the gRPC surface is plaintext (local-first), and `uds_path` (unset by default) serves a Unix domain socket INSTEAD of TCP (a socket nobody listens on, as a crashed run leaves, is replaced at serve time, and any other existing file or a live socket is an error). An auto-discovered project file cannot set `[serve]`, since the path names a file to create. Like the `[map]` keys these are read regardless of build features and take effect under the `serve` feature. There are no `HG_*` variables for them.

[ModelManifest](../crates/hg-core/src/models/mod.rs) writes version 1 when recording a file. Its reader accepts other unsigned 32-bit versions and unknown fields. It defaults missing `files` and `references` to empty collections. The writer forms each key from the repository and remote path.

Since IDX-17 the manifest also carries a `models` map keyed by the model id (the directory slug): each record holds the `revision` the files were resolved from, the `files` keys the set owns, and `references` — the holder names whose list length is the refcount. `hgem models download` writes the record; `hgem ingest`/`hgem search`/`hgem ask` register the `index` holder when the local ONNX embedder builds (and the `local-llama` chain registers `generate` for a GGUF tier). `hgem models remove` refuses while `references` is non-empty unless `--force`, and `hgem models gc` deletes unreferenced tracked models plus stale `.part` partial downloads. `hgem models download` and `hgem models verify` check files against the SHA-256 pinned in code, not against the manifest, which records no hash. All manifest mutations run under the advisory `.manifest.lock` file in the models dir. A download holds `.download-<id>.lock` instead while files arrive, which `gc` and `remove` respect, and takes the manifest lock only to record the result (std `File::lock`; lock files are never deleted). The format is additive: readers default missing `models`, `files` and `references` to empty collections, so pre-IDX-17 manifests load unchanged.
