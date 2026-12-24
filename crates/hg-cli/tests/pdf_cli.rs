//! `hgem ingest` over a PDF (IDX-10 acceptance, CLI half): the page text is indexed and
//! searchable, `status` counts it under the `pdf` source type, and re-ingest skips by
//! the uri + payload hash (which covers the PDF bytes). Split from `cli.rs` to honor
//! the <=400-line rule; shares its offline `HG_EMBED_DUMMY` wiring.

use std::process::Command;

/// The env overrides the tests set; each test gets a fresh data dir.
fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    // Keep the developer's shell out of the test.
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

/// A minimal valid one-page text PDF (handcrafted uncompressed objects with correct
/// xref offsets, same shape as the IDX-10 test builders), so the PDF text path is
/// exercised without binary fixtures. The xref entries carry their mandatory trailing
/// space (each entry is exactly 20 bytes); the string ends after `%%EOF\n`.
const REPORT_PDF: &[u8] = b"%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>
endobj
4 0 obj
<< /Length 113 >>
stream
BT /F1 24 Tf 72 720 Td (The harbor inspection scheduled the lighthouse survey for the first week of March.) Tj ET
endstream
endobj
5 0 obj
<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>
endobj
xref
0 6
0000000000 65535 f 
0000000009 00000 n 
0000000058 00000 n 
0000000115 00000 n 
0000000241 00000 n 
0000000405 00000 n 
trailer
<< /Size 6 /Root 1 0 R >>
startxref
502
%%EOF
";

#[test]
fn ingesting_a_pdf_indexes_its_page_text() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("field_report.pdf"), REPORT_PDF).unwrap();
    let data = dir.path().join("data");

    // The PDF routes through the IDX-10 parser: indexed, not skipped as unsupported.
    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "ingest failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("indexed"), "{stdout}");
    assert!(!stdout.contains("unsupported format"), "{stdout}");

    // `status` sees one pdf-typed document (the `{:<10}` source-type column).
    let output = hg(&data).arg("status").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       1"), "{stdout}");
    assert!(stdout.contains("pdf        1"), "{stdout}");

    // The page text is searchable through the same index.
    let output = hg(&data)
        .arg("search")
        .arg("harbor inspection")
        .arg("--k")
        .arg("5")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("field_report.pdf"),
        "hit attribution: {stdout}"
    );
    assert!(stdout.contains("harbor inspection"), "snippet: {stdout}");

    // Re-ingest is a pure skip (uri + payload hash covers the PDF bytes, IDX-10).
    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("skipped"), "re-ingest must skip: {stdout}");
    assert!(!stdout.contains("indexed"), "nothing re-indexed: {stdout}");
}

/// A PDF with one page for each content stream. `/Pic` is an image, `/F1` a font.
fn pdf(contents: &[&str]) -> Vec<u8> {
    let kids: Vec<_> = (0..contents.len())
        .map(|page| format!("{} 0 R", 5 + page * 2))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 612 792] /Resources << /Font \
             << /F1 3 0 R >> /XObject << /Pic 4 0 R >> >> >>",
            kids.join(" "),
            kids.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Differences \
         [1 /suppress] >> >>"
            .into(),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray \
         /BitsPerComponent 8 /Length 1 >>\nstream\n0\nendstream"
            .into(),
    ];
    for (page, content) in contents.iter().enumerate() {
        let stream = 6 + page * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /Contents {stream} 0 R >>"
        ));
        let length = content.len();
        objects.push(format!(
            "<< /Length {length} >>\nstream\n{content}\nendstream"
        ));
    }
    let (mut out, mut table) = ("%PDF-1.4\n".to_owned(), String::new());
    for (index, object) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let (start, size) = (out.len(), objects.len() + 1);
    out.push_str(&format!(
        "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n<< /Size {size} /Root 1 0 R >>\n\
         startxref\n{start}\n%%EOF\n"
    ));
    out.into_bytes()
}

#[test]
fn scanned_pages_that_are_left_out_are_named_once() {
    const TEXT: &str = "BT /F1 24 Tf 72 720 Td (The harbor inspection is in the first week of \
                        March this year.) Tj ET";
    let dir = tempfile::tempdir().unwrap();
    let ingest = |name: &str, contents: &[&str]| {
        let file = dir.path().join(name);
        std::fs::write(&file, pdf(contents)).unwrap();
        let output = hg(dir.path().join("data"))
            .args(["ingest".as_ref(), file.as_os_str()])
            .output()
            .unwrap();
        assert!(output.status.success());
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let mixed = [TEXT, "/Pic Do", "", "/Pic Do"];
    let (shown, log) = ingest("mixed.pdf", &mixed);
    assert!(shown.starts_with("indexed"), "{shown}");
    assert!(log.contains("`mixed.pdf`: 2 of 4 pages"), "{log}");
    assert!(!log.contains("glyph"), "the font has an odd letter: {log}");
    let (shown, log) = ingest("mixed.pdf", &mixed);
    assert!(shown.starts_with("skipped"), "{shown}");
    assert!(!log.contains("mixed.pdf"), "nothing new to say: {log}");

    let (_, log) = ingest("blank.pdf", &[TEXT, "", " "]);
    assert!(!log.contains("blank.pdf"), "a blank page is no loss: {log}");
}
