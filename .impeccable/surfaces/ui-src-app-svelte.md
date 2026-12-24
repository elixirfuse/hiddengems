---
version: 1
slug: "ui-src-app-svelte"
primary_target: "ui/src/App.svelte"
related_targets: []
---

# Main window

Mode: Operate. One window, one route. Audience: someone mid-task with files and meetings who has read no instructions. Job: ask, and check the answer against its source. Constraints: PRODUCT.md, macOS 13 WebKit and later, no system audio capture yet.

## Direction contract

THESIS: Every file and meeting has one colour tab, and that tab follows it from the shelf into every sentence it supports. Refuses the tabbed dashboard and the centred chat column.

OWN-WORLD: Deep green enamel shelf, cool off-white work area, white passage sheet. Two-colour end tabs with a white two-letter label. Eight tab colours that appear nowhere else. Atkinson Hyperlegible Next throughout, drawn so letters are not confused, which is the job of a filing label.

STORY: The visitor types a question, sees matching passages at once, presses Return for an answer, and clicks a tab to read the words behind a sentence.

FIRST VIEWPORT: Shelf 320px left with All / Files / Meetings and tabbed rows. Ask field across the top of the centre with Record beside it. Answer under it. Passage sheet 400px right with a full-height tab band on its left edge. Primary action: the ask field, focused on open.

SIGNATURE: Pointing at a citation lights the matching shelf row, and opening it slides the passage sheet out from under that tab. Only the row that changed moves.

FORM: End-Tab Shelf, position 5 of 7, seed:6c52440c925002f5

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

## Decisions

- Chosen sketch: `.impeccable/mocks/decision/assigned.html`. Code-led.
- Files and meetings share one list and one question.
- Recording states plainly that it hears this computer's microphone only.
