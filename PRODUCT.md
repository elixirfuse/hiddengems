# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

(Tauri desktop shell. The interface is one web frontend that ships inside a native window; it is not a per-OS native design language.)

## Stack

Svelte 5 + Vite + TypeScript, inside Tauri 2 (`src-tauri/`). Chosen by the user. No component library.

## Users

People who sit in meetings and keep a pile of documents, and who want to find or ask about either without uploading them. They open the app mid-task and have not read any instructions.

(Inferred from the request and the repository. No user research exists.)

## Product Purpose

Ask one question and get an answer drawn from your own files and your own meetings, with the passage it came from, on your own computer. Success is a new user getting a useful answer in their first sitting without help.

## Positioning

One question reaches both what you wrote down and what was said out loud. DigUp searches files and has no meetings. Google AI Edge Foresight has both, but splits them across Meetings, Ask, Sources and Stats tabs.

## Operating Context

- Asking is the first job. Recording a meeting is one click away and supports it.
- Used beside other windows, often during or right after a call.
- First run needs an embedding model download before anything can be searched, and a language model before anything can be answered.

## Capabilities and Constraints

- macOS 13.4 and later first; Windows and Linux follow. No Mac-only assumptions in the frontend.
- Local by default. No network call at index time unless an API provider is configured.
- Built in the Rust core: ingest, search, streamed cited answers, model download, stats, microphone capture, system sound capture (macOS 14.2 and later), live transcription, who spoke, crash-safe sessions, folders that are followed while the app is open, finding scanned PDF pages and pictures by what they show, answers from chosen documents only, translation, notes on meetings and completing them from the transcript, search from the menu bar.
- Only in `hgem` and the library so far: summaries of meetings, and transcribing an audio file.
- Not available to users yet: a global shortcut, calendar import.
- Speakers are "You", "Speaker 1", "Speaker 2" and so on, until the user names them.
- The interface must never present an unbuilt capability as working.

## Brand Commitments

- Name: hiddengems. CLI: `hgem`.
- Must not have a pale blue-grey shell with an icon rail.
- Simple, unique, quick to understand, fast. The user's words: "simple and easy", "jump in quickly".

## Evidence on Hand

- The app icon is in `assets/artwork/`, measured timings are in `docs/benchmarks.md`. No screenshots or testimonials exist. Do not fabricate any.
- `tests/golden/about_doc.txt` is a text about hiddengems, written for the tests. Any other demonstration data must be labelled as sample data.

## Product Principles

1. One place to start. Files and meetings are never separate destinations for a question.
2. Show the passage. Every answer leads back to the words it came from.
3. Say what is true about privacy: name when something would leave the computer.
4. Waiting is explained. Downloads and indexing show what is happening and what already works.
5. Unbuilt is absent or labelled, never simulated.

## Accessibility & Inclusion

No product-specific requirement was stated. Working floor: full keyboard use, visible focus, WCAG AA contrast, reduced motion respected, light and dark.
