//! `hgem serve` (IDX-19, feature `serve`) as another program sees it: a client generated from
//! the same `.proto`, over an ephemeral loopback port, against an index in a temporary folder.
//!
//! The embedding space is the deterministic `MockEmbedder` (`mock/hash@8`, the
//! `HG_EMBED_DUMMY` double): a chunk seeded with the mock vector of its own text
//! scores 1.0 against a query embedding of the same text, which makes the retrieval
//! assertions exact without any model files or network.

mod documents;
mod embed;
mod pictures;
mod search;
#[cfg(unix)]
mod socket;
mod status;
mod tokens;
mod users;

use std::sync::Arc;

use hg_cli::serve::pb::GetServerInfoRequest;
use hg_cli::serve::pb::hidden_gems_client::HiddenGemsClient;
use hg_cli::serve::{self, Stack};
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::config::Config;
use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::store::Store;
use hiddengems_providers::MockEmbedder;
use tonic::Request;

pub(crate) const MODEL: &str = "mock/hash@8";
pub(crate) const QUERY: &str = "budget brief for the kitchen remodel";

/// The stack under test: mock embedder, char chunker (no tokenizer discovery), a
/// tempdir index.
pub(crate) fn stack(config: &Arc<Config>, store: Arc<Store>) -> Stack {
    let embedder = hg_cli::embedder::Embedder::Mock(Arc::new(MockEmbedder::new()));
    Stack {
        provider: Arc::new(MockEmbedder::new()),
        store,
        embedder,
        token_chunker: None,
        chunker: Arc::new(CharChunker::new()),
        config: Arc::clone(config),
        recorded: Default::default(),
    }
}

pub(crate) fn config(dir: &std::path::Path) -> Arc<Config> {
    Arc::new(Config {
        data_dir: dir.to_path_buf(),
        ..Config::default()
    })
}

/// Seeds one document whose single chunk carries the mock embedding of [`QUERY`],
/// plus one unrelated document. `MockEmbedder::vector_for` is the exact vector the
/// server-side embed produces for the same text, so retrieval scores are exact.
pub(crate) fn seed(store: &Store) {
    let id = "serve-doc-1";
    store
        .insert_source(
            &SourceRecord {
                document_id: id.into(),
                content: QUERY.into(),
                source_link: "/docs/serve-doc-1.txt".into(),
                source_type: SourceType::Text,
                timestamp: 1_797_773_774_000,
                document_name: Some("serve-doc-1.txt".into()),
                image: None,
                mime_type: Some("text/plain".into()),
                user_id: String::new(),
                embedding_model_id: MODEL.into(),
            },
            "h",
        )
        .unwrap();
    store
        .insert_chunks(&[Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: id.into(),
            ordinal: 0,
            text: QUERY.into(),
            embedding: MockEmbedder::vector_for(QUERY),
            kind: ChunkKind::Text,
            metadata: serde_json::json!({}),
            expires_at: None,
            embedding_model_id: MODEL.into(),
        }])
        .unwrap();
    // A second document with unrelated content: it must not outrank the match.
    let other = "unrelated weather report";
    store
        .insert_source(
            &SourceRecord {
                document_id: "serve-doc-2".into(),
                content: other.into(),
                source_link: "/docs/serve-doc-2.txt".into(),
                source_type: SourceType::Text,
                timestamp: 1_797_773_774_000,
                document_name: Some("serve-doc-2.txt".into()),
                image: None,
                mime_type: Some("text/plain".into()),
                user_id: String::new(),
                embedding_model_id: MODEL.into(),
            },
            "h",
        )
        .unwrap();
    store
        .insert_chunks(&[Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: "serve-doc-2".into(),
            ordinal: 0,
            text: other.into(),
            embedding: MockEmbedder::vector_for(other),
            kind: ChunkKind::Text,
            metadata: serde_json::json!({}),
            expires_at: None,
            embedding_model_id: MODEL.into(),
        }])
        .unwrap();
}

/// An index with nothing in it.
pub(crate) fn empty(dir: &std::path::Path) -> (Arc<Config>, Arc<Store>) {
    let config = config(dir);
    let store = Arc::new(Store::open(config.db_path()).unwrap());
    (config, store)
}

/// Binds an ephemeral loopback port, spawns the server, and hands back a client plus
/// the shutdown switch (dropped at test end, draining in-flight work).
pub(crate) async fn spawn_server(
    config: &Arc<Config>,
    stack: Stack,
) -> (
    HiddenGemsClient<tonic::transport::Channel>,
    tokio::sync::oneshot::Sender<()>,
) {
    config.serve.validate().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(serve::serve(
        serve::Bound::Tcp(listener),
        stack,
        async move {
            let _ = rx.await;
        },
    ));
    let _server = handle; // dropped at test end: the runtime aborts the drain
    // The client retries the connection briefly; an answer proves the server
    // is up before any test asserts.
    let mut client = HiddenGemsClient::connect(format!("http://{address}"))
        .await
        .expect("client connects to the ephemeral server");
    client
        .get_server_info(Request::new(GetServerInfoRequest {}))
        .await
        .expect("the server answers");
    (client, tx)
}
