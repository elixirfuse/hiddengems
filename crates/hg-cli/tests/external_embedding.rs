//! `hgem` with the search model on another server: index a folder with it, search it, and
//! never send anything the user did not ask for. The server is a local mock.

use std::path::Path;
use std::process::{Command, Output};

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Counts topic words, so that texts about the same thing end up close. Not normalized,
/// and out of order, as a real server may do.
fn embeddings(request: &Request) -> ResponseTemplate {
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    let mut data: Vec<_> = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let text = text.as_str().unwrap().to_lowercase();
            let count = |words: [&str; 2]| -> f32 {
                words
                    .iter()
                    .map(|word| text.matches(word).count() as f32)
                    .sum()
            };
            let vector = [
                1.0,
                9.0 * count(["lease", "rent"]),
                9.0 * count(["boiler", "heating"]),
            ];
            serde_json::json!({ "index": index, "embedding": vector })
        })
        .collect();
    data.reverse();
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "data": data, "usage": { "total_tokens": 7 },
    }))
}

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(embeddings)
        .mount(&server)
        .await;
    server
}

fn hg(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut hg = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        hg.env_remove(key);
    }
    hg.env_remove("HG_EMBED_DUMMY")
        .env_remove("HG_EMBEDDING_API_KEY")
        .current_dir(dir)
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

fn documents(dir: &Path) {
    std::fs::create_dir_all(dir.join("docs/home/heating")).unwrap();
    std::fs::write(
        dir.join("docs/lease.txt"),
        "The lease ends in May. Rent is due monthly.",
    )
    .unwrap();
    std::fs::write(
        dir.join("docs/home/heating/boiler.md"),
        "The boiler needs service every year.",
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_indexed_and_searched_with_the_given_server() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    documents(dir.path());
    let url = format!("{}/v1", server.uri());
    let with = [
        "--data-dir",
        "rag",
        "--embedding-url",
        &url,
        "--embedding-model",
        "tiny",
    ];
    let run =
        |args: &[&str], env: &[(&str, &str)]| hg(dir.path(), &[&with[..], args].concat(), env);

    // A key for OpenAI must not reach someone else's server.
    let ingested = run(&["ingest", "docs"], &[("HG_OPENAI_API_KEY", "sk-openai")]);
    assert!(ingested.status.success(), "{}", text(&ingested));
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|r| !r.headers.contains_key("authorization"))
    );
    assert!(dir.path().join("rag/hiddengems.db").is_file());

    // The nested file was found, and the closest one comes first.
    let found = run(&["search", "who fixes the heating", "--json"], &[]);
    let hits: serde_json::Value = serde_json::from_slice(&found.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", text(&found)));
    assert_eq!(hits.as_array().unwrap().len(), 2, "{hits}");
    assert_eq!(hits[0]["document_name"], "boiler.md", "{hits}");
    // Cosine similarity, although the server does not normalize.
    let score = hits[0]["score"].as_f64().unwrap();
    assert!((0.9..=1.0001).contains(&score), "{hits}");

    let status = text(&run(&["status"], &[]));
    assert!(status.contains("external/tiny@3+norm"), "{status}");
    let stats = text(&run(&["stats"], &[]));
    assert!(stats.contains("external"), "{stats}");

    // Unchanged files are not sent again: only the question about the length is.
    let before = server.received_requests().await.unwrap().len();
    assert!(run(&["ingest", "docs"], &[]).status.success());
    assert_eq!(server.received_requests().await.unwrap().len(), before + 1);

    // Its own key is sent.
    assert!(
        run(&["search", "rent"], &[("HG_EMBEDDING_API_KEY", "sk-mine")])
            .status
            .success()
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests.last().unwrap().headers["authorization"],
        "Bearer sk-mine"
    );

    // Another model of the same length must not rank against these vectors.
    let other = [&with[..5], &["other", "search", "rent"]].concat();
    let mixed = hg(dir.path(), &other, &[]);
    assert!(!mixed.status.success(), "{}", text(&mixed));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_file_does_the_same_without_flags_and_a_known_length_saves_a_request() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    documents(dir.path());
    let file = |dimensions: u32| {
        let text = format!(
            "data_dir = 'rag'\nembedding_provider = 'external'\n\
             [providers.external_embedding]\nbase_url = '{}'\nmodel = 'tiny'\n\
             dimensions = {dimensions}\n",
            server.uri()
        );
        std::fs::write(dir.path().join("rag.toml"), text).unwrap();
    };
    file(3);
    let ingested = hg(dir.path(), &["--config", "rag.toml", "ingest", "docs"], &[]);
    assert!(ingested.status.success(), "{}", text(&ingested));
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "one per file"
    );

    file(4);
    let wrong = hg(dir.path(), &["--config", "rag.toml", "search", "rent"], &[]);
    let shown = text(&wrong);
    assert!(
        !wrong.status.success() && shown.contains("3 dims, expected 4"),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_sent_offline_or_when_another_provider_is_named() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    documents(dir.path());
    let url = server.uri();
    let env = [
        ("HG_DATA_DIR", "rag"),
        ("HG_EMBEDDING_URL", url.as_str()),
        ("HG_EMBEDDING_MODEL", "tiny"),
    ];
    let offline = hg(dir.path(), &["--offline", "ingest", "docs"], &env);
    assert!(!offline.status.success());
    assert!(text(&offline).contains("--offline"), "{}", text(&offline));
    let local = [&env[..], &[("HG_EMBEDDING_PROVIDER", "local-onnx")]].concat();
    let local = hg(dir.path(), &["ingest", "docs"], &local);
    assert!(
        text(&local).contains("no local embedding model"),
        "{}",
        text(&local)
    );
    assert!(server.received_requests().await.unwrap().is_empty());

    assert!(hg(dir.path(), &["ingest", "docs"], &env).status.success());
}

#[test]
fn mistakes_are_explained() {
    let dir = tempfile::tempdir().unwrap();
    documents(dir.path());
    let run = |args: &[&str]| {
        let output = hg(
            dir.path(),
            &[args, &["--data-dir", "rag", "ingest", "docs"]].concat(),
            &[],
        );
        assert_eq!(output.status.code(), Some(1), "{}", text(&output));
        text(&output)
    };
    let shown = run(&["--embedding-url", "http://127.0.0.1:9"]);
    assert!(shown.contains("--embedding-model"), "{shown}");
    let shown = run(&[
        "--embedding-url",
        "localhost:1234",
        "--embedding-model",
        "m",
    ]);
    assert!(shown.contains("http://localhost:1234/v1"), "{shown}");
    let shown = run(&[
        "--embedding-url",
        "http://127.0.0.1:9",
        "--embedding-model",
        "m",
    ]);
    assert!(
        shown.contains("external") && shown.contains("refused"),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_index_moves_to_another_model_as_a_whole() {
    let old = server().await;
    let new = server().await;
    let dir = tempfile::tempdir().unwrap();
    documents(dir.path());
    let run = |server: &MockServer, model: &str, args: &[&str]| {
        let url = server.uri();
        let with = ["--data-dir", "rag", "--embedding-url", &url];
        hg(
            dir.path(),
            &[&with[..], &["--embedding-model", model], args].concat(),
            &[],
        )
    };
    assert!(run(&old, "tiny", &["ingest", "docs"]).status.success());
    let refused = text(&run(&new, "other", &["search", "rent"]));
    assert!(refused.contains("hgem reindex"), "{refused}");

    // Without its files the index can still move: the text is stored in it.
    std::fs::rename(dir.path().join("docs"), dir.path().join("away")).unwrap();
    let broken = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(embeddings)
        .up_to_n_times(1)
        .mount(&broken)
        .await;
    let failed = run(&broken, "other", &["reindex"]);
    assert_eq!(failed.status.code(), Some(1), "{}", text(&failed));
    assert!(run(&old, "tiny", &["search", "rent"]).status.success());

    let moved = run(&new, "other", &["reindex"]);
    let shown = text(&moved);
    assert!(
        moved.status.success() && shown.contains("reindexed 2 passages"),
        "{shown}"
    );
    let found = text(&run(&new, "other", &["search", "who fixes the heating"]));
    assert!(
        found.starts_with("1.") && found.contains("boiler"),
        "{found}"
    );
    assert!(!run(&old, "tiny", &["search", "rent"]).status.success());
    let again = text(&run(&new, "other", &["reindex"]));
    assert!(again.contains("nothing to do"), "{again}");

    // The files count as read by the new model.
    std::fs::rename(dir.path().join("away"), dir.path().join("docs")).unwrap();
    let ingested = text(&run(&new, "other", &["ingest", "docs"]));
    assert_eq!(ingested.matches("skipped").count(), 2, "{ingested}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_tries_the_model_and_names_the_ones_there_are() {
    let server = server().await;
    let listed = serde_json::json!({ "data": [{ "id": "tiny" }, { "id": "chat" }] });
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(listed))
        .mount(&server)
        .await;
    let missing = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "data": [{ "id": "a" }] })),
        )
        .mount(&missing)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let check = |server: &MockServer, before: &[&str]| {
        let url = server.uri();
        let with = ["--embedding-url", &url, "--embedding-model", "tiny"];
        hg(
            dir.path(),
            &[before, &with[..], &["config", "check"]].concat(),
            &[],
        )
    };
    let good = check(&server, &[]);
    assert!(
        good.status.success() && text(&good).contains("search: ok, tiny"),
        "{}",
        text(&good)
    );
    // It answers 404 to the request for a vector.
    let bad = check(&missing, &[]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(text(&bad).contains("It offers: a"), "{}", text(&bad));

    let before = server.received_requests().await.unwrap().len();
    assert_eq!(check(&server, &["--offline"]).status.code(), Some(1));
    assert_eq!(server.received_requests().await.unwrap().len(), before);
}
