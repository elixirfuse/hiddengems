//! Command-line argument definitions for `hgem`.

use clap::{Parser, Subcommand};

use crate::commands;

/// Local-first RAG over your files: ingest, search, ask.
#[derive(Parser, Debug)]
#[command(name = "hgem", version, about)]
pub struct Cli {
    /// Increase log verbosity: -v info, -vv debug, -vvv trace (logs go to stderr)
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Pin the provider chain to local providers: nothing leaves the machine
    #[arg(long = "offline", global = true)]
    pub offline: bool,

    /// Explicit project configuration file (replaces bounded auto-discovery and trusts it)
    #[arg(long = "config", value_name = "PATH", global = true)]
    pub config: Option<std::path::PathBuf>,

    /// Folder for the index. Use one per search model
    #[arg(long = "data-dir", value_name = "PATH", global = true)]
    pub data_dir: Option<std::path::PathBuf>,

    /// SQLite database file for the index (default: <data-dir>/hiddengems.db)
    #[arg(long = "db", alias = "database", value_name = "PATH", global = true)]
    pub db: Option<std::path::PathBuf>,

    /// Use the search model of this OpenAI-compatible server, e.g. http://localhost:1234/v1.
    /// The text of your files is sent to it
    #[arg(long = "embedding-url", value_name = "URL", global = true)]
    pub embedding_url: Option<String>,

    /// The name of the search model on that server
    #[arg(long = "embedding-model", value_name = "NAME", global = true)]
    pub embedding_model: Option<String>,

    /// Answer with a model on this OpenAI-compatible server. Questions and the passages
    /// that match them are sent to it
    #[arg(long = "answer-url", value_name = "URL", global = true)]
    pub answer_url: Option<String>,

    /// The name of the answer model on that server
    #[arg(long = "answer-model", value_name = "NAME", global = true)]
    pub answer_model: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Walk files or folders, parse, chunk, embed and index them
    Ingest {
        /// Files or folders to ingest (folders are walked recursively by default)
        #[arg(value_name = "PATH", required = true)]
        paths: Vec<std::path::PathBuf>,
        /// Output SQLite database file (same as `--db`; default: <data-dir>/hiddengems.db)
        #[arg(
            short = 'o',
            long = "output",
            value_name = "PATH",
            conflicts_with = "db"
        )]
        output: Option<std::path::PathBuf>,
        /// Walk folders recursively (default)
        #[arg(short = 'r', long = "recursive", conflicts_with = "no_recursive")]
        recursive: bool,
        /// Only index files directly inside the given folders, not subfolders
        #[arg(long = "no-recursive", conflicts_with = "recursive")]
        no_recursive: bool,
        /// Afterwards, take files out of the index that are gone from the given folders
        #[arg(long)]
        prune: bool,
        /// Also save a translation of each document that is not in this language: a code such
        /// as en, de or pt-BR, or an English name
        #[arg(long = "language", value_name = "LANGUAGE")]
        language: Option<String>,
    },
    /// Take documents out of the index; the files on disk stay
    Remove {
        /// Document ids, or the files they were made from
        #[arg(value_name = "ID|PATH", required = true)]
        targets: Vec<String>,
    },
    /// Keep files and folders out of the index, or list what is kept out; the files stay
    Ignore {
        #[command(flatten)]
        rules: commands::ignore::Rules,
    },
    /// Search the index and print ranked hits
    Search {
        /// The query text
        query: String,
        /// How many hits to print (default: retrieval.top_k, 5)
        #[arg(short = 'k', long = "k", value_name = "N")]
        k: Option<u32>,
        /// Restrict the search to these document ids
        #[arg(long = "doc", value_name = "ID")]
        doc: Vec<String>,
        /// Cosine similarity floor (default: retrieval.min_similarity, 0.0)
        #[arg(long = "min-sim", value_name = "F", allow_negative_numbers = true)]
        min_sim: Option<f32>,
        /// Print the results as JSON
        #[arg(long = "json")]
        json: bool,
        /// Search all documents, transcripts, segments and notes by exact words without loading a model
        #[arg(long = "everything")]
        everything: bool,
    },
    /// Answer a question over the index (streams the answer; `--json` buffers and
    /// resolves citations into the text)
    Ask {
        /// The question to answer
        question: String,
        /// Print the answer as JSON (buffered; citations resolved into the text)
        #[arg(long = "json")]
        json: bool,
        #[command(flatten)]
        options: commands::ask::AskOptions,
    },
    /// Stream `hgem ask` deltas as they are generated (same pipeline as `ask`)
    AskStream {
        /// The question to answer
        question: String,
        #[command(flatten)]
        options: commands::ask::AskOptions,
    },
    /// Print a document in another language and save the translation beside it
    Translate {
        /// The document id, or the file it was made from
        #[arg(value_name = "ID|PATH")]
        target: String,
        /// The language: a code such as en, de or pt-BR, or an English name
        #[arg(long = "to", value_name = "LANGUAGE")]
        to: String,
        /// Translate anew, even if a saved translation is up to date or the document seems to be
        /// in this language already
        #[arg(long = "again")]
        again: bool,
    },
    /// Index statistics: counts, database size, provider cost ledger
    Stats,
    /// Remove expired chunks (TTL) and their orphaned sources, then vacuum the index
    Gc {
        /// Report what would be removed without deleting anything
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Move the index to the configured search model, from the stored text
    Reindex,
    /// Show or change the settings file, or try the servers in it
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Download the models that search and answers need, after asking
    Setup {
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Model manager: list, download, remove, garbage-collect the models dir (IDX-17)
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// Record a meeting, write it down and work out who spoke (feature `audio`)
    #[cfg(feature = "audio")]
    Record {
        #[command(flatten)]
        options: commands::record::RecordOptions,
    },
    /// Make meetings of WAV files: write down what is said and work out who spoke (feature
    /// `audio`)
    #[cfg(feature = "audio")]
    Transcribe {
        /// The files, which stay where they are
        #[arg(value_name = "WAV", required = true)]
        files: Vec<std::path::PathBuf>,
        /// What to call the meeting (default: the name of the file)
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Recorded meetings: list, show, rename, delete, and the notes beside them (feature `audio`)
    #[cfg(feature = "audio")]
    Meetings {
        #[command(subcommand)]
        command: commands::meetings::MeetingsCommand,
    },
    /// Answer questions about a meeting from its transcript, and keep the answers with it
    /// (feature `audio`)
    #[cfg(feature = "audio")]
    Insights {
        /// Its id, `last`, or a time such as `yesterday` or `last week`: every meeting then
        meeting: String,
        /// What to ask (default: a summary, the decisions, and who does what)
        #[arg(value_name = "QUESTION")]
        questions: Vec<String>,
    },
    /// The voices in recorded meetings: list, rename, merge, forget (feature `audio`)
    #[cfg(feature = "audio")]
    Speakers {
        #[command(subcommand)]
        command: commands::speakers::SpeakersCommand,
    },
    /// Rebuild the 3D document map and persist it (IDX-16, feature `docmap`)
    #[cfg(feature = "docmap")]
    Map {
        /// Print the full map (documents, clusters, edges) as JSON
        #[arg(long = "json")]
        json: bool,
    },
    /// Offer the index and the search model to other programs over gRPC
    /// (IDX-19, feature `serve`; Ctrl-C drains in-flight requests)
    #[cfg(feature = "serve")]
    Serve,
    /// Where the index lives, its schema version and its embedding model
    Status,
}

/// The `hgem config` subcommands. `--config` chooses the file, else it is the user's own.
#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Where the settings file is
    Path,
    /// The settings in effect, after every file, HG_* variable and option
    Show,
    /// Save a setting, e.g. `hgem config set retrieval.top_k 8`
    Set {
        /// The name, with dots for sections
        key: String,
        /// The value. Lists as in TOML: '["a", "b"]'
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Remove a setting, or a whole section, from the file
    Unset {
        /// The name, with dots for sections
        key: String,
    },
    /// Send a short test request to each server of your own; exits 1 if one fails
    Check,
}

/// The `hgem models` subcommands (IDX-17).
#[derive(Subcommand, Debug)]
pub enum ModelsCommand {
    /// Installed models plus the known-but-not-installed catalog entries
    List,
    /// Download a catalog model into the models dir (resumable; refuses under --offline)
    Download {
        /// The catalog id, e.g. embeddinggemma-2-onnx
        id: String,
        /// Fetch from this server instead of huggingface.co. It must use the same paths
        /// (<URL>/<repo>/resolve/<commit>/<file>). Files are still checked against their
        /// pinned hash, and HF_TOKEN is not sent
        #[arg(long, value_name = "URL")]
        from: Option<String>,
        /// Fetch through Pirate Face: BitTorrent peers first, then its web copy, then
        /// huggingface.co. Files are still checked against their pinned hash. Nothing is
        /// uploaded, but peers see your IP address
        #[cfg(feature = "pirateface")]
        #[arg(long, conflicts_with = "from")]
        pirateface: bool,
    },
    /// Rehash installed model files against their pinned SHA-256; exits 1 on any problem
    Verify {
        /// The catalog id; without one, every installed pinned model is checked
        id: Option<String>,
    },
    /// Delete a model directory; refuses while the model is referenced unless --force
    Remove {
        /// The model id, as `hgem models list` prints it
        id: String,
        /// Remove even when the model is still referenced
        #[arg(long)]
        force: bool,
    },
    /// Delete unreferenced models and stale .part partial downloads
    Gc,
}
