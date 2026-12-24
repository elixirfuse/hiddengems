//! The usage ledger (IDX-14, roadmap §4): cumulative token counts per provider,
//! written into the SQLite `kv` table (`ledger.*` keys, registered in
//! `schema/kv-keys.md`) through `Store::kv_get` / `kv_set`.
//!
//! Keys follow the registry in `schema/kv-keys.md`:
//! `ledger/gen/<provider>` accumulates `GenUsage` as
//! `{"input_tokens", "output_tokens", "calls"}`; embeddings count inputs as
//! `{"tokens"}` under `ledger/embed/<provider>` (the same shape the CLI writes).

use std::sync::Arc;

use hiddengems_core::contract::GenUsage;
use hiddengems_core::error::Result;
use hiddengems_core::store::Store;

/// The `kv` key for one generation provider's cumulative usage.
pub fn gen_key(provider: &str) -> String {
    format!("ledger/gen/{provider}")
}

/// The `kv` key for one embedding provider's cumulative usage.
pub fn embed_key(provider: &str) -> String {
    format!("ledger/embed/{provider}")
}

/// Writes usage into a store's `kv` table.
pub struct UsageLedger {
    store: Arc<Store>,
}

impl UsageLedger {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// Adds `usage` to the generation provider's cumulative counter. The read-modify-
    /// write runs in ONE `BEGIN IMMEDIATE` transaction (`Store::update_kv`), so
    /// concurrent chains on separate connections cannot lose increments.
    pub fn record_gen(&self, provider: &str, usage: GenUsage) -> Result<()> {
        let key = gen_key(provider);
        self.store.update_kv(&key, |value| {
            bump(value, "input_tokens", usage.input_tokens);
            bump(value, "output_tokens", usage.output_tokens);
            bump(value, "calls", 1);
        })
    }

    /// Adds embedded inputs (the embeddings endpoints report no usage) to the
    /// provider's cumulative counter (atomically, see [`Self::record_gen`]).
    pub fn record_embed(&self, provider: &str, inputs: u64) -> Result<()> {
        let key = embed_key(provider);
        self.store.update_kv(&key, |value| {
            bump(value, "tokens", inputs);
        })
    }

    /// Reads a generation provider's cumulative ledger entry (tests / `hgem stats`).
    pub fn read_gen(&self, provider: &str) -> Result<Option<serde_json::Value>> {
        self.store.kv_get(&gen_key(provider))
    }
}

/// `value[field] += amount` on a JSON object (creating it when absent).
fn bump(value: &mut serde_json::Value, field: &str, amount: u64) {
    if !value.is_object() {
        *value = serde_json::json!({});
    }
    if let Some(object) = value.as_object_mut() {
        let current = object.get(field).and_then(|v| v.as_u64()).unwrap_or(0);
        object.insert(
            field.to_owned(),
            serde_json::json!(current.saturating_add(amount)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_saturates_and_resets_non_objects() {
        let mut value = serde_json::json!("corrupt");
        bump(&mut value, "tokens", u64::MAX);
        bump(&mut value, "tokens", 10);
        assert_eq!(value["tokens"].as_u64(), Some(u64::MAX));
    }

    #[test]
    fn gen_usage_accumulates_per_provider_in_kv() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let ledger = UsageLedger::new(Arc::clone(&store));
        ledger
            .record_gen(
                "openai",
                GenUsage {
                    input_tokens: 150,
                    output_tokens: 24,
                },
            )
            .unwrap();
        ledger
            .record_gen(
                "openai",
                GenUsage {
                    input_tokens: 10,
                    output_tokens: 6,
                },
            )
            .unwrap();
        let entry = ledger.read_gen("openai").unwrap().unwrap();
        assert_eq!(entry["input_tokens"], 160);
        assert_eq!(entry["output_tokens"], 30);
        assert_eq!(entry["calls"], 2);
        // Providers stay separate.
        assert!(ledger.read_gen("gemini").unwrap().is_none());
        // And the key matches the registry convention.
        assert_eq!(gen_key("openai"), "ledger/gen/openai");
    }

    #[test]
    fn embed_inputs_accumulate_under_the_embed_key_shape() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let ledger = UsageLedger::new(Arc::clone(&store));
        ledger.record_embed("ollama", 3).unwrap();
        ledger.record_embed("ollama", 4).unwrap();
        let entry = store.kv_get("ledger/embed/ollama").unwrap().unwrap();
        assert_eq!(entry["tokens"], 7);
    }

    #[test]
    fn concurrent_increments_from_two_connections_survive() {
        // Review finding 9: read + overwrite in separate operations lost updates when
        // two connections incremented between each other's read and write. The
        // increment now runs inside one BEGIN IMMEDIATE transaction per update.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        let ledger_a = UsageLedger::new(Arc::new(Store::open(&path).unwrap()));
        let ledger_b = UsageLedger::new(Arc::new(Store::open(&path).unwrap()));

        let handles: Vec<_> = [(ledger_a, 25u64), (ledger_b, 25u64)]
            .into_iter()
            .map(|(ledger, increments)| {
                std::thread::spawn(move || {
                    for _ in 0..increments {
                        ledger.record_embed("openai", 1).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }

        let final_store = Store::open(&path).unwrap();
        let entry = final_store
            .kv_get("ledger/embed/openai")
            .unwrap()
            .expect("ledger written");
        assert_eq!(entry["tokens"], 50, "every increment landed: {entry}");
    }
}
