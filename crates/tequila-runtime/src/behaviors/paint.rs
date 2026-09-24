//! Painting (TQ22c/d, Campaign 2): device contexts, brushes, the paint
//! cycle (`InvalidateRect` → `WM_PAINT` → `BeginPaint` → drawing →
//! `EndPaint`), and presenting what was drawn to the display host.
//!
//! Every top-level window has a [`TopSurface`]: a host surface (from the
//! process's `DisplayHost`) and the `tequila_gdi::Bitmap` Tequila draws its
//! client area into. Child windows draw into their top-level window's
//! bitmap, offset and clipped to their own client area. A frame is
//! presented when a paint ends (`EndPaint`) or a DC from `GetDC` is released:
//! the points where Windows guarantees drawing has reached the screen.
//! Each present is traced with the frame's hash (`DISPLAY.PRESENT`), which
//! is how a trace records what was on screen.

use std::collections::HashMap;
use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_gdi::{pixel_of, sys_color, Bitmap, Rect};
use tequila_host::{Frame, Host, SurfaceId, SurfaceSpec};
use tequila_window::metrics;
use tequila_window::ClassKey;

use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const PAINT_BEGIN: &str = "PAINT.BEGIN";
pub const PAINT_END: &str = "PAINT.END";
pub const PAINT_INVALIDATE: &str = "PAINT.INVALIDATE";
pub const PAINT_VALIDATE: &str = "PAINT.VALIDATE";
pub const PAINT_UPDATE: &str = "PAINT.UPDATE";
pub const DC_GET: &str = "DC.GET";
pub const DC_RELEASE: &str = "DC.RELEASE";
pub const GDI_FILL: &str = "GDI.FILL";
pub const GDI_BRUSH_CREATE: &str = "GDI.BRUSH.CREATE";
pub const GDI_STOCK_GET: &str = "GDI.STOCK.GET";
pub const GDI_OBJECT_DELETE: &str = "GDI.OBJECT.DELETE";
pub const WINDOW_RECT_GET: &str = "WINDOW.RECT.GET";
pub const WINDOW_RECT_ADJUST: &str = "WINDOW.RECT.ADJUST";
pub const SYSTEM_METRICS_GET: &str = "SYSTEM.METRICS.GET";
pub const SYSTEM_COLOR_GET: &str = "SYSTEM.COLOR.GET";

const USER32: &[&str] = &["user32.dll"];
const GDI32: &[&str] = &["gdi32.dll"];

pub(super) const WM_PAINT: u32 = 0x000F;
pub(super) const WM_ERASEBKGND: u32 = 0x0014;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_DC_NOT_FOUND: u32 = 1425;

/// `sizeof(PAINTSTRUCT)` on x64.
const PAINTSTRUCT_SIZE: usize = 72;

/// What an unpainted surface shows: opaque black (Tequila-specific; see
/// docs/BEHAVIOR_LEDGER.md).
const UNPAINTED: u32 = 0xFF00_0000;

/// The first device-context and brush handle values, and the step between
/// them. GDI handles are their own space on Windows, apart from kernel
/// handles and window handles; these are fixed so runs repeat
/// (Tequila-specific).
const FIRST_DC: u64 = 0x0101_0010;
const FIRST_BRUSH: u64 = 0x0190_0010;
const HANDLE_STEP: u64 = 4;

/// `GetStockObject`'s brushes, `WHITE_BRUSH` (0) to `NULL_BRUSH` (5), at
/// fixed handles.
const STOCK_BRUSHES: [Option<u32>; 6] = [
    Some(0x00FF_FFFF),
    Some(0x00C0_C0C0),
    Some(0x0080_8080),
    Some(0x0040_4040),
    Some(0x0000_0000),
    None,
];
const FIRST_STOCK: u64 = 0x0180_0010;

/// `GetSysColorBrush`'s brushes, one per system color, at fixed handles.
const FIRST_SYS_BRUSH: u64 = 0x0181_0010;

/// Brush values below this are `COLOR_*` + 1, as a class's
/// `hbrBackground` may be (documented), not handles.
const SYS_COLOR_BRUSH_LIMIT: u64 = 32;

/// A top-level window's host surface and the pixels of its client area.
pub(crate) struct TopSurface {
    pub(crate) id: SurfaceId,
    pub(crate) bitmap: Bitmap,
}

/// A device context: where drawing through it lands, and where it may.
#[derive(Debug, Clone, Copy)]
struct Dc {
    /// The window it draws on.
    hwnd: u64,
    /// The top-level window whose surface it draws into.
    top: u64,
    /// Added to the window's client coordinates to get the surface's.
    origin: (i32, i32),
    /// In the surface's coordinates: the window's client area, narrowed to
    /// the update region for a paint DC.
    clip: Rect,
}

/// The process's GDI objects: device contexts and brushes.
#[derive(Default)]
pub(crate) struct GdiObjects {
    dcs: HashMap<u64, Dc>,
    next_dc: u64,
    /// Solid brushes from `CreateSolidBrush`: their `COLORREF`.
    brushes: HashMap<u64, u32>,
    next_brush: u64,
}

type State<'h, H> = ProcessState<'h, H>;

fn fail<H: Host>(state: &State<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

fn read_rect<H: Host>(state: &State<'_, H>, ptr: u64) -> Option<Rect> {
    let mut b = [0u8; 16];
    if ptr == 0 || state.host.read(ptr as usize, &mut b).is_err() {
        return None;
    }
    let at = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"));
    Some(Rect::new(at(0), at(4), at(8), at(12)))
}

fn rect_bytes(r: &Rect) -> [u8; 16] {
    let mut b = [0u8; 16];
    for (i, v) in [r.left, r.top, r.right, r.bottom].into_iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    b
}

fn write_rect<H: Host>(state: &State<'_, H>, ptr: u64, r: &Rect) -> bool {
    ptr != 0 && state.host.write(ptr as usize, &rect_bytes(r)).is_ok()
}

// ---- surfaces -------------------------------------------------------------------

/// Gives a new top-level window its host surface, the size of its client
/// area. Called by `CreateWindowEx` before the window's first message.
pub(super) fn create_surface<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let (spec, size) = {
        let ws = state.windows.lock().expect("windows mutex");
        let (Some(w), Some(client), Some((x, y))) = (
            ws.window(hwnd),
            ws.client_rect(hwnd),
            ws.client_origin(hwnd),
        ) else {
            return;
        };
        let size = (client.width() as u32, client.height() as u32);
        let spec = SurfaceSpec {
            x,
            y,
            width: size.0,
            height: size.1,
            title: w.text.clone(),
            visible: w.style & metrics::WS_VISIBLE != 0,
        };
        (spec, size)
    };
    let Ok(id) = state.display.create_surface(&spec) else {
        return; // no surface: the window works, nothing shows
    };
    state.emit(
        "DISPLAY.SURFACE.CREATE",
        guest_thread::call_event(),
        serde_json::json!({ "hwnd": format!("{hwnd:#x}"), "width": size.0, "height": size.1 }),
        serde_json::json!({ "surface": id.0 }),
    );
    state.surfaces.lock().expect("surfaces mutex").insert(
        hwnd,
        TopSurface {
            id,
            bitmap: Bitmap::new(size.0, size.1, UNPAINTED),
        },
    );
}

/// A window is gone: so is its surface, if it had one.
pub(super) fn destroy_surface<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let surface = state.surfaces.lock().expect("surfaces mutex").remove(&hwnd);
    if let Some(s) = surface {
        state.display.destroy_surface(s.id);
    }
}

pub(super) fn set_surface_title<H: Host>(state: &State<'_, H>, hwnd: u64, title: &str) {
    let id = state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .get(&hwnd)
        .map(|s| s.id);
    if let Some(id) = id {
        let _ = state.display.set_title(id, title);
    }
}

pub(super) fn set_surface_visible<H: Host>(state: &State<'_, H>, hwnd: u64, visible: bool) {
    let id = state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .get(&hwnd)
        .map(|s| s.id);
    if let Some(id) = id {
        let _ = state.display.set_visible(id, visible);
    }
}

/// Shows `top`'s bitmap on its surface, and records the frame's hash.
fn present<H: Host>(state: &State<'_, H>, top: u64) {
    let frame = {
        let surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(s) = surfaces.get(&top) else {
            return;
        };
        (
            s.id,
            s.bitmap.width(),
            s.bitmap.height(),
            s.bitmap.bytes(),
            s.bitmap.hash(),
        )
    };
    let (id, width, height, pixels, hash) = frame;
    let presented = state
        .display
        .present(
            id,
            Frame {
                width,
                height,
                pixels: &pixels,
            },
        )
        .is_ok();
    state.emit(
        "DISPLAY.PRESENT",
        guest_thread::call_event(),
        serde_json::json!({
            "hwnd": format!("{top:#x}"),
            "surface": id.0,
            "width": width,
            "height": height,
        }),
        serde_json::json!({ "hash": format!("{hash:016x}"), "presented": presented }),
    );
}

// ---- device contexts ------------------------------------------------------------

/// A DC for `hwnd`'s client area, clipped to `within` (client coordinates)
/// if given. `None` for a window that is gone.
fn open_dc<H: Host>(state: &State<'_, H>, hwnd: u64, within: Option<Rect>) -> Option<u64> {
    let dc = {
        let ws = state.windows.lock().expect("windows mutex");
        let top = ws.top_level(hwnd)?;
        let origin = ws.offset_in_top_level(hwnd)?;
        // Clipped to every client area it is inside, not only its own.
        let mut clip = ws.client_rect(hwnd)?;
        if let Some(r) = within {
            clip = clip.intersect(&r);
        }
        let mut clip = clip.offset(origin.0, origin.1);
        let mut up = ws.window(hwnd)?.parent;
        while up != 0 {
            let (ox, oy) = ws.offset_in_top_level(up)?;
            clip = clip.intersect(&ws.client_rect(up)?.offset(ox, oy));
            up = ws.window(up)?.parent;
        }
        Dc {
            hwnd,
            top,
            origin,
            clip,
        }
    };
    let mut gdi = state.gdi.lock().expect("gdi mutex");
    let handle = FIRST_DC + gdi.next_dc * HANDLE_STEP;
    gdi.next_dc += 1;
    gdi.dcs.insert(handle, dc);
    Some(handle)
}

fn dc_of<H: Host>(state: &State<'_, H>, hdc: u64) -> Option<Dc> {
    state.gdi.lock().expect("gdi mutex").dcs.get(&hdc).copied()
}

/// Releases a DC and presents what it drew. `false` if it was not one.
fn close_dc<H: Host>(state: &State<'_, H>, hdc: u64) -> bool {
    let dc = state.gdi.lock().expect("gdi mutex").dcs.remove(&hdc);
    match dc {
        Some(dc) => {
            present(state, dc.top);
            true
        }
        None => false,
    }
}

// ---- brushes and fills ------------------------------------------------------------

/// The color a brush paints with: `Some(None)` for a brush that paints
/// nothing (`NULL_BRUSH`, or no brush), `None` for a value that is not a
/// brush at all.
fn brush_color<H: Host>(state: &State<'_, H>, brush: u64) -> Option<Option<u32>> {
    if brush == 0 {
        return Some(None);
    }
    if brush < SYS_COLOR_BRUSH_LIMIT {
        return sys_color(brush as u32 - 1).map(Some); // COLOR_* + 1
    }
    if (FIRST_STOCK..FIRST_STOCK + HANDLE_STEP * STOCK_BRUSHES.len() as u64).contains(&brush) {
        return Some(STOCK_BRUSHES[((brush - FIRST_STOCK) / HANDLE_STEP) as usize]);
    }
    if (FIRST_SYS_BRUSH..FIRST_SYS_BRUSH + HANDLE_STEP * 31).contains(&brush) {
        return sys_color(((brush - FIRST_SYS_BRUSH) / HANDLE_STEP) as u32).map(Some);
    }
    state
        .gdi
        .lock()
        .expect("gdi mutex")
        .brushes
        .get(&brush)
        .map(|c| Some(*c))
}

/// Fills `rect` (the DC's window's client coordinates) with `colorref`,
/// within the DC's clip.
fn fill<H: Host>(state: &State<'_, H>, dc: &Dc, rect: &Rect, colorref: u32) {
    let target = rect.offset(dc.origin.0, dc.origin.1);
    let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
    if let Some(s) = surfaces.get_mut(&dc.top) {
        s.bitmap.fill(&target, &dc.clip, pixel_of(colorref));
    }
}

/// `DefWindowProc`'s `WM_ERASEBKGND`: fills the client area (within the
/// DC's clip) with the class's background brush. Returns whether it erased
/// (nonzero), which is what tells `BeginPaint` the background is done.
pub(super) fn erase_background<H: Host>(state: &State<'_, H>, hwnd: u64, hdc: u64) -> u64 {
    let background = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(hwnd)
            .and_then(|w| ws.class(&ClassKey::Atom(w.class_atom)))
            .map_or(0, |c| c.background)
    };
    let (Some(dc), Some(Some(color))) = (dc_of(state, hdc), brush_color(state, background)) else {
        return 0;
    };
    let client = state
        .windows
        .lock()
        .expect("windows mutex")
        .client_rect(dc.hwnd)
        .unwrap_or_default();
    fill(state, &dc, &client, color);
    1
}

// ---- the paint cycle ---------------------------------------------------------------

/// `BeginPaint`: validates the window, opens a DC clipped to what needed
/// painting, erases first if that was asked for (`WM_ERASEBKGND`, whose
/// answer is `fErase`), and fills in the `PAINTSTRUCT`. `Err` carries a
/// guest exit from inside the erase.
fn begin_paint<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    ps: u64,
    send_erase: &dyn Fn(u64, u64) -> Result<u64, u64>,
) -> Result<Option<u64>, u64> {
    let taken = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let taken = ws.window(hwnd).map(|w| (w.update, w.erase));
        ws.validate(hwnd, None);
        taken
    };
    let Some((update, erase)) = taken else {
        return Ok(None);
    };
    let Some(hdc) = open_dc(state, hwnd, Some(update)) else {
        return Ok(None);
    };
    let erased = if erase {
        send_erase(hwnd, hdc)? != 0
    } else {
        true
    };
    let mut b = [0u8; PAINTSTRUCT_SIZE];
    b[0..8].copy_from_slice(&hdc.to_le_bytes());
    b[8..12].copy_from_slice(&u32::from(!erased).to_le_bytes());
    b[12..28].copy_from_slice(&rect_bytes(&update));
    if ps == 0 || state.host.write(ps as usize, &b).is_err() {
        close_dc(state, hdc);
        return Ok(None);
    }
    Ok(Some(hdc))
}

/// `BeginPaint` and `EndPaint` around nothing: what `DefWindowProc` does
/// with a `WM_PAINT` its window procedure passed on, so the window is
/// validated rather than asked again forever.
pub(super) fn default_paint<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    send_erase: &dyn Fn(u64, u64) -> Result<u64, u64>,
) -> Result<(), u64> {
    let scratch = state
        .heaps
        .process_heap()
        .and_then(|h| state.heaps.alloc(h, PAINTSTRUCT_SIZE, true).map(|p| (h, p)));
    let Ok((heap, ps)) = scratch else {
        state
            .windows
            .lock()
            .expect("windows mutex")
            .validate(hwnd, None);
        return Ok(());
    };
    let result = begin_paint(state, hwnd, ps as u64, send_erase);
    if let Ok(Some(hdc)) = result {
        close_dc(state, hdc);
    }
    let _ = state.heaps.free(heap, ps);
    result.map(|_| ())
}

/// Screen-coordinate `RECT` of a window; client-coordinate `RECT` of its
/// client area.
fn window_rects<H: Host>(state: &State<'_, H>, hwnd: u64, client: bool) -> Option<Rect> {
    let ws = state.windows.lock().expect("windows mutex");
    if client {
        ws.client_rect(hwnd)
    } else {
        ws.window_rect(hwnd)
    }
}

/// `GetSystemMetrics`: the handful of metrics window geometry is built
/// from, and the screen's size. Anything else is 0, as for an index
/// Windows does not know.
fn system_metric<H: Host>(state: &State<'_, H>, index: u32) -> i32 {
    let (w, h) = state.display.screen_size();
    match index {
        0 | 16 => w as i32, // SM_CXSCREEN, SM_CXFULLSCREEN (approximately)
        1 => h as i32,      // SM_CYSCREEN
        17 => h as i32 - metrics::CAPTION_HEIGHT, // SM_CYFULLSCREEN
        4 => metrics::CAPTION_HEIGHT, // SM_CYCAPTION
        5 | 6 => metrics::BORDER, // SM_CXBORDER, SM_CYBORDER
        7 | 8 => metrics::FIXED_FRAME, // SM_CXFIXEDFRAME, SM_CYFIXEDFRAME
        15 => MENU_HEIGHT,  // SM_CYMENU
        32 | 33 => metrics::SIZE_FRAME - PADDED_BORDER, // SM_CXSIZEFRAME, SM_CYSIZEFRAME
        45 | 46 => metrics::EDGE, // SM_CXEDGE, SM_CYEDGE
        92 => PADDED_BORDER, // SM_CXPADDEDBORDER
        _ => 0,
    }
}

/// `SM_CYMENU`: a menu bar's height, which `AdjustWindowRect` adds for
/// `bMenu`.
const MENU_HEIGHT: i32 = 19;
/// `SM_CXPADDEDBORDER`: part of `metrics::SIZE_FRAME`.
const PADDED_BORDER: i32 = 4;

// ---- registration -------------------------------------------------------------------

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HDC BeginPaint(HWND, LPPAINTSTRUCT)
    let s = state.clone();
    registry.register(
        PAINT_BEGIN,
        Evidence::Documented,
        USER32,
        "BeginPaint",
        2,
        move |call| {
            let (hwnd, ps) = (call.u64(0), call.u64(1));
            let send_erase =
                |h: u64, hdc: u64| super::window::send_here(&s, h, WM_ERASEBKGND, hdc, 0);
            match begin_paint(&s, hwnd, ps, &send_erase) {
                Ok(Some(hdc)) => call.set_return_u64(hdc),
                Ok(None) => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
                Err(code) => call.request_exit(code),
            }
        },
    );

    // BOOL EndPaint(HWND, const PAINTSTRUCT *): releases the paint DC and
    // presents.
    let s = state.clone();
    registry.register(
        PAINT_END,
        Evidence::Documented,
        USER32,
        "EndPaint",
        2,
        move |call| {
            let mut hdc = [0u8; 8];
            let ps = call.u64(1) as usize;
            if ps == 0 || s.host.read(ps, &mut hdc).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            close_dc(&s, u64::from_le_bytes(hdc));
            call.set_return_u64(1);
        },
    );

    // BOOL InvalidateRect(HWND, const RECT *, BOOL bErase). A NULL window
    // invalidates every window: here, every top-level window of this
    // process, the only ones there are.
    let s = state.clone();
    registry.register(
        PAINT_INVALIDATE,
        Evidence::Documented,
        USER32,
        "InvalidateRect",
        3,
        move |call| {
            let (hwnd, rect_ptr, erase) = (call.u64(0), call.u64(1), call.u64(2) as u32 != 0);
            let rect = if rect_ptr == 0 {
                None
            } else {
                match read_rect(&s, rect_ptr) {
                    Some(r) => Some(r),
                    None => return fail(&s, call, 0, ERROR_NOACCESS),
                }
            };
            let done = s.dispatcher.locked(|| {
                let mut ws = s.windows.lock().expect("windows mutex");
                if hwnd == 0 {
                    for top in ws.top_levels() {
                        ws.invalidate(top, None, erase, true);
                    }
                    true
                } else {
                    ws.invalidate(hwnd, rect, erase, true)
                }
            });
            if done {
                call.set_return_u64(1)
            } else {
                fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE)
            }
        },
    );

    // BOOL ValidateRect(HWND, const RECT *)
    let s = state.clone();
    registry.register(
        PAINT_VALIDATE,
        Evidence::Documented,
        USER32,
        "ValidateRect",
        2,
        move |call| {
            let (hwnd, rect_ptr) = (call.u64(0), call.u64(1));
            let rect = if rect_ptr == 0 {
                None
            } else {
                read_rect(&s, rect_ptr)
            };
            let done = s
                .windows
                .lock()
                .expect("windows mutex")
                .validate(hwnd, rect);
            if done {
                call.set_return_u64(1)
            } else {
                fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE)
            }
        },
    );

    // BOOL GetUpdateRect(HWND, LPRECT, BOOL bErase): whether anything needs
    // painting, and the bounding rectangle of what does. Erasing through it
    // is not implemented; see docs/BEHAVIOR_LEDGER.md.
    let s = state.clone();
    registry.register(
        PAINT_UPDATE,
        Evidence::Documented,
        USER32,
        "GetUpdateRect",
        3,
        move |call| {
            let (hwnd, rect_ptr) = (call.u64(0), call.u64(1));
            let update = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .map(|w| w.update);
            let Some(update) = update else {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            if rect_ptr != 0 && !write_rect(&s, rect_ptr, &update) {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(u64::from(!update.is_empty()));
        },
    );

    // BOOL UpdateWindow(HWND): sends WM_PAINT now if the window needs it.
    let s = state.clone();
    registry.register(
        PAINT_UPDATE,
        Evidence::Documented,
        USER32,
        "UpdateWindow",
        1,
        move |call| {
            let hwnd = call.u64(0);
            let needs = {
                let ws = s.windows.lock().expect("windows mutex");
                ws.window(hwnd)
                    .map(|w| !w.update.is_empty() && ws.is_visible(hwnd))
            };
            match needs {
                None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
                Some(false) => call.set_return_u64(1),
                Some(true) => match super::window::send_here(&s, hwnd, WM_PAINT, 0, 0) {
                    Ok(_) => call.set_return_u64(1),
                    Err(code) => call.request_exit(code),
                },
            }
        },
    );

    // HDC GetDC(HWND): a DC for the client area, until ReleaseDC. The
    // screen's DC (a NULL window) is not implemented.
    let s = state.clone();
    registry.register(
        DC_GET,
        Evidence::Documented,
        USER32,
        "GetDC",
        1,
        move |call| match open_dc(&s, call.u64(0), None) {
            Some(hdc) => call.set_return_u64(hdc),
            None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
        },
    );

    // int ReleaseDC(HWND, HDC): 1 if released, and what it drew is presented.
    let s = state.clone();
    registry.register(
        DC_RELEASE,
        Evidence::Documented,
        USER32,
        "ReleaseDC",
        2,
        move |call| {
            call.set_return_u64(u64::from(close_dc(&s, call.u64(1))));
        },
    );

    // int FillRect(HDC, const RECT *, HBRUSH)
    let s = state.clone();
    registry.register(
        GDI_FILL,
        Evidence::Documented,
        USER32,
        "FillRect",
        3,
        move |call| {
            let (hdc, rect_ptr, brush) = (call.u64(0), call.u64(1), call.u64(2));
            let Some(dc) = dc_of(&s, hdc) else {
                return fail(&s, call, 0, ERROR_DC_NOT_FOUND);
            };
            let Some(rect) = read_rect(&s, rect_ptr) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            match brush_color(&s, brush) {
                None => fail(&s, call, 0, ERROR_INVALID_HANDLE),
                Some(None) => call.set_return_u64(1), // a brush that paints nothing
                Some(Some(color)) => {
                    fill(&s, &dc, &rect, color);
                    call.set_return_u64(1);
                }
            }
        },
    );

    // HBRUSH CreateSolidBrush(COLORREF)
    let s = state.clone();
    registry.register(
        GDI_BRUSH_CREATE,
        Evidence::Documented,
        GDI32,
        "CreateSolidBrush",
        1,
        move |call| {
            let color = call.u64(0) as u32 & 0x00FF_FFFF;
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            let handle = FIRST_BRUSH + gdi.next_brush * HANDLE_STEP;
            gdi.next_brush += 1;
            gdi.brushes.insert(handle, color);
            call.set_return_u64(handle);
        },
    );

    // HGDIOBJ GetStockObject(int): the stock brushes; any other stock
    // object (pens, fonts, palettes) is not implemented and returns NULL.
    registry.register(
        GDI_STOCK_GET,
        Evidence::Documented,
        GDI32,
        "GetStockObject",
        1,
        |call| {
            let index = call.u64(0) as u32 as usize;
            let handle = if index < STOCK_BRUSHES.len() {
                FIRST_STOCK + index as u64 * HANDLE_STEP
            } else {
                0
            };
            call.set_return_u64(handle);
        },
    );

    // BOOL DeleteObject(HGDIOBJ): a solid brush is freed; stock and system
    // brushes are documented to be harmless to delete, and stay.
    let s = state.clone();
    registry.register(
        GDI_OBJECT_DELETE,
        Evidence::Documented,
        GDI32,
        "DeleteObject",
        1,
        move |call| {
            let handle = call.u64(0);
            let removed = s
                .gdi
                .lock()
                .expect("gdi mutex")
                .brushes
                .remove(&handle)
                .is_some();
            let stock = (FIRST_STOCK..FIRST_SYS_BRUSH + HANDLE_STEP * 31).contains(&handle);
            call.set_return_u64(u64::from(removed || stock));
        },
    );

    // DWORD GetSysColor(int), HBRUSH GetSysColorBrush(int)
    registry.register(
        SYSTEM_COLOR_GET,
        Evidence::Inferred,
        USER32,
        "GetSysColor",
        1,
        |call| {
            call.set_return_u64(u64::from(sys_color(call.u64(0) as u32).unwrap_or(0)));
        },
    );
    registry.register(
        SYSTEM_COLOR_GET,
        Evidence::Inferred,
        USER32,
        "GetSysColorBrush",
        1,
        |call| {
            let index = call.u64(0) as u32;
            let handle = if sys_color(index).is_some() {
                FIRST_SYS_BRUSH + u64::from(index) * HANDLE_STEP
            } else {
                0
            };
            call.set_return_u64(handle);
        },
    );

    // BOOL GetClientRect(HWND, LPRECT), GetWindowRect(HWND, LPRECT)
    for (function, client) in [("GetClientRect", true), ("GetWindowRect", false)] {
        let s = state.clone();
        registry.register(
            WINDOW_RECT_GET,
            Evidence::Documented,
            USER32,
            function,
            2,
            move |call| {
                let (hwnd, out) = (call.u64(0), call.u64(1));
                let Some(rect) = window_rects(&s, hwnd, client) else {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                };
                if !write_rect(&s, out, &rect) {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // BOOL IsWindowVisible(HWND)
    let s = state.clone();
    registry.register(
        WINDOW_RECT_GET,
        Evidence::Documented,
        USER32,
        "IsWindowVisible",
        1,
        move |call| {
            let visible = s
                .windows
                .lock()
                .expect("windows mutex")
                .is_visible(call.u64(0));
            call.set_return_u64(u64::from(visible));
        },
    );

    // BOOL AdjustWindowRect(LPRECT, DWORD dwStyle, BOOL bMenu), and the Ex
    // form with dwExStyle: grows a client rectangle to the window
    // rectangle that style would need.
    for (function, arity) in [("AdjustWindowRect", 3), ("AdjustWindowRectEx", 4)] {
        let s = state.clone();
        registry.register(
            WINDOW_RECT_ADJUST,
            Evidence::Inferred,
            USER32,
            function,
            arity,
            move |call| {
                let (ptr, style, menu) = (call.u64(0), call.u64(1) as u32, call.u64(2) as u32 != 0);
                let ex_style = if arity == 4 { call.u64(3) as u32 } else { 0 };
                let Some(r) = read_rect(&s, ptr) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let inset = metrics::insets(style, ex_style);
                let menu = if menu { MENU_HEIGHT } else { 0 };
                let grown = Rect::new(
                    r.left - inset.left,
                    r.top - inset.top - menu,
                    r.right + inset.right,
                    r.bottom + inset.bottom,
                );
                if !write_rect(&s, ptr, &grown) {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // int GetSystemMetrics(int)
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Inferred,
        USER32,
        "GetSystemMetrics",
        1,
        move |call| {
            call.set_return_u64(system_metric(&s, call.u64(0) as u32) as i64 as u64);
        },
    );
}
