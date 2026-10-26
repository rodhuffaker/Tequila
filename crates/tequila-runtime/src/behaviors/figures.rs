//! More drawing (TQ66): polygons, polylines, rounded rectangles, arcs, pies
//! and chords; `InvertRect`, `FrameRect`, `DrawFocusRect`, `DrawEdge` and
//! `DrawFrameControl`; the `RECT` helpers (`SetRect`, `InflateRect`, ...);
//! the `Get` functions for a DC's modes; and bitmaps that come from or go to
//! memory: `StretchBlt`, `StretchDIBits`, `SetDIBitsToDevice`, `GetDIBits`,
//! `SetDIBits`, `CreateDIBitmap`, `CreateBitmap` and `CreateDIBSection`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use tequila_gdi::{pixel_of, sys_color, ArcKind, Bitmap, DibInfo, Rect, Rop};
use tequila_host::Host;

use super::brushes::{dashes, draw_shape, fill_of, Fill};
use super::paint::{
    brush_color, dc_of, draw, insert_object, pen_of, pen_style, read_rect, snapshot, update_dc,
    write_rect, Object,
};
use super::state::ProcessState;
use super::win32::*;
use super::window::{read_bytes, read_bytes_into};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const GDI_FIGURE: &str = "GDI.FIGURE";
pub const GDI_FRAME: &str = "GDI.FRAME";
pub const GDI_DC_QUERY: &str = "GDI.DC.QUERY";
pub const RECT_ARITHMETIC: &str = "RECT.ARITHMETIC";
pub const GDI_DIB: &str = "GDI.DIB";

const GDI32: &[&str] = &["gdi32.dll"];
const USER32: &[&str] = &["user32.dll"];
/// The most bytes of DIB bits read or written in one call.
const MAX_DIB_BYTES: usize = 128 << 20;

type State<'h, H> = ProcessState<'h, H>;

fn fail<H: Host>(s: &State<'_, H>, call: &mut tequila_abi::ImportCall, result: u64, code: u32) {
    s.set_last_error(code);
    call.set_return_u64(result);
}

// ---- DIB sections -------------------------------------------------------------

/// A bitmap whose pixels are also memory the program holds a pointer to
/// (`CreateDIBSection`): a 1, 4, 8, 16, 24 or 32-bit DIB (the indexed depths
/// carry their color table, read once at creation; a program does not
/// rewrite a DIB section's palette in place). The bitmap object has the
/// pixels drawing works on; before it is drawn on or read from they are
/// loaded from the memory, and afterwards written back to it (only the 24
/// and 32-bit depths support writing back; an 8-bit DIB, commonly an
/// alpha-only glyph mask, is read-only here).
#[derive(Debug, Clone)]
pub(crate) struct DibSection {
    pub(crate) pointer: u64,
    pub(crate) info: DibInfo,
    pub(crate) header: [u8; 40],
    pub(crate) palette: Vec<u32>,
}

/// Loads `bitmap` (which is the DIB section `handle`, if it is one) from its
/// memory.
pub(super) fn sync_in<H: Host>(s: &State<'_, H>, dib: Option<&DibSection>, bitmap: &mut Bitmap) {
    if let Some(fresh) = read_dib_bitmap(s, dib) {
        *bitmap = fresh;
    }
}

pub(super) fn read_dib_bitmap<H: Host>(
    s: &State<'_, H>,
    dib: Option<&DibSection>,
) -> Option<Bitmap> {
    let d = dib?;
    let size = d.info.stride() * d.info.height as usize;
    let timing = super::state::render_timing_enabled();
    let started = timing.then(Instant::now);
    let (fresh, read_us) = if d.info.bits == 32 {
        let count = d.info.width as usize * d.info.height as usize;
        let mut pixels = vec![0u32; count];
        let read_started = timing.then(Instant::now);
        // SAFETY: `pixels` is initialized, uniquely borrowed for the read,
        // and its u32 storage can be viewed as exactly four bytes per word.
        let raw =
            unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), count * 4) };
        let read_ok = read_bytes_into(s, d.pointer, raw);
        let read_us = read_started.map_or(0, |started| started.elapsed().as_micros());
        (
            read_ok
                .then(|| Bitmap::from_32bpp_dib_words(&d.info, pixels))
                .flatten(),
            read_us,
        )
    } else {
        let read_started = timing.then(Instant::now);
        let bytes = read_bytes(s, d.pointer, size);
        let read_us = read_started.map_or(0, |started| started.elapsed().as_micros());
        (
            bytes.and_then(|bytes| Bitmap::decode_dib(&d.info, &d.palette, &bytes)),
            read_us,
        )
    };
    if let Some(fresh) = fresh {
        if let Some(started) = started {
            let total_us = started.elapsed().as_micros();
            if total_us >= 25_000 {
                eprintln!(
                    "RENDER-DIB-SYNC size={}x{} bits={} read_us={read_us} decode_us={}",
                    d.info.width,
                    d.info.height,
                    d.info.bits,
                    total_us.saturating_sub(read_us)
                );
            }
        }
        return Some(fresh);
    }
    None
}

/// Stores `bitmap` in the DIB section's memory.
pub(super) fn sync_out<H: Host>(s: &State<'_, H>, dib: Option<&DibSection>, bitmap: &Bitmap) {
    let Some(d) = dib else { return };
    if let Some(bytes) = bitmap.encode_dib_lines(&d.info, 0, d.info.height) {
        let _ = s.host.write(d.pointer as usize, &bytes);
    }
}

/// A `BITMAPINFO` in guest memory: its header and color table.
fn read_info<H: Host>(s: &State<'_, H>, ptr: u64) -> Option<(DibInfo, Vec<u32>)> {
    let head = read_bytes(s, ptr, 40)?;
    let info = DibInfo::parse(&head)?;
    let table = read_bytes(
        s,
        ptr + info.palette_offset() as u64,
        info.palette_len() * 4,
    )?;
    Some((info, info.palette(&table)))
}

fn dib_bits<H: Host>(
    s: &State<'_, H>,
    ptr: u64,
    info: &DibInfo,
    first: u32,
    lines: u32,
) -> Option<Vec<u8>> {
    let (stride, total) = (info.stride(), info.stride() * lines as usize);
    if total > MAX_DIB_BYTES {
        return None;
    }
    read_bytes(s, ptr + (first as usize * stride) as u64, total)
}

// ---- rectangles ----------------------------------------------------------------

fn normalized(r: &Rect) -> Rect {
    Rect::new(
        r.left.min(r.right),
        r.top.min(r.bottom),
        r.left.max(r.right),
        r.top.max(r.bottom),
    )
}

fn color_of(index: u32) -> u32 {
    pixel_of(sys_color(index).unwrap_or(0))
}

const COLOR_BTNFACE: u32 = 15;
const COLOR_BTNSHADOW: u32 = 16;
const COLOR_BTNHIGHLIGHT: u32 = 20;
const COLOR_3DDKSHADOW: u32 = 21;
const COLOR_3DLIGHT: u32 = 22;
const COLOR_BTNTEXT: u32 = 18;
const COLOR_WINDOW: u32 = 5;

// DrawEdge
const BDR_RAISEDOUTER: u32 = 1;
const BDR_SUNKENOUTER: u32 = 2;
const BDR_RAISEDINNER: u32 = 4;
const BDR_SUNKENINNER: u32 = 8;
const BF_LEFT: u32 = 1;
const BF_TOP: u32 = 2;
const BF_RIGHT: u32 = 4;
const BF_BOTTOM: u32 = 8;
const BF_ADJUST: u32 = 0x2000;
const BF_FLAT: u32 = 0x4000;
const BF_MIDDLE: u32 = 0x800;

/// One 1-pixel ring inside `r`, its top and left sides in `tl` and bottom and
/// right in `br`, only the sides `sides` asks for.
fn ring(bitmap: &mut Bitmap, r: &Rect, clip: &Rect, tl: u32, br: u32, sides: u32) {
    if r.is_empty() {
        return;
    }
    if sides & BF_LEFT != 0 {
        bitmap.fill(&Rect::new(r.left, r.top, r.left + 1, r.bottom), clip, tl);
    }
    if sides & BF_TOP != 0 {
        bitmap.fill(&Rect::new(r.left, r.top, r.right, r.top + 1), clip, tl);
    }
    if sides & BF_RIGHT != 0 {
        bitmap.fill(&Rect::new(r.right - 1, r.top, r.right, r.bottom), clip, br);
    }
    if sides & BF_BOTTOM != 0 {
        bitmap.fill(
            &Rect::new(r.left, r.bottom - 1, r.right, r.bottom),
            clip,
            br,
        );
    }
}

/// Draws the 3-D border `edge` names in `r` (device coordinates), the
/// classic look: raised is light on top and left, dark on the bottom and
/// right, and sunken the reverse.
fn draw_edge(bitmap: &mut Bitmap, r: &Rect, clip: &Rect, edge: u32, flags: u32) {
    let sides = flags & 15;
    let (hi, light, shadow, dark) = (
        color_of(COLOR_BTNHIGHLIGHT),
        color_of(COLOR_3DLIGHT),
        color_of(COLOR_BTNSHADOW),
        color_of(COLOR_3DDKSHADOW),
    );
    let flat = flags & BF_FLAT != 0;
    let face = color_of(COLOR_BTNFACE);
    let outer = if edge & BDR_RAISEDOUTER != 0 {
        Some((hi, dark))
    } else if edge & BDR_SUNKENOUTER != 0 {
        Some((shadow, hi))
    } else {
        None
    };
    let inner = if edge & BDR_RAISEDINNER != 0 {
        Some((light, shadow))
    } else if edge & BDR_SUNKENINNER != 0 {
        Some((dark, light))
    } else {
        None
    };
    let mut at = *r;
    if let Some((tl, br)) = outer {
        let (tl, br) = if flat { (face, face) } else { (tl, br) };
        ring(bitmap, &at, clip, tl, br, sides);
        at = Rect::new(at.left + 1, at.top + 1, at.right - 1, at.bottom - 1);
    }
    if let Some((tl, br)) = inner {
        let (tl, br) = if flat { (face, face) } else { (tl, br) };
        ring(bitmap, &at, clip, tl, br, sides);
        at = Rect::new(at.left + 1, at.top + 1, at.right - 1, at.bottom - 1);
    }
    if flags & BF_MIDDLE != 0 {
        bitmap.fill(&at, clip, face);
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // ---- RECT arithmetic ---------------------------------------------------------
    // BOOL SetRect(RECT *, l, t, r, b); SetRectEmpty(RECT *); CopyRect(dst, src);
    // InflateRect(RECT *, dx, dy); OffsetRect(RECT *, dx, dy); IsRectEmpty;
    // EqualRect; UnionRect(dst, a, b); SubtractRect(dst, a, b); PtInRect(rect, POINT).
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "SetRect",
        5,
        move |call| {
            let v = |i| call.u64(i) as i32;
            call.set_return_u64(u64::from(write_rect(
                &s,
                call.u64(0),
                &Rect::new(v(1), v(2), v(3), v(4)),
            )));
        },
    );
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "SetRectEmpty",
        1,
        move |call| {
            call.set_return_u64(u64::from(write_rect(&s, call.u64(0), &Rect::default())));
        },
    );
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "CopyRect",
        2,
        move |call| match read_rect(&s, call.u64(1)) {
            Some(r) => call.set_return_u64(u64::from(write_rect(&s, call.u64(0), &r))),
            None => call.set_return_u64(0),
        },
    );
    for (function, inflate) in [("InflateRect", true), ("OffsetRect", false)] {
        let s = state.clone();
        registry.register(
            RECT_ARITHMETIC,
            Evidence::Documented,
            USER32,
            function,
            3,
            move |call| {
                let Some(r) = read_rect(&s, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let (dx, dy) = (call.u64(1) as i32, call.u64(2) as i32);
                let moved = if inflate {
                    Rect::new(r.left - dx, r.top - dy, r.right + dx, r.bottom + dy)
                } else {
                    r.offset(dx, dy)
                };
                call.set_return_u64(u64::from(write_rect(&s, call.u64(0), &moved)));
            },
        );
    }
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "IsRectEmpty",
        1,
        move |call| {
            call.set_return_u64(read_rect(&s, call.u64(0)).is_none_or(|r| r.is_empty()) as u64);
        },
    );
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "EqualRect",
        2,
        move |call| match (read_rect(&s, call.u64(0)), read_rect(&s, call.u64(1))) {
            (Some(a), Some(b)) => call.set_return_u64(u64::from(a == b)),
            _ => call.set_return_u64(0),
        },
    );
    // A POINT is passed by value, both halves in one register.
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "PtInRect",
        2,
        move |call| {
            let Some(r) = read_rect(&s, call.u64(0)) else {
                return call.set_return_u64(0);
            };
            let p = call.u64(1);
            let (x, y) = (p as u32 as i32, (p >> 32) as u32 as i32);
            call.set_return_u64(u64::from(
                x >= r.left && x < r.right && y >= r.top && y < r.bottom,
            ));
        },
    );
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "UnionRect",
        3,
        move |call| {
            let (Some(a), Some(b)) = (read_rect(&s, call.u64(1)), read_rect(&s, call.u64(2)))
            else {
                return call.set_return_u64(0);
            };
            // An empty rectangle adds nothing; two of them are an empty result.
            let u = match (a.is_empty(), b.is_empty()) {
                (true, true) => Rect::default(),
                (true, false) => b,
                (false, true) => a,
                _ => a.union(&b),
            };
            write_rect(&s, call.u64(0), &u);
            call.set_return_u64(u64::from(!u.is_empty()));
        },
    );
    // SubtractRect: the first minus the second, when what is left is still a
    // rectangle (the second covers the first's full width or height on one
    // side); otherwise the first, unchanged.
    let s = state.clone();
    registry.register(
        RECT_ARITHMETIC,
        Evidence::Documented,
        USER32,
        "SubtractRect",
        3,
        move |call| {
            let (Some(a), Some(b)) = (read_rect(&s, call.u64(1)), read_rect(&s, call.u64(2)))
            else {
                return call.set_return_u64(0);
            };
            let mut out = a;
            let cover = a.intersect(&b);
            if !cover.is_empty() {
                if cover.top == a.top && cover.bottom == a.bottom {
                    if cover.left == a.left {
                        out.left = cover.right
                    } else if cover.right == a.right {
                        out.right = cover.left
                    }
                } else if cover.left == a.left && cover.right == a.right {
                    if cover.top == a.top {
                        out.top = cover.bottom
                    } else if cover.bottom == a.bottom {
                        out.bottom = cover.top
                    }
                }
            }
            write_rect(&s, call.u64(0), &out);
            call.set_return_u64(u64::from(!out.is_empty()));
        },
    );

    // ---- a DC's modes: the Get side ----------------------------------------------
    for (function, which) in [
        ("GetBkColor", 0),
        ("GetTextColor", 1),
        ("GetBkMode", 2),
        ("GetROP2", 3),
        ("GetPolyFillMode", 4),
        ("GetStretchBltMode", 5),
    ] {
        let s = state.clone();
        registry.register(
            GDI_DC_QUERY,
            Evidence::Documented,
            GDI32,
            function,
            1,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(
                        &s,
                        call,
                        if which == 0 || which == 1 {
                            0xFFFF_FFFF
                        } else {
                            0
                        },
                        ERROR_INVALID_HANDLE,
                    );
                };
                call.set_return_u64(u64::from(match which {
                    0 => dc.bk_color,
                    1 => dc.text_color,
                    2 => dc.bk_mode,
                    3 => dc.rop2,
                    4 => dc.poly_fill,
                    _ => dc.stretch_mode,
                }));
            },
        );
    }
    for (function, which) in [
        ("SetROP2", 0),
        ("SetPolyFillMode", 1),
        ("SetStretchBltMode", 2),
    ] {
        let s = state.clone();
        registry.register(
            GDI_DC_QUERY,
            Evidence::Documented,
            GDI32,
            function,
            2,
            move |call| {
                let value = call.u64(1) as u32;
                let previous = update_dc(&s, call.u64(0), |dc| {
                    let slot = match which {
                        0 => &mut dc.rop2,
                        1 => &mut dc.poly_fill,
                        _ => &mut dc.stretch_mode,
                    };
                    std::mem::replace(slot, value)
                });
                match previous {
                    Some(p) => call.set_return_u64(u64::from(p)),
                    None => fail(&s, call, 0, ERROR_INVALID_HANDLE),
                }
            },
        );
    }
    // BOOL GetCurrentPositionEx(HDC, POINT *)
    let s = state.clone();
    registry.register(
        GDI_DC_QUERY,
        Evidence::Documented,
        GDI32,
        "GetCurrentPositionEx",
        2,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let mut b = [0u8; 8];
            b[..4].copy_from_slice(&dc.position.0.to_le_bytes());
            b[4..].copy_from_slice(&dc.position.1.to_le_bytes());
            if s.host.write(call.u64(1) as usize, &b).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );
    // ---- figures --------------------------------------------------------------------
    // BOOL Polygon(HDC, const POINT *, int count); Polyline(HDC, const POINT *,
    // int); PolylineTo(HDC, const POINT *, DWORD): from the current position,
    // which moves to the last point.
    for (function, kind) in [("Polygon", 0), ("Polyline", 1), ("PolylineTo", 2)] {
        let s = state.clone();
        registry.register(
            GDI_FIGURE,
            Evidence::Documented,
            GDI32,
            function,
            3,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let count = call.u64(2) as i32;
                if !(0..=65_536).contains(&count) {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let Some(mut points) = super::region_points(&s, call.u64(1), count as usize) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                if kind == 2 {
                    points.insert(0, dc.position);
                }
                let last = points.last().copied();
                let shifted: Vec<(i32, i32)> = points
                    .iter()
                    .map(|p| (p.0 + dc.origin.0, p.1 + dc.origin.1))
                    .collect();
                let pen = pen_of(&s, &dc);
                let f = fill_of(&s, &dc, dc.brush).unwrap_or(Fill::Nothing);
                if kind == 0 {
                    draw_shape(&s, &dc, &f, pen, |bm, inside, pen| {
                        bm.polygon(&shifted, &dc.clip, inside, pen, dc.poly_fill == 2)
                    });
                } else {
                    let dash = dashes(pen_style(&s, &dc));
                    draw(&s, &dc, |bm| {
                        if let Some((pixel, width)) = pen {
                            if dash.is_empty() {
                                bm.polyline(&shifted, false, &dc.clip, pixel, width);
                            } else {
                                let mut phase = 0;
                                for pair in shifted.windows(2) {
                                    bm.dashed_line(
                                        pair[0], pair[1], &dc.clip, pixel, width, dash, &mut phase,
                                    );
                                }
                            }
                        }
                    });
                }
                if kind == 2 {
                    if let Some(p) = last {
                        update_dc(&s, call.u64(0), |d| d.position = p);
                    }
                }
                call.set_return_u64(1);
            },
        );
    }

    // BOOL PolyPolygon(HDC, const POINT *, const INT *counts, int polygons)
    let s = state.clone();
    registry.register(
        GDI_FIGURE,
        Evidence::Documented,
        GDI32,
        "PolyPolygon",
        4,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let polygons = call.u64(3) as i32;
            if !(1..=4096).contains(&polygons) {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let Some(counts) = read_bytes(&s, call.u64(2), polygons as usize * 4) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let counts: Vec<usize> = counts
                .chunks_exact(4)
                .map(|c| i32::from_le_bytes(c.try_into().expect("4 bytes")).max(0) as usize)
                .collect();
            let Some(point_count) = counts
                .iter()
                .try_fold(0usize, |total, &n| total.checked_add(n))
                .filter(|&total| total <= 1_000_000)
            else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let Some(all) = super::region_points(&s, call.u64(1), point_count) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let pen = pen_of(&s, &dc);
            let f = fill_of(&s, &dc, dc.brush).unwrap_or(Fill::Nothing);
            let mut at = 0;
            for n in counts {
                let shifted: Vec<(i32, i32)> = all[at..at + n]
                    .iter()
                    .map(|p| (p.0 + dc.origin.0, p.1 + dc.origin.1))
                    .collect();
                at += n;
                draw_shape(&s, &dc, &f, pen, |bm, inside, pen| {
                    bm.polygon(&shifted, &dc.clip, inside, pen, dc.poly_fill == 2)
                });
            }
            call.set_return_u64(1);
        },
    );

    // BOOL RoundRect(HDC, l, t, r, b, ellipse width, ellipse height)
    let s = state.clone();
    registry.register(
        GDI_FIGURE,
        Evidence::Documented,
        GDI32,
        "RoundRect",
        7,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let v = |i| call.u64(i) as i32;
            let r = normalized(&Rect::new(v(1), v(2), v(3), v(4))).offset(dc.origin.0, dc.origin.1);
            let pen = pen_of(&s, &dc);
            let f = fill_of(&s, &dc, dc.brush).unwrap_or(Fill::Nothing);
            draw_shape(&s, &dc, &f, pen, |bm, inside, pen| {
                bm.round_rect(&r, v(5).abs(), v(6).abs(), &dc.clip, inside, pen)
            });
            call.set_return_u64(1);
        },
    );

    // BOOL Arc/Pie/Chord(HDC, l, t, r, b, xStart, yStart, xEnd, yEnd)
    for (function, kind) in [
        ("Arc", ArcKind::Arc),
        ("Pie", ArcKind::Pie),
        ("Chord", ArcKind::Chord),
    ] {
        let s = state.clone();
        registry.register(
            GDI_FIGURE,
            Evidence::Documented,
            GDI32,
            function,
            9,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let v = |i| call.u64(i) as i32;
                let r =
                    normalized(&Rect::new(v(1), v(2), v(3), v(4))).offset(dc.origin.0, dc.origin.1);
                let (start, end) = (
                    (v(5) + dc.origin.0, v(6) + dc.origin.1),
                    (v(7) + dc.origin.0, v(8) + dc.origin.1),
                );
                let pen = pen_of(&s, &dc);
                let f = fill_of(&s, &dc, dc.brush).unwrap_or(Fill::Nothing);
                draw_shape(&s, &dc, &f, pen, |bm, inside, pen| {
                    bm.arc(&r, start, end, kind, &dc.clip, inside, pen)
                });
                call.set_return_u64(1);
            },
        );
    }

    // ---- frames ----------------------------------------------------------------------
    // BOOL InvertRect(HDC, const RECT *)
    let s = state.clone();
    registry.register(
        GDI_FRAME,
        Evidence::Documented,
        USER32,
        "InvertRect",
        2,
        move |call| {
            let (Some(dc), Some(r)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let r = normalized(&r).offset(dc.origin.0, dc.origin.1);
            let none = Bitmap::new(1, 1, 0);
            draw(&s, &dc, |bm| {
                bm.blit(&r, &dc.clip, &none, (0, 0), Rop::DstInvert, 0)
            });
            call.set_return_u64(1);
        },
    );
    // int FrameRect(HDC, const RECT *, HBRUSH): a border of one pixel
    let s = state.clone();
    registry.register(
        GDI_FRAME,
        Evidence::Documented,
        USER32,
        "FrameRect",
        3,
        move |call| {
            let (Some(dc), Some(r)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(color) = brush_color(&s, call.u64(2)).flatten() else {
                return call.set_return_u64(1);
            };
            let r = normalized(&r).offset(dc.origin.0, dc.origin.1);
            draw(&s, &dc, |bm| {
                ring(bm, &r, &dc.clip, pixel_of(color), pixel_of(color), 15)
            });
            call.set_return_u64(1);
        },
    );
    // BOOL DrawFocusRect(HDC, const RECT *): a dotted border, drawn by
    // inverting every other pixel, so drawing it again takes it away.
    let s = state.clone();
    registry.register(
        GDI_FRAME,
        Evidence::Documented,
        USER32,
        "DrawFocusRect",
        2,
        move |call| {
            let (Some(dc), Some(r)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let r = normalized(&r).offset(dc.origin.0, dc.origin.1);
            let none = Bitmap::new(1, 1, 0);
            draw(&s, &dc, |bm| {
                let mut dot = |x: i32, y: i32| {
                    if (x + y) % 2 == 0 {
                        bm.blit(
                            &Rect::new(x, y, x + 1, y + 1),
                            &dc.clip,
                            &none,
                            (0, 0),
                            Rop::DstInvert,
                            0,
                        );
                    }
                };
                for x in r.left..r.right {
                    dot(x, r.top);
                    dot(x, r.bottom - 1);
                }
                for y in r.top + 1..r.bottom - 1 {
                    dot(r.left, y);
                    dot(r.right - 1, y);
                }
            });
            call.set_return_u64(1);
        },
    );
    // BOOL DrawEdge(HDC, RECT *, UINT edge, UINT flags): BF_ADJUST leaves the
    // rectangle as what is inside the border.
    let s = state.clone();
    registry.register(
        GDI_FRAME,
        Evidence::Documented,
        USER32,
        "DrawEdge",
        4,
        move |call| {
            let (Some(dc), Some(r)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let (edge, flags) = (call.u64(2) as u32, call.u64(3) as u32);
            let target = normalized(&r).offset(dc.origin.0, dc.origin.1);
            draw(&s, &dc, |bm| draw_edge(bm, &target, &dc.clip, edge, flags));
            if flags & BF_ADJUST != 0 {
                let width = i32::from(edge & (BDR_RAISEDOUTER | BDR_SUNKENOUTER) != 0)
                    + i32::from(edge & (BDR_RAISEDINNER | BDR_SUNKENINNER) != 0);
                let shrunk = Rect::new(
                    r.left + if flags & BF_LEFT != 0 { width } else { 0 },
                    r.top + if flags & BF_TOP != 0 { width } else { 0 },
                    r.right - if flags & BF_RIGHT != 0 { width } else { 0 },
                    r.bottom - if flags & BF_BOTTOM != 0 { width } else { 0 },
                );
                write_rect(&s, call.u64(1), &shrunk);
            }
            call.set_return_u64(1);
        },
    );
    // BOOL DrawFrameControl(HDC, RECT *, UINT type, UINT state): push
    // buttons, check boxes and radio buttons (DFC_BUTTON), the scroll bar
    // arrows (DFC_SCROLL) and the caption buttons (DFC_CAPTION).
    let s = state.clone();
    registry.register(
        GDI_FRAME,
        Evidence::Inferred,
        USER32,
        "DrawFrameControl",
        4,
        move |call| {
            let (Some(dc), Some(r)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let (kind, st) = (call.u64(2) as u32, call.u64(3) as u32);
            let target = normalized(&r).offset(dc.origin.0, dc.origin.1);
            draw(&s, &dc, |bm| draw_control(bm, &target, &dc.clip, kind, st));
            call.set_return_u64(1);
        },
    );

    // ---- bitmaps to and from memory ------------------------------------------------
    // BOOL StretchBlt(HDC dest, x, y, w, h, HDC src, x, y, w, h, DWORD rop)
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "StretchBlt",
        11,
        move |call| {
            let (Some(dest), Some(src)) = (dc_of(&s, call.u64(0)), dc_of(&s, call.u64(5))) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(rop) = Rop::from_code(call.u64(10) as u32) else {
                return fail(&s, call, 0, ERROR_NOT_SUPPORTED);
            };
            let v = |i| call.u64(i) as i32;
            let Some(source) = snapshot(&s, &src) else {
                return call.set_return_u64(1);
            };
            let pattern = brush_color(&s, dest.brush).flatten().map_or(0, pixel_of);
            let d = (v(1) + dest.origin.0, v(2) + dest.origin.1, v(3), v(4));
            let sr = (v(6) + src.origin.0, v(7) + src.origin.1, v(8), v(9));
            draw(&s, &dest, |bm| {
                bm.stretch_blit(d, &dest.clip, &source, sr, rop, pattern)
            });
            call.set_return_u64(1);
        },
    );

    // int StretchDIBits(HDC, xDest, yDest, wDest, hDest, xSrc, ySrc, wSrc,
    // hSrc, const VOID *bits, const BITMAPINFO *, UINT usage, DWORD rop): the
    // scan lines drawn, or GDI_ERROR (-1).
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "StretchDIBits",
        13,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(
                    &s,
                    call,
                    u64::MAX >> 32 << 32 | 0xFFFF_FFFF,
                    ERROR_INVALID_HANDLE,
                );
            };
            let v = |i| call.u64(i) as i32;
            let Some((info, palette)) = read_info(&s, call.u64(10)) else {
                return fail(
                    &s,
                    call,
                    u64::MAX >> 32 << 32 | 0xFFFF_FFFF,
                    ERROR_INVALID_PARAMETER,
                );
            };
            let Some(bits) = dib_bits(&s, call.u64(9), &info, 0, info.height) else {
                return fail(&s, call, u64::MAX >> 32 << 32 | 0xFFFF_FFFF, ERROR_NOACCESS);
            };
            let Some(image) = Bitmap::decode_dib(&info, &palette, &bits) else {
                return fail(
                    &s,
                    call,
                    u64::MAX >> 32 << 32 | 0xFFFF_FFFF,
                    ERROR_INVALID_PARAMETER,
                );
            };
            let rop = Rop::from_code(call.u64(12) as u32).unwrap_or(Rop::SrcCopy);
            let pattern = brush_color(&s, dc.brush).flatten().map_or(0, pixel_of);
            // The source rectangle's y is measured from the bottom of a bottom-up DIB.
            let (sx, mut sy, sw, sh) = (v(5), v(6), v(7), v(8));
            if !info.top_down {
                sy = info.height as i32 - sy - sh.abs();
            }
            let d = (v(1) + dc.origin.0, v(2) + dc.origin.1, v(3), v(4));
            // Neither this file nor BitBlt's own trace (TEQUILA_RM12_BITMAP_TRACE)
            // has ever logged StretchDIBits -- a plausible route for a
            // software-rendered canvas to push a finished bitmap straight
            // to the screen, unlike BitBlt which copies between two DCs.
            static STRETCH_DIB_LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_GDI_TEXT_TRACE").is_some()
                && STRETCH_DIB_LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                let title = s
                    .windows
                    .lock()
                    .ok()
                    .and_then(|windows| windows.window(dc.top).map(|w| w.text.clone()))
                    .unwrap_or_default();
                eprintln!(
                    "GDI-STRETCH-DIBITS hwnd={:#x} top={:#x} title={title:?} dest={d:?} src_size={}x{} usage={}",
                    dc.hwnd, dc.top, info.width, info.height, call.u64(11)
                );
            }
            draw(&s, &dc, |bm| {
                bm.stretch_blit(d, &dc.clip, &image, (sx, sy, sw, sh), rop, pattern)
            });
            call.set_return_u64(u64::from(info.height));
        },
    );

    // int SetDIBitsToDevice(HDC, xDest, yDest, w, h, xSrc, ySrc, uStartScan,
    // cScanLines, const VOID *bits, const BITMAPINFO *, UINT usage)
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "SetDIBitsToDevice",
        12,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let v = |i| call.u64(i) as i32;
            let (start, lines) = (call.u64(7) as u32, call.u64(8) as u32);
            let Some((info, palette)) = read_info(&s, call.u64(10)) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let Some(bits) = dib_bits(&s, call.u64(9), &info, 0, lines) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            // The scan lines given, as a piece of the picture: for a bottom-up
            // DIB the first is the picture's bottom.
            let Some(piece) = Bitmap::decode_dib_lines(&info, &palette, &bits, 0, lines) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let piece_top = if info.top_down {
                start as i32
            } else {
                info.height as i32 - start as i32 - lines as i32
            };
            // (xSrc, ySrc) name a point of the whole picture; `w` by `h` of it lands at (xDest, yDest).
            let (w, h) = (v(3), v(4));
            let dest = Rect::new(
                v(1) + dc.origin.0,
                v(2) + dc.origin.1,
                v(1) + dc.origin.0 + w,
                v(2) + dc.origin.1 + h,
            );
            let (sx, sy) = (v(5), v(6) - piece_top);
            static SET_DIBITS_LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_GDI_TEXT_TRACE").is_some()
                && SET_DIBITS_LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                let title = s
                    .windows
                    .lock()
                    .ok()
                    .and_then(|windows| windows.window(dc.top).map(|w| w.text.clone()))
                    .unwrap_or_default();
                eprintln!(
                    "GDI-SET-DIBITS-TO-DEVICE hwnd={:#x} top={:#x} title={title:?} dest={dest:?} src_size={}x{} lines={lines}",
                    dc.hwnd, dc.top, info.width, info.height
                );
            }
            draw(&s, &dc, |bm| {
                bm.blit(&dest, &dc.clip, &piece, (sx, sy), Rop::SrcCopy, 0)
            });
            call.set_return_u64(u64::from(lines));
        },
    );

    // BOOL AlphaBlend(HDC hdcDest, int xDest, int yDest, int wDest,
    // int hDest, HDC hdcSrc, int xSrc, int ySrc, int wSrc, int hSrc,
    // BLENDFUNCTION blend): unlike BitBlt/StretchBlt (replace), this always
    // source-over blends the source bitmap onto the destination, honoring
    // per-pixel source alpha (`AC_SRC_ALPHA`, the struct's 4th byte) and/or
    // a constant blend factor (its 3rd byte, `SourceConstantAlpha`) -- the
    // standard way a software-rendered canvas composites anti-aliased
    // coverage (e.g. rasterized glyph masks) onto a background. `msimg32.dll`
    // was entirely unregistered before this; any guest call would have hit
    // the unresolved-import exit path. `BLENDFUNCTION` is 4 bytes, passed by
    // value, so it arrives packed into this argument's low 32 bits.
    let s = state.clone();
    registry.register(
        "GDI.ALPHABLEND",
        Evidence::Documented,
        &["msimg32.dll"],
        "AlphaBlend",
        11,
        move |call| {
            let Some(dest_dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(src_dc) = dc_of(&s, call.u64(5)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let v = |i| call.u64(i) as i32;
            let (xd, yd, wd, hd) = (v(1), v(2), v(3), v(4));
            let (xs, ys, ws, hs) = (v(6), v(7), v(8), v(9));
            static ALPHA_BLEND_LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_GDI_TEXT_TRACE").is_some()
                && ALPHA_BLEND_LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                let title = s
                    .windows
                    .lock()
                    .ok()
                    .and_then(|windows| windows.window(dest_dc.top).map(|w| w.text.clone()))
                    .unwrap_or_default();
                eprintln!(
                    "GDI-ALPHABLEND hwnd={:#x} top={:#x} title={title:?} dest=({xd},{yd},{wd}x{hd}) src=({xs},{ys},{ws}x{hs}) blend={:#010x}",
                    dest_dc.hwnd,
                    dest_dc.top,
                    call.u64(10)
                );
            }
            if wd <= 0 || hd <= 0 || ws <= 0 || hs <= 0 {
                return call.set_return_u64(1);
            }
            let blend = call.u64(10) as u32;
            let src_const_alpha = (blend >> 16) & 0xff;
            let per_pixel_alpha = (blend >> 24) & 0xff != 0; // AC_SRC_ALPHA
            let Some(source) = snapshot(&s, &src_dc) else {
                return call.set_return_u64(1);
            };
            let (dx0, dy0) = (xd + dest_dc.origin.0, yd + dest_dc.origin.1);
            let (sx0, sy0) = (xs + src_dc.origin.0, ys + src_dc.origin.1);
            draw(&s, &dest_dc, |bm| {
                let clip = dest_dc.clip;
                for row in 0..hd {
                    let sy = sy0 + row * hs / hd;
                    for col in 0..wd {
                        let sx = sx0 + col * ws / wd;
                        let Some(pixel) = source.pixel(sx, sy) else {
                            continue;
                        };
                        let src_a = pixel >> 24;
                        let effective_a = if per_pixel_alpha {
                            src_a * src_const_alpha / 255
                        } else {
                            src_const_alpha
                        };
                        let blended = (effective_a << 24) | (pixel & 0x00ff_ffff);
                        bm.blend_pixel(dx0 + col, dy0 + row, &clip, blended);
                    }
                }
            });
            call.set_return_u64(1);
        },
    );

    // int GetDIBits(HDC, HBITMAP, UINT start, UINT lines, LPVOID bits,
    // BITMAPINFO *, UINT usage): the scan lines copied, in the shape the
    // header asks for (24 or 32 bits); with NULL bits, the header is filled in.
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "GetDIBits",
        7,
        move |call| {
            let (hbm, start, lines, bits, info_ptr) = (
                call.u64(1),
                call.u64(2) as u32,
                call.u64(3) as u32,
                call.u64(4),
                call.u64(5),
            );
            let image = {
                let gdi = s.gdi.lock().expect("gdi mutex");
                gdi.bitmaps.get(&hbm).cloned()
            };
            let Some(mut image) = image else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let dib = s.gdi.lock().expect("gdi mutex").dibs.get(&hbm).cloned();
            sync_in(&s, dib.as_ref(), &mut image);
            let Some(head) = read_bytes(&s, info_ptr, 40) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let mut head = head;
            let asked_bits = u16::from_le_bytes([head[14], head[15]]);
            if bits == 0 || asked_bits == 0 {
                // Describe the bitmap: 32 bits, bottom-up, uncompressed.
                head[0..4].copy_from_slice(&40u32.to_le_bytes());
                head[4..8].copy_from_slice(&(image.width() as i32).to_le_bytes());
                head[8..12].copy_from_slice(&(image.height() as i32).to_le_bytes());
                head[12..14].copy_from_slice(&1u16.to_le_bytes());
                head[14..16].copy_from_slice(&32u16.to_le_bytes());
                head[16..20].copy_from_slice(&0u32.to_le_bytes());
                head[20..24].copy_from_slice(&(image.width() * image.height() * 4).to_le_bytes());
                let _ = s.host.write(info_ptr as usize, &head);
                return call.set_return_u64(u64::from(image.height()));
            }
            let Some(mut info) = DibInfo::parse(&head) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            if (info.width, info.height) != (image.width(), image.height()) {
                info.width = image.width();
                info.height = image.height();
            }
            let Some(out) =
                image.encode_dib_lines(&info, start, lines.min(info.height.saturating_sub(start)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            if out.len() > MAX_DIB_BYTES || s.host.write(bits as usize, &out).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(u64::from(lines.min(info.height.saturating_sub(start))));
        },
    );

    // int SetDIBits(HDC, HBITMAP, UINT start, UINT lines, const VOID *bits,
    // const BITMAPINFO *, UINT usage): the scan lines written into the bitmap.
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "SetDIBits",
        7,
        move |call| {
            let (hbm, start, lines) = (call.u64(1), call.u64(2) as u32, call.u64(3) as u32);
            let Some((info, palette)) = read_info(&s, call.u64(5)) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let Some(bits) = dib_bits(&s, call.u64(4), &info, 0, lines) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let Some(piece) = Bitmap::decode_dib_lines(&info, &palette, &bits, 0, lines) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            let dib = gdi.dibs.get(&hbm).cloned();
            let Some(image) = gdi.bitmaps.get_mut(&hbm) else {
                drop(gdi);
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            sync_in(&s, dib.as_ref(), image);
            let top = if info.top_down {
                start as i32
            } else {
                image.height() as i32 - start as i32 - lines as i32
            };
            let dest = Rect::new(0, top, piece.width() as i32, top + lines as i32);
            let clip = image.bounds();
            image.blit(&dest, &clip, &piece, (0, 0), Rop::SrcCopy, 0);
            sync_out(&s, dib.as_ref(), image);
            call.set_return_u64(u64::from(lines));
        },
    );

    // HBITMAP CreateDIBitmap(HDC, const BITMAPINFOHEADER *, DWORD flags, const
    // VOID *bits, const BITMAPINFO *, UINT usage): CBM_INIT (4) takes the pixels
    // from `bits`; without it the bitmap starts black.
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "CreateDIBitmap",
        6,
        move |call| {
            let Some(head) = read_bytes(&s, call.u64(1), 40) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let Some(header) = DibInfo::parse(&head) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let mut image = Bitmap::new(header.width, header.height, 0xFF00_0000);
            if call.u64(2) as u32 & 4 != 0 && call.u64(3) != 0 {
                let Some((info, palette)) = read_info(&s, call.u64(4)) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let Some(bits) = dib_bits(&s, call.u64(3), &info, 0, info.height) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                match Bitmap::decode_dib(&info, &palette, &bits) {
                    Some(b) => image = b,
                    None => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                }
            }
            let handle = insert_object(&s, Object::Bitmap);
            s.gdi
                .lock()
                .expect("gdi mutex")
                .bitmaps
                .insert(handle, image);
            call.set_return_u64(handle);
        },
    );

    // HBITMAP CreateBitmap(width, height, planes, bits per pixel, const VOID *
    // bits): 1 bit per pixel (0 black, 1 white; rows padded to 2 bytes), or 24
    // or 32; without bits, black.
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Documented,
        GDI32,
        "CreateBitmap",
        5,
        move |call| {
            let (w, h, bpp, bits) = (
                call.u64(0) as i32,
                call.u64(1) as i32,
                call.u64(3) as u32,
                call.u64(4),
            );
            if !(1..=16_384).contains(&w)
                || !(1..=16_384).contains(&h)
                || w as u64 * h as u64 > 32 * 1024 * 1024
                || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
            {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let mut image = Bitmap::new(w as u32, h as u32, 0xFF00_0000);
            if bits != 0 && matches!(bpp, 1 | 24 | 32) {
                // A DDB's rows are word-aligned and run top to bottom.
                let Some(stride) = (w as usize)
                    .checked_mul(bpp as usize)
                    .map(|bits| bits.div_ceil(16) * 2)
                else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let Some(size) = stride.checked_mul(h as usize) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let Some(data) = read_bytes(&s, bits, size) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let line = &data[y * stride..];
                        let pixel = match bpp {
                            1 => {
                                if line[x / 8] >> (7 - x % 8) & 1 == 1 {
                                    0xFFFF_FFFF
                                } else {
                                    0xFF00_0000
                                }
                            }
                            24 => {
                                0xFF00_0000
                                    | u32::from_le_bytes([
                                        line[x * 3],
                                        line[x * 3 + 1],
                                        line[x * 3 + 2],
                                        0,
                                    ])
                            }
                            _ => {
                                0xFF00_0000
                                    | u32::from_le_bytes([
                                        line[x * 4],
                                        line[x * 4 + 1],
                                        line[x * 4 + 2],
                                        0,
                                    ])
                            }
                        };
                        image.fill(
                            &Rect::new(x as i32, y as i32, x as i32 + 1, y as i32 + 1),
                            &Rect::sized(w, h),
                            pixel,
                        );
                    }
                }
            }
            let handle = insert_object(&s, Object::Bitmap);
            s.gdi
                .lock()
                .expect("gdi mutex")
                .bitmaps
                .insert(handle, image);
            call.set_return_u64(handle);
        },
    );

    // HBITMAP CreateDIBSection(HDC, const BITMAPINFO *, UINT usage, VOID **bits,
    // HANDLE section, DWORD offset): a 24 or 32-bit bitmap whose pixels the
    // program also writes as memory. The memory is on the process heap and
    // lives until the process ends (DeleteObject does not free it).
    let s = state.clone();
    registry.register(
        GDI_DIB,
        Evidence::Inferred,
        GDI32,
        "CreateDIBSection",
        6,
        move |call| {
            let Some((info, palette)) = read_info(&s, call.u64(1)) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let Some(header) = read_bytes(&s, call.u64(1), 40) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            if call.u64(4) != 0 {
                return fail(&s, call, 0, ERROR_NOT_SUPPORTED);
            }
            let size = info.stride() * info.height as usize;
            if size == 0 || size > MAX_DIB_BYTES {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let Ok(pointer) = s.heaps.alloc(heap, size, true) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            if call.u64(3) != 0
                && s.host
                    .write(call.u64(3) as usize, &(pointer as u64).to_le_bytes())
                    .is_err()
            {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            let handle = insert_object(&s, Object::Bitmap);
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            gdi.bitmaps
                .insert(handle, Bitmap::new(info.width, info.height, 0xFF00_0000));
            gdi.dibs.insert(
                handle,
                DibSection {
                    pointer: pointer as u64,
                    info,
                    header: header.try_into().expect("40-byte DIB header"),
                    palette,
                },
            );
            call.set_return_u64(handle);
        },
    );
}

/// Draws a `DrawFrameControl` control of type `kind` (`DFC_*`) in `state`.
fn draw_control(bm: &mut Bitmap, r: &Rect, clip: &Rect, kind: u32, state: u32) {
    const DFC_CAPTION: u32 = 1;
    const DFC_SCROLL: u32 = 3;
    const DFC_BUTTON: u32 = 4;
    const DFCS_PUSHED: u32 = 0x200;
    const DFCS_CHECKED: u32 = 0x400;
    const DFCS_INACTIVE: u32 = 0x100;
    const DFCS_FLAT: u32 = 0x4000;
    let text = color_of(if state & DFCS_INACTIVE != 0 {
        COLOR_BTNSHADOW
    } else {
        COLOR_BTNTEXT
    });
    let face = color_of(COLOR_BTNFACE);
    let pushed = state & DFCS_PUSHED != 0;
    let edge = |bm: &mut Bitmap, r: &Rect, up: bool| {
        let (e, f) = if state & DFCS_FLAT != 0 {
            (BDR_SUNKENOUTER, BF_RECT_FLAT)
        } else if up {
            (BDR_RAISEDOUTER | BDR_RAISEDINNER, 15 | BF_MIDDLE)
        } else {
            (BDR_SUNKENOUTER | BDR_SUNKENINNER, 15 | BF_MIDDLE)
        };
        draw_edge(bm, r, clip, e, f);
    };
    const BF_RECT_FLAT: u32 = 15 | BF_MIDDLE | BF_FLAT;
    match kind {
        DFC_BUTTON => match state & 0xFF {
            // DFCS_BUTTONCHECK 0x1, DFCS_BUTTONRADIO 0x4
            0x1 | 0x10 => {
                let side = r.width().min(r.height()).min(13);
                let b = Rect::new(r.left, r.top, r.left + side, r.top + side);
                draw_edge(bm, &b, clip, BDR_SUNKENOUTER | BDR_SUNKENINNER, 15);
                let inner = Rect::new(b.left + 2, b.top + 2, b.right - 2, b.bottom - 2);
                bm.fill(
                    &inner,
                    clip,
                    color_of(if state & (DFCS_PUSHED | DFCS_INACTIVE) != 0 {
                        COLOR_BTNFACE
                    } else {
                        COLOR_WINDOW
                    }),
                );
                if state & DFCS_CHECKED != 0 {
                    // A check mark of two strokes.
                    let (x, y) = (b.left + 3, b.top + side / 2);
                    bm.polyline(
                        &[(x, y), (x + 2, y + 2), (x + 6, y - 2)],
                        false,
                        clip,
                        text,
                        1,
                    );
                    bm.polyline(
                        &[(x, y + 1), (x + 2, y + 3), (x + 6, y - 1)],
                        false,
                        clip,
                        text,
                        1,
                    );
                }
            }
            0x4 | 0x2 => {
                let side = r.width().min(r.height()).min(13);
                let b = Rect::new(r.left, r.top, r.left + side, r.top + side);
                bm.ellipse(
                    &b,
                    clip,
                    Some(color_of(COLOR_WINDOW)),
                    Some((color_of(COLOR_BTNSHADOW), 1)),
                );
                if state & DFCS_CHECKED != 0 {
                    let c = Rect::new(b.left + 4, b.top + 4, b.right - 4, b.bottom - 4);
                    bm.ellipse(&c, clip, Some(text), None);
                }
            }
            _ => {
                edge(bm, r, !pushed);
            }
        },
        DFC_SCROLL => {
            edge(bm, r, !pushed);
            let (cx, cy) = (
                (r.left + r.right) / 2 + i32::from(pushed),
                (r.top + r.bottom) / 2 + i32::from(pushed),
            );
            let size = (r.width().min(r.height()) / 4).max(2);
            // DFCS_SCROLLUP 0, DOWN 1, LEFT 2, RIGHT 3
            let tri: [(i32, i32); 3] = match state & 3 {
                0 => [
                    (cx - size, cy + size / 2),
                    (cx + size, cy + size / 2),
                    (cx, cy - size / 2),
                ],
                1 => [
                    (cx - size, cy - size / 2),
                    (cx + size, cy - size / 2),
                    (cx, cy + size / 2),
                ],
                2 => [
                    (cx + size / 2, cy - size),
                    (cx + size / 2, cy + size),
                    (cx - size / 2, cy),
                ],
                _ => [
                    (cx - size / 2, cy - size),
                    (cx - size / 2, cy + size),
                    (cx + size / 2, cy),
                ],
            };
            bm.polygon(&tri, clip, Some(text), Some((text, 1)), false);
        }
        DFC_CAPTION => {
            edge(bm, r, !pushed);
            let (l, t) = (
                r.left + r.width() / 4 + i32::from(pushed),
                r.top + r.height() / 4 + i32::from(pushed),
            );
            let (rr, b) = (
                r.right - r.width() / 4 - 1 + i32::from(pushed),
                r.bottom - r.height() / 4 - 1 + i32::from(pushed),
            );
            // DFCS_CAPTIONCLOSE 0: an X; MIN 1: a bar; MAX 2: a box; RESTORE 3
            match state & 7 {
                0 => {
                    bm.polyline(&[(l, t), (rr, b)], false, clip, text, 1);
                    bm.polyline(&[(l, b), (rr, t)], false, clip, text, 1);
                }
                1 => bm.fill(&Rect::new(l, b - 1, rr, b + 1), clip, text),
                _ => ring(bm, &Rect::new(l, t, rr + 1, b + 1), clip, text, text, 15),
            }
        }
        _ => bm.fill(r, clip, face),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raised_edge_is_light_on_top_and_left_and_dark_below_and_right() {
        let mut bm = Bitmap::new(20, 20, 0);
        let clip = Rect::sized(20, 20);
        draw_edge(
            &mut bm,
            &Rect::new(2, 2, 12, 12),
            &clip,
            BDR_RAISEDOUTER | BDR_RAISEDINNER,
            15 | BF_MIDDLE,
        );
        assert_eq!(
            bm.pixel(5, 2),
            Some(color_of(COLOR_BTNHIGHLIGHT)),
            "outer top"
        );
        assert_eq!(
            bm.pixel(2, 5),
            Some(color_of(COLOR_BTNHIGHLIGHT)),
            "outer left"
        );
        assert_eq!(
            bm.pixel(5, 11),
            Some(color_of(COLOR_3DDKSHADOW)),
            "outer bottom"
        );
        assert_eq!(
            bm.pixel(11, 5),
            Some(color_of(COLOR_3DDKSHADOW)),
            "outer right"
        );
        assert_eq!(bm.pixel(5, 3), Some(color_of(COLOR_3DLIGHT)), "inner top");
        assert_eq!(
            bm.pixel(5, 10),
            Some(color_of(COLOR_BTNSHADOW)),
            "inner bottom"
        );
        assert_eq!(bm.pixel(6, 6), Some(color_of(COLOR_BTNFACE)), "the middle");
        assert_eq!(bm.pixel(13, 6), Some(0), "nothing outside");
    }

    #[test]
    fn a_sunken_edge_is_the_reverse() {
        let mut bm = Bitmap::new(12, 12, 0);
        let clip = Rect::sized(12, 12);
        draw_edge(
            &mut bm,
            &Rect::new(0, 0, 10, 10),
            &clip,
            BDR_SUNKENOUTER | BDR_SUNKENINNER,
            15,
        );
        assert_eq!(bm.pixel(4, 0), Some(color_of(COLOR_BTNSHADOW)));
        assert_eq!(bm.pixel(4, 9), Some(color_of(COLOR_BTNHIGHLIGHT)));
        assert_eq!(bm.pixel(4, 1), Some(color_of(COLOR_3DDKSHADOW)));
    }
}
