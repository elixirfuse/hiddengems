//! A PDF that is a scan in part must not look complete.

use std::ops::ControlFlow;

use hiddengems::{Config, Engine, EngineOptions, FileOutcome};

/// Page 1 has text, page 2 shows a picture and page 3 is blank.
fn pdf() -> Vec<u8> {
    let words = "BT /F1 12 Tf 40 700 Td (The deposit is two months of rent, due on signing.) Tj ET";
    let picture = "q 200 0 0 200 40 400 cm /P Do Q";
    let page = |contents: u8, resources: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {contents} 0 R \
             /Resources << {resources} >> >>"
        )
    };
    let stream = |entries: &str, data: &str| {
        let length = data.len();
        format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_owned(),
        page(6, "/Font << /F1 9 0 R >>"),
        page(7, "/XObject << /P 10 0 R >>"),
        page(8, ""),
        stream("", words),
        stream("", picture),
        stream("", ""),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 \
             /ColorSpace /DeviceGray",
            "abcd",
        ),
    ];
    let mut pdf = "%PDF-1.4\n".to_owned();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let (start, size) = (pdf.len(), objects.len() + 1);
    pdf.push_str(&format!("xref\n0 {size}\n0000000000 65535 f \n"));
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

#[tokio::test]
async fn scanned_pages_that_nothing_reads_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: dir.path().join("data"),
        models_dir_override: Some(dir.path().join("models")),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    let (scan, plain) = (dir.path().join("lease.pdf"), dir.path().join("lease.txt"));
    std::fs::write(&scan, pdf()).unwrap();
    std::fs::write(&plain, "Nothing here is a picture.").unwrap();

    let files = [scan.clone(), plain];
    let report = engine
        .ingest(&files, |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    let mut found = Vec::new();
    for file in &report.files {
        let FileOutcome::Indexed {
            document_id,
            unread_pages,
            ..
        } = &file.outcome
        else {
            panic!("{file:?}");
        };
        let pages = engine.unread_pages(document_id).await.unwrap();
        assert_eq!(pages.len(), *unread_pages);
        found.push(pages);
    }
    assert_eq!(found, [vec![2], vec![]]);

    let id = match &report.files[0].outcome {
        FileOutcome::Indexed { document_id, .. } => document_id,
        other => panic!("{other:?}"),
    };
    std::fs::remove_file(scan).unwrap();
    assert!(engine.unread_pages(id).await.unwrap().is_empty());
    assert!(engine.unread_pages("gone").await.unwrap().is_empty());
}
