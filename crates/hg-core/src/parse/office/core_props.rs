//! Document metadata (title/creator) for the office packages (IDX-12): OOXML's
//! `docProps/core.xml` (docx/pptx/xlsx) and ODF's `meta.xml` (odt/ods/odp). Both carry
//! Dublin-Core `dc:title` / `dc:creator` elements, so one probe serves both families;
//! the entries are optional in every real writer, so a missing file or element is
//! simply `None` — never an error. Damaged XML is the same: a title is no reason to refuse
//! a document (RV-27). An entry over the zip limits still refuses the file.

use super::xml_text::{XmlEvent, for_each_event};
use crate::error::{Error, ParseErrorKind, Result};
use crate::parse::zip_safe::SafeZip;

/// Title/creator metadata of an office package (both optional).
#[derive(Default)]
pub(super) struct CoreProps {
    pub title: Option<String>,
    pub creator: Option<String>,
}

/// Reads `docProps/core.xml` (OOXML: docx/pptx/xlsx) from the already-open archive.
pub(super) fn ooxml(archive: &mut SafeZip, input: &str) -> Result<CoreProps> {
    read_core(archive, "docProps/core.xml", input)
}

/// Reads `meta.xml` (ODF: odt/ods/odp) from the already-open archive.
pub(super) fn odf(archive: &mut SafeZip, input: &str) -> Result<CoreProps> {
    read_core(archive, "meta.xml", input)
}

fn read_core(archive: &mut SafeZip, entry: &str, input: &str) -> Result<CoreProps> {
    if !archive.contains(entry) {
        return Ok(CoreProps::default());
    }
    let mut props = CoreProps::default();
    match fill(&mut props, archive, entry, input) {
        Err(Error::Parse(error)) if error.kind == ParseErrorKind::Malformed => Ok(props),
        result => result.map(|()| props),
    }
}

/// Keeps in `props` what was read before an error.
fn fill(props: &mut CoreProps, archive: &mut SafeZip, entry: &str, input: &str) -> Result<()> {
    let xml = archive.read(entry, input)?;
    // One pass: the first `title` and first `creator` elements' text content, kept
    // separate; the second element of a kind is ignored (real files have one each).
    let mut capture: Option<&'static str> = None;
    let mut depth_inside = 0usize;
    let mut text = String::new();
    for_each_event(&xml, input, &mut |event| {
        match event {
            XmlEvent::Start { local, .. } => {
                if capture.is_none() && matches!(local, "title" | "creator") {
                    capture = Some(if local == "title" { "title" } else { "creator" });
                    depth_inside = 0;
                    text.clear();
                }
                if capture.is_some() {
                    depth_inside += 1;
                }
            }
            XmlEvent::Empty { .. } => {}
            XmlEvent::End { local } => {
                let closing = capture == Some(local);
                if capture.is_some() {
                    depth_inside = depth_inside.saturating_sub(1);
                }
                if closing && depth_inside == 0 {
                    let captured = text.trim().to_owned();
                    if capture == Some("title") {
                        props.title = Some(captured).filter(|title| !title.is_empty());
                    } else {
                        props.creator = Some(captured).filter(|name| !name.is_empty());
                    }
                    capture = None;
                }
            }
            XmlEvent::Text(piece) => {
                if capture.is_some() {
                    text.push_str(&piece);
                }
            }
        }
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::zip_safe::ZipLimits;

    #[test]
    fn ooxml_and_odf_metadata_probes_read_title_and_creator() {
        let ooxml_zip = crate::parse::zip_safe::tests::zip_of(&[
            (
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>Quarterly &amp; Budget</dc:title>
                    <dc:creator>Jane Doe</dc:creator>
                    <cp:lastModifiedBy>Jane</cp:lastModifiedBy>
                </cp:coreProperties>"#,
            ),
            ("word/document.xml", "<w:document/>"),
        ]);
        let mut archive = SafeZip::open(&ooxml_zip, ZipLimits::default(), "a.docx").unwrap();
        let props = ooxml(&mut archive, "a.docx").unwrap();
        assert_eq!(props.title.as_deref(), Some("Quarterly & Budget"));
        assert_eq!(props.creator.as_deref(), Some("Jane Doe"));

        // ODF shape: dc:title lives under office:meta.
        let odf_zip = crate::parse::zip_safe::tests::zip_of(&[(
            "meta.xml",
            r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
                xmlns:dc="http://purl.org/dc/elements/1.1/">
                <office:meta><dc:title>Grades</dc:title></office:meta>
            </office:document-meta>"#,
        )]);
        let mut archive = SafeZip::open(&odf_zip, ZipLimits::default(), "a.ods").unwrap();
        let props = odf(&mut archive, "a.ods").unwrap();
        assert_eq!(props.title.as_deref(), Some("Grades"));
        assert_eq!(props.creator, None);
    }

    #[test]
    fn missing_or_empty_metadata_is_none_not_an_error() {
        let zip = crate::parse::zip_safe::tests::zip_of(&[("word/document.xml", "<w:document/>")]);
        let mut archive = SafeZip::open(&zip, ZipLimits::default(), "b.docx").unwrap();
        let props = ooxml(&mut archive, "b.docx").unwrap();
        assert_eq!(props.title, None);
        assert_eq!(props.creator, None);

        let zip = crate::parse::zip_safe::tests::zip_of(&[(
            "docProps/core.xml",
            "<coreProperties><dc:title>   </dc:title></coreProperties>",
        )]);
        let mut archive = SafeZip::open(&zip, ZipLimits::default(), "c.docx").unwrap();
        let props = ooxml(&mut archive, "c.docx").unwrap();
        assert_eq!(props.title, None, "whitespace-only titles stay None");
    }
}
