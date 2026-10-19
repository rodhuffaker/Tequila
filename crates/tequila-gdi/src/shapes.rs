//! Polygons, rounded rectangles, arcs, pies and chords, and stretched copies.

use crate::{Bitmap, Rect, Region, Rop};

const MAX_ARC_POINTS: usize = 65_536;

/// Which figure an elliptical arc makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArcKind {
    /// Just the curve (`Arc`).
    Arc,
    /// The curve and two radii, filled (`Pie`).
    Pie,
    /// The curve and its chord, filled (`Chord`).
    Chord,
}

/// The points along the arc of the ellipse inscribed in `rect`, from where
/// the ray to `start` meets it to where the ray to `end` does, going
/// counterclockwise as drawn (Windows' default arc direction). The same two
/// points make the whole ellipse.
pub fn arc_points(rect: &Rect, start: (i32, i32), end: (i32, i32)) -> Vec<(i32, i32)> {
    let (a, b) = (
        f64::from(rect.width()) / 2.0,
        f64::from(rect.height()) / 2.0,
    );
    if a <= 0.0 || b <= 0.0 {
        return Vec::new();
    }
    let (cx, cy) = (f64::from(rect.left) + a, f64::from(rect.top) + b);
    // Angles are measured with y up, so counterclockwise is increasing.
    let angle = |p: (i32, i32)| (-(f64::from(p.1) - cy)).atan2(f64::from(p.0) - cx);
    let t0 = angle(start);
    let mut sweep = (angle(end) - t0).rem_euclid(std::f64::consts::TAU);
    if sweep < 1e-9 {
        sweep = std::f64::consts::TAU;
    }
    // About a step a pixel along the longer axis.
    let steps = ((a.max(b) * sweep).ceil() as usize).clamp(8, MAX_ARC_POINTS);
    (0..=steps)
        .map(|i| {
            let t = t0 + sweep * i as f64 / steps as f64;
            let (c, s) = (t.cos(), t.sin());
            // The ellipse through the centers of the pixels on its edge
            // (half a pixel in from the rectangle's edge on every side).
            let (ra, rb) = (a - 0.5, b - 0.5);
            let r = ra * rb / ((rb * c).powi(2) + (ra * s).powi(2)).sqrt();
            (
                (cx + r * c - 0.5).round() as i32,
                (cy - r * s - 0.5).round() as i32,
            )
        })
        .collect()
}

impl Bitmap {
    /// Lines through `points` in order (`Polyline`), closed back to the first
    /// if `close`; the last point is drawn.
    pub fn polyline(
        &mut self,
        points: &[(i32, i32)],
        close: bool,
        clip: &Rect,
        pixel: u32,
        width: i32,
    ) {
        for pair in points.windows(2) {
            self.line(
                pair[0].0, pair[0].1, pair[1].0, pair[1].1, clip, pixel, width,
            );
        }
        if close && points.len() > 2 {
            let (last, first) = (points[points.len() - 1], points[0]);
            self.line(last.0, last.1, first.0, first.1, clip, pixel, width);
        }
        if let (false, Some(&(x, y))) = (close, points.last()) {
            self.set_pixel(x, y, clip, pixel);
        }
    }

    /// The polygon of `points`: its inside in `fill` (by the winding rule if
    /// `winding`, else alternate) and its edges in `outline`.
    pub fn polygon(
        &mut self,
        points: &[(i32, i32)],
        clip: &Rect,
        fill: Option<u32>,
        outline: Option<(u32, i32)>,
        winding: bool,
    ) {
        if let Some(color) = fill {
            for r in Region::polygon(points, winding).rects() {
                self.fill(&r, clip, color);
            }
        }
        if let Some((pixel, width)) = outline {
            self.polyline(points, true, clip, pixel, width);
        }
    }

    /// `rect` with its corners rounded by ellipses `ew` by `eh`: filled in
    /// `fill`, with a ring `outline.1` wide inside its edge in `outline.0`.
    pub fn round_rect(
        &mut self,
        rect: &Rect,
        ew: i32,
        eh: i32,
        clip: &Rect,
        fill: Option<u32>,
        outline: Option<(u32, i32)>,
    ) {
        let shape = Region::rounded(rect, ew, eh);
        let ring = outline.map(|(pixel, w)| {
            let w = w.max(1);
            let inner = Rect::new(rect.left + w, rect.top + w, rect.right - w, rect.bottom - w);
            (
                pixel,
                shape.combine(
                    &Region::rounded(&inner, (ew - 2 * w).max(0), (eh - 2 * w).max(0)),
                    crate::CombineMode::Diff,
                ),
            )
        });
        if let Some(color) = fill {
            for r in shape.rects() {
                self.fill(&r, clip, color);
            }
        }
        if let Some((pixel, ring)) = ring {
            for r in ring.rects() {
                self.fill(&r, clip, pixel);
            }
        }
    }

    /// An arc, pie or chord of the ellipse in `rect`, from the ray through
    /// `start` to the ray through `end`, counterclockwise. A pie or chord is
    /// filled with `fill`; every kind's edges are drawn in `outline`.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(
        &mut self,
        rect: &Rect,
        start: (i32, i32),
        end: (i32, i32),
        kind: ArcKind,
        clip: &Rect,
        fill: Option<u32>,
        outline: Option<(u32, i32)>,
    ) {
        let mut points = arc_points(rect, start, end);
        if points.is_empty() {
            return;
        }
        if kind == ArcKind::Pie {
            let center = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
            points.insert(0, center);
        }
        if kind == ArcKind::Arc {
            if let Some((pixel, width)) = outline {
                self.polyline(&points, false, clip, pixel, width);
            }
            return;
        }
        self.polygon(&points, clip, fill, outline, false);
    }

    /// Copies `src_rect` of `src` onto `dest` of this bitmap, stretched or
    /// shrunk by picking the nearest source pixel (the same on every host),
    /// combined with `rop`. A negative width or height on one side and not the
    /// other mirrors the image; a rectangle here is `(x, y, width, height)`
    /// with a signed extent.
    pub fn stretch_blit(
        &mut self,
        dest: (i32, i32, i32, i32),
        clip: &Rect,
        src: &Bitmap,
        src_rect: (i32, i32, i32, i32),
        rop: Rop,
        pattern: u32,
    ) {
        let ((dx, dy, dw, dh), (sx, sy, sw, sh)) = (dest, src_rect);
        if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
            return;
        }
        let (aw, ah, asw, ash) = (dw.abs(), dh.abs(), sw.abs(), sh.abs());
        let (left, top) = (dx.min(dx + dw), dy.min(dy + dh));
        let visible = Rect::new(left, top, left + aw, top + ah)
            .intersect(clip)
            .intersect(&self.bounds());
        let (flip_x, flip_y) = ((dw < 0) != (sw < 0), (dh < 0) != (sh < 0));
        let (src_left, src_top) = (sx.min(sx + sw), sy.min(sy + sh));
        for y in visible.top..visible.bottom {
            let mut oy = ((2 * (y - top) + 1) * ash / (2 * ah)).min(ash - 1);
            if flip_y {
                oy = ash - 1 - oy;
            }
            for x in visible.left..visible.right {
                let mut ox = ((2 * (x - left) + 1) * asw / (2 * aw)).min(asw - 1);
                if flip_x {
                    ox = asw - 1 - ox;
                }
                let source = if rop.uses_source() {
                    match src.pixel(src_left + ox, src_top + oy) {
                        Some(p) => p,
                        None => continue,
                    }
                } else {
                    0
                };
                let dst = self.pixel(x, y).unwrap_or(0);
                self.set_pixel(x, y, clip, rop.apply(dst, source, pattern));
            }
        }
    }
}
