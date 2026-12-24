//! The settings page against a small server on this computer: check, save, take effect.
//! Reads the system keychain for the server's address and finds nothing; writes nothing.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use hiddengems::EngineOptions;
use hiddengems_app::ask::{answer, matches};
use hiddengems_app::ingest::import;
use hiddengems_app::settings::{Part, Place, Server, read, rebuild, save, save_with};
use hiddengems_app::speakers::choose;
use hiddengems_app::state::App;

fn chat(text: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\ndata: [DONE]\n\n")
}

/// Search models `three` and `four`, named after the length of their vectors, an answer
/// model `chat` and a speech model `ear`. Returns the address.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            std::thread::spawn(move || respond(stream.unwrap()));
        }
    });
    address
}

fn respond(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header.trim().is_empty() {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8_lossy(&body);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let model = json["model"].as_str().unwrap_or_default();
    let reply = if request.contains("/embeddings") && ["three", "four"].contains(&model) {
        let mut vector = vec![1.0; 3];
        vector.extend((model == "four").then_some(1.0));
        let inputs = json["input"].as_array().map_or(1, Vec::len);
        let data: Vec<_> = (0..inputs)
            .map(|index| serde_json::json!({ "index": index, "embedding": vector }))
            .collect();
        Some(serde_json::json!({ "data": data }).to_string())
    } else if request.contains("/chat/completions") && model == "chat" {
        let german = body.contains("the whole answer in German");
        Some(chat(if german { "Im Mai." } else { "In May." }))
    } else if request.contains("/audio/transcriptions") && body.contains("ear") {
        Some(r#"{"text":""}"#.to_owned())
    } else if request.contains("/models") {
        Some(r#"{"data":[{"id":"three"},{"id":"four"}]}"#.to_owned())
    } else {
        None
    };
    let (status, text) = match reply {
        Some(text) => ("200 OK", text),
        None => ("404 Not Found", "no such model".to_owned()),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
}

fn app(dir: &Path) -> Arc<App> {
    let file = dir.join("hiddengems.toml");
    std::fs::write(&file, "# mine\ndata_dir = 'data'\nmodels_dir = 'models'\n").unwrap();
    Arc::new(App::with_user_file(file, EngineOptions::default()))
}

/// An address where nothing listens: the port was free a moment ago.
fn nobody() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}/v1", listener.local_addr().unwrap())
}

fn on(url: &str, model: &str) -> Option<Server> {
    Some(Server {
        base_url: url.into(),
        model: model.into(),
        key: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_checked_saved_and_used_at_once() {
    let url = server();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lease.txt"), "The lease ends in May.").unwrap();
    std::fs::write(dir.path().join("boiler.txt"), "The boiler is new.").unwrap();
    let app = app(dir.path());
    let files = || vec![dir.path().join("lease.txt"), dir.path().join("boiler.txt")];
    let file = || std::fs::read_to_string(dir.path().join("hiddengems.toml")).unwrap();

    // No model is installed here, and a wrong name changes nothing.
    assert_eq!(read(&app).await.unwrap().search.place, Place::Here);
    let before = file();
    let error = save(&app, Part::Search, on(&url, "five"))
        .await
        .unwrap_err();
    assert!(
        error.message.contains("It offers: four, three"),
        "{error:?}"
    );
    let error = save(&app, Part::Speech, on("localhost:1", "ear")).await;
    assert!(error.unwrap_err().message.contains("full address"));
    for part in [Part::Search, Part::Answers, Part::Speech] {
        let error = save(&app, part, on(&nobody(), "m")).await.unwrap_err();
        assert_eq!(error.kind, "unreachable", "{part:?}: {error:?}");
        assert!(error.message.starts_with("127.0.0.1:"), "{error:?}");
        assert!(!error.message.contains("http"), "plain words: {error:?}");
    }
    assert_eq!(file(), before);
    assert_eq!(
        matches(&app, "lease", Vec::new()).await.err().unwrap().kind,
        "needs_search"
    );

    save(&app, Part::Search, on(&url, "three")).await.unwrap();
    save(&app, Part::Answers, on(&url, "chat")).await.unwrap();
    save(&app, Part::Speech, on(&url, "ear")).await.unwrap();
    assert!(file().starts_with("# mine\n"), "{}", file());
    let shown = read(&app).await.unwrap();
    assert_eq!(
        (shown.search.place, shown.search.model, shown.search.has_key),
        (Place::Server, "three".into(), false)
    );
    assert_eq!(shown.speech.place, Place::Server);

    assert_eq!(import(&app, files(), |_| {}).await.unwrap().added, 2);
    assert_eq!(matches(&app, "lease", Vec::new()).await.unwrap().len(), 2);
    let said = answer(&app, "When?", Vec::new(), None, Vec::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(said.text, "In May.");
    let said = answer(
        &app,
        "When?",
        Vec::new(),
        Some("German".into()),
        Vec::new(),
        |_| {},
    );
    assert_eq!(said.await.unwrap().text, "Im Mai.");

    // Another search model needs the index rebuilt, and says so everywhere.
    save(&app, Part::Search, on(&url, "four")).await.unwrap();
    assert_eq!(
        matches(&app, "lease", Vec::new()).await.err().unwrap().kind,
        "other_model"
    );
    let error = import(&app, files(), |_| {}).await.unwrap_err();
    assert_eq!(error.kind, "other_model");
    let stop = Arc::clone(&app);
    let done = rebuild(&app, move |_| {
        stop.stop_import.store(true, Ordering::Relaxed)
    })
    .await;
    assert!(!done.unwrap(), "stopped");
    assert_eq!(
        matches(&app, "lease", Vec::new()).await.err().unwrap().kind,
        "other_model"
    );
    assert!(rebuild(&app, |_| {}).await.unwrap());
    assert_eq!(matches(&app, "lease", Vec::new()).await.unwrap().len(), 2);

    // Back to this computer. The address stays for the next time.
    save(&app, Part::Answers, None).await.unwrap();
    let shown = read(&app).await.unwrap().answers;
    assert_eq!((shown.place, shown.base_url), (Place::Here, url));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_key_cannot_be_kept_is_not_used() {
    let url = server();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    // What the next start of the app would use.
    let saved = || {
        let file = dir.path().join("hiddengems.toml");
        let next = App::with_user_file(file, EngineOptions::default());
        next.config().unwrap()
    };
    save(&app, Part::Search, on(&url, "three")).await.unwrap();
    let before = saved();

    let mut new = on(&url, "four").unwrap();
    new.key = Some("secret".into());
    let refused = save_with(&app, Part::Search, Some(new), async |_, _| {
        // The system can ask for a password first. Until then the rest of the page works.
        choose(&app, "off").unwrap();
        Err(hiddengems_core::Error::config("keychain", "locked"))
    });
    assert!(refused.await.unwrap_err().message.contains("locked"));

    let mut expected = (*before).clone();
    expected.audio.speakers = "off".into();
    assert_eq!(*saved(), expected);
    assert_eq!(app.config().unwrap().providers, expected.providers);
    let shown = read(&app).await.unwrap().search;
    assert_eq!((shown.place, shown.model), (Place::Server, "three".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_changes_during_an_import_or_offline() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let importing = app.importing.lock().await;
    assert_eq!(
        save(&app, Part::Search, None).await.unwrap_err().kind,
        "busy"
    );
    drop(importing);

    let file = dir.path().join("hiddengems.toml");
    std::fs::write(&file, "offline = true\n").unwrap();
    let app = App::with_user_file(file, EngineOptions::default());
    let error = save(&Arc::new(app), Part::Search, on("http://127.0.0.1:9", "m")).await;
    assert_eq!(error.unwrap_err().kind, "offline");
}
