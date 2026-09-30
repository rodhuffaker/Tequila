//! Brush patterns and dashed lines.

use crate::{Bitmap, Rect};

/// `HS_*`: the hatch styles a `CreateHatchBrush` takes.
pub const HS_HORIZONTAL: u32 = 0;
pub const HS_VERTICAL: u32 = 1;
pub const HS_FDIAGONAL: u32 = 2;
pub const HS_BDIAGONAL: u32 = 3;
pub const HS_CROSS: u32 = 4;
pub const HS_DIAGCROSS: u32 = 5;

/// The 8 by 8 picture of a hatch brush: the hatch lines in `color` and the
/// rest transparent (alpha 0), to be shown as the DC's background color or
/// not at all. `None` for a style that is not one.
pub fn hatch_image(style: u32, color: u32) -> Option<Bitmap> {
    if style > HS_DIAGCROSS {
        return None;
    }
    let mut image = Bitmap::new(8, 8, 0);
    let ink = 0xFF00_0000 | (color & 0x00FF_FFFF);
    for y in 0..8i32 {
        for x in 0..8i32 {
            let lit = match style {
                HS_HORIZONTAL => y == 4,
                HS_VERTICAL => x == 4,
                HS_FDIAGONAL => (x - y).rem_euclid(8) == 0,
                HS_BDIAGONAL => (x + y).rem_euclid(8) == 7,
                HS_CROSS => x == 4 || y == 4,
                _ => (x - y).rem_euclid(8) == 0 || (x + y).rem_euclid(8) == 7,
            };
            if lit {
                image.fill(&Rect::new(x, y, x + 1, y + 1), &Rect::sized(8, 8), ink);
            }
        }
    }
    Some(image)
}

impl Bitmap {
    /// Fills every pixel of this bitmap where `mask` (the same size) holds
    /// `mark` with the tiled `image`, its (0, 0) at `origin`: a pixel of the
    /// image with alpha 0 shows `background`, or leaves the bitmap as it was
    /// if there is none.
    pub fn paint_pattern(
        &mut self,
        mask: &Bitmap,
        mark: u32,
        image: &Bitmap,
        origin: (i32, i32),
        background: Option<u32>,
        clip: &Rect,
    ) {
        assert_eq!((self.width(), self.height()), (mask.width(), mask.height()));
        let (w, h) = (image.width() as i32, image.height() as i32);
        if w == 0 || h == 0 {
            return;
        }
        let visible = self.bounds().intersect(clip);
        for y in visible.top..visible.bottom {
            for x in visible.left..visible.right {
                if mask.pixel(x, y) != Some(mark) {
                    continue;
                }
                let p = image
                    .pixel((x - origin.0).rem_euclid(w), (y - origin.1).rem_euclid(h))
                    .unwrap_or(0);
                let shown = if p >> 24 == 0 { background } else { Some(p) };
                if let Some(pixel) = shown {
                    self.set_pixel(x, y, clip, pixel);
                }
            }
        }
    }

    /// Like [`Bitmap::line`], but only the pixels the pattern `dash` (lengths
    /// of drawn and skipped stretches, alternating, starting with drawn)
    /// says. `phase` is how far along the pattern the line starts, and is
    /// left where it ends, so lines that join carry the pattern on.
    #[allow(clippy::too_many_arguments)]
    pub fn dashed_line(
        &mut self,
        (x0, y0): (i32, i32),
        (x1, y1): (i32, i32),
        clip: &Rect,
        pixel: u32,
        width: i32,
        dash: &[i32],
        phase: &mut i32,
    ) {
        let period: i32 = dash.iter().sum();
        if dash.is_empty() || period <= 0 {
            return self.line(x0, y0, x1, y1, clip, pixel, width);
        }
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        let width = width.max(1);
        let half = (width - 1) / 2;
        while (x, y) != (x1, y1) {
            // Which stretch of the pattern this step is in.
            let mut at = phase.rem_euclid(period);
            let mut drawn = true;
            for &len in dash {
                if at < len {
                    break;
                }
                at -= len;
                drawn = !drawn;
            }
            if drawn {
                self.fill(
                    &Rect::new(x - half, y - half, x - half + width, y - half + width),
                    clip,
                    pixel,
                );
            }
            *phase += 1;
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }
}
