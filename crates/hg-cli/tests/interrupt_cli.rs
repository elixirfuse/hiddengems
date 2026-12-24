//! Ctrl-C while `hgem ingest` is busy with one file.
#![cfg(unix)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_second_ctrl_c_stops_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (config, file) = (dir.path().join("slow.toml"), dir.path().join("a.txt"));
    // The pause after the first passages stands for a file that takes minutes.
    let slow = "[indexing]\nbatches_before_cooldown = 1\ncooldown_ms = 600000\n";
    std::fs::write(&config, slow).unwrap();
    std::fs::write(&file, "Kayaks are stored in the boathouse.").unwrap();
    let log = dir.path().join("log");
    let mut run = Command::new(env!("CARGO_BIN_EXE_hgem"))
        .args(["-v", "--config"])
        .args([&config, std::path::Path::new("ingest"), &file])
        .env("HG_DATA_DIR", dir.path().join("data"))
        .env("HG_EMBED_DUMMY", "1")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let wait_for = |run: &mut std::process::Child, words: &str| {
        while !std::fs::read_to_string(&log).unwrap().contains(words) {
            if start.elapsed() > Duration::from_secs(30) {
                let _ = run.kill();
                panic!("{}", std::fs::read_to_string(&log).unwrap());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let press = |id: u32| {
        let sent = Command::new("kill")
            .args(["-INT", &id.to_string()])
            .status();
        assert!(sent.unwrap().success());
    };
    let id = run.id();
    wait_for(&mut run, "keep the computer cool");
    press(id);
    wait_for(&mut run, "again to stop now");
    press(id);
    while run.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = run.kill();
    assert_eq!(run.wait().unwrap().code(), Some(130));
}
