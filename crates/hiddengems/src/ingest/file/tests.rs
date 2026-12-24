use super::*;

#[test]
fn the_payload_hash_folds_the_capability_fingerprint_for_pdfs_only() {
    // Review finding 6: the PDF extraction capability (renderer/OCR availability +
    // render settings) rides the dedup hash so enabling OCR later re-indexes a
    // scanned PDF that once indexed zero chunks. Non-PDF payloads ignore it.
    let parsed = ParsedDocument {
        text: "same extracted text".into(),
        images: Vec::new(),
        title: None,
        meta: serde_json::json!({}),
    };
    let plain_a = payload_hash(&parsed, "text/plain", "capability-one", None);
    let plain_b = payload_hash(&parsed, "text/plain", "capability-two", None);
    assert_eq!(plain_a, plain_b, "non-PDF payloads ignore the capability");

    let pdf_a = payload_hash(&parsed, "application/pdf", "capability-one", None);
    let pdf_b = payload_hash(&parsed, "application/pdf", "capability-two", None);
    assert_ne!(pdf_a, pdf_b, "a capability change re-indexes PDFs");
    assert_ne!(pdf_a, plain_a, "PDF hashing stays separate from text");
    // Libraries hold hashes of the joined bytes. Another value would re-index every PDF.
    let joined = b"same extracted textcapability-one";
    assert_eq!(pdf_a, hex_digest(joined));

    let photo = |vision| payload_hash(&parsed, "image/png", "capability-one", vision);
    assert_eq!(photo(None), hex_digest(b"same extracted text"));
    assert_ne!(
        photo(None),
        photo(Some(280)),
        "a new encoder re-reads photos"
    );
}

#[test]
fn document_ids_are_stable_and_path_derived() {
    let id1 = document_id_for("/tmp/docs/notes.md", Path::new("/tmp/docs/notes.md"));
    let id2 = document_id_for("/tmp/docs/notes.md", Path::new("/tmp/docs/notes.md"));
    assert_eq!(id1, id2, "same URI -> same document id");
    assert!(id1.starts_with("notes-"), "{id1}");
    assert_eq!(id1.len(), "notes-".len() + 12);

    let id3 = document_id_for("/tmp/docs/other.md", Path::new("/tmp/docs/other.md"));
    assert_ne!(id1, id3, "different URIs -> different documents");

    let weird = document_id_for("/tmp/x/a b#c.txt", Path::new("/tmp/x/a b#c.txt"));
    assert!(weird.starts_with("a-b-c-"), "{weird}");
}

/// With `ocr`, what is installed on this computer decides.
#[cfg(not(feature = "ocr"))]
#[test]
fn scanned_pages_are_drawn_only_for_a_model_that_looks_at_them() {
    use hiddengems_core::models::{VISION_MODEL_NAME, catalog_entry};

    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: dir.path().to_owned(),
        ..Config::default()
    };
    let without = pdf_fingerprint(&config);
    assert!(visual_pdf_support(&config).is_empty());

    let set = config.models_dir().join(VISION_MODEL_NAME);
    std::fs::create_dir_all(&set).unwrap();
    for file in &catalog_entry(VISION_MODEL_NAME).unwrap().files {
        std::fs::write(set.join(file.local), "x").unwrap();
    }
    assert!(!visual_pdf_support(&config).is_empty());
    assert_ne!(pdf_fingerprint(&config), without);
}
