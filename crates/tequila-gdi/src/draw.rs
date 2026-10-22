//! Lines, pixels and text on a [`Bitmap`], each clipped to a rectangle.

use font8x8::{UnicodeFonts, BASIC_FONTS, LATIN_FONTS};

use crate::{Bitmap, Rect};

/// Avoid unbounded raster loops when a guest supplies extreme line endpoints.
const MAX_LINE_STEPS: i64 = 1_000_000;

/// Every glyph of Tequila's font is this big. The font is Tequila's own
/// (an 8x8 bitmap face, `font8x8`), not a Windows font: text lands in the
/// right place with the right colors, but its shapes and metrics are not
/// Windows' (see docs/BEHAVIOR_LEDGER.md).
pub const GLYPH_WIDTH: i32 = 8;
pub const GLYPH_HEIGHT: i32 = 8;

/// A character's glyph: eight rows top to bottom, bit 0 the leftmost pixel.
/// A character the font does not have is drawn as `?`.
pub fn glyph(c: char) -> [u8; 8] {
    BASIC_FONTS
        .get(c)
        .or_else(|| LATIN_FONTS.get(c))
        .or_else(|| BASIC_FONTS.get('?'))
        .unwrap_or([0; 8])
}

/// How big `text` is when drawn: `GetTextExtentPoint32`'s answer.
pub fn text_extent(chars: usize) -> (i32, i32) {
    (
        GLYPH_WIDTH.saturating_mul(chars.min(i32::MAX as usize) as i32),
        GLYPH_HEIGHT,
    )
}

/// A raster operation: how `BitBlt` combines the source, the destination
/// and the brush ("pattern") pixel, as the codes Windows names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rop {
    SrcCopy,
    SrcPaint,
    SrcAnd,
    SrcInvert,
    SrcErase,
    NotSrcCopy,
    NotSrcErase,
    DstInvert,
    PatCopy,
    PatInvert,
    Blackness,
    Whiteness,
}

impl Rop {
    /// The operation a `dwRop` code names, if Tequila does it.
    pub fn from_code(code: u32) -> Option<Rop> {
        Some(match code {
            0x00CC_0020 => Rop::SrcCopy,
            0x00EE_0086 => Rop::SrcPaint,
            0x0088_00C6 => Rop::SrcAnd,
            0x0066_0046 => Rop::SrcInvert,
            0x0044_0328 => Rop::SrcErase,
            0x0033_0008 => Rop::NotSrcCopy,
            0x0011_00A6 => Rop::NotSrcErase,
            0x0055_0009 => Rop::DstInvert,
            0x00F0_0021 => Rop::PatCopy,
            0x005A_0049 => Rop::PatInvert,
            0x0000_0042 => Rop::Blackness,
            0x00FF_0062 => Rop::Whiteness,
            _ => return None,
        })
    }

    /// Whether the operation reads the source bitmap.
    pub fn uses_source(self) -> bool {
        matches!(
            self,
            Rop::SrcCopy
                | Rop::SrcPaint
                | Rop::SrcAnd
                | Rop::SrcInvert
                | Rop::SrcErase
                | Rop::NotSrcCopy
                | Rop::NotSrcErase
        )
    }

    /// The pixel that results (`0xAARRGGBB`; the color bits only, the result
    /// is opaque).
    pub fn apply(self, dst: u32, src: u32, pattern: u32) -> u32 {
        let (d, s, p) = (dst & 0x00FF_FFFF, src & 0x00FF_FFFF, pattern & 0x00FF_FFFF);
        let color = match self {
            Rop::SrcCopy => s,
            Rop::SrcPaint => d | s,
            Rop::SrcAnd => d & s,
            Rop::SrcInvert => d ^ s,
            Rop::SrcErase => s & !d,
            Rop::NotSrcCopy => !s,
            Rop::NotSrcErase => !(d | s),
            Rop::DstInvert => !d,
            Rop::PatCopy => p,
            Rop::PatInvert => d ^ p,
            Rop::Blackness => 0,
            Rop::Whiteness => 0x00FF_FFFF,
        };
        0xFF00_0000 | (color & 0x00FF_FFFF)
    }
}

impl Bitmap {
    /// Combines a `src` region into `dest` (a rectangle of this bitmap, and
    /// inside `clip`) with `rop`: the pixel at (`dest.left + i`, `dest.top +
    /// j`) is made from the source's at (`src_x + i`, `src_y + j`). Where the
    /// source has no pixel (outside it) the destination is left alone.
    pub fn blit(
        &mut self,
        dest: &Rect,
        clip: &Rect,
        src: &Bitmap,
        (src_x, src_y): (i32, i32),
        rop: Rop,
        pattern: u32,
    ) {
        if rop == Rop::SrcCopy {
            self.blit_src_copy(dest, clip, src, (src_x, src_y));
            return;
        }
        let r = dest.intersect(clip).intersect(&self.bounds());
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let source = if rop.uses_source() {
                    match src.pixel(src_x + (x - dest.left), src_y + (y - dest.top)) {
                        Some(p) => p,
                        None => continue,
                    }
                } else {
                    0
                };
                let dst = self.pixel(x, y).unwrap_or(0);
                self.fill(
                    &Rect::new(x, y, x + 1, y + 1),
                    clip,
                    rop.apply(dst, source, pattern),
                );
            }
        }
    }

    /// An ellipse inscribed in `rect` (its right and bottom edges excluded,
    /// as Windows' `Ellipse` does), inside `clip`: the inside filled with
    /// `fill` if there is one, and a ring `outline.1` pixels wide in
    /// `outline.0` around it if there is one. A pixel is in the ellipse when
    /// its center is.
    pub fn ellipse(
        &mut self,
        rect: &Rect,
        clip: &Rect,
        fill: Option<u32>,
        outline: Option<(u32, i32)>,
    ) {
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (cx, cy) = (
            f64::from(rect.left) + w / 2.0,
            f64::from(rect.top) + h / 2.0,
        );
        let inside = |x: i32, y: i32, a: f64, b: f64| {
            if a <= 0.0 || b <= 0.0 {
                return false;
            }
            let (dx, dy) = ((f64::from(x) + 0.5 - cx) / a, (f64::from(y) + 0.5 - cy) / b);
            dx * dx + dy * dy <= 1.0
        };
        let ring = outline.map_or(0.0, |(_, width)| f64::from(width.max(1)));
        let visible = rect.intersect(clip).intersect(&self.bounds());
        for y in visible.top..visible.bottom {
            for x in visible.left..visible.right {
                if !inside(x, y, w / 2.0, h / 2.0) {
                    continue;
                }
                let core = inside(x, y, w / 2.0 - ring, h / 2.0 - ring);
                let color = match (outline, core) {
                    (Some((pixel, _)), false) => Some(pixel),
                    _ => fill,
                };
                if let Some(color) = color {
                    self.set_pixel(x, y, clip, color);
                }
            }
        }
    }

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

    /// Draws `text` with its top-left corner at (`x`, `y`): each glyph's
    /// set pixels in `fg`, the rest of its cell in `bg` if there is one
    /// (`OPAQUE`) or left alone (`TRANSPARENT`).
    pub fn text(&mut self, x: i32, y: i32, text: &str, clip: &Rect, fg: u32, bg: Option<u32>) {
        for (i, c) in text.chars().enumerate() {
            let left =
                x.saturating_add(GLYPH_WIDTH.saturating_mul(i.min(i32::MAX as usize) as i32));
            if let Some(bg) = bg {
                self.fill(
                    &Rect::new(
                        left,
                        y,
                        left.saturating_add(GLYPH_WIDTH),
                        y.saturating_add(GLYPH_HEIGHT),
                    ),
                    clip,
                    bg,
                );
            }
            for (row, bits) in glyph(c).iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        self.set_pixel(
                            left.saturating_add(col),
                            y.saturating_add(row as i32),
                            clip,
                            fg,
                        );
                    }
                }
            }
        }
    }
}
