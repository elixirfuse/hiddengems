//! Full-text search over `documents` (external-content FTS5, invariant 10).
//!
//! User text is never handed to `MATCH` as query syntax: FTS5 treats `:`, `-`, `*`,
//! `"`, `NEAR`, `NOT`, `AND`, `OR` and parentheses as operators, so ordinary input
//! (`foo:bar`, `C++`, a lone `(`) would be a SQL error and crafted input could force
//! expensive prefix / NEAR scans. Each whitespace-separated word becomes a quoted
//! phrase instead (the tokenizer still splits it), words are ANDed, and the number of
//! words is capped.
//!
//! `fts` is keyed by the implicit `rowid` of `documents` (`content_rowid = 'rowid'`).
//! `VACUUM` is not guaranteed to preserve implicit rowids and fires no
//! triggers, so anything that vacuums (IDX-15 `hgem gc`) must go through
//! [`super::Store::vacuum`], which rebuilds the index afterwards.

use rusqlite::Connection;

use crate::contract::DEFAULT_USER_ID;
use crate::error::Result;

/// Words beyond this many are ignored: bounds the cost of one query.
pub const MAX_FTS_TERMS: usize = 32;

/// The `MATCH` expression for free-form user text, or `None` when the text holds
/// nothing searchable (empty, whitespace, punctuation only).
pub fn match_expression(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .take(MAX_FTS_TERMS)
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

pub(super) fn search(
    conn: &Connection,
    user_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<String>> {
    let Some(expression) = match_expression(query) else {
        return Ok(Vec::new());
    };
    let user_id = if user_id.is_empty() {
        DEFAULT_USER_ID
    } else {
        user_id
    };
    let mut stmt = conn.prepare(
        "SELECT s.document_id
         FROM fts JOIN documents AS s ON s.rowid = fts.rowid
         WHERE fts MATCH ?1 AND s.owner = ?2
         ORDER BY fts.rank
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(rusqlite::params![expression, user_id, limit], |row| {
        row.get(0)
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

/// Rebuilds the inverted index from `documents`.
pub(super) fn rebuild(conn: &Connection) -> Result<()> {
    conn.execute("INSERT INTO fts (fts) VALUES ('rebuild')", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_is_quoted_into_plain_phrases() {
        assert_eq!(
            match_expression("hello world").unwrap(),
            r#""hello" "world""#
        );
        assert_eq!(match_expression("foo:bar").unwrap(), r#""foo:bar""#);
        assert_eq!(
            match_expression("C++ NEAR x*").unwrap(),
            r#""C++" "NEAR" "x*""#
        );
        assert_eq!(
            match_expression(r#"say "hi""#).unwrap(),
            r#""say" """hi""""#
        );
        assert_eq!(match_expression(""), None);
        assert_eq!(match_expression("  \t "), None);
        assert_eq!(match_expression("( - * )"), None);
    }

    #[test]
    fn the_number_of_terms_is_capped() {
        let long = "w ".repeat(MAX_FTS_TERMS * 3);
        let expression = match_expression(&long).unwrap();
        assert_eq!(expression.split(' ').count(), MAX_FTS_TERMS);
    }
}
