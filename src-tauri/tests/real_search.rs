//! Search by meaning with the real model and the ONNX Runtime the app ships. Ignored
//! because it needs a 1.1 GB download: get the model in the app or with
//! `hgem models download embeddinggemma-2-onnx`, run `scripts/fetch-onnxruntime.sh`, then
//! `cargo test --test real_search -- --ignored --nocapture`.

use std::time::Instant;

use hiddengems_app::ask::matches;
use hiddengems_app::ingest::import;
use hiddengems_app::library::items;

mod sample;

/// The question shares no telling word with the file that answers it.
const QUESTIONS: [(&str, &str); 9] = [
    ("how do we get out of the building contract", "lease.txt"),
    ("what does it cost per user", "pricing.md"),
    ("how much vacation do I have", "handbook.md"),
    ("what are people complaining about", "support.csv"),
    ("when can the public register", "launch.md"),
    ("bread recipe", "sourdough.txt"),
    ("the heating is not working", "boiler.txt"),
    ("why did users abandon onboarding", "interviews.md"),
    ("when does our train leave", "ferien.txt"),
];

#[tokio::test]
#[ignore = "needs the downloaded search model"]
async fn questions_find_the_file_that_means_the_same() {
    let (_dir, folder, app) = sample::library();

    let begun = Instant::now();
    let report = import(&app, vec![folder], |_| {}).await.unwrap();
    println!("import, loads the model: {:?}", begun.elapsed());
    assert_eq!(
        (report.added, report.failed.len()),
        (sample::FILES.len(), 0)
    );

    let begun = Instant::now();
    matches(&app, "warm up", Vec::new()).await.unwrap();
    println!("first search: {:?}", begun.elapsed());

    let listed = items(&app.store().unwrap(), None).unwrap();
    let mut wrong = Vec::new();
    for (question, wanted) in QUESTIONS {
        let begun = Instant::now();
        let hits = matches(&app, question, Vec::new()).await.unwrap();
        let took = begun.elapsed();
        let names: Vec<String> = hits
            .iter()
            .map(|hit| {
                let found = listed.iter().find(|item| item.id == hit.document_id);
                found.unwrap().name.clone()
            })
            .collect();
        println!("{took:>8.1?}  {question}: {names:?}");
        if names.first().is_none_or(|first| first != wanted) {
            wrong.push(question);
        }
    }
    assert!(wrong.is_empty(), "wrong first match for {wrong:?}");
}
