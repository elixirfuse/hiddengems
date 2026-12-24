//! Pictures through the real models, on both runtimes. Needs, besides what `local_onnx.rs`
//! needs, `HG_TEST_VISION_DIR` (the set `embeddinggemma-2-vision`) and `HG_TEST_PICTURES`: a
//! folder of pictures, each with its reference vector beside it as `<name>.vec`, which is
//! raw little-endian `f32`. Core ML joins in with `HG_TEST_COREML_DIR` on Apple silicon.
#![cfg(feature = "local-onnx")]

use std::path::PathBuf;
use std::sync::Arc;

use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, TaskHint};
use hiddengems_providers::embed::{LocalOnnxProvider, VisionEncoder};

fn dir(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

fn picture(bytes: Vec<u8>) -> EmbedInput {
    EmbedInput {
        text: Some("Picture: scan".into()),
        image: Some(bytes),
        audio: None,
        hint: TaskHint::Document,
        is_query: false,
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Pictures and the vectors that a reference implementation gave them.
fn pictures() -> Vec<(PathBuf, Vec<f32>)> {
    let mut found: Vec<_> = std::fs::read_dir(dir("HG_TEST_PICTURES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.with_extension("vec").is_file())
        .filter(|path| path.extension().is_some_and(|end| end != "vec"))
        .collect();
    found.sort();
    assert!(!found.is_empty());
    let vector = |path: &PathBuf| {
        let bytes = std::fs::read(path.with_extension("vec")).unwrap();
        let numbers = bytes.as_chunks().0.iter();
        numbers.map(|four| f32::from_le_bytes(*four)).collect()
    };
    found
        .into_iter()
        .map(|path| (path.clone(), vector(&path)))
        .collect()
}

#[tokio::test]
#[ignore = "needs real models, see the top of this file"]
async fn pictures_get_the_reference_vectors_on_every_runtime() {
    let (onnx_dir, dylib) = (dir("HG_TEST_MODEL_DIR"), dir("HG_ORT_DYLIB"));
    let vision = Arc::new(VisionEncoder::new(
        &dir("HG_TEST_VISION_DIR"),
        Some(&dylib),
        280,
    ));
    let onnx = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, Some(vision.clone())).unwrap();
    assert_eq!(onnx.vision_capacity(), Some(280));

    #[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
    let core_ml = {
        let provider = hiddengems_providers::embed::LocalCoreMlProvider::open(
            &dir("HG_TEST_COREML_DIR"),
            &onnx_dir,
            Some(&dylib),
            32,
            Some(vision),
            false,
        )
        .unwrap();
        while !provider.ready() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        provider
    };

    for (path, expected) in pictures() {
        let input = [picture(std::fs::read(&path).unwrap())];
        let started = std::time::Instant::now();
        let ours = onnx.embed(&input).await.unwrap().remove(0);
        let name = path.file_name().unwrap().display();
        print!(
            "{name}: {:.2?}, reference {:.5}",
            started.elapsed(),
            dot(&ours, &expected)
        );
        assert!(dot(&ours, &expected) > 0.995, "{name}");

        #[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
        {
            let started = std::time::Instant::now();
            let theirs = core_ml.embed(&input).await.unwrap().remove(0);
            print!(
                ", Core ML {:.2?} {:.5}",
                started.elapsed(),
                dot(&ours, &theirs)
            );
            assert_ne!(ours, theirs, "{name}: ONNX answered for Core ML");
            assert!(dot(&ours, &theirs) > 0.995, "{name}");
        }
        println!();
    }
}

#[tokio::test]
#[ignore = "needs real models, see the top of this file"]
async fn a_picture_needs_the_encoder_and_must_be_readable() {
    let (onnx_dir, dylib) = (dir("HG_TEST_MODEL_DIR"), dir("HG_ORT_DYLIB"));
    let blind = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, None).unwrap();
    assert_eq!(blind.vision_capacity(), None);
    assert!(blind.embed(&[picture(vec![1])]).await.is_err());

    let vision = Arc::new(VisionEncoder::new(
        &dir("HG_TEST_VISION_DIR"),
        Some(&dylib),
        280,
    ));
    let seeing = LocalOnnxProvider::open(&onnx_dir, Some(&dylib), 32, Some(vision)).unwrap();
    let error = seeing.embed(&[picture(vec![1])]).await.unwrap_err();
    assert!(matches!(error, hiddengems_core::Error::Parse(_)), "{error}");
}
