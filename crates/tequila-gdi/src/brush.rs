//! Brush patterns and dashed lines.

use crate::{Bitmap, Rect};

const MAX_LINE_STEPS: i64 = 1_000_000;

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
                    .pixel(
                        (i64::from(x) - i64::from(origin.0)).rem_euclid(i64::from(w)) as i32,
                        (i64::from(y) - i64::from(origin.1)).rem_euclid(i64::from(h)) as i32,
                    )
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
        let Some(period) = dash.iter().copied().try_fold(0i32, i32::checked_add) else {
            return;
        };
        if dash.is_empty() || dash.iter().any(|&len| len <= 0) || period <= 0 {
            return self.line(x0, y0, x1, y1, clip, pixel, width);
        }
        let dx64 = (i64::from(x1) - i64::from(x0)).abs();
        let dy64 = (i64::from(y1) - i64::from(y0)).abs();
        if dx64.max(dy64) > MAX_LINE_STEPS {
            return;
        }
        let (dx, dy) = (dx64 as i32, -(dy64 as i32));
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, i64::from(dx) + i64::from(dy));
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
                    &Rect::new(
                        x.saturating_sub(half),
                        y.saturating_sub(half),
                        x.saturating_sub(half).saturating_add(width),
                        y.saturating_sub(half).saturating_add(width),
                    ),
                    clip,
                    pixel,
                );
            }
            *phase = phase.saturating_add(1);
            let e2 = 2 * err;
            if e2 >= i64::from(dy) {
                err += i64::from(dy);
                x += sx;
            }
            if e2 <= i64::from(dx) {
                err += i64::from(dx);
                y += sy;
            }
        }
    }
}
