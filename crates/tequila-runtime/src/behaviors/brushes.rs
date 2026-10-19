//! Brush patterns and pen styles (TQ67): `CreateHatchBrush`,
//! `CreatePatternBrush`, `CreateDIBPatternBrushPt`, `CreateBrushIndirect`,
//! `SetBrushOrgEx`, `CreatePenIndirect` and `ExtCreatePen`, and drawing with
//! them.
//!
//! A brush's fill is a solid color or a small image tiled over the shape
//! from the DC's brush origin. A shape is drawn through [`draw_shape`],
//! which for a pattern draws its inside on a mask and paints the pattern
//! through it, so every figure gets patterns without knowing about them.

use std::sync::Arc;

use tequila_gdi::{hatch_image, pixel_of, Bitmap, DibInfo};
use tequila_host::Host;

use super::paint::{
    dc_of, draw, insert_object, object_of, read_bytes_pub, update_dc, Dc, Object, Pen, OPAQUE,
};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const BRUSH_CREATE: &str = "BRUSH.CREATE";
pub const PEN_CREATE: &str = "PEN.CREATE";

const GDI32: &[&str] = &["gdi32.dll"];

/// What a mask pass paints where the shape's inside is: a pixel no drawing
/// produces (its alpha is 1, and colors are opaque).
const MARK: u32 = 0x0100_0000;

type State<'h, H> = ProcessState<'h, H>;

/// A pattern brush: the image tiled over a shape, where alpha 0 pixels show
/// the DC's background (a hatch), and what it was made from, for `GetObject`.
#[derive(Debug, Clone)]
pub(crate) struct Pattern {
    pub(crate) image: Arc<Bitmap>,
    /// `Some(style)` for a hatch brush.
    pub(crate) hatch: Option<u32>,
}

/// How a shape's inside is filled.
pub(super) enum Fill {
    Nothing,
    /// One pixel value, `0xAARRGGBB`.
    Solid(u32),
    Pattern {
        image: Arc<Bitmap>,
        background: Option<u32>,
    },
}

/// The fill a brush handle means with the DC's modes, or `None` if it is not
/// a brush.
pub(super) fn fill_of<H: Host>(s: &State<'_, H>, dc: &Dc, handle: u64) -> Option<Fill> {
    if handle == 0 {
        return Some(Fill::Nothing);
    }
    match object_of(s, handle)? {
        Object::Brush(None) => Some(Fill::Nothing),
        Object::Brush(Some(color)) => Some(Fill::Solid(pixel_of(color))),
        Object::PatternBrush => {
            let pattern = s
                .gdi
                .lock()
                .expect("gdi mutex")
                .patterns
                .get(&handle)
                .cloned()?;
            Some(Fill::Pattern {
                image: pattern.image,
                background: (dc.bk_mode == OPAQUE).then(|| pixel_of(dc.bk_color)),
            })
        }
        _ => None,
    }
}

/// Draws a shape: `shape(bitmap, inside, pen)` draws it on `bitmap` with its
/// inside in the pixel `inside` (if any) and its edge in `pen`.
pub(super) fn draw_shape<H: Host>(
    s: &State<'_, H>,
    dc: &Dc,
    fill: &Fill,
    pen: Option<(u32, i32)>,
    shape: impl Fn(&mut Bitmap, Option<u32>, Option<(u32, i32)>),
) {
    match fill {
        Fill::Nothing => draw(s, dc, |bm| shape(bm, None, pen)),
        Fill::Solid(pixel) => draw(s, dc, |bm| shape(bm, Some(*pixel), pen)),
        Fill::Pattern { image, background } => draw(s, dc, |bm| {
            // The inside, on a mask; then the pattern through it; then the edge.
            let mut mask = Bitmap::new(bm.width(), bm.height(), 0);
            shape(&mut mask, Some(MARK), pen);
            let origin = (dc.origin.0 + dc.brush_org.0, dc.origin.1 + dc.brush_org.1);
            bm.paint_pattern(&mask, MARK, image, origin, *background, &dc.clip);
            shape(bm, None, pen);
        }),
    }
}

/// A color a program could be told a pattern brush "is", for the places that
/// only take a solid one: the first pixel that is not transparent.
pub(super) fn representative(pattern: &Pattern) -> u32 {
    let image = &pattern.image;
    (0..image.height() as i32)
        .flat_map(|y| (0..image.width() as i32).map(move |x| (x, y)))
        .filter_map(|(x, y)| image.pixel(x, y))
        .find(|p| p >> 24 != 0)
        .map_or(0, |p| {
            ((p >> 16) & 0xFF) | (p & 0xFF00) | ((p & 0xFF) << 16)
        })
}

/// The pen styles' dash patterns (on, off, ...) for a width-1 line, and
/// nothing for a solid one.
pub(super) fn dashes(style: u32) -> &'static [i32] {
    match style {
        1 => &[9, 3],             // PS_DASH
        2 => &[3, 3],             // PS_DOT
        3 => &[9, 3, 3, 3],       // PS_DASHDOT
        4 => &[9, 3, 3, 3, 3, 3], // PS_DASHDOTDOT
        _ => &[],
    }
}

fn new_pattern<H: Host>(s: &State<'_, H>, image: Bitmap, hatch: Option<u32>) -> u64 {
    let handle = insert_object(s, Object::PatternBrush);
    s.gdi.lock().expect("gdi mutex").patterns.insert(
        handle,
        Pattern {
            image: Arc::new(image),
            hatch,
        },
    );
    handle
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HBRUSH CreateHatchBrush(int style, COLORREF)
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "CreateHatchBrush",
        2,
        move |call| {
            let style = call.u64(0) as u32;
            match hatch_image(style, pixel_of(call.u64(1) as u32 & 0x00FF_FFFF)) {
                Some(image) => call.set_return_u64(new_pattern(&s, image, Some(style))),
                None => {
                    s.set_last_error(ERROR_INVALID_PARAMETER);
                    call.set_return_u64(0);
                }
            }
        },
    );

    // HBRUSH CreatePatternBrush(HBITMAP): the bitmap is copied; the brush stays
    // valid when it is deleted.
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "CreatePatternBrush",
        1,
        move |call| {
            let image = s
                .gdi
                .lock()
                .expect("gdi mutex")
                .bitmaps
                .get(&call.u64(0))
                .cloned();
            match image {
                Some(image) => call.set_return_u64(new_pattern(&s, image, None)),
                None => {
                    s.set_last_error(ERROR_INVALID_HANDLE);
                    call.set_return_u64(0);
                }
            }
        },
    );

    // HBRUSH CreateDIBPatternBrushPt(const VOID *packedDIB, UINT usage)
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "CreateDIBPatternBrushPt",
        2,
        move |call| {
            let Some(head) = read_bytes_pub(&s, call.u64(0), 40) else {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            };
            let Some(info) = DibInfo::parse(&head) else {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            };
            let size = info
                .stride()
                .checked_mul(info.height as usize)
                .and_then(|bits| info.bits_offset().checked_add(bits));
            let image = size
                .filter(|&size| size <= 64 << 20)
                .and_then(|size| read_bytes_pub(&s, call.u64(0), size))
                .and_then(|b| Bitmap::from_dib(&b));
            match image {
                Some(image) => call.set_return_u64(new_pattern(&s, image, None)),
                None => {
                    s.set_last_error(ERROR_INVALID_PARAMETER);
                    call.set_return_u64(0);
                }
            }
        },
    );

    // HBRUSH CreateBrushIndirect(const LOGBRUSH *): BS_SOLID (0), BS_NULL (1),
    // BS_HATCHED (2), BS_PATTERN (3) and BS_DIBPATTERNPT (6).
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "CreateBrushIndirect",
        1,
        move |call| {
            let Some(b) = read_bytes_pub(&s, call.u64(0), 16) else {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            };
            let word = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("4 bytes"));
            let (style, color, hatch) = (
                word(0),
                word(4) & 0x00FF_FFFF,
                u64::from_le_bytes(b[8..16].try_into().expect("8 bytes")),
            );
            let handle = match style {
                0 => insert_object(&s, Object::Brush(Some(color))),
                1 => insert_object(&s, Object::Brush(None)),
                2 => match hatch_image(hatch as u32, pixel_of(color)) {
                    Some(image) => new_pattern(&s, image, Some(hatch as u32)),
                    None => 0,
                },
                3 => match s
                    .gdi
                    .lock()
                    .expect("gdi mutex")
                    .bitmaps
                    .get(&hatch)
                    .cloned()
                {
                    Some(image) => new_pattern(&s, image, None),
                    None => 0,
                },
                _ => 0,
            };
            if handle == 0 {
                s.set_last_error(ERROR_INVALID_PARAMETER);
            }
            call.set_return_u64(handle);
        },
    );

    // BOOL SetBrushOrgEx(HDC, x, y, POINT *previous); BOOL GetBrushOrgEx(HDC, POINT *)
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "SetBrushOrgEx",
        4,
        move |call| {
            let (x, y) = (call.u64(1) as i32, call.u64(2) as i32);
            let Some(before) = update_dc(&s, call.u64(0), |dc| {
                std::mem::replace(&mut dc.brush_org, (x, y))
            }) else {
                s.set_last_error(ERROR_INVALID_HANDLE);
                return call.set_return_u64(0);
            };
            if call.u64(3) != 0 {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&before.0.to_le_bytes());
                b[4..].copy_from_slice(&before.1.to_le_bytes());
                let _ = s.host.write(call.u64(3) as usize, &b);
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "GetBrushOrgEx",
        2,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                s.set_last_error(ERROR_INVALID_HANDLE);
                return call.set_return_u64(0);
            };
            let mut b = [0u8; 8];
            b[..4].copy_from_slice(&dc.brush_org.0.to_le_bytes());
            b[4..].copy_from_slice(&dc.brush_org.1.to_le_bytes());
            call.set_return_u64(u64::from(s.host.write(call.u64(1) as usize, &b).is_ok()));
        },
    );

    // HPEN CreatePenIndirect(const LOGPEN *): style, width (a POINT), color
    let s = state.clone();
    registry.register(
        PEN_CREATE,
        Evidence::Documented,
        GDI32,
        "CreatePenIndirect",
        1,
        move |call| {
            let Some(b) = read_bytes_pub(&s, call.u64(0), 16) else {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            };
            let word = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("4 bytes"));
            let pen = pen_of_style(word(0), word(4) as i32, word(12));
            call.set_return_u64(insert_object(&s, Object::Pen(pen)));
        },
    );

    // HPEN ExtCreatePen(DWORD style, DWORD width, const LOGBRUSH *, DWORD count,
    // const DWORD *dashes): the style's low four bits, the width and the
    // brush's color; PS_USERSTYLE dashes and geometric ends and joins are not
    // honored.
    let s = state.clone();
    registry.register(
        PEN_CREATE,
        Evidence::Inferred,
        GDI32,
        "ExtCreatePen",
        5,
        move |call| {
            let Some(b) = read_bytes_pub(&s, call.u64(2), 16) else {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            };
            let color = u32::from_le_bytes(b[4..8].try_into().expect("4 bytes"));
            let pen = pen_of_style(call.u64(0) as u32 & 0xF, call.u64(1) as i32, color);
            call.set_return_u64(insert_object(&s, Object::Pen(pen)));
        },
    );
}

/// A pen of a `PS_*` style: 0 solid, 1 to 4 dashed, 5 null, and 6 (inside
/// frame) and 7 (user style) solid.
fn pen_of_style(style: u32, width: i32, color: u32) -> Pen {
    Pen {
        style: match style {
            1..=5 => style,
            _ => 0,
        },
        width: width.max(1),
        color: color & 0x00FF_FFFF,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashed_styles_have_patterns_and_solid_ones_do_not() {
        assert!(dashes(0).is_empty() && dashes(5).is_empty() && dashes(9).is_empty());
        assert_eq!(dashes(1), &[9, 3]);
        assert_eq!(dashes(4).len(), 6);
        assert_eq!(
            pen_of_style(6, 3, 0x01FF_0000).style,
            0,
            "inside frame is solid"
        );
        assert_eq!(pen_of_style(5, 0, 0).style, 5);
        assert_eq!(pen_of_style(2, 0, 0).width, 1, "a width of 0 is 1");
    }
}
