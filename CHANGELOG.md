# Changelog

What changes for people who use the `hgem` command, the desktop app or the `hiddengems-engine`
library. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## Unreleased

## 0.1.1 - 2026-12-24

The programs work as in 0.1.0.

### Added

- A [documentation site](https://elixirfuse.github.io/hiddengems/), with examples for `hgem` and the library.

### Changed

- The README, also on crates.io, says what runs on which engine and how to build each part.

## 0.1.0 - 2026-12-24

The first release.

### Added

**Search and answers**

- Search files by meaning, across languages, and by exact numbers, codes and names.
- Ask questions and get answers with their sources, from a model on your computer. `--language` sets the
  language of the answer.
- Limit an answer to documents you choose: `hgem ask --doc`, or Ask only about this in the app.
- Translate a document and keep the translation beside it, one at a time or while files are added.
- Read txt, json, md, rst, adoc, tex, html, pdf, docx, pptx, xlsx, odt, ods, odp, epub, rtf, eml,
  ics, csv, tsv, srt, vtt, svg, xml and zip.
- Find pictures and scanned PDF pages by what they show, with one more model, and read the text of scans
  with tesseract. Watched folders and desktop imports now include images and SVG files (and desktop
  imports also take `.xml` and `.zip`). Embedded raster images (64×64 px or larger, capped at 32 per
  document) inside DOCX, PPTX, XLSX, ODT/ODP/ODS, EPUB, EML and ZIP files are extracted and indexed
  when the vision encoder is installed. Image MIME aliases (`image/jpg`, `image/pjpeg`, `image/x-png`,
  `image/x-ms-bmp`) are recognized too.
- Read PDF, Office, OpenDocument, EPUB, RTF, ZIP and image files when their name has no ending or the
  wrong ending, both at top level and inside ZIP archives.
- Match filenames and Latin accents in hybrid word search, show each scanned PDF page at most once in
  search results, and search documents, transcripts, segments and notes without loading a model via
  `hgem search --everything` (`Engine::search_everything`).
- Relocate moved or renamed files during `hgem ingest` without re-embedding, parse up to four files
  ahead, and stop cleanly after the current file on Ctrl-C (exit code 130).
- Support DOS code pages CP437 and CP850 in RTF, unfolded `word: text` / URL lines in ICS, and sparse
  cells beyond the old grid rectangle limit in XLSX.
- Ignore files, folders and names such as `*.csv`, in the settings of the app or with `hgem ignore`.
- Your files are only read, never changed, moved or copied. The index keeps their text, not the files.
- Everything runs offline by default. OpenAI, Gemini, Ollama or your own model server can be used instead.

**The `hgem` command**

- `ingest`, `search`, `ask`, `translate`, `remove`, `ignore`, `reindex`, `config`, `models`, `status`, `stats` and
  `gc`, with `--db` / `-o` to target a specific database file and `-r` / `--no-recursive` on `ingest`.
- `map`, which groups documents by similarity.
- `setup`, which downloads the models for search and answers after asking. The 12B and 1B answer
  models can be downloaded too.
- `ingest` on the Neural Engine of Apple silicon Macs, about four times faster. `setup` downloads its model
  (0.8 GB) and prepares it, which takes about half a minute, once.
- Answers on a graphics card on Windows and Linux, through Vulkan (experimental). `status` says what
  answers run on.
- With the build feature `audio`: `record` and `speakers` for meetings, `transcribe`, which turns a WAV file
  into one, and `meetings`, which lists, shows, renames and deletes them. `insights` summarizes a meeting
  or answers a question about it. `record --notes` keeps your notes with the recording and can complete them
  from the transcript. The answer model writes summaries and completed notes, so check names and numbers.
- With the build feature `serve`: `serve`, which offers the index and the search model over gRPC, with a
  contract of its own (`hiddengems.v1`). A `user_id` keeps the documents of several users apart.
- Model downloads that continue after a stop and are checked against pinned hashes, also from a mirror or
  Pirate Face.

**The desktop app** (macOS 13.4 or newer, Apple silicon)

- Ask, search and manage the library in a window. It uses the same index as `hgem`.
- Keep chosen folders up to date while the app is open.
- Record meetings from the microphone and, with macOS 14.2 or newer, what the computer plays. Transcripts
  name who spoke and can be searched like any file.
- Search on the Neural Engine, with macOS 15 or newer.
- Write notes during or after a meeting, and let the answer model complete them from the transcript. What
  you wrote stays as it is.
- Translate a document in the panel beside it.
- Search from the menu bar, or from the notification area on Windows.
- See which pages of a PDF are scans that search cannot find, both after adding files and in the document.
- See how much space the models and the library take, delete a model, and free what removed documents left.
- Questions, answers and running work are still there after the page reloads.

**The `hiddengems-engine` library**

- The same functions for Rust programs, imported as `hiddengems`.

**Installing**

- Homebrew, crates.io and downloads for macOS, Linux and Windows, all from one version tag. See
  [docs/release.md](docs/release.md).

### Changed

- ONNX Runtime now comes with `hgem` in the archives and with Homebrew, so there is nothing else to
  install for search. On a Mac this needs macOS 14 or newer.
- Answers follow new instructions. The built-in model now answers more questions in another language than
  the documents, cites its sources more reliably, and no longer adds `NO_ANSWER_FOUND` to a real answer.
- `hgem` stops ONNX Runtime from sending usage data to Microsoft. Microsoft's own builds
  from 1.29 on do that by default. The versions that come with `hgem` and the app cannot.
- `cargo install hiddengems` builds in the answer model runtime (`local-llama`), which needs cmake and
  libclang. `--no-default-features` leaves it out.
- `llama-server` is gone as an answer provider, with its settings `server_url` and `server_binary`. Use
  `local-llama`, which runs the model inside `hgem`, or `external` for a server that you run yourself.
  Settings that still name it are refused with a message that lists the commands to take them out.
- The command is now `hgem`. Builds from source before this called it `hg`, which Homebrew uses for
  Mercurial. The `HG_*` variables, the settings and the index stay as they are.
- The index no longer keeps copies of PDFs and pictures. An index from an earlier
  build is refused, because this version stores it differently.
- `hgem ingest` on a folder leaves out hidden files, `node_modules`, `__pycache__` and app packages.
- Large files need far less memory: a long text took up to 128 times its size to index, and long
  meetings, `hgem map` and `hgem serve` no longer hold everything at once. PDFs, pictures and archives
  that are made to exhaust memory are refused, or lose only the page concerned.
- Pressing Ctrl-C a second time stops `hgem ingest` at once.
- `hgem record` also makes earlier meetings searchable that were cut short before they were indexed. A
  transcript that you took out with `hgem remove` comes back with it.
- `hgem serve` gives pictures that are sent without an id an id of their own, and accepts pictures of up
  to 50 MB.
- XML and SVG files are read in the encoding they declare, zip archives also when their names start with
  `./`, and names such as Søren and Łódź are found by their exact spelling.
- Text in a document can no longer pass for the control markers of a local answer model, such as
  `<end_of_turn>`. The model sees them with a space inside.
- Quitting the app ends its answer model, and no longer hangs when a meeting takes long to save.
- The last words before Stop are no longer cut off. Up to 50 ms of sound were lost.
- A file that you remove stays removed when a folder is being read at that moment, and a drive that
  disappears no longer takes its documents out of the index.

### Known limits

- The app is not signed with an Apple developer account. macOS blocks its first start until you allow it,
  see the [README](README.md#the-desktop-app).
- There are no builds for Intel Macs, and the app is built only for macOS.
