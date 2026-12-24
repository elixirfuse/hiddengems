//! ODF extraction (IDX-12): odt/odp text paragraphs and ods spreadsheet tables, all
//! from `content.xml`, with titles from `meta.xml`. A spreadsheet can repeat a cell millions
//! of times in a few bytes, so its expanded text is capped, and a presentation without slides
//! is refused. Text documents take the content of text:p / text:h;
//! spreadsheets walk `table:table` -> `table:table-row` -> `table:table-cell` and emit
//! one `## Sheet "<name>"` block per sheet (`sheet_count` is its meta key), rows tab-joined
//! like the xlsx path.

use super::core_props;
use super::paragraphs::{ParagraphPlan, extract_paragraphs};
use super::xml_text::{XmlEvent, for_each_event};
use crate::contract::ParsedDocument;
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::zip_safe::{SafeZip, ZipLimits};

const CONTENT_XML: &str = "content.xml";

/// ODF carries its text inline (no run elements), so all character content of a
/// paragraph or heading counts; outside of them it is metadata and style strings
/// (`number:text`). Deleted text and comments hold paragraphs of their own.
const TEXT_PLAN: ParagraphPlan = ParagraphPlan {
    paragraph_ends: &["p", "h"],
    text_within: &["p", "h"],
    breaks: &["tab", "line-break", "s"],
    skip: &["tracked-changes", "annotation"],
};

/// The column-position bound for `table:number-columns-repeated` (review finding 8):
/// repeated placeholders advance the row's column cursor at most this far — the
/// ODF/SpreadsheetML maximum column count. Real full-width sheets repeat empty
/// trailing cells tens of thousands of times; honoring that literally would allocate
/// a placeholder per phantom column, so positions clamp here (documented; content
/// cells are additionally bounded by the byte projection below).
const MAX_COLUMNS: usize = 16_384;

/// Parses odt / odp (both are `content.xml` paragraph documents; `odp` additionally
/// requires at least one `draw:page`).
pub(super) fn parse_text(archive: &mut SafeZip, name: &str, kind: &str) -> Result<ParsedDocument> {
    if !archive.contains(CONTENT_XML) {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not an ODF package (no `content.xml` entry)",
        )));
    }
    let xml = archive.read(CONTENT_XML, name)?;
    let slides = if kind == "odp" {
        Some(count_draw_pages(&xml, name)?)
    } else {
        None
    };
    if slides == Some(0) {
        return Err(Error::Parse(ParseError::malformed(
            name,
            "This presentation has no slides.",
        )));
    }
    let paragraphs = extract_paragraphs(&xml, &TEXT_PLAN, name)?;
    let props = core_props::odf(archive, name)?;
    let images = crate::parse::embedded_images::extract_from_zip(archive, &["pictures/"], name);
    let mut meta = serde_json::json!({
        "parser": kind,
        "paragraphs": paragraphs.len(),
        "embedded_images": images.len(),
        "creator": props.creator,
        "rejected_zip_entries": archive.rejected_entries(),
    });
    if let Some(slides) = slides {
        meta["slides"] = serde_json::json!(slides);
    }
    Ok(ParsedDocument {
        text: paragraphs.join("\n"),
        images,
        title: props.title,
        meta,
    })
}

/// How many `draw:page` elements the presentation declares (presence check for odp).
fn count_draw_pages(xml: &[u8], name: &str) -> Result<usize> {
    let mut pages = 0usize;
    for_each_event(xml, name, &mut |event| {
        if let XmlEvent::Start { local, .. } = event
            && local == "page"
        {
            pages += 1;
        }
        Ok(true)
    })?;
    Ok(pages)
}

/// One accumulated sheet: its declared name, the row texts, and (once its `table`
/// element closes) the rendered `## Sheet "<name>"` block.
struct Sheet {
    name: String,
    rows: Vec<String>,
    /// Bytes held in `rows`, so the cap binds while rows pile up, not only at the end.
    bytes: u64,
    text: Option<String>,
}

impl Sheet {
    /// Renders and caps this sheet (`## Sheet "<name>"` header + tab-joined rows).
    fn render(&mut self, cap: u64, input: &str) -> Result<()> {
        let text = Self::layout(&self.name, &self.rows);
        check_size(text.len() as u64, cap, input)?;
        self.rows = Vec::new(); // rendered; drop the row memory
        self.text = Some(text);
        Ok(())
    }

    /// `## Sheet "<name>"` plus one line per row (header only when there are no rows).
    fn layout(name: &str, rows: &[String]) -> String {
        if rows.is_empty() {
            return format!("## Sheet \"{name}\"");
        }
        format!("## Sheet \"{name}\"\n{}", rows.join("\n"))
    }

    /// The final block: the rendered text, or an on-the-fly render for a sheet whose
    /// `table` element never closed (truncated content.xml still yields its rows).
    fn block(&self) -> String {
        self.text
            .clone()
            .unwrap_or_else(|| Self::layout(&self.name, &self.rows))
    }
}

/// Parses ods: one `## Sheet "<name>"` block per table, rows tab-joined.
///
/// Cell positions are preserved (review finding 8): interior blanks become empty
/// placeholders (a row `A, blank, C` renders `A<TAB><TAB>C`), self-closing
/// `<table:table-cell/>` counts as one blank, and `table:number-columns-repeated` is
/// honored for content and blanks alike. Repetition is bounded two ways, both enforced
/// BEFORE anything is cloned: the projected bytes of the row's CONTENT cells must fit
/// the sheet cap (a hostile 4-billion repeat of a non-empty cell refuses as `TooLarge`
/// instead of silently clamping or exploding), and a row holds at most [`MAX_COLUMNS`]
/// positions in total (the format's own column bound, which bounds repeated blanks).
/// Rows are then counted against the sheet cap and the document's total budget as they
/// are kept, because many small rows or sheets expand just as far as one large one.
/// Trailing blank placeholders never render (real writers pad rows with them).
pub(super) fn parse_sheet(
    archive: &mut SafeZip,
    limits: &ZipLimits,
    name: &str,
) -> Result<ParsedDocument> {
    if !archive.contains(CONTENT_XML) {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not an ODF package (no `content.xml` entry)",
        )));
    }
    let xml = archive.read(CONTENT_XML, name)?;
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut row = Row::default();
    let mut document_bytes = 0u64;
    let mut cell = String::new();
    let mut in_cell = false;
    let mut paragraphs = 0usize; // open text:p / text:h elements
    let mut skipping = 0usize; // open elements of the subtree being skipped
    let mut repeats = 1usize;

    for_each_event(&xml, name, &mut |event| {
        match event {
            XmlEvent::Start { .. } if skipping > 0 => skipping += 1,
            XmlEvent::End { .. } if skipping > 0 => skipping -= 1,
            _ if skipping > 0 => {}
            XmlEvent::Start { local, .. } if TEXT_PLAN.skip.contains(&local) => skipping = 1,
            // A row is one line, so paragraphs and breaks inside a cell are spaces.
            XmlEvent::Start { local, .. } | XmlEvent::Empty { local, .. }
                if in_cell && TEXT_PLAN.breaks.contains(&local) =>
            {
                cell.push(' ');
            }
            XmlEvent::Start { local, attrs } => match local {
                "p" | "h" => {
                    paragraphs += 1;
                    if !cell.is_empty() && !cell.ends_with(' ') {
                        cell.push(' ');
                    }
                }
                "table" => {
                    let index = sheets.len() + 1;
                    sheets.push(Sheet {
                        name: attrs
                            .iter()
                            .find(|(key, _)| key == "name")
                            .map(|(_, value)| value.clone())
                            .unwrap_or_else(|| format!("Sheet{index}")),
                        rows: Vec::new(),
                        bytes: 0,
                        text: None,
                    });
                }
                "table-cell" | "covered-table-cell" => {
                    cell.clear();
                    in_cell = true;
                    repeats = repeats_of(&attrs);
                }
                _ => {}
            },
            XmlEvent::Empty {
                local: "table-cell" | "covered-table-cell",
                attrs,
            } => {
                // Self-closing cell: open and close in one event, always blank.
                repeats = repeats_of(&attrs);
                row.push("", repeats, limits.max_entry_bytes, name)?;
            }
            XmlEvent::Empty {
                local: "table",
                attrs,
            } => {
                // Self-closing table: open and close in one event.
                let index = sheets.len() + 1;
                sheets.push(Sheet {
                    name: attrs
                        .iter()
                        .find(|(key, _)| key == "name")
                        .map(|(_, value)| value.clone())
                        .unwrap_or_else(|| format!("Sheet{index}")),
                    rows: Vec::new(),
                    bytes: 0,
                    text: None,
                });
                if let Some(sheet) = sheets.last_mut() {
                    sheet.render(limits.max_entry_bytes, name)?;
                }
            }
            XmlEvent::End { local } => match local {
                "p" | "h" => paragraphs -= 1,
                "table-cell" | "covered-table-cell" => {
                    in_cell = false;
                    row.push(cell.trim(), repeats, limits.max_entry_bytes, name)?;
                }
                "table-row" => {
                    // Keep the row when at least one column carries text. Trailing blanks
                    // (writer padding) were never written.
                    let row = std::mem::take(&mut row).text;
                    if !row.is_empty()
                        && let Some(sheet) = sheets.last_mut()
                    {
                        let row_bytes = row.len() as u64 + 1; // and its line break
                        sheet.bytes += row_bytes;
                        document_bytes += row_bytes;
                        check_size(sheet.bytes, limits.max_entry_bytes, name)?;
                        check_size(document_bytes, limits.max_uncompressed_bytes, name)?;
                        sheet.rows.push(row);
                    }
                }
                "table" => {
                    if let Some(sheet) = sheets.last_mut() {
                        sheet.render(limits.max_entry_bytes, name)?;
                    }
                }
                _ => {}
            },
            XmlEvent::Text(piece) if in_cell && paragraphs > 0 => {
                cell.push_str(&piece);
            }
            _ => {}
        }
        Ok(true)
    })?;

    let sheet_count = sheets.len();
    let sheet_names: Vec<String> = sheets.iter().map(|sheet| sheet.name.clone()).collect();
    let text = sheets
        .iter()
        .map(Sheet::block)
        .collect::<Vec<_>>()
        .join("\n\n");
    let props = core_props::odf(archive, name)?;
    let images = crate::parse::embedded_images::extract_from_zip(archive, &["pictures/"], name);
    let embedded_images = images.len();
    Ok(ParsedDocument {
        text,
        images,
        title: props.title,
        meta: serde_json::json!({
            "parser": "ods",
            "sheet_count": sheet_count,
            "sheets": sheet_names,
            "embedded_images": embedded_images,
            "creator": props.creator,
            "rejected_zip_entries": archive.rejected_entries(),
        }),
    })
}

/// The raw `table:number-columns-repeated` value of a cell (1 when absent or
/// unparseable). Never clamped here: bounds are enforced at push time, BEFORE any
/// repetition happens.
fn repeats_of(attrs: &[(String, String)]) -> usize {
    attrs
        .iter()
        .find(|(key, _)| key == "number-columns-repeated")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(1)
}

/// Refuses expanded text over `cap` bytes.
fn check_size(bytes: u64, cap: u64, input: &str) -> Result<()> {
    if bytes <= cap {
        return Ok(());
    }
    Err(Error::Parse(ParseError::new(
        ParseErrorKind::TooLarge,
        input,
        format!("The text of this spreadsheet is over the limit of {cap} bytes ({bytes})"),
    )))
}

/// One row while it is read. Blank positions are only counted until content follows them:
/// writers pad every row with blanks up to the last column.
#[derive(Default)]
struct Row {
    text: String,
    /// Column positions so far, at most [`MAX_COLUMNS`].
    columns: usize,
    /// Column separators already in `text`.
    separators: usize,
    /// Bytes of cell content, before the column bound.
    content_bytes: u64,
}

impl Row {
    /// Adds a cell `repeats` times. The byte cap binds BEFORE anything is copied, so a
    /// hostile repeat refuses (`TooLarge`) instead of materializing gigabytes.
    fn push(&mut self, content: &str, repeats: usize, cap: u64, name: &str) -> Result<()> {
        let projected = (repeats as u64).saturating_mul(content.len() as u64);
        self.content_bytes = self.content_bytes.saturating_add(projected);
        check_size(self.content_bytes, cap, name)?;
        let end = self.columns + repeats.min(MAX_COLUMNS - self.columns);
        if !content.is_empty() {
            for column in self.columns..end {
                while self.separators < column {
                    self.text.push('\t');
                    self.separators += 1;
                }
                self.text.push_str(content);
            }
        }
        self.columns = end;
        Ok(())
    }
}
