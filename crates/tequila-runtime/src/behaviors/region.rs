//! Regions and clipping (TQ64): `CreateRectRgn` and the other region
//! constructors, `CombineRgn`, the tests on a region, the clip region of a
//! DC (`SelectClipRgn`, `IntersectClipRect`, ...), `SaveDC`/`RestoreDC`, and
//! filling and framing regions.
//!
//! A region is a set of pixels (`tequila_gdi::Region`); a DC's clip region is
//! kept in the coordinates of the surface it draws on, and whatever is drawn
//! outside it is undone (see `paint::draw`).

use std::sync::Arc;

use tequila_gdi::{pixel_of, CombineMode, Rect, Region, Rop};
use tequila_host::Host;

use super::paint::{
    brush_color, dc_of, draw, fill, insert_object, read_rect, write_rect, Dc, Object,
};
use super::state::ProcessState;
use super::win32::*;
use super::window::read_bytes;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const REGION_CREATE: &str = "REGION.CREATE";
pub const REGION_COMBINE: &str = "REGION.COMBINE";
pub const REGION_QUERY: &str = "REGION.QUERY";
pub const CLIP_SET: &str = "CLIP.SET";
pub const DC_STATE_SAVE: &str = "DC.STATE.SAVE";
pub const REGION_DRAW: &str = "REGION.DRAW";

const GDI32: &[&str] = &["gdi32.dll"];
const USER32: &[&str] = &["user32.dll"];

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const NULLREGION: u64 = 1;
const SIMPLEREGION: u64 = 2;
const COMPLEXREGION: u64 = 3;
const RGN_COPY: u32 = 5;

type State<'h, H> = ProcessState<'h, H>;

fn fail<H: Host>(s: &State<'_, H>, call: &mut tequila_abi::ImportCall, result: u64, code: u32) {
    s.set_last_error(code);
    call.set_return_u64(result);
}

/// The region type `CombineRgn` and its relatives return.
fn kind(r: &Region) -> u64 {
    match r.rects().len() {
        0 => NULLREGION,
        1 => SIMPLEREGION,
        _ => COMPLEXREGION,
    }
}

/// A rectangle as its corners were given: swapped if they are the wrong way.
fn normalized(l: i32, t: i32, r: i32, b: i32) -> Rect {
    Rect::new(l.min(r), t.min(b), l.max(r), t.max(b))
}

fn region_of<H: Host>(s: &State<'_, H>, handle: u64) -> Option<Region> {
    s.gdi
        .lock()
        .expect("gdi mutex")
        .regions
        .get(&handle)
        .cloned()
}

fn store<H: Host>(s: &State<'_, H>, handle: u64, region: Region) {
    s.gdi
        .lock()
        .expect("gdi mutex")
        .regions
        .insert(handle, region);
}

fn new_region<H: Host>(s: &State<'_, H>, region: Region) -> u64 {
    let handle = insert_object(s, Object::Region);
    store(s, handle, region);
    handle
}

/// The DC's clip, in the surface's coordinates: its clip region (or, with
/// none, its window's clip rectangle), within the clip rectangle.
fn clip_region<H: Host>(s: &State<'_, H>, dc: &Dc) -> Region {
    let base = Region::from_rect(&dc.clip);
    if !dc.has_region {
        return base;
    }
    match s.gdi.lock().expect("gdi mutex").clip_regions.get(&dc.id) {
        Some(r) => r.combine(&base, CombineMode::And),
        None => base,
    }
}

fn set_clip<H: Host>(s: &State<'_, H>, hdc: u64, region: Option<Region>) {
    let mut gdi = s.gdi.lock().expect("gdi mutex");
    match region {
        Some(r) => {
            gdi.clip_regions.insert(hdc, r);
        }
        None => {
            gdi.clip_regions.remove(&hdc);
        }
    }
    let has = gdi.clip_regions.contains_key(&hdc);
    if let Some(dc) = gdi.dcs.get_mut(&hdc) {
        dc.has_region = has;
    }
}

fn read_points<H: Host>(s: &State<'_, H>, ptr: u64, count: usize) -> Option<Vec<(i32, i32)>> {
    if count > 1_000_000 {
        return None;
    }
    let bytes = read_bytes(s, ptr, count.checked_mul(8)?)?;
    Some(
        bytes
            .chunks_exact(8)
            .map(|c| {
                (
                    i32::from_le_bytes(c[0..4].try_into().expect("4 bytes")),
                    i32::from_le_bytes(c[4..8].try_into().expect("4 bytes")),
                )
            })
            .collect(),
    )
}

/// Fills `region` (in the DC's logical coordinates) with `color`.
fn fill_region<H: Host>(s: &State<'_, H>, dc: &Dc, region: &Region, color: u32) {
    for r in region.rects() {
        fill(s, dc, &r, color);
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // DWORD GetRegionData(HRGN, DWORD byte_count, LPRGNDATA). RGNDATA has
    // a 32-byte header followed by an array of RECTs.
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Documented,
        GDI32,
        "GetRegionData",
        3,
        move |call| {
            let Some(region) = region_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let rects = region.rects();
            let Some(data_size) = rects.len().checked_mul(16).and_then(|n| n.checked_add(32))
            else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            let capacity = call.u64(1) as usize;
            let output = call.u64(2);
            if output == 0 || capacity < data_size {
                call.set_return_u64(data_size as u64);
                return;
            }
            let mut bytes = vec![0u8; data_size];
            bytes[0..4].copy_from_slice(&32u32.to_le_bytes());
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes()); // RDH_RECTANGLES
            bytes[8..12].copy_from_slice(&(rects.len() as u32).to_le_bytes());
            bytes[12..16].copy_from_slice(&((rects.len() * 16) as u32).to_le_bytes());
            let bounds = region.bounds();
            for (field, value) in [bounds.left, bounds.top, bounds.right, bounds.bottom]
                .into_iter()
                .enumerate()
            {
                bytes[16 + field * 4..20 + field * 4].copy_from_slice(&value.to_le_bytes());
            }
            for (index, rect) in rects.iter().enumerate() {
                let offset = 32 + index * 16;
                for (field, value) in [rect.left, rect.top, rect.right, rect.bottom]
                    .into_iter()
                    .enumerate()
                {
                    bytes[offset + field * 4..offset + field * 4 + 4]
                        .copy_from_slice(&value.to_le_bytes());
                }
            }
            if s.host.write(output as usize, &bytes).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(data_size as u64);
        },
    );

    // HRGN CreateRectRgn(l, t, r, b); CreateRectRgnIndirect(const RECT *);
    // CreateEllipticRgn(l, t, r, b); CreateEllipticRgnIndirect(const RECT *);
    // CreateRoundRectRgn(l, t, r, b, ellipse width, ellipse height)
    for (function, indirect, shape) in [
        ("CreateRectRgn", false, 0),
        ("CreateRectRgnIndirect", true, 0),
        ("CreateEllipticRgn", false, 1),
        ("CreateEllipticRgnIndirect", true, 1),
        ("CreateRoundRectRgn", false, 2),
    ] {
        let s = state.clone();
        registry.register(
            REGION_CREATE,
            Evidence::Documented,
            GDI32,
            function,
            if indirect {
                1
            } else if shape == 2 {
                6
            } else {
                4
            },
            move |call| {
                let rect = if indirect {
                    match read_rect(&s, call.u64(0)) {
                        Some(r) => normalized(r.left, r.top, r.right, r.bottom),
                        None => return fail(&s, call, 0, ERROR_NOACCESS),
                    }
                } else {
                    let v = |i| call.u64(i) as i32;
                    normalized(v(0), v(1), v(2), v(3))
                };
                let region = match shape {
                    0 => Region::from_rect(&rect),
                    1 => Region::ellipse(&rect),
                    _ => Region::rounded(&rect, call.u64(4) as i32, call.u64(5) as i32),
                };
                call.set_return_u64(new_region(&s, region));
            },
        );
    }

    // HRGN CreatePolygonRgn(const POINT *, int count, int mode): mode 1 is
    // ALTERNATE, 2 WINDING.
    let s = state.clone();
    registry.register(
        REGION_CREATE,
        Evidence::Documented,
        GDI32,
        "CreatePolygonRgn",
        3,
        move |call| {
            let count = call.u64(1) as i32;
            if !(2..=65_536).contains(&count) || !matches!(call.u64(2) as u32, 1 | 2) {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let Some(points) = read_points(&s, call.u64(0), count as usize) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            call.set_return_u64(new_region(
                &s,
                Region::polygon(&points, call.u64(2) as u32 == 2),
            ));
        },
    );

    // BOOL SetRectRgn(HRGN, l, t, r, b): the region becomes that rectangle.
    let s = state.clone();
    registry.register(
        REGION_CREATE,
        Evidence::Documented,
        GDI32,
        "SetRectRgn",
        5,
        move |call| {
            if region_of(&s, call.u64(0)).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let v = |i| call.u64(i) as i32;
            store(
                &s,
                call.u64(0),
                Region::from_rect(&normalized(v(1), v(2), v(3), v(4))),
            );
            call.set_return_u64(1);
        },
    );

    // int CombineRgn(HRGN dest, HRGN src1, HRGN src2, int mode): the type of
    // the result, or ERROR (0). RGN_COPY (5) copies the first source.
    let s = state.clone();
    registry.register(
        REGION_COMBINE,
        Evidence::Documented,
        GDI32,
        "CombineRgn",
        4,
        move |call| {
            let (dest, a, b, mode) = (call.u64(0), call.u64(1), call.u64(2), call.u64(3) as u32);
            let (Some(_), Some(first)) = (region_of(&s, dest), region_of(&s, a)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let result = if mode == RGN_COPY {
                first
            } else {
                let (Some(op), Some(second)) = (CombineMode::from_code(mode), region_of(&s, b))
                else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                first.combine(&second, op)
            };
            let t = kind(&result);
            store(&s, dest, result);
            call.set_return_u64(t);
        },
    );

    // int OffsetRgn(HRGN, dx, dy): the type.
    let s = state.clone();
    registry.register(
        REGION_COMBINE,
        Evidence::Documented,
        GDI32,
        "OffsetRgn",
        3,
        move |call| {
            let Some(mut region) = region_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            region.offset(call.u64(1) as i32, call.u64(2) as i32);
            let t = kind(&region);
            store(&s, call.u64(0), region);
            call.set_return_u64(t);
        },
    );

    // BOOL PtInRegion(HRGN, x, y); BOOL RectInRegion(HRGN, const RECT *);
    // int GetRgnBox(HRGN, RECT *): the type; BOOL EqualRgn(HRGN, HRGN)
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Documented,
        GDI32,
        "PtInRegion",
        3,
        move |call| match region_of(&s, call.u64(0)) {
            Some(r) => call.set_return_u64(u64::from(
                r.contains(call.u64(1) as i32, call.u64(2) as i32),
            )),
            None => fail(&s, call, 0, ERROR_INVALID_HANDLE),
        },
    );
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Documented,
        GDI32,
        "RectInRegion",
        2,
        move |call| {
            let (Some(r), Some(rect)) = (region_of(&s, call.u64(0)), read_rect(&s, call.u64(1)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            call.set_return_u64(u64::from(r.intersects(&rect)));
        },
    );
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Documented,
        GDI32,
        "GetRgnBox",
        2,
        move |call| {
            let Some(r) = region_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if !write_rect(&s, call.u64(1), &r.bounds()) {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(kind(&r));
        },
    );
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Documented,
        GDI32,
        "EqualRgn",
        2,
        move |call| match (region_of(&s, call.u64(0)), region_of(&s, call.u64(1))) {
            (Some(a), Some(b)) => call.set_return_u64(u64::from(a == b)),
            _ => fail(&s, call, 0, ERROR_INVALID_HANDLE),
        },
    );

    // ---- the clip region of a DC ---------------------------------------------

    // int SelectClipRgn(HDC, HRGN): a NULL region removes the clip region.
    // int ExtSelectClipRgn(HDC, HRGN, int mode): combines with the current one.
    // The result is the type of the new clip.
    for (function, ext) in [("SelectClipRgn", false), ("ExtSelectClipRgn", true)] {
        let s = state.clone();
        registry.register(
            CLIP_SET,
            Evidence::Documented,
            GDI32,
            function,
            if ext { 3 } else { 2 },
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let given = call.u64(1);
                let mode = if ext { call.u64(2) as u32 } else { RGN_COPY };
                if given == 0 && !(ext && mode != RGN_COPY) {
                    set_clip(&s, call.u64(0), None);
                    return call.set_return_u64(kind(&Region::from_rect(&dc.clip)));
                }
                let Some(mut wanted) = region_of(&s, given) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                wanted.offset(dc.origin.0, dc.origin.1);
                let result = match mode {
                    RGN_COPY => wanted,
                    m => match CombineMode::from_code(m) {
                        Some(op) => clip_region(&s, &dc).combine(&wanted, op),
                        None => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                    },
                };
                let t = kind(&result.combine(&Region::from_rect(&dc.clip), CombineMode::And));
                set_clip(&s, call.u64(0), Some(result));
                call.set_return_u64(t);
            },
        );
    }

    // int IntersectClipRect(HDC, l, t, r, b); int ExcludeClipRect(...)
    for (function, exclude) in [("IntersectClipRect", false), ("ExcludeClipRect", true)] {
        let s = state.clone();
        registry.register(
            CLIP_SET,
            Evidence::Documented,
            GDI32,
            function,
            5,
            move |call| {
                let Some(dc) = dc_of(&s, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let v = |i| call.u64(i) as i32;
                let rect = normalized(v(1), v(2), v(3), v(4)).offset(dc.origin.0, dc.origin.1);
                let op = if exclude {
                    CombineMode::Diff
                } else {
                    CombineMode::And
                };
                let result = clip_region(&s, &dc).combine(&Region::from_rect(&rect), op);
                let t = kind(&result);
                set_clip(&s, call.u64(0), Some(result));
                call.set_return_u64(t);
            },
        );
    }

    // int OffsetClipRgn(HDC, dx, dy)
    let s = state.clone();
    registry.register(
        CLIP_SET,
        Evidence::Documented,
        GDI32,
        "OffsetClipRgn",
        3,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let mut result = clip_region(&s, &dc);
            result.offset(call.u64(1) as i32, call.u64(2) as i32);
            let t = kind(&result);
            set_clip(&s, call.u64(0), Some(result));
            call.set_return_u64(t);
        },
    );

    // int GetClipBox(HDC, RECT *): the bounds of the clip, in logical
    // coordinates, and its type.
    let s = state.clone();
    registry.register(
        CLIP_SET,
        Evidence::Documented,
        GDI32,
        "GetClipBox",
        2,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let clip = clip_region(&s, &dc);
            let b = clip.bounds().offset(-dc.origin.0, -dc.origin.1);
            if !write_rect(&s, call.u64(1), &b) {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(kind(&clip));
        },
    );

    // int GetClipRgn(HDC, HRGN): 1 and the region if the DC has a clip
    // region of its own, 0 if not.
    let s = state.clone();
    registry.register(
        CLIP_SET,
        Evidence::Documented,
        GDI32,
        "GetClipRgn",
        2,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, u64::MAX, ERROR_INVALID_HANDLE);
            };
            if region_of(&s, call.u64(1)).is_none() {
                return fail(&s, call, u64::MAX, ERROR_INVALID_HANDLE);
            }
            if !dc.has_region {
                return call.set_return_u64(0);
            }
            let mut region = clip_region(&s, &dc);
            region.offset(-dc.origin.0, -dc.origin.1);
            store(&s, call.u64(1), region);
            call.set_return_u64(1);
        },
    );

    // BOOL PtVisible(HDC, x, y); BOOL RectVisible(HDC, const RECT *)
    let s = state.clone();
    registry.register(
        CLIP_SET,
        Evidence::Documented,
        GDI32,
        "PtVisible",
        3,
        move |call| {
            let Some(dc) = dc_of(&s, call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let (x, y) = (
                call.u64(1) as i32 + dc.origin.0,
                call.u64(2) as i32 + dc.origin.1,
            );
            call.set_return_u64(u64::from(clip_region(&s, &dc).contains(x, y)));
        },
    );
    let s = state.clone();
    registry.register(
        CLIP_SET,
        Evidence::Documented,
        GDI32,
        "RectVisible",
        2,
        move |call| {
            let (Some(dc), Some(rect)) = (dc_of(&s, call.u64(0)), read_rect(&s, call.u64(1)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let rect = normalized(rect.left, rect.top, rect.right, rect.bottom)
                .offset(dc.origin.0, dc.origin.1);
            call.set_return_u64(u64::from(clip_region(&s, &dc).intersects(&rect)));
        },
    );

    // int SaveDC(HDC): the number of the saved state (1, 2, ...); BOOL
    // RestoreDC(HDC, int): to the one that number names, or -1 for the last.
    // The state is what the DC has selected and set, its origins and its clip.
    let s = state.clone();
    registry.register(
        DC_STATE_SAVE,
        Evidence::Documented,
        GDI32,
        "SaveDC",
        1,
        move |call| {
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            let Some(dc) = gdi.dcs.get(&call.u64(0)).copied() else {
                drop(gdi);
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let region = gdi.clip_regions.get(&dc.id).cloned();
            let stack = gdi.saved.entry(dc.id).or_default();
            stack.push((dc, region));
            let n = stack.len() as u64;
            call.set_return_u64(n);
        },
    );
    let s = state.clone();
    registry.register(
        DC_STATE_SAVE,
        Evidence::Documented,
        GDI32,
        "RestoreDC",
        2,
        move |call| {
            let (hdc, wanted) = (call.u64(0), call.u64(1) as i32);
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            if !gdi.dcs.contains_key(&hdc) {
                drop(gdi);
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let stack = gdi.saved.entry(hdc).or_default();
            let index = if wanted < 0 {
                stack.len() as i32 + wanted
            } else {
                wanted - 1
            };
            if index < 0 || index as usize >= stack.len() {
                drop(gdi);
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            // Back to that state, forgetting it and every later one.
            let (saved, region) = stack[index as usize].clone();
            stack.truncate(index as usize);
            if let Some(current) = gdi.dcs.get_mut(&hdc) {
                // Not what identifies or places the DC: its handle, window, surface and kind.
                *current = Dc {
                    id: current.id,
                    hwnd: current.hwnd,
                    top: current.top,
                    memory: current.memory,
                    has_region: region.is_some(),
                    ..saved
                };
            }
            match region {
                Some(r) => gdi.clip_regions.insert(hdc, r),
                None => gdi.clip_regions.remove(&hdc),
            };
            call.set_return_u64(1);
        },
    );

    // ---- drawing regions -------------------------------------------------------

    // BOOL FillRgn(HDC, HRGN, HBRUSH); BOOL PaintRgn(HDC, HRGN): the DC's brush
    for (function, has_brush) in [("FillRgn", true), ("PaintRgn", false)] {
        let s = state.clone();
        registry.register(
            REGION_DRAW,
            Evidence::Documented,
            GDI32,
            function,
            if has_brush { 3 } else { 2 },
            move |call| {
                let (Some(dc), Some(region)) = (dc_of(&s, call.u64(0)), region_of(&s, call.u64(1)))
                else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let brush = if has_brush { call.u64(2) } else { dc.brush };
                let Some(f) = super::brushes::fill_of(&s, &dc, brush) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let rects: Vec<Rect> = region
                    .rects()
                    .iter()
                    .map(|r| r.offset(dc.origin.0, dc.origin.1))
                    .collect();
                super::brushes::draw_shape(&s, &dc, &f, None, |bm, inside, _| {
                    if let Some(pixel) = inside {
                        for r in &rects {
                            bm.fill(r, &dc.clip, pixel);
                        }
                    }
                });
                call.set_return_u64(1);
            },
        );
    }
    // BOOL FrameRgn(HDC, HRGN, HBRUSH, int width, int height): an outline of
    // the region, that thick, drawn inside it.
    let s = state.clone();
    registry.register(
        REGION_DRAW,
        Evidence::Inferred,
        GDI32,
        "FrameRgn",
        5,
        move |call| {
            let (Some(dc), Some(region)) = (dc_of(&s, call.u64(0)), region_of(&s, call.u64(1)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(color) = brush_color(&s, call.u64(2)).flatten() else {
                return call.set_return_u64(1);
            };
            let (w, h) = ((call.u64(3) as i32).max(0), (call.u64(4) as i32).max(0));
            // What is left when the region is shifted in from every side.
            let mut inner = region.clone();
            for (dx, dy) in [(w, 0), (-w, 0), (0, h), (0, -h)] {
                let mut moved = region.clone();
                moved.offset(dx, dy);
                inner = inner.combine(&moved, CombineMode::And);
            }
            fill_region(&s, &dc, &region.combine(&inner, CombineMode::Diff), color);
            call.set_return_u64(1);
        },
    );
    // BOOL InvertRgn(HDC, HRGN)
    let s = state.clone();
    registry.register(
        REGION_DRAW,
        Evidence::Documented,
        GDI32,
        "InvertRgn",
        2,
        move |call| {
            let (Some(dc), Some(region)) = (dc_of(&s, call.u64(0)), region_of(&s, call.u64(1)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let source = tequila_gdi::Bitmap::new(1, 1, 0);
            let rects: Vec<Rect> = region
                .rects()
                .iter()
                .map(|r| r.offset(dc.origin.0, dc.origin.1))
                .collect();
            draw(&s, &dc, |bitmap| {
                for r in &rects {
                    bitmap.blit(r, &dc.clip, &source, (0, 0), Rop::DstInvert, pixel_of(0));
                }
            });
            call.set_return_u64(1);
        },
    );

    // int SetWindowRgn(HWND, HRGN, BOOL redraw): set the visible window shape.
    let s = state.clone();
    registry.register(
        REGION_CREATE,
        Evidence::Inferred,
        USER32,
        "SetWindowRgn",
        3,
        move |call| {
            let hwnd = call.u64(0);
            if s.windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .is_none()
            {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            let visible_region = if call.u64(1) == 0 {
                s.window_regions
                    .lock()
                    .expect("window regions mutex")
                    .remove(&hwnd);
                None
            } else if let Some(r) = region_of(&s, call.u64(1)) {
                let visible_region = r
                    .rects()
                    .into_iter()
                    .map(|rect| (rect.left, rect.top, rect.right, rect.bottom))
                    .collect();
                s.window_regions
                    .lock()
                    .expect("window regions mutex")
                    .insert(hwnd, r);
                Some(visible_region)
            } else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            super::paint::set_surface_region(&s, hwnd, visible_region);
            call.set_return_u64(1);
        },
    );
    // int GetWindowRgn(HWND, HRGN): the region type, or ERROR (0) if the
    // window has none.
    let s = state.clone();
    registry.register(
        REGION_QUERY,
        Evidence::Inferred,
        USER32,
        "GetWindowRgn",
        2,
        move |call| {
            let shape = s
                .window_regions
                .lock()
                .expect("window regions mutex")
                .get(&call.u64(0))
                .cloned();
            match (shape, region_of(&s, call.u64(1))) {
                (Some(r), Some(_)) => {
                    let t = kind(&r);
                    store(&s, call.u64(1), r);
                    call.set_return_u64(t);
                }
                _ => call.set_return_u64(0),
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_given_the_wrong_way_round_are_swapped_and_a_region_has_a_type() {
        assert_eq!(normalized(10, 20, 2, 5), Rect::new(2, 5, 10, 20));
        assert_eq!(kind(&Region::empty()), NULLREGION);
        assert_eq!(
            kind(&Region::from_rect(&Rect::new(0, 0, 3, 3))),
            SIMPLEREGION
        );
        let two = Region::from_rect(&Rect::new(0, 0, 2, 2))
            .combine(&Region::from_rect(&Rect::new(5, 0, 7, 2)), CombineMode::Or);
        assert_eq!(kind(&two), COMPLEXREGION);
    }
}
