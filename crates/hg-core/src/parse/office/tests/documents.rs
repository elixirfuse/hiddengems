//! docx/pptx/odt/odp rendering tests.
use super::*;
#[test]
fn docx_paragraphs_join_as_lines_with_title() {
    let bytes = zip_of(vec![
        (
            "word/document.xml",
            xml(
                DOCX_DOC,
                &(docx_paragraph("First &amp; second") + &docx_paragraph("Second paragraph")),
            ),
        ),
        ("docProps/core.xml", xml(CORE_TITLE, "Budget Notes")),
    ]);
    let parsed = OfficeParser::default()
        .parse(&bytes, "report.docx")
        .unwrap();
    assert_eq!(parsed.text, "First & second\nSecond paragraph");
    assert_eq!(parsed.title.as_deref(), Some("Budget Notes"));
    assert_eq!(parsed.meta["parser"], "docx");
    assert_eq!(parsed.meta["paragraphs"], 2);
}

#[test]
fn pptx_slides_run_in_number_order_under_their_headings() {
    // Written out of order on purpose: slide 2 enters the zip before slide 1.
    let bytes = zip_of(vec![
        (
            "ppt/slides/slide2.xml",
            xml(PPTX_SLIDE, &run("Second slide text")),
        ),
        (
            "ppt/slides/slide1.xml",
            xml(PPTX_SLIDE, &(run("First slide") + &run("more"))),
        ),
        ("docProps/core.xml", xml(CORE_TITLE, "Deck")),
    ]);
    let parsed = OfficeParser::default().parse(&bytes, "deck.pptx").unwrap();
    assert_eq!(
        parsed.text,
        "## Slide 1\nFirst slide\nmore\n\n## Slide 2\nSecond slide text"
    );
    assert_eq!(parsed.title.as_deref(), Some("Deck"));
    assert_eq!(parsed.meta["slide_count"], 2);
}

#[test]
fn odt_takes_headings_and_paragraphs_odp_counts_slides() {
    let body = "<text:h>Grades</text:h><text:p>Alice scored &lt;high&gt;.</text:p>";
    let odt = zip_of(vec![
        ("content.xml", xml(ODF_CONTENT, body)),
        ("meta.xml", xml(ODF_META, "Gradebook")),
    ]);
    let parsed = OfficeParser::default().parse(&odt, "notes.odt").unwrap();
    assert_eq!(parsed.text, "Grades\nAlice scored <high>.");
    assert_eq!(parsed.title.as_deref(), Some("Gradebook"));
    assert_eq!(parsed.meta["parser"], "odt");

    let odp = zip_of(vec![(
        "content.xml",
        xml(
            ODF_CONTENT,
            "<draw:page><text:p>Slide one</text:p></draw:page>",
        ),
    )]);
    let parsed = OfficeParser::default().parse(&odp, "slides.odp").unwrap();
    assert_eq!(parsed.text, "Slide one");
    assert_eq!(parsed.meta["slides"], 1);
}
