<p align="center">
  <img src="https://raw.githubusercontent.com/elixirfuse/hiddengems/main/src-tauri/icons/256x256.png" width="128" height="128" alt="hiddengems logo: a green gem in a blue folder">
</p>

<h1 align="center">hiddengems</h1>

<p align="center">
  <a href="https://github.com/elixirfuse/hiddengems/releases/latest"><img src="https://img.shields.io/github/v/release/elixirfuse/hiddengems" alt="Latest release"></a>
  <a href="https://github.com/elixirfuse/hiddengems/actions/workflows/ci.yml"><img src="https://github.com/elixirfuse/hiddengems/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://crates.io/crates/hiddengems"><img src="https://img.shields.io/crates/v/hiddengems" alt="crates.io"></a>
  <a href="https://github.com/elixirfuse/hiddengems/blob/main/LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey" alt="macOS, Windows and Linux">
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#use">Use</a> ·
  <a href="#tech-stack">Tech stack</a> ·
  <a href="#develop">Develop</a> ·
  <a href="https://elixirfuse.github.io/hiddengems/">Docs</a> ·
  <a href="#license">License</a>
</p>

Search the files, notes and meetings on your computer by meaning and ask questions about them, with
EmbeddingGemma 2 and retrieval-augmented generation (RAG) that run locally unless you choose a cloud
provider. Use it as the `hgem` command or a Rust library on macOS, Windows and Linux, or as a desktop app
on Apple silicon Macs.

```text
$ hgem ask "How much vacation do I have?"
Everyone gets 25 days of paid leave a year. [doc: handbook-8b2d22dfb235]
source: Time off (handbook-8b2d22dfb235)
```

## Install

Every download is on the [latest release](https://github.com/elixirfuse/hiddengems/releases/latest):

| System | Homebrew | Or download |
|---|---|---|
| Desktop app: Apple silicon Mac, macOS 13.4 or newer | `brew install --cask elixirfuse/tap/hiddengems` | `hiddengems_<version>_aarch64.dmg` |
| `hgem`: Apple silicon Mac, macOS 14 or newer | `brew install elixirfuse/tap/hiddengems` | `hgem-<version>-aarch64-apple-darwin.tar.gz` |
| `hgem`: Linux, 64-bit Intel or AMD | `brew install elixirfuse/tap/hiddengems` | `hgem-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| `hgem`: Windows, 64-bit Intel or AMD | | `hgem-<version>-x86_64-pc-windows-msvc.zip` |

Other computers need a [build of their own](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#build-it-yourself).

### The desktop app

The easiest way. It downloads its models when you first need them, keeps up with your folders and records
meetings.

The app is not signed with an Apple developer account, so macOS blocks its first start. Allow it once
after installing:

```bash
xattr -dr com.apple.quarantine /Applications/hiddengems.app
```

This takes off the mark that macOS puts on downloads, for this app only. macOS then skips its check of
the app, so do this only for an app from a source you trust. Without a terminal, try to open the app, then
choose "Open Anyway" under System Settings > Privacy & Security. If an update is blocked, do the same again.

### The command

After installing, get the models:

```bash
hgem setup
```

It shows what it will download and asks first: the search model (1 GB), the answer model (2.5 GB) and, on
a Mac with macOS 15 or newer, a faster search model (0.8 GB). After that, everything runs without a
network.

On Windows, unpack the `.zip`, keep its files together, and run `.\hgem.exe setup` in that folder. The
[guide](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#1-install) has the steps for the `.tar.gz` archives.

## Use

### Command line

```bash
hgem ingest ~/Documents/contracts notes.md
hgem search "how do we end the lease"
hgem ask "How much vacation do I have?"
```

### Rust library

The library is `hiddengems-engine` on crates.io, and code calls it `hiddengems`:

```rust
use hiddengems::{Config, Engine, EngineOptions, SearchOptions};

#[tokio::main]
async fn main() -> hiddengems::Result<()> {
    let engine = Engine::open(Config::default(), EngineOptions::default()).await?;
    for hit in engine.search("how do we end the lease", &SearchOptions::default()).await? {
        println!("{:.2} {}", hit.score, hit.text);
    }
    Ok(())
}
```

It needs ONNX Runtime and the same models as `hgem`. The [library guide](https://github.com/elixirfuse/hiddengems/blob/main/docs/library.md) covers
setup, adding files and answers.

## Tech stack

| Part | Built with |
|---|---|
| Library and command | Rust |
| Index | SQLite, with FTS5 for words and stored vectors for meaning |
| Models | ONNX Runtime, llama.cpp, whisper.cpp and Core ML |
| Desktop app | Tauri 2, Svelte 5, TypeScript and Vite |

### What runs where

There is no single engine inside. Each job has a model of its own, and an engine that suits your
computer:

| Job | Model | Mac with Apple silicon | Windows and Linux |
|---|---|---|---|
| Search | EmbeddingGemma 2 | Core ML on the Neural Engine (macOS 15 or newer), otherwise ONNX Runtime on the processor | ONNX Runtime on the processor |
| Search in pictures (optional) | EmbeddingGemma 2, vision part | ONNX Runtime on the processor | ONNX Runtime on the processor |
| Answers and translations | Gemma 3 4B. Also 1B for little memory, or Gemma 4 12B | llama.cpp on the graphics processor (Metal) | llama.cpp on the graphics card (Vulkan, experimental), otherwise on the processor |
| Speech to text | Parakeet TDT 0.6B v3 Ultra | ONNX Runtime on the processor | The same, or an NVIDIA card (CUDA, not tried yet) |
| Speech in more languages | Whisper small | whisper.cpp on the processor, only in the app | |
| Hearing when someone speaks | Silero VAD | ONNX Runtime on the processor | ONNX Runtime on the processor |
| Who spoke | Nemotron-3 Diarization and WeSpeaker ResNet34 | ONNX Runtime on the processor | The same, or an NVIDIA card (CUDA, not tried yet) |

- **On a Mac, search uses two engines.** `hgem` uses the Neural Engine to index more than a few
  passages. For one question it uses ONNX Runtime, which has the answer before Core ML has loaded. The app
  stays open, so it uses the Neural Engine for both.
- **The index is the same** whichever engine made it.
- **Recording with `hgem`** needs a [build of your own](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#build-it-yourself).
- **You can replace** the search, answer and speech models with [your own server](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#use-your-own-model-server).

`hgem status` says what answers run on, and on a Mac with the faster model also what search runs on.

## Develop

You need [Rust](https://rustup.rs) (the checkout picks its version), cmake and libclang. The desktop app also
needs Node 22 and `cargo install tauri-cli`. On a Mac, first run this in each new terminal:

```bash
export SDKROOT=$(xcrun --show-sdk-path)
```

**Build the command.** The result is `target/release/hgem`. To run it, you also need
[ONNX Runtime](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#onnx-runtime):

```bash
git clone https://github.com/elixirfuse/hiddengems.git
cd hiddengems
cargo build --release -p hiddengems
```

**Choose what is in it** with `--features`:

| Feature | Adds |
|---|---|
| `audio` | Recording and transcribing meetings |
| `ocr` | Text from scanned PDFs, with tesseract |
| `docmap` | `hgem map`, which groups documents by similarity |
| `serve` | `hgem serve`, the index over gRPC. Needs `protoc` |
| `keyring` | API keys from the system keychain |
| `vulkan` | Answers on a graphics card, on Windows and Linux. Needs the Vulkan SDK |

The guide has [all of them](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#build-it-yourself).

**Run the desktop app:**

```bash
npm --prefix ui install
cd src-tauri
cargo tauri dev
```

Search in this build needs `HG_ORT_DYLIB` to point at ONNX Runtime. The
[app's README](https://github.com/elixirfuse/hiddengems/blob/main/src-tauri/README.md) explains that and release builds.

**Check a change** from the top folder:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

| Folder | Holds |
|---|---|
| `crates/hiddengems` | The library, `hiddengems-engine` |
| `crates/hg-cli` | The `hgem` command |
| `crates/hg-core` | Parsers, index, models and settings |
| `crates/hg-providers` | Search and answer models, local and cloud |
| `crates/hg-audio` | Recording, speech to text and who spoke |
| `src-tauri`, `ui` | The desktop app and its [interface](https://github.com/elixirfuse/hiddengems/blob/main/ui/README.md) |

[AGENTS.md](https://github.com/elixirfuse/hiddengems/blob/main/AGENTS.md) has the conventions and the checks for each part, and
[release.md](https://github.com/elixirfuse/hiddengems/blob/main/docs/release.md) says how to release.

## Documentation

Full site: [elixirfuse.github.io/hiddengems](https://elixirfuse.github.io/hiddengems/)

- [A tour in ten minutes](https://github.com/elixirfuse/hiddengems/blob/main/docs/demo.md)
- [CLI examples and recipes](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli-examples.md)
- [Every command and setting](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md)
- [Environment variables](https://github.com/elixirfuse/hiddengems/blob/main/docs/env.md)
- [Use it from a Rust program](https://github.com/elixirfuse/hiddengems/blob/main/docs/library.md)
- [Library examples](https://github.com/elixirfuse/hiddengems/blob/main/docs/library-examples.md)
- [How PDFs are read](https://github.com/elixirfuse/hiddengems/blob/main/docs/pdf.md)
- [Timings](https://github.com/elixirfuse/hiddengems/blob/main/docs/benchmarks.md)
- [What changed](https://github.com/elixirfuse/hiddengems/blob/main/CHANGELOG.md)

## License

[MIT](https://github.com/elixirfuse/hiddengems/blob/main/LICENSE). The models have licenses of their own. Gemma is a trademark of Google LLC;
hiddengems is not affiliated with Google.
