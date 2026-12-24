//! Format-claims and registry routing tests.
use super::*;
#[test]
fn claims_the_six_office_formats_by_mime_or_extension() {
    let parser = OfficeParser::default();
    assert!(parser.supports(
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "docx"
    ));
    assert!(parser.supports("application/vnd.oasis.opendocument.spreadsheet", "ODS"));
    assert!(parser.supports("application/octet-stream", "xlsx"));
    // Legacy binary formats stay out, see the module's documentation.
    assert!(!parser.supports("application/msword", "doc"));
    assert!(!parser.supports("application/vnd.ms-excel", "xls"));
    assert!(!parser.supports("application/vnd.ms-powerpoint", "ppt"));
    assert!(!parser.supports("text/plain", "txt"));

    let mut registry = crate::parse::ParserRegistry::new();
    register(&mut registry);
    for (mime, ext) in KEYS {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
}
