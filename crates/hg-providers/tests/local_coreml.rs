#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
//! ENG-5 acceptance, real weights: Core ML must land in the same vector space as ONNX, or
//! an index written by one could not be searched by the other. Both sides start from text,
//! so tokenizing, prefixes, the token table and padding are all under test.
//!
//! Needs `HG_TEST_COREML_DIR` (the `.mlpackage` and `embeddings.bf16`), plus
//! `HG_TEST_MODEL_DIR` and `HG_ORT_DYLIB` as in `local_onnx.rs`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, TaskHint};
use hiddengems_providers::embed::local_onnx::{ENV_MODEL_DIR, ENV_ORT_DYLIB};
use hiddengems_providers::embed::{LocalCoreMlProvider, LocalOnnxProvider};

const SUBJECTS: [&str; 10] = [
    "the quarterly budget review and the cost of moving the database",
    "a sourdough loaf with a long cold ferment and a crisp crust",
    "repairing the gearbox of an old motorcycle in a cold garage",
    "how coral reefs recover after the water becomes too warm",
    "the night train from Vienna and the passengers who missed it",
    "a contract clause about ending the lease early, and its fee",
    "teaching children to read music before they can write",
    "why the login service failed twice on the same Monday",
    "la receta de mi abuela para la sopa de tomate, con pan y 3 ajos",
    "naïve résumé: 東京の会議は 14:30 に始まります 🚀",
];

fn input(text: String, is_query: bool) -> EmbedInput {
    EmbedInput {
        text: Some(text),
        image: None,
        audio: None,
        hint: if is_query {
            TaskHint::Query
        } else {
            TaskHint::Document
        },
        is_query,
    }
}

/// 200 texts from a few tokens to a full chunk, no two alike.
fn texts() -> Vec<EmbedInput> {
    (0..200)
        .map(|n| {
            let sentences = [1, 2, 4, 8, 16, 20][n % 6];
            let text: Vec<String> = (0..sentences)
                .map(|i| format!("Note {n}.{i}: {}.", SUBJECTS[(n + i * (n / 10 + 1)) % 10]))
                .collect();
            input(text.join(" "), n % 6 < 2)
        })
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| f64::from(x * y)).sum()
}

fn nearest(query: usize, vectors: &[Vec<f32>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..vectors.len()).filter(|other| *other != query).collect();
    order.sort_by(|a, b| {
        dot(&vectors[query], &vectors[*b]).total_cmp(&dot(&vectors[query], &vectors[*a]))
    });
    order.truncate(10);
    order
}

#[tokio::test]
#[ignore = "needs HG_TEST_COREML_DIR, HG_TEST_MODEL_DIR and HG_ORT_DYLIB"]
async fn core_ml_and_onnx_agree() {
    let dir = |name: &str| PathBuf::from(std::env::var(name).expect(name));
    let (onnx_dir, dylib) = (dir(ENV_MODEL_DIR), dir(ENV_ORT_DYLIB));
    let onnx = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, None).unwrap();
    let started = Instant::now();
    let core_ml = LocalCoreMlProvider::open(
        &dir("HG_TEST_COREML_DIR"),
        &onnx_dir,
        Some(&dylib),
        32,
        None,
        false,
    )
    .unwrap();

    // Answers right away, whether or not Core ML has been set up here before.
    let early = core_ml.embed(&texts()[..1]).await.unwrap();
    println!("first answer {:.2?} after opening", started.elapsed());
    while !core_ml.ready() {
        assert!(started.elapsed() < Duration::from_secs(300), "never loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("Core ML ready after {:.2?}", started.elapsed());

    let texts = texts();
    let expected = onnx.embed(&texts).await.unwrap();
    let actual = core_ml.embed(&texts).await.unwrap();
    assert!(dot(&early[0], &actual[0]) > 0.999);

    // Different arithmetic always differs in the last digits, so a bit-identical vector
    // means ONNX answered and this test compared ONNX with itself.
    let fell_back: Vec<usize> = (0..texts.len())
        .filter(|index| expected[*index] == actual[*index])
        .collect();
    assert!(fell_back.is_empty(), "never reached Core ML: {fell_back:?}");

    let mut worst: f64 = 1.0;
    for (index, (a, b)) in expected.iter().zip(&actual).enumerate() {
        assert_eq!(b.len(), 768);
        assert!(b.iter().all(|value| value.is_finite()), "text {index}");
        assert!((dot(b, b).sqrt() - 1.0).abs() < 1e-6, "text {index}");
        worst = worst.min(dot(a, b));
    }
    let shared: usize = (0..texts.len())
        .map(|query| {
            let expected = nearest(query, &expected);
            let actual = nearest(query, &actual);
            actual.iter().filter(|hit| expected.contains(hit)).count()
        })
        .sum();
    let overlap = shared as f64 / (texts.len() * 10) as f64;
    println!(
        "worst cosine {worst:.6}, top-10 overlap {:.1}%",
        overlap * 100.0
    );
    assert!(worst >= 0.999, "worst cosine {worst}");
    assert!(overlap >= 0.95, "top-10 overlap {overlap}");
}

#[tokio::test]
#[ignore = "needs HG_TEST_COREML_DIR, HG_TEST_MODEL_DIR and HG_ORT_DYLIB"]
async fn a_text_too_long_for_core_ml_is_not_cut() {
    let dir = |name: &str| PathBuf::from(std::env::var(name).expect(name));
    let (onnx_dir, dylib) = (dir(ENV_MODEL_DIR), dir(ENV_ORT_DYLIB));
    let onnx = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, None).unwrap();
    let core_ml = LocalCoreMlProvider::open(
        &dir("HG_TEST_COREML_DIR"),
        &onnx_dir,
        Some(&dylib),
        32,
        None,
        false,
    )
    .unwrap();
    while !core_ml.ready() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Same opening, different endings: cutting at 512 tokens would make them equal.
    let opening = format!("{} ", SUBJECTS[0]).repeat(60);
    let texts = [1, 6].map(|n| input(format!("{opening}{}", SUBJECTS[n].repeat(20)), false));
    assert_eq!(
        core_ml.embed(&texts).await.unwrap(),
        onnx.embed(&texts).await.unwrap()
    );
}

#[tokio::test]
#[ignore = "needs HG_TEST_COREML_DIR, HG_TEST_MODEL_DIR and HG_ORT_DYLIB"]
async fn a_short_lived_program_loads_core_ml_only_for_many_texts() {
    let dir = |name: &str| PathBuf::from(std::env::var(name).expect(name));
    let (core_ml_dir, onnx_dir) = (dir("HG_TEST_COREML_DIR"), dir(ENV_MODEL_DIR));
    let dylib = dir(ENV_ORT_DYLIB);
    LocalCoreMlProvider::prepare(&core_ml_dir, &onnx_dir, Some(&dylib)).unwrap();
    assert!(LocalCoreMlProvider::prepared(&core_ml_dir));

    let onnx = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, None).unwrap();
    let core_ml =
        LocalCoreMlProvider::open(&core_ml_dir, &onnx_dir, Some(&dylib), 32, None, true).unwrap();
    let texts = &texts()[..9];
    let (question, passages) = (&texts[..1], &texts[1..]);
    // Equal to the last bit only if ONNX answered.
    let expected = onnx.embed(question).await.unwrap();
    assert_eq!(core_ml.embed(question).await.unwrap(), expected);
    assert!(!core_ml.ready());

    let vectors = core_ml.embed(passages).await.unwrap();
    assert!(core_ml.ready());
    for (a, b) in vectors.iter().zip(onnx.embed(passages).await.unwrap()) {
        assert!(*a != b && dot(a, &b) > 0.999);
    }
}
