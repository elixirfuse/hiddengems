//! Times what happens to a PDF before its passages are embedded, and prints the table in
//! `docs/pdf.md`. Ignored because timings need a release build and an otherwise idle computer.
//! `PDFS=<files or folders, separated by :> cargo test --release -p hiddengems-core --test
//! real_pdf_benchmark -- --ignored --nocapture`

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

use hiddengems_core::chunk::{TokenChunker, Tokenizer};
use hiddengems_core::contract::{Chunker, Parser};
use hiddengems_core::parse::PdfParser;

const RUNS: usize = 9;

fn pdfs(path: PathBuf, found: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let entries = std::fs::read_dir(path).unwrap();
        let mut entries: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        entries.into_iter().for_each(|entry| pdfs(entry, found));
    } else if path.extension().is_some_and(|end| end == "pdf") {
        found.push(path);
    }
}

/// Milliseconds, the median of [`RUNS`].
fn time<T>(mut step: impl FnMut() -> T) -> f64 {
    let mut times: Vec<f64> = (0..RUNS)
        .map(|_| {
            let begun = Instant::now();
            black_box(step());
            begun.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[RUNS / 2]
}

#[test]
#[ignore = "a benchmark: needs PDFS, a release build and an idle computer"]
fn reading_and_cutting() {
    let given = std::env::var_os("PDFS").expect("PDFS names files or folders");
    let mut files = Vec::new();
    std::env::split_paths(&given).for_each(|path| pdfs(path, &mut files));
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/tokenizer.model");
    let chunker = TokenChunker::new(Tokenizer::open(golden).unwrap());

    println!("| File | Size | Pages | Without text | Reading | Cutting | Passages |");
    println!("|---|---|---|---|---|---|---|");
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy();
        let bytes = std::fs::read(&file).unwrap();
        let parsed = match PdfParser.parse(&bytes, &name) {
            Ok(parsed) => parsed,
            Err(error) => {
                println!("| {name} | {error} |");
                continue;
            }
        };
        let reading = time(|| PdfParser.parse(&bytes, &name).unwrap());
        let cutting = time(|| chunker.chunk(&parsed.text, 480, 5));
        println!(
            "| {name} | {} KB | {} | {} | {reading:.1} ms | {cutting:.1} ms | {} |",
            bytes.len() / 1000,
            parsed.meta["pages"],
            parsed.meta["visual_pages"],
            chunker.chunk(&parsed.text, 480, 5).len()
        );
    }
}
