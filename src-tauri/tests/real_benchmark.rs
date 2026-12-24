//! Times the real models and prints the tables in `docs/benchmarks.md`. Ignored because it
//! needs every model installed and an otherwise idle computer.
//! `cargo test --release --test real_benchmark -- --ignored --nocapture`
#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hiddengems_app::state::App;
use hiddengems_audio::asr::AsrProvider;
use hiddengems_audio::asr::whisper::WhisperAsr;
use hiddengems_audio::silero::SileroVad;
use hiddengems_audio::vad::{VAD_WINDOW_SAMPLES, VadEngine};
use hiddengems_audio::wav::read_wav;
use hiddengems_core::chunk::Tokenizer;
use hiddengems_core::config::Config;
use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, GenRequest, TaskHint};

mod sample;

const QUESTION: &str = "How do we get out of the building contract?";
const TOPICS: [&str; 6] = [
    "The quarterly budget moved to the second week of March after the review.",
    "Priya asked the bank for a new test account because payments were late.",
    "Either party may end the lease by writing to the other three months ahead.",
    "The night copy of the database goes to a second region and is kept 90 days.",
    "Three of five customers gave up because they could not connect a calendar.",
    "Freeze the code on Monday and turn on sign-ups on Thursday morning.",
];

/// Different on every call, so nothing can answer from a cache.
fn passage(tokenizer: &Tokenizer, tokens: usize, seed: usize) -> String {
    let text: String = (0..tokens)
        .map(|n| {
            format!(
                "Note {seed}.{n}: {} ",
                TOPICS[(seed + n * 5) % TOPICS.len()]
            )
        })
        .collect();
    let ids = tokenizer.encode(&text).unwrap();
    tokenizer.decode(&ids[..tokens]).unwrap()
}

async fn embed(model: &dyn EmbeddingProvider, text: String, hint: TaskHint) -> Vec<f32> {
    let is_query = matches!(hint, TaskHint::Query);
    let input = EmbedInput {
        text: Some(text),
        image: None,
        audio: None,
        hint,
        is_query,
    };
    model.embed(&[input]).await.unwrap().remove(0)
}

async fn embed_time(model: &dyn EmbeddingProvider, text: String, hint: TaskHint) -> Duration {
    let begun = Instant::now();
    assert_eq!(embed(model, text, hint).await.len(), 768);
    begun.elapsed()
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

/// `not_from` is a vector from the model that answers meanwhile: only another model gives
/// other last digits. Without this check the Core ML row silently shows ONNX times.
async fn search_model(
    name: &str,
    app: &Arc<App>,
    tokenizer: &Tokenizer,
    not_from: &[f32],
) -> Vec<f32> {
    let begun = Instant::now();
    let engine = app.search_engine().await.unwrap();
    let model = engine.search_model().await.unwrap();
    let mut vector = embed(&*model, QUESTION.into(), TaskHint::Query).await;
    while vector == not_from {
        assert!(begun.elapsed().as_secs() < 180, "{name} never answered");
        tokio::time::sleep(Duration::from_millis(100)).await;
        vector = embed(&*model, QUESTION.into(), TaskHint::Query).await;
    }
    let ready = begun.elapsed().as_secs_f64();
    let (mut questions, mut chunks) = (Vec::new(), Vec::new());
    for n in 0..40 {
        let question = format!("{QUESTION} {n}");
        questions.push(embed_time(&*model, question, TaskHint::Query).await);
    }
    for n in 0..15 {
        let chunk = passage(tokenizer, 480, n);
        chunks.push(embed_time(&*model, chunk, TaskHint::Document).await);
    }
    let (question, chunk) = (median(questions), median(chunks));
    println!("| {name} | {ready:.1} s | {question:.1} ms | {chunk:.0} ms |");
    vector
}

/// About a minute of speech, spoken by macOS.
fn speech(dir: &Path) -> Vec<f32> {
    let file = dir.join("speech.wav");
    let spoken = std::process::Command::new("say")
        .args(["-v", "Samantha", "--data-format=LEI16@16000", "-o"])
        .arg(&file)
        .arg([TOPICS.join(" "), TOPICS.join(" ")].join(" "))
        .status()
        .unwrap();
    assert!(spoken.success());
    read_wav(&file).unwrap().1
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs every model and an idle computer"]
async fn time_every_model() {
    let (dir, _folder, app) = sample::library();
    let models = app.config().unwrap().models_dir();
    let tokenizer = Tokenizer::open_default(Some(&models)).unwrap();

    // A models folder without the Core ML files is what makes the app use ONNX alone.
    let onnx_only = dir.path().join("onnx-only");
    std::fs::create_dir(&onnx_only).unwrap();
    let name = "embeddinggemma-2-onnx";
    std::os::unix::fs::symlink(models.join(name), onnx_only.join(name)).unwrap();
    let plain = Arc::new(App::with_config(Ok(Config {
        data_dir: dir.path().join("plain"),
        models_dir_override: Some(onnx_only),
        ..Config::default()
    })));

    println!("\n| Search model | Ready | Question | 480-token chunk |\n|---|---|---|---|");
    let onnx = search_model("ONNX Runtime", &plain, &tokenizer, &[]).await;
    plain.unload_models().await;
    search_model("Core ML", &app, &tokenizer, &onnx).await;
    app.unload_models().await;

    println!(
        "\n| Answer model | Prompt | First word | Speed | 150 tokens |\n|---|---|---|---|---|"
    );
    let begun = Instant::now();
    let engine = app.answer_engine().await.unwrap();
    let writer = engine.answer_model().await.unwrap();
    let loaded = begun.elapsed().as_secs_f64();
    for (round, tokens) in [50, 50, 500, 2000].into_iter().enumerate() {
        let notes = passage(&tokenizer, tokens, 20 + round);
        let begun = Instant::now();
        let mut first = None;
        let request = GenRequest {
            max_tokens: Some(150),
            temperature: Some(0.0),
            ..GenRequest::new(format!("{notes}\n\nRetell these notes as a long story."))
        };
        let mut seen = |_: &str| {
            first.get_or_insert_with(|| begun.elapsed());
            Ok(())
        };
        let reply = writer.generate_stream(request, &mut seen).await.unwrap();
        let (first, total) = (first.unwrap().as_secs_f64(), begun.elapsed().as_secs_f64());
        let speed = (reply.usage.output_tokens - 1) as f64 / (total - first);
        // The first round only warms the model up.
        if round > 0 {
            println!(
                "| Gemma 3 4B | {} tokens | {first:.2} s | {speed:.0} tokens/s | {total:.1} s |",
                reply.usage.input_tokens
            );
        }
    }
    println!("loaded in {loaded:.1} s");
    drop(writer);
    app.unload_models().await;

    let heard = speech(dir.path());
    let seconds = heard.len() as f64 / 16_000.0;
    println!(
        "\n| Speech model | Loads in | {seconds:.0} s of speech | Faster than real time |\n|---|---|---|---|"
    );
    let begun = Instant::now();
    let whisper = WhisperAsr::open_discovered(&models, "", "en").unwrap();
    let loaded = begun.elapsed().as_secs_f64();
    whisper
        .transcribe(&heard[..16_000], 16_000, None)
        .await
        .unwrap();
    let begun = Instant::now();
    let text = whisper.transcribe(&heard, 16_000, None).await.unwrap();
    let took = begun.elapsed().as_secs_f64();
    assert!(
        text.iter().any(|part| part.text.contains("budget")),
        "{text:?}"
    );
    println!(
        "| {} | {loaded:.1} s | {took:.1} s | {:.0}x |",
        whisper.id(),
        seconds / took
    );

    let runtime = std::env::var("HG_ORT_DYLIB").unwrap();
    let begun = Instant::now();
    let mut vad = SileroVad::open_discovered(&models, Some(Path::new(&runtime))).unwrap();
    let loaded = begun.elapsed().as_secs_f64();
    let begun = Instant::now();
    for window in heard.as_chunks::<VAD_WINDOW_SAMPLES>().0 {
        vad.probability(window).unwrap();
    }
    let took = begun.elapsed().as_secs_f64();
    println!(
        "| Silero VAD | {loaded:.2} s | {took:.2} s | {:.0}x |",
        seconds / took
    );
}
