//! The per-path setup lock only serializes threads. Separate `hgem` processes opening the
//! same new index race inside the migration runner instead, so this needs real processes.

use std::process::{Command, Stdio};

#[test]
fn processes_racing_to_create_the_index_all_succeed() {
    for round in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let children: Vec<_> = (0..8)
            .map(|_| {
                let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
                for key in hiddengems_core::config::ENV_KEYS {
                    command.env_remove(key);
                }
                command
                    .env("HG_DATA_DIR", dir.path())
                    .arg("status")
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "round {round}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
