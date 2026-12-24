---
name: hiddengems
description: A quiet grey Mac utility built around one search field, with glass controls and three colours that each mean one thing.
colors:
  surface: "#ffffff"
  ground: "#f3f3f5"
  panel: "#fbfbfc"
  fill: "#e8e8eb"
  fill-strong: "#dadade"
  line: "#dedee2"
  border: "#85858d"
  ink: "#1d1d1f"
  ink-muted: "#56565e"
  accent: "#0a63d8"
  accent-hover: "#0852b4"
  on-accent: "#ffffff"
  focus: "#5c5c65"
  record: "#c02a1e"
  record-hover: "#a32116"
  on-record: "#ffffff"
  record-ink: "#b3261a"
  mark: "#f8e7a4"
  on-mark: "#1d1d1f"
  surface-dark: "#1c1c1e"
  ground-dark: "#262628"
  panel-dark: "#2b2b2e"
  fill-dark: "#3a3a3e"
  fill-strong-dark: "#48484d"
  line-dark: "#3d3d42"
  border-dark: "#85858e"
  ink-dark: "#f2f2f4"
  ink-muted-dark: "#babac2"
  accent-dark: "#1a6fe6"
  accent-hover-dark: "#155cc0"
  focus-dark: "#b4b4bd"
  record-dark: "#cf3427"
  record-hover-dark: "#b82b1f"
  record-ink-dark: "#ff8f82"
  mark-dark: "#5e5020"
  on-mark-dark: "#fff8df"
typography:
  display:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "26px"
    fontWeight: 600
    lineHeight: "32px"
    letterSpacing: "-0.01em"
  title:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "17px"
    fontWeight: 600
    lineHeight: "22px"
  body:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: "18px"
  body-strong:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "13px"
    fontWeight: 600
    lineHeight: "18px"
  meta:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: "16px"
  label:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "11px"
    fontWeight: 500
    lineHeight: "14px"
  reading:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: "24px"
  time:
    fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, 'Segoe UI Variable', 'Segoe UI', Cantarell, 'Noto Sans', sans-serif"
    fontSize: "12px"
    fontWeight: 500
    lineHeight: "24px"
rounded:
  sm: "4px"
  md: "7px"
  lg: "10px"
  full: "999px"
spacing:
  1: "4px"
  2: "8px"
  3: "12px"
  4: "16px"
  6: "24px"
  8: "32px"
components:
  button:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    typography: "{typography.body-strong}"
    rounded: "{rounded.full}"
    padding: "0 12px"
    height: "28px"
  button-hover:
    backgroundColor: "{colors.fill-strong}"
  button-main:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.on-accent}"
    typography: "{typography.body-strong}"
    rounded: "{rounded.full}"
    padding: "0 12px"
    height: "28px"
  button-main-hover:
    backgroundColor: "{colors.accent-hover}"
  button-stop:
    backgroundColor: "{colors.record}"
    textColor: "{colors.on-record}"
    typography: "{typography.body-strong}"
    rounded: "{rounded.full}"
    padding: "0 12px"
    height: "28px"
  button-stop-hover:
    backgroundColor: "{colors.record-hover}"
  search-field:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    typography: "{typography.reading}"
    rounded: "{rounded.full}"
    padding: "0 6px 0 14px"
    height: "40px"
  search-field-home:
    padding: "0 12px 0 22px"
    height: "64px"
  pillbox:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink-muted}"
    typography: "{typography.body}"
    rounded: "{rounded.full}"
    padding: "3px"
    height: "40px"
  library-row:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.md}"
    padding: "8px 12px"
  library-row-hover:
    backgroundColor: "{colors.fill}"
  library-row-open:
    backgroundColor: "{colors.fill-strong}"
  source-number:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    height: "18px"
  marked-words:
    backgroundColor: "{colors.mark}"
    textColor: "{colors.on-mark}"
    rounded: "{rounded.sm}"
  recording-bar:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.full}"
    height: "48px"
  notice:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    rounded: "{rounded.md}"
---

# Design System: hiddengems

## Overview

**Creative North Star: "One field, then the answer"**

hiddengems is a background tool: people open it, find something, and go back to what they were doing. The window opens on a single search field in the middle of an empty page. Everything else is one step away and stays out of sight until then.

The page is plain grey and uses the system font. Three things have colour. Blue is the next action. Soft yellow marks the words you searched for. Red means a meeting is being recorded.

Light and dark follow the system until someone picks one on the settings page. The product must not have a pale blue-grey shell with an icon rail.

This file describes the app as it is built: its window, and the small search window under the menu bar item. A global shortcut is planned and does not exist yet.

**Key Characteristics:**
- Search first: one field, centred, focused when the window opens.
- One job per page. The library is its own page, not a sidebar.
- Controls are rounded glass that floats over the page. Content is flat.
- Grey structure, and three colours with one meaning each.
- The system font at Mac sizes. Nothing is bundled or downloaded.
- A running recording is always in view.

## Colors

The CSS variables in `ui/src/app.css` have the same names as the colours above. Values ending in `-dark` replace the plain ones in dark mode. A colour with no `-dark` entry is the same in both.

### Primary
- **Action Blue** (`accent`, `accent-hover`, with `on-accent` text): the one action that moves a view forward, such as Ask or getting a model. It is also the edge of the focused search field, and a source number under the pointer.

### Secondary
- **Recording Red** (`record`, `record-hover`, with `on-record` text): fills Stop and save.
- **Recording Ink** (`record-ink`): the recording dot and the running time. It is a separate colour because the fill is too dark for small marks in dark mode.

### Tertiary
- **Match Yellow** (`mark`, with `on-mark` text): behind words that match a search or support an answer.

### Neutral
- **Surface**: the source panel, and glass when transparency is turned off.
- **Ground**: the drop area.
- **Fill**: standard buttons, source numbers, notices and hovered rows.
- **Fill Strong**: the open row, hovered and pressed buttons, progress tracks, selected text.
- **Line**: hairline dividers. Never the only edge of something you can use.
- **Border**: the outline of the drop area, and of glass when transparency is turned off.
- **Ink** and **Ink Muted**: text, and supporting text such as dates, places and hints.
- **Focus**: focus rings, except on the search field.
- **Panel**: the small search window under the menu bar item. Nothing in the main window uses it.

### Named Rules
**The Three Meanings Rule.** Blue means "do this next". Yellow means "these are the words". Red means "recording now". None is used for anything else: not errors, not deleting, not badges, not selection.

**The Grey Selection Rule.** Selected and open things are a grey fill or a raised thumb. They do not take a hue.

**The Plain Trouble Rule.** Errors and warnings are an alert icon and plain words on `fill`.

## Typography

**Font:** the system font of the computer the app runs on, for everything.

### Hierarchy
- **Display** (600, 26px): the first-run heading only.
- **Title** (600, 17px): the live transcript heading, the name of the open file or meeting.
- **Reading** (400, 15px on 24px): answers, transcripts, passages and the search field, which is 17px on the home page. Answers stop at 68 characters a line.
- **Body** (400, 13px): the default.
- **Body strong** (600, 13px): names in results, button labels, the chosen filter.
- **Meta** (400, 12px): dates, places, file kinds, help lines.
- **Time** (500, 12px): transcript times and the running time.
- **Label** (500, 11px): source numbers. Nothing is smaller.

### Named Rules
**The Weight Before Size Rule.** Weight and grey level make the hierarchy. Size changes are for reading, not for emphasis.

**The Steady Numbers Rule.** Times, counters and progress use tabular figures so they do not jitter.

**The Sentence Case Rule.** Headings, buttons and labels are in sentence case.

## Layout

The window is one centred column, at most 640px wide. The controls float over the top of it and the page scrolls beneath them, fading as it goes. The window itself never scrolls.

- **Home:** the search field, 520px wide and 64px high, sits a little above the middle. Under it is one line saying what is in the library and whether text leaves the computer, then up to three earlier questions.
- **Results, answers and the live transcript:** the field moves up into the top bar, at most 440px wide and 40px high.
- **Library:** its own page, with the filter where the search field was.
- **Live transcript:** the page may be 960px wide (`--column-live`), for the notes beside the transcript. When it has less than 760px the notes go below.
- **Source panel:** a second column when something is open. 400px above 1400px wide, 360px below that.
- **Below 1180px:** the source panel lies over the page instead of taking a column. While recording it ends above the recording bar, so Stop and save stays in reach.
- **900px and below:** the side padding drops from 32px to 24px, and the microphone level shows half as many bars. The smallest window is 760 by 520px.

The top bar is 52px high: Library on the left, which becomes Search on the library page, Back on the settings page and Settings while there is nothing in the library, and Record on the right. On macOS the left button starts at 84px, clear of the window buttons.

Buttons are 28px high, 32px in the top bar and 40px for Ask on the home page. Nothing clickable is smaller than 24px, counting the invisible margin around source numbers. Spacing steps by 4px. Rows reach 12px past the text on both sides, so the hover wash has room while the text stays on the column edge.

## Elevation & Depth

There are two layers. Content is flat, separated by tone and a 1px `line`. Controls float over it as glass.

### Glass
- **Material** (`--glass`): a translucent white gradient that blurs what is behind it by 18px. It is a CSS imitation of Apple's Liquid Glass and does not bend light the way the system material does.
- **Edge** (`--glass-edge`): a bright line inside the top edge, a hairline around it and a soft shadow below.
- **Backdrop** (`--backdrop`): the page is a very slight grey gradient, so the glass has something to sit on.
- **Thumb** (`--thumb`): the raised part of the filter.
- With reduced transparency or increased contrast, glass tokens (`--glass`, `--glass-edge`, `--thumb`, `--thumb-edge`) switch on `:root` to opaque `surface`/`fill` with a `border` outline so every control and thumb inherits the solid fallback. (Note: WebKit/Safari currently applies `prefers-contrast: more` only, not `prefers-reduced-transparency`.)

### Shadow Vocabulary
- **Over the page** (`--shadow-panel`): the source panel when it covers the page in a narrow window.

### Named Rules
**The Glass Is For Controls Rule.** Glass goes on the top bar buttons, the search field, the filter and the recording bar. Never on results, answers, rows, notices or the source panel.

**The Flat Unless Covering Rule.** A surface gets a shadow only when it lies on top of other content.

## Shapes

Controls are fully rounded: buttons, the search field, the filter and the recording bar. Content keeps small corners: 4px for source numbers and marked words, 7px for rows and notices, 10px for the drop area. The recording dot is a circle, and a square when paused.

Icons are line drawings on a 20px grid, 1.6 thick with round ends, shown at 16px. They sit beside words. Close and Clear are the only ones that stand alone, and both have a spoken label.

## Components

### Search Field
- Glass, fully rounded, with a lens icon and a blue Ask button inside. The placeholder is "Search or ask a question".
- **Focus:** a 1.5px `accent` edge on the field itself, because it is focused whenever the window opens. Cmd or Ctrl K returns to it.
- Matches appear while typing, and the field moves up to the top bar. Down goes to the results, Escape clears.
- Ask goes away once the question on screen is answered, and is Stop while an answer is being written.
- **Chosen documents:** when search and answers are limited, a grey chip in front of the text names the document, or says how many there are. Its close button goes back to everything.

### Pillbox
- All, Files and Meetings on the library page, each with an icon, in equal widths so nothing moves when the choice changes.
- **Thumb:** marks the choice. Click a name, drag the thumb across, swipe with two fingers, or use the arrow keys.

### First Run
- One step at a time in the middle of the page: the search model, then the folders.
- **Folders:** Documents, Desktop and Downloads as rows with a checkbox, the name, and the place on the right in meta. None is ticked. Ticks are grey, because blue is for Add folders. Choose another folder adds a ticked row.
- Add folders is the main button and waits for a tick. Add files instead stands beside it.
- If text goes to an outside server, a line names it before anything is added.

### Library Page
- **Settings** at the top left, as quiet body text with an icon. It takes `fill` on hover. Cmd or Ctrl with the comma key opens it too.
- Add folder and Add files at the top right, then one line for each file or meeting: an icon, the name, and its kind and place or its date and length on the right. Long names end in an ellipsis.
- **Hover:** `fill`. **Open:** `fill-strong`.

### Settings Page
- One section for each choice, with a hairline between them: the name on the left in body strong, the choice on the right as quiet body text with a chevron that takes `fill` on hover.
- **Theme:** System, Light or Dark. It starts on System, follows a system change while the window is open, and the choice is remembered on this computer. The parts the system draws, such as the file picker, follow it too.
- **Answer language:** Automatic, or one language by its own name. It starts on Automatic, where the model decides, and the choice is remembered on this computer. A question that asks for a translation, an exact quote or a language wins over it.
- **Folders:** one row for each, with its name in body strong, then its place and how it is doing in meta. A folder that macOS does not allow has a link to System Settings. Stop watching asks in the row whether its documents stay.
- **Ignored:** Ignore folder and Ignore file beside the heading, one field for names such as `*.csv`, then one row for each. When documents would leave the library, a line under the field says how many and waits for Remove from library.
- **Search, Answers, Speech to text:** This computer or My own server. A server adds address, key and model, and one sentence that names the host and what is sent there. The model is a menu when the server lists its models.
- **Scanned PDFs:** under Search, one sentence on what the extra model finds, and the button that fetches it. The button goes when the model is there. Not shown where scans cannot be searched.
- **Speakers:** Tell apart, Remember voices or Off, one sentence that says what is stored, and Forget all voices when there are any.
- **Space on this computer:** one line for each downloaded model and for the library, with its size and a link to delete it or free it up. Deleting says what stops working and asks in the row.
- **Check and save** is the main button and only appears after a change. Nothing is saved until the server has answered. Problems appear in a notice under the button.
- Fields are 28px high with a 1px `border` and 7px corners on `surface`.

### Results
- An icon, the name, up to two lines of the passage that matched, and its place or date on the right. Whole words shared with the search are marked. A scanned page has no words, so it says "Scanned page 3".

### Answer
- The answer in reading text. The question stays in the search field.
- **Source number:** 18px high, straight after the words it supports and held on the same line as the last of them. A source keeps the number of its first mention. On hover the box turns `accent`.
- The sources are listed underneath in number order. Passages that matched and were not cited are folded under "more passages".

### Source Panel
- Name, date and actions over a hairline, then the text with the supporting words marked and scrolled into view. Meeting names can be edited in place.
- **Speakers of a meeting:** one line each above the text: the name, a button to listen while the voice has no name, and links to correct it. A made-up name is in regular weight and a given one in body strong. Names are edited in place.
- **Actions** are links in one row. What belongs to the file comes first (Open, Show in Finder), then Ask only about this and Translate, then removing.
- **Translate** puts the language and the button where the actions were. The translation takes the place of the text while it is written, with a line that says who translated and leads back to the original.
- **Pages not read:** a line in meta above the text names the scanned pages that search cannot find, and offers the model for scans.
- **Notes of a meeting** stand above its transcript, in a field with a 1px `border`. Completed notes follow below the field, with a line that says a model wrote them. What the person wrote is never replaced.
- It opens only when something is clicked.

### Record
- A glass button that never turns red. It is hidden while recording, when the recording bar takes over.

### Recording Bar
- Glass, 48px high and at most 680px wide, floating 12px above the bottom of the page.
- The dot, the editable meeting name, the last few seconds of the microphone, the running time, Transcript, Pause, and Stop and save.
- **Paused:** the dot is a still grey square and the time says Paused.
- **The question about voices** stands above the live transcript until it is answered, with two standard buttons. Neither is blue: it is a choice, not a next step.
- **Trouble:** the reason replaces the name. The full explanation is above the live transcript.

### Menu Bar Item
- The outline of the gem from the app icon, drawn by the system in the colour of the menu bar. A click opens the small window, a right click offers Open hiddengems and Quit. On macOS and Windows.
- **Small window:** 440 by 330px on `panel`, no title bar: a search field over a hairline, then matches as in Results, one line of text each. It is not glass, because it is content on its own window.
- Enter opens the chosen match, and Ask puts the question, both in the main window. Escape or a click elsewhere closes it.

### Buttons
- **Standard:** `fill`. **Main:** `accent`, for the next step. **Stop:** `record`, for Stop and save only.
- **Link:** body strong with a 1px underline that thickens on hover. For small actions in the source panel, notices and progress.
- **Hover:** background change over 120ms. **Focus:** a 2px ring with a 2px gap. **Disabled:** half opacity.

### Notice
- An alert icon and plain words on `fill`, with a link or a close button inside it.

### Progress
- A 4px `ink` bar on a `fill-strong` track, next to words or numbers that say what is happening.

### Motion
- The search field moves between the middle and the top bar over 180ms, and the filter thumb slides over 220ms with a slight overshoot. The source panel fades in over 120ms, and progress bars move over 200ms. The recording dot breathes over 1.6 seconds. It is the only loop, and it stops when the recording is paused.
- With reduced motion on, the dot holds still and other durations drop to 1ms.

## Do's and Don'ts

### Do:
- **Do** mark the matching words wherever a passage is shown.
- **Do** place a source number directly after the words it supports.
- **Do** keep Stop and save in reach whenever a recording is running.
- **Do** name what goes when deleting: "Delete meeting".
- **Do** say what a recording hears. It names the microphone and what the computer plays, and says when one of them is missing.
- **Do** check any new colour in both light and dark.

### Don't:
- **Don't** use blue, yellow or red for anything but their one meaning.
- **Don't** put anything on the home page that competes with the search field.
- **Don't** put glass on content, or glass on glass.
- **Don't** bundle a typeface.
- **Don't** use an icon without words, except Close and Clear.
- **Don't** call a transcript notes or a summary.
- **Don't** give it a pale blue-grey shell with an icon rail.
