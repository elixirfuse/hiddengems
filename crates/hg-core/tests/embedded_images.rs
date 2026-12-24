//! Embedded raster image extraction & indexing across container formats
//! (DOCX, PPTX, XLSX, ODT, EPUB, EML, ZIP), tiny-icon filtering, security bounds, and
//! PDF `meta["image_pages"]`.

mod common;

use std::io::{Cursor, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hiddengems_core::Result;
use hiddengems_core::contract::{
    ChunkKind, Chunker, EmbedInput, EmbeddingProvider, SourceRecord, SourceType,
};
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::parse::{MAX_EMBEDDED_IMAGES, MIN_EMBEDDED_IMAGE_DIM, ParserRegistry};
use hiddengems_core::store::Store;

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(width, height)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn parse(bytes: &[u8], name: &str, mime: &str) -> hiddengems_core::contract::ParsedDocument {
    ParserRegistry::with_defaults()
        .parse(bytes, name, mime)
        .unwrap()
}

#[test]
fn extracts_embedded_images_from_office_odf_epub_eml_and_zip() {
    let big = png(MIN_EMBEDDED_IMAGE_DIM, MIN_EMBEDDED_IMAGE_DIM);
    let tiny = png(32, 32);

    // DOCX
    let docx = zip_bytes(&[
        ("[Content_Types].xml", b"<Types/>"),
        (
            "word/document.xml",
            br#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Report</w:t></w:r></w:p></w:body></w:document>"#,
        ),
        ("word/media/chart.png", &big),
        ("word/media/bullet.png", &tiny),
    ]);
    let doc = parse(
        &docx,
        "report.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    );
    assert_eq!(doc.images.len(), 1);
    assert_eq!(doc.meta["embedded_images"], 1);
    assert_eq!(doc.images[0].mime.as_deref(), Some("image/png"));

    // PPTX
    let pptx = zip_bytes(&[
        (
            "ppt/slides/slide1.xml",
            br#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Deck</a:t></a:r></a:p></p:sld>"#,
        ),
        ("ppt/media/slide1.png", &big),
    ]);
    let deck = parse(
        &pptx,
        "deck.pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    );
    assert_eq!(deck.images.len(), 1);
    assert_eq!(deck.meta["embedded_images"], 1);

    // XLSX (reuse helper workbook + add xl/media/plot.png)
    let base_xlsx = common::office_fixtures::xlsx();
    let mut reader = zip::ZipArchive::new(Cursor::new(&base_xlsx)).unwrap();
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..reader.len() {
        let mut f = reader.by_index(i).unwrap();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        entries.push((f.name().unwrap().into_owned(), buf));
    }
    entries.push(("xl/media/plot.png".into(), big.clone()));
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let sheet = parse(
        &zip_bytes(&refs),
        "costs.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    );
    assert_eq!(sheet.images.len(), 1);
    assert_eq!(sheet.meta["embedded_images"], 1);

    // ODT
    let odt = zip_bytes(&[
        (
            "content.xml",
            br#"<office:document-content xmlns:office="o" xmlns:text="t"><text:p>ODT body</text:p></office:document-content>"#,
        ),
        ("Pictures/fig.png", &big),
        ("Pictures/icon.png", &tiny),
    ]);
    let odt_doc = parse(&odt, "note.odt", "application/vnd.oasis.opendocument.text");
    assert_eq!(odt_doc.images.len(), 1);
    assert_eq!(odt_doc.meta["embedded_images"], 1);

    // EPUB
    let opf = r#"<package><metadata><dc:title>Book</dc:title></metadata><manifest><item id="c1" href="ch1.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
    let epub = zip_bytes(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#,
        ),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/ch1.xhtml", b"<html><body><p>Chapter 1</p></body></html>"),
        ("OEBPS/images/cover.png", &big),
    ]);
    let epub_doc = parse(&epub, "book.epub", "application/epub+zip");
    assert_eq!(epub_doc.images.len(), 1);
    assert_eq!(epub_doc.meta["embedded_images"], 1);

    // ZIP (also checks corrupt PNG and tiny icon don't fail the archive)
    let archive = zip_bytes(&[
        ("photo.png", &big),
        ("icon.png", &tiny),
        ("broken.png", b"\x89PNG\r\n\x1a\ncorrupt"),
    ]);
    let zip_doc = parse(&archive, "photos.zip", "application/zip");
    assert_eq!(zip_doc.images.len(), 1);
    assert_eq!(zip_doc.meta["embedded_images"], 1);
}

#[test]
fn eml_extracts_valid_images_and_skips_tiny_or_corrupt_ones() {
    let big = png(64, 64);
    let tiny = png(16, 16);
    let mut eml = Vec::new();
    eml.extend_from_slice(
        b"Subject: Diagrams\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
          --B\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n\
          --B\r\nContent-Type: image/png; name=\"ok.png\"\r\nContent-Disposition: attachment; filename=\"ok.png\"\r\n\r\n",
    );
    eml.extend_from_slice(&big);
    eml.extend_from_slice(
        b"\r\n--B\r\nContent-Type: image/png; name=\"tiny.png\"\r\nContent-Disposition: attachment; filename=\"tiny.png\"\r\n\r\n",
    );
    eml.extend_from_slice(&tiny);
    eml.extend_from_slice(
        b"\r\n--B\r\nContent-Type: image/png; name=\"bad.png\"\r\nContent-Disposition: attachment; filename=\"bad.png\"\r\n\r\n\x89PNGbad\r\n--B--\r\n",
    );
    let parsed = parse(&eml, "mail.eml", "message/rfc822");
    assert!(parsed.text.contains("See attached."), "{}", parsed.text);
    assert_eq!(parsed.images.len(), 1);
    assert_eq!(parsed.meta["embedded_images"], 1);
}

#[test]
fn caps_embedded_images_and_rejects_zip_slip_paths() {
    let big = png(64, 64);
    let names: Vec<String> = (0..(MAX_EMBEDDED_IMAGES + 8))
        .map(|i| format!("img_{i:02}.png"))
        .collect();
    let mut entries: Vec<(&str, &[u8])> =
        names.iter().map(|n| (n.as_str(), big.as_slice())).collect();
    entries.push(("../evil.png", &big));
    let parsed = parse(&zip_bytes(&entries), "many.zip", "application/zip");
    assert_eq!(parsed.images.len(), MAX_EMBEDDED_IMAGES);
    assert_eq!(parsed.meta["embedded_images"], MAX_EMBEDDED_IMAGES);
}

#[test]
fn pdf_meta_records_image_pages() {
    // Minimal 1-page PDF containing an /XObject /Subtype /Image resource and a `Do` draw.
    let img_data = "abc";
    let content = b"q 100 0 0 100 72 600 cm /Im1 Do Q";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /XObject << /Im1 5 0 R >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            content.len(),
            std::str::from_utf8(content).unwrap()
        ),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Length {} >>\nstream\n{img_data}\nendstream",
            img_data.len()
        ),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    let parsed = parse(&pdf, "diagram.pdf", "application/pdf");
    let pages = parsed.meta["image_pages"].as_array().unwrap();
    assert_eq!(pages, &[serde_json::json!(1)], "{}", parsed.meta);
}

struct CountingChunker;
impl Chunker for CountingChunker {
    fn chunk(&self, text: &str, _max_tokens: usize, _overlap: usize) -> Vec<String> {
        if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![text.to_owned()]
        }
    }
    fn unit(&self) -> &'static str {
        "characters"
    }
}

struct MockEmbed {
    vision: Option<u32>,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl EmbeddingProvider for MockEmbed {
    fn id(&self) -> String {
        "mock/vision@4".into()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    fn vision_capacity(&self) -> Option<u32> {
        self.vision
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(inputs
            .iter()
            .map(|input| {
                if input.image.is_some() {
                    vec![0.0, 1.0, 0.0, 0.0]
                } else {
                    vec![1.0, 0.0, 0.0, 0.0]
                }
            })
            .collect())
    }
}

#[tokio::test]
async fn pipeline_embeds_container_images_only_with_vision_encoder() {
    let img = hiddengems_core::contract::ImageAsset {
        bytes: png(64, 64),
        mime: Some("image/png".into()),
    };
    let record = SourceRecord {
        document_id: "zip-1".into(),
        content: String::new(),
        source_link: "/docs/photos.zip".into(),
        source_type: SourceType::File,
        timestamp: 1,
        document_name: Some("photos.zip".into()),
        image: None,
        mime_type: Some("application/zip".into()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    };

    // Text-only provider: skips photo-only ZIP with zero embed calls.
    let store_text = Arc::new(Store::open_in_memory().unwrap());
    let embed_text = Arc::new(MockEmbed {
        vision: None,
        calls: AtomicUsize::new(0),
    });
    let pipe_text = IndexPipeline::new(
        Arc::clone(&store_text),
        embed_text.clone(),
        Arc::new(CountingChunker),
        Box::new(NoThrottle),
        IndexOptions::default(),
    );
    let status = pipe_text
        .try_index_document_with_images(&record, std::slice::from_ref(&img), None)
        .await
        .unwrap();
    assert!(matches!(status, IndexStatus::Skipped { .. }), "{status:?}");
    assert_eq!(embed_text.calls.load(Ordering::Relaxed), 0);

    // Vision-capable provider: indexes the embedded image chunk.
    let store_vis = Arc::new(Store::open_in_memory().unwrap());
    let embed_vis = Arc::new(MockEmbed {
        vision: Some(280),
        calls: AtomicUsize::new(0),
    });
    let pipe_vis = IndexPipeline::new(
        Arc::clone(&store_vis),
        embed_vis.clone(),
        Arc::new(CountingChunker),
        Box::new(NoThrottle),
        IndexOptions::default(),
    );
    let status = pipe_vis
        .try_index_document_with_images(&record, &[img], None)
        .await
        .unwrap();
    assert!(
        matches!(status, IndexStatus::Indexed { chunks: 1, .. }),
        "{status:?}"
    );
    let chunks = store_vis.chunks_of("zip-1").unwrap();
    assert!(matches!(chunks[0].kind, ChunkKind::Image { .. }));
    assert_eq!(chunks[0].metadata["embedded_image"], true);
    assert_eq!(embed_vis.calls.load(Ordering::Relaxed), 1);
}
