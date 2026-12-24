//! A meeting from sound to answer, with every real model in one process: the voice
//! detector, whisper.cpp, search and llama.cpp. macOS `say` speaks instead of a person and
//! a file stands in for the microphone. Ignored because it needs the models: it downloads
//! the speech models (192 MB) if they are missing, and expects what `real_answers.rs` does.
//! `cargo test --test real_meeting -- --ignored --nocapture`
//!
//! With `HG_TEST_SPEECH_URL`, that server transcribes instead of whisper.cpp in this process:
//! `whisper-server -m ggml-small-q5_1.bin --inference-path /v1/audio/transcriptions`
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use hiddengems_app::ask::answer;
use hiddengems_app::ingest::import;
use hiddengems_app::record::{Sources, finish, start};
use hiddengems_app::setup::{download, speech_ready};
use tokio::sync::oneshot;

mod sample;
mod spoken;

use spoken::{Player, speech};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the downloaded models"]
async fn a_spoken_meeting_becomes_a_transcript_that_answers_questions() {
    let (_dir, folder, app) = sample::library();
    if !speech_ready(&app.config().unwrap()) {
        download(&app, "speech", |_| {}).await.unwrap();
    }
    // llama.cpp first, so that it is loaded when whisper.cpp starts.
    import(&app, vec![folder], |_| {}).await.unwrap();
    let before = answer(
        &app,
        "How much vacation do I have?",
        Vec::new(),
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    assert!(before.text.contains("25"), "{}", before.text);

    let samples = speech();
    let length = Duration::from_millis(samples.len() as u64 / 16);
    let (ended, played) = oneshot::channel();
    let begun = Instant::now();
    start(&app, "Release sync".into(), move |_| {
        Ok(Sources {
            microphone: Box::new(Player {
                samples,
                at: 0,
                ended: Some(ended),
            }),
            system: None,
        })
    })
    .await
    .unwrap();
    played.await.unwrap();
    let finished = finish(&app).await.unwrap().unwrap();
    println!("{length:?} of speech took {:?}", begun.elapsed());
    assert_eq!(finished.problem, None);

    let segments = app
        .store()
        .unwrap()
        .segments_of(&finished.event_id)
        .unwrap();
    for segment in &segments {
        println!("  {:>6} ms  {}", segment.start_ms, segment.text);
    }
    let transcript = segments
        .iter()
        .map(|segment| segment.text.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    for word in ["release", "launch", "march", "payment", "bank", "friday"] {
        assert!(transcript.contains(word), "no {word:?} in {transcript:?}");
    }

    let after = answer(
        &app,
        "Why did we move the launch?",
        Vec::new(),
        None,
        Vec::new(),
        |_| {},
    )
    .await
    .unwrap();
    println!("{}: {}", after.basis, after.text);
    assert_eq!(after.basis, "library");
    assert!(after.text.contains("payment"), "{}", after.text);
}
