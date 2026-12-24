//! `Store::search_with_words`: search by meaning that also notices the exact words.

mod common;

use std::sync::Arc;

use common::{chunk, new_pipeline, recorded, source, unit};
use hiddengems_core::contract::{ChunkKind, ScoredChunk, SearchQuery, VectorStore};
use hiddengems_core::rag::AnswerOptions;
use hiddengems_core::store::Store;

/// `vector` 0 is what every query below means, so only `near` is close by meaning.
fn add(store: &Store, id: &str, vector: usize, passages: &[&str]) {
    let mut record = source(id, None);
    record.content = passages.join("\n");
    store.insert_source(&record, id).unwrap();
    let rows: Vec<_> = (0..)
        .zip(passages)
        .map(|(ordinal, text)| {
            let mut row = chunk(id, ordinal, vector);
            row.text = (*text).to_owned();
            row
        })
        .collect();
    store.insert_chunks(&rows).unwrap();
}

fn library() -> Store {
    let store = Store::open_in_memory().unwrap();
    add(&store, "near", 0, &["All about bills and what we paid"]);
    for n in 0..30 {
        let text = format!("Invoice INV-2024-{n:04} for the office, paid by Person{n} Smith");
        add(&store, &format!("invoice-{n}"), 1, &[&text]);
    }
    store
}

fn ids(store: &Store, words: &str, change: impl Fn(&mut SearchQuery)) -> Vec<String> {
    let mut query = SearchQuery::new(unit(0));
    query.top_k = 3;
    change(&mut query);
    let hits = store.search_with_words(&query, words).unwrap();
    hits.into_iter().map(|hit| hit.chunk.document_id).collect()
}

#[test]
fn a_number_or_a_name_finds_the_one_passage_that_has_it() {
    let store = library();
    for words in [
        "INV-2024-0017",
        "what did we buy on invoice inv-2024-0017?",
        "Person17",
        "\"Person17 Smith\"",
    ] {
        assert_eq!(ids(&store, words, |_| ())[0], "invoice-17", "{words}");
    }
    // Part of a number is another number.
    assert!(!ids(&store, "INV-2024-001", |_| ()).contains(&"invoice-17".to_owned()));
}

/// One incidental word must not push out what the question means.
#[test]
fn a_word_in_passing_does_not_count() {
    let store = library();
    add(&store, "lease", 1, &["The building has two lifts"]);
    let words = "how do we get out of the building contract with our landlord";
    assert_eq!(ids(&store, words, |_| ())[0], "near");
    assert!(!ids(&store, words, |_| ()).contains(&"lease".to_owned()));
}

#[test]
fn words_do_not_get_around_the_filters() {
    let store = library();
    let found = |change: &dyn Fn(&mut SearchQuery)| {
        ids(&store, "INV-2024-0017", change).contains(&"invoice-17".to_owned())
    };
    assert!(found(&|_| ()));
    assert!(!found(&|query| query.min_similarity = 0.5));
    assert!(!found(
        &|query| query.allowed_document_ids = Some(vec!["near".into()])
    ));

    let mut expired = chunk("near", 1, 1);
    expired.text = "Code ZX81 is over".into();
    expired.expires_at = Some(100);
    store.insert_chunks(&[expired]).unwrap();
    let mut record = source("near", None);
    record.content = "Code ZX81 is over".into();
    store.insert_source(&record, "near").unwrap();
    let texts = |as_of| {
        let mut query = SearchQuery::new(unit(0));
        query.as_of = Some(as_of);
        let hits = store.search_with_words(&query, "ZX81").unwrap();
        hits.iter().any(|hit| hit.chunk.text.contains("ZX81"))
    };
    assert!(texts(99));
    assert!(!texts(100));
}

#[test]
fn the_passage_with_the_word_is_taken_from_a_long_document() {
    let store = library();
    let mut pages: Vec<String> = (0..200)
        .map(|n| format!("Page {n} of the handbook"))
        .collect();
    pages[137].push_str(" explains the Zettelkasten");
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    add(&store, "book", 2, &pages);
    let query = SearchQuery::new(unit(0));
    let hits = store.search_with_words(&query, "zettelkasten").unwrap();
    assert_eq!(
        (hits[0].chunk.document_id.as_str(), hits[0].chunk.ordinal),
        ("book", 137)
    );
    // The score stays what it was: how close the meaning is.
    assert_eq!(hits[0].score, 0.0);
}

/// Common words, no words, and scripts without spaces leave the ranking by meaning alone.
#[test]
fn without_telling_words_it_is_the_search_by_meaning() {
    let store = library();
    let mut query = SearchQuery::new(unit(0));
    query.top_k = 4;
    let plain = store.search(&query).unwrap();
    for words in [
        "",
        " ?! ",
        "invoice for the office",
        "会議はいつですか",
        "NEAR( * \"",
        "nowhere",
    ] {
        assert_eq!(
            store.search_with_words(&query, words).unwrap(),
            plain,
            "{words}"
        );
    }
    query.top_k = 0;
    assert!(
        store
            .search_with_words(&query, "Person17")
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_answer_is_written_from_the_passage_with_the_words() {
    let store = library();
    add(&store, "far", 1, &["Whom to ask: budget team, room 4"]);
    let options = AnswerOptions {
        top_k: 1,
        ..AnswerOptions::default()
    };
    let replies: &[&[&'static str]] = &[&["Yes."]];
    let (pipeline, requests) = new_pipeline(Arc::new(store), options, replies);
    pipeline.answer("ask budget").await.unwrap();
    let prompt = &recorded(&requests)[0].prompt;
    assert!(prompt.contains("room 4"), "{prompt}");
}

#[test]
fn a_picture_is_not_placed_below_text_that_fits_only_a_little_better() {
    let store = Store::open_in_memory().unwrap();
    let picture = ChunkKind::Image { vision_tokens: 280 };
    for (id, cosine, kind) in [
        ("letter", 0.60, ChunkKind::Text),
        ("note", 0.57, ChunkKind::Text),
        ("scan", 0.57, picture),
        ("other scan", 0.55, picture),
    ] {
        store.insert_source(&source(id, None), id).unwrap();
        let mut row = chunk(id, 0, 0);
        row.embedding = vec![0.0; row.embedding.len()];
        row.embedding[0] = cosine;
        row.embedding[1] = (1.0 - cosine * cosine).sqrt();
        row.kind = kind;
        store.insert_chunks(&[row]).unwrap();
    }
    let ids = |hits: Vec<ScoredChunk>| -> Vec<String> {
        hits.into_iter().map(|hit| hit.chunk.document_id).collect()
    };
    let mut query = SearchQuery::new(unit(0));
    query.top_k = 3;
    let shown = store.search_to_show(&query, "").unwrap();
    assert!(
        (shown[0].score - 0.57).abs() < 1e-3,
        "the score is the cosine"
    );
    assert_eq!(ids(shown), ["scan", "letter", "other scan"]);
    // An answer is written from text.
    let read = store.search_with_words(&query, "").unwrap();
    assert_eq!(ids(read), ["letter", "note", "scan"]);
    query.min_similarity = 0.56;
    let shown = store.search_to_show(&query, "").unwrap();
    assert_eq!(
        ids(shown),
        ["scan", "letter", "note"],
        "no way around the limit"
    );
}

#[test]
fn accents_and_nfd_marks_match_ascii_queries() {
    let store = Store::open_in_memory().unwrap();
    add(&store, "cafe-doc", 1, &["Meet at the café near the plaza"]);
    add(
        &store,
        "nfd-doc",
        1,
        &["Updated cafe\u{0301} menu for Friday"],
    );
    add(&store, "other", 0, &["Unrelated budget forecast"]);

    let hits = ids(&store, "cafe", |q| q.top_k = 3);
    assert!(hits.contains(&"cafe-doc".to_owned()), "{hits:?}");
    assert!(hits.contains(&"nfd-doc".to_owned()), "{hits:?}");

    let hits_accent = ids(&store, "café", |q| q.top_k = 3);
    assert!(
        hits_accent.contains(&"cafe-doc".to_owned()),
        "{hits_accent:?}"
    );
    assert!(
        hits_accent.contains(&"nfd-doc".to_owned()),
        "{hits_accent:?}"
    );
}

#[test]
fn document_filenames_are_matched_even_without_body_mention() {
    let store = Store::open_in_memory().unwrap();
    let mut named = source("lease-doc", Some("Q3_lease_2026.pdf"));
    named.content = "General terms and conditions for the office.".into();
    store.insert_source(&named, "lease-doc").unwrap();
    let mut row = chunk("lease-doc", 0, 1);
    row.text = named.content.clone();
    store.insert_chunks(&[row]).unwrap();
    add(&store, "near", 0, &["Unrelated summary"]);

    let hits = ids(&store, "Q3_lease_2026", |q| q.top_k = 2);
    assert_eq!(hits[0], "lease-doc", "{hits:?}");
}

#[test]
fn search_to_show_deduplicates_scanned_pdf_pages() {
    let store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("scan-pdf", None), "scan-pdf")
        .unwrap();
    let mk = |ordinal: u32, cosine: f32, page: u64, kind: ChunkKind| {
        let mut row = chunk("scan-pdf", ordinal, 0);
        row.embedding = vec![0.0; row.embedding.len()];
        row.embedding[0] = cosine;
        row.embedding[1] = (1.0 - cosine * cosine).sqrt();
        row.kind = kind;
        row.metadata = serde_json::json!({ "visual_pdf": true, "page": page });
        row.text = format!("page {page} part {ordinal}");
        row
    };
    let pic = ChunkKind::Image { vision_tokens: 280 };
    store
        .insert_chunks(&[
            mk(0, 0.90, 1, pic),
            mk(1, 0.88, 1, ChunkKind::Text),
            mk(2, 0.86, 1, ChunkKind::Text),
            mk(3, 0.70, 2, pic),
        ])
        .unwrap();

    let mut query = SearchQuery::new(unit(0));
    query.top_k = 2;
    let shown = store.search_to_show(&query, "").unwrap();
    let pages: Vec<_> = shown
        .iter()
        .map(|h| h.chunk.metadata["page"].as_u64().unwrap())
        .collect();
    assert_eq!(pages, [1, 2], "page 1 must appear only once");

    // Answers still keep all matching chunks on page 1.
    let read = store.search_with_words(&query, "").unwrap();
    let read_pages: Vec<_> = read
        .iter()
        .map(|h| h.chunk.metadata["page"].as_u64().unwrap())
        .collect();
    assert_eq!(read_pages, [1, 1]);
}

#[test]
fn captions_of_embedded_pictures_do_not_push_out_the_text() {
    let store = library();
    let code = "ZX-4471";
    let name = format!("{code} report.docx");
    let mut record = source("report", Some(&name));
    record.content = format!("{code} one\n{code} two\n{code} three");
    store.insert_source(&record, "report").unwrap();
    let mut rows = Vec::new();
    for (ordinal, part) in (0..).zip(["one", "two", "three"]) {
        let mut row = chunk("report", ordinal, 1);
        row.text = format!("{code} {part}");
        rows.push(row);
    }
    // Pictures are a little nearer by meaning, so they win every tie between equal words.
    for n in 1..=6 {
        let mut row = chunk("report", 2 + n, 1);
        row.text = format!("[Embedded image {n} in {name}]");
        row.embedding[0] = 0.1;
        row.embedding[1] = 0.99_f32.sqrt();
        row.kind = ChunkKind::Image { vision_tokens: 280 };
        row.metadata = serde_json::json!({ "embedded_image": true });
        rows.push(row);
    }
    store.insert_chunks(&rows).unwrap();
    let mut query = SearchQuery::new(unit(0));
    query.top_k = 3;
    let hits = store.search_with_words(&query, code).unwrap();
    let texts: Vec<&str> = hits.iter().map(|hit| hit.chunk.text.as_str()).collect();
    assert_eq!(texts, ["ZX-4471 one", "ZX-4471 two", "ZX-4471 three"]);
}

#[test]
fn letters_that_fts_does_not_fold_are_still_found() {
    let store = library();
    for (id, text) in [
        ("soren", "Lunch with Søren on Monday"),
        ("lodz", "The train to Łódź leaves at nine"),
        ("dorde", "Call Đorđe about the boat"),
        ("diyarbakir", "Flights to Diyarbakır in May"),
        ("malta", "A room in Ħamrun near the church"),
        ("sami", "The road to Deanu Ŧuovvi"),
        // Two words for FTS unless the marks stay in the question.
        ("resume", "Her re\u{301}sume\u{301} is attached"),
    ] {
        add(&store, id, 1, &[text]);
    }
    for (question, id) in [
        ("Søren", "soren"),
        ("SØREN", "soren"),
        ("Łódź", "lodz"),
        ("Đorđe", "dorde"),
        ("Diyarbakır", "diyarbakir"),
        ("Ħamrun", "malta"),
        ("Ŧuovvi", "sami"),
        ("re\u{301}sume\u{301}", "resume"),
        ("résumé", "resume"),
        ("resume", "resume"),
    ] {
        assert_eq!(ids(&store, question, |_| ())[0], id, "{question}");
    }
    // Text without the special letters, as in many exports and e-mails.
    add(&store, "tromso", 1, &["The ferry from Tromso is late"]);
    assert_eq!(ids(&store, "Tromsø", |_| ())[0], "tromso");
}
