//! Deterministic cluster labels (IDX-16, feature `docmap`): the
//! `cluster-N (n docs: top-terms)` strings stored in `map_topics.name`.
//!
//! The schema's `label` column is UNIQUE and the map rebuild must be reproducible,
//! so the label is a pure function of the member documents' chunk terms: rank terms
//! by (frequency desc, term asc) and keep the top three above a frequency floor. An
//! optional [`super::ClusterSummarizer`] may attach a `summary` separately — the
//! label stays deterministic either way.

use std::collections::HashMap;
use std::rc::Rc;

/// Terms with fewer occurrences than this never make a label.
const MIN_TERM_FREQUENCY: usize = 2;
/// Terms at or below this length are dropped (stopword-ish noise).
const MIN_TERM_LEN: usize = 3;
/// A small English stopword set; the label only needs to stay deterministic and
/// readable, not be a linguistically complete filter.
const STOPWORDS: [&str; 24] = [
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "her", "was", "one",
    "our", "out", "his", "has", "have", "this", "that", "with", "from", "into", "their",
];

/// How often each term occurs in each document. The spelling of a term is kept once, so
/// that this stays smaller than the texts.
#[derive(Default)]
pub(super) struct TermCounts {
    ids: HashMap<Rc<str>, u32>,
    /// The spelling of each id.
    terms: Vec<Rc<str>>,
    /// `(id, occurrences)`, for each document in the order they were added.
    documents: Vec<Vec<(u32, u32)>>,
}

impl TermCounts {
    /// Counts the terms of the next document.
    pub(super) fn add(&mut self, chunk_texts: &[String]) {
        let mut counts: HashMap<u32, u32> = HashMap::new();
        for text in chunk_texts {
            for term in text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|term| term.len() >= MIN_TERM_LEN)
            {
                let term = term.to_ascii_lowercase();
                if STOPWORDS.contains(&term.as_str()) {
                    continue;
                }
                *counts.entry(self.id_of(&term)).or_insert(0) += 1;
            }
        }
        self.documents.push(counts.into_iter().collect());
    }

    fn id_of(&mut self, term: &str) -> u32 {
        if let Some(id) = self.ids.get(term) {
            return *id;
        }
        let (id, term): (u32, Rc<str>) = (self.terms.len() as u32, term.into());
        self.terms.push(Rc::clone(&term));
        self.ids.insert(term, id);
        id
    }

    /// `cluster-N (n docs: t1, t2, t3)` from the members' chunk terms, ranked by
    /// (frequency desc, term asc) — a deterministic top-3. Documents without indexable
    /// terms produce `cluster-N (n docs)`.
    pub(super) fn cluster_label(&self, ordinal: usize, members: &[usize]) -> String {
        let mut frequencies: HashMap<u32, usize> = HashMap::new();
        for (id, count) in members.iter().flat_map(|index| &self.documents[*index]) {
            *frequencies.entry(*id).or_insert(0) += *count as usize;
        }
        let mut ranked: Vec<(&str, usize)> = frequencies
            .into_iter()
            .map(|(id, count)| (&*self.terms[id as usize], count))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        ranked.truncate(3);
        ranked.retain(|(_, count)| *count >= MIN_TERM_FREQUENCY);
        if ranked.is_empty() {
            return format!("cluster-{ordinal} ({} docs)", members.len());
        }
        let terms: Vec<&str> = ranked.iter().map(|(term, _)| *term).collect();
        let terms = terms.join(", ");
        format!("cluster-{ordinal} ({} docs: {terms})", members.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(documents: &[&[&str]]) -> TermCounts {
        let mut counts = TermCounts::default();
        for texts in documents {
            let texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
            counts.add(&texts);
        }
        counts
    }

    #[test]
    fn labels_are_deterministic_and_term_ranked() {
        let documents = counts(&[
            &["rust vector index", "rust search"],
            &["rust storage layer"],
            &["audio capture pipeline"],
        ]);
        let members = [0, 1, 2];
        let label = documents.cluster_label(1, &members);
        // "rust" occurs 3x, "search"/"storage" 1x (below the floor), "vector"/"index"
        // 1x as well — only "rust" survives the frequency floor and the alphabetical
        // order is stable.
        assert_eq!(label, "cluster-1 (3 docs: rust)");
        assert_eq!(label, documents.cluster_label(1, &members));

        let members = [0, 1];
        assert_eq!(
            documents.cluster_label(2, &members),
            "cluster-2 (2 docs: rust)"
        );
        // No terms at all: bare form.
        let empty = counts(&[&["--- ... ---"]]);
        assert_eq!(empty.cluster_label(3, &[0]), "cluster-3 (1 docs)");
    }

    #[test]
    fn top_three_terms_above_the_floor_are_kept() {
        let documents = counts(&[&["rust rust rust cpp cpp cpp zig zig cargo cargo cargo"]]);
        // "cargo" 3x, "cpp" 3x, "rust" 3x, "zig" 2x: the top three by
        // (frequency desc, term asc) are cargo, cpp, rust ("zig" loses both the
        // frequency race and the truncate).
        assert_eq!(
            documents.cluster_label(4, &[0]),
            "cluster-4 (1 docs: cargo, cpp, rust)"
        );
    }
}
