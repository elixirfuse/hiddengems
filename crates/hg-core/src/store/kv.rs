//! The `kv` table (IDX-1): the key-value registry the runtime state rides on. Values
//! are checked to be JSON by the column; reads parse them back.

use rusqlite::{Connection, OptionalExtension};

use crate::error::Result;

use super::parse_json;

/// Reads one key; `None` when absent.
pub(super) fn get(conn: &Connection, key: &str) -> Result<Option<serde_json::Value>> {
    let text: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?;
    text.map(|text| parse_json(&text, "kv.value")).transpose()
}

/// Sets a key, replacing any previous value.
pub(super) fn set(conn: &Connection, key: &str, value: &serde_json::Value) -> Result<()> {
    conn.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value.to_string()],
    )?;
    Ok(())
}

/// Read-modify-write of one `kv` value inside a single `BEGIN IMMEDIATE` transaction,
/// creating the key (as `{}`) when absent (review finding 9: a counter update split
/// across get + set lost increments when another connection wrote between the two
/// steps — the write lock is taken before the read, so concurrent increments
/// serialize).
pub(super) fn update(
    conn: &Connection,
    key: &str,
    update: impl FnOnce(&mut serde_json::Value),
) -> Result<()> {
    let tx = super::write_tx(conn)?;
    update_in_tx(&tx, key, update)?;
    tx.commit()?;
    Ok(())
}

/// The body of [`update`], for a caller that commits it together with other writes.
/// `tx` must hold the write lock already (`BEGIN IMMEDIATE`).
pub(super) fn update_in_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    update: impl FnOnce(&mut serde_json::Value),
) -> Result<()> {
    let mut value = tx
        .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
        .map(|text| parse_json(&text, "kv.value"))
        .transpose()?
        .unwrap_or_else(|| serde_json::json!({}));
    update(&mut value);
    set_in_tx(tx, key, &value)
}

/// The INSERT ... ON CONFLICT upsert shared by [`set`], [`update`] and the map-table
/// replacement transaction (store/map.rs, IDX-16).
pub(super) fn set_in_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    value: &serde_json::Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value.to_string()],
    )?;
    Ok(())
}
