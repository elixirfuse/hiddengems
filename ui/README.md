# Interface

The page inside the desktop app: Svelte 5, Vite and TypeScript. The Rust side is in
`../src-tauri`. What it should look like and why is in [DESIGN.md](../DESIGN.md); who it
is for is in [PRODUCT.md](../PRODUCT.md).

```bash
npm install
npm run dev      # http://localhost:5183, sample data in a plain browser
npm run check    # types and Svelte warnings
npm test
npm run build
```

`?state=` shows a situation without having to cause it: `first`, `empty`, `plain`, `speakers`,
`noanswers`, `cloud`, `othermodel`, `recording`, `quiet`, `mic-only`, `blocked`, `gone`,
`unwritten`, `folders`, `denied`, `broken`. `?quick` shows the small window of the menu bar item.

## Where things are

| File | Holds |
|---|---|
| `src/app.css` | Colours, sizes, glass, buttons. Same names as in DESIGN.md |
| `src/App.svelte` | The window: page, source panel, home page, drop area |
| `src/lib/store.svelte.ts` | All state and every action. Components only draw it |
| `src/lib/folders.svelte.ts` | The folders the library follows. `FolderChoice.svelte` offers them at the start, `FolderSettings.svelte` manages them, `FolderWork.svelte` is the line that says what is being read, `Ignored.svelte` lists what stays out |
| `src/lib/backend.ts` | The commands the Rust side offers, and their types |
| `src/lib/session.ts` | The questions and answers that survive a reload |
| `src/lib/translation.svelte.ts` | The translation of the open document |
| `src/lib/meeting-notes.svelte.ts` | Notes on a meeting. `Notes.svelte` is the field, during a meeting and in the panel |
| `src/Quick.svelte`, `src/lib/quick.svelte.ts` | The small window under the menu bar item |
| `src/lib/theme.svelte.ts` | System, Light or Dark |
| `src/lib/language.svelte.ts` | The language of answers, and which questions decide it themselves |
| `src/lib/Ask.svelte` | Everything that floats over the page: search field, Library, Record, filter |
| `src/lib/Settings.svelte` | Theme, answer language, folders, what is ignored, one `ModelPlace.svelte` each for search, answers and speech, `Scans.svelte` for scanned PDFs, `Remembering.svelte` for the speakers, and `Space.svelte` for the size of models and library |
| `src/lib/Speakers.svelte` | Who spoke in the open meeting: name, listen, correct, forget |
| `src/dev/sample.ts` | Sample data. Dropped from release builds |

## Gotchas

### Theme

- `app.css` draws dark from `data-theme="dark"` on the root, not from a media query, because
  the choice can differ from the system. `theme.svelte.ts` is the only place that sets it.
- `light-dark()` would be shorter but needs Safari 17.5. The oldest webview supported is
  Safari 16 (macOS 13).
- `setTheme` on a Tauri window also changes what `prefers-color-scheme` reports inside the
  page. On macOS and Linux it applies to the whole app. So after choosing Light, the page
  believes the *system* is light until `setTheme(null)` has finished. Draw again after the
  promise resolves. Drawing only before it, and trusting the media query's `change` event
  for the rest, left the page light on a dark Mac.
- `setTheme` needs `core:window:allow-set-theme` in `src-tauri/capabilities/default.json`.
  It is not part of `core:window:default`, and without it the call only rejects.
- The choice is in `localStorage`, which belongs to the page's address. The dev server and
  a release build therefore remember separate choices.

### Glass and layout

- Floating controls must stay outside `.page`. It has a mask that fades content near the top,
  and a control inside it is faded too. That is why the filter is in `Ask.svelte`, away
  from the list it filters, and its value is in the store.
- Glass is see-through, so check text contrast against the mixed colour, not against the token.
  Dark `ink-muted` falls to 4.4:1 at the very top edge of dark glass, so keep text
  away from that edge.
- Glass needs its fallback for reduced transparency and increased contrast. Use the `.glass`
  class instead of copying its rules.
- macOS draws its window buttons over the page. The left button starts at 84px there, set by
  `data-platform="mac"`.
- Library rows use `content-visibility`, which clips anything outside the row. Focus rings
  there need a negative offset.

### Pillbox

- Columns have a fixed width. The chosen label is bold, so sizing by content made the
  whole control jump.
- Svelte attaches `onwheel` as a passive listener, which cannot stop the page scrolling. The
  swipe handler is added with `{@attach}` and `passive: false`.
- A drag ends with a click on whatever is under the pointer. It is cancelled in the
  capture phase.
- After a swipe, focus moves to the new choice. Otherwise the arrow keys go on from the old one.

### Settings

- API keys only go from the page to Rust, never back. The page learns that there is one, not
  what it is.
- The fields in `ModelPlace.svelte` are writable `$derived` values: they follow what is saved
  until someone types. Saving one part must not replace the others in `store.settings`, or
  it clears what is typed there.

### Folders

- Add folder follows the folder from then on. A folder dropped on the window is read once, like Add files.
- Nothing is ticked at the start, and nothing may open a folder before someone adds it: the first
  look inside makes macOS ask for permission.
- Listing a large library takes time, so while folders are read it is listed every two seconds at
  most, and less often when it is slow.
- Pictures inside a followed folder are read. The system's Pictures folder is not among the
  suggestions.

### Answer language

- The model needs the language by name. Told to use "the language of the question", Gemma 3 4B
  often takes the language of the files.
- A named language wins over the question, so `decidesItself` leaves it out for translations,
  exact quotes and "answer in Spanish". A wrong match only means Automatic for that question.
- No default from the system: someone with an English Mac who asks in German wants German.
- No regular expression with a lookbehind. Before Safari 16.4 it is a syntax error that stops
  the whole page.

### Words

- Recording hears the microphone and, with macOS 14.2 or newer, what the computer plays. Say what it
  hears right now: `recording.system` is `on`, `quiet` or `off`. Never promise a call when it is not `on`.
- Never show an unbuilt feature as working. The global shortcut does not exist yet.

### Reload

- Questions and answers are in `sessionStorage`, so a reload keeps them and quitting the app does not.
- Rust goes on working while the page reloads, and its events are lost meanwhile. So the page asks for
  `work` when it starts, and every half second while something runs. A command that takes long has to
  appear there.
- An answer that was being written at the reload is stopped. The question stays, to be asked again.

### Small window

- It is made for each click and closed when it loses the focus. It has a store of its own and hands
  what was chosen to the main window through `handOver`.
- `main.ts` chooses what to draw by the label of the window.

## Testing in the real app

The browser preview is Chromium with sample data. It cannot show window theming, the file
picker, permissions, drag and drop from Finder, or WebKit differences. The theme bug above
only appeared in the real app.

- **Use a throwaway library.** Set `HG_DATA_DIR` to an empty folder and point
  `HG_MODELS_DIR` at the real models, so nothing is downloaded again. Even `hgem status` creates a
  database where it looks.
- **One dev server.** The port is fixed at 5183, so `cargo tauri dev` cannot start its own
  while `npm run dev` is running.
- **A debug build loads the dev server**, not `dist`. Keep `npm run dev` running for it.
- **`target/debug/hiddengems` has no bundle ID.** macOS and screen control tools cannot
  identify it. Put the binary in an `.app` with the real `Info.plist`, sign it with
  `codesign --force -s -`, and start it with `open -n --env NAME=value`.
- **Behind a locked screen the page is `hidden`.** Do not rely on rendering or on events
  tied to it arriving on time.
- **The content security policy applies to release builds, not to the dev server.** Something
  that loads in development, such as a request to another address, can be blocked in a release.
- Controls fade over 120ms. Wait before taking a screenshot, or colours look wrong.

## Changing the design

Change `src/app.css` and DESIGN.md together. `.impeccable/design.json` is generated from them
by the impeccable documenter, so do not edit it by hand. Check any new colour in light and
dark, and with increased contrast.
