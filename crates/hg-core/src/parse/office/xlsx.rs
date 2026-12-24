//! Feed Calamine a stored ZIP of bounded XML parts, never the original compressed
//! entries. Stream cells to avoid allocating the rectangle implied by sparse data.
use std::borrow::Cow;
use std::io::{Cursor, Write};

use calamine::{DataRef, ExcelDateTime, Reader, Xlsx, XlsxError};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::core_props;
use super::xml_text::{XmlEvent, for_each_event, malformed};
use crate::contract::ParsedDocument;
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::zip_safe::{SafeZip, ZipLimits};

/// Cap horizontal padding tabs between sparse cells so a value in column `XFD` does not
/// exhaust the sheet text budget with thousands of tabs.
const MAX_COL_GAP_TABS: u32 = 16;

fn too_large(name: &str, what: &str) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::TooLarge,
        name,
        format!("xlsx {what} exceeds the workbook budget"),
    ))
}

fn invalid(name: &str, error: impl std::fmt::Display) -> Error {
    malformed(name, format!("This workbook is damaged: {error}"))
}

/// The shared-string table is loaded eagerly. Charge for its slots before
/// constructing the workbook, independently of the XML byte budget.
fn repack(archive: &mut SafeZip, name: &str, mut slots: u64) -> Result<Cursor<Vec<u8>>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for path in archive.names().to_vec() {
        let lower = path.to_ascii_lowercase();
        // The document properties are optional, and Calamine does not read them.
        if lower.starts_with("docprops/") || !(lower.ends_with(".xml") || lower.ends_with(".rels"))
        {
            continue;
        }
        let xml = archive.read(&path, name)?;
        if lower.ends_with("sharedstrings.xml") {
            for_each_event(&xml, name, &mut |event| {
                if matches!(
                    event,
                    XmlEvent::Start { local: "si", .. } | XmlEvent::Empty { local: "si", .. }
                ) {
                    slots = slots
                        .checked_sub(1)
                        .ok_or_else(|| too_large(name, "shared strings"))?;
                }
                Ok(true)
            })?;
        }
        writer
            .start_file(path, options)
            .map_err(|e| invalid(name, e))?;
        writer.write_all(&xml)?;
    }
    writer.finish().map_err(|e| invalid(name, e))
}

pub(super) fn parse(bytes: &[u8], limits: &ZipLimits, name: &str) -> Result<ParsedDocument> {
    let mut archive = SafeZip::open(bytes, limits.clone(), name)?;
    let title = core_props::ooxml(&mut archive, name)?.title;
    let rejected = archive.rejected_entries();
    let budget = limits.max_uncompressed_bytes;
    let package = repack(&mut archive, name, budget / size_of::<String>() as u64)?;
    // After the text: both spend the same budget, and pictures must not cost the cells.
    let images =
        crate::parse::embedded_images::extract_from_zip(&mut archive, &["xl/media/"], name);
    let embedded_images = images.len();
    drop(archive);
    let mut workbook: Xlsx<_> =
        calamine::open_workbook_from_rs(package).map_err(|e| invalid(name, e))?;
    let mut sheet_names = Vec::new();
    let mut text = String::new();
    // Cap actual visits as well as the logical grid. Neither XML dimensions
    // nor repeated references to a large shared string are trusted.
    let max_cells = budget / size_of::<DataRef>() as u64;
    let mut remaining = max_cells;
    for sheet in workbook.sheet_names() {
        let mut reader = match workbook.worksheet_cells_reader(&sheet) {
            // A chart (or legacy dialog) on its own tab holds no cells: not a sheet to
            // index, and no reason to refuse the others.
            Err(XlsxError::NotAWorksheet(kind)) if kind != "worksheet" => continue,
            reader => reader.map_err(|e| invalid(name, e))?,
        };
        let header = format!(
            "{}## Sheet \"{sheet}\"",
            if text.is_empty() { "" } else { "\n\n" }
        );
        append(&mut text, 0, &header, budget, name)?;
        let mut last = None;
        while let Some(cell) = reader.next_cell().map_err(|e| invalid(name, e))? {
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| too_large(name, "cell count"))?;
            let (row, col) = cell.get_position();
            // Skip empty cells (formatting a whole column leaves empty styled cells far out).
            let value = cell_text(cell.get_value());
            if value.is_empty() {
                continue;
            }
            let tabs = match last {
                Some((prev_row, prev_col)) if (row, col) <= (prev_row, prev_col) => {
                    return Err(invalid(name, "cells out of order"));
                }
                Some((prev_row, prev_col)) if prev_row == row => col - prev_col,
                _ => {
                    append(&mut text, 0, "\n", budget, name)?;
                    col
                }
            };
            append(&mut text, tabs.min(MAX_COL_GAP_TABS), &value, budget, name)?;
            last = Some((row, col));
        }
        sheet_names.push(sheet);
    }
    Ok(ParsedDocument {
        text,
        images,
        title,
        meta: serde_json::json!({
            "parser": "xlsx",
            "sheet_count": sheet_names.len(),
            "sheets": sheet_names,
            "embedded_images": embedded_images,
            "rejected_zip_entries": rejected,
        }),
    })
}

fn append(out: &mut String, tabs: u32, value: &str, budget: u64, name: &str) -> Result<()> {
    let needed = out.len() as u64 + u64::from(tabs) + value.len() as u64;
    if needed > budget {
        return Err(too_large(name, "sheet text"));
    }
    out.extend(std::iter::repeat_n('\t', tabs as usize));
    out.push_str(value);
    Ok(())
}

fn cell_text<'a>(cell: &'a DataRef<'_>) -> Cow<'a, str> {
    match cell {
        DataRef::Empty => "".into(),
        DataRef::String(t) | DataRef::DateTimeIso(t) | DataRef::DurationIso(t) => t.as_str().into(),
        DataRef::SharedString(t) => (*t).into(),
        DataRef::Int(v) => v.to_string().into(),
        DataRef::Float(v) => v.to_string().into(),
        DataRef::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        DataRef::DateTime(v) => date_text(v).into(),
        DataRef::Error(e) => e.to_string().into(),
    }
}

/// Excel stores a date as a number of days. Nobody searches for 46374, so this writes what
/// the cell shows, in ISO order: a date, a time or both, or a duration in hours.
fn date_text(value: &ExcelDateTime) -> String {
    /// 10000-01-01, the first day Excel cannot show.
    const END: f64 = 2_958_466.0;
    let days = value.as_f64();
    if !(0.0..END).contains(&days) {
        return days.to_string();
    }
    if value.is_duration() {
        let seconds = (days * 86_400.0).round() as u64;
        let (hours, rest) = (seconds / 3600, seconds % 3600);
        return format!("{hours}:{:02}:{:02}", rest / 60, rest % 60);
    }
    let (year, month, day, hour, minute, second, _) = value.to_ymd_hms_milli();
    let date = format!("{year}-{month:02}-{day:02}");
    let time = match second {
        0 => format!("{hour:02}:{minute:02}"),
        _ => format!("{hour:02}:{minute:02}:{second:02}"),
    };
    match (days < 1.0, days.fract() == 0.0) {
        (true, _) => time,
        (false, true) => date,
        (false, false) => format!("{date} {time}"),
    }
}
