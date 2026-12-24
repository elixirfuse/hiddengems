//! `hgem serve` (IDX-19, feature `serve`): the index and the search model over gRPC, for other
//! programs on this computer.
//!
//! The contract is `proto/hiddengems.proto`, which also says what each status code means. This is
//! a thin layer: the methods in [`handlers`] and [`text`] call the store, pipeline and provider
//! that the other `hgem` commands use, with the same configuration and search model
//! ([`crate::embedder::build`], so `HG_EMBED_DUMMY=1` works here too). No gRPC code or dependency
//! is in `hg-core`.
//!
//! It listens on TCP loopback (`[serve] bind` and `port`), or on a Unix socket instead
//! (`[serve] uds_path`). Neither has a login or encryption. Ctrl-C stops accepting first and
//! then finishes the requests at work.

pub mod handlers;
pub mod service;
pub mod text;

/// The generated service over the in-process stack, see [`service`].
pub struct Service {
    pub(super) stack: Stack,
}

impl Service {
    pub fn new(stack: Stack) -> Self {
        Self { stack }
    }
}

/// What `tonic-prost-build` generates from the `.proto` (build.rs): messages, server and client.
/// Public so that the acceptance test can use the client.
pub mod pb {
    tonic::include_proto!("hiddengems.v1");
}

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use anyhow::Context;

use hiddengems_core::chunk::{CharChunker, TokenChunker, Tokenizer};
use hiddengems_core::config::Config;
use hiddengems_core::contract::{Chunker, EmbedInput, EmbeddingProvider};
use hiddengems_core::index::{CooldownPolicy, IndexOptions, IndexPipeline};
use hiddengems_core::store::Store;

use crate::embedder::{self, Embedder};

/// Everything the RPC handlers need: the same provider/chunker/store wiring the
/// other subcommands build, held shared so the server can answer concurrently.
pub struct Stack {
    pub store: Arc<Store>,
    /// The resolved embedder (the usage-ledger concrete types stay reachable).
    pub embedder: Embedder,
    /// The embedder behind the retry chain, for query/embedding RPCs.
    pub provider: Arc<dyn EmbeddingProvider>,
    /// The token chunker when a SentencePiece model is installed; its tokenizer backs
    /// `Tokenize`/`TruncateText`. `None` degrades those to `FailedPrecondition`.
    pub token_chunker: Option<Arc<TokenChunker>>,
    /// The chunker `SplitText` and `PutDocument` use (token when installed, the
    /// char fallback otherwise, like `hgem ingest`).
    pub chunker: Arc<dyn Chunker>,
    pub config: Arc<Config>,
    /// How much of the embedder's usage the cost ledger already holds.
    pub recorded: AtomicU64,
}

impl Stack {
    /// Resolves the stack for `config` the way `hgem ingest`/`hgem search` do: the
    /// configured embedding provider (or the `HG_EMBED_DUMMY` mock) and the tokenizer
    /// chunker with the char fallback (IDX-3).
    pub async fn build(config: &Arc<Config>, offline: bool) -> anyhow::Result<Self> {
        let embedder = embedder::build(config, offline)
            .await
            .context("resolving the embedder")?;
        let token_chunker = Tokenizer::open_default(Some(&config.models_dir()))
            .ok()
            .map(|tokenizer| Arc::new(TokenChunker::new(tokenizer)));
        let chunker: Arc<dyn Chunker> = match &token_chunker {
            Some(token_chunker) => Arc::clone(token_chunker) as Arc<dyn Chunker>,
            None => Arc::new(CharChunker::new()),
        };
        let store = Arc::new(Store::open(config.db_path()).context("opening the index")?);
        Ok(Self {
            provider: embedder.provider(config),
            store,
            embedder,
            token_chunker,
            chunker,
            config: Arc::clone(config),
            recorded: AtomicU64::new(0),
        })
    }

    /// The vector of one input.
    pub(super) async fn embed(&self, input: EmbedInput) -> Result<Vec<f32>, tonic::Status> {
        let vectors = self.provider.embed(&[input]).await;
        // Before looking at the result: a failed retry chain can have spent money too.
        self.record_usage().await;
        vectors
            .map_err(|error| handlers::status(&error))?
            .into_iter()
            .next()
            .ok_or_else(|| tonic::Status::internal("the provider returned no embedding"))
    }

    /// Adds what the search model used since the last call to the cost ledger.
    pub(super) async fn record_usage(&self) {
        hiddengems::embedder::record_usage(&self.store, &self.embedder, &self.recorded).await;
    }

    /// The pipeline `PutDocument` builds per request: the request's chunk params
    /// override the config ones (invariant 6 records what a document actually used).
    pub(super) fn pipeline(
        &self,
        max_tokens_per_chunk: usize,
        chunk_overlap: usize,
    ) -> hiddengems_core::index::IndexPipeline {
        IndexPipeline::new(
            Arc::clone(&self.store),
            Arc::clone(&self.provider),
            Arc::clone(&self.chunker),
            Box::new(CooldownPolicy::from_config(&self.config.indexing)),
            IndexOptions {
                rag_engine: hiddengems_core::index::DEFAULT_RAG_ENGINE.to_owned(),
                max_tokens_per_chunk,
                chunk_overlap,
                vision_tokens_per_image: self.config.indexing.vision_tokens_per_image,
                pdf_render_dpi: self.config.indexing.pdf_render_dpi,
                ocr_language: self.config.indexing.ocr_language.clone(),
            },
        )
    }
}

/// What the server listens on.
pub enum Bound {
    Tcp(tokio::net::TcpListener),
    #[cfg(unix)]
    Unix(tokio_stream::wrappers::UnixListenerStream),
}

impl Bound {
    /// Binds per `[serve]`: the Unix socket when `uds_path` is set (parent dir
    /// created, a socket left by a crashed run replaced), else TCP loopback
    /// `bind:port`. Port 0 gives the OS an ephemeral port (the acceptance test).
    pub async fn from_config(config: &Config) -> anyhow::Result<Self> {
        config.serve.validate()?;
        if let Some(path) = &config.serve.uds_path {
            #[cfg(unix)]
            {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).context("creating the socket directory")?;
                }
                clear_stale_socket(path)?;
                let listener = std::os::unix::net::UnixListener::bind(path)
                    .with_context(|| format!("binding {}", path.display()))?;
                // The index has no login. What the folder and the umask allow is not a choice.
                std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
                    .context("restricting the socket to its owner")?;
                listener
                    .set_nonblocking(true)
                    .context("non-blocking socket")?;
                let listener = tokio::net::UnixListener::from_std(listener)?;
                return Ok(Bound::Unix(
                    tokio_stream::wrappers::UnixListenerStream::new(listener),
                ));
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                return Err(hiddengems_core::Error::config(
                    "serve.uds_path",
                    "Unix sockets are not supported on this platform",
                )
                .into());
            }
        }
        let listener =
            tokio::net::TcpListener::bind((config.serve.bind.as_str(), config.serve.port))
                .await
                .with_context(|| format!("binding {}:{}", config.serve.bind, config.serve.port))?;
        Ok(Bound::Tcp(listener))
    }
}

/// Makes room for a new socket at `path`. Only a socket that nobody answers on is ours to
/// delete: anything else there is a user's file, or a server still at work.
#[cfg(unix)]
fn clear_stale_socket(path: &std::path::Path) -> anyhow::Result<()> {
    use std::os::unix::fs::FileTypeExt;

    let found = match std::fs::symlink_metadata(path) {
        Ok(found) => found,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("checking {}", path.display()));
        }
    };
    let shown = path.display();
    if !found.file_type().is_socket() {
        anyhow::bail!("serve.uds_path names {shown}, which exists and is not a socket");
    }
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => anyhow::bail!("another server is already listening on {shown}"),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path).with_context(|| format!("replacing {shown}"))
        }
        Err(error) => Err(error).with_context(|| format!("checking who listens on {shown}")),
    }
}

/// Ctrl-C, or the SIGTERM that `launchd`, `systemd` and `kill` send.
async fn stop_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Runs `hgem serve` until [`stop_signal`]; returns the process exit code.
pub fn run(config: &Config, offline: bool, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let config = Arc::new(config.clone());
    crate::commands::block_on(async move {
        let stack = Stack::build(&config, offline).await?;
        let bound = Bound::from_config(&config).await?;
        let transport = match &config.serve.uds_path {
            Some(path) => format!("unix://{}", path.display()),
            None => format!(
                "tcp://{}:{}",
                config.serve.bind,
                match &bound {
                    Bound::Tcp(listener) => listener.local_addr()?.port(),
                    #[cfg(unix)]
                    Bound::Unix(_) => config.serve.port,
                }
            ),
        };
        writeln!(out, "listening on {transport}").context("writing the listen line")?;
        writeln!(out, "embedding space: {}", stack.provider.id()).context("writing the engine")?;
        let shutdown = async {
            stop_signal().await;
            tracing::info!("shutdown signal received; draining");
        };
        serve(bound, stack, shutdown).await?;
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(0)
}

/// Serves the index on `bound` until `shutdown` resolves. Public so the
/// acceptance test can drive an ephemeral port and its own shutdown switch.
pub async fn serve(
    bound: Bound,
    stack: Stack,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let router = tonic::transport::Server::builder().add_service(
        pb::hidden_gems_server::HiddenGemsServer::new(Service::new(stack))
            // Tonic stops at 4 MB, less than many photos have.
            .max_decoding_message_size(text::MAX_IMAGE_BYTES + 1024 * 1024),
    );
    match bound {
        Bound::Tcp(listener) => {
            router
                .serve_with_incoming_shutdown(
                    tokio_stream::wrappers::TcpListenerStream::new(listener),
                    shutdown,
                )
                .await?
        }
        #[cfg(unix)]
        Bound::Unix(stream) => {
            let address = stream.as_ref().local_addr()?;
            let shutdown = async move {
                shutdown.await;
                // While it is still ours: once closed, another server may take the path.
                if let Some(path) = address.as_pathname() {
                    let _ = std::fs::remove_file(path);
                }
            };
            router
                .serve_with_incoming_shutdown(stream, shutdown)
                .await?
        }
    }
    Ok(())
}
