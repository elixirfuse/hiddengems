# Desktop app

A Tauri window over the same library `hgem` uses. Rust commands are in `src/`, the page is
in `../ui` (Svelte 5, Vite). This is a separate Cargo workspace so that
`cargo test --workspace` at the repository root needs no webview toolchain.

Needs cmake (llama.cpp and whisper.cpp), Node 22 and `cargo install tauri-cli`. On macOS:

```bash
export SDKROOT=$(xcrun --show-sdk-path)   # bindgen, see roadmap
cd ui && npm install && cd ../src-tauri
cargo tauri dev
```

Release build. The first command downloads ONNX Runtime once (43 MB, checksum pinned):

```bash
./scripts/fetch-onnxruntime.sh
cargo tauri build --config tauri.release.conf.json
```

That config also signs the app ad hoc, without Apple's hardened runtime: with it, macOS refuses
to load ONNX Runtime, which Microsoft signed. Notarizing needs both, and then the library has to
be signed again with the app's identity.

Only that `--config` bundles the runtime, debug builds included. Without it, search and
recording need `HG_ORT_DYLIB` to point at one.

On Apple silicon with macOS 15 or newer, search runs on the Neural Engine when the
`embeddinggemma-2-coreml` model is installed next to the ONNX one. A first search download
fetches both; `hgem models download embeddinggemma-2-coreml` adds it to an existing setup. The
first use takes about half a minute to prepare, and ONNX answers meanwhile.
`RUST_LOG=local_coreml=info` shows which one is in use.

Work on the interface alone with `npm run dev` in `../ui` and open
`http://localhost:5183`. In a plain browser it shows sample data; `?state=` picks a
state (listed in [ui/README.md](../ui/README.md)).

Checks: `cargo clippy --all-targets -- -D warnings` and `cargo test` here;
`npm run check` and `npm test` in `../ui`. The `tests/real_*.rs` files check search,
scanned PDFs, answers and a spoken meeting with the real models; they are ignored by default and say
what they need. `real_benchmark.rs` prints the tables in
[docs/benchmarks.md](../docs/benchmarks.md).

The settings page (`src/settings.rs`) saves to the user's `hiddengems.toml`, the file `hgem config`
changes, and keys to the system keychain. `App::reload` then swaps the settings and drops the
engine. Take `app.config()` once per piece of work, so that it does not change halfway.

Watched folders are read by `src/follow.rs`, which starts with the app. It has to stay out of
the way: it reads one short spell at a time, rests as long as it worked, and stops after the
file it is at when `App::is_needed` says so. A file that takes longer than two seconds after
that, such as a long scan, is given up and read again later (`ingest::takes_too_long`). So:

- A command that changes the library takes `app.user_turn()`. It fails only when another
  command of that kind is running, never because of the folders.
- After a change to the settings, the models or the folder list, call
  `app.following.start_again()`. `App::reload` and `App::unload_models` already do.
- The page hears of progress through the event `folders`. It is true when documents changed.

macOS asks once for each of Desktop, Documents and Downloads, with the text in `Info.plist`, when a
folder is first opened. To be asked again, run `tccutil reset All app.hiddengems.desktop`. For a build
in a temporary folder that failed with `No such bundle identifier`.

The call that opens the folder waits for the answer, however long it takes. In `follow.rs` that is
`watch_changes`, so `checking` is set before it. To see a refused folder without the prompt, watch
one after `chmod 000`: the app must call it not allowed and keep its documents.

What each file offers the page, besides those above: `ask.rs` search and answers, `library.rs` the list
and the open document, `translate.rs`, `notes.rs` notes on meetings, `space.rs` the size of models
and library, `work.rs` what is running (the page asks for it after a reload), `quick.rs` the menu bar
item and its small window.

The menu bar item is only on macOS and Windows: on Linux, Tauri needs a system library for it that
many computers do not have, and gets no clicks. The small window is made when it is needed. The app still
quits when its main window is closed.

Every way to quit has to go through `src/quit.rs`, which finishes a running meeting first.
Do not use Tauri's predefined Quit menu item: on macOS it ends the app without asking.

Run cargo from this folder. `.cargo/config.toml` keeps the ggml inside whisper.cpp apart
from the one inside llama.cpp; if linking fails on `whisper_own_ggml_version`, that did not
happen: run `cargo clean -p whisper-rs-sys` and build again from here.
