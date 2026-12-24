# Benchmarks

Measured on 2026-12-21 on one computer: a MacBook Pro with an M4 Max and 36 GB of memory, macOS
27.2.1, on AC power, with ordinary apps open. Release builds. Other computers will differ,
and none has been measured yet.

## Search

One model, EmbeddingGemma 2 (768 numbers per text), on two runtimes. On Apple silicon with
macOS 15 or newer, the desktop app uses Core ML, and so does `hgem` for more than 8 passages once
`hgem setup` has run. Everything else uses ONNX Runtime.

| Runtime | One question | One 480-token passage | Opens in |
|---|---|---|---|
| Core ML, Neural Engine | 3.7 ms | 32 ms | 1.2 s |
| ONNX Runtime 1.23.2, 2 processor threads | 36 ms | 790 ms | 0.3 to 1.4 s |

Times are medians of 40 questions and 15 passages, one at a time. A 480-token passage is the
largest that hiddengems makes by default, so short files are faster.

- **First use of Core ML:** about 25 s of setup until it can do all the work, once per program. ONNX
  answers meanwhile. After another 25 s, questions get their own, faster model.
- **`hgem ingest`**, 77 passages in 9 files, measured on 2026-12-23: 3.7 s with Core ML and 15.1 s with
  ONNX Runtime 1.28.3, of which 5.6 s are the pauses that keep the processor cool. Core ML needs none. One
  search takes 0.3 s on ONNX and would take 1.2 s on Core ML, because of the loading.
- **Same results:** over 200 texts, the least similar pair of vectors had a cosine of 0.99996,
  and 99.5% of the top-10 results were shared. An index made with one works with the other.
- **Memory:** the search model alone takes 54 MB on Core ML and 702 MB on ONNX Runtime. The whole
  app used 80 MB after a restart and one search, and 628 MB in the session that did the setup.
- **ONNX Runtime 1.32.0 from Microsoft** is about six times faster: about 0.13 s per passage. It
  uses the matrix unit (SME) that Macs have from the M4 on. The 1.32.0 from Homebrew is built
  without that code and is as slow as 1.23.2. Older Macs were not measured. The app ships 1.23.2
  because 1.32.0 needs macOS 14 and the app supports macOS 13. `hgem` comes with Microsoft's 1.28.3,
  which is as fast (31 passages in 4.3 s, 4.5 to 4.9 s with 1.32.0, measured on 2026-12-23) and gives
  the same vectors. Unlike 1.32.0, it has no code that sends usage data.
- **Pictures**, with `embeddinggemma-2-vision` (measured on 2026-12-22): about 4 s each while
  indexing, 2 s with ONNX Runtime 1.32.0 from Microsoft. `hgem` then takes up to 1.6 GB of memory.
  Searching never opens the vision part, only indexing a picture does. It runs on ONNX Runtime in
  the app too, which took about 7 s for each scanned page and 1.4 GB. [How well it finds scanned pages](pdf.md#searching-the-pictures-themselves).
- **PDFs:** [pdf.md](pdf.md) has timings for whole files.

## Answers

Gemma 3 4B (Q4_K_M GGUF, 2.3 GB) with llama.cpp on the GPU, writing 150 tokens:

| Prompt | First word | Writing speed | Whole answer |
|---|---|---|---|
| 69 tokens | 0.13 s | 104 tokens/s | 1.6 s |
| 519 tokens | 0.42 s | 102 tokens/s | 1.9 s |
| 2,019 tokens | 1.53 s | 99 tokens/s | 3.0 s |

Loading takes 0.3 s when the file is still in memory and 1 to 4 s when it is not.

## Speech

46 seconds of clear synthetic speech, transcribed in one piece:

| Model | Time | Faster than real time |
|---|---|---|
| Whisper small, 5-bit, processor | 1.7 to 2.0 s | 23 to 27 times |
| Silero voice detection, processor | 0.12 s | about 370 times |

### Meetings

Real meetings from the [AMI corpus](https://groups.inf.ed.ac.uk/ami/corpus/), recorded in a room
with 2 to 4 people who interrupt each other. That is hard for every model. Lower is better:

| Measured | On | Used here | Compared with |
|---|---|---|---|
| Wrong words | 12 clips of 2 minutes | Parakeet Ultra, 8-bit: 21% | Whisper small, 5-bit: 33% |
| Time given to the wrong speaker, or missed | 16 meetings, 10 minutes each | Nemotron-3-Diarization: 14% | pyannote community-1: 20% |
| Wrong words, or right ones with the wrong speaker | the 12 clips, everything together | 27% | |

- The number of speakers was right in 12 of the 16 meetings, and in 8 of the 12 clips. Otherwise
  someone was usually left out.
- A voice was recognized in another recording 93 to 94% of the time. None of 1,241 pairs of
  different people was taken for one person. All used the same kind of microphone: a change of
  microphone was not measured.
- Two minutes take about 3 s to write down and 2.5 s for the speakers, on the processor.

## Commands

`hgem` loads its models again on every run, so most of this is loading. Four short files in the
index, median of 9 runs:

| Command | Time | Peak memory |
|---|---|---|
| `hgem status` | 0.01 s | |
| `hgem search` | 0.34 s | 630 MB |
| `hgem ask`, one-sentence answer | 1.3 s | 1.5 GB |
| `hgem ingest`, nothing changed | 0.35 s | |

## Watched folders

A folder with 10,000 small text files, all of them indexed and unchanged, release build:

| Step | Time |
|---|---|
| Look for new and changed files | 0.09 s |
| The same, and look for deleted ones | 0.28 s |

- **Memory:** the check opened no file, loaded no model and added 1 MB.
- **A change while the app is open** reached the library after about 5 s. The first 2 s are a wait
  for the file to be finished.
- **The desktop app at rest**, watching a folder: 95 MB in one debug build with Core ML. While it read
  the first files and set up Core ML, it used 1.2 GB.

These files were on a fast internal disk. Slow and network drives are not measured.

```bash
cargo test --release -p hiddengems-engine --test folder_benchmark -- --ignored --nocapture
```

## Measure it yourself

For meetings, `crates/hg-audio/tests/real_speakers.rs` says what it needs. For the
rest, with every model installed, from `src-tauri/`:

```bash
export SDKROOT=$(xcrun --show-sdk-path)
cargo test --release --test real_benchmark -- --ignored --nocapture
```

It takes about a minute after building, and prints the first three tables. It waits until Core
ML itself answers, because ONNX steps in silently during setup.

Close busy programs first. While another program was compiling, ONNX Runtime took 1,907 ms per
passage instead of 790. Core ML did not slow down.
