# CLI Examples & Recipes (`hgem`)

Practical recipes for building a local RAG pipeline, indexing folders recursively, asking questions, translating documents, and connecting cloud or self-hosted APIs with `hgem`.

For the full flag reference, see [The `hgem` command](cli.md).

---

## 1. Build a local RAG pipeline

Everything runs locally with zero network calls once the models are downloaded.

```bash
# 1. Download the local search (EmbeddingGemma 2) and answer (Gemma 3) models
hgem setup

# 2. Verify what models and hardware acceleration are active
hgem status

# 3. Index your files (local SQLite + FTS5 + vector embeddings)
hgem ingest ~/Documents/handbook ~/Documents/contracts

# 4. Search by meaning (semantic vector search)
hgem search "how do we terminate the lease?"

# 5. Ask a grounded question with citations (streams by default)
hgem ask "How much notice is required before ending the lease?" --offline
```

Passing `--offline` guarantees `hgem` never attempts a network call and uses only local providers (`local-onnx` / Core ML for search and `local-llama` for answers).

### Instant keyword search without loading a model

Use `--everything` for fast FTS5 full-text search across indexed documents, transcripts, segments, and notes without loading an embedding model:

```bash
hgem search "notice period" --everything -k 10
```

---

## 2. Recursive indexing & folder management

`hgem ingest` **recurses into subdirectories by default** and skips hidden files, `node_modules`, app packages, and any rules added with `hgem ignore`.

### Index recursively vs. top-level only

```bash
# Recursive (default): indexes ~/Documents/projects and all subfolders
hgem ingest ~/Documents/projects

# Top-level only: indexes files directly inside ~/Documents/inbox, ignoring subfolders
hgem ingest --no-recursive ~/Documents/inbox
```

### Ignore patterns and paths

Add gitignore-style name patterns or specific paths to keep them out of the index (and remove any already-indexed matches without touching files on disk):

```bash
# Ignore all CSVs and any folder named "drafts"
hgem ignore --pattern '*.csv' --pattern 'drafts/'

# Ignore a specific folder
hgem ignore ~/Documents/projects/archive

# List active ignore rules
hgem ignore

# Stop ignoring a pattern later
hgem ignore --remove --pattern '*.csv'
```

### Prune deleted files & remove specific documents

```bash
# Re-ingest a folder and remove index entries whose files were deleted from disk
hgem ingest ~/Documents/projects --prune

# Remove a single document by ID or path (keeps the file on disk)
hgem remove ~/Documents/projects/old-notes.md
```

> **Tip:** To experiment on a separate index without touching your main library, point `HG_DATA_DIR` at a temporary directory while keeping `HG_MODELS_DIR` pointed at your downloaded models:
>
> ```bash
> export HG_MODELS_DIR="$HOME/Library/Application Support/hiddengems/models"
> export HG_DATA_DIR="$(mktemp -d)"
> ```

---

## 3. Asking questions

`hgem ask` retrieves the top matching passages, builds a grounded prompt, and streams the answer with `[doc: <id>]` citations and a `source:` footer.

### Scope to specific documents

Use `--doc` (repeatable) with document IDs printed by `hgem ingest` or `hgem search`:

```bash
hgem ask "What is the renewal term?" --doc lease-e0572754db09 --doc addendum-4a12c901b112
```

### Tune retrieval and generation

```bash
# Require higher similarity, cap output length, and keep answers deterministic
hgem ask "Summarize the SLA penalties" \
  --min-sim 0.35 \
  --max-tokens 512 \
  --temperature 0.1
```

### Answer in a specific language

```bash
hgem ask "What are the payment terms?" --language German
# or using a BCP-47 code:
hgem ask "What are the payment terms?" --language pt-BR
```

### Machine-readable JSON output

`--json` buffers the response, resolves `[doc: <id>]` citations inline, and prints `{ "outcome", "text", "citations" }`:

```bash
hgem ask "How much vacation do I have?" --json
```

Example output:

```json
{
  "outcome": "grounded",
  "text": "Everyone gets 25 days of paid leave a year. [doc: handbook-8b2d22dfb235]",
  "citations": [
    {
      "document_id": "handbook-8b2d22dfb235",
      "document_name": "Time off"
    }
  ]
}
```

---

## 4. Translating documents

`hgem translate` translates an indexed document by ID or file path and saves the result in SQLite beside the original.

```bash
# Translate a document to German (streams output and caches in SQLite)
hgem translate ~/Documents/contracts/lease.md --to de

# Running it again streams the cached translation instantly without loading the model
hgem translate ~/Documents/contracts/lease.md --to German

# Force a fresh translation (e.g. after switching answer models or if language detection missed)
hgem translate lease-e0572754db09 --to de --again
```

### Translate during ingestion

You can also translate every newly indexed or unchanged document that is not already in the target language as part of `ingest`:

```bash
hgem ingest ~/Documents/contracts --language es
```

---

## 5. Using APIs & external model servers

You can swap either the search (embedding) provider, the answer (generation) provider, or both to use OpenAI, Gemini, Ollama, or any OpenAI-compatible server.

> **Important:** Every index records `<provider>/<model>@<dims>`. Switching embedding providers requires a separate `--data-dir` (or running `hgem reindex` to re-embed stored documents).

### OpenAI

```bash
export HG_OPENAI_API_KEY="sk-..."
export HG_EMBEDDING_PROVIDER="openai"          # default model: text-embedding-3-small
export HG_GENERATION_PROVIDER="openai"         # default model: gpt-4o-mini
export HG_OPENAI_GEN_MODEL="gpt-4o"            # optional override

hgem --data-dir ./openai-index ingest ~/Documents/contracts
hgem --data-dir ./openai-index ask "Summarize the termination clause"
```

### Google Gemini

```bash
export HG_GEMINI_API_KEY="..."
export HG_EMBEDDING_PROVIDER="gemini"          # default model: gemini-embedding-001
export HG_GENERATION_PROVIDER="gemini"         # default model: gemini-2.5-flash
export HG_GEMINI_GEN_MODEL="gemini-2.5-pro"    # optional override

hgem --data-dir ./gemini-index ingest ~/Documents/contracts
hgem --data-dir ./gemini-index ask "Summarize the termination clause"
```

### Ollama (local server)

Ollama's native embedding endpoint (`nomic-embed-text` at `http://127.0.0.1:11434`) is supported via `HG_EMBEDDING_PROVIDER=ollama`, and its OpenAI-compatible `/v1` endpoint handles answers:

```bash
export HG_EMBEDDING_PROVIDER="ollama"
export HG_ANSWER_URL="http://127.0.0.1:11434/v1"
export HG_ANSWER_MODEL="gemma3:4b"

hgem --data-dir ./ollama-index ingest ~/Documents/contracts
hgem --data-dir ./ollama-index ask "What are the key dates?"
```

### Custom OpenAI-compatible endpoint (LM Studio, vLLM, llama.cpp, etc.)

Pass `--embedding-url` / `--answer-url` (or `HG_EMBEDDING_URL` / `HG_ANSWER_URL`) to use any `/embeddings` and `/chat/completions` server:

```bash
hgem \
  --data-dir ./custom-index \
  --embedding-url http://127.0.0.1:1234/v1 \
  --embedding-model text-embedding-nomic-embed-text-v1.5 \
  --answer-url http://127.0.0.1:1234/v1 \
  --answer-model qwen2.5-7b-instruct \
  ingest ~/Documents/contracts
```

If the server requires a bearer token, set `HG_EMBEDDING_API_KEY` and `HG_ANSWER_API_KEY` (or store them in your system keychain when built with `keyring`). Check connectivity with:

```bash
hgem config check
```

### Persistent configuration with `hiddengems.toml`

Instead of repeating flags or environment variables, put provider settings in your user config file (`hgem config` shows its path) or pass `--config path/to/hiddengems.toml`:

```toml
embedding_provider = "external"
generation_provider = "external"

[providers.external_embedding]
base_url = "http://127.0.0.1:1234/v1"
model = "text-embedding-nomic-embed-text-v1.5"

[providers.external_answers]
base_url = "http://127.0.0.1:1234/v1"
model = "qwen2.5-7b-instruct"
```

*(API keys are never stored in `hiddengems.toml`; use `HG_*` environment variables or the system keychain.)*
