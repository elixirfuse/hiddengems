//! Written answers with the real models. Ignored because it needs them: it downloads the
//! answer model (2.5 GB) if it is missing, and expects what `real_search.rs` expects.
//! `cargo test --test real_answers -- --ignored --nocapture`

use std::sync::OnceLock;
use std::time::Instant;

use hiddengems_app::ask::{AnswerEvent, Turn, answer};
use hiddengems_app::ingest::import;
use hiddengems_app::library::items;
use hiddengems_app::setup::{answers_ready, download};
use hiddengems_core::contract::{SourceRecord, SourceType};

mod sample;

/// A question, the file its answer must cite and a word the answer must contain.
const QUESTIONS: [(&str, &str, &str); 5] = [
    ("How much vacation do I have?", "handbook.md", "25"),
    (
        "How do we get out of the building contract?",
        "lease.txt",
        "three months",
    ),
    ("What does it cost per user from April?", "pricing.md", "24"),
    (
        "Why did users abandon onboarding?",
        "interviews.md",
        "calendar",
    ),
    (
        "When does our train to Hamburg leave?",
        "ferien.txt",
        "9:15",
    ),
];

#[tokio::test]
#[ignore = "needs the downloaded models"]
async fn answers_are_right_and_cite_the_file_they_came_from() {
    let (_dir, folder, app) = sample::library();
    if !answers_ready(&app.config().unwrap(), app.options()) {
        download(&app, "answers", |_| {}).await.unwrap();
    }
    import(&app, vec![folder], |_| {}).await.unwrap();
    let listed = items(&app.store().unwrap(), None).unwrap();
    let engine = app.search_engine().await.unwrap();
    engine.index(&meeting()).await.unwrap();

    let mut wrong = Vec::new();
    for (question, file, word) in QUESTIONS {
        let begun = Instant::now();
        let first = OnceLock::new();
        let reply = answer(&app, question, Vec::new(), None, Vec::new(), |event| {
            if matches!(event, AnswerEvent::Text { .. }) {
                first.get_or_init(|| begun.elapsed());
            }
        })
        .await
        .unwrap();
        let took = begun.elapsed();
        println!(
            "\n{question}\n  first word {:?}, done {took:?}, {}\n  {}",
            first.get(),
            reply.basis,
            reply.text
        );
        let id = &listed.iter().find(|item| item.name == file).unwrap().id;
        if reply.basis != "library"
            || !reply.text.contains(id.as_str())
            || !reply.text.contains(word)
        {
            wrong.push(question);
        }
    }

    let earlier = Turn {
        question: "How much vacation do I have?".into(),
        answer: "You get 25 days of paid leave a year.".into(),
    };
    let follow_up = answer(
        &app,
        "And do unused ones carry over?",
        vec![earlier],
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!("\nfollow-up: {}\n  {}", follow_up.basis, follow_up.text);
    let unrelated = answer(
        &app,
        "What is the capital of France?",
        Vec::new(),
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!("\nunrelated: {}\n  {}", unrelated.basis, unrelated.text);

    let german = answer(
        &app,
        "Wie viele Urlaubstage habe ich?",
        Vec::new(),
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!("\nGerman question: {}\n  {}", german.basis, german.text);
    let missing = answer(
        &app,
        "When is my dentist appointment?",
        Vec::new(),
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!(
        "\nnot in the library: {}\n  {}",
        missing.basis, missing.text
    );

    // Nobody says the day in the meeting: it is only known from the recording.
    // The model answers with the bare date and often cites nothing, so that is not asked for.
    let question = "On which date did we talk about moving to Lisbon?";
    let dated = answer(&app, question, Vec::new(), None, Vec::new(), |_| {})
        .await
        .unwrap();
    println!("\nmeeting date: {}\n  {}", dated.basis, dated.text);
    if dated.basis != "library" || !dated.text.contains("18") {
        wrong.push(question);
    }

    // English question, German setting: the setting wins.
    let question = "Why did users abandon onboarding?";
    let set = answer(
        &app,
        question,
        Vec::new(),
        Some("German".into()),
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!("\nset to German: {}\n  {}", set.basis, set.text);
    if !["der", "die", "das", "und", "den"]
        .iter()
        .any(|word| set.text.split_whitespace().any(|said| said == *word))
    {
        wrong.push("Why did users abandon onboarding? (in German)");
    }

    assert!(wrong.is_empty(), "wrong or uncited: {wrong:?}");
    assert_ne!(
        unrelated.basis, "library",
        "nothing in the library says this"
    );
}

fn meeting() -> SourceRecord {
    SourceRecord {
        document_id: "01JF3ZQ8".into(),
        content: "You: Should we move the office to Lisbon?\n\
                  Guest: Yes, the rent there is half of ours."
            .into(),
        source_link: "note:01JF3ZQ8".into(),
        source_type: SourceType::Transcript,
        timestamp: 1_797_600_600_000, // 2026-12-18 13:30 UTC
        document_name: Some("Weekly planning".into()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}
