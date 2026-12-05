//! The lines and boxes of a scanned form, read from a picture of the page,
//! as `detect` reads them from a page that draws them:
//!
//! - Ink is a pixel clearly darker than the paper around it, so the
//!   uneven paper of a scan or a photo still reads as paper.
//! - Lines are straight runs of ink, across or down, short gaps bridged.
//! - A box is a patch of paper the lines enclose, near a rectangle: where
//!   to write in it is all of it when it is empty, else its largest band
//!   of empty rows, or of columns, beside a label printed in it.
//! - A line across that is not a box's side is a line to write on.
//!
//! In points from the page's top left. After PdfCraft's (Apache-2.0).

use super::detect::Shapes;
use image::RgbaImage;

/// The largest picture read, in pixels: about A3 at 200 dpi.
const MAX_PIXELS: usize = 12_000_000;
/// The shortest run of ink that is a line, in points: a check box's side.
const MIN_LINE: f32 = 4.;
/// Gaps up to this long in a line are bridged, in points.
const GAP: f32 = 1.;
/// A line thicker than this, in points, is a dark area.
const MAX_THICKNESS: f32 = 3.;
/// The shortest line to write on, in points.
const MIN_RULE: f32 = 20.;
/// A box fills at least this much of the rectangle around it.
const RECTANGULAR: f32 = 0.75;
/// A box taller than this, in points, frames a part of the form.
const MAX_BOX_HEIGHT: f32 = 120.;
/// The most boxes, and lines, kept.
const MAX_SHAPES: usize = 4000;

/// The boxes and lines of `image`, the page rendered `per_pt` pixels a
/// point; none if it is too large or too small to read.
pub fn shapes(image: &RgbaImage, per_pt: f32) -> Shapes {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let valid = w >= 8 && h >= 8 && (0.25..=20.).contains(&per_pt) && w * h <= MAX_PIXELS;
    if !valid {
        return Shapes::default();
    }
    let grey: Vec<u8> = image
        .pixels()
        .map(|p| {
            let (r, g, b) = (u32::from(p[0]), u32::from(p[1]), u32::from(p[2]));
            ((r * 77 + g * 150 + b * 29) >> 8) as u8
        })
        .collect();
    let ink = ink(&grey, w, h, per_pt);
    let px = |pt: f32| (pt * per_pt).round().max(1.) as usize;
    let (min_line, gap) = (px(MIN_LINE), px(GAP));
    let across = runs(&ink, w, h, min_line, gap, true);
    let down = runs(&ink, w, h, min_line, gap, false);
    // A pixel thicker, so a hairline crack at a corner still encloses.
    let lines: Vec<bool> = across.iter().zip(&down).map(|(a, b)| *a || *b).collect();
    let lines = dilate(&lines, w, h);
    let pt = |v: usize| v as f32 / per_pt;
    let mut out = Shapes::default();
    for [x0, y0, x1, y1] in enclosed(&lines, &ink, w, h, per_pt)
        .into_iter()
        .take(MAX_SHAPES)
    {
        out.boxes.push([pt(x0), pt(y0), pt(x1), pt(y1)]);
    }
    let tol = px(2.);
    // Whether a line down passes column `x` of a line across.
    let closed = |x: usize, l: &Component| {
        (l.y0.saturating_sub(tol)..(l.y1 + tol).min(h))
            .any(|y| (x.saturating_sub(tol)..(x + tol + 1).min(w)).any(|x| down[y * w + x]))
    };
    for l in components(&across, w, h) {
        let len = l.x1 - l.x0;
        let thick = l.count as f32 / len.max(1) as f32;
        if (len as f32) < MIN_RULE * per_pt || thick > MAX_THICKNESS * per_pt {
            continue;
        }
        let y = l.y_sum as f32 / l.count.max(1) as f32;
        // The scan's own edge is no line of the form; nor a box's side.
        if y < tol as f32
            || y > h.saturating_sub(tol) as f32
            || (closed(l.x0, &l) && closed(l.x1 - 1, &l))
        {
            continue;
        }
        if out.rules.len() < MAX_SHAPES {
            let half = thick / 2.;
            out.rules
                .push([pt(l.x0), (y - half) / per_pt, pt(l.x1), (y + half) / per_pt]);
        }
    }
    out
}

/// Which pixels are ink: darker than four fifths of the mean of those
/// within about 10 points, or dark outright.
fn ink(grey: &[u8], w: usize, h: usize, per_pt: f32) -> Vec<bool> {
    let r = ((10. * per_pt).round() as usize).clamp(2, 200);
    // A box mean, rows first, then columns.
    let mut rows = vec![0u32; w * h];
    for y in 0..h {
        let line = &grey[y * w..(y + 1) * w];
        let mut sum: u32 = line.iter().take(r + 1).map(|&v| u32::from(v)).sum();
        let mut n = (r + 1).min(w) as u32;
        for x in 0..w {
            rows[y * w + x] = sum / n.max(1);
            if let Some(&v) = line.get(x + r + 1) {
                sum += u32::from(v);
                n += 1;
            }
            if x >= r {
                sum -= u32::from(line[x - r]);
                n -= 1;
            }
        }
    }
    let mut out = vec![false; w * h];
    for x in 0..w {
        let at = |y: usize| rows[y * w + x];
        let mut sum: u32 = (0..=r.min(h - 1)).map(at).sum();
        let mut n = (r + 1).min(h) as u32;
        for y in 0..h {
            let mean = sum / n.max(1);
            let v = u32::from(grey[y * w + x]);
            out[y * w + x] = v < 96 || (v * 5 < mean * 4 && v < 224);
            if y + r + 1 < h {
                sum += at(y + r + 1);
                n += 1;
            }
            if y >= r {
                sum -= at(y - r);
                n -= 1;
            }
        }
    }
    out
}

/// The pixels on straight runs of ink at least `min` long, along rows,
/// `across`, or columns, gaps up to `gap` bridged; nearly solid, as small
/// print run together by noise is not.
fn runs(ink: &[bool], w: usize, h: usize, min: usize, gap: usize, across: bool) -> Vec<bool> {
    let mut out = vec![false; w * h];
    let (outer, inner) = if across { (h, w) } else { (w, h) };
    let index = |o: usize, i: usize| if across { o * w + i } else { i * w + o };
    for o in 0..outer {
        // The run: its first and last inked place, and how many are inked.
        let mut run: Option<(usize, usize, usize)> = None;
        let close = |run: Option<(usize, usize, usize)>, out: &mut Vec<bool>| {
            if let Some((a, b, n)) = run
                && b + 1 - a >= min
                && n * 4 >= (b + 1 - a) * 3
            {
                for i in a..=b {
                    out[index(o, i)] = true;
                }
            }
        };
        for i in 0..inner {
            if !ink[index(o, i)] {
                continue;
            }
            run = match run {
                Some((a, b, n)) if i - b <= gap + 1 => Some((a, i, n + 1)),
                other => {
                    close(other, &mut out);
                    Some((i, i, 1))
                }
            };
        }
        close(run, &mut out);
    }
    out
}

/// `mask` grown a pixel each way, across and down.
fn dilate(mask: &[bool], w: usize, h: usize) -> Vec<bool> {
    let at = |x: usize, y: usize| mask[y * w + x];
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = at(x, y)
                || (x > 0 && at(x - 1, y))
                || (x + 1 < w && at(x + 1, y))
                || (y > 0 && at(x, y - 1))
                || (y + 1 < h && at(x, y + 1));
        }
    }
    out
}

/// Where to write in each patch of paper `lines` enclose, near a
/// rectangle and away from the picture's edge: `[x0, y0, x1, y1)` in
/// pixels.
fn enclosed(lines: &[bool], ink: &[bool], w: usize, h: usize, per_pt: f32) -> Vec<[usize; 4]> {
    let mut label = vec![0u32; w * h];
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut next: u32 = 0;
    let max_h = (MAX_BOX_HEIGHT * per_pt) as usize;
    let min = (MIN_LINE * per_pt) as usize;
    for start in 0..w * h {
        if lines[start] || label[start] != 0 {
            continue;
        }
        next += 1;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let (mut count, mut edge) = (0usize, false);
        stack.clear();
        stack.push(start);
        label[start] = next;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            count += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
            edge |= x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            let neighbours = [
                (x > 0).then(|| i - 1),
                (x + 1 < w).then(|| i + 1),
                (y > 0).then(|| i - w),
                (y + 1 < h).then(|| i + w),
            ];
            for j in neighbours.into_iter().flatten() {
                if !lines[j] && label[j] == 0 {
                    label[j] = next;
                    stack.push(j);
                }
            }
        }
        let (bw, bh) = (x1 - x0, y1 - y0);
        if edge
            || bw < min
            || bh < min
            || bh > max_h
            || (count as f32) < RECTANGULAR * (bw * bh) as f32
        {
            continue;
        }
        if let Some(area) = writing_area(&label, ink, w, [x0, y0, x1, y1], next, per_pt) {
            out.push(area);
        }
        if out.len() >= MAX_SHAPES {
            break;
        }
    }
    out
}

/// Where to write in the patch `id`, within `rect`: all of it when it is
/// empty, else its largest band of empty rows tall enough to write a line
/// in, else of empty columns; none for a small square with ink in it, a
/// box ticked or a letter. A side of the patch reaches to the middle of
/// the line around it; a side facing a label keeps a point from it.
fn writing_area(
    label: &[u32],
    ink: &[bool],
    w: usize,
    rect: [usize; 4],
    id: u32,
    per_pt: f32,
) -> Option<[usize; 4]> {
    let [x0, y0, x1, y1] = rect;
    let px = |pt: f32| (pt * per_pt).round().max(1.) as usize;
    let (pad, gap) = (1 + px(0.5), px(1.));
    let h = label.len() / w;
    let place = |a: [usize; 4]| {
        let lo = |v: usize, edge: usize| {
            if v == edge {
                v.saturating_sub(pad)
            } else {
                v + gap
            }
        };
        let hi = |v: usize, edge: usize, max: usize| {
            if v == edge {
                (v + pad).min(max)
            } else {
                v.saturating_sub(gap)
            }
        };
        let out = [lo(a[0], x0), lo(a[1], y0), hi(a[2], x1, w), hi(a[3], y1, h)];
        (out[0] < out[2] && out[1] < out[3]).then_some(out)
    };
    let (bw, bh) = (x1 - x0, y1 - y0);
    let (mut rows, mut cols) = (vec![0usize; bh], vec![0usize; bw]);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * w + x;
            if (label[i] == id || label[i] == 0) && ink[i] {
                rows[y - y0] += 1;
                cols[x - x0] += 1;
            }
        }
    }
    // A few specks a row are noise, not print.
    let (row_noise, col_noise) = ((bw / 200).max(1), (bh / 200).max(1));
    if rows.iter().all(|&n| n <= row_noise) {
        return place(rect);
    }
    if bw as f32 <= 24. * per_pt && bh as f32 <= 24. * per_pt {
        return None;
    }
    let longest = |counts: &[usize], allowed: usize| {
        let (mut best, mut start) = ((0, 0), None);
        for (i, &c) in counts.iter().chain([&usize::MAX]).enumerate() {
            match (start, c <= allowed) {
                (None, true) => start = Some(i),
                (Some(s), false) => {
                    if i - s > best.1 - best.0 {
                        best = (s, i);
                    }
                    start = None;
                }
                _ => {}
            }
        }
        best
    };
    let (r0, r1) = longest(&rows, row_noise);
    let (c0, c1) = longest(&cols, col_noise);
    let tall = |n: usize| n as f32 >= 12. * per_pt;
    let wide = |n: usize| n as f32 >= 40. * per_pt;
    let band = (tall(r1 - r0) && wide(bw)).then_some([x0, y0 + r0, x1, y0 + r1]);
    let column = (wide(c1 - c0) && tall(bh)).then_some([x0 + c0, y0, x0 + c1, y1]);
    band.or(column).and_then(place)
}

/// A connected piece of a mask: its box, how many pixels, and the sum of
/// their rows.
struct Component {
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    count: usize,
    y_sum: u64,
}

/// The pieces of `mask`, each pixel joined to the eight around it.
fn components(mask: &[bool], w: usize, h: usize) -> Vec<Component> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if !mask[start] || seen[start] {
            continue;
        }
        let mut c = Component {
            x0: usize::MAX,
            x1: 0,
            y0: usize::MAX,
            y1: 0,
            count: 0,
            y_sum: 0,
        };
        stack.clear();
        stack.push(start);
        seen[start] = true;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (c.x0, c.x1, c.y0, c.y1) = (c.x0.min(x), c.x1.max(x + 1), c.y0.min(y), c.y1.max(y + 1));
            c.count += 1;
            c.y_sum += y as u64;
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = ny * w + nx;
                    if mask[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.push(c);
    }
    out
}
