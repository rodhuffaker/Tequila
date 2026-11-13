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

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use tequila_abi::ImportCall;
use tequila_gdi::{pixel_of, sys_color, Bitmap, Rect, Region, Rop};
use tequila_host::{Host, SurfaceId, SurfaceSpec};
use tequila_window::metrics;
use tequila_window::{ClassKey, DESKTOP_WINDOW};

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
pub const GDI_OBJECT_SELECT: &str = "GDI.OBJECT.SELECT";
pub const GDI_PEN_CREATE: &str = "GDI.PEN.CREATE";
pub const GDI_DC_STATE: &str = "GDI.DC.STATE";

fn dump_rm12_bitmap(tag: &str, bitmap: &Bitmap) {
    static DUMPS: AtomicUsize = AtomicUsize::new(0);
    if DUMPS.fetch_add(1, Ordering::Relaxed) >= 4 {
        return;
    }
    let mut bytes = Vec::with_capacity(bitmap.width() as usize * bitmap.height() as usize * 4);
    for y in 0..bitmap.height() as i32 {
        for x in 0..bitmap.width() as i32 {
            bytes.extend_from_slice(&bitmap.pixel(x, y).unwrap_or(0).to_le_bytes());
        }
    }
    let path = format!(
        "/tmp/rm12-{tag}-{}x{}.bgra",
        bitmap.width(),
        bitmap.height()
    );
    if std::fs::write(&path, bytes).is_ok() {
        eprintln!(
            "RM12-BITMAP-DUMP {tag} {}x{} {path}",
            bitmap.width(),
            bitmap.height()
        );
    }
}
pub const GDI_LINE: &str = "GDI.LINE";
pub const GDI_SHAPE: &str = "GDI.SHAPE";
pub const GDI_BITMAP: &str = "GDI.BITMAP";
pub const GDI_BLIT: &str = "GDI.BLIT";
pub const GDI_PIXEL: &str = "GDI.PIXEL";
pub const GDI_TEXT: &str = "GDI.TEXT";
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
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const ERROR_MOD_NOT_FOUND: u32 = 126;

/// `sizeof(PAINTSTRUCT)` on x64.
const PAINTSTRUCT_SIZE: usize = 72;

/// Fallback for unpainted guest bitmaps. Visible host surfaces start with
/// their class background instead, so they never expose this placeholder.
const UNPAINTED: u32 = 0xFF00_0000;
const MAX_BITMAP_PIXELS: u64 = 32 * 1024 * 1024;

/// The first device-context and brush handle values, and the step between
/// them. GDI handles are their own space on Windows, apart from kernel
/// handles and window handles; these are fixed so runs repeat
/// (Tequila-specific).
const FIRST_DC: u64 = 0x0101_0010;
const FIRST_OBJECT: u64 = 0x0190_0010;
const HANDLE_STEP: u64 = 4;

/// `GetStockObject`'s objects, at fixed handles: `FIRST_STOCK` + index ×
/// `HANDLE_STEP`.
const FIRST_STOCK: u64 = 0x0180_0010;
const STOCK_COUNT: u64 = 18;
/// The bitmap a new memory DC has selected: 1 by 1 in Windows, and here it
/// holds nothing at all.
/// The one monitor there is.
const PRIMARY_MONITOR: u64 = 0x10001;
const DEFAULT_BITMAP: u64 = FIRST_STOCK + STOCK_COUNT * HANDLE_STEP;
const WHITE_BRUSH: u32 = 0;
const BLACK_PEN: u32 = 7;
const SYSTEM_FONT: u32 = 13;

/// `GetStockObject(index)`: the six stock brushes, the three stock pens,
/// and the stock fonts, which are all the one font Tequila has.
/// `DEFAULT_PALETTE` (15) and anything else is not implemented.
fn stock_object(index: u32) -> Option<Object> {
    let solid = |color| {
        Object::Pen(Pen {
            style: PS_SOLID,
            width: 1,
            color,
        })
    };
    Some(match index {
        0 => Object::Brush(Some(0x00FF_FFFF)), // WHITE_BRUSH
        1 => Object::Brush(Some(0x00C0_C0C0)), // LTGRAY_BRUSH
        2 => Object::Brush(Some(0x0080_8080)), // GRAY_BRUSH
        3 => Object::Brush(Some(0x0040_4040)), // DKGRAY_BRUSH
        4 => Object::Brush(Some(0x0000_0000)), // BLACK_BRUSH
        5 => Object::Brush(None),              // NULL_BRUSH
        6 => solid(0x00FF_FFFF),               // WHITE_PEN
        7 => solid(0x0000_0000),               // BLACK_PEN
        8 => Object::Pen(Pen {
            style: PS_NULL,
            width: 1,
            color: 0,
        }), // NULL_PEN
        10..=14 | 16 | 17 => Object::Font,     // OEM_FIXED_FONT .. DEFAULT_GUI_FONT
        _ => return None,
    })
}

const PS_SOLID: u32 = 0;
const PS_NULL: u32 = 5;
const TRANSPARENT: u32 = 1;
pub(super) const OPAQUE: u32 = 2;
/// `CLR_INVALID`: what a color function returns on failure.
const CLR_INVALID: u64 = 0xFFFF_FFFF;

/// A pen: how lines and outlines are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pen {
    pub(super) style: u32,
    pub(super) width: i32,
    pub(super) color: u32,
}

/// A GDI object a DC can select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Object {
    /// A brush's `COLORREF`, or `None` for one that paints nothing.
    Brush(Option<u32>),
    Pen(Pen),
    /// The font: Tequila has exactly one (see `tequila_gdi::GLYPH_WIDTH`).
    Font,
    /// A bitmap (`CreateCompatibleBitmap`); its pixels are in
    /// `GdiObjects::bitmaps`, since an object is a small copyable value.
    Bitmap,
    /// A brush that tiles an image (hatch or pattern); the image is in
    /// `GdiObjects::patterns`.
    PatternBrush,
    /// A region (`CreateRectRgn` and the others); its pixels are in
    /// `GdiObjects::regions`.
    Region,
}

/// `GetSysColorBrush`'s brushes, one per system color, at fixed handles.
const FIRST_SYS_BRUSH: u64 = 0x0181_0010;

/// Brush values below this are `COLOR_*` + 1, as a class's
/// `hbrBackground` may be (documented), not handles.
const SYS_COLOR_BRUSH_LIMIT: u64 = 32;

/// A top-level window's host surface and the pixels of its client area.
pub(crate) struct TopSurface {
    pub(crate) id: SurfaceId,
    pub(crate) bitmap: Bitmap,
    pub(super) last_presented_hash: Option<u64>,
    /// A complete DIB frame can prove that the next presentation is a repeat.
    pub(super) skip_next_present: bool,
    /// Hash computed while handling a complete DIB copy, before EndPaint.
    pub(super) presentation_hash_hint: Option<u64>,
    /// Visibility requested by the guest, held back until a complete frame
    /// is available so a new host window never flashes its empty buffer.
    pub(super) requested_visible: bool,
    pub(super) host_visible: bool,
}

impl TopSurface {
    pub(super) fn mark_dirty(&mut self) {
        self.last_presented_hash = None;
        self.skip_next_present = false;
        self.presentation_hash_hint = None;
    }
}

/// A device context: where drawing through it lands, and where it may.
#[derive(Debug, Clone, Copy)]
pub(super) struct Dc {
    /// The window it draws on.
    pub(super) hwnd: u64,
    /// The top-level window whose surface it draws into.
    pub(super) top: u64,
    /// Added to the window's client coordinates to get the surface's.
    pub(super) origin: (i32, i32),
    /// In the surface's coordinates: the window's client area, narrowed to
    /// the update region for a paint DC.
    pub(super) clip: Rect,
    /// The selected pen, brush and font, as handles.
    pub(super) pen: u64,
    pub(super) brush: u64,
    pub(super) font: u64,
    /// `SetTextColor`, `SetBkColor`, `SetBkMode`.
    pub(super) text_color: u32,
    pub(super) bk_color: u32,
    pub(super) bk_mode: u32,
    /// `MoveToEx`'s current position, in the window's client coordinates.
    pub(super) position: (i32, i32),
    /// A memory DC (`CreateCompatibleDC`): it draws into the bitmap selected
    /// into it, not on a window.
    pub(super) memory: bool,
    /// The bitmap selected into a memory DC, 0 for the default one (which
    /// holds nothing, so drawing on it goes nowhere).
    pub(super) bitmap: u64,
    /// `SetViewportOrgEx`'s and `SetWindowOrgEx`'s origins: drawing is
    /// shifted by the first minus the second (already added to `origin`).
    pub(super) viewport: (i32, i32),
    pub(super) window_org: (i32, i32),
    /// The DC's own handle, and whether it has a clip region (in
    /// `GdiObjects::clip_regions`, in the surface's coordinates).
    pub(super) id: u64,
    pub(super) has_region: bool,
    /// `SetTextAlign`'s flags.
    pub(super) text_align: u32,
    /// `SetROP2`, `SetPolyFillMode` and `SetStretchBltMode`: kept for the
    /// `Get` functions (`SetROP2` is not applied to drawing).
    pub(super) rop2: u32,
    pub(super) poly_fill: u32,
    pub(super) stretch_mode: u32,
    /// `SetBrushOrgEx`: where a brush's pattern starts.
    pub(super) brush_org: (i32, i32),
}

/// The process's GDI objects: device contexts, and the brushes and pens it
/// created.
#[derive(Default)]
pub(crate) struct GdiObjects {
    pub(super) dcs: HashMap<u64, Dc>,
    pub(super) next_dc: u64,
    pub(super) objects: HashMap<u64, Object>,
    pub(super) next_object: u64,
    /// The pixels of every bitmap object.
    pub(super) bitmaps: HashMap<u64, Bitmap>,
    /// The image of every hatch and pattern brush.
    pub(super) patterns: HashMap<u64, super::brushes::Pattern>,
    /// The DIB sections: bitmaps whose pixels the program also reaches as
    /// memory (see `figures::sync_in`).
    pub(super) dibs: HashMap<u64, super::figures::DibSection>,
    /// The description of every font object created (the stock fonts are the
    /// built-in face).
    pub(super) fonts: HashMap<u64, tequila_gdi::Font>,
    /// The shape of every region object.
    pub(super) regions: HashMap<u64, tequila_gdi::Region>,
    /// A DC's clip region, in the surface's coordinates, by DC.
    pub(super) clip_regions: HashMap<u64, tequila_gdi::Region>,
    /// `SaveDC`'s stack, by DC: the DC's state and its clip region.
    pub(super) saved: HashMap<u64, Vec<(Dc, Option<tequila_gdi::Region>)>>,
}

type State<'h, H> = ProcessState<'h, H>;

fn fail<H: Host>(state: &State<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

pub(super) fn read_bytes_pub<H: Host>(
    state: &State<'_, H>,
    ptr: u64,
    len: usize,
) -> Option<Vec<u8>> {
    super::window::read_bytes(state, ptr, len)
}

pub(super) fn read_rect<H: Host>(state: &State<'_, H>, ptr: u64) -> Option<Rect> {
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

pub(super) fn write_rect<H: Host>(state: &State<'_, H>, ptr: u64, r: &Rect) -> bool {
    ptr != 0 && state.host.write(ptr as usize, &rect_bytes(r)).is_ok()
}

// ---- surfaces -------------------------------------------------------------------

/// Gives a top-level window its host surface, the size of its client area.
/// A zero-sized Win32 utility window has no host window until it is resized.
pub(super) fn create_surface<H: Host>(state: &State<'_, H>, hwnd: u64) {
    if state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .contains_key(&hwnd)
    {
        return;
    }
    let (mut spec, size, visible, owner_hwnd) = {
        let ws = state.windows.lock().expect("windows mutex");
        let (Some(w), Some(client), Some((x, y))) = (
            ws.window(hwnd),
            ws.client_rect(hwnd),
            ws.client_origin(hwnd),
        ) else {
            return;
        };
        let size = (client.width() as u32, client.height() as u32);
        if size.0 == 0
            || size.1 == 0
            || size.0 > 16_384
            || size.1 > 16_384
            || u64::from(size.0) * u64::from(size.1) > MAX_BITMAP_PIXELS
        {
            return;
        }
        let (bars_w, bars_h) = super::winbars::extra_of(w.style);
        let spec = SurfaceSpec {
            x,
            y: y - w.menu_height(),
            width: size.0 + bars_w as u32,
            height: size.1 + w.menu_height() as u32 + bars_h as u32,
            title: w.text.clone(),
            owner: None,
            visible: w.style & metrics::WS_VISIBLE != 0,
            decorations: w.ex_style & 0x0008_0000 == 0, // WS_EX_LAYERED
            transparent: w.ex_style & 0x0008_0000 != 0,
            active: w.ex_style & 0x0800_0000 == 0, // WS_EX_NOACTIVATE
        };
        if super::window::window_trace_enabled(state) {
            eprintln!(
                "SURFACE-SPEC hwnd={hwnd:#x} style={:#x} ex_style={:#x} active={}",
                w.style, w.ex_style, spec.active
            );
        }
        let visible = spec.visible;
        (spec, size, visible, w.owner)
    };
    if owner_hwnd != 0 {
        spec.owner = state
            .surfaces
            .lock()
            .expect("surfaces mutex")
            .get(&owner_hwnd)
            .map(|surface| surface.id);
    }
    // Keep the host surface hidden until the guest has painted its first
    // complete frame. This avoids presenting an extra class-background-only
    // frame before the actual window contents are ready.
    spec.visible = false;
    let Ok(id) = state.display.create_surface(&spec) else {
        return; // no surface: the window works, nothing shows
    };
    state.emit(
        "DISPLAY.SURFACE.CREATE",
        guest_thread::call_event(),
        serde_json::json!({ "hwnd": format!("{hwnd:#x}"), "width": size.0, "height": size.1 }),
        serde_json::json!({ "surface": id.0 }),
    );
    let background = surface_background(state, hwnd);
    state.surfaces.lock().expect("surfaces mutex").insert(
        hwnd,
        TopSurface {
            id,
            bitmap: Bitmap::new(size.0, size.1, background),
            last_presented_hash: None,
            skip_next_present: false,
            presentation_hash_hint: None,
            requested_visible: visible,
            host_visible: false,
        },
    );
    let region = state
        .window_regions
        .lock()
        .expect("window regions mutex")
        .get(&hwnd)
        .map(|region| {
            region
                .rects()
                .into_iter()
                .map(|r| (r.left, r.top, r.right, r.bottom))
                .collect()
        });
    if let Some(region) = region {
        let _ = state.display.set_surface_region(id, Some(region));
    }
}

/// Returns the class background brush as an opaque pixel, falling back to
/// the standard button-face color when the class has no solid background.
fn surface_background<H: Host>(state: &State<'_, H>, hwnd: u64) -> u32 {
    let background = {
        let ws = state.windows.lock().expect("windows mutex");
        ws.window(hwnd)
            .and_then(|window| ws.class(&ClassKey::Atom(window.class_atom)))
            .map(|class| class.background)
            .unwrap_or(0)
    };
    brush_color(state, background)
        .flatten()
        .map(pixel_of)
        .unwrap_or_else(|| pixel_of(sys_color(15).unwrap_or(0x00f0_f0f0)))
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
    let change = {
        let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(surface) = surfaces.get_mut(&hwnd) else {
            return;
        };
        surface.requested_visible = visible;
        let host_visible =
            visible && (surface.host_visible || surface.last_presented_hash.is_some());
        if surface.host_visible == host_visible {
            None
        } else {
            surface.host_visible = host_visible;
            Some((surface.id, host_visible))
        }
    };
    if let Some((id, host_visible)) = change {
        let _ = state.display.set_visible(id, host_visible);
    }
}

/// The top-level window a host surface belongs to.
pub(super) fn window_of_surface<H: Host>(state: &State<'_, H>, id: SurfaceId) -> Option<u64> {
    let surfaces = state.surfaces.lock().expect("surfaces mutex");
    surfaces
        .iter()
        .find(|(_, s)| s.id == id)
        .map(|(hwnd, _)| *hwnd)
}

/// A top-level window's client area is now `width` × `height`: its bitmap
/// keeps what still fits (the rest starts unpainted, until the repaint
/// the resize asked for), and the host surface follows unless the host
/// made the change itself.
pub(super) fn resize_surface<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    width: u32,
    height: u32,
    from_host: bool,
) {
    if width > 16_384 || height > 16_384 || u64::from(width) * u64::from(height) > MAX_BITMAP_PIXELS
    {
        return;
    }
    if !state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .contains_key(&hwnd)
        && state
            .windows
            .lock()
            .expect("windows mutex")
            .window(hwnd)
            .is_some_and(|w| w.style & metrics::WS_VISIBLE != 0)
    {
        create_surface(state, hwnd);
    }
    let id = {
        let background = surface_background(state, hwnd);
        let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(s) = surfaces.get_mut(&hwnd) else {
            return;
        };
        s.bitmap.resize(width, height, background);
        s.mark_dirty();
        s.id
    };
    if !from_host {
        let bar = super::menu_ui::height(state, hwnd);
        let (bars_w, bars_h) = super::winbars::extra(state, hwnd);
        let _ = state
            .display
            .resize_surface(id, width + bars_w, height + bar as u32 + bars_h);
    }
}

/// Invalidates presentation state when an overlay or input-driven frame
/// change requests a redraw without mutating the client bitmap directly.
pub(super) fn invalidate_presentation<H: Host>(state: &State<'_, H>, hwnd: u64) {
    if let Some(surface) = state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .get_mut(&hwnd)
    {
        surface.mark_dirty();
    }
}

/// Asks the display to give `hwnd`'s top-level window the focus.
pub(super) fn focus_surface<H: Host>(state: &State<'_, H>, hwnd: u64) {
    let top = state.windows.lock().expect("windows mutex").top_level(hwnd);
    let id = top.and_then(|t| {
        state
            .surfaces
            .lock()
            .expect("surfaces mutex")
            .get(&t)
            .map(|s| s.id)
    });
    if let Some(id) = id {
        let _ = state.display.focus_surface(id);
    }
}

pub(super) fn set_surface_region<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    region: Option<Vec<(i32, i32, i32, i32)>>,
) {
    let top = state.windows.lock().expect("windows mutex").top_level(hwnd);
    let id = top.and_then(|t| {
        state
            .surfaces
            .lock()
            .expect("surfaces mutex")
            .get(&t)
            .map(|surface| surface.id)
    });
    if let Some(id) = id {
        let _ = state.display.set_surface_region(id, region);
    }
}

pub(super) fn move_surface<H: Host>(state: &State<'_, H>, hwnd: u64, x: i32, y: i32) {
    let id = state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .get(&hwnd)
        .map(|s| s.id);
    if let Some(id) = id {
        let _ = state
            .display
            .move_surface(id, x, y - super::menu_ui::height(state, hwnd));
    }
}

/// Shows `top`'s bitmap on its surface, and records the frame's hash.
pub(super) fn present<H: Host>(state: &State<'_, H>, top: u64) {
    let timing = super::state::render_timing_enabled();
    let total_started = timing.then(Instant::now);
    let stage_started = timing.then(Instant::now);
    let (id, bitmap, hash_hint) = {
        let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(s) = surfaces.get_mut(&top) else {
            return;
        };
        if s.skip_next_present {
            s.skip_next_present = false;
            s.presentation_hash_hint = None;
            if timing {
                static SKIPPED: AtomicUsize = AtomicUsize::new(0);
                if SKIPPED.fetch_add(1, Ordering::Relaxed) < 12 {
                    eprintln!("RENDER-PRESENT-SKIP hwnd={top:#x} unchanged-full-dib");
                }
            }
            return;
        }
        // `mark_dirty` clears the last hash whenever guest drawing, a DIB
        // copy, or an overlay changes the frame. If it is still present,
        // this paint completion has no pixels to submit; skip the full-size
        // bitmap clone, overlay composition, and hash before doing any work.
        if s.last_presented_hash.is_some() && s.presentation_hash_hint.is_none() {
            return;
        }
        let hash_hint = s.presentation_hash_hint.take();
        let pixel_count = s.bitmap.width() as usize * s.bitmap.height() as usize;
        let bitmap = state.display.take_recycled_pixels(pixel_count).map_or_else(
            || s.bitmap.clone(),
            |pixels| s.bitmap.clone_into_pixels(pixels),
        );
        (s.id, bitmap, hash_hint)
    };
    let clone_us = stage_started.map_or(0, |started| started.elapsed().as_micros());
    let stage_started = timing.then(Instant::now);
    let bitmap = super::winbars::compose(state, top, bitmap);
    let winbars_us = stage_started.map_or(0, |started| started.elapsed().as_micros());
    let stage_started = timing.then(Instant::now);
    let bitmap = super::menu_ui::compose(state, top, bitmap);
    let menu_us = stage_started.map_or(0, |started| started.elapsed().as_micros());
    let stage_started = timing.then(Instant::now);
    let hash = hash_hint.unwrap_or_else(|| bitmap.presentation_hash());
    let hash_us = stage_started.map_or(0, |started| started.elapsed().as_micros());
    // Pointer motion and other input events can request a present without
    // changing any pixels. Avoid resubmitting an identical frame: some
    // display backends visibly flash while replacing a surface even when
    // the new frame is byte-for-byte unchanged.
    {
        let surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(surface) = surfaces.get(&top) else {
            return;
        };
        if surface.last_presented_hash == Some(hash) {
            return;
        }
    }
    let (width, height, pixels) = bitmap.into_pixels();
    let stage_started = timing.then(Instant::now);
    let presented = state
        .display
        .present_pixels(id, width, height, pixels)
        .is_ok();
    let host_us = stage_started.map_or(0, |started| started.elapsed().as_micros());
    if timing {
        static REPORTED: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
        let total_us = total_started.map_or(0, |started| started.elapsed().as_micros());
        let report = REPORTED
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .ok()
            .is_some_and(|mut windows| {
                let count = windows.entry(top).or_default();
                let report = *count < 8 || (total_us >= 20_000 && *count < 20);
                if report {
                    *count += 1;
                }
                report
            });
        if report {
            let title = state
                .windows
                .lock()
                .ok()
                .and_then(|windows| windows.window(top).map(|window| window.text.clone()))
                .unwrap_or_default();
            eprintln!(
                "RENDER-PRESENT hwnd={top:#x} title={title:?} total_us={total_us} clone_us={clone_us} winbars_us={winbars_us} menu_us={menu_us} hash_us={hash_us} host_us={host_us}"
            );
        }
    }
    if presented {
        let show_surface = {
            let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
            if let Some(surface) = surfaces.get_mut(&top) {
                surface.last_presented_hash = Some(hash);
                if surface.requested_visible && !surface.host_visible {
                    surface.host_visible = true;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if show_surface {
            let _ = state.display.set_visible(id, true);
        }
        if super::state::render_timing_enabled() {
            static FIRST_PRESENTED: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
            let first = FIRST_PRESENTED
                .get_or_init(|| Mutex::new(HashSet::new()))
                .lock()
                .is_ok_and(|mut windows| windows.insert(top));
            if first {
                let title = state
                    .windows
                    .lock()
                    .ok()
                    .and_then(|windows| windows.window(top).map(|window| window.text.clone()))
                    .unwrap_or_default();
                eprintln!(
                    "RENDER-TIMING first-present elapsed_ms={} hwnd={top:#x} title={title:?} size={}x{}",
                    super::state::render_timing_ms(),
                    width,
                    height
                );
            }
        }
    }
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
fn open_dc<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    within: Option<Rect>,
    nonclient: bool,
) -> Option<u64> {
    let dc = {
        let ws = state.windows.lock().expect("windows mutex");
        let top = ws.top_level(hwnd)?;
        let origin = ws.offset_in_top_level(hwnd)?;
        // Clipped to every client area it is inside, not only its own.
        let mut clip = ws.client_rect(hwnd)?;
        if let Some(r) = within {
            clip = clip.intersect(&r);
        }
        if nonclient {
            // The border too: the window's own edge, drawn in client
            // coordinates, so above and to the left of the client area.
            let w = ws.window(hwnd)?;
            let inset = metrics::insets(w.style, w.ex_style, ws.dpi());
            clip = Rect::new(
                clip.left - inset.left,
                clip.top - inset.top,
                clip.right + inset.right,
                clip.bottom + inset.bottom,
            );
        }
        let mut clip = clip.offset(origin.0, origin.1);
        let mut up = ws.window(hwnd)?.parent;
        while up != 0 {
            let (ox, oy) = ws.offset_in_top_level(up)?;
            clip = clip.intersect(&ws.client_rect(up)?.offset(ox, oy));
            up = ws.window(up)?.parent;
        }
        // A new DC's defaults, as documented: black pen, white brush, the
        // system font, black text on an opaque white background.
        Dc {
            hwnd,
            top,
            origin,
            clip,
            pen: FIRST_STOCK + u64::from(BLACK_PEN) * HANDLE_STEP,
            brush: FIRST_STOCK + u64::from(WHITE_BRUSH) * HANDLE_STEP,
            font: FIRST_STOCK + u64::from(SYSTEM_FONT) * HANDLE_STEP,
            text_color: 0x0000_0000,
            bk_color: 0x00FF_FFFF,
            bk_mode: OPAQUE,
            position: (0, 0),
            memory: false,
            bitmap: 0,
            viewport: (0, 0),
            window_org: (0, 0),
            id: 0,
            has_region: false,
            text_align: 0,
            rop2: 13,
            poly_fill: 1,
            stretch_mode: 1,
            brush_org: (0, 0),
        }
    };
    let mut gdi = state.gdi.lock().expect("gdi mutex");
    let handle = FIRST_DC + gdi.next_dc * HANDLE_STEP;
    gdi.next_dc += 1;
    gdi.dcs.insert(handle, Dc { id: handle, ..dc });
    Some(handle)
}

/// A memory DC compatible with `hdc` (any DC, or none for the screen): the
/// defaults of a new DC, and nowhere to draw until a bitmap is selected.
fn open_memory_dc<H: Host>(state: &State<'_, H>) -> u64 {
    let dc = Dc {
        hwnd: 0,
        top: 0,
        origin: (0, 0),
        clip: Rect::default(),
        pen: FIRST_STOCK + u64::from(BLACK_PEN) * HANDLE_STEP,
        brush: FIRST_STOCK + u64::from(WHITE_BRUSH) * HANDLE_STEP,
        font: FIRST_STOCK + u64::from(SYSTEM_FONT) * HANDLE_STEP,
        text_color: 0x0000_0000,
        bk_color: 0x00FF_FFFF,
        bk_mode: OPAQUE,
        position: (0, 0),
        memory: true,
        bitmap: 0,
        viewport: (0, 0),
        window_org: (0, 0),
        id: 0,
        has_region: false,
        text_align: 0,
        rop2: 13,
        poly_fill: 1,
        stretch_mode: 1,
        brush_org: (0, 0),
    };
    let mut gdi = state.gdi.lock().expect("gdi mutex");
    let handle = FIRST_DC + gdi.next_dc * HANDLE_STEP;
    gdi.next_dc += 1;
    gdi.dcs.insert(handle, Dc { id: handle, ..dc });
    handle
}

pub(super) fn dc_of<H: Host>(state: &State<'_, H>, hdc: u64) -> Option<Dc> {
    state.gdi.lock().expect("gdi mutex").dcs.get(&hdc).copied()
}

/// Releases a DC and presents what it drew. `false` if it was not one.
fn close_dc<H: Host>(state: &State<'_, H>, hdc: u64) -> bool {
    let dc = {
        let mut gdi = state.gdi.lock().expect("gdi mutex");
        gdi.clip_regions.remove(&hdc);
        gdi.saved.remove(&hdc);
        gdi.dcs.remove(&hdc)
    };
    match dc {
        Some(dc) => {
            present(state, dc.top);
            true
        }
        None => false,
    }
}

// ---- brushes and fills ------------------------------------------------------------

/// The object a GDI handle names, or `None` if it names none. Values below
/// 32 are `COLOR_*` + 1 brushes (documented for `hbrBackground`, and
/// accepted by `FillRect`).
pub(super) fn object_of<H: Host>(state: &State<'_, H>, handle: u64) -> Option<Object> {
    if handle == 0 {
        return None;
    }
    if handle < SYS_COLOR_BRUSH_LIMIT {
        return sys_color(handle as u32 - 1).map(|c| Object::Brush(Some(c)));
    }
    if handle == DEFAULT_BITMAP {
        return Some(Object::Bitmap);
    }
    let stock = FIRST_STOCK..FIRST_STOCK + HANDLE_STEP * STOCK_COUNT;
    if stock.contains(&handle) && (handle - FIRST_STOCK).is_multiple_of(HANDLE_STEP) {
        return stock_object(((handle - FIRST_STOCK) / HANDLE_STEP) as u32);
    }
    if (FIRST_SYS_BRUSH..FIRST_SYS_BRUSH + HANDLE_STEP * 31).contains(&handle) {
        let index = ((handle - FIRST_SYS_BRUSH) / HANDLE_STEP) as u32;
        return sys_color(index).map(|c| Object::Brush(Some(c)));
    }
    state
        .gdi
        .lock()
        .expect("gdi mutex")
        .objects
        .get(&handle)
        .copied()
}

/// The color a brush paints with: `Some(None)` for a brush that paints
/// nothing (`NULL_BRUSH`, or no brush), `None` for a value that is not a
/// brush at all.
pub(super) fn brush_color<H: Host>(state: &State<'_, H>, brush: u64) -> Option<Option<u32>> {
    if brush == 0 {
        return Some(None);
    }
    match object_of(state, brush)? {
        Object::Brush(color) => Some(color),
        // Where only a solid color can be used, a pattern is its first color.
        Object::PatternBrush => {
            let pattern = state
                .gdi
                .lock()
                .expect("gdi mutex")
                .patterns
                .get(&brush)
                .cloned()?;
            Some(Some(super::brushes::representative(&pattern)))
        }
        _ => None,
    }
}

/// A new GDI object's handle.
pub(super) fn insert_object<H: Host>(state: &State<'_, H>, object: Object) -> u64 {
    let mut gdi = state.gdi.lock().expect("gdi mutex");
    let handle = FIRST_OBJECT + gdi.next_object * HANDLE_STEP;
    gdi.next_object += 1;
    gdi.objects.insert(handle, object);
    handle
}

/// Draws on what the DC draws on: its window's surface bitmap, if it still
/// has one, or for a memory DC the bitmap selected into it.
pub(super) fn draw<H: Host>(state: &State<'_, H>, dc: &Dc, f: impl FnOnce(&mut Bitmap)) {
    // With a clip region, what `f` draws outside it is put back afterwards.
    let region = if dc.has_region {
        state
            .gdi
            .lock()
            .expect("gdi mutex")
            .clip_regions
            .get(&dc.id)
            .cloned()
    } else {
        None
    };
    let run = |bitmap: &mut Bitmap| match &region {
        None => f(bitmap),
        Some(region) => {
            let before = bitmap.clone();
            f(bitmap);
            bitmap.keep_inside(&before, region);
        }
    };
    if dc.memory {
        let mut gdi = state.gdi.lock().expect("gdi mutex");
        let dib = gdi.dibs.get(&dc.bitmap).cloned();
        if let Some(bitmap) = gdi.bitmaps.get_mut(&dc.bitmap) {
            // A DIB section's pixels are also the program's memory.
            super::figures::sync_in(state, dib.as_ref(), bitmap);
            run(bitmap);
            super::figures::sync_out(state, dib.as_ref(), bitmap);
        }
        return;
    }
    let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
    if let Some(s) = surfaces.get_mut(&dc.top) {
        run(&mut s.bitmap);
        s.mark_dirty();
    }
}

/// A copy of what the DC draws on, for reading from (a `BitBlt`'s source).
pub(super) fn snapshot<H: Host>(state: &State<'_, H>, dc: &Dc) -> Option<Bitmap> {
    if dc.memory {
        let gdi = state.gdi.lock().expect("gdi mutex");
        if let Some(dib) = gdi.dibs.get(&dc.bitmap).cloned() {
            drop(gdi);
            return super::figures::read_dib_bitmap(state, Some(&dib));
        }
        return gdi.bitmaps.get(&dc.bitmap).cloned();
    }
    state
        .surfaces
        .lock()
        .expect("surfaces mutex")
        .get(&dc.top)
        .map(|s| s.bitmap.clone())
}

/// The DC's pen, as a color and width to draw with; `None` for a pen that
/// draws nothing. A pen deleted while selected draws as the default black
/// pen.
/// The `PS_*` style of the DC's pen.
pub(super) fn pen_style<H: Host>(state: &State<'_, H>, dc: &Dc) -> u32 {
    match object_of(state, dc.pen) {
        Some(Object::Pen(p)) => p.style,
        _ => PS_SOLID,
    }
}

pub(super) fn pen_of<H: Host>(state: &State<'_, H>, dc: &Dc) -> Option<(u32, i32)> {
    match object_of(state, dc.pen) {
        Some(Object::Pen(p)) if p.style == PS_NULL => None,
        Some(Object::Pen(p)) => Some((pixel_of(p.color), p.width.max(1))),
        _ => Some((pixel_of(0), 1)),
    }
}

/// Changes a DC's state; `None` if it is not a DC.
pub(super) fn update_dc<H: Host, R>(
    state: &State<'_, H>,
    hdc: u64,
    f: impl FnOnce(&mut Dc) -> R,
) -> Option<R> {
    state
        .gdi
        .lock()
        .expect("gdi mutex")
        .dcs
        .get_mut(&hdc)
        .map(f)
}

/// Reads a string argument of `count` characters (`-1`: up to its
/// terminator), ANSI or wide.
pub(super) fn read_counted<H: Host>(
    state: &State<'_, H>,
    ptr: u64,
    count: i32,
    wide: bool,
) -> Option<String> {
    const MAX: usize = 32_767;
    if count < 0 {
        let read = if wide {
            super::guest::read_wide(state.host, ptr as usize, MAX)
        } else {
            super::guest::read_ansi(state.host, ptr as usize, MAX)
        };
        return read.ok();
    }
    let unit = if wide { 2 } else { 1 };
    let mut bytes = vec![0u8; (count as usize).min(MAX) * unit];
    if !bytes.is_empty() && state.host.read(ptr as usize, &mut bytes).is_err() {
        return None;
    }
    Some(if wide {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        bytes.into_iter().map(char::from).collect()
    })
}

/// Fills `rect` (the DC's window's client coordinates) with `colorref`,
/// within the DC's clip.
pub(super) fn fill<H: Host>(state: &State<'_, H>, dc: &Dc, rect: &Rect, colorref: u32) {
    let target = rect.offset(dc.origin.0, dc.origin.1);
    draw(state, dc, |bitmap| {
        bitmap.fill(&target, &dc.clip, pixel_of(colorref))
    });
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
    let Some(hdc) = open_dc(state, hwnd, Some(update), false) else {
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

fn log_first_paint_stage<H: Host>(state: &State<'_, H>, stage: &'static str, hwnd: u64) {
    if !super::state::render_timing_enabled() {
        return;
    }
    static LOGGED: OnceLock<Mutex<HashSet<(u64, &'static str)>>> = OnceLock::new();
    let first = LOGGED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .is_ok_and(|mut logged| logged.insert((hwnd, stage)));
    if first {
        let title = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| windows.window(hwnd).map(|window| window.text.clone()))
            .unwrap_or_default();
        eprintln!(
            "RENDER-TIMING {stage} elapsed_ms={} hwnd={hwnd:#x} title={title:?}",
            super::state::render_timing_ms()
        );
    }
}

/// What a native window procedure (a standard control's) draws with: the
/// window's client area, in its own client coordinates, clipped to what
/// needed painting. Colors are `COLORREF`s.
pub(super) struct Canvas<'s, 'h, H: Host> {
    state: &'s State<'h, H>,
    dc: Dc,
    /// The window's client size.
    pub(super) width: i32,
    pub(super) height: i32,
}

impl<H: Host> Canvas<'_, '_, H> {
    /// The host's real DPI (`96` = no scaling).
    pub(super) fn dpi(&self) -> u32 {
        self.state.display.dpi()
    }

    pub(super) fn fill(&self, rect: &Rect, colorref: u32) {
        fill(self.state, &self.dc, rect, colorref);
    }

    pub(super) fn bitmap(&self, dest: &Rect, source: &Bitmap) {
        let (ox, oy) = self.dc.origin;
        let translated = Rect::new(
            dest.left + ox,
            dest.top + oy,
            dest.right + ox,
            dest.bottom + oy,
        );
        draw(self.state, &self.dc, |target| {
            target.blit(&translated, &self.dc.clip, source, (0, 0), Rop::SrcCopy, 0);
        });
    }

    /// A one-pixel outline just inside `rect`.
    pub(super) fn frame(&self, rect: &Rect, colorref: u32) {
        let (l, t, r, b) = (rect.left, rect.top, rect.right, rect.bottom);
        self.fill(&Rect::new(l, t, r, t + 1), colorref);
        self.fill(&Rect::new(l, b - 1, r, b), colorref);
        self.fill(&Rect::new(l, t, l + 1, b), colorref);
        self.fill(&Rect::new(r - 1, t, r, b), colorref);
    }

    /// A line, its last point included.
    pub(super) fn line(&self, x0: i32, y0: i32, x1: i32, y1: i32, colorref: u32) {
        let (ox, oy) = self.dc.origin;
        draw(self.state, &self.dc, |bm| {
            bm.line(
                x0 + ox,
                y0 + oy,
                x1 + ox,
                y1 + oy,
                &self.dc.clip,
                pixel_of(colorref),
                1,
            );
            bm.set_pixel(x1 + ox, y1 + oy, &self.dc.clip, pixel_of(colorref));
        });
    }

    /// `text` with its top-left corner at (`x`, `y`); `bg` `None` leaves
    /// what is behind it.
    pub(super) fn text(&self, x: i32, y: i32, text: &str, fg: u32, bg: Option<u32>) {
        let (ox, oy) = self.dc.origin;
        draw(self.state, &self.dc, |bm| {
            bm.text(
                x + ox,
                y + oy,
                text,
                &self.dc.clip,
                pixel_of(fg),
                bg.map(pixel_of),
            );
        });
    }
}

/// `WM_PAINT` for a native window procedure: takes the window's update
/// region, erases with its class background if that was asked for, runs
/// `paint`, and presents. Returns whether the window exists.
pub(super) fn paint_native<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    paint: impl FnOnce(&Canvas<'_, '_, H>),
) -> bool {
    let taken = {
        let mut ws = state.windows.lock().expect("windows mutex");
        let taken = ws.window(hwnd).map(|w| (w.update, w.erase));
        ws.validate(hwnd, None);
        taken
    };
    let Some((update, erase)) = taken else {
        return false;
    };
    let Some(hdc) = open_dc(state, hwnd, Some(update), true) else {
        return false;
    };
    if erase {
        erase_background(state, hwnd, hdc);
    }
    if let Some(dc) = dc_of(state, hdc) {
        let client = state
            .windows
            .lock()
            .expect("windows mutex")
            .client_rect(hwnd)
            .unwrap_or_default();
        paint(&Canvas {
            state,
            dc,
            width: client.width(),
            height: client.height(),
        });
    }
    close_dc(state, hdc);
    true
}

/// Asks for `hwnd` to be repainted (and its background erased), as
/// `InvalidateRect(hwnd, NULL, TRUE)` does.
pub(super) fn invalidate<H: Host>(state: &State<'_, H>, hwnd: u64) {
    state.message_signal.signal(|| {
        state
            .windows
            .lock()
            .expect("windows mutex")
            .invalidate(hwnd, None, true, true);
    });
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
    if hwnd == DESKTOP_WINDOW {
        let (width, height) = state.display.screen_size();
        return Some(Rect::new(0, 0, width as i32, height as i32));
    }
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
fn system_metric_for_dpi<H: Host>(state: &State<'_, H>, index: u32, dpi: u32) -> i32 {
    let (w, h) = state.display.screen_size();
    let at = |v| metrics::at(v, dpi);
    match index {
        0 | 16 => w as i32, // SM_CXSCREEN, SM_CXFULLSCREEN (approximately)
        1 => h as i32,      // SM_CYSCREEN
        17 => h as i32 - at(metrics::CAPTION_HEIGHT), // SM_CYFULLSCREEN
        4 => at(metrics::CAPTION_HEIGHT), // SM_CYCAPTION
        5 | 6 => at(metrics::BORDER), // SM_CXBORDER, SM_CYBORDER
        7 | 8 => at(metrics::FIXED_FRAME), // SM_CXFIXEDFRAME, SM_CYFIXEDFRAME
        15 => MENU_HEIGHT,  // SM_CYMENU
        32 | 33 => at(metrics::SIZE_FRAME) - at(PADDED_BORDER), // SM_CXSIZEFRAME, SM_CYSIZEFRAME
        45 | 46 => at(metrics::EDGE), // SM_CXEDGE, SM_CYEDGE
        92 => at(PADDED_BORDER), // SM_CXPADDEDBORDER
        _ => 0,
    }
}

fn system_metric<H: Host>(state: &State<'_, H>, index: u32) -> i32 {
    system_metric_for_dpi(state, index, state.display.dpi())
}

/// `SM_CYMENU`: a menu bar's height, which `AdjustWindowRect` adds for
/// `bMenu`.
pub(super) const MENU_HEIGHT: i32 = 19;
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
            log_first_paint_stage(&s, "first-begin-paint", hwnd);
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
            log_first_paint_stage(&s, "first-end-paint", call.u64(0));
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
            let force_full = std::env::var_os("TEQUILA_FORCE_FULL_INVALIDATE").is_some();
            let rect = if rect_ptr == 0 || force_full {
                None
            } else {
                match read_rect(&s, rect_ptr) {
                    Some(r) => Some(r),
                    None => return fail(&s, call, 0, ERROR_NOACCESS),
                }
            };
            if force_full && rect_ptr != 0 {
                static FORCED_FULL_INVALIDATIONS: AtomicU64 = AtomicU64::new(0);
                let count = FORCED_FULL_INVALIDATIONS.fetch_add(1, Ordering::Relaxed);
                if count < 64 {
                    eprintln!(
                        "FORCE-FULL-INVALIDATE hwnd={hwnd:#x} erase={erase} count={}",
                        count + 1
                    );
                }
            }
            let done = s.message_signal.signal(|| {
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

    // HDC GetDC(HWND): a DC for the client area. A NULL HWND names the
    // desktop; its Tequila DC is clipped to the first top-level surface.
    let s = state.clone();
    registry.register(
        DC_GET,
        Evidence::Documented,
        USER32,
        "GetDC",
        1,
        move |call| {
            let hwnd = if call.u64(0) == 0 {
                s.windows
                    .lock()
                    .expect("windows mutex")
                    .top_levels()
                    .first()
                    .copied()
                    .unwrap_or(0)
            } else {
                call.u64(0)
            };
            match open_dc(&s, hwnd, None, false) {
                Some(hdc) => call.set_return_u64(hdc),
                None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
            }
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

    // BOOL UpdateLayeredWindow(HWND hWnd, HDC hdcDst, POINT *pptDst,
    // SIZE *psize, HDC hdcSrc, POINT *pptSrc, COLORREF crKey,
    // BLENDFUNCTION *pblend, DWORD dwFlags): how a `WS_EX_LAYERED` window
    // shows content, instead of `WM_PAINT` — confirmed live as RootsMagic
    // 12's own path for a field-level popup, which crashed the whole guest
    // (an unresolved import is fatal) until this was added. `hdcSrc`'s
    // pixels are copied straight onto `hWnd`'s own surface and presented.
    // Color-key transparency and the documented per-pixel/constant alpha
    // modes are applied here so the Linux host can shape the popup correctly.
    // `hdcDst` is ignored (there is no separate screen DC concept).
    // `pptDst` (repositioning the
    // window) is not implemented, unqualified since no probe has needed
    // it yet.
    let s = state.clone();
    registry.register(
        "WINDOW.LAYERED.UPDATE",
        Evidence::Documented,
        USER32,
        "UpdateLayeredWindow",
        9,
        move |call| {
            let hwnd = call.u64(0);
            let hdc_src = call.u64(4);
            if hdc_src == 0 {
                return call.set_return_u64(1);
            }
            let Some(src_dc) = dc_of(&s, hdc_src) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let read_point = |ptr: u64| -> Option<(i32, i32)> {
                if ptr == 0 {
                    return None;
                }
                let mut b = [0u8; 8];
                s.host.read(ptr as usize, &mut b).ok()?;
                Some((
                    i32::from_le_bytes(b[0..4].try_into().expect("4 bytes")),
                    i32::from_le_bytes(b[4..8].try_into().expect("4 bytes")),
                ))
            };
            let src_point = read_point(call.u64(5)).unwrap_or((0, 0));
            let color_key = call.u64(6) as u32;
            let flags = call.u64(8) as u32;
            let mut blend = [0u8; 4];
            if call.u64(7) != 0 {
                let _ = s.host.read(call.u64(7) as usize, &mut blend);
            }
            let size = read_point(call.u64(3)).or_else(|| {
                s.windows
                    .lock()
                    .expect("windows mutex")
                    .client_rect(hwnd)
                    .map(|r| (r.width(), r.height()))
            });
            let Some((width, height)) = size else {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            if width <= 0 || height <= 0 {
                return call.set_return_u64(1);
            }
            let Some(source) = snapshot(&s, &src_dc) else {
                return call.set_return_u64(1);
            };
            // UpdateLayeredWindow has no trace of its own anywhere in this
            // file despite being this app's own confirmed path for at
            // least one popup (see the doc comment above) -- log every
            // call (capped) so a live capture can tell whether this is the
            // route a given window's content actually takes.
            static LAYERED_UPDATE_LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_GDI_TEXT_TRACE").is_some()
                && LAYERED_UPDATE_LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                let title = s
                    .windows
                    .lock()
                    .ok()
                    .and_then(|windows| windows.window(hwnd).map(|w| w.text.clone()))
                    .unwrap_or_default();
                let (sw, sh) = (source.width(), source.height());
                eprintln!(
                    "WINDOW-LAYERED-UPDATE hwnd={hwnd:#x} title={title:?} size={width}x{height} src_bitmap={sw}x{sh} flags={flags:#x} color_key={color_key:#08x}"
                );
            }
            let layered = s
                .windows
                .lock()
                .ok()
                .and_then(|windows| {
                    windows
                        .window(hwnd)
                        .map(|window| window.ex_style & 0x0008_0000 != 0)
                })
                .unwrap_or(false);
            let source = if layered && flags & 0x1 != 0 {
                // COLORREF is 0x00bbggrr; bitmap words are 0xaarrggbb.
                let rgb_key = ((color_key & 0xff) << 16)
                    | (color_key & 0x00ff_00)
                    | ((color_key >> 16) & 0xff);
                let (width, height, pixels) = source.into_pixels();
                tequila_gdi::Bitmap::from_pixels(
                    width,
                    height,
                    pixels
                        .into_iter()
                        .map(|pixel| {
                            if pixel & 0x00ff_ffff == rgb_key {
                                pixel & 0x00ff_ffff
                            } else {
                                pixel | 0xff00_0000
                            }
                        })
                        .collect(),
                )
            } else if layered && flags & 0x2 != 0 {
                let source_alpha = blend[3] == 1;
                let constant_alpha = blend[2] as u32;
                let (width, height, pixels) = source.into_pixels();
                tequila_gdi::Bitmap::from_pixels(
                    width,
                    height,
                    pixels
                        .into_iter()
                        .map(|pixel| {
                            let alpha = if source_alpha {
                                (pixel >> 24) * constant_alpha / 255
                            } else {
                                constant_alpha
                            };
                            (pixel & 0x00ff_ffff) | (alpha << 24)
                        })
                        .collect(),
                )
            } else {
                source
            };
            let from = (src_dc.origin.0 + src_point.0, src_dc.origin.1 + src_point.1);
            let Some(dest) = open_dc(&s, hwnd, None, false) else {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            if let Some(dc) = dc_of(&s, dest) {
                let target = Rect::new(0, 0, width, height).offset(dc.origin.0, dc.origin.1);
                draw(&s, &dc, |bm| {
                    if layered {
                        bm.blit_alpha_copy(&target, &dc.clip, &source, from);
                    } else {
                        bm.blit(&target, &dc.clip, &source, from, Rop::SrcCopy, 0);
                    }
                });
            }
            close_dc(&s, dest);
            call.set_return_u64(1);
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
            let Some(f) = super::brushes::fill_of(&s, &dc, brush) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let target = rect.offset(dc.origin.0, dc.origin.1);
            super::brushes::draw_shape(&s, &dc, &f, None, |bm, inside, _| {
                if let Some(pixel) = inside {
                    bm.fill(&target, &dc.clip, pixel);
                }
            });
            call.set_return_u64(1);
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
            call.set_return_u64(insert_object(&s, Object::Brush(Some(color))));
        },
    );

    // HGDIOBJ GetStockObject(int): brushes, pens and fonts (see
    // stock_object); anything else returns NULL.
    registry.register(
        GDI_STOCK_GET,
        Evidence::Documented,
        GDI32,
        "GetStockObject",
        1,
        |call| {
            let index = call.u64(0) as u32;
            let handle = if stock_object(index).is_some() {
                FIRST_STOCK + u64::from(index) * HANDLE_STEP
            } else {
                0
            };
            call.set_return_u64(handle);
        },
    );

    // BOOL DeleteObject(HGDIOBJ): a brush or pen is freed; stock and
    // system objects are documented to be harmless to delete, and stay.
    let s = state.clone();
    registry.register(
        GDI_OBJECT_DELETE,
        Evidence::Documented,
        GDI32,
        "DeleteObject",
        1,
        move |call| {
            let handle = call.u64(0);
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            // A bitmap that is selected into a DC cannot be deleted (documented).
            if gdi.bitmaps.contains_key(&handle) && gdi.dcs.values().any(|dc| dc.bitmap == handle) {
                drop(gdi);
                return call.set_return_u64(0);
            }
            gdi.bitmaps.remove(&handle);
            gdi.regions.remove(&handle);
            gdi.patterns.remove(&handle);
            gdi.fonts.remove(&handle);
            gdi.dibs.remove(&handle);
            let removed = gdi.objects.remove(&handle).is_some();
            drop(gdi);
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
            let index = call.u64(0) as u32;
            let color = sys_color(index).unwrap_or(0);
            if matches!(
                index,
                super::controls::COLOR_HIGHLIGHT | super::controls::COLOR_HIGHLIGHTTEXT
            ) && std::env::var_os("TEQUILA_SYS_COLOR_TRACE").is_some()
            {
                static SYS_COLOR_TRACES: AtomicU64 = AtomicU64::new(0);
                let sample = SYS_COLOR_TRACES.fetch_add(1, Ordering::Relaxed);
                if sample < 256 {
                    eprintln!("SYS-COLOR index={index} colorref={color:#08x} sample={sample}");
                }
            }
            call.set_return_u64(u64::from(color));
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
    let s = state.clone();
    registry.register(
        "WINDOW.UPDATE.REGION.GET",
        Evidence::Documented,
        USER32,
        "GetUpdateRgn",
        3,
        move |call| {
            let hwnd = call.u64(0);
            let hrgn = call.u64(1);
            let update = {
                let windows = s.windows.lock().expect("windows mutex");
                if hwnd == DESKTOP_WINDOW {
                    Rect::default()
                } else if let Some(window) = windows.window(hwnd) {
                    window.update
                } else {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                }
            };
            let region = if update.is_empty() {
                Region::empty()
            } else {
                Region::from_rect(&update)
            };
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            let Some(destination) = gdi.regions.get_mut(&hrgn) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            *destination = region;
            call.set_return_u64(if update.is_empty() { 1 } else { 2 });
        },
    );

    // HWND WindowFromPoint(POINT): POINT is passed by value in one packed
    // register on x64. Return the deepest visible window at that screen
    // position, or the desktop when no top-level window covers it.
    let s = state.clone();
    registry.register(
        "WINDOW.POINT.QUERY",
        Evidence::Documented,
        USER32,
        "WindowFromPoint",
        1,
        move |call| {
            let packed = call.u64(0);
            let (x, y) = (packed as u32 as i32, (packed >> 32) as u32 as i32);
            let found = {
                let windows = s.windows.lock().expect("windows mutex");
                windows.top_levels_z().into_iter().find_map(|top| {
                    windows
                        .is_visible(top)
                        .then(|| windows.window_rect(top))
                        .flatten()
                        .filter(|rect| rect.contains(&Rect::new(x, y, x + 1, y + 1)))
                        .map(|_| windows.window_at(top, x, y))
                })
            };
            call.set_return_u64(found.unwrap_or(DESKTOP_WINDOW));
        },
    );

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
    for (name, style_bit) in [("IsZoomed", 0x0100_0000u32), ("IsIconic", 0x2000_0000)] {
        let s = state.clone();
        registry.register(
            "WINDOW.STATE.QUERY",
            Evidence::Documented,
            USER32,
            name,
            1,
            move |call| {
                let zoomed = s
                    .windows
                    .lock()
                    .expect("windows mutex")
                    .window(call.u64(0))
                    .is_some_and(|window| window.style & style_bit != 0);
                call.set_return_u64(u64::from(zoomed));
            },
        );
    }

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
                let inset = metrics::insets(style, ex_style, s.display.dpi());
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

    // int GetSystemMetricsForDpi(int index, UINT dpi).
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "GetSystemMetricsForDpi",
        2,
        move |call| {
            let (index, dpi) = (call.u64(0) as u32, call.u64(1) as u32);
            let value = system_metric_for_dpi(&s, index, dpi);
            call.set_return_u64(value as i64 as u64);
        },
    );

    // BOOL IntersectRect(RECT *out, const RECT *a, const RECT *b): TRUE and
    // the overlap, or FALSE and an empty rectangle.
    let s = state.clone();
    registry.register(
        GDI_SHAPE,
        Evidence::Documented,
        USER32,
        "IntersectRect",
        3,
        move |call| {
            let (Some(a), Some(b)) = (read_rect(&s, call.u64(1)), read_rect(&s, call.u64(2)))
            else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let overlap = a.intersect(&b);
            let empty = a.is_empty() || b.is_empty() || overlap.is_empty();
            let shown = if empty {
                Rect::new(0, 0, 0, 0)
            } else {
                overlap
            };
            if !write_rect(&s, call.u64(0), &shown) {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(u64::from(!empty));
        },
    );

    // HMONITOR MonitorFromRect/Window/Point(...): there is one monitor,
    // whatever is asked about it.
    for (function, arity) in [
        ("MonitorFromRect", 2),
        ("MonitorFromWindow", 2),
        ("MonitorFromPoint", 2),
    ] {
        registry.register(
            SYSTEM_METRICS_GET,
            Evidence::Inferred,
            USER32,
            function,
            arity,
            move |call| {
                call.set_return_u64(PRIMARY_MONITOR);
            },
        );
    }
    // BOOL GetMonitorInfoA/W(HMONITOR, MONITORINFO *): the screen, the same
    // rectangle as the work area (Tequila has no task bar), primary.
    for function in ["GetMonitorInfoA", "GetMonitorInfoW"] {
        let s = state.clone();
        registry.register(
            SYSTEM_METRICS_GET,
            Evidence::Inferred,
            USER32,
            function,
            2,
            move |call| {
                if call.u64(0) != PRIMARY_MONITOR {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                }
                let Some(head) = super::window::read_bytes(&s, call.u64(1), 4) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                // cbSize is 40 (MONITORINFO) or 104 (MONITORINFOEX).
                let cb = u32::from_le_bytes(head[..4].try_into().expect("4 bytes"));
                if cb != 40 && cb != 104 {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let (w, h) = (system_metric(&s, 0), system_metric(&s, 1));
                let mut info = Vec::new();
                for v in [cb as i32, 0, 0, w, h, 0, 0, w, h, 1] {
                    info.extend(v.to_le_bytes());
                }
                if s.host.write(call.u64(1) as usize, &info).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(1);
            },
        );
    }

    // A 92-byte LOGFONTW, matching Windows' own default UI font (Segoe UI,
    // `height` is -12 logical units at 96 DPI, i.e. 9pt, scaled to the
    // host's real DPI; DEFAULT_CHARSET/PRECIS/QUALITY/PITCH, so callers
    // that treat any explicit value as a hint get `0` rather than a guess).
    fn logfont_bytes(height: i32, weight: i32, face: &str, dpi: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(92);
        bytes.extend(metrics::at(height, dpi).to_le_bytes()); // lfHeight
        bytes.extend(0i32.to_le_bytes()); // lfWidth
        bytes.extend(0i32.to_le_bytes()); // lfEscapement
        bytes.extend(0i32.to_le_bytes()); // lfOrientation
        bytes.extend(weight.to_le_bytes()); // lfWeight
        bytes.extend([0u8; 8]); // italic/underline/strikeout/charset/precision/quality/pitch
        let mut name = super::window::encode(face, true);
        name.resize(64, 0); // LF_FACESIZE (32 WCHARs)
        bytes.extend(name);
        bytes
    }

    // A full (post-Vista, 504-byte) NONCLIENTMETRICSW with every embedded
    // LOGFONTW usable (see the SPI_GETNONCLIENTMETRICS caller below): a
    // zeroed struct carries an empty face name and a zero height, which
    // real callers read as "no font available" and stop rather than fall
    // back to anything.
    fn non_client_metrics(dpi: u32) -> Vec<u8> {
        let at = |v| metrics::at(v, dpi);
        let mut bytes = Vec::with_capacity(504);
        for v in [1i32, 17, 17, 32, 23] {
            // iBorderWidth, iScrollWidth/Height, iCaptionWidth/Height
            bytes.extend(at(v).to_le_bytes());
        }
        bytes.extend(logfont_bytes(-12, 700, "Segoe UI", dpi)); // lfCaptionFont
        for v in [24i32, 19] {
            // iSmCaptionWidth, iSmCaptionHeight
            bytes.extend(at(v).to_le_bytes());
        }
        bytes.extend(logfont_bytes(-11, 400, "Segoe UI", dpi)); // lfSmCaptionFont
        for v in [120i32, 20] {
            // iMenuWidth, iMenuHeight
            bytes.extend(at(v).to_le_bytes());
        }
        bytes.extend(logfont_bytes(-12, 400, "Segoe UI", dpi)); // lfMenuFont
        bytes.extend(logfont_bytes(-12, 400, "Segoe UI", dpi)); // lfStatusFont
        bytes.extend(logfont_bytes(-12, 400, "Segoe UI", dpi)); // lfMessageFont
        bytes.extend(0i32.to_le_bytes()); // iPaddedBorderWidth
        bytes
    }

    // BOOL SystemParametersInfoW(UINT action, UINT uiParam, PVOID pvParam,
    // UINT fWinIni). RootMagic's optional Skia module probes these visual
    // preferences while it initializes.
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "SystemParametersInfoW",
        4,
        move |call| {
            let (action, ui_param, output) = (
                call.u64(0) as u32,
                call.u64(1) as usize,
                call.u64(2) as usize,
            );
            if output != 0 {
                // SPI_GETNONCLIENTMETRICS: a zeroed NONCLIENTMETRICSW (the
                // fallback below) carries an empty face name and a zero
                // height in every embedded LOGFONTW, which real callers
                // treat as "no usable font" and quietly stop short of
                // ever selecting one (RootsMagic's welcome screen draws
                // its icons but never a single character of text this
                // way: no CreateFontIndirectW, no DirectWrite text
                // layout, no GDI+ DrawString, for the whole process).
                if action == 0x0029 {
                    let bytes = non_client_metrics(s.display.dpi());
                    let requested = ui_param.max(4).min(bytes.len());
                    if s.host.write(output, &bytes[..requested]).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                    return call.set_return_u64(1);
                }
                let (width, height) = s.display.screen_size();
                let values: Vec<u32> = match action {
                    0x0003 => vec![6, 10, 1], // SPI_GETMOUSE
                    0x0005 => vec![1],        // SPI_GETBORDER
                    0x000A => vec![31],       // SPI_GETKEYBOARDSPEED
                    0x0012 => vec![8],        // SPI_GETGRIDGRANULARITY
                    0x0016 => vec![1],        // SPI_GETKEYBOARDDELAY
                    0x0019 | 0x004A | 0x0045 | 0x0046 => vec![1],
                    0x0030 => vec![0, 0, width, height], // SPI_GETWORKAREA
                    _ => vec![0],
                };
                let bytes: Vec<u8> = values.into_iter().flat_map(u32::to_le_bytes).collect();
                let requested = if action == 0x0030 {
                    16
                } else {
                    ui_param.max(4).min(4096)
                };
                let mut buffer = vec![0; requested];
                let copy = bytes.len().min(buffer.len());
                buffer[..copy].copy_from_slice(&bytes[..copy]);
                if s.host.write(output, &buffer).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        &["shcore.dll"],
        "GetDpiForMonitor",
        4,
        move |call| {
            if call.u64(0) != 0x10001 {
                return call.set_return_u64(0x8007_0006); // E_HANDLE
            }
            let dpi = s.display.dpi();
            for index in [2, 3] {
                let output = call.u64(index) as usize;
                if output == 0 || s.host.write(output, &dpi.to_le_bytes()).is_err() {
                    return call.set_return_u64(0x8007_0057); // E_INVALIDARG
                }
            }
            call.set_return_u64(0); // S_OK
        },
    );

    // UINT GetDpiForWindow(HWND). Tequila exposes one monitor, so every
    // valid window uses the display DPI. Windows returns 0 for an invalid HWND.
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "GetDpiForWindow",
        1,
        move |call| {
            let hwnd = call.u64(0);
            let valid = hwnd == DESKTOP_WINDOW || window_rects(&s, hwnd, false).is_some();
            let dpi = if valid { s.display.dpi() } else { 0 };
            call.set_return_u64(u64::from(dpi));
        },
    );

    // RootsMagic 12's delay import table requests PMv2 window-awareness
    // information. Its embedded manifest declares PerMonitorV2.
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: u64 = (-4i64) as u64;
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "GetWindowDpiAwarenessContext",
        1,
        move |call| {
            let hwnd = call.u64(0);
            let valid = hwnd == DESKTOP_WINDOW || window_rects(&s, hwnd, false).is_some();
            let context = if valid {
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            } else {
                0
            };
            call.set_return_u64(context);
        },
    );

    // BOOL AreDpiAwarenessContextsEqual(DPI_AWARENESS_CONTEXT, ...).
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "AreDpiAwarenessContextsEqual",
        2,
        move |call| {
            call.set_return_u64(u64::from(call.u64(0) == call.u64(1)));
        },
    );

    // UINT GetDpiForSystem(void): the no-args system-wide counterpart.
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "GetDpiForSystem",
        0,
        move |call| {
            let dpi = s.display.dpi();
            call.set_return_u64(u64::from(dpi));
        },
    );

    // BOOL EnumDisplayMonitors(HDC, LPCRECT, MONITORENUMPROC, LPARAM).
    // Tequila exposes one primary monitor, matching its existing monitor
    // query APIs and the display host's screen dimensions.
    let s = state.clone();
    registry.register(
        SYSTEM_METRICS_GET,
        Evidence::Documented,
        USER32,
        "EnumDisplayMonitors",
        4,
        move |call| {
            let (width, height) = s.display.screen_size();
            let screen = Rect::sized(width as i32, height as i32);
            let clip_ptr = call.u64(1);
            let visible = if clip_ptr == 0 {
                screen
            } else {
                let Some(bytes) = super::window::read_bytes(&s, clip_ptr, 16) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let at = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 bytes"));
                let clip = Rect {
                    left: at(0),
                    top: at(4),
                    right: at(8),
                    bottom: at(12),
                };
                let visible = screen.intersect(&clip);
                if visible.is_empty() {
                    return call.set_return_u64(1);
                }
                visible
            };
            let callback = call.u64(2);
            if callback == 0 {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY);
            };
            let Ok(rect) = s.heaps.alloc(heap, 16, false) else {
                return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY);
            };
            let mut bytes = Vec::with_capacity(16);
            for value in [visible.left, visible.top, visible.right, visible.bottom] {
                bytes.extend(value.to_le_bytes());
            }
            if s.host.write(rect, &bytes).is_err() {
                let _ = s.heaps.free(heap, rect);
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            let result = super::window::call_guest(
                callback,
                &[0x10001, call.u64(0), rect as u64, call.u64(3)],
            );
            let _ = s.heaps.free(heap, rect);
            match result {
                Ok(value) => call.set_return_u64(u64::from(value != 0)),
                Err(code) => call.request_exit(code),
            }
        },
    );

    // BOOL RedrawWindow(HWND, const RECT *, HRGN, UINT flags): invalidates
    // (RDW_INVALIDATE) or validates (RDW_VALIDATE) the rectangle, or the
    // whole client area, and paints at once with RDW_UPDATENOW. Regions and
    // child windows (RDW_ALLCHILDREN) are not understood.
    let s = state.clone();
    registry.register(
        PAINT_INVALIDATE,
        Evidence::Documented,
        USER32,
        "RedrawWindow",
        4,
        move |call| {
            const RDW_INVALIDATE: u32 = 0x1;
            const RDW_ERASE: u32 = 0x4;
            const RDW_VALIDATE: u32 = 0x8;
            const RDW_UPDATENOW: u32 = 0x100;
            let (mut hwnd, rect_ptr, flags) = (call.u64(0), call.u64(1), call.u64(3) as u32);
            let rect = if rect_ptr == 0 {
                None
            } else {
                match read_rect(&s, rect_ptr) {
                    Some(r) => Some(r),
                    None => return fail(&s, call, 0, ERROR_NOACCESS),
                }
            };
            let known = {
                let ws = s.windows.lock().expect("windows mutex");
                if hwnd == 0 {
                    hwnd = ws.top_levels().first().copied().unwrap_or(0);
                }
                ws.window(hwnd).is_some()
            };
            if !known {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            s.message_signal.signal(|| {
                let mut ws = s.windows.lock().expect("windows mutex");
                if flags & RDW_INVALIDATE != 0 {
                    ws.invalidate(hwnd, rect, flags & RDW_ERASE != 0, true);
                } else if flags & RDW_VALIDATE != 0 {
                    ws.validate(hwnd, rect);
                }
            });
            if flags & RDW_UPDATENOW != 0 {
                let needs = {
                    let ws = s.windows.lock().expect("windows mutex");
                    ws.window(hwnd)
                        .is_some_and(|w| !w.update.is_empty() && ws.is_visible(hwnd))
                };
                if needs {
                    if let Err(code) = super::window::send_here(&s, hwnd, WM_PAINT, 0, 0) {
                        return call.request_exit(code);
                    }
                }
            }
            call.set_return_u64(1);
        },
    );

    // HPEN CreatePen(int iStyle, int cWidth, COLORREF): solid and null pens;
    // the dashed and dotted styles draw solid (not implemented).
    let s = state.clone();
    registry.register(
        GDI_PEN_CREATE,
        Evidence::Documented,
        GDI32,
        "CreatePen",
        3,
        move |call| {
            let (style, width, color) =
                (call.u64(0) as u32, call.u64(1) as i32, call.u64(2) as u32);
            let style = if (1..=PS_NULL).contains(&style) {
                style
            } else {
                PS_SOLID
            };
            let pen = Pen {
                style,
                width: width.max(1),
                color: color & 0x00FF_FFFF,
            };
            call.set_return_u64(insert_object(&s, Object::Pen(pen)));
        },
    );

    // HGDIOBJ SelectObject(HDC, HGDIOBJ): returns what was selected before.
    let s = state.clone();
    registry.register(
        GDI_OBJECT_SELECT,
        Evidence::Documented,
        GDI32,
        "SelectObject",
        2,
        move |call| {
            let (hdc, handle) = (call.u64(0), call.u64(1));
            let Some(object) = object_of(&s, handle) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            // A bitmap goes into a memory DC only, and the DC then draws in it.
            let size = s
                .gdi
                .lock()
                .expect("gdi mutex")
                .bitmaps
                .get(&handle)
                .map(|b| (b.width() as i32, b.height() as i32));
            let previous = update_dc(&s, hdc, |dc| {
                let slot = match object {
                    Object::Brush(_) | Object::PatternBrush => &mut dc.brush,
                    Object::Pen(_) => &mut dc.pen,
                    Object::Font => &mut dc.font,
                    Object::Bitmap if dc.memory => {
                        dc.clip = size.map_or(Rect::default(), |(w, h)| Rect::sized(w, h));
                        let before = std::mem::replace(
                            &mut dc.bitmap,
                            if handle == DEFAULT_BITMAP { 0 } else { handle },
                        );
                        return Some(if before == 0 { DEFAULT_BITMAP } else { before });
                    }
                    Object::Bitmap => return None, // a window's DC has no bitmap to swap
                    Object::Region => return None, // a region is not selected, it is clipped to
                };
                Some(std::mem::replace(slot, handle))
            })
            .flatten();
            match previous {
                Some(p) => call.set_return_u64(p),
                None => fail(&s, call, 0, ERROR_INVALID_HANDLE),
            }
        },
    );

    // COLORREF SetTextColor(HDC, COLORREF), SetBkColor(HDC, COLORREF);
    // int SetBkMode(HDC, int): each returns the previous setting.
    for (function, which) in [("SetTextColor", 0), ("SetBkColor", 1), ("SetBkMode", 2)] {
        let s = state.clone();
        registry.register(
            GDI_DC_STATE,
            Evidence::Documented,
            GDI32,
            function,
            2,
            move |call| {
                let (hdc, value) = (call.u64(0), call.u64(1) as u32);
                if which == 2 && value != TRANSPARENT && value != OPAQUE {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let previous = update_dc(&s, hdc, |dc| {
                    let slot = match which {
                        0 => &mut dc.text_color,
                        1 => &mut dc.bk_color,
                        _ => &mut dc.bk_mode,
                    };
                    let new = if which == 2 {
                        value
                    } else {
                        value & 0x00FF_FFFF
                    };
                    std::mem::replace(slot, new)
                });
                let failed = if which == 2 { 0 } else { CLR_INVALID };
                call.set_return_u64(previous.map_or(failed, u64::from));
            },
        );
    }

    // BOOL MoveToEx(HDC, int x, int y, LPPOINT lppt): the previous position
    // goes to lppt if given.
    let s = state.clone();
    registry.register(
        GDI_LINE,
        Evidence::Documented,
        GDI32,
        "MoveToEx",
        4,
        move |call| {
            let (hdc, x, y, out) = (
                call.u64(0),
                call.u64(1) as i32,
                call.u64(2) as i32,
                call.u64(3),
            );
            let Some((px, py)) =
                update_dc(&s, hdc, |dc| std::mem::replace(&mut dc.position, (x, y)))
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if out != 0 {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&px.to_le_bytes());
                b[4..].copy_from_slice(&py.to_le_bytes());
                if s.host.write(out as usize, &b).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            call.set_return_u64(1);
        },
    );

    // BOOL LineTo(HDC, int x, int y): from the current position up to, not
    // including, (x, y), which becomes the current position.
    let s = state.clone();
    registry.register(
        GDI_LINE,
        Evidence::Documented,
        GDI32,
        "LineTo",
        3,
        move |call| {
            let (hdc, x, y) = (call.u64(0), call.u64(1) as i32, call.u64(2) as i32);
            let Some(dc) = update_dc(&s, hdc, |dc| {
                let before = *dc;
                dc.position = (x, y);
                before
            }) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if let Some((pixel, width)) = pen_of(&s, &dc) {
                let (ox, oy) = dc.origin;
                let (x0, y0) = dc.position;
                let dash = super::brushes::dashes(pen_style(&s, &dc));
                draw(&s, &dc, |bm| {
                    if dash.is_empty() {
                        bm.line(x0 + ox, y0 + oy, x + ox, y + oy, &dc.clip, pixel, width)
                    } else {
                        bm.dashed_line(
                            (x0 + ox, y0 + oy),
                            (x + ox, y + oy),
                            &dc.clip,
                            pixel,
                            width,
                            dash,
                            &mut 0,
                        )
                    }
                });
            }
            call.set_return_u64(1);
        },
    );

    // BOOL Rectangle(HDC, int left, int top, int right, int bottom):
    // outlined with the pen, filled with the brush. The outline is inside
    // the rectangle, right and bottom exclusive; with a null pen the
    // filled area is one pixel smaller on the right and bottom (documented).
    let s = state.clone();
    registry.register(
        GDI_SHAPE,
        Evidence::Documented,
        GDI32,
        "Rectangle",
        5,
        move |call| {
            let hdc = call.u64(0);
            let r = Rect::new(
                call.u64(1) as i32,
                call.u64(2) as i32,
                call.u64(3) as i32,
                call.u64(4) as i32,
            );
            let Some(dc) = dc_of(&s, hdc) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let pen = pen_of(&s, &dc);
            let f =
                super::brushes::fill_of(&s, &dc, dc.brush).unwrap_or(super::brushes::Fill::Nothing);
            let r = r.offset(dc.origin.0, dc.origin.1);
            super::brushes::draw_shape(&s, &dc, &f, pen, |bm, inside, pen| match pen {
                None => {
                    if let Some(pixel) = inside {
                        let inner = Rect::new(r.left, r.top, r.right - 1, r.bottom - 1);
                        bm.fill(&inner, &dc.clip, pixel);
                    }
                }
                Some((edge_pixel, width)) => {
                    if let Some(pixel) = inside {
                        let inner = Rect::new(
                            r.left + width,
                            r.top + width,
                            r.right - width,
                            r.bottom - width,
                        );
                        bm.fill(&inner, &dc.clip, pixel);
                    }
                    for edge in [
                        Rect::new(r.left, r.top, r.right, r.top + width),
                        Rect::new(r.left, r.bottom - width, r.right, r.bottom),
                        Rect::new(r.left, r.top, r.left + width, r.bottom),
                        Rect::new(r.right - width, r.top, r.right, r.bottom),
                    ] {
                        bm.fill(&edge, &dc.clip, edge_pixel);
                    }
                }
            });
            call.set_return_u64(1);
        },
    );

    // BOOL Ellipse(HDC, left, top, right, bottom): inscribed in the
    // rectangle (right and bottom excluded), outlined with the pen and
    // filled with the brush, as Rectangle is.
    let s = state.clone();
    registry.register(
        GDI_SHAPE,
        Evidence::Documented,
        GDI32,
        "Ellipse",
        5,
        move |call| {
            let hdc = call.u64(0);
            let r = Rect::new(
                call.u64(1) as i32,
                call.u64(2) as i32,
                call.u64(3) as i32,
                call.u64(4) as i32,
            );
            let Some(dc) = dc_of(&s, hdc) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let pen = pen_of(&s, &dc);
            let f =
                super::brushes::fill_of(&s, &dc, dc.brush).unwrap_or(super::brushes::Fill::Nothing);
            let r = r.offset(dc.origin.0, dc.origin.1);
            super::brushes::draw_shape(&s, &dc, &f, pen, |bm, inside, pen| {
                bm.ellipse(&r, &dc.clip, inside, pen)
            });
            call.set_return_u64(1);
        },
    );

    // HDC CreateCompatibleDC(HDC): a memory DC, with nothing selected to
    // draw on (the default bitmap holds nothing), until SelectObject puts a
    // bitmap in it. The DC it is compatible with may be NULL (the screen).
    let s = state.clone();
    registry.register(
        GDI_BITMAP,
        Evidence::Documented,
        GDI32,
        "CreateCompatibleDC",
        1,
        move |call| {
            let hdc = call.u64(0);
            if hdc != 0 && dc_of(&s, hdc).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            call.set_return_u64(open_memory_dc(&s));
        },
    );

    // HBITMAP CreateCompatibleBitmap(HDC, int width, int height): black
    // (the contents are unspecified in Windows), 32 bits a pixel. Zero or
    // negative sizes, and sizes beyond 16,384, fail.
    let s = state.clone();
    registry.register(
        GDI_BITMAP,
        Evidence::Inferred,
        GDI32,
        "CreateCompatibleBitmap",
        3,
        move |call| {
            let (hdc, w, h) = (call.u64(0), call.u64(1) as i32, call.u64(2) as i32);
            if dc_of(&s, hdc).is_none() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            if !(1..=16_384).contains(&w)
                || !(1..=16_384).contains(&h)
                || w as u64 * h as u64 > MAX_BITMAP_PIXELS
            {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let handle = insert_object(&s, Object::Bitmap);
            s.gdi
                .lock()
                .expect("gdi mutex")
                .bitmaps
                .insert(handle, Bitmap::new(w as u32, h as u32, UNPAINTED));
            call.set_return_u64(handle);
        },
    );

    // HBITMAP LoadBitmapA/W(HINSTANCE, LPCSTR); HANDLE LoadImageA/W(HINSTANCE,
    // LPCSTR, UINT type, int cx, int cy, UINT flags): a bitmap resource of
    // the module (a NULL instance is the program), decoded from its DIB. The
    // image is loaded at its own size (cx and cy are ignored) and in color
    // (LR_MONOCHROME is ignored). LoadImage of icons and cursors is not
    // implemented: NULL and ERROR_RESOURCE_NAME_NOT_FOUND.
    for (function, wide, image) in [
        ("LoadBitmapA", false, false),
        ("LoadBitmapW", true, false),
        ("LoadImageA", false, true),
        ("LoadImageW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            GDI_BITMAP,
            Evidence::Documented,
            USER32,
            function,
            if image { 6 } else { 2 },
            move |call| {
                const IMAGE_BITMAP: u64 = 0;
                if image && call.u64(2) != IMAGE_BITMAP {
                    return fail(&s, call, 0, ERROR_RESOURCE_NAME_NOT_FOUND);
                }
                let Some(name) = super::resource::id(&s, wide, call.u64(1)) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let data = {
                    let modules = s.modules.lock().expect("modules mutex");
                    let module = if call.u64(0) == 0 {
                        modules.first()
                    } else {
                        modules.iter().find(|m| m.base == call.u64(0))
                    };
                    let Some(module) = module else {
                        return fail(&s, call, 0, ERROR_MOD_NOT_FOUND);
                    };
                    match super::resource::find(module, &tequila_pe::ResourceId::Id(2), &name, 0) {
                        Ok(entry) if entry.size <= 128 << 20 => {
                            (module.base + u64::from(entry.data_rva), entry.size as usize)
                        }
                        Ok(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
                        Err(code) => return fail(&s, call, 0, code),
                    }
                };
                let Some(bytes) = super::window::read_bytes(&s, data.0, data.1) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                let Some(bitmap) = Bitmap::from_dib(&bytes) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let handle = insert_object(&s, Object::Bitmap);
                s.gdi
                    .lock()
                    .expect("gdi mutex")
                    .bitmaps
                    .insert(handle, bitmap);
                call.set_return_u64(handle);
            },
        );
    }

    // BOOL SetViewportOrgEx(HDC, x, y, POINT *previous); BOOL
    // OffsetWindowOrgEx(HDC, dx, dy, POINT *previous): move where logical
    // (0, 0) is drawn. `previous` gets the old origin, if it is not NULL.
    for (function, viewport) in [("SetViewportOrgEx", true), ("OffsetWindowOrgEx", false)] {
        let s = state.clone();
        registry.register(
            GDI_DC_STATE,
            Evidence::Documented,
            GDI32,
            function,
            4,
            move |call| {
                let (hdc, x, y, out) = (
                    call.u64(0),
                    call.u64(1) as i32,
                    call.u64(2) as i32,
                    call.u64(3),
                );
                let before = update_dc(&s, hdc, |dc| {
                    let (old, shift) = if viewport {
                        let old = dc.viewport;
                        dc.viewport = (x, y);
                        (old, (x - old.0, y - old.1))
                    } else {
                        let old = dc.window_org;
                        dc.window_org = (old.0 + x, old.1 + y);
                        (old, (-x, -y))
                    };
                    dc.origin = (dc.origin.0 + shift.0, dc.origin.1 + shift.1);
                    old
                });
                let Some(old) = before else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                if out != 0 {
                    let mut b = [0u8; 8];
                    b[..4].copy_from_slice(&old.0.to_le_bytes());
                    b[4..].copy_from_slice(&old.1.to_le_bytes());
                    if s.host.write(out as usize, &b).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                }
                call.set_return_u64(1);
            },
        );
    }

    // int MapWindowPoints(HWND from, HWND to, POINT *points, UINT count): a
    // NULL window is the screen. Returns the shift as (dy << 16) | dx.
    let s = state.clone();
    registry.register(
        GDI_SHAPE,
        Evidence::Documented,
        USER32,
        "MapWindowPoints",
        4,
        move |call| {
            let (from, to, ptr, count) =
                (call.u64(0), call.u64(1), call.u64(2), call.u64(3) as usize);
            let origin = |hwnd: u64| {
                if hwnd == 0 {
                    Some((0, 0))
                } else {
                    s.windows.lock().expect("windows mutex").client_origin(hwnd)
                }
            };
            let (Some(a), Some(b)) = (origin(from), origin(to)) else {
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            };
            let (dx, dy) = (a.0 - b.0, a.1 - b.1);
            for i in 0..count.min(4096) {
                let at = ptr + i as u64 * 8;
                let Some((x, y)) = super::input::read_point(&s, at) else {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                };
                if !super::input::write_point(&s, at, (x + dx, y + dy)) {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            call.set_return_u64((((dy as u32) << 16) | (dx as u32 & 0xFFFF)) as u64);
        },
    );

    // BOOL DeleteDC(HDC): a memory DC goes (the bitmap selected into it is
    // not deleted); a DC from GetDC does not (ReleaseDC does that).
    let s = state.clone();
    registry.register(
        GDI_BITMAP,
        Evidence::Documented,
        GDI32,
        "DeleteDC",
        1,
        move |call| {
            let hdc = call.u64(0);
            let mut gdi = s.gdi.lock().expect("gdi mutex");
            let memory = gdi.dcs.get(&hdc).is_some_and(|dc| dc.memory);
            if memory {
                gdi.dcs.remove(&hdc);
            }
            drop(gdi);
            if memory {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
        },
    );

    // BOOL BitBlt(HDC dest, x, y, w, h, HDC src, xSrc, ySrc, DWORD rop)
    // BOOL PatBlt(HDC, x, y, w, h, DWORD rop): the raster operations
    // `tequila_gdi::Rop` does, of which SRCCOPY is the one programs use;
    // anything else is ERROR_NOT_SUPPORTED. A pattern operation uses the
    // destination DC's brush.
    for (function, arity) in [("BitBlt", 9), ("PatBlt", 6)] {
        let s = state.clone();
        registry.register(
            GDI_BLIT,
            Evidence::Documented,
            GDI32,
            function,
            arity,
            move |call| {
                let bitblt = function == "BitBlt";
                let (hdc, x, y, w, h) = (
                    call.u64(0),
                    call.u64(1) as i32,
                    call.u64(2) as i32,
                    call.u64(3) as i32,
                    call.u64(4) as i32,
                );
                let rop = call.u64(if bitblt { 8 } else { 5 }) as u32;
                let Some(dest) = dc_of(&s, hdc) else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(rop) = Rop::from_code(rop) else {
                    return fail(&s, call, 0, ERROR_NOT_SUPPORTED);
                };
                if !bitblt && rop.uses_source() {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                if w <= 0 || h <= 0 {
                    return call.set_return_u64(1); // nothing to copy
                }
                // What is copied from, read first (it may be what is written to).
                let timing = super::state::render_timing_enabled();
                let blit_started = timing.then(Instant::now);
                // A compatible memory DC has its own bitmap, so a window
                // BitBlt can read it directly while drawing into the window
                // surface. The snapshot fallback below copies the whole
                // source bitmap on every call; for full-screen buffers that
                // is a redundant 30 MB copy before the actual blit. DIBs are
                // excluded because guest writes to their backing memory must
                // first be synchronized into the cached bitmap. Try-locking
                // both stores avoids introducing a cross-store lock-order
                // deadlock; contention simply uses the established path.
                if bitblt && rop.uses_source() && !dest.memory && !dest.has_region {
                    if let Some(src_dc) = dc_of(&s, call.u64(5)) {
                        if src_dc.memory && src_dc.bitmap != DEFAULT_BITMAP {
                            // RootsMagic's GDI full-frame copy uses a
                            // top-level 32-bit DIB as its memory-DC source.
                            // Decode that DIB straight into the destination
                            // surface instead of allocating and normalizing a
                            // temporary 30 MB Bitmap, then copying it again.
                            // Restrict this to a full, un-clipped SRCCOPY so
                            // every other DIB operation keeps the established
                            // general path below.
                            if rop == Rop::SrcCopy {
                                let dib = s
                                    .gdi
                                    .try_lock()
                                    .ok()
                                    .and_then(|gdi| gdi.dibs.get(&src_dc.bitmap).cloned());
                                if let Some(dib) = dib {
                                    let source_x = call.u64(6) as i32 + src_dc.origin.0;
                                    let source_y = call.u64(7) as i32 + src_dc.origin.1;
                                    let left = x + dest.origin.0;
                                    let top = y + dest.origin.1;
                                    let width = dib.info.width;
                                    let height = dib.info.height;
                                    let full_dib_copy = dib.info.bits == 32
                                        && dib.info.compression == 0
                                        && dib.info.stride() == width as usize * 4
                                        && source_x == 0
                                        && source_y == 0
                                        && left == 0
                                        && top == 0
                                        && w == width as i32
                                        && h == height as i32
                                        && dest.clip.left == 0
                                        && dest.clip.top == 0
                                        && dest.clip.right == width as i32
                                        && dest.clip.bottom == height as i32;
                                    if full_dib_copy {
                                        let no_overlays = !super::winbars::has_present_overlay(
                                            &s, dest.top,
                                        ) && !super::menu_ui::has_present_overlay(&s, dest.top);
                                        if let Ok(mut surfaces) = s.surfaces.try_lock() {
                                            if let Some(surface) = surfaces.get_mut(&dest.top) {
                                                if surface.bitmap.width() == width
                                                    && surface.bitmap.height() == height
                                                {
                                                    let raw = surface
                                                        .bitmap
                                                        .pixels_as_bytes_mut();
                                                    let read_started = timing.then(Instant::now);
                                                    let read_ok = super::window::read_bytes_into(
                                                        &s,
                                                        dib.pointer,
                                                        raw,
                                                    );
                                                    let read_us = read_started
                                                        .map(|started| started.elapsed().as_micros());
                                                    if read_ok {
                                                        let normalize_started = timing.then(Instant::now);
                                                        surface.bitmap
                                                            .normalize_32bpp_dib_in_place(
                                                                dib.info.top_down,
                                                            );
                                                        let normalize_us = normalize_started
                                                            .map(|started| started.elapsed().as_micros());
                                                        let hash_started = timing.then(Instant::now);
                                                        let hash_hint = no_overlays
                                                            .then(|| {
                                                                surface.bitmap.presentation_hash()
                                                            });
                                                        let hash_us = hash_started
                                                            .map(|started| started.elapsed().as_micros());
                                                        let unchanged = hash_hint.is_some_and(
                                                            |hash| {
                                                                surface.last_presented_hash
                                                                    == Some(hash)
                                                            },
                                                        );
                                                        if unchanged {
                                                            surface.skip_next_present = true;
                                                            surface.presentation_hash_hint = None;
                                                        } else {
                                                            surface.mark_dirty();
                                                            surface.presentation_hash_hint =
                                                                hash_hint;
                                                        }
                                                        if let Some(started) = blit_started {
                                                            let elapsed_us =
                                                                started.elapsed().as_micros();
                                                            if elapsed_us >= 2_000 {
                                                                eprintln!(
                                                                    "RENDER-BITBLT-DIB-DIRECT size={}x{} elapsed_us={elapsed_us} unchanged={unchanged}",
                                                                    w, h,
                                                                );
                                                                eprintln!(
                                                                    "RENDER-DIB-STAGES size={}x{} read_us={} normalize_us={} hash_us={} total_us={elapsed_us}",
                                                                    w,
                                                                    h,
                                                                    read_us.unwrap_or_default(),
                                                                    normalize_us.unwrap_or_default(),
                                                                    hash_us.unwrap_or_default(),
                                                                );
                                                            }
                                                        }
                                                        return call.set_return_u64(1);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let direct_blit = if let Ok(gdi) = s.gdi.try_lock() {
                                if gdi.dibs.contains_key(&src_dc.bitmap) {
                                    false
                                } else if let (Some(source), Ok(mut surfaces)) = (
                                    gdi.bitmaps.get(&src_dc.bitmap),
                                    s.surfaces.try_lock(),
                                ) {
                                    if let Some(surface) = surfaces.get_mut(&dest.top) {
                                        let target = Rect::new(x, y, x + w, y + h)
                                            .offset(dest.origin.0, dest.origin.1);
                                        let from = (
                                            call.u64(6) as i32 + src_dc.origin.0,
                                            call.u64(7) as i32 + src_dc.origin.1,
                                        );
                                        let pattern = brush_color(&s, dest.brush)
                                            .flatten()
                                            .map_or(0, pixel_of);
                                        surface.bitmap.blit(
                                            &target,
                                            &dest.clip,
                                            source,
                                            from,
                                            rop,
                                            pattern,
                                        );
                                        surface.mark_dirty();
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            if direct_blit {
                                if let Some(started) = blit_started {
                                    let total_us = started.elapsed().as_micros();
                                    if total_us >= 2_000 {
                                        eprintln!(
                                            "RENDER-BITBLT-DIRECT size={}x{} elapsed_us={total_us}",
                                            w, h
                                        );
                                    }
                                }
                                return call.set_return_u64(1);
                            }
                        }
                    }
                }
                let source = if bitblt && rop.uses_source() {
                    let Some(src_dc) = dc_of(&s, call.u64(5)) else {
                        return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                    };
                    let (sx, sy) = (
                        call.u64(6) as i32 + src_dc.origin.0,
                        call.u64(7) as i32 + src_dc.origin.1,
                    );
                    snapshot(&s, &src_dc)
                        .map(|b| (b, (sx, sy), src_dc.hwnd, src_dc.memory, src_dc.bitmap))
                } else {
                    Some((Bitmap::new(1, 1, 0), (0, 0), 0, false, 0))
                };
                let snapshot_us = blit_started.map_or(0, |started| started.elapsed().as_micros());
                let Some((source, from, source_hwnd, source_memory, source_bitmap)) = source else {
                    return call.set_return_u64(1); // drawing from nothing: nothing is drawn
                };
                static RM12_BITBLT_SAMPLES: AtomicUsize = AtomicUsize::new(0);
                let bitblt_sample = RM12_BITBLT_SAMPLES.fetch_add(1, Ordering::Relaxed);
                let trace_enabled = std::env::var_os("TEQUILA_RM12_BITMAP_TRACE").is_some();
                // Was capped at the first 48 calls total, which ordinary
                // window-chrome/startup BitBlt traffic exhausts long before
                // a dialog opened later in the session (e.g. Edit Person)
                // triggers even one -- raised so a live capture can see
                // that dialog's own blits, not just whatever blitted first.
                if trace_enabled && bitblt_sample < 20_000 {
                    eprintln!(
                        "RM12-BITBLT-CALL sample={bitblt_sample} src_hwnd={source_hwnd:#x} dst_hwnd={:#x} src=({}, {}) dst=({}, {}) size={}x{} bitmap={}x{}",
                        dest.hwnd, from.0, from.1, x, y, w, h, source.width(), source.height()
                    );
                }
                let trace_rm12 = trace_enabled
                    && (30..32).contains(&bitblt_sample)
                    && source.width() >= 1000
                    && source.height() >= 1000;
                if trace_rm12 {
                    dump_rm12_bitmap("bitblt-source", &source);
                }
                let target = Rect::new(x, y, x + w, y + h).offset(dest.origin.0, dest.origin.1);
                // A brush with a pattern combines its own pixel at each place.
                if let Some(super::brushes::Fill::Pattern { image, background }) =
                    super::brushes::fill_of(&s, &dest, dest.brush)
                {
                    if !bitblt || !rop.uses_source() {
                        let origin = (
                            dest.origin.0 + dest.brush_org.0,
                            dest.origin.1 + dest.brush_org.1,
                        );
                        let (iw, ih) = (image.width() as i32, image.height() as i32);
                        draw(&s, &dest, |bm| {
                            for py in
                                target.top.max(dest.clip.top)..target.bottom.min(dest.clip.bottom)
                            {
                                for px in target.left.max(dest.clip.left)
                                    ..target.right.min(dest.clip.right)
                                {
                                    let p = image
                                        .pixel(
                                            (px - origin.0).rem_euclid(iw),
                                            (py - origin.1).rem_euclid(ih),
                                        )
                                        .unwrap_or(0);
                                    let shown = if p >> 24 == 0 { background } else { Some(p) };
                                    let dst = bm.pixel(px, py).unwrap_or(0);
                                    bm.set_pixel(
                                        px,
                                        py,
                                        &dest.clip,
                                        rop.apply(dst, 0, shown.unwrap_or(dst)),
                                    );
                                }
                            }
                        });
                        return call.set_return_u64(1);
                    }
                }
                let pattern = brush_color(&s, dest.brush).flatten().map_or(0, pixel_of);
                draw(&s, &dest, |bm| {
                    bm.blit(&target, &dest.clip, &source, from, rop, pattern)
                });
                if trace_rm12 {
                    if let Some(bitmap) = snapshot(&s, &dest) {
                        dump_rm12_bitmap("bitblt-dest", &bitmap);
                    }
                }
                if let Some(started) = blit_started {
                    let total_us = started.elapsed().as_micros();
                    if total_us >= 2_000 {
                        eprintln!(
                            "RENDER-BITBLT size={}x{} src={}x{} snapshot_us={snapshot_us} draw_us={} src_hwnd={source_hwnd:#x} dst_hwnd={:#x} src_memory={source_memory} src_bitmap={source_bitmap:#x} dst_memory={} dst_region={}",
                            w,
                            h,
                            source.width(),
                            source.height(),
                            total_us.saturating_sub(snapshot_us),
                            dest.hwnd,
                            dest.memory,
                            dest.has_region
                        );
                    }
                }
                call.set_return_u64(1);
            },
        );
    }

    // COLORREF SetPixel(HDC, int, int, COLORREF): the color set, or -1
    // outside the clip; COLORREF GetPixel(HDC, int, int): CLR_INVALID
    // outside it.
    for (function, set) in [("SetPixel", true), ("GetPixel", false)] {
        let s = state.clone();
        let arity = if set { 4 } else { 3 };
        registry.register(
            GDI_PIXEL,
            Evidence::Documented,
            GDI32,
            function,
            arity,
            move |call| {
                let (hdc, x, y) = (call.u64(0), call.u64(1) as i32, call.u64(2) as i32);
                let Some(dc) = dc_of(&s, hdc) else {
                    return call.set_return_u64(CLR_INVALID);
                };
                let (sx, sy) = (x + dc.origin.0, y + dc.origin.1);
                if !dc.clip.contains(&Rect::new(sx, sy, sx + 1, sy + 1)) {
                    return call.set_return_u64(CLR_INVALID);
                }
                let mut result = CLR_INVALID;
                draw(&s, &dc, |bm| {
                    if set {
                        let color = call.u64(3) as u32 & 0x00FF_FFFF;
                        bm.set_pixel(sx, sy, &dc.clip, pixel_of(color));
                        result = u64::from(color);
                    } else if let Some(p) = bm.pixel(sx, sy) {
                        // 0xAARRGGBB back to COLORREF 0x00BBGGRR.
                        result = u64::from(((p >> 16) & 0xFF) | (p & 0xFF00) | ((p & 0xFF) << 16));
                    }
                });
                call.set_return_u64(result);
            },
        );
    }
}
