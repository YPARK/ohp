//! What a page draws that a form's blanks are made of: the lines across
//! it and the rectangles it draws, as hayro interprets it, and how much of
//! it pictures cover, to tell a scan by.

use super::detect::{MAX_BOXES, Shapes};
use hayro::hayro_interpret::font::Glyph;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache,
    InterpreterSettings, Paint, PathDrawMode, SoftMask, TransformExt, interpret_page,
};
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape};
use std::sync::Arc;

/// A line across is at most this thick, in points, and twice as long.
const RULE: f64 = 3.;
/// The most corners and points along its sides a rectangle may have.
const MAX_RECT_POINTS: usize = 16;

/// What a page draws, in points from its top left as it is shown.
#[derive(Default)]
struct Drawn {
    shapes: Shapes,
    /// The area pictures cover, in square points, overlaps counted twice.
    pictured: f64,
}

/// The shapes each of `pages` of the PDF `data` draws, and how much of
/// each page, of 1, its pictures cover; none for a page not read.
pub fn of_each(data: Arc<Vec<u8>>, pages: &[usize]) -> Vec<Option<(Shapes, f64)>> {
    let Ok(pdf) = Pdf::new(data) else {
        return pages.iter().map(|_| None).collect();
    };
    let (cache, settings) = (InterpreterCache::new(), InterpreterSettings::default());
    let one = |&n: &usize| {
        crate::render::caught(|| {
            let page = pdf.pages().get(n)?;
            let (w, h) = page.render_dimensions();
            let area = Rect::new(0., 0., w.into(), h.into());
            let start = page.initial_transform(true).to_kurbo();
            let mut ctx = Context::new(start, area, &cache, page.xref(), settings.clone());
            let mut drawn = Drawn::default();
            interpret_page(page, &mut ctx, &mut drawn);
            Some((drawn.shapes, drawn.pictured / area.area().max(1.)))
        })
    };
    pages.iter().map(one).collect()
}

/// `r` as detection has boxes.
fn corners(r: Rect) -> [f32; 4] {
    [r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32]
}

impl<'a> Device<'a> for Drawn {
    fn set_soft_mask(&mut self, _: Option<SoftMask<'a>>) {}
    fn set_blend_mode(&mut self, _: BlendMode) {}

    fn draw_path(&mut self, path: &BezPath, transform: Affine, _: &Paint<'a>, mode: &PathDrawMode) {
        if self.shapes.boxes.len() < MAX_BOXES {
            let boxes = rectangles(path, transform).into_iter().map(corners);
            self.shapes.boxes.extend(boxes);
        }
        let mut bbox = transform.transform_rect_bbox(path.bounding_box());
        if let PathDrawMode::Stroke(stroke) = mode {
            let half = f64::from(stroke.line_width) * transform.determinant().abs().sqrt() / 2.;
            bbox = bbox.inflate(half, half);
        }
        if bbox.height() <= RULE && bbox.width() >= 2. * RULE && self.shapes.rules.len() < MAX_BOXES
        {
            self.shapes.rules.push(corners(bbox));
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}

    fn draw_glyph(
        &mut self,
        _: &Glyph<'a>,
        _: Affine,
        _: Affine,
        _: &Paint<'a>,
        _: &GlyphDrawMode,
    ) {
    }

    fn draw_image(&mut self, image: Image<'a, '_>, transform: Affine) {
        let pixels = Rect::new(0., 0., image.width().into(), image.height().into());
        self.pictured += transform.transform_rect_bbox(pixels).area();
    }

    fn pop_clip_path(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// The rectangles `path` draws, `transform` taken: each subpath of
/// straight sides along the page whose points all lie on the box around
/// them.
fn rectangles(path: &BezPath, transform: Affine) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut points: Vec<Point> = Vec::new();
    let mut straight = true;
    let mut close = |points: &mut Vec<Point>, straight: &mut bool| {
        if *straight && (4..=MAX_RECT_POINTS + 1).contains(&points.len()) {
            let first = Rect::from_points(points[0], points[0]);
            let bbox = points.iter().fold(first, |r, &p| r.union_pt(p));
            let near = |a: f64, b: f64| (a - b).abs() < 0.5;
            let on_side = |p: &Point| {
                near(p.x, bbox.x0) || near(p.x, bbox.x1) || near(p.y, bbox.y0) || near(p.y, bbox.y1)
            };
            let along = points
                .windows(2)
                .all(|w| near(w[0].x, w[1].x) || near(w[0].y, w[1].y));
            if bbox.width() >= 1. && bbox.height() >= 1. && along && points.iter().all(on_side) {
                out.push(bbox);
            }
        }
        points.clear();
        *straight = true;
    };
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                close(&mut points, &mut straight);
                points.push(transform * p);
            }
            PathEl::LineTo(p) => points.push(transform * p),
            PathEl::ClosePath => {
                if let Some(&first) = points.first() {
                    points.push(first);
                }
            }
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => straight = false,
        }
    }
    close(&mut points, &mut straight);
    out
}
