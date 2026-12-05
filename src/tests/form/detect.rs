//! The blanks of a printed form found: from its words and the lines and
//! boxes it draws, or from a picture of it, a scan; each named from the
//! words beside it, in points from the page's top left, as it is shown.

use super::*;
use crate::fixture;
use crate::sign::Original;
use std::sync::Arc;

fn word(text: &str, rect: [f32; 4]) -> Word {
    Word {
        text: text.into(),
        rect,
    }
}

fn kinds(found: &[Found]) -> Vec<(Kind, &str)> {
    found
        .iter()
        .map(|f| (f.kind.clone(), f.name.as_str()))
        .collect()
}

#[test]
fn a_run_of_underscores_is_a_blank_named_by_the_words_before_it() {
    let words = [
        word("Full", [40., 100., 60., 112.]),
        word("name:", [63., 100., 92., 112.]),
        word("________", [96., 100., 220., 112.]),
    ];
    let found = detect(&words, &Shapes::default());
    assert_eq!(kinds(&found), [(Kind::Text, "Full name")]);
    // Written on the line: its foot at the underscores' foot, above it
    // room for a line of writing.
    let [x0, y0, x1, y1] = found[0].rect;
    assert_eq!((x0, x1, y1), (96., 220., 112.));
    assert!(y0 < 100. && y0 > 85., "{y0}");
}

#[test]
fn a_line_drawn_is_a_blank_unless_it_underlines_words() {
    let words = [
        word("Date", [300., 140., 325., 152.]),
        word("Heading", [40., 20., 120., 34.]),
    ];
    let shapes = Shapes {
        rules: vec![[330., 151.5, 420., 152.5], [40., 35., 120., 36.]],
        boxes: Vec::new(),
    };
    let found = detect(&words, &shapes);
    assert_eq!(kinds(&found), [(Kind::Text, "Date")]);
    let [_, y0, _, y1] = found[0].rect;
    assert!(y1 <= 151.5 && y0 >= 151.5 - 20., "{y0} {y1}");
}

#[test]
fn a_small_square_is_a_check_box_named_by_the_words_beside_it() {
    let words = [
        word("Yes", [62., 200., 80., 210.]),
        word("No", [122., 200., 136., 210.]),
    ];
    let shapes = Shapes {
        boxes: vec![[48., 199., 58., 209.], [108., 199., 118., 209.]],
        rules: Vec::new(),
    };
    let found = detect(&words, &shapes);
    assert_eq!(kinds(&found), [(Kind::Check, "Yes"), (Kind::Check, "No")]);
}

#[test]
fn a_row_of_touching_cells_is_one_comb_and_an_empty_box_a_blank() {
    let words = [
        word("Postcode", [40., 60., 85., 72.]),
        word("Address", [40., 90., 80., 100.]),
    ];
    let cells: Vec<[f32; 4]> = (0..5)
        .map(|i| {
            let x = 90. + 12. * i as f32;
            [x, 58., x + 12., 74.]
        })
        .collect();
    let mut boxes = cells;
    boxes.push([40., 102., 300., 124.]);
    let shapes = Shapes {
        boxes,
        rules: Vec::new(),
    };
    let found = detect(&words, &shapes);
    assert_eq!(
        kinds(&found),
        [(Kind::Comb(5), "Postcode"), (Kind::Text, "Address")]
    );
    assert_eq!(found[0].rect, [90., 58., 150., 74.]);
}

#[test]
fn a_name_repeated_on_a_page_is_numbered() {
    let words = [
        word("Name", [40., 100., 70., 112.]),
        word("_______", [74., 100., 200., 112.]),
        word("Name", [40., 140., 70., 152.]),
        word("_______", [74., 140., 200., 152.]),
    ];
    let found = detect(&words, &Shapes::default());
    let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Name", "Name2"]);
}

#[test]
fn what_has_no_words_beside_it_is_named_by_its_kind() {
    let shapes = Shapes {
        boxes: vec![[48., 199., 58., 209.]],
        rules: vec![[100., 300., 250., 301.]],
    };
    let found = detect(&[], &shapes);
    assert_eq!(
        kinds(&found),
        [(Kind::Check, "Check Box1"), (Kind::Text, "Text1")]
    );
}

#[test]
fn a_printed_form_s_blanks_are_found_where_they_are_shown() {
    let pdf = fixture::printed();
    let found = blanks(Arc::new(pdf), &[0]);
    let page = &found[0];
    let names: Vec<(&Kind, &str)> = page.iter().map(|b| (&b.kind, b.name.as_str())).collect();
    assert_eq!(
        names,
        [
            (&Kind::Text, "Name"),
            (&Kind::Check, "I agree"),
            (&Kind::Text, "Date")
        ]
    );
    // From the page's top: the name is written down to its underscores,
    // about 60 points down, not 60 up.
    let [x0, _, _, y1] = page[0].shown;
    assert!(
        (x0 - 75.).abs() < 2. && (y1 - 62.).abs() < 4.,
        "{:?}",
        page[0].shown
    );
    let [_, y0, _, y1] = page[1].shown;
    assert!(
        (y0 - 91.).abs() < 2. && (y1 - 101.).abs() < 2.,
        "{:?}",
        page[1].shown
    );
    assert!(page.iter().all(|b| b.page == 0));
}

/// A one-page PDF of a picture of `image`, drawn over the whole page.
fn scanned(image: &image::GrayImage) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    let (w, h) = fixture::FRAME;
    let mut doc = Document::load_mem(&fixture::with(&[format!(
        "q {w} 0 0 {h} 0 0 cm /Scan Do Q"
    )]))
    .unwrap();
    let picture = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => i64::from(image.width()), "Height" => i64::from(image.height()),
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
        },
        image.as_raw().clone(),
    ));
    let page = *doc.get_pages().get(&1).unwrap();
    let resources = doc
        .get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"Resources")
        .unwrap()
        .as_dict_mut()
        .unwrap();
    resources.set(
        "XObject",
        dictionary! { "Scan" => Object::Reference(picture) },
    );
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// A scan of a form, two pixels a point: a box to write in, and a line.
fn scan() -> image::GrayImage {
    let (w, h) = fixture::FRAME;
    let mut image =
        image::GrayImage::from_pixel((2. * w) as u32, (2. * h) as u32, image::Luma([235]));
    let ink = image::Luma([20]);
    // The box, 60 to 260 across and 40 to 80 down, in points.
    for x in 120..520 {
        for y in [80, 81, 160, 161] {
            image.put_pixel(x, y, ink);
        }
    }
    for y in 80..162 {
        for x in [120, 121, 518, 519] {
            image.put_pixel(x, y, ink);
        }
    }
    // The line, 60 to 260 across, 150 down.
    for x in 120..520 {
        image.put_pixel(x, 300, ink);
        image.put_pixel(x, 301, ink);
    }
    image
}

#[test]
fn a_scanned_form_s_blanks_are_read_from_its_picture() {
    let pdf = scanned(&scan());
    let found = blanks(Arc::new(pdf), &[0]);
    let page = &found[0];
    let names: Vec<&str> = page.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["Text1", "Text2"], "{page:?}");
    let [x0, y0, x1, y1] = page[0].shown;
    assert!(
        (x0 - 60.).abs() < 3.
            && (y0 - 40.).abs() < 3.
            && (x1 - 260.).abs() < 3.
            && (y1 - 81.).abs() < 3.,
        "{:?}",
        page[0].shown
    );
    let [_, _, _, y1] = page[1].shown;
    assert!((y1 - 150.).abs() < 3., "{:?}", page[1].shown);
}

#[test]
fn a_form_with_fields_has_no_blanks_and_its_fields_are_labelled() {
    use lopdf::{Document, Object, dictionary};
    let pdf = fixture::printed();
    let mut doc = Document::load_mem(&pdf).unwrap();
    let (_, h) = fixture::FRAME;
    // A text field over the name's underscores.
    let field = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx",
        "T" => Object::string_literal("Name"),
        "Rect" => vec![75.into(), Object::Real(h - 62.), 200.into(), Object::Real(h - 45.)],
    });
    let page = *doc.get_pages().get(&1).unwrap();
    doc.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Annots", vec![Object::Reference(field)]);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    let original = Original::read(&out).unwrap();
    // A form with fields is filled in them: what else is printed on it is
    // its instructions' tables and rules, not blanks.
    let data = Arc::new(out);
    let fields = crate::form::read(&original);
    let mut found = Blanks::new(data.clone(), &fields);
    assert!(found.on(0).is_empty());
    // Its fields are told by the words printed beside them.
    assert_eq!(
        labels(data, &fields, &[0]).get(&(0, 0)).map(String::as_str),
        Some("Name")
    );
}

#[test]
fn a_label_on_two_lines_above_is_named_from_its_first() {
    let words = [
        word("1", [40., 80., 46., 90.]),
        word("Full", [48., 80., 70., 90.]),
        word("name.", [72., 80., 100., 90.]),
        word("as", [40., 92., 52., 102.]),
        word("on", [54., 92., 66., 102.]),
        word("record", [68., 92., 100., 102.]),
    ];
    assert_eq!(
        label_for(&words, &[], [40., 108., 300., 122.]),
        "1 Full name as on record"
    );
    // A rule drawn between two lines parts them: the one above it is
    // another's.
    let rule = [30., 90.5, 320., 91.5];
    assert_eq!(
        label_for(&words, &[rule], [40., 108., 300., 122.]),
        "as on record"
    );
}

#[test]
fn a_heading_set_over_a_field_names_it_before_words_to_its_left() {
    let words = [
        word("Social", [212., 60., 240., 68.]),
        word("security", [242., 60., 275., 68.]),
        word("number", [277., 60., 305., 68.]),
        word("the", [40., 72., 60., 82.]),
        word("appropriate", [62., 72., 120., 82.]),
        word("box.", [122., 72., 190., 82.]),
    ];
    let field = [210., 70., 330., 94.];
    assert_eq!(label_for(&words, &[], field), "Social security number");
    // Not set over it, but over another's place, it is not its heading.
    let elsewhere = [250., 70., 330., 94.];
    assert_eq!(label_for(&words, &[], elsewhere), "the appropriate box");
}

#[test]
fn a_tall_field_is_named_by_the_words_left_of_its_first_line() {
    let words = [
        word("Notes", [40., 100., 70., 110.]),
        word("City", [40., 118., 62., 128.]),
        word("and", [64., 118., 80., 128.]),
        word("ZIP", [82., 118., 98., 128.]),
    ];
    assert_eq!(label_for(&words, &[], [104., 98., 300., 140.]), "Notes");
}

#[test]
fn paper_the_scan_s_edge_closes_is_no_box() {
    // A line across the whole page, 30 points down: the paper above it is
    // closed by the edge of the scan, not by the form.
    let (w, h) = fixture::FRAME;
    let mut image = image::RgbaImage::from_pixel(
        (2. * w) as u32,
        (2. * h) as u32,
        image::Rgba([235, 235, 235, 255]),
    );
    for x in 0..image.width() {
        for y in [60, 61] {
            image.put_pixel(x, y, image::Rgba([20, 20, 20, 255]));
        }
    }
    let shapes = crate::form::raster::shapes(&image, 2.);
    assert!(shapes.boxes.is_empty(), "{:?}", shapes.boxes);
    assert_eq!(shapes.rules.len(), 1);
}
