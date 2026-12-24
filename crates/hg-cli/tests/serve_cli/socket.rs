//! What `serve.uds_path` may replace: only a socket that nobody answers on.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hg_cli::serve::Bound;
use hiddengems_core::config::Config;

use crate::config;

fn on_socket(dir: &Path, path: &Path) -> Config {
    let mut config = Arc::unwrap_or_clone(config(dir));
    config.serve.uds_path = Some(path.to_owned());
    config
}

async fn refusal(config: &Config) -> String {
    match Bound::from_config(config).await {
        Ok(_) => panic!("the socket was bound"),
        Err(error) => format!("{error:#}"),
    }
}

/// A mistyped path used to delete the file it named.
#[tokio::test]
async fn a_file_at_the_socket_path_is_never_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "keep me").unwrap();
    let refused = refusal(&on_socket(dir.path(), &notes)).await;
    assert!(refused.contains("not a socket"), "{refused}");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "keep me");

    // Neither is a link, even one that leads to a socket.
    let real = dir.path().join("real.sock");
    drop(UnixListener::bind(&real).unwrap());
    let link = dir.path().join("link.sock");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let refused = refusal(&on_socket(dir.path(), &link)).await;
    assert!(refused.contains("not a socket"), "{refused}");
    assert!(link.is_symlink());
}

#[tokio::test]
async fn a_dead_socket_is_replaced_and_a_live_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    // The missing folder is created.
    let path = dir.path().join("run/hg.sock");
    let config = on_socket(dir.path(), &path);
    let first = Bound::from_config(&config).await.unwrap();

    let refused = refusal(&config).await;
    assert!(refused.contains("already listening"), "{refused}");
    UnixStream::connect(&path).expect("the first server still answers");

    // Closing leaves the file behind, as a crash does.
    drop(first);
    assert!(path.exists());
    let _second = Bound::from_config(&config).await.unwrap();
    UnixStream::connect(&path).expect("the second server answers");
}

#[tokio::test]
async fn only_the_owner_can_connect() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hg.sock");
    let _bound = Bound::from_config(&on_socket(dir.path(), &path))
        .await
        .unwrap();
    let mode = path.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// `launchd`, `systemd` and `kill` all stop a program with SIGTERM.
#[test]
fn a_stopped_server_ends_cleanly_and_takes_its_socket_along() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("hiddengems.toml");
    // Beside the configuration, not in the folder `hgem` was started from.
    std::fs::write(&config, "[serve]\nuds_path = \"hg.sock\"\n").unwrap();
    let path = dir.path().join("hg.sock");
    for signal in ["-TERM", "-INT"] {
        let mut server = Command::new(env!("CARGO_BIN_EXE_hgem"))
            .args(["serve", "--config"])
            .arg(&config)
            .env("HG_DATA_DIR", dir.path().join("data"))
            .env("HG_EMBED_DUMMY", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while UnixStream::connect(&path).is_err() {
            if Instant::now() > deadline || server.try_wait().unwrap().is_some() {
                let _ = server.kill();
                panic!("no server on {}", path.display());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let killed = Command::new("kill")
            .args([signal, &server.id().to_string()])
            .status();
        assert!(killed.unwrap().success());
        assert_eq!(server.wait().unwrap().code(), Some(0), "{signal}");
        assert!(!path.exists(), "{signal}");
    }
}
