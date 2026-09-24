//! Lines, pixels and text on a [`Bitmap`], each clipped to a rectangle.

use font8x8::{UnicodeFonts, BASIC_FONTS, LATIN_FONTS};

use crate::{Bitmap, Rect};

/// Every glyph of Tequila's font is this big. The font is Tequila's own
/// (an 8x8 bitmap face, `font8x8`), not a Windows font: text lands in the
/// right place with the right colors, but its shapes and metrics are not
/// Windows' (see docs/BEHAVIOR_LEDGER.md).
pub const GLYPH_WIDTH: i32 = 8;
pub const GLYPH_HEIGHT: i32 = 8;

/// A character's glyph: eight rows top to bottom, bit 0 the leftmost pixel.
/// A character the font does not have is drawn as `?`.
fn glyph(c: char) -> [u8; 8] {
    BASIC_FONTS
        .get(c)
        .or_else(|| LATIN_FONTS.get(c))
        .or_else(|| BASIC_FONTS.get('?'))
        .unwrap_or([0; 8])
}

/// How big `text` is when drawn: `GetTextExtentPoint32`'s answer.
pub fn text_extent(chars: usize) -> (i32, i32) {
    (GLYPH_WIDTH * chars as i32, GLYPH_HEIGHT)
}

impl Bitmap {
    /// Sets one pixel, if it is inside `clip` and the bitmap.
    pub fn set_pixel(&mut self, x: i32, y: i32, clip: &Rect, pixel: u32) {
        self.fill(&Rect::new(x, y, x + 1, y + 1), clip, pixel);
    }

    /// A line from (`x0`, `y0`) to (`x1`, `y1`), not including its last
    /// point (Windows' rule for `LineTo`, so joined lines do not draw their
    /// shared point twice). A `width` above 1 draws a square of that size
    /// at every point (INFERRED: Windows' geometric pens round their ends).
    #[allow(clippy::too_many_arguments)]
    pub fn line(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        clip: &Rect,
        pixel: u32,
        width: i32,
    ) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        let width = width.max(1);
        let half = (width - 1) / 2;
        while (x, y) != (x1, y1) {
            self.fill(
                &Rect::new(x - half, y - half, x - half + width, y - half + width),
                clip,
                pixel,
            );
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

    /// Draws `text` with its top-left corner at (`x`, `y`): each glyph's
    /// set pixels in `fg`, the rest of its cell in `bg` if there is one
    /// (`OPAQUE`) or left alone (`TRANSPARENT`).
    pub fn text(&mut self, x: i32, y: i32, text: &str, clip: &Rect, fg: u32, bg: Option<u32>) {
        for (i, c) in text.chars().enumerate() {
            let left = x + GLYPH_WIDTH * i as i32;
            if let Some(bg) = bg {
                self.fill(
                    &Rect::new(left, y, left + GLYPH_WIDTH, y + GLYPH_HEIGHT),
                    clip,
                    bg,
                );
            }
            for (row, bits) in glyph(c).iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        self.set_pixel(left + col, y + row as i32, clip, fg);
                    }
                }
            }
        }
    }
}
