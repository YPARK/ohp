//! The script a typed signature or initials are set in: Great Vibes, by
//! The Great Vibes Pro Project Authors, under the SIL Open Font License
//! 1.1 (`GreatVibes-OFL.txt`), cut to the letters WinAnsi has. Embedded
//! whole in a copy it is put on, some 33 KB, so every reader draws it
//! alike; its letters' widths are kept here, so it is never parsed.

use super::win_ansi;
use lopdf::{Document, ObjectId, Stream, dictionary};
use std::sync::LazyLock;

/// How tall it is set at a scale of 1, in points: about as a signature
/// is written on a line.
pub const SIZE: f32 = 24.;
/// How far its capitals reach above its foot, and its tails below, of
/// its size: the box it is fitted by.
pub const UP: f32 = 0.75;
pub const DOWN: f32 = 0.3;

const FONT: &[u8] = include_bytes!("GreatVibes.ttf");
const NAME: &str = "OHPGVB+GreatVibes-Regular";

/// Each letter's width, in thousandths of its size, from WinAnsi's 32 on.
const WIDTHS: [u16; 224] = [
    171, 312, 206, 801, 452, 624, 610, 106, 532, 512, 553, 343, 215, 404, 205, 501, 458, 303, 392,
    387, 406, 372, 395, 347, 384, 402, 295, 296, 235, 378, 253, 405, 1028, 716, 1047, 714, 1050,
    819, 1053, 702, 1395, 917, 972, 1203, 716, 1336, 1044, 730, 925, 756, 1028, 926, 933, 947, 980,
    1351, 791, 963, 681, 411, 831, 451, 321, 729, 183, 358, 327, 263, 372, 256, 194, 396, 336, 176,
    178, 360, 213, 509, 338, 338, 336, 347, 259, 267, 201, 356, 309, 495, 334, 381, 343, 549, 463,
    508, 373, 0, 539, 0, 352, 0, 472, 556, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 171, 252, 290, 372,
    607, 517, 803, 0, 0, 0, 0, 0, 0, 0, 0, 171, 389, 324, 753, 674, 626, 466, 527, 226, 721, 428,
    616, 812, 0, 721, 221, 324, 361, 287, 258, 183, 326, 405, 254, 201, 238, 316, 603, 523, 531,
    543, 414, 716, 716, 716, 716, 716, 716, 1380, 714, 819, 819, 819, 819, 917, 917, 917, 917,
    1032, 1044, 730, 730, 730, 730, 730, 300, 730, 947, 947, 947, 947, 963, 613, 421, 358, 358,
    358, 358, 358, 358, 438, 263, 256, 256, 256, 256, 176, 176, 176, 176, 310, 338, 338, 338, 338,
    338, 338, 343, 339, 356, 356, 356, 356, 381, 319, 381,
];

/// How wide `text` is set, of its size; a letter WinAnsi lacks as `?`.
pub fn width(text: &str) -> f32 {
    let code = |c: char| win_ansi(c).unwrap_or(b'?');
    let wide = |c: char| f32::from(WIDTHS[usize::from(code(c)).saturating_sub(32)]);
    text.chars().map(wide).sum::<f32>() / 1000.
}

/// The script added to `doc`, as a font its pages can set text in.
pub fn embed(doc: &mut Document) -> ObjectId {
    // Compressed once, as it is put again each time a copy is written.
    static FILE: LazyLock<Stream> = LazyLock::new(|| {
        let mut file = Stream::new(
            dictionary! { "Length1" => FONT.len() as i64 },
            FONT.to_vec(),
        );
        let _ = file.compress();
        file
    });
    let file = doc.add_object(FILE.clone());
    let descriptor = doc.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => NAME,
        // Not symbolic, and a script.
        "Flags" => 32 + 8,
        "FontBBox" => vec![(-491).into(), (-556).into(), 2022.into(), 1153.into()],
        "ItalicAngle" => 0,
        "Ascent" => 851,
        "Descent" => -401,
        "CapHeight" => 750,
        "StemV" => 80,
        "FontFile2" => file,
    });
    doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "TrueType",
        "BaseFont" => NAME,
        "FirstChar" => 32,
        "LastChar" => 255,
        "Widths" => WIDTHS.iter().map(|&w| i64::from(w).into()).collect::<Vec<lopdf::Object>>(),
        "Encoding" => "WinAnsiEncoding",
        "FontDescriptor" => descriptor,
    })
}
