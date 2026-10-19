//! Regions: sets of pixels, the shape of a window or of what may be drawn
//! on. A region is kept as horizontal bands (`top` to `bottom`), each a list
//! of spans (`left` to `right`) that are sorted, disjoint and not
//! touching, with neighbouring bands that hold the same spans joined. That
//! form is canonical, so two regions with the same pixels are equal
//! structurally, which is what `EqualRgn` asks.

use crate::{Bitmap, Rect};

/// Limit polygon rasterization work to keep extreme coordinates from making
/// each region operation scan billions of rows and vertices.
const MAX_POLYGON_SCAN_WORK: u64 = 16 * 1024 * 1024;
const MAX_REGION_ROWS: i64 = 16_384;

/// How `CombineRgn` combines two regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombineMode {
    And,
    Or,
    Xor,
    /// The first minus the second.
    Diff,
}

impl CombineMode {
    /// From the `RGN_*` constants (`RGN_COPY` is not a combination).
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::And),
            2 => Some(Self::Or),
            3 => Some(Self::Xor),
            4 => Some(Self::Diff),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Band {
    top: i32,
    bottom: i32,
    spans: Vec<(i32, i32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Region {
    bands: Vec<Band>,
}

/// The spans that `op` keeps of `a` and `b`, both sorted and disjoint.
fn combine_spans(a: &[(i32, i32)], b: &[(i32, i32)], op: CombineMode) -> Vec<(i32, i32)> {
    // Every edge, then the coverage between neighbouring edges.
    let mut edges: Vec<i32> = a.iter().chain(b).flat_map(|&(l, r)| [l, r]).collect();
    edges.sort_unstable();
    edges.dedup();
    let covered = |spans: &[(i32, i32)], x: i32| spans.iter().any(|&(l, r)| l <= x && x < r);
    let mut out: Vec<(i32, i32)> = Vec::new();
    for pair in edges.windows(2) {
        let (in_a, in_b) = (covered(a, pair[0]), covered(b, pair[0]));
        let keep = match op {
            CombineMode::And => in_a && in_b,
            CombineMode::Or => in_a || in_b,
            CombineMode::Xor => in_a != in_b,
            CombineMode::Diff => in_a && !in_b,
        };
        if keep {
            match out.last_mut() {
                Some(last) if last.1 == pair[0] => last.1 = pair[1],
                _ => out.push((pair[0], pair[1])),
            }
        }
    }
    out
}

impl Region {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_rect(r: &Rect) -> Self {
        if r.is_empty() {
            return Self::empty();
        }
        Self {
            bands: vec![Band {
                top: r.top,
                bottom: r.bottom,
                spans: vec![(r.left, r.right)],
            }],
        }
    }

    /// Builds a region from one row of spans per y, `rows[i]` being row
    /// `top + i`.
    fn from_rows(top: i32, rows: Vec<Vec<(i32, i32)>>) -> Self {
        let mut region = Self::empty();
        for (i, spans) in rows.into_iter().enumerate() {
            region.push_band(top + i as i32, top + i as i32 + 1, spans);
        }
        region
    }

    /// Appends a band below the last, joining it to it if the spans match.
    fn push_band(&mut self, top: i32, bottom: i32, spans: Vec<(i32, i32)>) {
        if spans.is_empty() || bottom <= top {
            return;
        }
        if let Some(last) = self.bands.last_mut() {
            if last.bottom == top && last.spans == spans {
                last.bottom = bottom;
                return;
            }
        }
        self.bands.push(Band { top, bottom, spans });
    }

    /// The ellipse inscribed in `r`: a pixel is in it when its center is
    /// (the same rule `Bitmap::ellipse` draws by).
    pub fn ellipse(r: &Rect) -> Self {
        Self::rounded(r, r.width(), r.height())
    }

    /// `r` with its corners rounded by ellipses `ew` wide and `eh` high
    /// (`CreateRoundRectRgn`); with the full width and height, an ellipse.
    pub fn rounded(r: &Rect, ew: i32, eh: i32) -> Self {
        if r.is_empty() || i64::from(r.bottom) - i64::from(r.top) > MAX_REGION_ROWS {
            return Self::empty();
        }
        let (a, b) = (
            f64::from(ew.clamp(0, r.width())) / 2.0,
            f64::from(eh.clamp(0, r.height())) / 2.0,
        );
        let mut rows = Vec::new();
        for y in r.top..r.bottom {
            let (mut left, mut right) = (r.left, r.right);
            // Inside the corner rows, the ellipse's edge moves in.
            let dy = f64::from(y) + 0.5;
            let top_edge = f64::from(r.top) + b;
            let bottom_edge = f64::from(r.bottom) - b;
            let ry = if dy < top_edge {
                top_edge - dy
            } else if dy > bottom_edge {
                dy - bottom_edge
            } else {
                0.0
            };
            if b > 0.0 && ry > 0.0 && a > 0.0 {
                let t = ry / b;
                if t <= 1.0 {
                    let half = a * (1.0 - t * t).sqrt();
                    // The centers of the pixels within `half` of the corner's
                    // center column.
                    let (cl, cr) = (f64::from(r.left) + a, f64::from(r.right) - a);
                    left = (cl - half - 0.5).ceil() as i32;
                    right = (cr + half - 0.5).floor() as i32 + 1;
                } else {
                    rows.push(Vec::new());
                    continue;
                }
            }
            rows.push(if left < right {
                vec![(left.max(r.left), right.min(r.right))]
            } else {
                Vec::new()
            });
        }
        Self::from_rows(r.top, rows)
    }

    /// The polygon with these vertices, closed; `winding` chooses the fill
    /// rule (`WINDING`, else `ALTERNATE`, the even-odd one). A pixel is in
    /// it when its center is.
    pub fn polygon(points: &[(i32, i32)], winding: bool) -> Self {
        if points.len() < 3 {
            return Self::empty();
        }
        let top = points.iter().map(|p| p.1).min().expect("some points");
        let bottom = points.iter().map(|p| p.1).max().expect("some points");
        let rows = (i64::from(bottom) - i64::from(top)) as u64;
        if rows.saturating_mul(points.len() as u64) > MAX_POLYGON_SCAN_WORK {
            return Self::empty();
        }
        let mut rows = Vec::new();
        for y in top..bottom {
            let cy = f64::from(y) + 0.5;
            // Crossings of the scanline: (x, direction).
            let mut crossings: Vec<(f64, i32)> = Vec::new();
            for i in 0..points.len() {
                let (p, q) = (points[i], points[(i + 1) % points.len()]);
                let (y0, y1) = (f64::from(p.1), f64::from(q.1));
                if (y0 <= cy) != (y1 <= cy) {
                    let x =
                        f64::from(p.0) + (cy - y0) / (y1 - y0) * (f64::from(q.0) - f64::from(p.0));
                    crossings.push((x, if y1 > y0 { 1 } else { -1 }));
                }
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut spans: Vec<(i32, i32)> = Vec::new();
            let mut winding_number = 0;
            for i in 0..crossings.len().saturating_sub(1) {
                winding_number += crossings[i].1;
                let inside = if winding {
                    winding_number != 0
                } else {
                    i % 2 == 0
                };
                if inside {
                    // Pixels whose centers lie between the two crossings.
                    let l = (crossings[i].0 - 0.5).ceil() as i32;
                    let r = (crossings[i + 1].0 - 0.5).ceil() as i32;
                    if l < r {
                        match spans.last_mut() {
                            Some(last) if last.1 >= l => last.1 = last.1.max(r),
                            _ => spans.push((l, r)),
                        }
                    }
                }
            }
            rows.push(spans);
        }
        Self::from_rows(top, rows)
    }

    pub fn is_empty(&self) -> bool {
        self.bands.is_empty()
    }

    /// The smallest rectangle around it (all zero if empty).
    pub fn bounds(&self) -> Rect {
        let (Some(first), Some(last)) = (self.bands.first(), self.bands.last()) else {
            return Rect::default();
        };
        let left = self
            .bands
            .iter()
            .map(|b| b.spans[0].0)
            .min()
            .expect("a band");
        let right = self
            .bands
            .iter()
            .map(|b| b.spans[b.spans.len() - 1].1)
            .max()
            .expect("a band");
        Rect::new(left, first.top, right, last.bottom)
    }

    /// Whether the pixel at (`x`, `y`) is in it.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.bands
            .iter()
            .find(|b| b.top <= y && y < b.bottom)
            .is_some_and(|b| b.spans.iter().any(|&(l, r)| l <= x && x < r))
    }

    /// Whether any pixel of `r` is in it.
    pub fn intersects(&self, r: &Rect) -> bool {
        !self
            .combine(&Self::from_rect(r), CombineMode::And)
            .is_empty()
    }

    /// The same shape moved.
    pub fn offset(&mut self, dx: i32, dy: i32) {
        for band in &mut self.bands {
            band.top += dy;
            band.bottom += dy;
            for span in &mut band.spans {
                span.0 += dx;
                span.1 += dx;
            }
        }
    }

    /// Its rectangles: one per span of each band.
    pub fn rects(&self) -> Vec<Rect> {
        self.bands
            .iter()
            .flat_map(|b| {
                b.spans
                    .iter()
                    .map(move |&(l, r)| Rect::new(l, b.top, r, b.bottom))
            })
            .collect()
    }

    /// `self` combined with `other` as `op` says.
    pub fn combine(&self, other: &Region, op: CombineMode) -> Region {
        // Every y at which either region's bands change.
        let mut edges: Vec<i32> = self
            .bands
            .iter()
            .chain(&other.bands)
            .flat_map(|b| [b.top, b.bottom])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        let spans_at = |region: &Region, y: i32| -> Vec<(i32, i32)> {
            region
                .bands
                .iter()
                .find(|b| b.top <= y && y < b.bottom)
                .map(|b| b.spans.clone())
                .unwrap_or_default()
        };
        let mut out = Region::empty();
        for pair in edges.windows(2) {
            let spans = combine_spans(&spans_at(self, pair[0]), &spans_at(other, pair[0]), op);
            out.push_band(pair[0], pair[1], spans);
        }
        out
    }
}

impl Bitmap {
    /// Puts back, from `original`, every pixel that is not in `region`: what
    /// was drawn outside a clip region is undone. The two bitmaps must be the
    /// same size.
    pub fn keep_inside(&mut self, original: &Bitmap, region: &Region) {
        assert_eq!(
            (self.width(), self.height()),
            (original.width(), original.height())
        );
        let all = Region::from_rect(&self.bounds());
        for r in all.combine(region, CombineMode::Diff).rects() {
            self.copy_from(original, &r);
        }
    }
}
