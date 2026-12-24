# The `hiddengems` library

The `hiddengems-engine` crate does what [`hgem`](cli.md) does, from your own Rust program: index files,
search them by meaning, answer questions about them. It runs in your process and prints
nothing. `hgem` is a command line over it, and both can use the same index.

On crates.io, `hiddengems` is the command. The library is `hiddengems-engine`, and code calls it
`hiddengems`:

```toml
[dependencies]
hiddengems-engine = "0.1"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

| Feature | Adds | Needs to build |
|---|---|---|
| `local-llama` | Answers from a local model with llama.cpp | cmake, libclang |
| `vulkan` | Those answers on a graphics card, on Windows and Linux. The program then starts only where a Vulkan driver is installed | Vulkan SDK |
| `llama-modules` | With `vulkan`: starts everywhere, because llama.cpp is in libraries that you put beside your program, as [pack-cli.sh](https://github.com/elixirfuse/hiddengems/blob/main/scripts/pack-cli.sh) does | |
| `ocr` | Text from scanned PDFs, with tesseract if it is installed | |
| `keyring` | API keys from the system keychain | |
| `local-coreml` | Search on the Neural Engine. The first setup takes about half a minute: a program that ends sooner sets `EngineOptions::short_lived` and calls `setup::prepare_core_ml` once | Apple silicon |
| `watch` | Notices changes in watched folders, for programs that stay open | |
| `meetings` | Who spoke in recorded meetings, their transcripts in the index, notes, and questions about them | |
| `record` | `meetings`, and recording them | ALSA headers on Linux |
| `cuda` | `record`, on an NVIDIA card | ALSA headers on Linux |

You need the same files as `hgem`: ONNX Runtime and the search model, and an answer model for
`ask`. [Set up](cli.md#set-up) says how to get them. `hiddengems::setup::missing` lists the
models that the settings need and that are not there yet, `setup::answer_models` the answer models to
choose from, and `hiddengems::hiddengems_core::models::ensure_model` downloads one. `generator::local_device` names what
answers run on.

## Index, search, ask

```rust,no_run
use std::ops::ControlFlow;

use hiddengems::{Config, Engine, EngineOptions, IngestEvent, SearchOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let config = Config {
        data_dir: "/var/lib/myapp/index".into(),
        ..Config::default()
    };
    let options = EngineOptions {
        onnx_runtime: Some("/opt/myapp/libonnxruntime.so".into()),
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await?;

    let report = engine
        .ingest(&["contracts".into()], |event| {
            if let IngestEvent::Finished(file) = event {
                println!("{}: {:?}", file.path.display(), file.outcome);
            }
            ControlFlow::Continue(())
        })
        .await?;
    for (path, failure) in report.failures() {
        eprintln!("{}: {}", path.display(), failure.error);
    }

    let found = engine.search("how do we end the lease", &SearchOptions::default()).await?;
    for hit in found {
        println!("{:.2} {}", hit.score, hit.text);
    }

    let answer = engine
        .ask("How long is the notice period?", &[], engine.answer_options(), &mut |text| {
            print!("{text}");
            Ok(())
        })
        .await?;
    println!("\n{}", answer.text());
    Ok(())
}
```

| Method | Does |
|---|---|
| `Engine::open` | Opens the index, and creates it if there is none. Loads no model |
| `ingest` | Adds files and folders (recursively), skips unchanged files, replaces changed ones, and keeps the document of a file that was moved or renamed. Use `ingest_with_options` with `IngestOptions { recursive: false }` for top-level only |
| `search` | The closest passages, best first. For a scanned page that was found by what it shows, `scanned_page` is its number and `text` only names it |
| `search_everything` | Instant unified full-text search across documents, transcripts, segments and notes without loading a model |
| `ask` | Writes an answer from your files, with its sources |
| `ask_with_passages` | The same, and hands you the passages it answers from before the first word |
| `translate` | A document in another language, written by the answer model once and then saved |
| `add_translation` | The same for many documents: skips those without a clear language |
| `index` | Adds text that is not a file, such as a transcript, under an id you choose |
| `reindex` | Moves the index to another search model, from the stored text |
| `list` | Every document: id, name, path, number of passages |
| `unread_pages` | The scanned pages of a PDF that search cannot find, because they have no text and no model has looked at them. Reads the file again. `FileOutcome::Indexed` has their number after `ingest` |
| `remove` | Takes a document out of the index by id. The file stays on disk, and a [watched folder](#keep-folders-up-to-date) does not bring it back |
| `ignore`, `ignore_preview` | Keeps a path, or every file and folder with a name such as `*.csv`, out of the index from now on, and takes its documents out. The second only counts them |
| `ignored`, `stop_ignoring` | The list, and how to take something off it |
| `document_at` | The id of the document made from a file, also after the file was deleted |
| `prune` | Removes documents whose file is gone from the given folders. Call it after `ingest` |

Models load on first use and stay loaded, so keep one `Engine` and share it with an `Arc`.
`search_model` and `answer_model` load them ahead of time. `unload_models` frees them, and the
next use finds newly installed files. `engine.store()` gives the database itself; its methods
block. `Engine::with_store` is for a program that has already opened it.

If you drop a call while a model loads, the load goes on and the next call uses it.

`std::process::exit` drops nothing. Call it while an answer model is in memory, and
llama.cpp aborts the process on a Mac.
Stop the answers that are being written, then free the model first:

```rust,no_run
# use std::time::Duration;
# async fn example(engine: &hiddengems::Engine) {
let freed = async {
    engine.unload_answer_model().await;
    // For the whole process. No answer model can be loaded after this.
    hiddengems::generator::free_for_exit().await;
};
let _ = tokio::time::timeout(Duration::from_secs(5), freed).await;
std::process::exit(0);
# }
```

## Keep folders up to date

`ingest` reads every file each time. For folders that you check often, watch them: the index
then remembers the size and modified time of each file, and opens only those that changed.

```rust,no_run
use std::ops::ControlFlow;

use hiddengems::{Engine, Watching, suggested_folders};

# async fn example(engine: Engine) -> hiddengems::Result<()> {
// Documents, Desktop and Downloads. Let the person choose; nothing was opened yet.
for place in suggested_folders() {
    println!("{:?}: {}", place.kind, place.path.display());
}
if let Watching::Added { folder, .. } = engine.watch_folder("contracts".as_ref()).await? {
    println!("watching {}", folder.display());
}

// One round. Call it as often as you like.
let folders = engine.watched_folders().await?;
let changes = engine.changes(&folders).await?;
engine.sync_files(&changes.files, |_| ControlFlow::Continue(())).await?;
engine.prune_watched(&folders).await?;
# Ok(())
# }
```

| Method | Does |
|---|---|
| `watch_folder` | Adds a folder. The top of a drive and the index's own folder are refused |
| `unwatch_folder` | Stops, and if you want takes the folder's documents out of the index |
| `watched_folders` | Their paths |
| `changes` | New and changed documents, and for each folder whether it can be read. Reads no file and loads no model |
| `sync_files` | Indexes them, and leaves out what someone removes in the meantime. Without files it loads no model |
| `prune_watched` | Takes documents out whose file was deleted |

With the feature `watch`, `watch_changes` tells you when a round is due, so that nothing has to
be checked in vain:

```rust,ignore
let mut watcher = engine.watch_changes().await?;
loop {
    let scopes = match watcher.next().await {
        Noticed::Paths(paths) => paths,
        Noticed::Everything => engine.watched_folders().await?,
    };
    let changes = engine.changes(&scopes).await?;
    engine.sync_files(&changes.files, |_| ControlFlow::Continue(())).await?;
    engine.prune_watched(&scopes).await?;
}
```

Start the watcher, then do one full round for what changed while your program was closed. When
`watcher.is_complete()` is false, some changes go unnoticed: do a full round from time to time.

On macOS the first call that opens Documents, Desktop or Downloads waits until the person has
answered whether your program may read it. Here that is `watch_changes`, and without a watcher
`changes`. Say that you are checking before you call it.

- **What it reads:** documents up to 200 MB (including images and `.svg`, `.rst`, `.adoc`, `.tex`),
  not source code, `.json`, `.xml` or `.zip` files. Explicit `OnRequest` walks (such as desktop
  folder imports) also accept `.xml` and `.zip`. It passes
  over hidden files, `node_modules`, code repositories, Python environments, other drives mounted
  inside the folder, and in the home folder `Library`, `Applications` and `AppData`.
- **To keep something inside out,** call `ignore` with an `IgnoreRule`. `watch_folder` answers
  `Watching::Ignored` for a folder that is ignored inside a watched one. After `stop_ignoring`, the
  next `changes` has the files again, except those that were taken out with `remove`.
- **A watcher keeps the rules it began with.** Start a new one after `ignore` and `stop_ignoring`.
- **Order:** `changes` lists files near the top of a folder first, so that a large unpacked archive
  further down does not keep them waiting.
- **Files that are online only** are counted and not downloaded.
- **Permissions:** a folder that the system does not open is reported as `NotAllowed`. It and a
  folder that is gone (`Missing`) keep their documents.
- **It misses** an edit that keeps both the size and the modified time. `ingest` finds it.
- `changes`, `sync_files` and `prune_watched` also take single paths inside a watched folder.

## Answer in a set language

Without `response_language`, an answer often comes in the language of the documents, not of the
question. A language set here wins over one that the question asks for.

```rust,no_run
use hiddengems::{AnswerOptions, Engine, Language};

# async fn example(engine: Engine) -> hiddengems::Result<()> {
let options = AnswerOptions {
    response_language: Language::new("de").map(|language| language.to_string()),
    ..engine.answer_options()
};
let answer = engine
    .ask("How long is the notice period?", &[], options, &mut |_| Ok(()))
    .await?;
# Ok(())
# }
```

## Answer from chosen documents

```rust,no_run
use hiddengems::{AnswerOptions, Engine};

# async fn example(engine: Engine) -> hiddengems::Result<()> {
let options = AnswerOptions {
    document_ids: vec!["lease-0240e7be169d".into()],
    ..engine.answer_options()
};
let answer = engine
    .ask("How long is the notice period?", &[], options, &mut |_| Ok(()))
    .await?;
# Ok(())
# }
```

With an empty list every document counts. Otherwise the outcome is never `General`: when the chosen
documents do not help, it is `NoAnswer`.

## Translate

```rust,no_run
use hiddengems::{Engine, Language, TranslateOutcome};

# async fn example(engine: Engine) -> hiddengems::Result<()> {
let german = Language::new("de").expect("a known language");
let outcome = engine
    .translate("lease-0240e7be169d", &german, false, |text| {
        print!("{text}");
        Ok(())
    })
    .await?;
if outcome == TranslateOutcome::NotFound {
    println!("no such document");
}
# Ok(())
# }
```

A saved translation comes back without loading a model. When the document has changed since, or
with `true` in place of `false`, it is written anew. A document that is in the language already
is passed to the callback as it is, and nothing is saved: the outcome is `SameLanguage`.
`Language::detect` tells the language of any text. To read a saved one without starting any
work, call `engine.store().translation(id, language.code())`; its `current` is false when it is
out of date. Search does not read translations.

## Settings and keys

The library takes its settings and keys only from what you pass in:

| To | Use |
|---|---|
| Choose everything in code | `Config { .. }` and `EngineOptions { .. }` |
| Read `hiddengems.toml` and `HG_*` like `hgem` | `Config::load()` and `EngineOptions::from_env()` |

`Config` has the keys of [config.schema.json](https://github.com/elixirfuse/hiddengems/blob/main/schema/config.schema.json). `EngineOptions`
has what does not belong in that file: API keys, the path of ONNX Runtime, and model files. Some
errors name the `HG_*` variable; the field with the same purpose is in `EngineOptions`.

To change the settings file, use `config::edit_file` from `hiddengems::hiddengems_core`. It keeps
comments and refuses changes that make the file invalid. `Config::user_file()` says where it is.

A key alone never turns a cloud provider on. `Config` has to name it, and `offline: true`
refuses it.

A few variables still count, because they say where installed programs are: `ORT_DYLIB_PATH`
when `onnx_runtime` is not set (without both, ONNX Runtime is looked for beside your program, then in
the system's library folders), and with `ocr` also `HG_PDFIUM_PATH`, `PDFIUM_PATH` and
`HG_TESSERACT_BIN`. The `HG_TEST_*` variables are for this project's tests. Some redirect
requests to a cloud provider, key included, so do not let untrusted input set your
program's environment.

Microsoft's own builds of ONNX Runtime from 1.29 on send usage data to Microsoft. The library turns
that off, but a first event can go out before it can. Ship 1.28.3, or set `ORT_DISABLE_TELEMETRY=1`
at the start of `main`, as `hgem` does.

## Your own model server

Any server with the OpenAI API can hold the search model, the answer model or both. Search then
needs no ONNX Runtime, and `ingest` does not pause:

```rust
use hiddengems::hiddengems_core::config::{
    ExternalAnswersConfig, ExternalEmbeddingConfig, ProvidersConfig,
};
use hiddengems::{Config, EngineOptions};

let config = Config {
    data_dir: "/var/lib/myapp/index".into(),
    embedding_provider: "external".into(),
    generation_provider: "external".into(),
    providers: ProvidersConfig {
        external_embedding: ExternalEmbeddingConfig {
            base_url: Some("http://localhost:1234/v1".into()),
            model: Some("nomic-embed-text".into()),
            // None asks the server, with one short request.
            dimensions: Some(768),
        },
        external_answers: ExternalAnswersConfig {
            base_url: Some("http://localhost:1234/v1".into()),
            model: Some("gemma-3-4b-it".into()),
        },
        ..ProvidersConfig::default()
    },
    ..Config::default()
};
let options = EngineOptions {
    embedding_api_key: std::env::var("MY_KEY").ok(),
    ..EngineOptions::default()
};
```

`servers` tries them before you rely on them. It sends a short made-up text, never your files:

```rust,no_run
use hiddengems::{Config, EngineOptions, servers};

# async fn example(config: Config, options: EngineOptions) {
for (purpose, result) in servers::check(&config, &options).await {
    match result {
        Ok(server) => println!("{purpose:?}: {} answers", server.model),
        Err(error) => println!("{purpose:?}: {error}"),
    }
}
# }
```

| Function | Does |
|---|---|
| `check` | Tries the servers a `Config` selects |
| `check_search`, `check_answers` | Try an address and a model before you save them |
| `list_models` | The names the server offers |
| `save_key`, `saved_key`, `key_for` | Keys in the system keychain, one for each address (feature `keyring`) |

With `keyring`, a key in the keychain wins over the one in `EngineOptions` for
`[providers.external_*]` servers. For `openai` and `gemini`, `EngineOptions` (`HG_*`) wins
over the keychain. `Engine::config()` returns the `Config` snapshot the engine was opened with.

[The command's guide](cli.md#use-your-own-model-server) has the details, which are the same.

## Record a meeting

With the feature `record`. [The command's guide](cli.md#hgem-record-feature-audio) says which models
it needs and what each system can record.

```rust
# #[cfg(feature = "record")]
# async fn example(engine: hiddengems::Engine) -> Result<(), Box<dyn std::error::Error>> {
use hiddengems::meetings::{self, Sources};

let (recorder, no_system) = engine
    .record("Pricing call", |config| Sources::open(config, true))
    .await?;
// Why only the microphone is recorded, if so.
if let Some(reason) = no_system {
    eprintln!("{reason}");
}
let (id, control) = (recorder.event_id().to_owned(), recorder.control());
// Call `control.stop()` from somewhere else to end it.
recorder.run().await?;
let finished = engine.finish_meetings(&id).await?;
println!("{}", meetings::transcript(engine.store(), &id)?);
# Ok(())
# }
```

`finish_meetings` writes down what has no text yet, works out who spoke and indexes the
transcript. It also indexes earlier meetings whose transcript is not in the index, for example
because the program was closed too early. While a meeting runs, `recorder.progress().trouble()`
says whether speech is being written down; take `progress()` before `run`, which consumes the
recorder. Also call `finish_meetings` after a crash. The other functions in `meetings` name,
merge and forget voices. Each returns the meetings that changed; pass those to
`Engine::index_meeting`. If a name is given while it runs, it starts again; it returns an error
if the changes do not stop.

`config.audio.speakers` decides whether voices are recognized in later meetings. Ask the people
who are recorded before you set it to `remember`.

### Sound files, notes and questions

```rust,no_run
# #[cfg(feature = "record")]
# async fn example(engine: hiddengems::Engine) -> Result<(), Box<dyn std::error::Error>> {
use hiddengems::meetings::{self, NoteStyle};

let added = engine.add_recording("call.wav".as_ref(), Some("Pricing call")).await?;
engine.finish_meetings(&added.event_id).await?;

meetings::save_notes(engine.store(), &added.event_id, "- price\n- next steps")?;
let style = NoteStyle::default();
let notes = engine
    .enhance_notes(&added.event_id, style, &mut |_: &str| Ok(()))
    .await?;
println!("{:?}", notes.and_then(|notes| notes.enhanced));

for meeting in meetings::find(engine.store(), "last week")?.unwrap_or_default() {
    let answer = engine
        .insight(&meeting.event_id, "What was decided?", &mut |_: &str| Ok(()))
        .await?;
    println!("{}: {:?}", meeting.name, answer.map(|answer| answer.answer));
}
# Ok(())
# }
```

- `add_recording` reads WAV files. The same sound is one meeting, also when it is added twice.
- A meeting has one note. `enhance_notes` completes it from the transcript and keeps your text beside
  the result, whose `current` is false once you change the text.
- `insight` reads the whole transcript, in parts if it is too long for the model, and keeps the answer
  in the index. `None` means that the meeting does not say. `meetings::QUESTIONS` has three to start with.
- `find` understands an id, `last`, `yesterday`, `last 3 days`, `since 2026-12-01` and the like. `None`
  means that it does not know the words.

## Progress, stopping and errors

- **One bad file does not end `ingest`.** It returns `Ok` with a report. Check
  `report.failures()`. An `Err` means that nothing could be indexed, for example without a
  search model.
- **To stop `ingest`,** return `ControlFlow::Break(())` from the callback. The run ends after
  the current file, `report.stopped` is true, and the next run continues from there.
- **To stop `ask` or `translate`,** return an error from the callback, or drop the future. An
  unfinished translation is not saved.
- **Dropping a future is safe.** Each document is written completely or not at all.
- **Streamed text is raw.** It has markers such as `[doc: lease-0240e7be169d]`, and can contain
  `NO_ANSWER_FOUND`. The returned `AnswerOutcome` has names in their place, and says whether
  the answer came from your files.

## Limits

- It needs a Tokio runtime with time and IO enabled.
- A process can load one ONNX Runtime. The first engine that needs it decides which.
- An index holds vectors from one search model. After changing the model,
  call `reindex`, or use a new `data_dir`.
- `ingest` pauses 2.5 s after every four batches, to keep the computer cool. Set
  `config.indexing` to change that.
- `ingest` refuses files above `MAX_FILE_BYTES` (1 GB) with a `ParseErrorKind::TooLarge`.
- `ingest` does not notice files that were deleted. Call `prune` for that. It skips a
  folder with nothing in it, which may be a missing drive, and reports it in `empty_folders`.
- The API is new and may still change.
