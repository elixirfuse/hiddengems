//! Integration test for `hgem search --everything` (unified FTS without loading a model).

use std::process::Command;

fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_GEN_DUMMY", "1");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

#[test]
fn search_everything_runs_without_any_embedding_model() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("notes.txt"),
        "Quarterly budget review mentions Zettelkasten indexing.\n",
    )
    .unwrap();

    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    assert!(output.status.success());

    // Remove HG_EMBED_DUMMY so the command proves it loads no model at all.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        cmd.env_remove(key);
    }
    cmd.env("HG_DATA_DIR", &data)
        .args(["search", "Zettelkasten", "--everything"]);
    let output = cmd.output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("document"), "{stdout}");
    assert!(stdout.contains("Zettelkasten"), "{stdout}");

    let mut json_cmd = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        json_cmd.env_remove(key);
    }
    json_cmd
        .env("HG_DATA_DIR", &data)
        .args(["search", "Zettelkasten", "--everything", "--json"]);
    let output = json_cmd.output().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(parsed[0]["kind"], "document");
    assert!(
        parsed[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("Zettelkasten")
    );
}
