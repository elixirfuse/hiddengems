# The `hgem` command

`hgem` indexes files on your computer, searches them by meaning and answers questions about
them. Everything runs locally unless you configure a cloud provider.

To do the same from a Rust program, see [library.md](library.md).

## Set up

**The desktop app is the easiest way to use hiddengems.** It needs an Apple silicon Mac with macOS 13.4 or
newer, no terminal after installing, and downloads its models itself:

```bash
brew install --cask elixirfuse/tap/hiddengems
```

It is not signed with an Apple developer account, so macOS blocks its first start until you allow it:

```bash
xattr -dr com.apple.quarantine /Applications/hiddengems.app
```

It shares its index, models and settings with `hgem`, so you can use both.

The command takes two steps: install it, then let `hgem setup` get the models.

### 1. Install

| Computer | How |
|---|---|
| Mac with Apple silicon, macOS 14 or newer | Homebrew or an archive |
| Linux, 64-bit Intel or AMD | Homebrew or an archive |
| Windows, 64-bit Intel or AMD | An archive |
| ARM Linux | [Build it yourself](#build-it-yourself) |
| Intel Macs | The same, but nobody has tried it yet |

**With Homebrew:**

```bash
brew install elixirfuse/tap/hiddengems
```

**From an archive:** take the one for your system from the
[releases](https://github.com/elixirfuse/hiddengems/releases) and unpack it. Keep its files together: `hgem`
finds the libraries it loads beside itself, also when you start it through a link. On a Mac or Linux:

```bash
tar -xzf hgem-*.tar.gz
sudo mkdir -p /usr/local/lib /usr/local/bin
sudo mv hgem-*/ /usr/local/lib/hgem
sudo ln -sf /usr/local/lib/hgem/hgem /usr/local/bin/hgem
```

To update, first delete `/usr/local/lib/hgem`. If a browser downloaded it, macOS blocks it until you take the mark off:
`sudo xattr -dr com.apple.quarantine /usr/local/lib/hgem`.

On Windows, unpack the `.zip` and run `.\hgem.exe` in its folder, or add that folder to your `Path`.

### 2. Get the models

```bash
hgem setup
```

[It](#hgem-setup) lists what is missing and asks before it downloads:

| Model | Size |
|---|---|
| Search | 1 GB |
| Answers | 2.5 GB, or 0.8 GB with little memory |
| Faster indexing on the [Neural Engine](#the-neural-engine), on Apple silicon with macOS 15 or newer | 0.8 GB |

After that nothing needs a network. Check it with `hgem status`, then go on with [everyday use](#everyday-use).

### Build it yourself

You need Rust, cmake and libclang. On a Mac, first run `export SDKROOT=$(xcrun --show-sdk-path)`:

```bash
cargo install hiddengems
```

From a checkout, that is `cargo build --release -p hiddengems`, and the binary is
`target/release/hgem`. Then get [ONNX Runtime](#onnx-runtime) and run `hgem setup`.

Homebrew and the releases have the first two, `docmap`, `ocr` and `keyring` of these optional parts, and on
Windows and Linux also `vulkan`:

| Feature | Adds | Needs to build |
|---|---|---|
| `local-llama` | Answers from a local model with llama.cpp. On unless you build with `--no-default-features` | cmake, libclang |
| `local-coreml` | Search on the [Neural Engine](#the-neural-engine) of a Mac. Also on by default | |
| `vulkan` | Those answers on a [graphics card](#answers-on-a-graphics-card), on Windows and Linux | Vulkan SDK |
| `docmap` | `hgem map` | |
| `serve` | `hgem serve` | `protoc` |
| `ocr` | Text from scanned PDFs, with tesseract if it is installed | |
| `keyring` | API keys from the [system keychain](#keys) | |
| `pirateface` | `hgem models download --pirateface`. Brings a BitTorrent client | |
| `audio` | [`hgem record`](#hgem-record-feature-audio), [`transcribe`](#hgem-transcribe-wav-feature-audio), [`meetings`](#hgem-meetings-feature-audio), [`insights`](#hgem-insights-meeting-question-feature-audio) and [`speakers`](#hgem-speakers-feature-audio) | ALSA headers on Linux |
| `cuda` | `audio`, on an [NVIDIA card](#on-an-nvidia-card) | ALSA headers on Linux |

#### ONNX Runtime

Search needs it. Homebrew and the archives bring it. After `cargo install`, take Microsoft's
[1.28.3](https://github.com/microsoft/onnxruntime/releases/tag/v1.28.3) for your system and say where it
is. On an Apple silicon Mac with macOS 14 or newer:

```bash
curl -fLO https://github.com/microsoft/onnxruntime/releases/download/v1.28.3/onnxruntime-osx-arm64-1.28.3.tgz
echo "c436bd9f47dbce6f6311ccc21de97f829b3c862c09d24aa321958cb72f0a1d32  onnxruntime-osx-arm64-1.28.3.tgz" | shasum -a 256 --check
tar -xzf onnxruntime-osx-arm64-1.28.3.tgz
export HG_ORT_DYLIB="$PWD/onnxruntime-osx-arm64-1.28.3/lib/libonnxruntime.dylib"
```

1.28.3 has no build for Intel Macs, but 1.23.2 does. Other versions work too, but two things differ. Microsoft's own builds from 1.29 on send usage data to
Microsoft unless `ORT_DISABLE_TELEMETRY=1` is set, which `hgem` does itself. And on a Mac with an M4 or
newer, 1.23.2 and the one from Homebrew index about six times more slowly.

You do not need it if [your own server](#use-your-own-model-server) has the search model.

### The Neural Engine

On an Apple silicon Mac with macOS 15 or newer, `hgem setup` prepares the Neural Engine, which takes about
half a minute, once. Let it finish: macOS keeps what an interrupted one leaves behind. `hgem ingest` is
then about four times faster (77 passages in 3.7 s instead of 15.1 s on an M4 Max). A search and a small
file stay on the processor, because loading the model takes longer than they do. The index is the same
either way.

It stays prepared when `hgem` is updated. After an update of macOS, or when `hgem status` says so under
`search runs on`, run `hgem setup` again. Until then, everything works on the processor.

### Answers on a graphics card

A Mac uses its graphics processor. On Windows and Linux, the downloads and Homebrew's `hgem` use the
card through its Vulkan driver, which comes with the usual graphics driver. As much of the model as fits
goes into the card's memory and the processor does the rest. Without a card or a driver, the processor
does it all. `hgem status` says which one it is, under `answers run on`.

This is **experimental**: it has not been tried on a card from NVIDIA, AMD or Intel yet. To go
without the card, run `hgem config set providers.local_llama.n_gpu_layers 0`. Search always uses the
processor there.

## Everyday use

```bash
hgem ingest ~/Documents/contracts notes.md
hgem search "how do we end the lease"
hgem ask "How much vacation do I have?"
```

Without `--db` or `--data-dir`, `hgem` keeps its index in the default database file
(`hiddengems.db` in your system's app data folder; run `hgem` with no command to see it). To
build and query a separate RAG database file while still using your downloaded models:

```bash
hgem ingest ~/Documents/contracts -o ~/rag/contracts.db
hgem ask "How do we end the lease?" --db ~/rag/contracts.db
```

```text
$ hgem search "how do we end the lease" -k 2
1. 0.7922  lease.txt                Office lease. Either party may end this agreement by...
2. 0.6367  Time off                 # Time off  Everyone gets 25 days of paid leave a ye...

$ hgem ask "How much vacation do I have?"
Everyone gets 25 days of paid leave a year. [doc: handbook-8b2d22dfb235]
source: Time off (handbook-8b2d22dfb235)
```

## Use your own model server

`hgem` can use the search model and the answer model of any server with the OpenAI API, such as
LM Studio, Ollama, llama.cpp, vLLM or a hosted service. With both, it needs no ONNX Runtime and
no downloaded model. Save the servers once:

```bash
hgem config set embedding_provider external
hgem config set providers.external_embedding.base_url http://localhost:1234/v1
hgem config set providers.external_embedding.model nomic-embed-text

hgem config set generation_provider external
hgem config set providers.external_answers.base_url http://localhost:1234/v1
hgem config set providers.external_answers.model gemma-3-4b-it

hgem config check
```

`check` sends each server one short made-up text. If the model name is wrong, it lists the
names the server has. The desktop app has the same choices under Settings, and both use the same
file.

For one index only, use options:

```bash
hgem --data-dir ~/rag/contracts \
   --embedding-url http://localhost:1234/v1 --embedding-model nomic-embed-text \
   ingest ~/Documents/contracts
```

This reads the folder with everything in it and creates the index in `--data-dir`. Search with
the same options, or put them in a file of their own:

```toml
# contracts.toml
data_dir = "contracts-index"   # beside this file
embedding_provider = "external"

[providers.external_embedding]
base_url = "http://localhost:1234/v1"
model = "nomic-embed-text"
dimensions = 768               # optional, saves one request per command

[providers.external_answers]   # used with generation_provider = "external"
base_url = "http://localhost:1234/v1"
model = "gemma-3-4b-it"
```

```bash
hgem --config contracts.toml ingest ~/Documents/contracts
hgem --config contracts.toml search "how do we end the lease"
```

- **The text of your files and your questions goes to the search server.** The answer server
  gets your questions and the passages that match them. `--offline` refuses both, also when they
  run on this computer.
- **One index, one model.** `hgem` refuses to search with another model than the one that built
  the index. After changing it, run [`hgem reindex`](#hgem-reindex), or give each model its own
  `--data-dir`.
- **Address:** normally ends in `/v1`. A bare host gets `/v1`; any other path is used as it is.
- **"Input too long" errors:** the model reads less than a passage of 480 tokens. Lower
  `HG_CHUNK_TOKENS`.
- **Prefixes:** some models, such as nomic-embed-text and E5, expect a word like
  `search_query:` before the text. `hgem` does not add it, so they rank a little less precisely.

The desktop app and `hgem record` can also send recordings to a server with the OpenAI transcription API, such as
whisper.cpp's:

```toml
[audio.asr]
provider = "external"

[providers.external_speech]
base_url = "http://192.168.1.20:8080/v1"
model = "whisper-1"
```

`hgem config check` sends it a second of silence, if `hgem` was built with `audio`.

### Keys

If a server wants a key, set `HG_EMBEDDING_API_KEY`, `HG_ANSWER_API_KEY` or `HG_SPEECH_API_KEY`.
A server of your own never gets the OpenAI key. Keys do not belong in `hiddengems.toml`.

The desktop app saves the keys you type in the system keychain, one for each server address.
`hgem` finds them there when built with the `keyring` feature; macOS then asks for permission the
first time. A key in the keychain wins over the variable.

For the cloud providers it is the other way round: `HG_OPENAI_API_KEY` and `HG_GEMINI_API_KEY`
come first. Without them, the `keyring` feature looks for the entries `openai-api-key` and
`gemini-api-key` of the service `hiddengems`, for search and for answers.

## Commands

These options work with every command:

| Option | Effect |
|---|---|
| `--offline` | Local providers only. Also refuses model downloads |
| `--config <PATH>` | Use and trust this configuration file |
| `--data-dir <PATH>` | Folder for the index. Models are looked for in its `models` folder too, unless `HG_MODELS_DIR` is set |
| `--db <PATH>`, `--database <PATH>` | SQLite database file for the index (default: `hiddengems.db` in `--data-dir`). A file that is something else is refused and left as it is. Keeps `--data-dir` for models |
| `--embedding-url <URL>`, `--embedding-model <NAME>` | Search with [your own model server](#use-your-own-model-server) |
| `--answer-url <URL>`, `--answer-model <NAME>` | The same for answers |
| `-v`, `-vv`, `-vvv` (`--verbose`) | More log output, on stderr, also about odd fonts in PDFs and what llama.cpp reports. `RUST_LOG` overrides it |
| `-h`, `--help` | The options of a command, for example `hgem ingest --help` |
| `-V`, `--version` | The version. Only without a command |

| Command | Does |
|---|---|
| [`ingest`](#hgem-ingest-path) | Adds files and folders to the index |
| [`remove`](#hgem-remove-idpath) | Takes documents out of it |
| [`ignore`](#hgem-ignore-path) | Keeps files and folders out of it for good |
| [`search`](#hgem-search-query) | Finds passages |
| [`ask`](#hgem-ask-question), `ask-stream` | Answers a question from your files |
| [`translate`](#hgem-translate-idpath---to-language) | Prints a document in another language |
| [`reindex`](#hgem-reindex) | Moves the index to another search model |
| [`config`](#hgem-config) | Shows and changes the settings |
| [`models`](#hgem-models) | Downloads, checks and deletes models |
| [`status`, `stats`, `gc`](#hgem-stats-hgem-status-hgem-gc) | Look at the index and clean it up |
| [`record`](#hgem-record-feature-audio), [`transcribe`](#hgem-transcribe-wav-feature-audio) | Make a meeting of what is said now, or in a sound file. Need the build feature `audio` |
| [`meetings`](#hgem-meetings-feature-audio), [`insights`](#hgem-insights-meeting-question-feature-audio), [`speakers`](#hgem-speakers-feature-audio) | Work with recorded meetings, also with `audio` |
| [`map`](#hgem-map-feature-docmap), [`serve`](#hgem-serve-feature-serve) | Need a build feature each |

`hgem` without a command prints where its files are. Output never contains control characters from
your files, so a document cannot send commands to your terminal.

### `hgem ingest <PATH>...`

Reads files, and folders recursively with what is in them, except hidden files and folders,
`node_modules`, `__pycache__`, app packages and what you [ignore](#hgem-ignore-path). Name such a
file or folder itself to read it anyway. Overlapping paths and symlinks to the same file are
deduplicated, and the index database file itself is skipped.

Running it again skips unchanged files, relocates moved or renamed files whose old path is gone
without re-embedding, and replaces changed ones. When the old folder is empty or missing too, that
could be a drive that is not plugged in, and the files are indexed again, unless the old folder was
in a `<PATH>` of this command or in a watched folder. So after you rename a folder, ingest the one
around it: that also keeps the translations.

Up to four files, together at most 64 MB, are parsed ahead while indexing. Pressing Ctrl-C finishes
the current file, saves completed work, and exits with code 130. Pressing it again stops at once.
Files that you deleted stay in the index, unless you add `--prune`.

| Option | Effect |
|---|---|
| `-o <PATH>`, `--output <PATH>` | Output SQLite database file (same as `--db`; default: `hiddengems.db` in `--data-dir`) |
| `-r`, `--recursive` | Walk folders recursively (the default) |
| `--no-recursive` | Only index files directly inside the given folders, not subfolders |
| `--prune` | Afterwards, take files out of the index that are gone from the given folders |
| `--language <LANGUAGE>` | Also save a translation of each document that is not in this language: a code such as `en`, `de` or `pt-BR`, or an English name such as `German` |

`--prune` looks only inside the folders you name. It leaves a folder alone when nothing at all is
in it, because a drive that is not connected looks like that. If only a part of the folder is on
such a drive, connect it first. Files it cannot read, and documents that never were files, stay.

`hgem` reads folders when you run it and does not watch them. The desktop app can: it keeps chosen
folders up to date in the same index while it is open. `hgem ingest` works on those too, and it
compares the text of every file, so it also finds an edit that left size and time as they were.

To keep a subfolder or a kind of file out of a folder, use [`hgem ignore`](#hgem-ignore-path).

With `--language en`, a Spanish document gets an English translation beside it, and an English
document is left as it is. Read the translation with
[`hgem translate <ID|PATH> --to en`](#hgem-translate-idpath---to-language). Files that were indexed
earlier are included, and a saved translation is made again only when its document has changed.
The answer model writes the translations after all files are indexed. With a small local model
that takes a while for long documents; you can stop it and run the same command again later.

The language is recognized offline from the first 50,000 characters, so a document in two
languages counts as the one that dominates there. A document with too few words to tell, such as
a table of numbers, is reported as `not translated`. `hgem translate` handles it anyway. Regions
do not count: with `--language en-US`, a British text stays as it is. A few languages, among them
Galician, Icelandic and Malay, are not recognized as such, so a document in one of them can get a
translation into its own language.

Links inside a folder are not followed. Name the linked file or folder to add it. Without the
search model's tokenizer, `ingest` warns that it cuts passages after 480 characters instead of
480 tokens. Once the tokenizer is installed, the next `ingest` of those files cuts and embeds them
again. The same can happen once to files indexed by an older version, if their passages do not show
how they were cut.

It reads txt, json, md, rst, adoc, tex, html, pdf, docx, pptx, xlsx, odt, ods, odp, epub, rtf,
eml, ics, csv, tsv, srt, vtt, svg, xml and zip. It skips other formats and says so. A PDF, Office,
OpenDocument, EPUB, RTF, ZIP or image file with a missing or wrong ending is still read as what it
is, for example a PDF named `notes.txt` or an extensionless RTF file. Unknown container extensions
such as `.jar` are skipped unless they carry Office or OpenDocument metadata. A file that is damaged or protected with a
password, or larger than 1 GB, is reported with the reason, and the command ends with exit code 1. A PDF that
opens without a password is read, also when it restricts printing or copying. If a file that
was indexed before can no longer be read, search keeps its earlier text. If only some pages of
a PDF can be read, those are indexed and a warning names the problem. The same goes for pages that
are pictures without text. [pdf.md](pdf.md) explains
how PDFs are read, and what happens to scanned pages.

A zip file becomes one document with the text of the documents inside, also those in zip files up
to five levels deep. Entries inside a zip are sniffed by content too, so mislabeled or extensionless
documents are extracted. Embedded raster images at least 64×64 pixels (up to 32 per file, 16 MiB
each, 32 MiB total) are extracted from DOCX, PPTX, XLSX, ODT/ODP/ODS, EPUB, EML and ZIP files and
indexed alongside the text when `embeddinggemma-2-vision` is installed; smaller icons and tracking
pixels are skipped. A zip reads up to 500 files, 64 MB unpacked and 16 MB of text, and warns when
something was left out. Watched folders include images and SVG files, while leaving out `.json`,
`.xml` and `.zip`; explicit desktop folder imports also include `.xml` and `.zip`.

Images (png, jpg, gif, webp, bmp) are found by their file names, and with one more model also by what
they show. After this, run `hgem ingest` on their folders again:

```bash
hgem models download embeddinggemma-2-vision
```

It works only with the local search model, and answers questions such as "invoice for roof
repairs" or "installer window with the license agreement", also when the words are only in the
picture. [benchmarks.md](benchmarks.md#search) has the time and memory it takes. `hgem search`
prints the name of the file, as a picture has no text to quote. For the same reason `hgem ask`
cannot answer from pictures.

### `hgem remove <ID|PATH>...`

Takes documents out of the index. The files on disk stay, and the next `hgem ingest` of their
folder adds them again. The desktop app does not: a file that you take out stays out of a folder
it watches. To keep files out of both, use [`hgem ignore`](#hgem-ignore-path). Give the id that
`hgem ingest` and `hgem search` print, or the path of the file, which can already be deleted. Exits
with 1 if something was not in the index.

The transcript of a meeting only leaves the search this way. The meeting stays, and its transcript
comes back with the next `hgem record`, or when the desktop app next opens. To delete a meeting, use
[`hgem meetings delete`](#hgem-meetings-feature-audio) or the desktop app.

### `hgem ignore <PATH>...`

Keeps files and folders out of the index, and takes out what is there from them. The files on disk
stay. The desktop app uses the same list, for the folders it follows too.

```bash
hgem ignore ~/Documents/Taxes ~/Documents/diary.docx
hgem ignore --pattern '*.csv' --pattern 'drafts/'
hgem ignore
hgem ignore --remove ~/Documents/Taxes
```

Without a path or pattern it prints the list.

| Option | Effect |
|---|---|
| `--pattern <PATTERN>` | Ignore every file and folder with such a name, wherever it is. Put quotes around it, or your shell replaces `*` |
| `--remove` | Stop ignoring these paths and patterns |

A pattern is one name, written as in a `.gitignore` file: `*` stands for any characters, `?` for one,
`[0-9]` for one of these, and a `/` at the end means folders only. Upper and lower case are the
same. For something in one place, give its path. `.gitignore` files themselves are not read: they
say what does not belong in a repository, which is often documents.

- After `--remove`, run `hgem ingest` on the folder to add its files again. The desktop app adds
  those in its folders by itself; if it is open, choose Check now in its settings.
- A path is remembered as it is now. Ignore a folder again after you rename or move it.
- Outside of the folders that the app follows, a pattern such as `drafts/` keeps new files out, but
  does not take out documents that are already in the index. A pattern for file names does.
- A folder that the app follows cannot be ignored, nor one around it. Stop watching it there.

Exits with 1 if something could not be ignored, or was not on the list for `--remove`.

### `hgem search <QUERY>`

Finds passages that mean the same as the query, in other words or another language. It also
ranks passages that contain a number or code from the query, or most of its uncommon words, such
as a name or filename, ignoring Latin accents. Each scanned PDF page appears at most once. The
score is for meaning alone, so a passage found by its words can stand above one
with a higher score. So can a picture, because [pictures score lower than
text](pdf.md#searching-the-pictures-themselves).

| Option | Effect |
|---|---|
| `-k <N>`, `--k <N>` | Number of results, default 5 |
| `--doc <ID>` | Search only this document. Can be repeated |
| `--min-sim <F>` | Hide results below this similarity (-1 to 1) |
| `--everything` | Search documents, transcripts, segments and notes by exact words without loading a model (cannot be combined with `--doc` or `--min-sim`) |
| `--json` | A list of `rank`, `score`, `document_name`, `document_id`, `snippet` (or `kind`, `id`, `at`, `snippet` with `--everything`) |

### `hgem ask <QUESTION>`

Finds matching passages and writes an answer from them, word by word, with its sources.
`hgem ask-stream` does the same without `--json`.

| Option | Effect |
|---|---|
| `--max-tokens <N>` | Longest answer |
| `--temperature <F>` | Higher values vary the wording more |
| `--min-sim <F>` | Ignore passages below this similarity |
| `--language <LANGUAGE>` | Answer in this language: a code such as `en`, `de` or `pt-BR`, or an English name such as `German` |
| `--doc <ID>` | Answer only from this document. Can be repeated |
| `--json` | One object with `outcome`, `text`, `citations`, printed at the end |

Without `--language`, an answer from a document in another language often comes in the language
of the document. The option wins over a language named in the question. To translate a whole
document, use [`hgem translate`](#hgem-translate-idpath---to-language).

`outcome` is `grounded` (from your files), `general` (not from your files) or `no_answer`.
All three exit with 0. With `--doc`, an answer never comes from general knowledge: it is `no_answer`
when the model finds nothing in them. A small model can take a similar passage for the answer, so look
at the source. An id that is not in the index is an error.

`retrieval.top_k` in the configuration sets how many passages the model gets, 5 by default. If
they are too long for a model on this computer or a server of your own, the weakest are left out and
a warning says so.

The sources are only documents that were given to the model. If the model names another one,
its marker stays in the text as written, for example `[doc: made-up]`, and is not listed.

A file can contain text that tries to give the model orders. `hgem` tells the model to treat your
files as information only, which lowers that risk but does not remove it.

### `hgem translate <ID|PATH> --to <LANGUAGE>`

Prints an indexed document in another language and saves the translation in the index. The
answer model writes it, a page or so at a time. Running the command again prints the saved
translation at once, unless the document has changed since; then it is translated anew.

| Option | Effect |
|---|---|
| `--to <LANGUAGE>` | Required. A code such as `en`, `de` or `pt-BR`, or an English name such as `German` |
| `--again` | Translate anew, even if the saved translation is up to date or the document seems to be in this language already |

A document that is in this language already is printed as it is, and no copy is saved.

The original stays as it is. Each document has at most one saved translation for each language,
and `hgem remove` deletes them with it. Only a finished translation is saved. Exits with 1 if the
document is not in the index or has no text.

`hgem search` and `hgem ask` do not read translations. They find a document from other languages
without one. A translation by a small model can contain mistakes, so check what matters
against the original.

### `hgem reindex`

Moves the index to the search model that is configured now. It uses the stored text, so it reads
no files and also works for files you have since deleted. Until it is done, the index stays as it
was, and stopping it changes nothing. New `[chunking]` settings need `hgem ingest` instead.

### `hgem config`

| Command | Effect |
|---|---|
| `path` | Where the settings file is |
| `show` | Every setting in effect, wherever it was set |
| `set <KEY> <VALUE>` | Save one [setting](#all-settings), for example `hgem config set retrieval.top_k 8`. A list is written as in TOML: `'["local-llama", "openai"]'` |
| `unset <KEY>` | Take one, or a whole section such as `retrieval`, out of the file, so that the default counts again |
| `check` | Try your own servers for search and answers. Exits with 1 if one fails |

`set` and `unset` change the [user file](#settings), or the one given with `--config`. They keep
your comments, and refuse a value that would make the file invalid. If a variable or a project
file wins over what you saved, they say so.

### `hgem setup`

Downloads the models that your settings use and that are not here yet. It lists the files, their
sizes and where they come from, and asks first:

| Option | Meaning |
|---|---|
| `--yes`, `-y` | Do not ask. Without it and without a terminal, nothing is downloaded and it fails |

On an Apple silicon Mac it then prepares the [Neural Engine](#the-neural-engine), also when every model
is there already.

It takes the 4B answer model, or the 1B one if the computer has less than about 6 GB of memory. For the
12B one, first run `hgem config set providers.local_llama.tier 12b`. Models that a server of yours
or a cloud provider replaces are left out. A stopped download continues when you run it again. No other command
downloads a model by itself.

### `hgem models`

| Command | Effect |
|---|---|
| `list` | Installed and known models, their size and what uses them |
| `download <ID>` | Fetch a model, continue a stopped download, check it against its pinned hash. `--from <URL>` uses another server, `--pirateface` uses [Pirate Face](#pirate-face) |
| `verify [ID]` | Hash the installed files again. Exits with 1 if one is missing or damaged |
| `remove <ID>` | Delete a model. `--force` if something still uses it |
| `gc` | Delete every model with `refs 0`, and unfinished downloads. Does not ask first |

`download` and `verify` know these:

| ID | For | Size |
|---|---|---|
| `embeddinggemma-2-onnx` | Search | 1 GB |
| `gemma-3-4b-it-gguf` | Answers | 2.5 GB |
| `gemma-4-12b-it-gguf` | Better answers, with 16 GB of memory or more | 7.1 GB |
| `gemma-3-1b-it-gguf` | Simple answers, with little memory | 0.8 GB |
| `embeddinggemma-2-coreml` | Faster indexing on the [Neural Engine](#the-neural-engine), on Apple silicon with macOS 15 or newer | 0.8 GB |
| `embeddinggemma-2-vision` | Searching pictures by what they show, together with `embeddinggemma-2-onnx` | 0.2 GB |
| `silero-vad`, `parakeet` | Recording | 0.7 GB |
| `speakers` | Who spoke in a recording | 0.4 GB |
| `whisper` | Recording in the desktop app in languages other than Parakeet's 25 European ones | 0.2 GB |

Downloads come from huggingface.co, with `HF_TOKEN` if it is set. `--from` fetches from another
server with the same paths, `<URL>/<repo>/resolve/<commit>/<file>`:

```bash
hgem models download embeddinggemma-2-onnx --from https://hf-mirror.example.com
```

You do not have to trust that server: a file with the wrong hash is deleted, and `HF_TOKEN` is
never sent to it. The desktop app always uses huggingface.co.

#### Pirate Face

With the `pirateface` build feature, `hgem` can also use [Pirate Face](https://pirateface.co),
which shares Hugging Face models over BitTorrent:

```bash
cargo build --release -p hiddengems --features pirateface
hgem models download embeddinggemma-2-onnx --pirateface
```

Each file comes from BitTorrent peers if the site counts any seeders, then from the site's web
copy, then from huggingface.co. Peers that stay under 20 KiB/s for a minute are given up on. The
report names the source of each file. The same pinned hashes apply. `hgem` never uploads, but peers can see your IP address. While it runs, a download can need
twice the size of the model on disk. A stopped download continues when you run the same command
again, and `hgem models gc` deletes what it left behind. The network settings of
[`pf`](https://github.com/whit3rabbit/pirateface-rs/blob/main/docs/ENV.md) such as `PF_NO_DHT`
work here too.

**To do: seed the search models.** On 21 December 2026 both were listed with matching hashes,
but nobody seeded them. The site's web copy redirects to Hugging Face's servers, which the client
refuses, so until someone seeds them `--pirateface` gets them from huggingface.co. To seed them:

```bash
pf seed onnx-community/embeddinggemma-2-ONNX
pf seed FluidInference/embeddinggemma-2-coreml
```

This needs a Pirate Face account key and a running torrent client (Transmission, qBittorrent or
spill). The client downloads and shares the whole repository, 6.2 GB and 1.5 GB, not only the
files `hgem` uses, and must keep running. Check the result with `hgem models download --pirateface`
into an empty `HG_DATA_DIR`: the report should say `from swarm`.

**Look at `hgem models list` before `gc`.** A model counts as used once `hgem` or the desktop app
has opened it. One you downloaded but have not used yet shows `refs 0` and is deleted. A
model that is being downloaded is kept.

### `hgem stats`, `hgem status`, `hgem gc`

- `hgem status`: where the index is, its schema version, search model, document counts, and what search
  and answers run on.
- `hgem stats`: size on disk by part, and tokens used by each provider.
- `hgem gc`: removes expired passages and shrinks the database. `--dry-run` only reports.
  The desktop app erases a meeting's text from the database file when you delete it. Versions
  before 22 December 2026 did not: close the app and run `hgem gc` once to clear what they left.

The index keeps no copy of a PDF or picture, so keep the file. Versions before this one stored
both. Copies of pictures go the first time this version opens the index, the copy of a PDF when it
is indexed again. `hgem gc` then returns the space.

`status` and `stats` create an empty index if there is none.

### `hgem record` (feature `audio`)

Records the microphone and what the computer plays, which on a call is everyone else. Press
Ctrl-C to stop. Lines appear on stderr while you talk. The finished transcript goes to stdout and
into the index.

```bash
hgem models download silero-vad
hgem models download parakeet
hgem models download speakers
hgem record --name "Pricing call"
```

| Option | Does |
|---|---|
| `--name <NAME>` | What to call the meeting |
| `--notes <FILE>` | A text file in which you write notes meanwhile. After you stop, they are saved with the meeting, and the answer model completes them from what was said. The file does not change |
| `--mic <DEVICE>` | Use the microphone whose name contains this |
| `--no-loopback` | Record the microphone only |
| `--loopback` | Fail if what the computer plays cannot be recorded. Without it, that is a warning |
| `--list-devices` | List the microphones |

- **macOS** needs 14.2 or newer for what the computer plays, and your permission. It asks for the
  terminal, not for `hgem`, and a refusal sounds like silence. The desktop app is the safer way.
- **Windows and Linux** record the default output. Linux needs PulseAudio or PipeWire.
- **You** are the voice that is mainly on the microphone. The others are Speaker 1, 2 and so on, up
  to 8 voices. Without headphones the microphone hears the call too: it is written twice while you
  talk, and once in the finished transcript.
- Speech is kept on disk until it is written down and the speakers are known, then deleted. If
  `hgem` is killed, the next `hgem record` finishes the meeting. It also adds every earlier meeting
  that is not in the index.
- If speech cannot be written down, for example because your server is gone, or the text is more
  than 30 seconds late, a warning says so at once. The recording goes on, and what is missing is
  written down after you stop, or by the next `hgem record`.
- After you stop, a server gets 30 seconds for what it is working on. If it does not answer, `hgem`
  tries again what is missing, for up to about four minutes. Press Ctrl-C to leave that for the next
  `hgem record`.
- Whisper only works in the desktop app. For a language Parakeet does not know, use
  [a server](#use-your-own-model-server).

Exits 1 if part of the meeting could not be written down or indexed.

#### On an NVIDIA card

Build with `cuda` instead of `audio`, and point `HG_ORT_DYLIB` at a GPU build of ONNX Runtime,
beside its `onnxruntime_providers_cuda` library. `hgem status` says whether the card is used. If not,
everything runs on the processor. This has not been tried on a card yet.

### `hgem transcribe <WAV>...` (feature `audio`)

Makes a meeting of each sound file, with the same models as `record`. The transcript goes to stdout
and into the index. The meeting is named after the file, or with `--name`, and gets the date of the
file. The same recording is not added twice, whatever its file is called.

Only WAV files work. Convert others first, on a Mac with

```bash
afconvert -f WAVE -d LEI16@16000 -c 1 call.m4a call.wav
```

or anywhere with ffmpeg:

```bash
ffmpeg -i call.mp3 -ac 1 -ar 16000 call.wav
```

`hgem` cannot know which voice is yours in a file. Name it with `hgem speakers rename`.

### `hgem meetings` (feature `audio`)

| Command | Does |
|---|---|
| `list [WHEN]` | Recorded meetings with their ids, the latest first |
| `show <MEETING>` | Prints the notes, the kept answers and the transcript |
| `rename <MEETING> <NAME>` | Gives it another name, also in the index |
| `delete <MEETING>` | Deletes it with its transcript, notes and answers, after asking. `--yes` does not ask |
| `notes <MEETING> [FILE]` | Prints the notes, or saves the text of a file as the notes. `-` reads stdin, and an empty text deletes them |
| `notes <MEETING> [FILE] --enhance` | Has the answer model complete the notes from the transcript. `--style` is `short`, `normal` or `detailed`. Your own text stays as it is |

`<MEETING>` is an id from `list`, `last`, or a time in which there was only one meeting. A time is
`today`, `yesterday`, a weekday such as `monday`, `this week`, `last week`, `last month`,
`last 3 days`, `since 2026-12-01` or a date.

```bash
hgem meetings list "last week"
hgem meetings show last
hgem meetings notes "yesterday's call" notes.txt --enhance
```

### `hgem insights <MEETING> [QUESTION]...` (feature `audio`)

Answers questions about a meeting from its transcript, and keeps the answers with it. Without a
question it asks what the meeting was about, what was decided, and who does what by when. For a time
such as `"last week"`, it asks about every meeting then.

```bash
hgem insights last
hgem insights "last week" "What did we promise the customer?"
```

It reads the whole transcript, while [`ask`](#hgem-ask-question) looks for passages in the whole
index. A long meeting is read in parts, which takes some seconds for each. Check what matters in the
transcript: a small model misses things, and takes small talk for a decision.

### `hgem speakers` (feature `audio`)

| Command | Does |
|---|---|
| `list` | Every voice that was heard. `--meeting <ID>` lists who spoke in one meeting |
| `rename <WHO> <NAME>` | Names a voice in every meeting. `--meeting <ID>` finds it by its name there, such as `"Speaker 1"`. The name `You` is you |
| `merge <FROM> <INTO>` | Two voices are one person |
| `forget <WHO>...` | Erases fingerprints. `--all` erases every one. Names in transcripts stay |

`<WHO>` is a name, or the beginning of an id from `list`.

By default nothing about a voice is stored. With `hgem config set audio.speakers remember`, `hgem` keeps
a fingerprint of each voice on this computer, gives it a nickname such as Blue Heron, and
recognizes it in later meetings. Until you name a voice, it also keeps up to 5 seconds of it, so
that you can listen to it in the desktop app. **Ask the others first.** A fingerprint identifies a person, and
many countries have rules for that. If two voices are only similar, `list` says who it may be and
you decide.

### `hgem map` (feature `docmap`)

Places every document in 3D by similarity, groups them and stores the result. `--json` prints
documents, clusters and links, up to ten links for each document. It needs no model, and
replaces the previous map. The [`[map]` settings](#all-settings) change the groups and links.

### `hgem serve` (feature `serve`)

Offers the index and the search model to other programs over gRPC, at `127.0.0.1:50051` until
Ctrl-C or SIGTERM. There is no login or encryption, so it accepts only loopback addresses. Any
program on this computer can use it, including to add and delete documents.

[hiddengems.proto](https://github.com/elixirfuse/hiddengems/blob/main/crates/hg-cli/proto/hiddengems.proto) is the contract, `hiddengems.v1`. Make a
client from it with the gRPC tools of your language.

| Method | What it does |
|---|---|
| `GetServerInfo` | The version, the search model, and what works here |
| `PutDocument` | Adds or replaces a text or a picture, and returns its id |
| `DeleteDocument` | Removes a document from the index |
| `Search` | Finds passages for a text, or for a vector from the same model |
| `EmbedText` | The vector of a text |
| `EmbedImage` | The vector of a picture. Needs the model `embeddinggemma-2-vision` |
| `Tokenize`, `TruncateText` | Tokens as the search model counts them. Need its tokenizer |
| `SplitText` | Cuts a text into passages, as `PutDocument` does |

Failures are gRPC status codes, listed at the top of the contract. The models come from the
settings.

A request with a `user_id` finds, replaces and deletes only documents that were added with the same
one. Files that `hgem ingest` added belong to `local_user`. A request without it sees everything. This
keeps libraries apart, but it is not access control: `hgem` does not check who is asking.

With `[serve] port = 0` the system picks a free port, and the first line of output names it.

`[serve] uds_path` serves on a Unix socket instead. It replaces a socket left by a crashed
run, and refuses to start if the path is any other file or another server is using it. Only your
user account can connect to it. A relative path starts at the folder of the configuration file.

## Settings

Later entries win: defaults, the user file, the project's `hiddengems.toml`, `HG_*`
variables, options on the command line.

| System | User file |
|---|---|
| macOS | `~/Library/Application Support/hiddengems/hiddengems.toml` |
| Linux | `~/.config/hiddengems/hiddengems.toml` |
| Windows | `%APPDATA%\hiddengems\config\hiddengems.toml` |

Change it with [`hgem config`](#hgem-config), in the desktop app, or in an editor:

```toml
[retrieval]
top_k = 8

[serve]
port = 50052

[map]
k_max = 12
```

[config.schema.json](https://github.com/elixirfuse/hiddengems/blob/main/schema/config.schema.json) lists every key and default. Unknown keys
are errors. A project file found automatically cannot choose folders, providers or servers, or set
`[serve]`. Trust it with `--config` or `HG_TRUST_PROJECT_CONFIG=1`.

All `HG_*` environment variables (and `ORT_DYLIB_PATH`, `PDFIUM_PATH`, `HF_TOKEN`, `RUST_LOG`)
are documented in [env.md](env.md).

An index holds vectors from one search model. After changing it, run [`hgem reindex`](#hgem-reindex).

### All settings

`hgem config show` prints the values in effect. A relative path starts at the folder of the file
it is in.

**Where things are, and which models work**

| Key | Default | Meaning |
|---|---|---|
| `data_dir` | the system's folder for app data | Folder of the index. `hgem` without a command prints it |
| `db_path` | `hiddengems.db` in `data_dir` | SQLite database file for the index |
| `models_dir` | `models` in `data_dir` | Folder of the downloaded models |
| `offline` | `false` | The same as `--offline` |
| `embedding_provider` | `local-onnx` | Who computes the vectors for search: `local-onnx`, `ollama` (the model `nomic-embed-text` on this computer), `openai`, `gemini` or `external` |
| `generation_provider` | `local-llama` | Who writes answers and translations: `local-llama`, `openai`, `gemini` or `external` |

**`[retrieval]`, `[chunking]` and `[indexing]`**

| Key | Default | Meaning |
|---|---|---|
| `retrieval.top_k` | `5` | Results of a search, and passages for an answer |
| `retrieval.min_similarity` | `0.0` | Lowest similarity of a result, from -1 to 1 |
| `chunking.max_tokens_per_chunk` | `480` | Longest passage, in tokens |
| `chunking.chunk_overlap` | `5` | Tokens that a passage repeats from the one before. Must be smaller than the passage |
| `indexing.batches_before_cooldown` | `4` | After this many batches of passages, `ingest` pauses to keep the computer cool |
| `indexing.cooldown_ms` | `2500` | Length of that pause. With an `external` search server or a prepared Neural Engine there is none, unless you change one of these two |
| `indexing.pdf_render_dpi` | `150` | Sharpness for reading scanned PDFs, up to 600. Needs the model `embeddinggemma-2-vision`, or tesseract with the `ocr` feature |
| `indexing.ocr_language` | `eng` | Tesseract's name for the language of the scans, such as `deu`. Needs the `ocr` feature |
| `indexing.vision_tokens_per_image` | `768` | Detail for searching pictures: 70, 140 or 280 is used, whichever is the largest up to this number. Less is faster. Needs `embeddinggemma-2-vision` |

**`[providers.local_llama]`**, for `local-llama`

| Key | Default | Meaning |
|---|---|---|
| `tier` | `auto` | `12b`, `4b` or `1b`. `auto` takes the largest that is installed. If memory is short, a smaller installed one is used |
| `model_path` | | A GGUF file of your own. Wins over `tier` |
| `context_tokens` | `4096` | How much the model reads and writes at once. More needs more memory |
| `n_gpu_layers` | `-1` | Layers on the graphics card. `-1` is as many as fit, `0` is none |

After setting `tier`, `hgem setup` downloads that model.

**Your own servers**, see [above](#use-your-own-model-server)

| Key | Meaning |
|---|---|
| `providers.external_embedding.base_url`, `.model` | The server for search and its model |
| `providers.external_embedding.dimensions` | Length of its vectors. Without it, `hgem` asks the server each time |
| `providers.external_answers.base_url`, `.model` | The server for answers and its model |
| `providers.external_speech.base_url`, `.model` | The server for recordings and its model |

**`[providers.chain]`**, for when a provider fails

| Key | Default | Meaning |
|---|---|---|
| `generation` | `["local-llama", "openai", "gemini"]` | Providers for answers in this order: if one fails, the next is asked. Counts only once you set it, and `generation_provider` in the same file or a later source turns it off again |
| `backoff.max_attempts` | `5` | Tries for each provider when an error looks temporary |
| `backoff.base_ms`, `backoff.multiplier`, `backoff.cap_ms` | `500`, `2.0`, `30000` | The first wait between tries, its growth, and the longest wait |
| `circuit_breaker.failure_threshold` | `3` | After this many failures in a row, a provider is left out for a while |
| `circuit_breaker.cooldown_ms` | `60000` | How long |

With `openai` or `gemini` in the list, your question and the matching passages can go to that
company when the model on your computer fails. `--offline` prevents it.

**`[map]`** (feature `docmap`) **and `[serve]`** (feature `serve`)

| Key | Default | Meaning |
|---|---|---|
| `map.k_min`, `map.k_max` | `2`, `8` | Fewest and most groups. `hgem` picks the number that fits best |
| `map.edge_min_similarity` | `0.5` | Documents at least this similar are linked, from -1 to 1 |
| `map.seed` | `0` | Another number can give other groups. The same one always gives the same |
| `serve.bind` | `127.0.0.1` | Address, only a loopback one |
| `serve.port` | `50051` | Port. `0` picks a free one |
| `serve.uds_path` | | Serve on this Unix socket instead |

**`[audio]`**, for the desktop app and `hgem record`

| Key | Default | Meaning |
|---|---|---|
| `audio.device` | | Part of the microphone's name. Empty is the system's default |
| `audio.speakers` | | `meeting` tells voices apart, `remember` also [recognizes them](#hgem-speakers-feature-audio) in later meetings, `off` does neither. Empty works like `meeting`, and the desktop app asks once |
| `audio.asr.provider` | `parakeet` | `parakeet` or `whisper` on this computer, or `external`. Whisper is also used where only it is installed, and for languages Parakeet does not know |
| `audio.asr.model` | | Which whisper model, if several are installed |
| `audio.asr.language` | | Language of the speech, such as `de`. Empty recognizes it |
| `audio.vad.start_threshold`, `audio.vad.end_threshold` | `0.5`, `0.35` | How sure the app must be that speech begins, and below what it counts as silence. Above 0, up to 1 |
| `audio.vad.prefill_ms` | `200` | Sound kept from before the speech |
| `audio.vad.silence_close_ms` | `800` | Silence that ends a passage |
| `audio.vad.max_segment_ms` | `30000` | Longest passage before it is cut |

These are valid but do nothing yet, and `hgem` warns about them: `dimensions` and
`providers.chain.embedding` (the search model decides), and `audio.asr.interim`.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | It worked. No results and no answer also count |
| 1 | It failed, a file could not be indexed, or `verify` found a problem |
| 2 | Wrong options or arguments |
| 130 | `hgem ingest` was stopped with Ctrl-C. Finished files are in the index |

Results go to stdout and logs to stderr, so `--json` output can be piped.

How long things take is in [benchmarks.md](benchmarks.md).
