# Key-value registry

The [store](../crates/hg-core/src/store/mod.rs) accepts any text key and any JSON value. A missing key returns `None`. A stored JSON `null` returns `Some(Value::Null)`. Setting a key replaces its entire value.

## Written today

| Key | Example JSON | Unit |
| --- | --- | --- |
| `ledger/embed/openai` | `{"tokens":125}` | Reported `usage.total_tokens` |
| `ledger/embed/gemini` | `{"tokens":3}` | Number of embedded inputs |
| `ledger/embed/ollama` | `{"tokens":3}` | Number of embedded inputs |
| `ledger/embed/external` | `{"tokens":125}` | Reported `usage.total_tokens`; absent if the server reports none |
| `ledger/gen/<provider>` | `{"input_tokens":150,"output_tokens":24,"calls":1}` | Cumulative counts from [GenUsage](../crates/hg-core/src/contract/generation.rs) plus one row per completed call |
| `ledger/savings/local-asr` | `{"input_tokens":520,"output_tokens":0,"audio_ms":168000}` | Audio processed by the local ASR without a cloud transcription service (AUD-6 session manager). `input_tokens` estimates the transcript text a cloud pipeline would have sent as tokens (`chars / 4`, rounded up — the estimation method is a documented heuristic, not a measured count); `output_tokens` stays 0; `audio_ms` is the raw speech duration in milliseconds, counted for every successful local transcription, including those that returned no text. Backends that upload audio (`AsrProvider::is_local() == false`) and failed transcriptions add nothing. Written in the same transaction as the segment (`Store::append_segment`). |
| `map/embedding_model_id` | `"local/embeddinggemma-2-onnx@768"` | Embedding space (`<provider>/<model>@<dims>`) the stored document map was computed in |

[`hgem ingest`](../crates/hg-cli/src/commands/ingest.rs), [`hgem search`](../crates/hg-cli/src/commands/query.rs) and [`hgem ask`](../crates/hg-cli/src/commands/ask.rs) add nonzero embed usage to the provider's cumulative unsigned 64-bit counter. Since IDX-14 the [ProviderChain](../crates/hg-providers/src/chain/ledger.rs) writes `ledger/gen/<provider>` itself (for `openai`, `gemini`, `external`, `local-llama`, `mock`; older databases can also hold `llama-server`) after every successful generation, and `hgem stats` prints both ledgers. Mock and local ONNX embedders report zero. Avoid summing the providers as a token or cost total because the units differ.

`hgem map` (IDX-16, `docmap`) records `map/embedding_model_id` inside the same transaction that replaces the map tables (they have no model column, so the registry is the model's home). A rebuild that finds the chunk set in a different space simply overwrites the value; a mixed-model chunk set is refused before any write.

## Planned keys

| Key | Proposed JSON | Meaning |
| --- | --- | --- |
| `ledger/savings/<other-provider>` | `{"input_tokens":150,"output_tokens":24}` | Estimated tokens saved by other local processing (note enhancement, AUD-8, exists and does not write it yet; insights are AUD-9) |

These proposals use unsigned 64-bit counts.
