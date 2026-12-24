//! Error taxonomy (spec 20 / IDX-0): `Source{Io, Parse, Provider, Store, DimMismatch, Config}`.

/// `Result` defaulting to the crate [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every failure hiddengems-core can report: one variant per source of error.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Parse(#[from] ParseError),

    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error(transparent)]
    Store(#[from] StoreError),

    /// Invariant 1 (one embedding space per index) was violated by a query, a provider,
    /// or a write that would mix embedding spaces.
    #[error("{}", dim_mismatch_message(expected_model, *expected, got_model, *got))]
    DimMismatch {
        expected_model: String,
        expected: u32,
        got_model: String,
        got: u32,
    },

    #[error("config `{key}`: {message}")]
    Config { key: String, message: String },
}

/// How to get out of an invariant-1 conflict.
const REEMBED_HINT: &str = "to switch this index to the new model run `hgem reindex`, or keep one index per model \
     with `--data-dir`";

/// Equal dimensions with different model ids is a *model* mismatch, not a dimension
/// one; say which.
fn dim_mismatch_message(expected_model: &str, expected: u32, got_model: &str, got: u32) -> String {
    if expected == got {
        format!(
            "embedding model mismatch: index holds `{expected_model}` vectors but \
             `{got_model}` was used (both {got}-d, different embedding spaces); {REEMBED_HINT}"
        )
    } else {
        format!(
            "dimension mismatch: index `{expected_model}` holds {expected}-d vectors but \
             `{got_model}` produced {got}-d; {REEMBED_HINT}"
        )
    }
}

impl Error {
    /// Builds [`Error::Config`]. `key` names the setting (`retrieval.top_k`), the `HG_*`
    /// variable, or the file the problem was found in.
    pub fn config(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Config {
            key: key.into(),
            message: message.into(),
        }
    }
}

/// Why a [`ParseError`] happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseErrorKind {
    /// No parser claims this mime type / extension. Never fall through to indexing
    /// garbage bytes (IDX-2).
    Unsupported,
    /// A recognized format whose bytes do not parse.
    Malformed,
    /// Beyond a configured size or depth limit (bounded extraction, IDX-12).
    TooLarge,
}

impl std::fmt::Display for ParseErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "unsupported",
            Self::Malformed => "malformed",
            Self::TooLarge => "too-large",
        })
    }
}

// Not named `source`: thiserror would treat a field with that name as the error chain's
// `source()`, and this is a file name.
#[derive(Debug, thiserror::Error)]
#[error("{kind} input `{input}`: {message}")]
pub struct ParseError {
    pub kind: ParseErrorKind,
    /// File name or URI of the input being parsed.
    pub input: String,
    pub message: String,
}

impl ParseError {
    pub fn new(kind: ParseErrorKind, input: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            input: input.into(),
            message: message.into(),
        }
    }

    pub fn unsupported(input: impl Into<String>, mime: &str, ext: &str) -> Self {
        Self::new(
            ParseErrorKind::Unsupported,
            input,
            format!("no parser for mime `{mime}` / extension `{ext}`"),
        )
    }

    pub fn malformed(input: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ParseErrorKind::Malformed, input, message)
    }

    pub fn too_large(input: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ParseErrorKind::TooLarge, input, message)
    }
}

/// A provider (embedder or generator) failed. `retryable` is what the provider chain's
/// backoff decides on; permanent failures fail over to the next provider at once.
#[derive(Debug, thiserror::Error)]
#[error("{provider} provider: {message}")]
pub struct ProviderError {
    pub provider: String,
    pub message: String,
    /// Transient (rate limit, timeout, 5xx): retry with backoff.
    pub retryable: bool,
    /// Server-suggested wait (`Retry-After` header) the chain's backoff honors before
    /// the next attempt. `None` when the provider did not send one. (not in spec 20)
    pub retry_after: Option<std::time::Duration>,
    /// The server that could not be reached or did not answer in time, as `host:port`. Lets
    /// a program say so in its own words. (not in spec 20)
    pub unreachable: Option<String>,
    /// The prompt does not fit the model's context, so a shorter one could work. (not in
    /// spec 20)
    pub prompt_too_long: bool,
    #[source]
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl ProviderError {
    /// A permanent failure.
    pub fn new(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            message: message.into(),
            retryable: false,
            retry_after: None,
            unreachable: None,
            prompt_too_long: false,
            source: None,
        }
    }

    /// Marks the failure as transient.
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// Marks the prompt as longer than the model's context. (not in spec 20)
    pub fn prompt_too_long(mut self) -> Self {
        self.prompt_too_long = true;
        self
    }

    /// Carries a server `Retry-After` hint for the chain's backoff. (not in spec 20)
    pub fn with_retry_after(mut self, retry_after: std::time::Duration) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    pub fn with_source(mut self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }
}

/// A failure of the SQLite store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A schema migration failed, or the applied history no longer matches the embedded
    /// migration files.
    #[error("migration: {0}")]
    Migration(String),

    /// A stored value does not have the layout the store expects, e.g. an embedding blob
    /// whose length is not a multiple of 4.
    #[error("corrupt stored value: {0}")]
    Corrupt(String),

    /// An embedding the index refuses to store: empty (0-d) or non-finite.
    #[error("invalid embedding: {0}")]
    InvalidEmbedding(String),

    /// Arguments to a store write that contradict each other, e.g. a chunk whose
    /// `document_id` is not the document being replaced.
    #[error("invalid store write: {0}")]
    InvalidWrite(String),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(e.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn store_errors_keep_their_sqlite_cause() {
        let sqlite = rusqlite::Error::InvalidParameterName("nope".into());
        let err = Error::from(sqlite);
        assert!(matches!(err, Error::Store(StoreError::Sqlite(_))));
        assert!(
            err.source().is_some(),
            "the rusqlite error stays in the chain"
        );

        let err = Error::from(StoreError::Migration("V0001 failed".into()));
        assert_eq!(err.to_string(), "migration: V0001 failed");
        assert_eq!(
            Error::from(StoreError::Corrupt("blob of 6 bytes".into())).to_string(),
            "corrupt stored value: blob of 6 bytes"
        );
    }

    #[test]
    fn dim_mismatch_tells_the_user_how_to_reembed() {
        let err = Error::DimMismatch {
            expected_model: "local/embeddinggemma-2-onnx@768".into(),
            expected: 768,
            got_model: "openai/text-embedding-3-small@1536".into(),
            got: 1536,
        };
        let text = err.to_string();
        assert!(text.contains("dimension mismatch"), "{text}");
        assert!(text.contains("768-d"), "{text}");
        assert!(text.contains("1536-d"), "{text}");
        assert!(text.contains("hgem reindex"), "{text}");
        assert!(!text.contains("--reembed"), "no such flag exists: {text}");

        let err = Error::DimMismatch {
            expected_model: "local/embeddinggemma-2-onnx@768".into(),
            expected: 768,
            got_model: "ollama/other@768".into(),
            got: 768,
        };
        let text = err.to_string();
        assert!(text.contains("embedding model mismatch"), "{text}");
        assert!(!text.contains("dimension mismatch"), "{text}");
    }

    #[test]
    fn parse_errors_are_classified() {
        let err = Error::from(ParseError::unsupported(
            "a.bin",
            "application/octet-stream",
            "bin",
        ));
        assert!(matches!(err, Error::Parse(ref e) if e.kind == ParseErrorKind::Unsupported));
        assert_eq!(
            err.to_string(),
            "unsupported input `a.bin`: no parser for mime `application/octet-stream` / extension `bin`"
        );
    }

    #[test]
    fn provider_errors_are_permanent_unless_marked_retryable() {
        let permanent = ProviderError::new("openai", "401 Unauthorized");
        assert!(!permanent.retryable);
        let transient = ProviderError::new("openai", "429 Too Many Requests").retryable();
        assert!(transient.retryable);
        assert_eq!(
            transient.to_string(),
            "openai provider: 429 Too Many Requests"
        );
    }
}
