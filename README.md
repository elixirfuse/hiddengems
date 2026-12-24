# hiddengems

Search your own files by meaning and ask questions about them. Everything runs on your computer,
unless you choose a cloud provider yourself.

```text
$ hgem ask "How much vacation do I have?"
Everyone gets 25 days of paid leave a year. [doc: handbook-8b2d22dfb235]
source: Time off (handbook-8b2d22dfb235)
```

## Install

### The desktop app

This is the easiest way, on an Apple silicon Mac with macOS 13.4 or newer. It downloads its models
when you first need them, keeps up with your folders and records meetings:

```bash
brew install --cask elixirfuse/tap/hiddengems
```

The app is not signed with an Apple developer account, so macOS blocks its first start. Allow it once
after installing:

```bash
xattr -dr com.apple.quarantine /Applications/hiddengems.app
```

This takes off the mark that macOS puts on downloads, for this app only. macOS then skips its
check of the app, so do this only for an app from a source you trust. Without a terminal, try to open the app, then choose
"Open Anyway" under System Settings > Privacy & Security. If an update is blocked, do the same again.

### The command

On an Apple silicon Mac with macOS 14 or newer, or on 64-bit Intel Linux:

```bash
brew install elixirfuse/tap/hiddengems
hgem setup
```

On Windows, unpack the `.zip` of a [release](https://github.com/elixirfuse/hiddengems/releases), keep its files
together, and run this in that folder:

```powershell
.\hgem.exe setup
```

`hgem setup` shows what it will download and asks first: the search model (1 GB), the answer model
(2.5 GB) and, on a Mac with macOS 15 or newer, a faster search model (0.8 GB). After that, everything
runs without a network. The [guide](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md#set-up)
also covers building it yourself, which other computers need.

## Use

```bash
hgem ingest ~/Documents/contracts notes.md
hgem search "how do we end the lease"
hgem ask "How much vacation do I have?"
```

## What runs where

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

## More

All of this is also on the [documentation site](https://elixirfuse.github.io/hiddengems/).

- [A tour in ten minutes](https://github.com/elixirfuse/hiddengems/blob/main/docs/demo.md)
- [Command examples](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli-examples.md)
- [Every command and setting](https://github.com/elixirfuse/hiddengems/blob/main/docs/cli.md)
- [Use it from a Rust program](https://github.com/elixirfuse/hiddengems/blob/main/docs/library.md), with [longer examples](https://github.com/elixirfuse/hiddengems/blob/main/docs/library-examples.md)
- [How PDFs are read](https://github.com/elixirfuse/hiddengems/blob/main/docs/pdf.md)
- [Timings](https://github.com/elixirfuse/hiddengems/blob/main/docs/benchmarks.md)
- [What changed](https://github.com/elixirfuse/hiddengems/blob/main/CHANGELOG.md)

MIT license. The models have licenses of their own. Gemma is a trademark of Google LLC;
hiddengems is not affiliated with Google.
