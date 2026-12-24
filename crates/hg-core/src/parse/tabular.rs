//! CSV and TSV parser (IDX-12). One line per row with cells
//! tab-joined (the same layout the xlsx/ods sheet blocks use, so spreadsheet content
//! indexes uniformly), quoting handled by the `csv` crate, header row KEPT as the
//! first line (it is document text — column names like `quarter,budget` are exactly
//! what a query aims at; no header-inference heuristics). Rows of unequal length are
//! tolerated (`flexible`), and semicolons separate cells where the first row says so; short rows simply produce shorter lines. Binary data refuses
//! as `Unsupported`, never a panic. Expansion is bounded by
//! construction: the output is at most the input plus separator bytes.

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseErrorKind, Result};

/// The (mime, ext) keys [`CsvParser`] registers with the registry.
pub const KEYS: [(&str, &str); 3] = [
    ("text/csv", "csv"),
    ("application/csv", "csv"),
    ("text/tab-separated-values", "tsv"),
];

/// Claims csv and tsv.
#[derive(Debug, Default)]
pub struct CsvParser;

impl Parser for CsvParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        ext == "csv"
            || ext == "tsv"
            || mime == "text/tab-separated-values"
            || mime == "text/csv"
            || mime == "application/csv"
            || mime == "text/comma-separated-values"
            || mime == "text/x-csv"
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        // Excel saves csv in the Windows code page or in UTF-16, depending on the menu item.
        let text = super::decode::text(bytes, name)?;
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .has_headers(false)
            .delimiter(match super::ParserRegistry::extension_of(name).as_str() {
                "tsv" => b'\t',
                _ => delimiter(&text),
            })
            .from_reader(text.as_bytes());
        let mut lines: Vec<String> = Vec::new();
        let mut columns = 0usize;
        for record in reader.records() {
            let record = record.map_err(|error| {
                Error::Parse(crate::error::ParseError::new(
                    ParseErrorKind::Malformed,
                    name,
                    format!("csv parse failed: {error}"),
                ))
            })?;
            columns = columns.max(record.len());
            let line = record
                .iter()
                .map(|cell| cell.trim_end())
                .collect::<Vec<_>>()
                .join("\t")
                .trim_end()
                .to_owned();
            if !line.is_empty() {
                lines.push(line);
            }
        }
        let text = lines.join("\n");
        Ok(ParsedDocument {
            text,
            images: Vec::new(),
            title: None,
            meta: serde_json::json!({
                "parser": "csv",
                "rows": lines.len(),
                "columns": columns,
                "header_row_kept": !lines.is_empty(),
            }),
        })
    }
}

/// `;` when the first row has more of them than commas, outside quotes. Excel writes them
/// wherever the comma is the decimal sign.
fn delimiter(text: &str) -> u8 {
    let (mut commas, mut semicolons, mut quoted) = (0, 0, false);
    for byte in text.trim_start().bytes() {
        match byte {
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'\n' | b'\r' => break,
            b',' => commas += 1,
            b';' => semicolons += 1,
            _ => {}
        }
    }
    if semicolons > commas { b';' } else { b',' }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, CsvParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::error::Error;

    fn kind_of(error: &Error) -> ParseErrorKind {
        match error {
            Error::Parse(parse) => parse.kind,
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    #[test]
    fn rows_become_tab_joined_lines_with_the_header_kept() {
        let csv = "quarter,item,cost\nQ1,infra,1200\nQ2,\"migration, phase 2\",800\n";
        let parsed = CsvParser.parse(csv.as_bytes(), "budget.csv").unwrap();
        assert_eq!(
            parsed.text,
            "quarter\titem\tcost\nQ1\tinfra\t1200\nQ2\tmigration, phase 2\t800"
        );
        assert_eq!(parsed.title, None);
        assert_eq!(parsed.meta["parser"], "csv");
        assert_eq!(parsed.meta["rows"], 3);
        assert_eq!(parsed.meta["columns"], 3);
        assert_eq!(parsed.meta["header_row_kept"], true);
    }

    #[test]
    fn a_tsv_keeps_its_commas_and_a_quoted_tab_is_not_a_new_cell() {
        let tsv = "bird\tseen\nheron\tcanal, lock; weir\n\"grey\tgoose\"\tpond\n";
        let parsed = CsvParser.parse(tsv.as_bytes(), "birds.TSV").unwrap();
        assert_eq!(
            parsed.text,
            "bird\tseen\nheron\tcanal, lock; weir\ngrey\tgoose\tpond"
        );
        assert_eq!(parsed.meta["columns"], 2);
        assert!(CsvParser.supports("text/tab-separated-values", "tsv"));
    }

    #[test]
    fn flexible_rows_and_empty_cells_are_tolerated() {
        let csv = "a,b\nshort\n1,,3\n";
        let parsed = CsvParser.parse(csv.as_bytes(), "ragged.csv").unwrap();
        assert_eq!(parsed.text, "a\tb\nshort\n1\t\t3");
        assert_eq!(parsed.meta["columns"], 3);
    }

    #[test]
    fn binary_data_is_refused_and_an_open_quote_is_not() {
        let error = CsvParser.parse(b"a,b\n\0\0\x01\0", "a.csv").unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
        // The csv crate lets an unterminated quote run to the end of the file.
        let parsed = CsvParser.parse(b"a,b\n\"open,", "a.csv").unwrap();
        assert_eq!(parsed.text, "a\tb\nopen,");
    }

    #[test]
    fn claims_csv_by_mime_or_extension() {
        assert!(CsvParser.supports("text/csv", "csv"));
        assert!(CsvParser.supports("application/csv", "CSV"));
        assert!(CsvParser.supports("text/comma-separated-values", "csv"));
        assert!(CsvParser.supports("application/octet-stream", "csv"));
        assert!(!CsvParser.supports("text/plain", "txt"));
        assert!(!CsvParser.supports("application/json", "json"));

        let mut registry = crate::parse::ParserRegistry::new();
        register(&mut registry);
        for (mime, ext) in KEYS {
            assert!(
                registry.find(mime, ext).is_some(),
                "no parser for ({mime}, {ext})"
            );
        }
    }
}
