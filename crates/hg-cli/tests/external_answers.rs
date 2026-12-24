//! `hgem ask` with the answer model on the user's own server. The server is a local mock.

use std::path::Path;
use std::process::{Command, Output};

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const REPLY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"In the blue shed.\"}}]}\n\n\
    data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n\
    data: [DONE]\n\n";

/// A server whose API is not under `/v1`, as with some hosted services.
async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/openai/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(REPLY.as_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;
    server
}

fn hg(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut hg = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        hg.env_remove(key);
    }
    hg.env_remove("HG_GEN_DUMMY")
        .env_remove("HG_ANSWER_API_KEY")
        .current_dir(dir)
        .env("HOME", dir)
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", dir.join("rag"))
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

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_answered_by_the_given_server_only() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "The kayaks are in the blue shed.").unwrap();
    assert!(hg(dir.path(), &["ingest", "a.txt"], &[]).status.success());

    let url = format!("{}/v1beta/openai/", server.uri());
    let with = ["--answer-url", &url, "--answer-model", "gemma"];
    let ask = [&with[..], &["ask", "Where are the kayaks?"]].concat();
    let last = || async { server.received_requests().await.unwrap().pop().unwrap() };

    // A key for OpenAI must not reach someone else's server.
    let answered = hg(dir.path(), &ask, &[("HG_OPENAI_API_KEY", "sk-openai")]);
    assert!(
        answered.status.success() && text(&answered).contains("In the blue shed."),
        "{}",
        text(&answered)
    );
    let request = last().await;
    assert!(!request.headers.contains_key("authorization"));
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "gemma");
    assert!(body.to_string().contains("blue shed"), "{body}");
    assert!(text(&hg(dir.path(), &["stats"], &[])).contains("external"));

    assert!(
        !body.to_string().contains("Write the whole answer in"),
        "{body}"
    );
    for command in ["ask", "ask-stream"] {
        let german = [command, "Where are the kayaks?", "--language", "DE"];
        assert!(
            hg(dir.path(), &[&with[..], &german].concat(), &[])
                .status
                .success()
        );
        let body = String::from_utf8(last().await.body).unwrap();
        assert!(
            body.contains("Write the whole answer in German (de)."),
            "{body}"
        );
    }
    let unknown = hg(dir.path(), &[&ask[..], &["--language", "xx"]].concat(), &[]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown).contains("unknown language `xx`"));

    // Its own key is sent.
    let answered = hg(dir.path(), &ask, &[("HG_ANSWER_API_KEY", "sk-mine")]);
    assert!(answered.status.success(), "{}", text(&answered));
    assert_eq!(last().await.headers["authorization"], "Bearer sk-mine");

    let check = hg(dir.path(), &[&with[..], &["config", "check"]].concat(), &[]);
    assert!(
        text(&check).contains("answers: ok, gemma"),
        "{}",
        text(&check)
    );

    let before = server.received_requests().await.unwrap().len();
    let offline = hg(dir.path(), &[&["--offline"], &ask[..]].concat(), &[]);
    assert!(!offline.status.success(), "{}", text(&offline));
    // Naming another provider wins over the address.
    let other = [
        ("HG_ANSWER_URL", url.as_str()),
        ("HG_ANSWER_MODEL", "gemma"),
        ("HG_GENERATION_PROVIDER", "openai"),
    ];
    assert!(!hg(dir.path(), &["ask", "Where?"], &other).status.success());
    assert_eq!(server.received_requests().await.unwrap().len(), before);
    assert!(
        hg(dir.path(), &["ask", "Where?"], &other[..2])
            .status
            .success()
    );
}

#[test]
fn a_missing_model_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(
        dir.path(),
        &["--answer-url", "http://127.0.0.1:9", "ask", "Where?"],
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output).contains("--answer-model"),
        "{}",
        text(&output)
    );
}
