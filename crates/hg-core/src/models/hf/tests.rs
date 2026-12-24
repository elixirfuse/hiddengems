use std::path::Path;
use std::sync::Arc;

use super::{HfClient, part_path};
use crate::models::{RemoteFile, test_file};

/// SHA-256 of `0123456789`, the body most tests serve.
const DIGITS: &str = "84d89877f0d4041efb6bf91a16f0248f2fd573e6af05c19f96bedb9f882f7882";

fn digits() -> RemoteFile {
    test_file("tokenizer.model", 10, DIGITS)
}

/// A minimal HTTP/1.1 static server with Range support, for exercising the resume
/// path without the network. Serves every path with `body` (or its suffix).
pub struct TestServer {
    pub url: String,
    handle: Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    port: u16,
    /// Request lines seen, e.g. `GET /repo/resolve/<commit>/<path> HTTP/1.1`.
    pub requests: Arc<std::sync::Mutex<Vec<String>>>,
}

impl TestServer {
    pub async fn serve_static(body: &'static [u8]) -> Self {
        use std::io::Write as _;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handle = Arc::new(std::sync::Mutex::new(None));
        let thread_body = body;
        let shutdown_flag = Arc::clone(&shutdown);
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);

        let join = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shutdown_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                // Read just the request head (through the blank line); reading to
                // EOF would deadlock against keep-alive clients.
                let mut request = String::new();
                let mut buffer = [0u8; 1024];
                loop {
                    match std::io::Read::read(&mut stream, &mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            request.push_str(&String::from_utf8_lossy(&buffer[..n]));
                            if request.contains("\r\n\r\n") || request.contains("\n\n") {
                                break;
                            }
                        }
                    }
                }
                seen.lock()
                    .unwrap()
                    .push(request.lines().next().unwrap_or_default().to_owned());
                let range = request
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("range:"))
                    .and_then(|line| line.split_once('=').map(|(_, value)| value.to_owned()));
                let (status, range_start, payload) =
                    match range.as_deref().and_then(|value| value.split_once('-')) {
                        Some((start, "")) => {
                            let start: usize = start.parse().unwrap();
                            let clamped = start.min(thread_body.len());
                            ("206 Partial Content", clamped, &thread_body[clamped..])
                        }
                        _ => ("200 OK", 0, thread_body),
                    };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Range: bytes {range_start}-{}/{}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    thread_body.len().saturating_sub(1),
                    thread_body.len(),
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(payload);
                let _ = stream.flush();
            }
        });
        *handle.lock().unwrap() = Some(join);
        Self {
            url: format!("http://127.0.0.1:{port}"),
            handle,
            shutdown,
            port,
            requests,
        }
    }

    pub async fn shutdown(self) {
        // Let the listener loop exit, then join the thread without blocking async.
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        let handle = self.handle.lock().unwrap().take();
        tokio::task::spawn_blocking(move || {
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        })
        .await
        .ok();
    }
}

#[tokio::test]
async fn downloads_a_full_file_and_verifies_the_size() {
    let server = TestServer::serve_static(b"0123456789").await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nested/file.bin");

    let client = HfClient::pointing_at(&server.url).unwrap();
    client
        .download_file(&digits(), &dest, &|_| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");

    // A size mismatch is an error, never a silent truncation.
    let err = client
        .download_file(&test_file("tokenizer.model", 99, DIGITS), &dest, &|_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("expected 99"), "{err}");
    server.shutdown().await;
}

#[tokio::test]
async fn resumes_a_partial_download_with_a_range_request() {
    let server = TestServer::serve_static(b"0123456789").await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file.bin");
    let part = part_path(&dest);
    std::fs::write(&part, b"01234").unwrap(); // 5 of 10 bytes from a previous run

    let client = HfClient::pointing_at(&server.url).unwrap();
    client
        .download_file(&digits(), &dest, &|_| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");
    assert!(!part.exists(), "part file is atomically renamed into dest");
    server.shutdown().await;
}

#[tokio::test]
async fn the_progress_sink_sees_the_resume_offset_and_completion() {
    let server = TestServer::serve_static(b"0123456789").await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file.bin");
    std::fs::write(part_path(&dest), b"0123").unwrap(); // 4 of 10 bytes

    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = {
        let events = Arc::clone(&events);
        move |event: &super::DownloadProgress<'_>| {
            events
                .lock()
                .unwrap()
                .push((event.bytes_done, event.resumed));
        }
    };
    let client = HfClient::pointing_at(&server.url).unwrap();
    let resumed = client.download_file(&digits(), &dest, &sink).await.unwrap();
    assert!(resumed, "a 206 resume is reported");
    let events = events.lock().unwrap().clone();
    assert_eq!(events.first().copied(), Some((4, true)), "resume offset");
    assert_eq!(
        events.last().copied(),
        Some((10, true)),
        "the final event lands on the exact size"
    );
    assert!(
        events.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "progress is monotonic: {events:?}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn server_errors_surface_as_io_errors() {
    let dir = tempfile::tempdir().unwrap();
    let client = HfClient::pointing_at("http://127.0.0.1:1/repo").unwrap();
    let err = client
        .download_file(&digits(), &dir.path().join("x"), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, crate::error::Error::Io(_)), "{err:?}");
}

/// Downloads `file` from a server that answers `body`; returns the result and what is
/// left on disk as `(dest, part)`.
async fn fetch(
    body: &'static [u8],
    partial: &[u8],
    file: &RemoteFile,
    dir: &Path,
) -> (crate::error::Result<bool>, bool, bool) {
    let server = TestServer::serve_static(body).await;
    let dest = dir.join("file.bin");
    if !partial.is_empty() {
        std::fs::write(part_path(&dest), partial).unwrap();
    }
    let client = HfClient::pointing_at(&server.url).unwrap();
    let result = client.download_file(file, &dest, &|_| {}).await;
    server.shutdown().await;
    (result, dest.exists(), part_path(&dest).exists())
}

#[tokio::test]
async fn the_url_names_the_pinned_commit() {
    let server = TestServer::serve_static(b"0123456789").await;
    let dir = tempfile::tempdir().unwrap();
    let file = digits();
    let client = HfClient::pointing_at(&server.url).unwrap();
    client
        .download_file(&file, &dir.path().join("f"), &|_| {})
        .await
        .unwrap();
    let expected = format!("/{}/resolve/{}/{} ", file.repo, file.commit, file.path);
    let requests = server.requests.lock().unwrap().clone();
    assert!(requests[0].contains(&expected), "{requests:?}");
    server.shutdown().await;
}

#[tokio::test]
async fn a_tampered_file_of_the_right_size_is_refused_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let (result, dest, part) = fetch(b"0123456780", b"", &digits(), dir.path()).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(!dest, "unverified bytes never reach the final path");
    assert!(!part, "a poisoned partial must not be resumed");
}

#[tokio::test]
async fn a_corrupt_partial_fails_the_resume_and_the_next_run_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let (result, dest, part) = fetch(b"0123456789", b"xxxxx", &digits(), dir.path()).await;
    assert!(result.unwrap_err().to_string().contains("SHA-256"));
    assert!(!dest && !part);
    let (result, dest, _) = fetch(b"0123456789", b"", &digits(), dir.path()).await;
    assert!(!result.unwrap(), "started over");
    assert!(dest);
}

#[tokio::test]
async fn an_oversized_body_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (result, dest, _) = fetch(b"0123456789-and-more", b"", &digits(), dir.path()).await;
    assert!(result.unwrap_err().to_string().contains("expected 10"));
    assert!(!dest);
}

/// A login page or proxy error with status 200. Kept as a partial, it would be resumed and
/// ruin the next full download.
#[tokio::test]
async fn a_response_of_the_wrong_length_leaves_no_partial() {
    for body in [&b"<html>"[..], b"0123456789-and-more"] {
        let dir = tempfile::tempdir().unwrap();
        let (result, dest, part) = fetch(body, b"", &digits(), dir.path()).await;
        assert!(result.unwrap_err().to_string().contains("expected 10"));
        assert!(!dest && !part, "{} bytes", body.len());
    }
}

#[test]
fn a_mirror_must_be_a_plain_web_address() {
    for good in ["https://hf.example.com", "http://127.0.0.1:8080/hf/"] {
        let client = HfClient::mirror(good).unwrap();
        assert_eq!(client.base_url, good.trim_end_matches('/'));
    }
    for bad in [
        "",
        "hf.example.com",
        "file:///etc",
        "ftp://hf.example.com",
        "https://me:secret@hf.example.com",
        "https://hf.example.com?key=secret",
        "https://hf.example.com/#x",
    ] {
        let error = HfClient::mirror(bad).unwrap_err().to_string();
        assert!(error.contains("download address"), "{bad}: {error}");
        assert!(!error.contains("secret"), "{error}");
    }
}
