//! Hugging Face download client (IDX-4): resumable file fetches over HTTPS (rustls, no
//! native TLS dependency). Every URL names a commit and every file is checked against its
//! pinned SHA-256 while it streams, so nothing unverified is ever renamed into place.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncSeekExt, AsyncWriteExt, SeekFrom};

use super::RemoteFile;
use super::verify::{hash_prefix, to_hex};
use crate::error::{Error, Result};

/// Root of the public HF resolve endpoints; [`HfClient::mirror`] replaces it.
const DEFAULT_BASE_URL: &str = "https://huggingface.co";
/// Optional bearer token for gated Hugging Face repositories (never logged, and never sent
/// to another host).
pub const ENV_HF_TOKEN: &str = "HF_TOKEN";

/// Progress of one file download, delivered to the caller's sink (IDX-17: `hgem models
/// download` renders a stderr progress line; hg-core stays UI-free). `resumed` marks a
/// Range continuation of an earlier partial download.
#[derive(Clone, Debug)]
pub struct DownloadProgress<'a> {
    pub repo: &'a str,
    pub path: &'a str,
    /// Bytes of the file on disk so far (including the resumed prefix).
    pub bytes_done: u64,
    pub total: u64,
    pub resumed: bool,
}

/// The callback sink [`HfClient::download_file`] reports to. Called after
/// every streamed chunk and once at completion; cheap enough to call per chunk.
///
/// Called while the caller holds the model's
/// [`DownloadLock`](super::lock::DownloadLock), so the sink must not wait for another
/// download of the same model. `hgem models download`'s sink only renders.
pub type OnProgress<'a> = &'a (dyn Fn(&DownloadProgress<'_>) + Send + Sync);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Download client for `https://huggingface.co/<repo>/resolve/<commit>/<path>`, or for
/// another server with the same paths.
#[derive(Clone, Debug)]
pub struct HfClient {
    http: reqwest::Client,
    base_url: String,
}

impl HfClient {
    /// A client for the public endpoint.
    pub fn new() -> Result<Self> {
        Self::pointing_at(DEFAULT_BASE_URL)
    }

    /// A client for a server the user chose instead of Hugging Face. It needs no trust:
    /// every file is still checked against its pinned hash. It never gets the token.
    pub fn mirror(base_url: &str) -> Result<Self> {
        let refuse = |why: &str| Err(Error::config("download address", why));
        let Ok(url) = reqwest::Url::parse(base_url) else {
            return refuse("not a web address; it looks like https://mirror.example.com");
        };
        if !matches!(url.scheme(), "http" | "https") {
            return refuse("must start with https:// or http://");
        }
        // Addresses appear in progress and error messages.
        if !url.username().is_empty() || url.password().is_some() {
            return refuse("must not contain a user name or password");
        }
        if url.query().is_some() || url.fragment().is_some() {
            return refuse("must end before `?` or `#`: file paths are added to it");
        }
        Self::pointing_at(url.as_str())
    }

    /// A client for any endpoint, unchecked (tests point this at a local server).
    pub fn pointing_at(base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("hiddengems/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|e| Error::config("network", format!("http client: {e}")))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    /// Downloads `file` into `dest`, streaming into a `.part` temp file with Range resume
    /// and atomically renaming into `dest` once size and SHA-256 both match the pin. On a
    /// hash mismatch the `.part` is deleted: resuming it could never succeed. Returns
    /// whether the download resumed a partial `.part` file instead of starting over.
    pub async fn download_file(
        &self,
        file: &RemoteFile,
        dest: &Path,
        on_progress: OnProgress<'_>,
    ) -> Result<bool> {
        let &RemoteFile {
            repo,
            commit,
            path,
            size: expected_size,
            sha256,
            ..
        } = file;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(Error::Io)?;
        }
        let part = part_path(dest);
        let url = format!("{}/{repo}/resolve/{commit}/{path}", self.base_url);
        let have = tokio::fs::metadata(&part)
            .await
            .map(|meta| meta.len())
            .unwrap_or(0);

        let mut request = self.http.get(&url);
        if self.base_url == DEFAULT_BASE_URL
            && let Ok(token) = std::env::var(ENV_HF_TOKEN)
            && !token.trim().is_empty()
        {
            request = request.bearer_auth(token.trim());
        }
        if have > 0 && have < expected_size {
            request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let response = request
            .send()
            .await
            .map_err(|e| io_error(format!("GET {url}: {e}")))?;
        let status = response.status();

        // 206 = the Range was honored: append to what we have. 200 = full restart (the
        // server ignored the Range, or there was nothing to resume).
        let resume = status == reqwest::StatusCode::PARTIAL_CONTENT;
        let start = if resume { have } else { 0 };
        if resume && have > 0 {
            // Sanity: a 206 must start at the requested offset and match expected_size.
            let header = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok());
            if let Some(value) = header {
                let Some((range_start, total)) = parse_content_range(value) else {
                    return Err(io_error(format!(
                        "malformed Content-Range `{value}` for {url}"
                    )));
                };
                if range_start != have {
                    return Err(io_error(format!(
                        "server returned Content-Range starting at {range_start}, expected {have} for {url}"
                    )));
                }
                if total != expected_size {
                    return Err(io_error(format!(
                        "server reports {total} bytes for {url}, expected {expected_size}"
                    )));
                }
            }
        }
        if !status.is_success() {
            return Err(io_error(format!("{status} while fetching {url}")));
        }

        // A login page or proxy error answered with 200: refuse it before it becomes a
        // partial that a later run would resume.
        if !resume
            && let Some(length) = response.content_length()
            && length != expected_size
        {
            return Err(io_error(format!(
                "server offers {length} bytes for {url}, expected {expected_size}"
            )));
        }

        let progress = |bytes_done: u64| {
            on_progress(&DownloadProgress {
                repo,
                path,
                bytes_done,
                total: expected_size,
                resumed: resume,
            })
        };
        progress(start);

        // A resumed file is verified whole: the kept prefix goes through the hash first.
        let mut hasher = if start > 0 {
            let part = part.clone();
            tokio::task::spawn_blocking(move || hash_prefix(&part, start))
                .await
                .map_err(|e| io_error(format!("hashing task failed: {e}")))??
        } else {
            Sha256::new()
        };

        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)
            .await
            .map_err(Error::Io)?;
        file.set_len(start).await.map_err(Error::Io)?;
        file.seek(SeekFrom::Start(start)).await.map_err(Error::Io)?;

        let mut written = start;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| io_error(format!("stream {url}: {e}")))?;
            file.write_all(&chunk).await.map_err(Error::Io)?;
            hasher.update(&chunk);
            written += chunk.len() as u64;
            // Never let a wrong or hostile response fill the disk.
            if written > expected_size {
                break;
            }
            progress(written);
        }
        file.flush().await.map_err(Error::Io)?;
        drop(file);

        if written != expected_size {
            // The stream ended without an error, so this is all the server has: resuming
            // could never complete it.
            tokio::fs::remove_file(&part).await.map_err(Error::Io)?;
            return Err(io_error(format!(
                "{url} delivered {written} bytes, expected {expected_size}"
            )));
        }
        let actual = to_hex(&hasher.finalize());
        if actual != sha256 {
            tokio::fs::remove_file(&part).await.map_err(Error::Io)?;
            return Err(io_error(format!(
                "{url} does not match its pinned SHA-256 (expected {sha256}, got {actual}); \
                 the download was deleted, run it again to start fresh"
            )));
        }
        tokio::fs::rename(&part, dest).await.map_err(Error::Io)?;
        Ok(resume)
    }
}

/// Companion partial-download path beside `dest` (`foo.onnx` -> `foo.onnx.part`).
pub(crate) fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// Parses `bytes <start>-<end>/<total>` into `(start, total)`.
fn parse_content_range(header: &str) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes ")?;
    let (range, total) = spec.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    Some((start.parse().ok()?, total.parse().ok()?))
}

fn io_error(message: String) -> Error {
    Error::Io(std::io::Error::other(message))
}

#[cfg(test)]
pub mod tests;
