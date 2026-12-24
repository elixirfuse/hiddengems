//! The savings ledger (AUD-6): what transcribing on this computer kept from being sent to a
//! cloud service, in the JSON `kv` table under `ledger/savings/local-asr` (see
//! `schema/kv-keys.md`):
//!
//! * `input_tokens` — the estimated tokens of the transcript, `chars / 4` rounded up. A
//!   rule of thumb, not a measured count.
//! * `output_tokens` — always 0 for ASR: no text was generated.
//! * `audio_ms` — the speech transcribed locally, the unit that cloud ASR bills in.
//!
//! The session manager adds them inside `Store::append_segment`'s transaction, so the
//! counters always agree with the segments that earned them.

use hiddengems_core::store::Store;

/// The kv key the session manager accumulates ASR savings under.
pub const SAVINGS_KEY: &str = "ledger/savings/local-asr";

/// The documented estimation: one token per ~4 characters of transcript text,
/// rounded up (0 chars -> 0 tokens).
pub fn estimate_tokens(transcript_chars: usize) -> u64 {
    u64::try_from(transcript_chars.div_ceil(4)).unwrap_or(u64::MAX)
}

/// Adds one locally transcribed segment to the ledger `value`. Only segments that
/// produced transcript text earn input tokens (a VAD false positive saved nothing); the
/// raw audio still counts toward `audio_ms` so `hgem stats` can show real processed time.
pub fn add_savings(value: &mut serde_json::Value, transcript_chars: usize, audio_ms: u64) {
    if !value.is_object() {
        *value = serde_json::json!({});
    }
    let mut add = |field: &str, amount: u64| {
        let current = value
            .get(field)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        value[field.to_owned()] = serde_json::json!(current.saturating_add(amount));
    };
    add("input_tokens", estimate_tokens(transcript_chars));
    add("output_tokens", 0);
    add("audio_ms", audio_ms);
}

/// [`add_savings`] as its own transaction, for callers without a segment to append.
pub fn record_savings(
    store: &Store,
    transcript_chars: usize,
    audio_ms: u64,
) -> hiddengems_core::Result<()> {
    store.update_kv(SAVINGS_KEY, |value| {
        add_savings(value, transcript_chars, audio_ms);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiddengems_core::store::Store;

    #[test]
    fn the_token_estimate_is_chars_over_four_rounded_up() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(4), 1);
        assert_eq!(estimate_tokens(5), 2);
        assert_eq!(estimate_tokens(400), 100);
    }

    #[test]
    fn savings_accumulate_atomically_across_segments() {
        let store = Store::open_in_memory().unwrap();
        record_savings(&store, 40, 1_500).unwrap();
        record_savings(&store, 0, 500).unwrap();
        record_savings(&store, 4, 0).unwrap();
        let value = store.kv_get(SAVINGS_KEY).unwrap().unwrap();
        assert_eq!(value["input_tokens"], 11, "10 + 0 + 1");
        assert_eq!(value["output_tokens"], 0);
        assert_eq!(value["audio_ms"], 2_000);
    }

    /// `kv` accepts any JSON, and a panic here would end a running recording.
    #[test]
    fn an_unusable_ledger_value_is_replaced_instead_of_panicking() {
        let store = Store::open_in_memory().unwrap();
        store.kv_set(SAVINGS_KEY, &serde_json::json!([1])).unwrap();
        record_savings(&store, 4, 10).unwrap();
        let value = store.kv_get(SAVINGS_KEY).unwrap().unwrap();
        assert_eq!(value["audio_ms"], 10);
    }
}
