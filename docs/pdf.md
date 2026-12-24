# PDFs

How a PDF becomes searchable, what is left out, and how long each step takes.

## From file to search result

| Step | What happens |
|---|---|
| 1. Check | The file must be a PDF, open without a password and be at most 1 GB. |
| 2. Read | The text of each page is taken from the file. No page is drawn, and nothing leaves the computer. |
| 3. Sort pages | A page with fewer than 32 characters, not counting spaces, counts as a scan. Its few characters are not indexed. If the text, the file and the settings are the same as last time, the work ends here. |
| 4. Cut | The text of the other pages is joined, with a blank line between pages, and cut into passages of 480 tokens. Each passage repeats the last 5 tokens of the one before it. |
| 5. Embed | The search model turns each passage into 768 numbers that stand for its meaning. |
| 6. Store | The passages, their numbers and the full text go into the index in one step. The file itself is not copied. If anything fails before that, the index keeps what it had. |

A search embeds the question with the same model and compares it with every passage. It also
looks for uncommon words and numbers from the question in the full text and in the file name.

Good to know:

- **Pages are not kept apart.** A passage can run from one page into the next, and a result does
  not say which page it is from.
- **The file name is not embedded**, and neither is the title inside the PDF. A question with
  the uncommon words or the number in a file name still finds the file. Results show the file name.
- **The index holds no copy of a PDF,** only its text and passages. Keep the file: reading it again
  needs it.
- **Layout is lost.** Columns and tables come out in the order in which the file stores them.
- **Cloud models:** with a cloud search model, step 5 sends the text of the passages to it. The PDF
  itself is not sent.

## Scanned pages

By default, scanned pages are not read. A PDF that has only such pages is reported as skipped.
If only some pages are scans, the others are indexed, and `hgem` warns once how many pages are
pictures without text. Blank pages do not count. The desktop app does not show this yet.

There are two ways to include them, and `hgem` can use both at once:

- **By what they show,** with one more model. This works in the desktop app and in `hgem`.
- **By their text,** with tesseract. Only `hgem` can do this.

Both draw the pages first, which needs nothing else: macOS does it itself, and on Windows and Linux
[hayro](https://github.com/LaurenzV/hayro) is part of the program.

### Reading the text

This needs the tesseract program and `hgem` [built with the `ocr` feature](cli.md#set-up). Then,
after step 4:

1. Each scanned page is drawn as a picture, at 150 dots per inch (`indexing.pdf_render_dpi`). If
   pdfium is installed, `hgem` with the `ocr` feature prefers it.
2. tesseract reads the text in the picture, which is never written to disk. The language is
   English unless `indexing.ocr_language` names another.
3. That text is cut into passages and embedded like any other, but each page on its own.
4. One more passage holds the file name, unless the pictures themselves are searched.

The pictures are not kept. One document can have 256 scanned pages or 512 megapixels, whichever
comes first. At 150 dots per inch that is about 235 A4 pages. The pages after that are left out
with a warning. If tesseract fails on a page, the next `hgem ingest` tries the document again.

Without tesseract or the picture model below, only the passage with the file name is added.

### Searching the pictures themselves

With [`embeddinggemma-2-vision`](cli.md#hgem-ingest-path) installed, the search model also looks at
each scanned page, and tesseract is optional. A hit then names the file and the page. Installing
it later makes the next `hgem ingest` read scanned PDFs again.

In the desktop app, get the model under Scanned PDFs in the settings. It then reads the PDFs in
your folders again by itself. PDFs that were added one by one have to be added again. If you start
something else while it reads a long scan, it stops and later begins with that file again.

It also finds drawings and screenshots by what they look like. We tested `hgem` with 68 pages of
manuals, turned into slightly tilted, noisy scans in nine PDFs, and 38 questions. Pages drawn by macOS,
hayro and pdfium gave the same results:

| Search by | Right page first, 28 questions about the text | In the first five | Right page first, 10 about a drawing or table | In the first five |
|---|---|---|---|---|
| The picture | 64% | 96% | 90% | 100% |
| Text from tesseract | 68% | 93% | 70% | 80% |
| Both | 68% | 96% | 80% | 90% |

- **Both together gain little** over the better one of them, but a page that tesseract cannot read
  still has its picture.
- **Time and memory:** about 2 s per page and up to 1.6 GB, with ONNX Runtime 1.32.0 from
  Microsoft on an M4 Max. Others [take about twice as long](benchmarks.md#search). The desktop
  app took about 7 s per page and 1.4 GB, with the ONNX Runtime 1.23.2 it comes with.
- **Names work, numbers less so.** Among 12 made-up invoices it found the right one for all 12
  customers, but only for 9 invoice numbers and 6 amounts. Tesseract's text found 9 and 10.
- **Among text files:** a question scores about 0.04 lower with a picture of a text than with the
  text itself, so search adds 0.04 for pictures when it sorts the hits. The score it shows stays
  as it is. When one scan stands among text files on the same subject, it is first for 43% of the
  questions about the text and in the first five for 96%. Without the 0.04 it was 18% and 71%.
  In a second test with other manuals, letters and notes, where any page could be a scan, `hgem` put
  the right scan first for 77% of the questions instead of 60%, and the right text file for 87%
  instead of 89%.
- **Short, vague questions prefer text.** "chart" finds pages that write about charts before a
  scanned chart. "Bar chart that rises over the years" finds the chart.
- **Answers need tesseract.** The answer model gets text, and a picture has none.
- **Not tested:** pages from a real scanner, handwriting, and languages other than English. On
  Windows and Linux, only the drawing was tested, and that only on Linux.

## Protected and damaged files

- **Opens without a password:** it is read, also if it restricts printing or copying.
- **Needs a password:** it is refused with that reason.
- **One bad page:** the text before the problem is kept and a warning names the page.
- **Files made to do harm:** a small PDF can unpack to many gigabytes or refer to itself without
  end. Limits on size, nesting and repetition stop these files or pages.

## Speed

Measured on 2026-12-22 on the [computer in benchmarks.md](benchmarks.md), with release builds.

### Reading and cutting

The bash manuals that come with macOS (`/usr/share/doc/bash`), median of 9 runs on one core:

| File | Size | Pages | Scans | Reading | Cutting | Passages |
|---|---|---|---|---|---|---|
| article.pdf | 131 KB | 11 | 0 | 6 ms | 17 ms | 20 |
| rose94.pdf | 150 KB | 13 | 0 | 8 ms | 19 ms | 23 |
| builtins.pdf | 228 KB | 17 | 0 | 51 ms | 22 ms | 34 |
| bash.pdf | 592 KB | 65 | 1 | 137 ms | 95 ms | 113 |
| bashref.pdf | 539 KB | 158 | 8 | 198 ms | 155 ms | 210 |

"Scans" counts pages with fewer than 32 characters. Here they are empty or nearly empty pages.

### Embedding

This is nearly all of the time. It depends on the number of passages, not on the size of the file:

| Runtime | One passage | bash.pdf, 113 passages | bashref.pdf, 210 passages |
|---|---|---|---|
| Core ML, desktop app | 33 to 35 ms | 3.8 s | 7.0 s |
| ONNX Runtime 1.32.0 from Microsoft, 2 processor threads | 0.13 to 0.15 s | 15 s | 32 s |
| ONNX Runtime 1.23.2, the same | 0.8 s | about 90 s | about 170 s |
| ONNX Runtime 1.32.0 from Homebrew, the same | 0.9 s | 99 s | about 190 s |

The build from Microsoft is faster because it uses the matrix unit of the M4
([more](benchmarks.md#search)). "About" is calculated from builtins.pdf, which was measured twice with each version. The 99 s
are one run with other programs open. The times include reading, cutting and storing, but no
pauses.

- **Pauses:** after every 4 batches of up to 32 passages, indexing rests for 2.5 s to keep the
  computer cool. That makes bash.pdf 6.4 s and bashref.pdf 9.6 s with Core ML.
  `indexing.batches_before_cooldown` and `indexing.cooldown_ms` change it.
- **First PDF in a new or updated app:** Core ML first needs about 25 s to get ready for passages,
  longer on a busy computer. ONNX Runtime 1.23.2 does the work meanwhile, so bash.pdf took 22 s in
  place of 3.8 s. The next one was as fast as usual.
- **Memory:** 850 to 900 MB for `hgem` with ONNX Runtime.
- **Index size:** builtins.pdf added 0.5 MB and bash.pdf 1.6 MB, about two to three times the size
  of the file.

### Many files

All 2,839 files on one Mac whose name ends in `.pdf`. Most are pictures and icons that belong to
apps, so this says more about odd files than about typical documents:

| | |
|---|---|
| Not a PDF, whatever the name says | 9 |
| Opened | 2,830 files, 13,016 pages |
| With text | 515 files, 6,205 pages |
| Speed for those with text | 354 to 381 pages per second, on one core |
| One page | 2.6 ms (median) |
| Slowest file | about 3 s |
| Time for all files | 18 to 19 s |
| Memory, at most | 165 MB |

## Reliability

Checked on 2026-12-22, when protected PDFs were added:

| Test | Result |
|---|---|
| The same 2,839 files, compared with the version before | The text of every file that could be read before is the same. 22 more files open. |
| 160 PDFs, encrypted with qpdf in five ways | The text is the same as in the originals |
| 6,000 randomly damaged PDFs | No crash and no hang, 68 MB of memory at most |

**Not measured:** how correct the extracted text is, Linux and Windows.

## Measure it yourself

Reading and cutting, with your own files or folders. It needs no model:

```bash
PDFS=/usr/share/doc/bash cargo test --release -p hiddengems-core --test real_pdf_benchmark -- --ignored --nocapture
```

Everything, into a temporary index, on macOS with the search model installed:

```bash
time HG_DATA_DIR=$(mktemp -d) HG_MODELS_DIR="$HOME/Library/Application Support/hiddengems/models" hgem ingest /usr/share/doc/bash/builtins.pdf
```

Close busy programs first.
