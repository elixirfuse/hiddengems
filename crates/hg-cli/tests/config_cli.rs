//! `hgem config`: the settings file, changed from the command line.

use std::path::Path;
use std::process::{Command, Output};

fn hg(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut hg = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        hg.env_remove(key);
    }
    hg.current_dir(dir)
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", dir)
        .envs(env.iter().copied())
        .args(args)
        .output()
        .unwrap()
}

fn text(output: &Output) -> String {
    let (out, err) = (&output.stdout, &output.stderr);
    format!(
        "{}{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

#[test]
fn a_setting_is_saved_shown_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str], env: &[(&str, &str)]| {
        let output = hg(
            dir.path(),
            &[&["--config", "my.toml", "config"], args].concat(),
            env,
        );
        (output.status.code(), text(&output))
    };
    assert_eq!(run(&["set", "retrieval.top_k", "8"], &[]).0, Some(0));
    assert_eq!(
        run(&["set", "retrieval.min_similarity", "-0.5"], &[]).0,
        Some(0)
    );
    let (_, shown) = run(&["show"], &[]);
    assert!(
        shown.contains("top_k = 8") && shown.contains("min_similarity = -0.5"),
        "{shown}"
    );

    let (code, shown) = run(&["set", "retrieval.top_k", "0"], &[]);
    assert!(
        code == Some(1) && shown.contains("greater than 0"),
        "{shown}"
    );
    let (code, shown) = run(&["set", "retrieval.top", "3"], &[]);
    assert!(
        code == Some(1) && shown.contains("unknown field"),
        "{shown}"
    );

    let (_, shown) = run(&["set", "retrieval.top_k", "9"], &[("HG_TOP_K", "3")]);
    assert!(shown.contains("HG_TOP_K is set and wins"), "{shown}");
    assert_eq!(run(&["unset", "retrieval"], &[]).0, Some(0));
    assert!(run(&["show"], &[]).1.contains("top_k = 5"));

    // No server is set up, so there is nothing to try.
    let (code, shown) = run(&["check"], &[]);
    assert!(code == Some(0) && shown.contains("no server"), "{shown}");
}

#[test]
fn a_broken_file_can_be_repaired() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("my.toml"), "topk = 8\n").unwrap();
    let run = |args: &[&str]| hg(dir.path(), &[&["--config", "my.toml"], args].concat(), &[]);
    assert!(!run(&["config", "show"]).status.success());
    let repaired = run(&["config", "unset", "topk"]);
    assert!(repaired.status.success(), "{}", text(&repaired));
    assert!(run(&["config", "show"]).status.success());
}

// Windows finds the folder through the system and not HOME: this would change a real file.
#[cfg(unix)]
/// Such a file must not end in "unknown field", and each step out of it must be accepted.
#[test]
fn settings_of_llama_server_say_what_to_use_and_can_be_taken_out() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("my.toml");
    let old = "generation_provider = 'llama-server'\n[providers.local_llama]\n\
               server_url = 'http://localhost:8080'\nserver_binary = '/opt/llama-server'\n";
    std::fs::write(&file, old).unwrap();
    let run = |args: &[&str], env: &[(&str, &str)]| {
        let all = [&["--config", "my.toml", "config"], args].concat();
        let output = hg(dir.path(), &all, env);
        (output.status.code(), text(&output))
    };
    let keys = [
        "generation_provider",
        "providers.local_llama.server_url",
        "providers.local_llama.server_binary",
    ];
    for (step, key) in keys.iter().enumerate() {
        let (code, shown) = run(&["show"], &[]);
        assert_eq!(code, Some(1), "{shown}");
        for part in ["`local-llama`", "providers.external_answers.base_url"] {
            assert!(shown.contains(part), "{shown}");
        }
        for (index, key) in keys.iter().enumerate() {
            let listed = shown.contains(&format!("hgem config unset {key}`"));
            assert_eq!(listed, index >= step, "{key}: {shown}");
        }
        let (code, shown) = run(&["unset", key], &[]);
        assert_eq!(code, Some(0), "{shown}");
    }
    let (code, shown) = run(&["show"], &[]);
    assert!(
        code == Some(0) && shown.contains("generation_provider = \"local-llama\""),
        "{shown}"
    );

    // Not to be brought back, whichever way.
    for args in [
        ["set", "generation_provider", "llama-server"],
        ["set", "providers.chain.generation", "[\"llama-server\"]"],
    ] {
        let (code, shown) = run(&args, &[]);
        assert!(
            code == Some(1) && shown.contains("not supported"),
            "{shown}"
        );
    }
    let (code, shown) = run(&["show"], &[("HG_GENERATION_PROVIDER", "llama-server")]);
    assert!(
        code == Some(1) && shown.contains("`HG_GENERATION_PROVIDER`: `llama-server`"),
        "{shown}"
    );
}

// Windows names the folder itself, whatever the environment says, so this would change the
// settings of whoever runs it.
#[cfg_attr(windows, ignore = "would write to the real settings")]
#[test]
fn without_an_option_it_is_the_users_own_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = text(&hg(dir.path(), &["config", "path"], &[]));
    assert!(
        path.starts_with(dir.path().to_str().unwrap()) && path.ends_with("hiddengems.toml\n"),
        "{path}"
    );
    assert!(!Path::new(path.trim()).exists(), "asking creates nothing");
    let saved = hg(dir.path(), &["config", "set", "retrieval.top_k", "7"], &[]);
    assert!(saved.status.success(), "{}", text(&saved));
    assert!(Path::new(path.trim()).is_file());

    // It applies in every folder, below a project's own file. A temporary folder itself is
    // never searched for one.
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let home = [("HOME", dir.path().to_str().unwrap())];
    let shown = text(&hg(&project, &["config", "show"], &home));
    assert!(shown.contains("top_k = 7"), "{shown}");
    std::fs::write(project.join("hiddengems.toml"), "[retrieval]\ntop_k = 2\n").unwrap();
    let saved = text(&hg(
        &project,
        &["config", "set", "retrieval.top_k", "6"],
        &home,
    ));
    assert!(saved.contains("wins over this file here"), "{saved}");
    assert!(text(&hg(&project, &["config", "show"], &home)).contains("top_k = 2"));
}
