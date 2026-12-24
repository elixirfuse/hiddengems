//! `hgem models download --pirateface` (feature `pirateface`): the pinned files from the
//! Pirate Face network. Per file it tries BitTorrent peers, then the site's web copy, then
//! Hugging Face. None of them is trusted: core's pin decides.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use async_trait::async_trait;
use pirateface::config::{Config as PfConfig, DEFAULT_HF_ENDPOINT};
use pirateface::download::{Downloader, Event, Request, Source};
use tokio::sync::mpsc;

use hiddengems_core::config::Config;
use hiddengems_core::error::{Error, Result};
use hiddengems_core::models::{
    self, DownloadProgress, ENV_HF_TOKEN, ModelEntry, ModelSource, OnProgress, RemoteFile,
};

/// Downloads `entry` and says where each file came from.
pub fn download(
    config: &Config,
    entry: &ModelEntry,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let models_dir = config.models_dir();
    let settings = PfConfig::from_env().context("reading the PF_* settings")?;
    let source = PirateFace::new(settings, models::staging_dir(&models_dir, &entry.id))
        .context("starting Pirate Face")?;
    let code = super::models::fetch(&models_dir, entry, &source, out)?;
    for (path, from) in source.served.lock().unwrap().iter() {
        writeln!(out, "from {:<12} {path}", format!("{}:", from.label()))
            .context("writing download")?;
    }
    // Closes the torrent files first: Windows cannot delete open ones.
    drop(source);
    if let Err(error) = models::discard_staging(&models_dir, &entry.id) {
        tracing::warn!(target: "models", %error, "could not delete the temporary download files; `hgem models gc` will");
    }
    Ok(code)
}

struct PirateFace {
    downloader: Downloader,
    staging: PathBuf,
    /// Repo path of each delivered file and who delivered it.
    served: Mutex<Vec<(String, Source)>>,
}

impl PirateFace {
    fn new(settings: PfConfig, staging: PathBuf) -> pirateface::Result<Self> {
        Self::with(restrict(settings, &staging), staging)
    }

    fn with(settings: PfConfig, staging: PathBuf) -> pirateface::Result<Self> {
        Ok(Self {
            downloader: Downloader::new(settings)?,
            staging,
            served: Mutex::default(),
        })
    }
}

/// `PF_*` may tune the network, but the flag beats `PF_DISABLE`, and a model download must
/// not share the user's bandwidth, ask the site to add a repo, or leave a second copy in
/// other caches. The token goes to huggingface.co only, whatever `HF_ENDPOINT` says, and
/// only from the variable `hgem` documents.
fn restrict(mut settings: PfConfig, staging: &Path) -> PfConfig {
    settings.disabled = false;
    settings.no_upload = true;
    settings.upload_rate = 0;
    settings.no_rescue = true;
    settings.cache_dir = staging.join("pf");
    settings.hf_endpoint = DEFAULT_HF_ENDPOINT.to_owned();
    settings.hf_token = std::env::var(ENV_HF_TOKEN)
        .ok()
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty());
    settings
}

#[async_trait]
impl ModelSource for PirateFace {
    async fn fetch(
        &self,
        file: &RemoteFile,
        dest: &Path,
        on_progress: OnProgress<'_>,
    ) -> Result<bool> {
        let progress = |bytes_done: u64| {
            on_progress(&DownloadProgress {
                repo: file.repo,
                path: file.path,
                bytes_done,
                total: file.size,
                resumed: false,
            })
        };
        let render = |event: Event| match event {
            // The end is reported once, after the check.
            Event::Progress { done, .. } if done < file.size => progress(done),
            Event::FileStart { path, source, .. } => {
                eprintln!("{path}: trying {}", source.label());
            }
            Event::Fallback { path, from, reason } => {
                eprintln!("\n{path}: {} failed: {reason}", from.label());
            }
            Event::Note(note) => eprintln!("{note}"),
            _ => {}
        };

        // The event callback must be 'static and `on_progress` is borrowed: a channel
        // brings the events back here.
        let (events, mut inbox) = mpsc::unbounded_channel();
        let downloader = self.downloader.clone().with_events(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let request = Request {
            repo: file.repo.to_owned(),
            revision: Some(file.commit.to_owned()),
            files: vec![file.path.to_owned()],
            // Two repos of one model may use the same path.
            local_dir: Some(self.staging.join("files").join(file.commit)),
            concurrency: 1,
        };
        let mut download = std::pin::pin!(downloader.download(&request));
        let outcome = loop {
            tokio::select! {
                Some(event) = inbox.recv() => render(event),
                outcome = &mut download => break outcome,
            }
        };
        while let Ok(event) = inbox.try_recv() {
            render(event);
        }
        let delivered = outcome
            .map_err(other)?
            .files
            .pop()
            .ok_or_else(|| other(format!("{}: Pirate Face delivered nothing", file.path)))?;

        let (staged, pin, dest) = (delivered.local, file.clone(), dest.to_owned());
        tokio::task::spawn_blocking(move || models::install(&staged, &pin, &dest))
            .await
            .map_err(other)??;
        progress(file.size);
        let mut served = self.served.lock().unwrap();
        served.push((file.path.to_owned(), delivered.source));
        Ok(false)
    }
}

fn other(error: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const SHA_1234567: &str = "8bb0cf6eb9b17d0f7d22b456f121257dc1254e1f01665370476383ea776df414";

    fn pin() -> RemoteFile {
        RemoteFile {
            repo: "test/repo",
            commit: COMMIT,
            path: "tree/weights.bin",
            local: "weights.bin",
            size: 7,
            sha256: SHA_1234567,
        }
    }

    /// A server that is Hugging Face and a Pirate Face without listings, offering `body`
    /// and announcing `sha256` for it.
    async fn serving(body: &str, sha256: &str) -> MockServer {
        let server = MockServer::start().await;
        let listing = serde_json::json!({
            "sha": COMMIT,
            "siblings": [{
                "rfilename": pin().path,
                "size": body.len(),
                "lfs": { "sha256": sha256, "size": body.len() },
            }],
        });
        Mock::given(method("GET"))
            .and(path(format!("/api/models/test/repo/revision/{COMMIT}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(listing))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/test/repo/resolve/{COMMIT}/tree/weights.bin"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        server
    }

    /// The source against `server` instead of the real sites.
    fn source(server: &MockServer, staging: PathBuf) -> PirateFace {
        let mut settings = restrict(PfConfig::from_env().unwrap(), &staging);
        settings.api = server.uri();
        settings.hf_endpoint = server.uri();
        settings.hf_token = None;
        PirateFace::with(settings, staging).unwrap()
    }

    #[test]
    fn the_environment_cannot_turn_on_uploads_or_redirect_the_token() {
        let mut settings = PfConfig::from_env().unwrap();
        settings.no_upload = false;
        settings.upload_rate = 1_000_000;
        settings.no_rescue = false;
        settings.hf_endpoint = "https://elsewhere.example.com".to_owned();
        let settings = restrict(settings, Path::new("staging"));
        assert!(settings.no_upload && settings.no_rescue);
        assert_eq!(settings.upload_rate, 0);
        assert_eq!(settings.hf_endpoint, "https://huggingface.co");
        assert!(settings.cache_dir.starts_with("staging"));
    }

    #[tokio::test]
    async fn an_unlisted_repo_still_arrives_and_is_attributed() {
        let dir = tempfile::tempdir().unwrap();
        let server = serving("1234567", SHA_1234567).await;
        let source = source(&server, dir.path().join("staging"));
        let dest = dir.path().join("set").join("weights.bin");
        let seen = Mutex::new(Vec::new());
        source
            .fetch(&pin(), &dest, &|event| {
                seen.lock().unwrap().push(event.bytes_done)
            })
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"1234567");
        let ends = seen.lock().unwrap().iter().filter(|&&n| n == 7).count();
        assert_eq!(ends, 1);
        assert_eq!(
            *source.served.lock().unwrap(),
            [("tree/weights.bin".to_owned(), Source::HuggingFace)]
        );
    }

    /// The upstream listing vouches for other bytes: only our pin can refuse them.
    #[tokio::test]
    async fn bytes_the_network_vouches_for_still_need_our_pin() {
        let dir = tempfile::tempdir().unwrap();
        let sha = hiddengems_core::index::hex_digest(b"1234568");
        let server = serving("1234568", &sha).await;
        let source = source(&server, dir.path().join("staging"));
        let dest = dir.path().join("weights.bin");
        let error = source.fetch(&pin(), &dest, &|_| {}).await.unwrap_err();
        assert!(error.to_string().contains("pinned SHA-256"), "{error}");
        assert!(!dest.exists());
        assert!(source.served.lock().unwrap().is_empty());
    }
}
