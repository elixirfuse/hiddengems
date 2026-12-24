//! Hostile inputs that used to overflow the stack (which aborts the process: no
//! `catch_unwind` can help) or expand without bound. Each must refuse with a parse
//! error, and the nearest legitimate shape must keep parsing.

#[path = "common/office_fixtures.rs"]
mod office_fixtures;

use hiddengems_core::contract::Parser;
use hiddengems_core::error::{Error, ParseErrorKind};
use hiddengems_core::parse::{EmailParser, EpubParser, HtmlParser, PdfParser, visual_pdf_pages};

fn kind(error: Error) -> ParseErrorKind {
    match error {
        Error::Parse(parse) => parse.kind,
        other => panic!("expected a parse error, got {other:?}"),
    }
}

fn html_error(html: &str) -> ParseErrorKind {
    kind(HtmlParser.parse(html.as_bytes(), "a.html").unwrap_err())
}

/// Unclosed formatting elements inside a paragraph: the next `<p>` closes them, and
/// html5ever reopens every distinct one before the next text.
fn formatting_bomb() -> String {
    let open: String = (0..400).map(|id| format!("<b id={id}>")).collect();
    format!("<p>{open}{}", "<p>x".repeat(4_000))
}

#[test]
fn deeply_nested_html_refuses_instead_of_overflowing_the_stack() {
    assert_eq!(
        html_error(&"<div>".repeat(30_000)),
        ParseErrorKind::TooLarge
    );
    let nested = format!("{}deep{}", "<div>".repeat(200), "</div>".repeat(200));
    let parsed = HtmlParser.parse(nested.as_bytes(), "a.html").unwrap();
    assert_eq!(parsed.text, "deep");
}

#[test]
fn reopened_formatting_elements_are_bounded() {
    assert_eq!(html_error(&formatting_bomb()), ParseErrorKind::TooLarge);
    // The same bomb with its weight in attributes instead of elements.
    let attributes: String = (0..2_000).map(|id| format!(" a{id}=1")).collect();
    let bomb = format!("<p><b{attributes}>{}", "<p>x".repeat(4_000));
    assert_eq!(html_error(&bomb), ParseErrorKind::TooLarge);
}

#[test]
fn quadratic_tree_edits_are_bounded() {
    // Content html5ever moves out of a table, and attributes merged into `<html>`.
    let moved = format!("<table>{}", "<hr>".repeat(200_000));
    assert_eq!(html_error(&moved), ParseErrorKind::TooLarge);
    let merged: String = (0..60_000).map(|id| format!("<html a{id}=1>")).collect();
    assert_eq!(html_error(&merged), ParseErrorKind::TooLarge);
    // The same mistake at the size real pages make it.
    let page = format!("<table>{}</table>", "<hr>x".repeat(5_000));
    let parsed = HtmlParser.parse(page.as_bytes(), "a.html").unwrap();
    assert_eq!(parsed.text.matches('x').count(), 5_000);
}

#[test]
fn one_tag_with_countless_attributes_refuses() {
    // The tokenizer alone took minutes for this, before the tree saw a single node.
    let attributes: String = (0..400_000).map(|id| format!(" a{id:x}")).collect();
    let started = std::time::Instant::now();
    // An end tag collects attributes too, and quotes or comments must not hide any.
    for tag in ["<p", "</p", "<p title='<!--'"] {
        let page = format!("<p>x</p>{tag}{attributes}>");
        assert_eq!(html_error(&page), ParseErrorKind::TooLarge, "{tag}");
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    // Long tags and comments that real pages have.
    let page = format!(
        "<!-- {} --><svg><path d=\"{}\"/></svg><img src=\"data:image/png;base64,{}\"><p {}>text",
        "old markup ".repeat(200_000),
        "M10 20 L30 40 ".repeat(100_000),
        "QUJD".repeat(1_000_000),
        (0..2_000)
            .map(|id| format!("data-{id}=1 "))
            .collect::<String>(),
    );
    let parsed = HtmlParser.parse(page.as_bytes(), "a.html").unwrap();
    assert_eq!(parsed.text, "text");
}

#[test]
fn a_large_ordinary_page_stays_inside_the_budget() {
    let page = "<p class=a>Some <b>bold</b> words</p>\n".repeat(50_000);
    let parsed = HtmlParser.parse(page.as_bytes(), "a.html").unwrap();
    assert_eq!(parsed.text.matches("Some bold words").count(), 50_000);
}

#[test]
fn mail_and_epub_share_the_html_bounds() {
    let mail = format!(
        "Subject: x\nContent-Type: text/html\n\n{}",
        formatting_bomb()
    );
    let error = EmailParser.parse(mail.as_bytes(), "a.eml").unwrap_err();
    assert_eq!(kind(error), ParseErrorKind::TooLarge);

    let bomb = formatting_bomb();
    let book = office_fixtures::zip_of(&[
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path=\"b.opf\"/></rootfiles></container>",
        ),
        (
            "b.opf",
            "<package><manifest><item id=\"a\" href=\"a.xhtml\"/></manifest>\
             <spine><itemref idref=\"a\"/></spine></package>",
        ),
        ("a.xhtml", &bomb),
    ]);
    let error = EpubParser::default().parse(&book, "a.epub").unwrap_err();
    assert_eq!(kind(error), ParseErrorKind::TooLarge);
}

/// Assembles a PDF from object bodies (object 1 is the catalog) with a valid xref.
fn pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

const PROSE: &str = "Form text long enough to count as a real page of prose";

fn stream(dict: &str, content: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// One page drawing `/X`, whose resources map `/X` to object 5; `forms` start there.
fn pdf_with_forms(forms: &[String]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources \
         << /XObject << /X 5 0 R >> /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont \
         /Helvetica /Encoding /WinAnsiEncoding >> >> >> >>"
            .to_owned(),
        stream("", "/X Do"),
    ];
    objects.extend_from_slice(forms);
    pdf(&objects)
}

fn form(next: Option<usize>, content: &str) -> String {
    let resources = next.map_or(String::new(), |id| {
        format!("/Resources << /XObject << /X {id} 0 R >> >>")
    });
    stream(
        &format!("/Type /XObject /Subtype /Form {resources}"),
        content,
    )
}

/// A chain of `length` forms, each drawing the next `fan` times; the last shows text.
fn chain(length: usize, fan: usize) -> Vec<u8> {
    let mut forms: Vec<String> = (1..length)
        .map(|index| form(Some(5 + index), &"/X Do ".repeat(fan)))
        .collect();
    forms.push(stream(
        "/Type /XObject /Subtype /Form /Resources << /Font << /F1 << /Type /Font /Subtype \
         /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >>",
        &format!("BT /F1 24 Tf 72 720 Td ({PROSE}) Tj ET"),
    ));
    pdf_with_forms(&forms)
}

fn refuses(bytes: &[u8], expected: ParseErrorKind) {
    let error = PdfParser.parse(bytes, "a.pdf").unwrap_err();
    assert_eq!(kind(error), expected);
    // The index-time re-classification runs the same extraction; it reports no pages.
    assert_eq!(visual_pdf_pages(bytes), Vec::<usize>::new());
}

#[test]
fn a_form_that_draws_itself_refuses() {
    // Directly, through a second form, and through the page's inherited resources.
    refuses(
        &pdf_with_forms(&[form(Some(5), "/X Do")]),
        ParseErrorKind::Unsupported,
    );
    refuses(
        &pdf_with_forms(&[form(Some(6), "/X Do"), form(Some(5), "/X Do")]),
        ParseErrorKind::Unsupported,
    );
    refuses(
        &pdf_with_forms(&[form(None, "/X Do")]),
        ParseErrorKind::Unsupported,
    );
}

#[test]
fn a_form_that_lists_itself_without_drawing_itself_still_parses() {
    // Producers share one resource dictionary between a page and its forms.
    let content = format!("BT /F1 24 Tf 72 720 Td ({PROSE}) Tj ET");
    let parsed = PdfParser
        .parse(&pdf_with_forms(&[form(None, &content)]), "a.pdf")
        .unwrap();
    assert!(parsed.text.contains(PROSE), "{}", parsed.text);
}

#[test]
fn form_nesting_is_bounded_in_depth_and_in_total_work() {
    // The deepest accepted chain must also fit the stack of a test thread (2 MiB).
    let parsed = PdfParser.parse(&chain(32, 1), "a.pdf").unwrap();
    assert!(parsed.text.contains(PROSE), "{}", parsed.text);
    refuses(&chain(33, 1), ParseErrorKind::TooLarge);
    refuses(&chain(5_000, 1), ParseErrorKind::TooLarge);
    // Shallow, acyclic, and 4^24 drawings of the last form.
    refuses(&chain(25, 4), ParseErrorKind::TooLarge);
}

#[test]
fn page_tree_parent_cycles_refuse() {
    // No MediaBox anywhere, so the lookup climbs /Parent forever.
    let looped = |parent_of_pages: &str| {
        pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Kids [3 0 R] /Count 1 {parent_of_pages} >>"),
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_owned(),
            stream("", "BT ET"),
        ])
    };
    refuses(&looped("/Parent 2 0 R"), ParseErrorKind::Unsupported);
    refuses(&looped("/Parent 3 0 R"), ParseErrorKind::Unsupported);
}

#[test]
fn an_endless_parent_chain_refuses() {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 5 0 R /Contents 4 0 R >>".to_owned(),
        stream("", "BT ET"),
    ];
    objects.extend((6..100_006).map(|next| format!("<< /Type /Pages /Parent {next} 0 R >>")));
    refuses(&pdf(&objects), ParseErrorKind::TooLarge);
}
