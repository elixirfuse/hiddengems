use super::*;

const WHITE: [u8; 3] = [255; 3];
const BLUE: [u8; 3] = [0, 0, 255];
const RED: [u8; 3] = [255, 0, 0];

/// A page of 200 by 300 points, blue at the bottom left and red at the top right.
fn pdf(attributes: &str) -> Vec<u8> {
    let content = "0 0 1 rg 0 0 60 60 re f 1 0 0 rg 140 240 60 60 re f";
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        format!("<</Type/Page/Parent 2 0 R/Contents 4 0 R{attributes}>>"),
        format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
    ];
    let mut pdf = "%PDF-1.4\n".to_owned();
    let mut table = "xref\n0 5\n0000000000 65535 f \n".to_owned();
    for (index, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", pdf.len());
        pdf += &format!("{} 0 obj{object}endobj\n", index + 1);
    }
    let end = pdf.len();
    pdf += &format!("{table}trailer<</Size 5/Root 1 0 R>>\nstartxref\n{end}\n%%EOF");
    pdf.into_bytes()
}

/// The size, and the corners: top left, top right, bottom left, bottom right.
fn drawn(attributes: &str) -> ((u32, u32), [[u8; 3]; 4]) {
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&pdf(attributes))));
    let document = CGPDFDocument::with_provider(provider.as_deref()).unwrap();
    let page = CGPDFDocument::page(Some(&document), 1).unwrap();
    let mut budget = RenderBudget::new(1).unwrap();
    let (width, height, rgb) = draw_page(&page, 1.0, &mut budget).unwrap();
    let pixel = |x: u32, y: u32| {
        let at = (y * width + x) as usize * 3;
        rgb[at..at + 3].try_into().unwrap()
    };
    let (right, bottom) = (width - 5, height - 5);
    let corners = [(5, 5), (right, 5), (5, bottom), (right, bottom)];
    ((width, height), corners.map(|(x, y)| pixel(x, y)))
}

#[test]
fn a_page_is_drawn_the_way_a_viewer_shows_it() {
    let page = "/MediaBox[0 0 200 300]";
    let upright = ((200, 300), [WHITE, RED, BLUE, WHITE]);
    assert_eq!(drawn(page), upright);

    let turned = drawn(&format!("{page}/Rotate 90"));
    assert_eq!(turned, ((300, 200), [BLUE, WHITE, WHITE, RED]));
    let upside_down = drawn(&format!("{page}/Rotate -180"));
    assert_eq!(upside_down, ((200, 300), [WHITE, BLUE, RED, WHITE]));

    let cut = drawn(&format!("{page}/CropBox[0 0 200 100]"));
    assert_eq!(cut, ((200, 100), [WHITE, WHITE, BLUE, WHITE]));
    let cut_too_large = drawn(&format!("{page}/CropBox[-50 -50 900 900]"));
    assert_eq!(cut_too_large, upright);
}

#[test]
fn what_cannot_be_drawn_is_refused() {
    let render = |pdf: &[u8], page| MacPages.render_pages(pdf, &[page], 150);
    let good = pdf("/MediaBox[0 0 200 300]");
    let rendered = render(&good, 1).unwrap();
    let [PageRender::Rendered(page)] = &rendered[..] else {
        panic!("{rendered:?}");
    };
    assert_eq!((page.width, page.height), (417, 625));
    assert!(page.bytes.starts_with(b"\x89PNG"));

    for (pdf, page) in [
        (&good, 2),
        (&good, 0),
        (&pdf("/MediaBox[0 0 14400 14400]"), 1),
        (&pdf("/MediaBox[0 0 0 0]"), 1),
    ] {
        let refused = render(pdf, page).unwrap();
        assert!(
            matches!(refused[..], [PageRender::Failed { .. }]),
            "{refused:?}"
        );
    }
    for broken in [&good[..200], b"%PDF-1.7 nothing", b""] {
        assert!(render(broken, 1).is_err());
    }
}
