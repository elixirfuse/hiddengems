use super::*;

#[test]
fn an_older_reading_of_the_settings_does_not_win() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hiddengems.toml");
    std::fs::write(&file, "[retrieval]\ntop_k = 5\n").unwrap();
    let app = App::with_user_file(file.clone(), EngineOptions::default());
    std::thread::scope(|scope| {
        // Another reload is at work, so this one has to wait.
        let engine = lock(&app.engine);
        scope.spawn(|| app.reload().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::write(&file, "[retrieval]\ntop_k = 9\n").unwrap();
        drop(engine);
    });
    assert_eq!(app.config().unwrap().retrieval.top_k, 9);
}

#[test]
fn only_the_default_pauses_are_dropped() {
    let quick = without_pauses(&Config::default());
    assert_eq!(quick.indexing.batches_before_cooldown, u32::MAX);
    let mut chosen = Config::default();
    chosen.indexing.cooldown_ms = 9_000;
    assert_eq!(without_pauses(&chosen).indexing, chosen.indexing);
}
