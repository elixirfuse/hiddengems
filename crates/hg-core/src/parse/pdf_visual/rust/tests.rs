use super::*;

const WHITE: [u8; 3] = [255; 3];
const BLUE: [u8; 3] = [0, 0, 255];
const RED: [u8; 3] = [255, 0, 0];

/// One page of `box_and_more` that draws `content`, and `more` objects from number 5 on.
fn pdf(box_and_more: &str, content: &[u8], more: &[Vec<u8>]) -> Vec<u8> {
    let page = format!("/Contents 4 0 R{box_and_more}");
    file(&page, &[&[stream("", content)], more].concat())
}

/// One page of `attributes`, and `more` objects from number 4 on.
fn file(attributes: &str, more: &[Vec<u8>]) -> Vec<u8> {
    let mut objects = vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
        format!("<</Type/Page/Parent 2 0 R{attributes}>>").into_bytes(),
    ];
    objects.extend_from_slice(more);
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (index, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(object);
        pdf.extend(b"\nendobj\n");
    }
    let (end, size) = (pdf.len(), objects.len() + 1);
    pdf.extend(format!("{table}trailer<</Size {size}/Root 1 0 R>>\n").bytes());
    pdf.extend(format!("startxref\n{end}\n%%EOF").bytes());
    pdf
}

fn stream(attributes: &str, content: &[u8]) -> Vec<u8> {
    let start = format!("<</Length {}{attributes}>>stream\n", content.len());
    [start.as_bytes(), content, b"\nendstream"].concat()
}

/// A page filled by the picture in `attributes` and `data`.
fn picture(attributes: &str, data: &[u8]) -> Vec<u8> {
    let page = "/MediaBox[0 0 200 300]/Resources<</XObject<</I 5 0 R>>>>";
    let image = stream(&format!("/Subtype/Image{attributes}"), data);
    pdf(page, b"q 200 0 0 300 0 0 cm /I Do Q", &[image])
}

fn flate(content: &[u8]) -> Vec<u8> {
    let mut stream = pdf_extract::Stream::new(pdf_extract::Dictionary::new(), content.to_vec());
    stream.compress().unwrap();
    stream.content
}

/// Like [`flate`], for data that gets no smaller, which that would leave as it is.
fn stored(content: &[u8]) -> Vec<u8> {
    let size = content.len() as u16;
    let sizes = [size.to_le_bytes(), (!size).to_le_bytes()].concat();
    [&[0x78, 1, 1], &sizes[..], content, &[0; 4]].concat()
}

fn render_one(pdf: &[u8], page: usize) -> Result<PageRender> {
    let mut rendered = RustPageRenderer.render_pages(pdf, &[page], 72)?;
    assert_eq!(rendered.len(), 1);
    Ok(rendered.remove(0))
}

/// The size, and the corners: top left, top right, bottom left, bottom right.
fn drawn(pdf: &[u8]) -> ((u32, u32), [[u8; 3]; 4]) {
    let PageRender::Rendered(page) = render_one(pdf, 1).unwrap() else {
        panic!("not drawn");
    };
    let image = image::load_from_memory(&page.bytes).unwrap().to_rgb8();
    assert_eq!(image.dimensions(), (page.width, page.height));
    let (right, bottom) = (page.width - 5, page.height - 5);
    let corners = [(5, 5), (right, 5), (5, bottom), (right, bottom)];
    (image.dimensions(), corners.map(|(x, y)| image[(x, y)].0))
}

#[test]
fn a_page_is_drawn_the_way_a_viewer_shows_it() {
    // Blue at the bottom left and red at the top right.
    let content = b"0 0 1 rg 0 0 60 60 re f 1 0 0 rg 140 240 60 60 re f";
    let drawn = |more: &str| drawn(&pdf(&format!("/MediaBox[0 0 200 300]{more}"), content, &[]));
    let upright = ((200, 300), [WHITE, RED, BLUE, WHITE]);
    assert_eq!(drawn(""), upright);
    assert_eq!(drawn("/Rotate 90"), ((300, 200), [BLUE, WHITE, WHITE, RED]));
    let upside_down = ((200, 300), [WHITE, BLUE, RED, WHITE]);
    assert_eq!(drawn("/Rotate -180"), upside_down);
    let cut = ((200, 100), [WHITE, WHITE, BLUE, WHITE]);
    assert_eq!(drawn("/CropBox[0 0 200 100]"), cut);
    assert_eq!(drawn("/CropBox[-50 -50 900 900]"), upright);
}

#[test]
fn the_size_is_rounded_like_that_of_the_other_renderers() {
    let page = pdf("/MediaBox[0 0 200 300]", b"", &[]);
    let rendered = RustPageRenderer.render_pages(&page, &[1], 150).unwrap();
    let [PageRender::Rendered(page)] = &rendered[..] else {
        panic!("{rendered:?}");
    };
    assert_eq!((page.width, page.height), (417, 625));
}

#[test]
fn a_scan_is_drawn_whole() {
    // Black at the top left and the bottom right.
    let dots = |x: usize, y: usize| if (x < 50) == (y < 50) { 0 } else { 255 };
    let data: Vec<u8> = (0..10_000).map(|at| dots(at % 100, at / 100)).collect();
    let gray = "/Width 100/Height 100/ColorSpace/DeviceGray/BitsPerComponent 8";
    let (black, white) = ([0; 3], [255; 3]);
    let expected = ((200, 300), [black, white, white, black]);
    assert_eq!(drawn(&picture(gray, &data)), expected);
    let packed = flate(&data);
    assert!(packed.len() < data.len());
    let packed = picture(&format!("{gray}/Filter/FlateDecode"), &packed);
    assert_eq!(drawn(&packed), expected);
}

/// Any other scale than the exact one moves the lines off the pixels and turns them gray.
#[test]
fn a_scan_stays_sharp() {
    // Lines two pixels wide at twice the resolution. The page is not a whole number of pixels.
    let data: Vec<u8> = (0..240_000_u32)
        .map(|at| ((at % 400) / 2 % 2 * 255) as u8)
        .collect();
    let page = "/MediaBox[0 0 200 300.4]/Resources<</XObject<</I 5 0 R>>>>";
    let gray = "/Subtype/Image/Width 400/Height 600/ColorSpace/DeviceGray/BitsPerComponent 8";
    let content = b"q 200 0 0 300 0 0.4 cm /I Do Q";
    let PageRender::Rendered(page) =
        render_one(&pdf(page, content, &[stream(gray, &data)]), 1).unwrap()
    else {
        panic!("not drawn");
    };
    assert_eq!((page.width, page.height), (200, 300));
    let image = image::load_from_memory(&page.bytes).unwrap().to_luma8();
    let row: Vec<u8> = (0..200).map(|x| image[(x, 150)].0[0]).collect();
    let contrast = row.windows(2).map(|pair| pair[0].abs_diff(pair[1])).min();
    assert!(contrast > Some(150), "{contrast:?} {row:?}");
}

#[test]
fn what_cannot_be_drawn_is_refused() {
    let good = pdf("/MediaBox[0 0 200 300]", b"", &[]);
    assert!(matches!(render_one(&good, 1), Ok(PageRender::Rendered(_))));
    let unreadable = picture("/Width 9/Height 9/Filter/JPXDecode", b"no picture");
    for (pdf, page) in [
        (&good, 2),
        (&good, 0),
        (&pdf("/MediaBox[0 0 7000 7000]", b"", &[]), 1),
        (&unreadable, 1),
    ] {
        let refused = render_one(pdf, page).unwrap();
        assert!(matches!(refused, PageRender::Failed { .. }), "{refused:?}");
    }
    for broken in [&b"%PDF-1.7 nothing"[..], b""] {
        assert!(render_one(broken, 1).is_err());
    }
}

/// The start of a JPEG 2000 picture.
fn jpx(width: u32, height: u32, components: u16) -> Vec<u8> {
    let mut data = b"\xFF\x4F\xFF\x51".to_vec();
    data.extend((38 + 3 * components).to_be_bytes());
    data.extend([0, 0]);
    for number in [width, height, 0, 0, width, height, 0, 0] {
        data.extend(number.to_be_bytes());
    }
    data.extend(components.to_be_bytes());
    data.extend([7, 1, 1].repeat(components.into()));
    data
}

/// [`jpx`] with how it is packed: `levels` smaller versions of the picture.
fn scan(width: u32, height: u32, components: u16, levels: u8) -> Vec<u8> {
    let style = [0xFF, 0x52, 0, 12, 0, 0, 0, 1, 1, levels, 4, 4, 0, 0];
    [&jpx(width, height, components)[..], &style].concat()
}

#[test]
fn a_fax_is_still_drawn() {
    // Two black rows of eight dots, as a scanner packs them.
    let data = [0b0010_0110, 0b1010_0010, 0b1110_0000, 0, 1, 0, 0x10];
    let attributes = "/Width 8/Height 2/ImageMask false/BitsPerComponent 1/ColorSpace/DeviceGray\
        /Filter/CCITTFaxDecode/DecodeParms<</K -1/Columns 8/Rows 2>>";
    assert_eq!(drawn(&picture(attributes, &data)).1, [[0; 3]; 4]);
}

/// Each of these made the renderer ask for many gigabytes, which ends the program.
#[test]
fn a_file_that_claims_huge_pictures_is_never_drawn() {
    let rgb = "/ColorSpace/DeviceRGB/BitsPerComponent 8";
    let claims = |width: u32, height: u32| {
        picture(&format!("/Width {width}/Height {height}{rgb}"), b"small")
    };
    assert!(render_one(&claims(16_000, 16_000), 1).is_ok());
    let largest = i32::MAX as u32;
    let inline = |size: &str| {
        let content = format!("q BI {size} /CS /RGB /BPC 8 ID small EI Q");
        pdf("/MediaBox[0 0 200 300]", content.as_bytes(), &[])
    };
    assert!(render_one(&inline("/W 90 /H 90"), 1).is_ok());
    // A page information segment and nothing else.
    let jbig2_data = |side: u32| {
        let start = [0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19];
        [
            &start[..],
            &side.to_be_bytes(),
            &side.to_be_bytes(),
            &[0; 11],
        ]
        .concat()
    };
    let small =
        |filters: &str, data: &[u8]| picture(&format!("/Width 9/Height 9/Filter{filters}"), data);
    let jbig2 = |side: u32| small("/JBIG2Decode", &jbig2_data(side));
    let packed = |filters: &str, data: &[u8]| small(filters, &stored(data));
    assert!(render_one(&jbig2(90), 1).is_ok());
    let wrapped = "[/FlateDecode/JBIG2Decode]";
    assert!(render_one(&packed(wrapped, &jbig2_data(90)), 1).is_ok());
    let predicted = format!("{wrapped}/DecodeParms[<</Predictor 2/Colors 3>> null]");
    // Small enough one by one, but there are 200 colors.
    let decoy = [jpx(90, 90, 3), jpx(2_000, 2_000, 200)].concat();
    let palette = [b"pclr", &scan(13_000, 18_000, 3, 5)[..]].concat();
    for fine in [
        jpx(90, 90, 3),
        jpx(9_000, 9_000, 3),
        jpx(16_000, 16_000, 1),
        // A colored sheet of A0. Only a smaller version of it is unpacked.
        scan(13_000, 18_000, 3, 5),
    ] {
        assert!(render_one(&small("/JPXDecode", &fine), 1).is_ok());
    }
    for hostile in [
        jbig2(17_000),
        claims(17_000, 17_000),
        claims(largest, largest),
        inline("/W 2147483647 /H 2147483647"),
        inline("/Width 17000 /Height 17000"),
        inline("/#57 17000 /H 17000"),
        inline("/W 9 /H 90000 /F /CCF /DP <</K -1 /Columns 3000>>"),
        picture(
            "/Width 1/Height 10000/Filter/CCITTFaxDecode/DecodeParms<</Columns 4000000000>>",
            b"small",
        ),
        picture(
            "/Width 1/Height 10000/Filter[/ASCIIHexDecode/CCITTFaxDecode]\
             /DecodeParms[null<</Columns 4000000000>>]",
            b"00>",
        ),
        packed(wrapped, &jbig2_data(17_000)),
        packed(&predicted, &jbig2_data(90)),
        small("/JPXDecode", &jpx(17_000, 17_000, 1)),
        small("/JPXDecode", &decoy),
        small("/JPXDecode", &scan(13_000, 18_000, 3, 0)),
        small("/JPXDecode", &scan(13_000, 18_000, 5, 5)),
        small("/JPXDecode", &scan(17_000, 17_000, 3, 5)),
        small("/JPXDecode", &palette),
        packed("[/FlateDecode/JPXDecode]", &jpx(60_000, 60_000, 3)),
        // Nobody knows what a picture unpacks to when it is taken for packed data.
        small("[/JPXDecode/FlateDecode]", &jpx(90, 90, 3)),
    ] {
        let shown = String::from_utf8_lossy(&hostile);
        let error = render_one(&hostile, 1).expect_err(&shown).to_string();
        assert!(error.contains("too large"), "{error}");
    }
}

#[test]
fn a_stream_that_unpacks_to_far_more_than_it_holds_is_refused() {
    // Packed twice, 80 MB take less than a kilobyte.
    let bomb = flate(&flate(&vec![b' '; 80_000_000]));
    let twice = "/Filter[/FlateDecode/FlateDecode]";
    let page = "/MediaBox[0 0 200 300]";
    let error = render_one(&pdf(page, b"", &[stream(twice, &bomb)]), 1).unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
    // The same in letters and digits.
    let hex: String = bomb.iter().map(|byte| format!("{byte:02X}")).collect();
    let thrice = "/Filter[/ASCIIHexDecode/FlateDecode/FlateDecode]";
    let error = render_one(&pdf(page, b"", &[stream(thrice, hex.as_bytes())]), 1).unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
    let harmless = stream(thrice, b"789C");
    assert!(render_one(&pdf(page, b"", &[harmless]), 1).is_ok());
    // Pictures may be this large.
    let picture = picture(&format!("/Width 9/Height 9{twice}"), &bomb);
    assert!(render_one(&picture, 1).is_ok());
}

/// The parts of a page are joined, which is more than any of them.
#[test]
fn a_page_is_also_measured_as_a_whole() {
    let page = |parts: &str, more: &[Vec<u8>]| {
        let page = format!("/MediaBox[0 0 200 300]/Contents[{parts}]");
        render_one(&file(&page, more), 1).unwrap()
    };
    let blank = stream("/Filter/FlateDecode", &flate(&vec![b' '; 30_000_000]));
    let once = page("4 0 R", std::slice::from_ref(&blank));
    assert!(matches!(once, PageRender::Rendered(_)));
    let often = page(&"4 0 R ".repeat(3), &[blank]);
    let halves = [
        &b"q BI /W 17000 "[..],
        b"/H 17000 /CS /RGB /BPC 8 ID small EI Q",
    ];
    let picture = page("4 0 R 5 0 R", &halves.map(|half| stream("", half)));
    for refused in [often, picture] {
        let PageRender::Failed { message, .. } = refused else {
            panic!("drawn");
        };
        assert!(message.contains("too large"), "{message}");
    }
}

/// Test threads have the 2 MB stack that the blocking workers have, too.
#[test]
fn deep_nesting_does_not_end_the_program() {
    let page = "/MediaBox[0 0 200 300]/Resources<</XObject<</I 5 0 R>>>>";
    let form = "/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</I 5 0 R>>>>";
    let itself = pdf(page, b"/I Do", &[stream(form, b"/I Do")]);
    let brackets = pdf(page, &b"[".repeat(200_000), &[]);
    let saved = pdf(page, &b"q ".repeat(200_000), &[]);
    for hostile in [itself, brackets, saved] {
        assert!(render_one(&hostile, 1).is_ok());
    }
}
