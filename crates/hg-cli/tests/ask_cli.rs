//! `hgem ask` / `hgem ask-stream` end to end (IDX-14 acceptance), fully offline: the
//! `HG_EMBED_DUMMY=1` embedder and the `HG_GEN_DUMMY=1` generator keep the loop
//! deterministic (no model files, no network). The mock generator cites the first
//! `[1] (doc: id)` excerpt of the grounded context, so streamed output, citation
//! resolution to document names, and the `NO_ANSWER_FOUND` passthrough are all
//! observable through the real binary.

use std::process::Command;

use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The env overrides the tests set; each test gets a fresh data dir.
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

/// Ingests the two-document fixture into a fresh data dir and returns it.
fn ingest_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("budget.txt"),
        "The quarterly budget review scheduled the infrastructure spend for January.\n",
    )
    .unwrap();
    std::fs::write(
        docs.join("recipes.md"),
        "# Recipes\n\nSourdough needs a long cold ferment and a very hot oven.\n",
    )
    .unwrap();

    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && stdout.contains("indexed"),
        "ingest failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    dir
}

#[test]
fn ask_streams_an_answer_and_resolves_citations_to_document_names() {
    let dir = ingest_fixture();
    let data = dir.path().join("data");

    let output = hg(&data)
        .arg("ask")
        .arg("quarterly budget review")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    // The mock generator's canned grounded reply streamed through `hgem ask`.
    assert!(stdout.contains("Grounded mock answer based on"), "{stdout}");
    // Citations resolved: the document_name of whichever doc the mock cited appears
    // in a `source:` footer line (streamed markers stay verbatim in the text).
    assert!(
        stdout.contains("source: "),
        "resolved names expected: {stdout}"
    );
    let footer = stdout.split("source: ").nth(1).unwrap_or("");
    let resolved = footer.lines().next().unwrap_or("").trim();
    assert!(
        !resolved.is_empty() && !resolved.starts_with('('),
        "a human document name was resolved, not just the raw id: {stdout}"
    );
}

#[test]
fn ask_json_buffers_and_rewrites_citations_into_the_text() {
    let dir = ingest_fixture();
    let data = dir.path().join("data");

    let output = hg(&data)
        .arg("ask")
        .arg("sourdough ferment")
        .arg("--json")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(payload["outcome"], "grounded", "{stdout}");
    // The mock cites the top hit; the resolver rewrote that marker to the name.
    let citation = &payload["citations"][0];
    let name = citation["document_name"].as_str().expect("resolved name");
    assert!(
        payload["text"]
            .as_str()
            .unwrap()
            .contains(&format!("[{name}]")),
        "the [doc: id] marker is rewritten to the document name: {stdout}"
    );
    assert!(citation["document_id"].is_string());
}

#[test]
fn an_unanswerable_question_passes_no_answer_found_through() {
    // Empty index: retrieval finds nothing, the general tier hands off, and both
    // tiers reply with the literal -> `AnswerOutcome::NoAnswer`.
    let dir = tempfile::tempdir().unwrap();
    let output = hg(dir.path().join("data"))
        .arg("ask")
        .arg("anything at all")
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(payload["outcome"], "no_answer", "{stdout}");
    assert_eq!(payload["text"], "NO_ANSWER_FOUND");
}

#[test]
fn ask_stream_is_the_streaming_alias() {
    let dir = ingest_fixture();
    let data = dir.path().join("data");

    let output = hg(&data)
        .arg("ask-stream")
        .arg("quarterly budget")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Grounded mock answer based on"), "{stdout}");
    assert!(stdout.contains("source: "), "{stdout}");
}

#[test]
fn offline_without_a_usable_local_generator_fails_with_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    // No HG_GEN_DUMMY and no model in this folder.
    let mut command = hg(dir.path().join("data"));
    command.env_remove("HG_GEN_DUMMY");
    let output = command
        .arg("ask")
        .arg("q")
        .arg("--offline")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("`hgem setup`"), "{stderr}");
}

#[test]
fn stats_reports_the_generation_ledger_after_an_ask() {
    let dir = ingest_fixture();
    let data = dir.path().join("data");
    hg(&data)
        .arg("ask")
        .arg("budget")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();

    let output = hg(&data).arg("stats").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("generation ledger:"), "{stdout}");
    assert!(
        stdout.contains("mock:"),
        "the mock's usage is recorded: {stdout}"
    );
}

// -- retrieval.top_k plumbing (review finding 1) -------------------------------

/// Counts the `(doc: ` excerpts a captured OpenAI chat-completions request carried.
fn excerpt_count(body: &[u8]) -> usize {
    let text = String::from_utf8_lossy(body);
    text.matches("(doc: ").count()
}

/// Runs `hgem ask` (or `hgem ask-stream`) against a mock OpenAI API with
/// `retrieval.top_k = 1` over a two-document index, and asserts exactly ONE excerpt
/// reached the API. The default used to inherit the pipeline's five.
fn assert_top_k_one_reaches_the_api(command: &str) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path_regex("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
                         data: [DONE]\n\n",
                    )
                    .append_header("content-type", "text/event-stream"),
            )
            .expect(1)
            .mount(&server)
            .await;

        let dir = ingest_fixture();
        let data = dir.path().join("data");
        let output = hg(&data)
            .arg(command)
            .arg("budget recipes")
            .arg("--min-sim")
            .arg("-1")
            .env("HG_TOP_K", "1")
            .env("HG_GENERATION_PROVIDER", "openai")
            .env_remove(hiddengems::options::ENV_GEN_DUMMY)
            .env("HG_OPENAI_API_KEY", "test-key")
            .env("HG_TEST_OPENAI_BASE", server.uri())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "one generation request");
        assert_eq!(
            excerpt_count(&requests[0].body),
            1,
            "top_k = 1 -> exactly one excerpt in the prompt, got: {}",
            String::from_utf8_lossy(&requests[0].body)
        );
    });
}

#[test]
fn ask_limits_the_context_to_the_configured_top_k() {
    assert_top_k_one_reaches_the_api("ask");
}

#[test]
fn ask_stream_limits_the_context_to_the_configured_top_k() {
    assert_top_k_one_reaches_the_api("ask-stream");
}

#[test]
fn an_answer_can_be_limited_to_chosen_documents() {
    let dir = ingest_fixture();
    let data = dir.path().join("data");
    let ask = |id: &str| {
        let mut command = hg(&data);
        command.args(["ask", "quarterly budget", "--json", "--min-sim", "-1"]);
        command.args(["--doc", id]).output().unwrap()
    };
    let store = hiddengems_core::store::Store::open(data.join("hiddengems.db")).unwrap();
    let ids: Vec<String> = store
        .list_sources()
        .unwrap()
        .into_iter()
        .map(|source| source.document_id)
        .collect();
    assert!(ids.len() > 1);
    for id in &ids {
        let output = ask(id);
        let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["citations"][0]["document_id"], id.as_str());
    }
    let output = ask("gone");
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("no document gone in the index"), "{error}");
}
