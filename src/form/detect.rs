//! The blanks a printed form asks to be filled, where it has no fields:
//! runs of underscores, lines, empty boxes, rows of comb cells and small
//! squares to tick, each named from the words beside it, as Acrobat names
//! the fields it finds. They are found, not added: they are where a
//! signature, text or a mark is fitted, as in a field.
//!
//! `detect` finds them in a page's words and the shapes it draws, read by
//! hayro as it renders the page; on a scan, a page that is a picture, the
//! shapes are read from the page rendered (`raster`), and the words from
//! its text, if it has been read for some. Everything is in points from
//! the page's top left, as it is shown.
//!
//! After PdfCraft's automatic field detection (Apache-2.0).

use super::{FormField, Kind as FieldKind, raster};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A word on the page, and its box.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub rect: [f32; 4],
}

/// The shapes a page draws: rectangles, and lines across it, each a box.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shapes {
    pub boxes: Vec<[f32; 4]>,
    pub rules: Vec<[f32; 4]>,
}

/// What a blank asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    Check,
    /// A row of touching cells, a letter in each.
    Comb(usize),
}

/// A blank found on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub kind: Kind,
    pub rect: [f32; 4],
    pub name: String,
}

/// A blank of a page of the PDF.
#[derive(Clone, Debug, PartialEq)]
pub struct Blank {
    pub kind: Kind,
    pub page: usize,
    pub shown: [f32; 4],
    pub name: String,
}

/// The most rectangles looked at, for combs, check boxes and empty boxes:
/// a page of many more draws a picture in them, not a form.
pub(super) const MAX_BOXES: usize = 2000;

/// The most lines of a paragraph above a blank it is named from.
const MAX_LABEL_LINES: usize = 3;
/// A line above a blank starting this near its left edge, in points, is
/// its heading.
const HEADING_ALIGNED: f32 = 6.;
/// The most gap, in points, within a heading's words, and between it and
/// what it is set over.
const HEADING_GAP: f32 = 12.;
/// How tall a line of a field of many is, in points.
const FIRST_LINE: f32 = 14.;

/// A page is a scan when its pictures cover at least this much of it.
const SCANNED: f64 = 0.5;
/// Pixels a point a scan is rendered at to read its lines.
const SCAN_SCALE: f32 = 2.;

/// The words of each of `pages` of the PDF `data`, as blanks are named
/// from; none for a page not read.
fn words_of(data: Arc<Vec<u8>>, pages: &[usize]) -> Vec<Option<Vec<Word>>> {
    let texts = crate::text::of_each(data, pages);
    let words = |text: crate::text::Page| {
        let all = text.form_words().into_iter().map(|(text, r)| Word {
            text,
            rect: [r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32],
        });
        all.collect()
    };
    texts.into_iter().map(|t| t.map(words)).collect()
}

/// What is printed beside each of `fields` on each of `pages` of the PDF
/// `data`, to tell a field by when its name says nothing: by the field's
/// place in `fields` and the page, for its first box there.
pub fn labels(
    data: Arc<Vec<u8>>,
    fields: &[FormField],
    pages: &[usize],
) -> HashMap<(usize, usize), String> {
    let mut out = HashMap::new();
    let drawn = super::drawn::of_each(data.clone(), pages);
    for ((&page, words), drawn) in pages.iter().zip(words_of(data, pages)).zip(drawn) {
        let Some(words) = words else {
            continue;
        };
        let rules = drawn.map(|(shapes, _)| shapes.rules).unwrap_or_default();
        let ticked = |f: &FormField| matches!(f.kind, FieldKind::Check | FieldKind::Radio);
        let squares: Vec<[f32; 4]> = (fields.iter().filter(|f| ticked(f)))
            .flat_map(|f| &f.widgets)
            .filter(|w| w.page == page)
            .map(|w| w.shown)
            .collect();
        for (i, f) in fields.iter().enumerate() {
            let Some(w) = f.widgets.iter().find(|w| w.page == page) else {
                continue;
            };
            let label = match ticked(f) {
                true => checkbox_label(&words, w.shown, &squares, &mut HashSet::new()),
                false => label_for(&words, &rules, w.shown),
            };
            if !label.is_empty() {
                out.insert((i, page), label);
            }
        }
    }
    out
}

/// The blanks of each of `pages` of the PDF `data`, a form with no fields,
/// each named apart from the others on its page, as a page is looked at
/// alone.
pub fn blanks(data: Arc<Vec<u8>>, pages: &[usize]) -> Vec<Vec<Blank>> {
    let texts = words_of(data.clone(), pages);
    let drawn = super::drawn::of_each(data.clone(), pages);
    let mut out = Vec::new();
    for ((&page, text), drawn) in pages.iter().zip(texts).zip(drawn) {
        let (Some(words), Some((shapes, pictured))) = (text, drawn) else {
            out.push(Vec::new());
            continue;
        };
        let shapes = match pictured >= SCANNED {
            true => scanned(data.clone(), page),
            false => shapes,
        };
        let found = detect(&words, &shapes);
        out.push(
            found
                .into_iter()
                .map(|f| Blank {
                    kind: f.kind,
                    page,
                    shown: f.rect,
                    name: f.name,
                })
                .collect(),
        );
    }
    out
}

/// The blanks printed on a PDF, each page's looked for once it is asked
/// for: none on a form with fields, as it is filled in them, and what else
/// it prints is its instructions' tables and rules.
pub struct Blanks {
    data: Arc<Vec<u8>>,
    fields: bool,
    pages: HashMap<usize, Vec<Blank>>,
}

impl Blanks {
    /// The blanks of the PDF `data`, whose form has the fields `form`.
    pub fn new(data: Arc<Vec<u8>>, form: &[FormField]) -> Self {
        Self {
            data,
            fields: !form.is_empty(),
            pages: HashMap::new(),
        }
    }

    /// Look on each of `pages` not looked on yet, together.
    fn look(&mut self, pages: &[usize]) {
        if self.fields {
            return;
        }
        let new: Vec<usize> = (pages.iter().copied())
            .filter(|p| !self.pages.contains_key(p))
            .collect();
        let found = blanks(self.data.clone(), &new);
        self.pages.extend(new.into_iter().zip(found));
    }

    /// The blanks of `page`.
    pub fn on(&mut self, page: usize) -> &[Blank] {
        self.look(&[page]);
        self.pages.get(&page).map_or(&[], Vec::as_slice)
    }

    /// The first blank named `name` on `pages`, looked on in order.
    pub fn named(&mut self, name: &str, pages: &[usize]) -> Option<&Blank> {
        self.look(pages);
        (pages.iter())
            .filter_map(|p| self.pages.get(p))
            .flatten()
            .find(|b| b.name == name)
    }
}

/// The shapes of page `page` of the PDF `data`, a scan, read from it
/// rendered.
fn scanned(data: Arc<Vec<u8>>, page: usize) -> Shapes {
    let image = crate::render::caught(|| {
        let pdf = hayro::hayro_syntax::Pdf::new(data).ok()?;
        let pages = pdf.pages();
        let one = pages.get(page)?;
        let (cache, settings) = (hayro::RenderCache::new(), Default::default());
        crate::render::raster(one, &cache, &settings, SCAN_SCALE, SCAN_SCALE)
    });
    image.map_or_else(Shapes::default, |image| raster::shapes(&image, SCAN_SCALE))
}

/// The blanks among `words` and `shapes`, in the order the page is read:
/// each named from the words beside it, else by its kind, apart from the
/// others on the page.
pub fn detect(words: &[Word], shapes: &Shapes) -> Vec<Found> {
    let boxes = &shapes.boxes[..shapes.boxes.len().min(MAX_BOXES)];
    let mut out: Vec<Found> = Vec::new();
    let push = |kind: Kind, rect: [f32; 4], name: String, out: &mut Vec<Found>| {
        let over = |r: &[f32; 4]| overlap(*r, rect);
        if out.iter().map(|f| &f.rect).any(over) {
            return;
        }
        out.push(Found { kind, rect, name });
    };
    let underscores = |w: &Word| w.text.chars().count() >= 3 && w.text.chars().all(|c| c == '_');
    let (blanks, labels): (Vec<&Word>, Vec<&Word>) = words.iter().partition(|w| underscores(w));
    let labels: Vec<Word> = labels.into_iter().cloned().collect();
    // Underscores: written on, above them.
    for b in blanks {
        let h = (b.rect[3] - b.rect[1]).max(10.);
        let rect = [
            b.rect[0],
            b.rect[3] - (h * 1.4).clamp(12., 22.),
            b.rect[2],
            b.rect[3],
        ];
        push(
            Kind::Text,
            rect,
            label_for(&labels, &shapes.rules, rect),
            &mut out,
        );
    }
    // Comb cells, before check boxes, so each cell is not one.
    for (rect, cells) in combs(boxes) {
        if labels.iter().any(|w| overlap(w.rect, rect)) {
            continue;
        }
        push(
            Kind::Comb(cells),
            rect,
            label_for(&labels, &shapes.rules, rect),
            &mut out,
        );
    }
    // Small squares: check boxes, named by the words beside them.
    let mut squares: Vec<[f32; 4]> = Vec::new();
    for r in boxes {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        let square =
            (5. ..=20.).contains(&w) && (5. ..=20.).contains(&h) && (w / h - 1.).abs() < 0.25;
        if square
            && !out
                .iter()
                .map(|f| &f.rect)
                .chain(&squares)
                .any(|e| overlap(*e, *r))
        {
            squares.push(*r);
        }
    }
    let squares = reading_order(squares, |r| *r);
    let mut used = HashSet::new();
    for r in &squares {
        let name = checkbox_label(&labels, *r, &squares, &mut used);
        push(Kind::Check, *r, name, &mut out);
    }
    // Empty boxes large enough to write in.
    for r in boxes {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        let empty = !labels.iter().any(|x| overlap(x.rect, *r));
        if w >= 40. && (12. ..=60.).contains(&h) && empty {
            let inner = [r[0] + 1., r[1] + 1., r[2] - 1., r[3] - 1.];
            push(
                Kind::Text,
                inner,
                label_for(&labels, &shapes.rules, *r),
                &mut out,
            );
        }
    }
    // Lines: written on, above them, unless they underline words.
    for r in &shapes.rules {
        if r[2] - r[0] < 40. {
            continue;
        }
        let rect = [r[0], r[1] - 17., r[2], r[1] - 1.];
        if labels.iter().any(|x| overlap(x.rect, rect)) {
            continue;
        }
        push(
            Kind::Text,
            rect,
            label_for(&labels, &shapes.rules, rect),
            &mut out,
        );
    }
    let mut out = reading_order(out, |f| f.rect);
    // Each its own name: repeats numbered, the unnamed by their kind.
    let mut names: HashSet<String> = HashSet::new();
    for f in &mut out {
        let base = match (f.name.is_empty(), &f.kind) {
            (false, _) => f.name.clone(),
            (true, Kind::Check) => "Check Box".into(),
            (true, _) => "Text".into(),
        };
        let mut name = if f.name.is_empty() {
            format!("{base}1")
        } else {
            base.clone()
        };
        let mut n = 1;
        while names.contains(&name) {
            n += 1;
            name = format!("{base}{n}");
        }
        names.insert(name.clone());
        f.name = name;
    }
    out
}

/// Halfway down a box.
fn mid(r: [f32; 4]) -> f32 {
    (r[1] + r[3]) / 2.
}

/// Whether two boxes overlap by more than a point each way.
fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] - 1. && b[0] < a[2] - 1. && a[1] < b[3] - 1. && b[1] < a[3] - 1.
}

/// Words made a name: letters, digits, spaces, `-` and `/`, no colon.
fn clean(label: &str) -> String {
    let kept: String = label
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '/') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let words = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    words
        .chars()
        .take(40)
        .collect::<String>()
        .trim()
        .to_string()
}

/// The name for a blank or field at `rect`: a heading set over it, at
/// its left edge; else the words before its first line, back to a wide
/// gap; else the paragraph just above it. A rule drawn in `rules` parts
/// what is above it from what is below.
fn label_for(words: &[Word], rules: &[[f32; 4]], rect: [f32; 4]) -> String {
    let over = |w: &Word| w.rect[0] < rect[2] && w.rect[2] > rect[0] - 4.;
    // Whether a rule runs between `top` and `bottom`, down the page, across
    // the words `w`.
    let parted = |w: &Word, top: f32, bottom: f32| {
        (rules.iter())
            .any(|r| mid(*r) > top && mid(*r) < bottom && r[0] < w.rect[2] && r[2] > w.rect[0])
    };
    let line_above = |below: f32, gap: f32| {
        (words.iter())
            .filter(|w| over(w) && w.rect[3] <= below + 1. && below - w.rect[3] < gap)
            .filter(|w| !parted(w, w.rect[3], below))
            .map(|w| mid(w.rect))
            .max_by(f32::total_cmp)
    };
    let on_line = |y: f32| {
        let mut on: Vec<&Word> = (words.iter())
            .filter(|w| (mid(w.rect) - y).abs() < 3. && over(w))
            .collect();
        on.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        on
    };
    let Some(y) = line_above(rect[1], 24.) else {
        return left_of(words, rect);
    };
    // A heading: a run of words of its own, close over it, begun at its
    // left edge; read to its end.
    let mut run: Vec<&Word> = (words.iter())
        .filter(|w| (mid(w.rect) - y).abs() < 3.)
        .collect();
    run.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    let first = run.iter().position(|w| over(w)).unwrap_or(0);
    let parted_at = |i: usize| run[i].rect[0] - run[i - 1].rect[2] > HEADING_GAP;
    let start = (1..=first).rev().find(|&i| parted_at(i)).unwrap_or(0);
    let end = (start + 1..run.len())
        .find(|&i| parted_at(i))
        .unwrap_or(run.len());
    let close = rect[1] - run[first].rect[3] < HEADING_GAP;
    let heading = close && (run[start].rect[0] - rect[0]).abs() < HEADING_ALIGNED;
    if !heading {
        let name = left_of(words, rect);
        if !name.is_empty() {
            return name;
        }
    }
    // The lines of its paragraph above it, up from the nearest, to read
    // from its first.
    let mut lines = vec![match heading {
        true => run[start..end].to_vec(),
        false => on_line(y),
    }];
    while lines.len() < MAX_LABEL_LINES {
        let tall = lines[0]
            .iter()
            .map(|w| w.rect[3] - w.rect[1])
            .fold(0., f32::max);
        let top = lines[0]
            .iter()
            .map(|w| w.rect[1])
            .fold(f32::INFINITY, f32::min);
        let Some(y) = line_above(top, tall * 0.6) else {
            break;
        };
        lines.insert(0, on_line(y));
    }
    let all = lines.iter().flatten().map(|w| w.text.as_str());
    clean(&all.collect::<Vec<_>>().join(" "))
}

/// The words before `rect`, back to a wide gap: on its line, or the
/// first of its lines if it is tall enough for many.
fn left_of(words: &[Word], rect: [f32; 4]) -> String {
    let h = (rect[3] - rect[1]).max(8.);
    let (line, at) = match h > 2. * FIRST_LINE {
        true => (FIRST_LINE, rect[1] + FIRST_LINE / 2.),
        false => (h, mid(rect)),
    };
    let same_line = |w: &Word| (mid(w.rect) - at).abs() < line.max(10.) * 0.7;
    let mut left: Vec<&Word> = words
        .iter()
        .filter(|w| same_line(w) && w.rect[2] <= rect[0] + 1. && rect[0] - w.rect[2] < 250.)
        .collect();
    left.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    let mut picked: Vec<&str> = Vec::new();
    let mut x = rect[0];
    for w in left.iter().rev() {
        if (x - w.rect[2] > 24. && !picked.is_empty()) || w.text.chars().all(|c| c == '_') {
            break;
        }
        picked.insert(0, &w.text);
        x = w.rect[0];
    }
    clean(&picked.join(" "))
}

/// The name for a check box at `rect`, among `boxes` on its line: the
/// nearer of the words to its right and to its left, each up to the next
/// box, the words `used` by another left to it.
fn checkbox_label(
    words: &[Word],
    rect: [f32; 4],
    boxes: &[[f32; 4]],
    used: &mut HashSet<usize>,
) -> String {
    let h = (rect[3] - rect[1]).max(8.);
    let same_line = |r: [f32; 4]| (mid(r) - mid(rect)).abs() < h.max(r[3] - r[1]).max(10.) * 0.7;
    let has_content = |w: &Word| !clean(&w.text).is_empty();
    let others = || {
        boxes
            .iter()
            .copied()
            .filter(|b| *b != rect && same_line(*b))
    };
    let before = others()
        .filter(|b| b[2] <= rect[0] + 1.)
        .map(|b| b[2])
        .fold(f32::NEG_INFINITY, f32::max);
    let after = others()
        .filter(|b| b[0] >= rect[2] - 1.)
        .map(|b| b[0])
        .fold(f32::INFINITY, f32::min);
    let line_words = |keep: &dyn Fn(&Word) -> bool| {
        let mut on: Vec<(usize, &Word)> = (words.iter().enumerate())
            .filter(|(i, w)| !used.contains(i) && same_line(w.rect) && keep(w))
            .collect();
        on.sort_by(|a, b| a.1.rect[0].total_cmp(&b.1.rect[0]));
        on
    };
    // To its left, nearest first, back to a gap, underscores or a label's colon.
    let mut left: Vec<(usize, &Word)> = Vec::new();
    let (mut x, mut any) = (rect[0], false);
    let near_left = |w: &Word| {
        w.rect[2] <= rect[0] + 1. && rect[0] - w.rect[2] < 200. && w.rect[0] >= before - 1.
    };
    for (i, w) in line_words(&near_left).into_iter().rev() {
        let colon = any && w.text.trim_end().ends_with(':');
        if x - w.rect[2] > 24. || w.text.chars().all(|c| c == '_') || colon {
            break;
        }
        any |= has_content(w);
        left.push((i, w));
        x = w.rect[0];
    }
    left.reverse();
    let left = match (
        left.iter().find(|(_, w)| has_content(w)),
        left.iter().rev().find(|(_, w)| has_content(w)),
    ) {
        (Some((_, first)), Some((_, last))) => {
            let text = clean(
                &left
                    .iter()
                    .map(|(_, w)| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            let gap = (rect[0] - last.rect[2]).max(0.);
            let colon = last.text.trim_end().ends_with(':');
            (!text.is_empty() && gap <= (first.rect[0] - before).max(0.))
                .then_some((text, gap, colon, left))
        }
        _ => None,
    };
    // To its right, up to the next box, or the gap nearer it.
    let mut right: Vec<(usize, &Word)> = Vec::new();
    let (mut x, mut any) = (rect[2], false);
    let near_right = |w: &Word| {
        w.rect[0] >= rect[2] - 1. && w.rect[0] - rect[2] < 200. && w.rect[2] <= after + 1.
    };
    for (i, w) in line_words(&near_right) {
        let nearer_next = any && (after - w.rect[2]).max(0.) < w.rect[0] - x;
        if w.rect[0] - x > 24. || w.text.chars().all(|c| c == '_') || nearer_next {
            break;
        }
        any |= has_content(w);
        right.push((i, w));
        x = w.rect[2];
    }
    let right = match (
        right.iter().find(|(_, w)| has_content(w)),
        right.iter().rev().find(|(_, w)| has_content(w)),
    ) {
        (Some((_, first)), Some((_, last))) => {
            let text = clean(
                &right
                    .iter()
                    .map(|(_, w)| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            let gap = (first.rect[0] - rect[2]).max(0.);
            let next_gap = (after - last.rect[2]).max(0.);
            (!text.is_empty() && gap <= next_gap).then_some((text, gap, next_gap, right))
        }
        _ => None,
    };
    let chosen = match (left, right) {
        (Some((lt, l_gap, colon, lw)), Some((rt, r_gap, next_gap, rw))) => {
            match !colon && (l_gap < r_gap || (next_gap <= 24. && l_gap <= r_gap)) {
                true => Some((lt, lw)),
                false => Some((rt, rw)),
            }
        }
        (Some((lt, _, _, lw)), None) => Some((lt, lw)),
        (None, Some((rt, _, _, rw))) => Some((rt, rw)),
        (None, None) => None,
    };
    let Some((text, picked)) = chosen else {
        return String::new();
    };
    used.extend(picked.iter().map(|(i, _)| *i));
    text
}

/// Rows of touching cells of one size, two or more: each row's box, and
/// how many cells.
fn combs(boxes: &[[f32; 4]]) -> Vec<([f32; 4], usize)> {
    let mut seen = HashSet::new();
    let cells: Vec<[f32; 4]> = boxes
        .iter()
        .copied()
        .filter(|r| {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            (5. ..=30.).contains(&w) && (8. ..=40.).contains(&h) && w <= h * 1.2
        })
        .filter(|r| seen.insert(r.map(f32::to_bits)))
        .collect();
    // `b` is the cell after `a`: as large, its left side on a's right.
    let follows = |a: &[f32; 4], b: &[f32; 4]| {
        (b[0] - a[2]).abs() <= 1.
            && (b[1] - a[1]).abs() <= 0.5
            && (b[3] - a[3]).abs() <= 0.5
            && ((b[2] - b[0]) - (a[2] - a[0])).abs() <= 0.5
    };
    let mut out = Vec::new();
    for first in &cells {
        if cells.iter().any(|a| follows(a, first)) {
            continue;
        }
        let (mut last, mut n) = (first, 1);
        while let Some(b) = cells.iter().find(|b| follows(last, b))
            && n < cells.len()
        {
            last = b;
            n += 1;
        }
        if n >= 2 {
            out.push(([first[0], first[1], last[2], first[3]], n));
        }
    }
    out
}

/// `items` in the order a page is read: rows from its top, each from the
/// left, a row those within 8 points down of its first.
fn reading_order<T>(mut items: Vec<T>, rect_of: impl Fn(&T) -> [f32; 4]) -> Vec<T> {
    items.sort_by(|a, b| mid(rect_of(a)).total_cmp(&mid(rect_of(b))));
    let mut rows = Vec::with_capacity(items.len());
    let (mut row, mut start) = (0, f32::NEG_INFINITY);
    for item in &items {
        if mid(rect_of(item)) - start > 8. {
            row += 1;
            start = mid(rect_of(item));
        }
        rows.push(row);
    }
    let mut keyed: Vec<(usize, T)> = rows.into_iter().zip(items).collect();
    keyed.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(rect_of(&a.1)[0].total_cmp(&rect_of(&b.1)[0]))
    });
    keyed.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
#[path = "../tests/form/detect.rs"]
mod tests;
