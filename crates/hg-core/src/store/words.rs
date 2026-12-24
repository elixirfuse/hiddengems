//! Exact words beside meaning. An embedding places `INV-2024-0917` next to every other
//! invoice number, so the one passage that has it can stay out of the results.
//!
//! The full-text index says which documents have the words of a question; their passages
//! are then read to see which of them does. A passage counts when it has a number or code
//! from the question, or most of its telling words. One word in passing is not enough: it
//! would push out what the question means. Both rankings are joined by rank (reciprocal
//! rank fusion), because a cosine and a word weight cannot be compared.

mod fold;

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};

use crate::contract::{ChunkId, ScoredChunk, SearchQuery};
use crate::error::Result;

use super::fts::MAX_FTS_TERMS;
use super::{Store, vector};

/// A word in more than one of so many documents tells nothing, and is slow to look up.
const COMMON: u64 = 10;
/// The share of the weight of all words that a passage needs without a number or code.
const MOST: f64 = 0.7;
/// Documents and passages read at most, for a word that is in many long documents.
const MAX_DOCUMENTS: u32 = 50;
const MAX_PASSAGES: usize = 5_000;
/// How many of each ranking are joined.
const DEPTH: usize = 50;
/// Lower lets the first places count for more.
const RANK_OFFSET: f64 = 10.0;
/// Above 1, so that at equal ranks the passage with the words is first.
const WORDS_WEIGHT: f64 = 1.1;

/// EmbeddingGemma 2 places a question nearer to text than to a picture of the same text: by
/// 0.036 and 0.041 on average in two libraries, and by 0.02 to 0.05 for single questions.
/// Without this, a text file about something else stands above the scan that was meant. More
/// would push out text files that answer the question.
const PICTURE_BONUS: f32 = 0.04;

/// A word of the question as the passages are searched for it: ` inv 2024 0917 `.
struct Word {
    needle: String,
    phrase: String,
    weight: f64,
    common: bool,
    code: bool,
}

/// Lower case with Latin diacritics folded and one space instead of anything that is not
/// a letter or digit, to compare passages and names with a question. Folds more than the
/// full-text index does, which [`phrase`] is for. Also handles NFD-decomposed macOS filenames.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len() + 2);
    plain.push(' ');
    for c in text.chars().flat_map(char::to_lowercase) {
        let Some(c) = fold::fold_latin(c) else {
            continue;
        };
        if c.is_alphanumeric() {
            plain.push(c);
        } else if !plain.ends_with(' ') {
            plain.push(' ');
        }
    }
    if !plain.ends_with(' ') {
        plain.push(' ');
    }
    plain
}

/// `typed` as a query for the full-text index, which keeps letters such as `ø` and `ł`, and
/// folds the others in the query the way it did in the text. `needle` is `typed` after
/// [`plain`]: many people write `Lodz` for `Łódź`.
fn phrase(typed: &str, needle: &str) -> String {
    let kept = |c: char| c.is_alphanumeric() || fold::is_mark(c);
    // Letters, digits, marks and spaces only, so nothing in it can be query syntax.
    let words: String = typed
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if kept(c) { c } else { ' ' })
        .collect();
    let (words, needle) = (words.trim(), needle.trim());
    if words == needle {
        return format!("\"{words}\"");
    }
    format!("(\"{words}\" OR \"{needle}\")")
}

fn document_names(conn: &Connection) -> Result<Vec<(String, String)>> {
    // Served from the compact `sources_listing` covering index (no content/image blobs).
    let mut stmt =
        conn.prepare("SELECT document_id, name FROM documents WHERE name IS NOT NULL")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, plain(&row.get::<_, String>(1)?)))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

fn words(
    conn: &Connection,
    question: &str,
    documents: u64,
    names: &[(String, String)],
) -> Result<Vec<Word>> {
    let mut count = conn.prepare("SELECT count(*) FROM fts WHERE fts MATCH ?1")?;
    let mut words: Vec<Word> = Vec::new();
    for typed in question.split_whitespace() {
        let needle = plain(typed);
        if needle == " " || words.iter().any(|word| word.needle == needle) {
            continue;
        }
        if words.len() == MAX_FTS_TERMS {
            break;
        }
        let phrase = phrase(typed, &needle);
        let fts_having: i64 = count.query_row([&phrase], |row| row.get(0))?;
        let name_having = names
            .iter()
            .filter(|(_, name)| name.contains(&needle))
            .count() as u64;
        let having = fts_having.unsigned_abs().max(name_having);
        let rest = documents.saturating_sub(having) as f64;
        words.push(Word {
            phrase,
            weight: (1.0 + (rest + 0.5) / (having as f64 + 0.5)).ln(),
            common: having == 0 || having > (documents / COMMON).max(1),
            code: needle.contains(|c: char| c.is_ascii_digit()),
            needle,
        });
    }
    Ok(words)
}

/// The passages that count, with the weight of the words they have.
fn passages(conn: &Connection, question: &str) -> Result<HashMap<ChunkId, f64>> {
    let mut found = HashMap::new();
    if !question.chars().any(char::is_alphanumeric) {
        return Ok(found);
    }
    let documents: i64 = conn.query_row("SELECT count(*) FROM documents", [], |row| row.get(0))?;
    let names = document_names(conn)?;
    let words = words(conn, question, documents.unsigned_abs(), &names)?;
    let all: f64 = words.iter().map(|word| word.weight).sum();
    let telling: Vec<&Word> = words.iter().filter(|word| !word.common).collect();
    if telling.is_empty() {
        return Ok(found);
    }
    let any: Vec<&str> = telling.iter().map(|word| word.phrase.as_str()).collect();
    let mut documents = conn.prepare(
        "SELECT s.document_id FROM fts JOIN documents AS s ON s.rowid = fts.rowid
         WHERE fts MATCH ?1 ORDER BY fts.rank LIMIT ?2",
    )?;
    // The caption of an embedded picture is only the name of its document, once per picture.
    let mut texts = conn.prepare(
        "SELECT chunk_id, text FROM chunks
         WHERE document_id = ?1 AND json_extract(metadata, '$.embedded_image') IS NOT 1",
    )?;
    let mut read = 0;
    let mut documents = documents.query(rusqlite::params![any.join(" OR "), MAX_DOCUMENTS])?;
    while let Some(document) = documents.next()? {
        let mut rows = texts.query([document.get::<_, String>(0)?])?;
        while let Some(row) = rows.next()? {
            read += 1;
            if read > MAX_PASSAGES {
                break;
            }
            let text = plain(&row.get::<_, String>(1)?);
            let (mut weight, mut code) = (0.0, false);
            for word in telling.iter().filter(|word| text.contains(&word.needle)) {
                weight += word.weight;
                code |= word.code;
            }
            if code || (weight > 0.0 && weight >= MOST * all) {
                found.insert(row.get::<_, i64>(0)?.unsigned_abs(), weight);
            }
        }
        if read > MAX_PASSAGES {
            break;
        }
    }
    // Filenames: if a document's name carries the query's telling words or code, surface its
    // first chunk even when the body text never repeats the filename.
    let mut first_chunk = conn
        .prepare("SELECT chunk_id FROM chunks WHERE document_id = ?1 ORDER BY ordinal LIMIT 1")?;
    let mut name_hits = 0u32;
    for (doc_id, name) in &names {
        let (mut weight, mut code) = (0.0, false);
        for word in telling.iter().filter(|word| name.contains(&word.needle)) {
            weight += word.weight;
            code |= word.code;
        }
        if (code || (weight > 0.0 && weight >= MOST * all))
            && let Some(id) = first_chunk
                .query_row([doc_id], |row| row.get::<_, i64>(0))
                .optional()?
        {
            found
                .entry(id.unsigned_abs())
                .and_modify(|existing: &mut f64| *existing = existing.max(weight))
                .or_insert(weight);
            name_hits += 1;
            if name_hits >= MAX_DOCUMENTS {
                break;
            }
        }
    }
    Ok(found)
}

impl Store {
    /// [`VectorStore::search`](crate::contract::VectorStore::search) that also ranks the
    /// passages with the exact words of `question`. All filters of `query` hold for both.
    /// The score is still the similarity in meaning, so it does not always fall from one
    /// hit to the next. (not in spec 20)
    pub fn search_with_words(
        &self,
        query: &SearchQuery,
        question: &str,
    ) -> Result<Vec<ScoredChunk>> {
        self.ranked(query, question, 0.0, false)
    }

    /// [`Self::search_with_words`] for a person, who can open a picture. An answer cannot use
    /// one, so there the pictures would only take the place of text. Also deduplicates
    /// multiple hits from the same scanned PDF page so each page appears once. (not in spec 20)
    pub fn search_to_show(&self, query: &SearchQuery, question: &str) -> Result<Vec<ScoredChunk>> {
        self.ranked(query, question, PICTURE_BONUS, true)
    }

    fn ranked(
        &self,
        query: &SearchQuery,
        question: &str,
        picture_bonus: f32,
        dedup_pages: bool,
    ) -> Result<Vec<ScoredChunk>> {
        let conn = self.conn();
        let with_words = passages(&conn, question)?;
        let top_k = query.top_k as usize;
        if top_k == 0 {
            return Ok(Vec::new());
        }
        let fetch_k = if dedup_pages {
            top_k.saturating_mul(3).max(DEPTH)
        } else {
            top_k
        };
        let mut results = if with_words.is_empty() {
            vector::scan(&conn, query, fetch_k, picture_bonus, &with_words)?.0
        } else {
            let depth = fetch_k.max(DEPTH);
            let (meaning, mut worded) =
                vector::scan(&conn, query, depth, picture_bonus, &with_words)?;
            worded.sort_by(|a, b| {
                let weight = |hit: &ScoredChunk| with_words[&hit.chunk.chunk_id];
                weight(b)
                    .total_cmp(&weight(a))
                    .then_with(|| b.score.total_cmp(&a.score))
                    .then_with(|| a.chunk.chunk_id.cmp(&b.chunk.chunk_id))
            });
            worded.truncate(DEPTH);
            join(meaning, worded, fetch_k)
        };
        if dedup_pages {
            dedup_scanned_pages(&mut results);
            results.truncate(top_k);
        }
        Ok(results)
    }
}

/// Keeps only the highest-ranked hit for each scanned PDF page (`metadata.visual_pdf == true`
/// and `metadata.page`). Regular text PDFs and photos are unaffected.
fn dedup_scanned_pages(hits: &mut Vec<ScoredChunk>) {
    let mut seen_pages: HashSet<(String, u64)> = HashSet::new();
    hits.retain(|hit| {
        let meta = &hit.chunk.metadata;
        if meta["visual_pdf"].as_bool() == Some(true)
            && let Some(page) = meta["page"].as_u64()
        {
            return seen_pages.insert((hit.chunk.document_id.clone(), page));
        }
        true
    });
}

fn join(meaning: Vec<ScoredChunk>, worded: Vec<ScoredChunk>, top_k: usize) -> Vec<ScoredChunk> {
    let points = |rank: usize, weight: f64| weight / (RANK_OFFSET + rank as f64 + 1.0);
    let mut joined: Vec<(f64, ScoredChunk)> = Vec::with_capacity(meaning.len() + worded.len());
    let mut place = HashMap::new();
    for (rank, hit) in meaning.into_iter().enumerate() {
        place.insert(hit.chunk.chunk_id, joined.len());
        joined.push((points(rank, 1.0), hit));
    }
    for (rank, hit) in worded.into_iter().enumerate() {
        match place.get(&hit.chunk.chunk_id) {
            Some(&at) => joined[at].0 += points(rank, WORDS_WEIGHT),
            None => joined.push((points(rank, WORDS_WEIGHT), hit)),
        }
    }
    // Stable: equal points keep the order by meaning.
    joined.sort_by(|a, b| b.0.total_cmp(&a.0));
    joined.truncate(top_k);
    joined.into_iter().map(|(_, hit)| hit).collect()
}
