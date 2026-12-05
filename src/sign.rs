//! A PDF signed, as a Fill & Sign tool signs it: a saved picture of a
//! signature, text, as a name or the date, and ✓ ✕ ● marks, each put where
//! it was clicked on a page as it is shown, upright however the page is
//! turned.
//!
//! They are drawn into the pages themselves, as an image, text in
//! Helvetica, which every reader has, and lines, so Acrobat, a browser and
//! a printer show them alike, and a form flattened keeps them. The PDF
//! itself is never changed: they are appended to a copy of it as an
//! incremental update, its own bytes kept as they were, so a digital
//! signature it carries stays valid.
//!
//! The values its form's fields are filled with, as `form` writes them,
//! go in the same update.

use crate::form::detect::{Blank, Kind as BlankKind};
use crate::form::{self, Answer};

mod script;
use crate::write;
use anyhow::{Context, bail};
use image::ImageDecoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, RgbaImage};
use lopdf::{Dictionary, Document, IncrementalDocument, Object, ObjectId, Stream, dictionary};
use std::path::{Path, PathBuf};

/// The box a signature is fitted in, its shape kept, in points: as wide
/// as Acrobat puts one, and as tall as a line written by hand.
pub const SIGNATURE_WIDTH: f32 = 150.;
pub const SIGNATURE_HEIGHT: f32 = 32.;
/// How large text is set, in points.
pub const TEXT_SIZE: f32 = 11.;
/// How large a ✓, ✕ or ● is set, in points.
pub const MARK_SIZE: f32 = 14.;
/// The most pixels the longer side of a signature is kept at.
const MAX_SIDE: u32 = 1200;
/// What is added to a file's name for its signed copy, unless asked.
pub const SIGNED: &str = "signed";

/// What is put on a page.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Signature,
    Text(String),
    /// A name or initials, typed, set in a script as a signature.
    Script(String),
    Check,
    Cross,
    Dot,
}

/// Something put on a page, where, and how large.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub page: usize,
    /// Where it was put, in points from the top left of the page as it is
    /// shown: a signature's or text's left edge, a mark's middle, each
    /// halfway up it.
    pub at: (f32, f32),
    pub what: What,
    /// How much larger than its own size it is drawn.
    pub scale: f32,
}

impl Mark {
    pub fn new(page: usize, at: (f32, f32), what: What) -> Self {
        Mark {
            page,
            at,
            what,
            scale: 1.,
        }
    }
}

impl Mark {
    /// Whether `point`, on `page`, is on it.
    fn covers(&self, page: usize, (x, y): (f32, f32), signature: Option<&Signature>) -> bool {
        let [x0, y0, x1, y1] = bounds(self, signature);
        self.page == page && (x0..=x1).contains(&x) && (y0..=y1).contains(&y)
    }
}

/// The box `mark` covers on its page, as `[left, top, right, bottom]` in
/// points from its top left as shown; text's as wide as Helvetica's
/// letters are, about.
pub fn bounds(mark: &Mark, signature: Option<&Signature>) -> [f32; 4] {
    let (u, v) = mark.at;
    match &mark.what {
        What::Signature => {
            let w = signature.map_or(SIGNATURE_WIDTH * mark.scale, |s| s.width_at(mark.scale));
            let h = signature.map_or(w / 3., |s| s.height_at(w));
            [u, v - h / 2., u + w, v + h / 2.]
        }
        What::Text(t) => {
            let size = TEXT_SIZE * mark.scale;
            let w = 0.55 * size * t.chars().count() as f32;
            [u, v - size / 2., u + w, v + size / 2.]
        }
        What::Script(t) => {
            let size = script::SIZE * mark.scale;
            let h = (script::UP + script::DOWN) * size;
            [u, v - h / 2., u + script::width(t) * size, v + h / 2.]
        }
        _ => {
            let half = MARK_SIZE * mark.scale / 2.;
            [u - half, v - half, u + half, v + half]
        }
    }
}

/// A form field to sign or type in, on a page: a signature's or a
/// text's, not a checkbox's or a button's.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// Its whole name, as `name.first` for a field `first` under `name`.
    pub name: Option<String>,
    /// A signature's field, else a text's.
    pub signature: bool,
    /// Its box, as `bounds` has boxes.
    pub shown: [f32; 4],
}

/// The fields of `form` to sign or type in on `page`, in the order it
/// lists them: text fields, even read-only ones, signed over as on paper,
/// and signature fields not signed.
pub fn fields(form: &[form::FormField], page: usize) -> Vec<Field> {
    let mut out = Vec::new();
    for f in form {
        let signature = match f.kind {
            form::Kind::Signature => true,
            form::Kind::Text { .. } => false,
            _ => continue,
        };
        // Not one to put anything in: a signature field signed already.
        if signature && !f.value.is_empty() {
            continue;
        }
        let name = Some(f.name.clone()).filter(|n| !n.is_empty());
        out.extend(f.widgets.iter().filter(|w| w.page == page).map(|w| Field {
            name: name.clone(),
            signature,
            shown: w.shown,
        }));
    }
    out
}

/// The box, as `bounds` has boxes, of the field of `form` to sign or type
/// in that is at `point` on `page`, as shown, or near it, if one is.
pub fn field_at(form: &[form::FormField], page: usize, point: (f32, f32)) -> Option<[f32; 4]> {
    near(fields(form, page).into_iter().map(|f| f.shown), point)
}

/// Of `boxes`, as `bounds` has boxes, the one `point` is in, else the
/// nearest it is near, if one is.
pub fn near(boxes: impl IntoIterator<Item = [f32; 4]>, (u, v): (f32, f32)) -> Option<[f32; 4]> {
    let away = |p: f32, from: f32, to: f32| (from - p).max(p - to).max(0.);
    boxes
        .into_iter()
        .map(|b @ [x0, y0, x1, y1]| (away(u, x0, x1).hypot(away(v, y0, y1)), b))
        .filter(|(far, _)| *far <= NEAR)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, b)| b)
}

/// `mark` put in the blank printed on the form it is at or near, among
/// `blanks` of its page, if it is: a ✓ ✕ ● in a box to tick, in its
/// middle; a signature or text fitted to a blank to write on; and the
/// blank.
pub fn in_blank<'a>(
    mark: Mark,
    blanks: impl IntoIterator<Item = &'a Blank>,
    signature: Option<&Signature>,
) -> Option<(Mark, &'a Blank)> {
    let ticks = !matches!(mark.what, What::Signature | What::Text(_) | What::Script(_));
    let fitting: Vec<&Blank> = blanks
        .into_iter()
        .filter(|b| b.page == mark.page && ticks == (b.kind == BlankKind::Check))
        .collect();
    let shown = near(fitting.iter().map(|b| b.shown), mark.at)?;
    let blank = *fitting.iter().find(|b| b.shown == shown)?;
    let [x0, y0, x1, y1] = shown;
    let mark = match ticks {
        true => Mark {
            at: ((x0 + x1) / 2., (y0 + y1) / 2.),
            ..mark
        },
        false => fit_to(mark, shown, signature),
    };
    Some((mark, blank))
}

/// How near a field a click is taken to be in it, in points: as on the
/// line a field is drawn above.
const NEAR: f32 = 8.;

/// Where to put `signature`, and at what scale, to fit the field `field`,
/// a box as `bounds` has boxes: as large as it is, a little inside it, its
/// left edge at the field's, halfway up it.
fn fit(signature: &Signature, [x0, y0, x1, y1]: [f32; 4]) -> ((f32, f32), f32) {
    let (w, h) = (x1 - x0, y1 - y0);
    let one = signature.width_at(1.);
    let scale = (0.94 * w / one).min(0.84 * h / signature.height_at(one));
    (
        (x0 + 0.03 * w, (y0 + y1) / 2.),
        scale.clamp(SMALLEST, LARGEST),
    )
}

/// `mark` as it is put: in a form field to sign or type in, if it was put
/// in one or near it, fitted to it, as `fit_to` fits it; else as it is.
/// The field's box, if it was fitted to one.
pub fn place(
    form: &[form::FormField],
    mark: Mark,
    signature: Option<&Signature>,
) -> (Mark, Option<[f32; 4]>) {
    let fits = matches!(mark.what, What::Signature | What::Text(_) | What::Script(_));
    match fits.then(|| field_at(form, mark.page, mark.at)).flatten() {
        Some(field) => (fit_to(mark, field, signature), Some(field)),
        None => (mark, None),
    }
}

/// `mark` fitted to the field `field`, a box as `bounds` has boxes: a
/// signature as `fit` fits it; text at its left edge, halfway up it, no
/// taller than it; anything else as it is.
pub fn fit_to(mark: Mark, field: [f32; 4], signature: Option<&Signature>) -> Mark {
    match (&mark.what, signature) {
        (What::Signature, Some(signature)) => {
            let (at, scale) = fit(signature, field);
            Mark { at, scale, ..mark }
        }
        (What::Script(t), _) => {
            let [x0, y0, x1, y1] = field;
            let (w, h) = (x1 - x0, y1 - y0);
            let one = (script::width(t) * script::SIZE).max(1.);
            let tall = (script::UP + script::DOWN) * script::SIZE;
            let scale = (0.94 * w / one).min(0.9 * h / tall);
            Mark {
                at: (x0 + 0.03 * w, (y0 + y1) / 2.),
                scale: scale.clamp(SMALLEST, LARGEST),
                ..mark
            }
        }
        (What::Text(_), _) => {
            let [x0, y0, _, y1] = field;
            let tallest = 0.7 * (y1 - y0) / TEXT_SIZE;
            Mark {
                at: (x0 + 2., (y0 + y1) / 2.),
                scale: mark.scale.min(tallest),
                ..mark
            }
        }
        _ => mark,
    }
}

/// Which of `marks` is at `point` on `page`: the last put of those there.
pub fn under(
    marks: &[Mark],
    page: usize,
    point: (f32, f32),
    signature: Option<&Signature>,
) -> Option<usize> {
    marks.iter().rposition(|m| m.covers(page, point, signature))
}

impl What {
    /// Which size it is put at.
    pub fn kind(&self) -> Kind {
        match self {
            What::Signature | What::Script(_) => Kind::Signature,
            What::Text(_) => Kind::Text,
            What::Check | What::Cross | What::Dot => Kind::Mark,
        }
    }
}

/// What is put at a size of its own: the signature, text and the date,
/// or a ✓ ✕ ●.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Signature,
    Text,
    Mark,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Signature, Kind::Text, Kind::Mark];

    fn name(self) -> &'static str {
        match self {
            Kind::Signature => "signature",
            Kind::Text => "text",
            Kind::Mark => "mark",
        }
    }
}

/// Smallest and largest a scale is, of each kind's own size.
pub const SMALLEST: f32 = 0.2;
pub const LARGEST: f32 = 6.;

/// How large each kind is put, as a scale of its own size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes([f32; 3]);

impl Default for Sizes {
    fn default() -> Self {
        Sizes([1.; 3])
    }
}

impl Sizes {
    pub fn of(&self, kind: Kind) -> f32 {
        self.0[kind as usize]
    }

    /// Set `kind`'s scale, kept within bounds.
    pub fn set(&mut self, kind: Kind, scale: f32) {
        self.0[kind as usize] = scale.clamp(SMALLEST, LARGEST);
    }
}

/// The sizes kept in `dir`, one kind a line, as `signature 1.32`; each
/// not kept, or not read, its own size.
pub fn sizes(dir: Option<&Path>) -> Sizes {
    let mut sizes = Sizes::default();
    let Some(dir) = dir else {
        return sizes;
    };
    let kept = std::fs::read_to_string(dir.join(SIZES)).unwrap_or_default();
    for (name, scale) in kept.lines().filter_map(|l| l.split_once(' ')) {
        let kind = Kind::ALL.into_iter().find(|k| k.name() == name.trim());
        if let (Some(kind), Ok(scale)) = (kind, scale.trim().parse::<f32>())
            && scale.is_finite()
        {
            sizes.set(kind, scale);
        }
    }
    sizes
}

/// Keep `sizes` in `dir`, to put each kind at next time.
pub fn keep_sizes(dir: Option<&Path>, sizes: &Sizes) {
    let Some(dir) = dir else {
        return;
    };
    let lines: Vec<String> = Kind::ALL
        .into_iter()
        .map(|k| format!("{} {}", k.name(), sizes.of(k)))
        .collect();
    let _ = write(&dir.join(SIZES), lines.join("\n").as_bytes());
}

/// A signature as a picture, the paper it was on made clear and cut away,
/// and as the image a page shows it by, compressed once.
#[derive(Clone, Debug)]
pub struct Signature {
    image: RgbaImage,
    /// Its colours, and how clear each is, if any is.
    colour: Stream,
    mask: Option<Stream>,
}

impl Signature {
    /// The signature in the image at `path`: a PNG with its own clear
    /// background, or a photo or scan of one on paper, upright as a phone
    /// says it took it.
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let mut decoder = image::ImageReader::open(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .with_guessed_format()?
            .into_decoder()
            .with_context(|| format!("cannot read {} as an image", path.display()))?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Signature::of(&image)
    }

    /// The signature in `image`. Where it has no clear pixels of its own,
    /// its paper is made clear: each pixel is as opaque as it is darker
    /// than the paper, the brightest part of the image.
    pub fn of(image: &DynamicImage) -> anyhow::Result<Self> {
        // A phone's photo, ten times the size kept, made smaller first.
        let most = 2 * MAX_SIDE;
        let mut rgba = if image.width().max(image.height()) > most {
            image.resize(most, most, FilterType::Triangle).to_rgba8()
        } else {
            image.to_rgba8()
        };
        let clear = rgba.pixels().any(|p| p[3] < 250);
        if !clear {
            let luma = |p: &image::Rgba<u8>| {
                0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])
            };
            let mut counts = [0usize; 256];
            for p in rgba.pixels() {
                counts[luma(p) as usize] += 1;
            }
            let mut below = rgba.len() / 4 * 95 / 100;
            let paper = counts.iter().position(|&n| {
                let past = n > below;
                below = below.saturating_sub(n);
                past
            });
            let paper = (paper.unwrap_or(255) as f32).max(1.);
            for p in rgba.pixels_mut() {
                let dark = (paper - luma(p)) / paper;
                // Faint shadows and grain clear; ink from a sixth darker on.
                let alpha = ((dark - 0.08) / (0.25 - 0.08)).clamp(0., 1.);
                p[3] = (alpha * 255.).round() as u8;
            }
        }
        // What is clear, one colour: the paper's grain, unseen, would be
        // kept, and compressed, in every copy signed.
        for p in rgba.pixels_mut().filter(|p| p[3] == 0) {
            *p = image::Rgba([0; 4]);
        }
        let mut rgba = crop(&rgba).context("no signature in the image: it is all paper")?;
        if rgba.width().max(rgba.height()) > MAX_SIDE {
            rgba = DynamicImage::ImageRgba8(rgba)
                .resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
                .to_rgba8();
        }
        let image = |space: &str, bytes: Vec<u8>| -> anyhow::Result<Stream> {
            let mut stream = Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => i64::from(rgba.width()),
                    "Height" => i64::from(rgba.height()),
                    "ColorSpace" => space,
                    "BitsPerComponent" => 8,
                },
                bytes,
            );
            stream.compress()?;
            Ok(stream)
        };
        let rgb = rgba.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let colour = image("DeviceRGB", rgb)?;
        let mask = match rgba.pixels().any(|p| p[3] < 255) {
            true => Some(image("DeviceGray", rgba.pixels().map(|p| p[3]).collect())?),
            false => None,
        };
        Ok(Signature {
            image: rgba,
            colour,
            mask,
        })
    }

    pub fn width(&self) -> u32 {
        self.image.width()
    }

    pub fn height(&self) -> u32 {
        self.image.height()
    }

    /// The signature as a PNG, its paper clear.
    pub fn png(&self) -> anyhow::Result<Vec<u8>> {
        let mut out = std::io::Cursor::new(Vec::new());
        self.image.write_to(&mut out, image::ImageFormat::Png)?;
        Ok(out.into_inner())
    }

    /// How tall it is put, `width` points wide.
    pub fn height_at(&self, width: f32) -> f32 {
        width * self.height() as f32 / self.width() as f32
    }

    /// How wide it is put at `scale`: fitted in the box a signature is,
    /// `SIGNATURE_WIDTH` by `SIGNATURE_HEIGHT`, at 1.
    pub fn width_at(&self, scale: f32) -> f32 {
        let wide = self.width() as f32 / self.height() as f32;
        scale * SIGNATURE_WIDTH.min(SIGNATURE_HEIGHT * wide)
    }
}

/// `image` cut to what is not clear in it, with a little room around.
fn crop(image: &RgbaImage) -> Option<RgbaImage> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in image.enumerate_pixels() {
        if p[3] > 24 {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if x0 > x1 {
        return None;
    }
    let room = ((x1 - x0).max(y1 - y0) / 50).max(1);
    let (x0, y0) = (x0.saturating_sub(room), y0.saturating_sub(room));
    let x1 = (x1 + room).min(image.width() - 1);
    let y1 = (y1 + room).min(image.height() - 1);
    Some(image.view(x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

/// The copy of `path` its marks are put in, beside it: its name with
/// `-signed`, or what is asked for in its place, added.
pub fn copy_of(path: &Path, added: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .map_or_else(|| "document".into(), |s| s.to_string_lossy().into_owned());
    // Beside it: no folder, nor `.pdf` twice.
    let added = added.trim().replace('/', "-");
    let cut = added.len().saturating_sub(4);
    let added = match added.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case(".pdf") => &added[..cut],
        _ => &added,
    };
    let added = added.trim_start_matches(['-', '_', ' ']);
    let added = if added.is_empty() { SIGNED } else { added };
    path.with_file_name(format!("{stem}-{added}.pdf"))
}

/// The copy `copy` under the name `name` typed for it, beside it: `.pdf`
/// added if it has none, and a `/` made a `-`; as it is if `name` is
/// blank.
pub fn named(copy: &Path, name: &str) -> PathBuf {
    let name = name.trim();
    if name.is_empty() {
        return copy.to_path_buf();
    }
    let name = name.replace('/', "-");
    match name.to_lowercase().ends_with(".pdf") {
        true => copy.with_file_name(name),
        false => copy.with_file_name(format!("{name}.pdf")),
    }
}

/// The signature kept in `dir`, as `keep` keeps it.
const SIGNATURE: &str = "signature.png";
/// The texts typed, kept in `dir`, one a line, the latest first.
const TYPED: &str = "typed";
/// How large each kind is put, kept in `dir`, as `sizes` reads them.
const SIZES: &str = "sizes";

/// The signature kept to sign with: `$OHP_SIGNATURE`, else the one last
/// picked, kept in `dir`, if there is one.
pub fn kept(dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("OHP_SIGNATURE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(path));
    }
    Some(dir?.join(SIGNATURE)).filter(|p| p.is_file())
}

/// Keep `signature` in `dir` to sign with from now on, its paper clear;
/// where.
pub fn keep(dir: Option<&Path>, signature: &Signature) -> anyhow::Result<PathBuf> {
    let dir = dir.context("no home to keep the signature in")?;
    let path = dir.join(SIGNATURE);
    write(&path, &signature.png()?)?;
    Ok(path)
}

/// The texts typed before, kept in `dir`, the latest first: a name, an
/// address.
pub fn typed(dir: Option<&Path>) -> Vec<String> {
    let Some(path) = dir.map(|dir| dir.join(TYPED)) else {
        return Vec::new();
    };
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Keep `text` first among the texts typed, in `dir`, the ten latest kept.
pub fn remember(dir: Option<&Path>, text: &str) {
    let text = text.trim();
    let Some(dir) = dir else {
        return;
    };
    if text.is_empty() || text.contains('\n') {
        return;
    }
    let mut all = typed(Some(dir));
    all.retain(|t| t != text);
    all.insert(0, text.to_string());
    all.truncate(10);
    let _ = write(&dir.join(TYPED), all.join("\n").as_bytes());
}

/// The initials of `name`: the first letter of each of its words.
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// Today, as `2026-10-31`, in the time zone here, as jiff reads it.
pub fn today() -> String {
    jiff::Zoned::now().date().to_string()
}

/// Whether Helvetica, as PDFs set text without a font of their own, has
/// every letter of `text`.
pub fn settable(text: &str) -> bool {
    text.chars().all(|c| win_ansi(c).is_some())
}

/// `c` as the WinAnsi encoding has it.
fn win_ansi(c: char) -> Option<u8> {
    let code = u32::from(c);
    match c {
        ' '..='~' => Some(code as u8),
        '\u{a0}'..='\u{ff}' => Some(code as u8),
        '€' => Some(0x80),
        '‚' => Some(0x82),
        '„' => Some(0x84),
        '…' => Some(0x85),
        '‘' => Some(0x91),
        '’' => Some(0x92),
        '“' => Some(0x93),
        '”' => Some(0x94),
        '•' => Some(0x95),
        '–' => Some(0x96),
        '—' => Some(0x97),
        _ => None,
    }
}

/// `text` as a PDF string in WinAnsi, a letter Helvetica lacks as `?`.
pub(crate) fn pdf_string(text: &str) -> Vec<u8> {
    let mut out = vec![b'('];
    for c in text.chars() {
        let b = win_ansi(c).unwrap_or(b'?');
        if matches!(b, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b')');
    out
}

/// How a page as it is shown, in points from its top left, maps to the
/// PDF's own space: `a b c d e f`, as `cm` takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View([f32; 6]);

impl View {
    /// The view of a page whose crop box is `[x0, y0, x1, y1]`, turned
    /// `rotate` degrees clockwise as it is shown.
    fn new(cropped: [f32; 4], rotate: i64) -> Self {
        let [x0, y0, x1, y1] = cropped;
        View(match rotate.rem_euclid(360) {
            90 => [0., 1., 1., 0., x0, y0],
            180 => [-1., 0., 0., 1., x1, y0],
            270 => [0., -1., -1., 0., x1, y1],
            _ => [1., 0., 0., -1., x0, y1],
        })
    }

    /// Where the point `(x, y)` of the PDF is shown, as `at` has it turned.
    pub(crate) fn shown(self, (x, y): (f32, f32)) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        let (x, y) = (x - e, y - f);
        let det = a * d - b * c;
        ((d * x - c * y) / det, (a * y - b * x) / det)
    }

    /// The point shown at `(u, v)`.
    fn at(self, (u, v): (f32, f32)) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * u + c * v + e, b * u + d * v + f)
    }

    /// The matrix that draws a `w` by `h` box upright, as shown, its bottom
    /// left shown at `(u, v)`.
    fn upright(self, (u, v): (f32, f32), w: f32, h: f32) -> String {
        let [a, b, c, d, ..] = self.0;
        let (e, f) = self.at((u, v));
        numbers(&[w * a, w * b, -h * c, -h * d, e, f])
    }
}

/// How page `page` of `doc` is shown: its crop box, turned as it says.
pub(crate) fn page_view(doc: &Document, page: ObjectId) -> View {
    let rotate = inherited(doc, page, b"Rotate")
        .and_then(|r| r.as_i64().ok())
        .unwrap_or(0);
    View::new(shown_box(doc, page), rotate)
}

/// `numbers` as a content stream writes them.
pub(crate) fn numbers(numbers: &[f32]) -> String {
    let each = numbers.iter().map(|n| {
        let s = format!("{:.3}", if n.abs() < 0.0005 { 0. } else { *n });
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    });
    each.collect::<Vec<_>>().join(" ")
}

/// A page's attribute, its own or one it inherits from the pages above it.
fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut dict = doc.get_dictionary(page).ok()?;
    for _ in 0..64 {
        if let Ok(value) = dict.get(key) {
            return doc.dereference(value).ok().map(|(_, v)| v);
        }
        let parent = dict.get(b"Parent").and_then(Object::as_reference).ok()?;
        dict = doc.get_dictionary(parent).ok()?;
    }
    None
}

/// `page`'s box `key`, as `MediaBox`, as it has it or takes it from
/// above: `[left, bottom, right, top]`.
pub(crate) fn page_box(doc: &Document, page: ObjectId, key: &[u8]) -> Option<[f32; 4]> {
    let array = inherited(doc, page, key)?.as_array().ok()?;
    let n: Vec<f32> = array
        .iter()
        .filter_map(|o| doc.dereference(o).ok()?.1.as_float().ok())
        .collect();
    let [a, b, c, d] = n[..] else {
        return None;
    };
    Some([a.min(c), b.min(d), a.max(c), b.max(d)])
}

/// The box of `page` that is shown: its crop box within its media box.
pub(crate) fn shown_box(doc: &Document, page: ObjectId) -> [f32; 4] {
    let media = page_box(doc, page, b"MediaBox").unwrap_or([0., 0., 612., 792.]);
    match page_box(doc, page, b"CropBox") {
        Some(c) => [
            c[0].max(media[0]),
            c[1].max(media[1]),
            c[2].min(media[2]),
            c[3].min(media[3]),
        ],
        None => media,
    }
}

/// A PDF to sign, read once, as it was before anything was put on it.
#[derive(Clone, Debug)]
pub struct Original(IncrementalDocument);

impl Original {
    /// The PDF `pdf`, unless it needs a password to open.
    pub fn read(pdf: &[u8]) -> anyhow::Result<Self> {
        let pdf = IncrementalDocument::load_from(pdf).context("cannot read the PDF")?;
        if pdf.get_prev_documents().is_encrypted() {
            bail!("the PDF is locked with a password");
        }
        Ok(Original(pdf))
    }

    /// The PDF as it was read.
    pub(crate) fn doc(&self) -> &Document {
        self.0.get_prev_documents()
    }
}

/// `original` with its form filled with `answers`, and `marks` drawn on
/// its pages, `signature` as each signature, appended to it as an
/// incremental update.
pub fn stamp(
    original: &Original,
    marks: &[Mark],
    answers: &[(String, Answer)],
    signature: Option<&Signature>,
) -> anyhow::Result<Vec<u8>> {
    let mut update = original.0.clone();
    form::fill(&mut update, answers)?;
    let pages = update.get_prev_documents().get_pages();
    let doc = &mut update.new_document;
    let signs = marks.iter().any(|m| m.what == What::Signature);
    let image = match signature {
        Some(s) if signs => Some(add_image(doc, s)),
        None if signs => bail!("no signature to put"),
        _ => None,
    };
    let texts = marks.iter().any(|m| matches!(m.what, What::Text(_)));
    let helvetica = texts.then(|| {
        doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        })
    });
    let scripts = marks.iter().any(|m| matches!(m.what, What::Script(_)));
    let script = scripts.then(|| script::embed(&mut update.new_document));
    for (&n, &page_id) in &pages {
        let on: Vec<&Mark> = marks.iter().filter(|m| m.page + 1 == n as usize).collect();
        if on.is_empty() {
            continue;
        }
        let prev = update.get_prev_documents();
        let view = page_view(prev, page_id);
        let mut ops: Vec<u8> = b"Q\n".to_vec();
        for mark in on {
            draw(&mut ops, view, mark, signature);
        }
        let mut resources = inherited(prev, page_id, b"Resources")
            .and_then(|r| r.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        let mut add = |kind: &[u8], name: &str, id: Option<ObjectId>| {
            let Some(id) = id else {
                return;
            };
            let mut named = resources
                .get(kind)
                .ok()
                .and_then(|o| prev.dereference(o).ok())
                .and_then(|(_, o)| o.as_dict().ok())
                .cloned()
                .unwrap_or_default();
            named.set(name, Object::Reference(id));
            resources.set(kind, Object::Dictionary(named));
        };
        add(b"XObject", "OhpSignature", image);
        add(b"Font", "OhpHelvetica", helvetica);
        add(b"Font", "OhpScript", script);
        let mut contents: Vec<Object> = match prev.get_dictionary(page_id)?.get(b"Contents") {
            Ok(Object::Reference(id)) => match prev.get_object(*id) {
                Ok(Object::Array(parts)) => parts.clone(),
                _ => vec![Object::Reference(*id)],
            },
            Ok(Object::Array(parts)) => parts.clone(),
            _ => Vec::new(),
        };
        let doc = &mut update.new_document;
        let before = doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
        let mut after = Stream::new(Dictionary::new(), ops);
        let _ = after.compress();
        let after = doc.add_object(after);
        contents.insert(0, Object::Reference(before));
        contents.push(Object::Reference(after));
        update.opt_clone_object_to_new_document(page_id)?;
        let page = update.new_document.get_object_mut(page_id)?.as_dict_mut()?;
        page.set("Resources", Object::Dictionary(resources));
        page.set("Contents", Object::Array(contents));
    }
    let mut out = Vec::new();
    update.save_to(&mut out)?;
    Ok(out)
}

/// Draw `mark` as `view` shows its page.
fn draw(ops: &mut Vec<u8>, view: View, mark: &Mark, signature: Option<&Signature>) {
    let (u, v) = mark.at;
    match &mark.what {
        What::Signature => {
            let Some(s) = signature else {
                return;
            };
            let w = s.width_at(mark.scale);
            let h = s.height_at(w);
            let cm = view.upright((u, v + h / 2.), w, h);
            ops.extend(format!("q {cm} cm /OhpSignature Do Q\n").bytes());
        }
        What::Text(t) => {
            let size = TEXT_SIZE * mark.scale;
            // Halfway up a capital is about a third of the size above its foot.
            let tm = view.upright((u, v + size * 0.35), size, size);
            ops.extend(format!("q 0 g BT /OhpHelvetica 1 Tf {tm} Tm ").bytes());
            ops.extend_from_slice(&pdf_string(t));
            ops.extend(b" Tj ET Q\n");
        }
        What::Script(t) => {
            let size = script::SIZE * mark.scale;
            let top = v - (script::UP + script::DOWN) * size / 2.;
            let tm = view.upright((u, top + script::UP * size), size, size);
            ops.extend(format!("q 0 g BT /OhpScript 1 Tf {tm} Tm ").bytes());
            ops.extend_from_slice(&pdf_string(t));
            ops.extend(b" Tj ET Q\n");
        }
        tick => {
            // Drawn, not set in ZapfDingbats, which not every reader has:
            // in a box a unit square, upright and centred where it was put.
            let size = MARK_SIZE * mark.scale;
            let cm = view.upright((u - size / 2., v + size / 2.), size, size);
            let path: &[u8] = match tick {
                What::Check => b"0.12 w 1 J 1 j 0.12 0.5 m 0.4 0.18 l 0.9 0.88 l S",
                What::Cross => b"0.12 w 1 J 0.15 0.15 m 0.85 0.85 l 0.15 0.85 m 0.85 0.15 l S",
                _ => {
                    b"0.5 0.82 m 0.68 0.82 0.82 0.68 0.82 0.5 c 0.82 0.32 0.68 0.18 0.5 0.18 c \
                       0.32 0.18 0.18 0.32 0.18 0.5 c 0.18 0.68 0.32 0.82 0.5 0.82 c f"
                }
            };
            ops.extend(format!("q {cm} cm 0 g 0 G ").bytes());
            ops.extend_from_slice(path);
            ops.extend(b" Q\n");
        }
    }
}

/// `signature` as an image the pages can show, its clear parts a soft mask.
fn add_image(doc: &mut Document, signature: &Signature) -> ObjectId {
    let mut colour = signature.colour.clone();
    if let Some(mask) = &signature.mask {
        let mask = doc.add_object(mask.clone());
        colour.dict.set("SMask", Object::Reference(mask));
    }
    doc.add_object(colour)
}

#[cfg(test)]
#[path = "tests/sign.rs"]
mod tests;
