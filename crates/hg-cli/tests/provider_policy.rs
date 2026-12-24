//! No real keys, models or external network. A local trap counts attempted connections.
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn check(config: &str, overrides: &[(&str, &str)], offline: bool, success: bool) {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let path = dir.path().join("config.toml");
    std::fs::write(&path, config.replace("$url", &url)).unwrap();
    let mut hg = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        hg.env_remove(key);
    }
    hg.env_remove("HG_GEN_DUMMY")
        .env_remove("HG_TEST_LLAMA_MODEL")
        .env("HG_DATA_DIR", dir.path())
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_OPENAI_API_KEY", "stub")
        .env("HG_TEST_OPENAI_BASE", &url)
        .env("HG_TEST_OLLAMA_BASE", &url)
        .args(["--config"])
        .arg(path);
    for (key, value) in overrides {
        hg.env(key, value);
    }
    if offline {
        hg.arg("--offline");
    }
    listener.set_nonblocking(true).unwrap();
    let done = AtomicBool::new(false);
    let hits = AtomicUsize::new(0);
    let output = std::thread::scope(|s| {
        s.spawn(|| {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        use std::io::Write;
                        hits.fetch_add(1, Ordering::Relaxed);
                        let _ = stream
                            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
                    }
                    Err(_) if done.load(Ordering::Relaxed) => break,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(2)),
                }
            }
        });
        let output = hg.args(["ask", "private question", "--json"]).output();
        done.store(true, Ordering::Relaxed);
        output.unwrap()
    });
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(hits.load(Ordering::Relaxed), 0, "{stderr}");
    assert_eq!(output.status.success(), success, "{stderr}");
    if !success {
        let named = |fix| stderr.contains(fix);
        assert!(
            named("`hgem setup`") || (offline && named("--offline")),
            "{stderr}"
        );
    }
}

#[test]
fn only_an_explicit_chain_enables_generation_fallback() {
    check("", &[], false, false);
    let chain = "[providers.chain]\ngeneration=['mock','openai']";
    check(chain, &[], false, true);
    check(
        chain,
        &[("HG_GENERATION_PROVIDER", "local-llama")],
        false,
        false,
    );
    check(
        &format!("generation_provider='local-llama'\n{chain}"),
        &[],
        false,
        false,
    );
    check("generation_provider='mock'", &[], false, true);
}

#[test]
fn offline_excludes_all_http_providers_before_connecting() {
    for url in ["https://example.invalid", "$url"] {
        check(
            &format!(
                "generation_provider='external'\n[providers.external_answers]\n\
                 base_url='{url}'\nmodel='m'"
            ),
            &[],
            true,
            false,
        );
    }
    check("generation_provider='openai'", &[], true, false);
    check(
        "generation_provider='mock'",
        &[("HG_EMBED_DUMMY", "0"), ("HG_EMBEDDING_PROVIDER", "ollama")],
        true,
        false,
    );
}
