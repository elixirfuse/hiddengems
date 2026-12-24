# Environment variables

Environment variables (`HG_*`) sit above `hiddengems.toml` files and below command-line options:
defaults, user file, project `hiddengems.toml`, `HG_*` variables, command-line options.

An empty value counts as unset for paths and keys in `EngineOptions::from_env`, while config
variables such as `HG_DATA_DIR`, `HG_DB_PATH` and `HG_MODELS_DIR` reject empty values.

## Index, models and runtime paths

| Variable | Sets |
|---|---|
| `HG_DATA_DIR` | Folder for the index and, unless `HG_MODELS_DIR` is set, the `models` folder |
| `HG_DB_PATH` | SQLite database file for the index (default: `hiddengems.db` in `HG_DATA_DIR`) |
| `HG_MODELS_DIR` | Folder for downloaded models |
| `HG_ORT_DYLIB` | Path to the ONNX Runtime shared library |
| `ORT_DYLIB_PATH` | The same, when `HG_ORT_DYLIB` is not set. Without both, `hgem` looks beside itself, then in the system's library folders |
| `HG_PDFIUM_PATH`, `PDFIUM_PATH` | Path to the pdfium library, with the `ocr` feature (`HG_PDFIUM_PATH` wins; optional, as `hgem` can draw PDF pages without it) |
| `HG_TESSERACT_BIN` | Path to the `tesseract` binary, with the `ocr` feature |
| `HG_SILERO_VAD` | Path to the voice detection model, for recording. Wins over the one in the models folder |
| `HG_WHISPER_MODEL` | Path to a whisper.cpp model, in the desktop app. Wins over `audio.asr.model` |

## Providers, servers and keys

| Variable | Sets |
|---|---|
| `HG_OFFLINE` | Same as `--offline`: `1` or `0`, also `true`, `yes`, `on` and their opposites |
| `HG_EMBEDDING_PROVIDER` | Search provider: `local-onnx`, `ollama`, `openai`, `gemini` or `external` |
| `HG_EMBEDDING_URL`, `HG_EMBEDDING_MODEL` | [Your own model server](cli.md#use-your-own-model-server) for search. The URL also selects `external`, unless `HG_EMBEDDING_PROVIDER` is set |
| `HG_GENERATION_PROVIDER` | Answer provider: `local-llama`, `openai`, `gemini` or `external` |
| `HG_ANSWER_URL`, `HG_ANSWER_MODEL` | Your own model server for answers. The URL also selects `external`, unless `HG_GENERATION_PROVIDER` is set |
| `HG_EMBEDDING_API_KEY`, `HG_ANSWER_API_KEY`, `HG_SPEECH_API_KEY` | API keys for your own servers. A key in the system keychain wins when built with `keyring` |
| `HG_OPENAI_API_KEY`, `HG_GEMINI_API_KEY` | Cloud provider API keys (win over keychain entries; a key alone never turns a cloud provider on) |
| `HG_OPENAI_GEN_MODEL`, `HG_GEMINI_GEN_MODEL` | Which cloud model answers. Default `gpt-4o-mini` and `gemini-2.5-flash` |

## Search, chunking and configuration

| Variable | Sets |
|---|---|
| `HG_TOP_K`, `HG_MIN_SIMILARITY` | Search defaults (`retrieval.top_k`, `retrieval.min_similarity`) |
| `HG_CHUNK_TOKENS`, `HG_CHUNK_OVERLAP` | Passage size (`chunking.max_tokens_per_chunk`, `chunking.chunk_overlap`). The next `ingest` rebuilds the files it is given |
| `HG_TRUST_PROJECT_CONFIG=1` | Trust an auto-discovered project `hiddengems.toml` |
| `HG_DIMENSIONS` | Accepted and ignored, like the `dimensions` setting (the search model decides) |

## Downloads and logging

| Variable | Sets |
|---|---|
| `HF_TOKEN` | Your Hugging Face token, sent only to `huggingface.co`, when downloading models |
| `RUST_LOG` | Log output in detail, for example `RUST_LOG=debug`. Wins over `-v` |

## Testing and development

| Variable | Sets |
|---|---|
| `HG_EMBED_DUMMY=1`, `HG_GEN_DUMMY=1` | Fake models for tests. Do not index real files with them |
| `HG_TEST_*`, `HG_LIVE_*` | Overrides for this project's own test suites (model directories, mock URLs, live audio/PDF fixtures) |
