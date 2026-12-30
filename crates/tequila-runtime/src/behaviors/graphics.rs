//! A small guest COM surface that lets applications complete the Direct2D
//! and DirectWrite factory setup path and draws supported text on software
//! surfaces.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tequila_abi::{ImportCall, ImportEntry};
use tequila_host::{Host, Protection};
use tequila_memory::PAGE_SIZE;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DXGI_ERROR_UNSUPPORTED: u64 = 0x887A_0004;
const PAGE_COUNT: usize = 1536;
const FACTORY_OBJECT: usize = 0x100;
const TARGET_OBJECT: usize = 0x120;
const DC_TARGET_OBJECT: usize = 0x1a0;
const RESOURCE_OBJECT: usize = 0x130;
const WRITE_FACTORY_OBJECT: usize = 0x140;
const FALLBACK_BUILDER_OBJECT: usize = 0x150;
const FONT_COLLECTION_OBJECT: usize = 0x160;
const FONT_FAMILY_OBJECT: usize = 0x170;
// Keep the IDWriteFont object away from the adjacent FONT_FACE_OBJECT; the
// object stores its weight/stretch/style after the vtable pointer.
const FONT_OBJECT: usize = 0x4F00;
const FONT_FACE_OBJECT: usize = 0x190;
const FONT_NAMES_OBJECT: usize = 0x1C0;
const FONT_FILE_OBJECT: usize = 0x1D0;
const FONT_FILE_LOADER_OBJECT: usize = 0x1E0;
const FONT_FILE_STREAM_OBJECT: usize = 0x1F0;
const FACTORY_VTABLE: usize = 0x200;
const TARGET_VTABLE: usize = 0x300;
const DC_TARGET_VTABLE: usize = 0xa00;
const RESOURCE_VTABLE: usize = 0x500;
const WRITE_FACTORY_VTABLE: usize = 0x600;
const FALLBACK_BUILDER_VTABLE: usize = 0x700;
const FONT_COLLECTION_VTABLE: usize = 0x800;
const FONT_FAMILY_VTABLE: usize = 0x900;
const BRUSHES_OFFSET: usize = 0xB00;
const D2D_BITMAP_VTABLE: usize = 0x1400;
const D2D_BITMAP_OBJECTS_OFFSET: usize = 0x2000;
const FONT_VARIANTS_OFFSET: usize = 0x5000;
const FONT_VARIANT_CAPACITY: usize = 64;
const FONT_VTABLE: usize = 0xA80;
const FONT_FACE_VTABLE: usize = 0xC00;
const GLYPH_ANALYSIS_VTABLE: usize = 0xE00;
const FONT_NAMES_VTABLE: usize = 0xF00;
const FONT_FILE_VTABLE: usize = 0xF50;
const FONT_FILE_LOADER_VTABLE: usize = 0xF90;
const FONT_FILE_STREAM_VTABLE: usize = 0xFC0;
const IID_IDWRITE_FONT: [u8; 16] = [
    0x96, 0x66, 0xd1, 0xac, 0x14, 0x8c, 0x5d, 0x4f, 0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x38,
];
// IDWriteTextLayout extends IDWriteTextFormat beyond the generic resource
// methods. Keep its full vtable in its own allocation: RESOURCE_VTABLE is
// adjacent to WRITE_FACTORY_VTABLE, so indexing a short shared table at
// IDWriteTextLayout::GetMetrics (slot 60) otherwise dispatches into the
// factory's unrelated slot 28.
const TEXT_LAYOUT_VTABLE: usize = 0x1F0000;
const GLYPH_ANALYSIS_OFFSET: usize = 0x100000;
/// Scratch space for `IDWriteGeometrySink::AddLines`' point array: well
/// clear of `GLYPH_ANALYSIS_OFFSET`'s own 0x40000-byte span and still inside
/// the 2MB region `guest_objects` commits. Reused for every
/// `GetGlyphRunOutline` call; never freed, since it is only ever written
/// into and immediately read back by the guest within the same call.
const GEOMETRY_SINK_SCRATCH_OFFSET: usize = 0x180000;
const GLYPH_ANALYSIS_CAPACITY: usize = 16_384;
const FONT_FILE_DATA_OFFSET: usize = 0x40000;
// 256 32-byte format objects fit in the gap before text-layout objects. The
// handler interns identical formats, so redraws do not consume this pool.
const TEXT_FORMATS_OFFSET: usize = 0x10000;
const TEXT_FORMAT_CAPACITY: usize = 256;
// Place layouts after the existing 2 MiB graphics arena so they cannot overlap
// the font file data, glyph analysis, or geometry-sink scratch.
const TEXT_LAYOUTS_OFFSET: usize = 0x200000;
// Each interned layout gets one 4 KiB slot, enough for metadata and up to
// 2,000 UTF-16 code units.
const TEXT_LAYOUT_CAPACITY: usize = 1024;
const CODE_OFFSET: usize = PAGE_SIZE;

#[derive(Clone, Debug)]
pub(crate) struct GlyphAnalysis {
    glyph_run: GlyphRunData,
    pixels_per_dip: f32,
    baseline_x: f32,
    baseline_y: f32,
}

/// Content that determines the glyph analysis bitmap. Floats are keyed by
/// their exact bit patterns so identical redraws share a stable COM object.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct GlyphAnalysisKey {
    em_size: u32,
    glyphs: Vec<u16>,
    advances: Vec<u32>,
    offsets: Vec<(u32, u32)>,
    pixels_per_dip: u32,
    baseline_x: u32,
    baseline_y: u32,
}

#[derive(Clone)]
pub(crate) struct D2dBitmap {
    width: u32,
    height: u32,
    dpi_x: f32,
    dpi_y: f32,
    pixel_format: u32,
    alpha_mode: u32,
    pixels: Vec<u32>,
    /// COM reference count, starting at 1 for the reference `CreateBitmap`
    /// returned. `AddRef`/`Release` keep this real so a long session frees
    /// the fixed-size object slot (see `D2D_BITMAP_OBJECTS_OFFSET`) instead
    /// of permanently exhausting it after 128 bitmaps have ever been
    /// created, the same way `D3d9Resource::refcount` does for D3D9.
    refcount: u32,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct TextLayoutKey {
    format: usize,
    max_width: u32,
    max_height: u32,
    text: Vec<u8>,
    gdi_compatible: bool,
    pixels_per_dip: u32,
    use_gdi_natural: u64,
    transform: u64,
}

#[derive(Clone, Copy)]
struct GuestObjects {
    factory: usize,
    write_factory: usize,
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "GRAPHICS.D3D9.CREATE",
        Evidence::Documented,
        &["d3d9.dll"],
        "Direct3DCreate9",
        1,
        {
            let s = state.clone();
            move |call| {
                // RootsMagic requests its D3D9 interface with the SDK marker
                // in the high bit (0x80000020), as well as the standard 32.
                if !matches!(call.u64(0), 32 | 0x8000_0020) {
                    return call.set_return_u64(0);
                }
                call.set_return_u64(d3d9_factory(&s).unwrap_or(0) as u64);
            }
        },
    );
    let state_for_factory = state.clone();
    registry.register(
        "GRAPHICS.D2D.FACTORY",
        Evidence::Inferred,
        &["d2d1.dll"],
        "D2D1CreateFactory",
        4,
        move |call| {
            let output = call.u64(3) as usize;
            if output != 0 {
                let _ = state_for_factory.host.write(output, &0u64.to_le_bytes());
            }
            let objects = match guest_objects(&state_for_factory) {
                Some(objects) => objects,
                None => return call.set_return_u64(0x8007_000E),
            };
            let iid_ptr = call.u64(1) as usize;
            let mut iid = [0u8; 16];
            if output == 0
                || iid_ptr == 0
                || state_for_factory.host.read(iid_ptr, &mut iid).is_err()
                || iid != D2D_FACTORY_IID
            {
                return call.set_return_u64(0x8007_0057);
            }
            let _ = state_for_factory
                .host
                .write(output, &(objects.factory as u64).to_le_bytes());
            call.set_return_u64(0);
        },
    );

    let state_for_write = state.clone();
    registry.register(
        "GRAPHICS.DWRITE.FACTORY",
        Evidence::Inferred,
        &["dwrite.dll"],
        "DWriteCreateFactory",
        3,
        move |call| {
            let output = call.u64(2) as usize;
            if output != 0 {
                let _ = state_for_write.host.write(output, &0u64.to_le_bytes());
            }
            let Some(objects) = guest_objects(&state_for_write) else {
                return call.set_return_u64(0x8007_000E);
            };
            if output == 0 {
                return call.set_return_u64(0x8007_0057);
            }
            let _ = state_for_write
                .host
                .write(output, &(objects.write_factory as u64).to_le_bytes());
            call.set_return_u64(0);
        },
    );

    // `dxgi.dll`/`d3d10.dll`/`d3d10_1.dll`/`d3d11.dll` report as present
    // (matching real Windows, where the D3D10/D3D11 runtime DLLs ship with
    // the OS itself and are always loadable even on D3D10-incapable
    // hardware) but every device/factory entry point fails with
    // `DXGI_ERROR_UNSUPPORTED`, matching what real hardware without
    // driver-level D3D10/D3D11 support reports. Making these DLLs
    // unloadable instead (tried live against RootsMagic 12) does not help:
    // RootsMagic's secondary-window (Edit Person) D3D context setup has no
    // D3D9 fallback either way, and an absent DLL just produces an even
    // less specific "cannot determine D3D support level" failure instead
    // of "cannot create Direct3D device" — getting that window to render
    // needs a real (if minimal) D3D10 device, not a different flavor of
    // "D3D10 isn't there."
    for (name, argc, output) in [
        ("CreateDXGIFactory", 2, 1),
        ("CreateDXGIFactory1", 2, 1),
        ("CreateDXGIFactory2", 3, 2),
    ] {
        register_failure(
            registry,
            state,
            "dxgi.dll",
            name,
            argc,
            1 << output,
            DXGI_ERROR_UNSUPPORTED,
        );
    }
    for (name, argc, outputs) in [
        ("D3D10CreateDeviceAndSwapChain", 8, (1 << 6) | (1 << 7)),
        ("D3D10CreateDeviceAndSwapChain1", 9, (1 << 7) | (1 << 8)),
    ] {
        register_failure(
            registry,
            state,
            if name.ends_with('1') {
                "d3d10_1.dll"
            } else {
                "d3d10.dll"
            },
            name,
            argc,
            outputs,
            DXGI_ERROR_UNSUPPORTED,
        );
    }
    let s = state.clone();
    registry.register(
        "GRAPHICS.D3D11.CREATE",
        Evidence::Inferred,
        &["d3d11.dll"],
        "D3D11CreateDevice",
        10,
        move |call| d3d11_create_device(&s, call),
    );
    // D3D11CreateDevice is observed from d3d11.dll and returns the software
    // ID3D11Device/immediate-context pair implemented below. D3D10CreateDevice
    // and Device1 remain minimal capability-probe shims; their successful
    // return must not be mistaken for a usable D3D10 rendering device.
    let s = state.clone();
    registry.register(
        "GRAPHICS.D3D10.CREATE",
        Evidence::Inferred,
        &["d3d10.dll"],
        "D3D10CreateDevice",
        6,
        move |call| {
            let output = call.u64(5) as usize;
            d3d10_create_device(&s, output, call);
        },
    );
    let s = state.clone();
    registry.register(
        "GRAPHICS.D3D10.CREATE",
        Evidence::Inferred,
        &["d3d10_1.dll"],
        "D3D10CreateDevice1",
        7,
        move |call| {
            let output = call.u64(6) as usize;
            d3d10_create_device(&s, output, call);
        },
    );

    let s = state.clone();
    registry.register(
        "GRAPHICS.FONT.SUBSET",
        Evidence::Inferred,
        &["fontsub.dll"],
        "CreateFontPackage",
        17,
        move |call| {
            for (index, width) in [(2usize, 8usize), (3, 4), (4, 4)] {
                let output = call.u64(index) as usize;
                if output != 0 {
                    let zero = [0u8; 8];
                    let _ = s.host.write(output, &zero[..width]);
                }
            }
            // A nonzero FontSub status reports that font subsetting is not
            // available; the caller can continue with its original font.
            call.set_return_u64(1);
        },
    );

    super::opengl::register(registry, state);
}

/// Build the guest IDirect3D9 factory used by RootsMagic's renderer.
fn d3d9_factory<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>) -> Option<usize> {
    let mut stored = state.d3d9_object.lock().ok()?;
    if let Some(object) = *stored {
        return Some(object);
    }
    let reservation = state.space.reserve(None, PAGE_SIZE * 2).ok()?;
    let base = reservation.base;
    if state
        .space
        .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }

    let object = base + 0x100;
    let vtable = base + 0x200;
    let mut code = vec![0x31, 0xc0, 0xc3]; // xor eax,eax; ret (S_OK)
    let mut methods = vec![base + PAGE_SIZE; 17];
    let query = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(2) as usize;
            if output == 0
                || state
                    .host
                    .write(output, &(object as u64).to_le_bytes())
                    .is_err()
            {
                call.set_return_u64(0x8000_4002); // E_NOINTERFACE
            } else {
                call.set_return_u64(0);
            }
        }
    });
    let count = d3d9_entry(state, base, &mut code, 1, |call| call.set_return_u64(1));
    let display_mode = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(2) as usize;
            // D3DDISPLAYMODE: width, height, refresh rate, D3DFORMAT. The
            // real screen size, not a hardcoded 1920x1080 — RootsMagic 12
            // sizes its own main window off this call rather than
            // `GetSystemMetrics` (which already reports the real size
            // correctly), so a hardcoded value here left the window
            // itself, not just its DPI/text scaling, stuck at 1920-wide
            // on any real screen bigger than that — confirmed live
            // against a 3840x2400 panel.
            let (width, height) = state.display.screen_size();
            let mut mode = [0u8; 16];
            mode[0..4].copy_from_slice(&width.to_le_bytes());
            mode[4..8].copy_from_slice(&height.to_le_bytes());
            mode[8..12].copy_from_slice(&60u32.to_le_bytes());
            mode[12..16].copy_from_slice(&22u32.to_le_bytes()); // X8R8G8B8
            if output == 0 || state.host.write(output, &mode).is_err() {
                call.set_return_u64(0x8007_0057); // E_INVALIDARG
            } else {
                call.set_return_u64(0);
            }
        }
    });
    let check_device_type = d3d9_entry(state, base, &mut code, 6, |call| {
        // Tequila's software D3D9 device is windowed and supports the
        // X8R8G8B8/A8R8G8B8 display formats RootsMagic probes here.
        call.set_return_u64(0);
    });
    let check_device_format = d3d9_entry(state, base, &mut code, 7, |call| call.set_return_u64(0));
    let create_device = d3d9_entry(state, base, &mut code, 7, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else {
                call.set_return_u64(0x8000_4005);
                return;
            };
            let output = call.u64(6) as usize;
            // hFocusWindow is often NULL; FireMonkey instead sets the real
            // window in D3DPRESENT_PARAMETERS::hDeviceWindow (offset 32 on
            // x64, after the 7 leading DWORD fields plus their padding).
            let mut hwnd = call.u64(3);
            if hwnd == 0 {
                let params = call.u64(5) as usize;
                let mut bytes = [0u8; 8];
                if params != 0 && state.host.read(params + 32, &mut bytes).is_ok() {
                    hwnd = u64::from_le_bytes(bytes);
                }
            }
            let Some(device) = d3d9_device(&state, hwnd) else {
                if output != 0 {
                    let _ = state.host.write(output, &0u64.to_le_bytes());
                }
                call.set_return_u64(0x8007_000e); // E_OUTOFMEMORY
                return;
            };
            let (bb_width, bb_height) = real_backbuffer_size(&state, hwnd);
            {
                let mut render = state.d3d9_render.lock().expect("d3d9 render mutex");
                let entry = render.entry(device).or_default();
                entry.hwnd = Some(hwnd);
                entry.viewport = Some((0, 0, bb_width, bb_height));
            }
            if output == 0
                || state
                    .host
                    .write(output, &(device as u64).to_le_bytes())
                    .is_err()
            {
                call.set_return_u64(0x8007_0057); // E_INVALIDARG
            } else {
                call.set_return_u64(0);
            }
        }
    });
    methods[0] = query;
    methods[1] = count;
    methods[2] = count;
    methods[4] = count; // GetAdapterCount
    methods[8] = display_mode;
    methods[9] = check_device_type;
    methods[10] = check_device_format;
    methods[16] = create_device;
    methods[14] = d3d9_entry(state, base, &mut code, 4, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(3) as usize;
            if output == 0 || state.host.write(output, &d3d9_caps9_bytes()).is_err() {
                call.set_return_u64(0x8007_0057); // E_INVALIDARG
            } else {
                call.set_return_u64(0);
            }
        }
    });

    let vtable_bytes: Vec<u8> = methods
        .iter()
        .flat_map(|p| (*p as u64).to_le_bytes())
        .collect();
    if state
        .host
        .write(object, &(vtable as u64).to_le_bytes())
        .is_err()
        || state.host.write(vtable, &vtable_bytes).is_err()
        || state.host.write(base + PAGE_SIZE, &code).is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    *stored = Some(object);
    Some(object)
}

/// Create `hwnd`'s guest COM device object, one per top-level window (real
/// D3D9 apps create a separate device per window they render to; a shared
/// device's render state leaking between windows produced a blank second
/// window). The method thunks currently provide the D3D9 call surface.
/// Method logging is bounded to one message per vtable slot so the call
/// stream stays readable while the renderer is built.
fn d3d9_device<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>, hwnd: u64) -> Option<usize> {
    const METHOD_COUNT: usize = 119;
    static LOGGED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<(usize, usize)>>,
    > = std::sync::OnceLock::new();

    let mut stored = state.d3d9_devices.lock().ok()?;
    if let Some(&device) = stored.get(&hwnd) {
        return Some(device);
    }
    // Like `d3d9_create_resource`, retries once against reclaimed
    // zero-refcount resources before giving up — a device's own small
    // reservation can just as easily be the one that finds the guest
    // address space tight after a long session of unreleased resources.
    let reservation = match state.space.reserve(None, PAGE_SIZE * 2) {
        Ok(reservation) => reservation,
        Err(_) => {
            reclaim_unreferenced_d3d9_resources(state);
            state.space.reserve(None, PAGE_SIZE * 2).ok()?
        }
    };
    let base = reservation.base;
    if state
        .space
        .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }

    let object = base + 0x100;
    let vtable = base + 0x200;
    let mut code = Vec::with_capacity(METHOD_COUNT * 32);
    let mut methods = Vec::with_capacity(METHOD_COUNT);
    let weak = Arc::downgrade(state);
    let d3d9_trace = graphics_trace(state);
    for index in 0..METHOD_COUNT {
        let weak = weak.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            let first_for_device = d3d9_trace
                && LOGGED
                    .get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
                    .lock()
                    .map(|mut seen| seen.insert((object, index)))
                    .unwrap_or(false);
            if first_for_device {
                let args = (0..10)
                    .map(|argument| format!("{:#x}", call.u64(argument)))
                    .collect::<Vec<_>>();
                eprintln!("D3D9-DEVICE device={object:#x} method={index} args={args:?}");
            }
            let Some(state) = weak.upgrade() else {
                call.set_return_u64(0x8000_4005);
                return;
            };
            d3d9_device_method(&state, object, index, call);
        }));
        let address = base + PAGE_SIZE + code.len();
        code.extend_from_slice(&entry.stub());
        methods.push(address);
        state
            .graphics_entries
            .lock()
            .expect("graphics entries mutex")
            .push(entry);
    }
    let vtable_bytes: Vec<u8> = methods
        .iter()
        .flat_map(|address| (*address as u64).to_le_bytes())
        .collect();
    if state
        .host
        .write(object, &(vtable as u64).to_le_bytes())
        .is_err()
        || state.host.write(vtable, &vtable_bytes).is_err()
        || state.host.write(base + PAGE_SIZE, &code).is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    stored.insert(hwnd, object);
    Some(object)
}

/// Handles `D3D10CreateDevice`/`D3D10CreateDevice1`: writes the shared
/// `d3d10_device()` object to `output` (the caller's `ppDevice`) and sets
/// the call's return value, the same contract both entry points share
/// (only the output argument's position differs between them).
fn d3d10_create_device<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    output: usize,
    call: &mut ImportCall,
) {
    let Some(device) = d3d10_device(state) else {
        if output != 0 {
            let _ = state.host.write(output, &0u64.to_le_bytes());
        }
        call.set_return_u64(0x8007_000e); // E_OUTOFMEMORY
        return;
    };
    if output == 0
        || state
            .host
            .write(output, &(device as u64).to_le_bytes())
            .is_err()
    {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
    } else {
        call.set_return_u64(0);
    }
}

const IID_ID3D11_DEVICE: [u8; 16] = [
    0xdb, 0x6f, 0x6d, 0xdb, 0x77, 0xac, 0x88, 0x4e, 0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40,
];
const IID_ID3D11_DEVICE1: [u8; 16] = [
    0x29, 0xfb, 0x4b, 0xa0, 0xef, 0x08, 0xd6, 0x43, 0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86,
];
const IID_ID3D11_DEVICE_CONTEXT: [u8; 16] = [
    0x6c, 0xa9, 0xbf, 0xc0, 0x89, 0xe0, 0xfb, 0x44, 0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61, 0x90, 0xda,
];
const IID_ID3D_USER_DEFINED_ANNOTATION: [u8; 16] = [
    0x8b, 0xad, 0xda, 0xb2, 0xd4, 0x03, 0xbf, 0x4d, 0x95, 0xeb, 0x32, 0xab, 0x4b, 0x63, 0xd0, 0xab,
];
const IID_ID3D11_BUFFER: [u8; 16] = [
    0x85, 0x0b, 0x57, 0x48, 0xee, 0xd1, 0xcd, 0x4f, 0xa2, 0x50, 0xeb, 0x35, 0x07, 0x22, 0xb0, 0x37,
];
const IID_ID3D11_TEXTURE2D: [u8; 16] = [
    0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c,
];
const IID_ID3D11_DEVICE_CHILD: [u8; 16] = [
    0xc8, 0xe5, 0x41, 0x18, 0xb0, 0x16, 0x9b, 0x48, 0xbc, 0xc8, 0x44, 0xcf, 0xb0, 0xd5, 0xde, 0xae,
];
const IID_ID3D11_RESOURCE: [u8; 16] = [
    0xf3, 0x63, 0x8e, 0xdc, 0x2b, 0xd1, 0x52, 0x49, 0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a, 0x86, 0x2d,
];
const IID_IDXGI_RESOURCE: [u8; 16] = [
    0xb4, 0x3a, 0x5f, 0x03, 0x2e, 0x48, 0x50, 0x4e, 0xb4, 0x1f, 0x8a, 0x7f, 0x8b, 0xd8, 0x96, 0x0b,
];
const IID_ID3D11_VIEW: [u8; 16] = [
    0x16, 0x12, 0x9d, 0x83, 0x2e, 0xbb, 0x2b, 0x41, 0xb7, 0xf4, 0xa9, 0xdb, 0xeb, 0xe0, 0x8e, 0xd1,
];
const IID_ID3D11_SHADER_RESOURCE_VIEW: [u8; 16] = [
    0xe0, 0x6f, 0xe0, 0xb0, 0x92, 0x81, 0x1a, 0x4e, 0xb1, 0xca, 0x36, 0xd7, 0x41, 0x47, 0x10, 0xb2,
];
const IID_ID3D11_RENDER_TARGET_VIEW: [u8; 16] = [
    0x67, 0xa0, 0xdb, 0xdf, 0x8d, 0x0b, 0x65, 0x48, 0x87, 0x5b, 0xd7, 0xb4, 0x51, 0x6c, 0xc1, 0x64,
];
const IID_ID3D11_VERTEX_SHADER: [u8; 16] = [
    0x64, 0x1d, 0x30, 0x3b, 0x78, 0xd6, 0x89, 0x42, 0x88, 0x97, 0x22, 0xf8, 0x92, 0x8b, 0x72, 0xf3,
];
const IID_ID3D11_PIXEL_SHADER: [u8; 16] = [
    0x0d, 0xe4, 0x82, 0xea, 0xdc, 0x51, 0x33, 0x4f, 0x93, 0xd4, 0xdb, 0x7c, 0x91, 0x25, 0xae, 0x8c,
];
const IID_ID3D11_INPUT_LAYOUT: [u8; 16] = [
    0xdc, 0x9d, 0x81, 0xe4, 0xf0, 0x4c, 0x25, 0x40, 0xbd, 0x26, 0x5d, 0xe8, 0x2a, 0x3e, 0x07, 0xb7,
];
const IID_ID3D11_BLEND_STATE: [u8; 16] = [
    0xaa, 0x8f, 0xb6, 0x75, 0x7d, 0x34, 0x59, 0x41, 0x8f, 0x45, 0xa0, 0x64, 0x0f, 0x01, 0xcd, 0x9a,
];
const IID_ID3D11_BLEND_STATE1: [u8; 16] = [
    0xbe, 0xfa, 0x86, 0xcc, 0x55, 0xda, 0x1d, 0x40, 0x85, 0xe7, 0xe3, 0xc9, 0xde, 0x28, 0x77, 0xe9,
];
const IID_ID3D11_QUERY: [u8; 16] = [
    0x47, 0x07, 0xc0, 0xd6, 0xb7, 0x87, 0x5e, 0x42, 0xb8, 0x4d, 0x44, 0xd1, 0x08, 0x56, 0x0a, 0xfd,
];
const IID_ID3D11_DEPTH_STENCIL_STATE: [u8; 16] = [
    0xfb, 0x3e, 0x82, 0x03, 0x8f, 0x8d, 0x1c, 0x4e, 0x9a, 0xa2, 0xf6, 0x4b, 0xb2, 0xcb, 0xfd, 0xf1,
];
const IID_ID3D11_RASTERIZER_STATE: [u8; 16] = [
    0x81, 0xab, 0xb4, 0x9b, 0x1a, 0xab, 0x8f, 0x4d, 0xb5, 0x06, 0xfc, 0x04, 0x20, 0x0b, 0x6e, 0xe7,
];
const IID_ID3D11_SAMPLER_STATE: [u8; 16] = [
    0x51, 0xea, 0x6f, 0xda, 0x4c, 0x56, 0x87, 0x44, 0x98, 0x10, 0xf0, 0xd0, 0xf9, 0xb4, 0xe3, 0xa5,
];

fn d3d11_trace_enabled<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_GRAPHICS_TRACE").is_some()
            || state
                .env_get("TEQUILA_GRAPHICS_TRACE")
                .is_some_and(|value| {
                    !matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "" | "0" | "false" | "off"
                    )
                })
    })
}

/// Focused, content-free diagnostics for FireMonkey's D3D11 composite path.
/// Unlike `TEQUILA_GRAPHICS_TRACE`, this never dumps resource bytes or text.
fn d3d11_fmx_trace_enabled<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_D3D11_FMX_TRACE").is_some()
            || state
                .env_get("TEQUILA_D3D11_FMX_TRACE")
                .is_some_and(|value| {
                    !matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "" | "0" | "false" | "off"
                    )
                })
    })
}

fn d3d11_fmx_trace_sample() -> bool {
    static SAMPLES: AtomicU64 = AtomicU64::new(0);
    SAMPLES.fetch_add(1, Ordering::Relaxed) < 128
}

/// Shared gate for D3D11, DirectWrite, and Direct2D diagnostic traces. The
/// trace environment is fixed at process start and read once; several call
/// sites are hot paths (`GetGlyphIndices` runs tens of thousands of times
/// for one screen), where repeated environment-map locking and allocation
/// would add overhead to every normal run.
fn graphics_trace<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    d3d11_trace_enabled(state)
}

/// Focused trace for the RootsMagic Edit Person glyph pipeline. This is
/// separate from the broad graphics trace because glyph analysis runs on a
/// very hot path and the useful records are only the small-font runs.
fn rm12_glyph_trace<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_RM12_GLYPH_TRACE").is_some()
            || state
                .env_get("TEQUILA_RM12_GLYPH_TRACE")
                .is_some_and(|value| {
                    !matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "" | "0" | "false" | "off"
                    )
                })
    })
}

/// Create the guest-facing D3D11 device and immediate context. The COM
/// surface is deliberately small at first; the method traces reveal the
/// exact resource/state operations to implement for RootsMagic's renderer.
fn d3d11_create_device<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    let output_device = call.u64(7) as usize;
    let output_feature_level = call.u64(8) as usize;
    let output_context = call.u64(9) as usize;
    for output in [output_device, output_context] {
        if output != 0 {
            let _ = state.host.write(output, &0u64.to_le_bytes());
        }
    }
    if let Some(output) = (output_feature_level != 0).then_some(output_feature_level) {
        let _ = state.host.write(output, &0u32.to_le_bytes());
    }
    if output_device == 0 || output_context == 0 {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
        return;
    }
    let Some((device, context)) = d3d11_objects(state) else {
        call.set_return_u64(0x8007_000e); // E_OUTOFMEMORY
        return;
    };
    let writes_ok = state
        .host
        .write(output_device, &(device as u64).to_le_bytes())
        .is_ok()
        && state
            .host
            .write(output_context, &(context as u64).to_le_bytes())
            .is_ok()
        && (output_feature_level == 0
            || state
                .host
                .write(output_feature_level, &0xb000u32.to_le_bytes())
                .is_ok());
    if !writes_ok {
        call.set_return_u64(0x8007_0057);
        return;
    }
    call.set_return_u64(0);
}

fn d3d11_objects<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>) -> Option<(usize, usize)> {
    let mut stored = state.d3d11_objects.lock().ok()?;
    if let Some(objects) = *stored {
        return Some(objects);
    }
    // ID3D11Device1 extends ID3D11Device with seven methods (indices 43–49).
    const DEVICE_METHODS: usize = 50;
    // ID3D11DeviceContext has 115 methods including IUnknown and DeviceChild.
    const CONTEXT_METHODS: usize = 115;
    let reservation = state.space.reserve(None, PAGE_SIZE * 8).ok()?;
    let base = reservation.base;
    if state
        .space
        .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    let device = base + 0x100;
    let context = base + 0x200;
    let device_vtable = base + 0x300;
    let context_vtable = base + 0x500;
    let resource_vtable = base + 0xa00;
    let annotation = base + 0x900;
    let annotation_vtable = base + 0xb00;
    let code_base = base + PAGE_SIZE * 2;
    let mut code = Vec::new();
    let mut device_methods = Vec::with_capacity(DEVICE_METHODS);
    let mut context_methods = Vec::with_capacity(CONTEXT_METHODS);
    let mut resource_methods = Vec::with_capacity(11);
    let mut annotation_methods = Vec::with_capacity(7);
    let device_refs = Arc::new(AtomicU32::new(1));
    let context_refs = Arc::new(AtomicU32::new(1));
    for index in 0..DEVICE_METHODS {
        let weak = Arc::downgrade(state);
        let refs = device_refs.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            if let Some(state) = weak.upgrade() {
                d3d11_device_method(&state, device, context, index, &refs, call);
            } else {
                call.set_return_u64(0x8000_4005);
            }
        }));
        device_methods.push(code_base + code.len());
        code.extend_from_slice(&entry.stub());
        state.graphics_entries.lock().ok()?.push(entry);
    }
    for index in 0..CONTEXT_METHODS {
        let weak = Arc::downgrade(state);
        let refs = context_refs.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            if let Some(state) = weak.upgrade() {
                d3d11_context_method(&state, context, index, &refs, call);
            } else {
                call.set_return_u64(0x8000_4005);
            }
        }));
        context_methods.push(code_base + code.len());
        code.extend_from_slice(&entry.stub());
        state.graphics_entries.lock().ok()?.push(entry);
    }
    for index in 0..11 {
        let weak = Arc::downgrade(state);
        let entry = Box::new(ImportEntry::new(10, move |call| {
            if let Some(state) = weak.upgrade() {
                d3d11_resource_method(&state, index, call);
            } else {
                call.set_return_u64(0x8000_4005);
            }
        }));
        resource_methods.push(code_base + code.len());
        code.extend_from_slice(&entry.stub());
        state.graphics_entries.lock().ok()?.push(entry);
    }
    for index in 0..7 {
        let weak = Arc::downgrade(state);
        let refs = context_refs.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            if let Some(state) = weak.upgrade() {
                d3d11_annotation_method(&state, context, annotation, index, &refs, call);
            } else {
                call.set_return_u64(0x8000_4005);
            }
        }));
        annotation_methods.push(code_base + code.len());
        code.extend_from_slice(&entry.stub());
        state.graphics_entries.lock().ok()?.push(entry);
    }
    let vtable_bytes = |methods: &[usize]| {
        methods
            .iter()
            .flat_map(|address| (*address as u64).to_le_bytes())
            .collect::<Vec<_>>()
    };
    if state
        .host
        .write(device, &(device_vtable as u64).to_le_bytes())
        .is_err()
        || state
            .host
            .write(context, &(context_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(device_vtable, &vtable_bytes(&device_methods))
            .is_err()
        || state
            .host
            .write(context_vtable, &vtable_bytes(&context_methods))
            .is_err()
        || state
            .host
            .write(resource_vtable, &vtable_bytes(&resource_methods))
            .is_err()
        || state
            .host
            .write(annotation, &(annotation_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(annotation_vtable, &vtable_bytes(&annotation_methods))
            .is_err()
        || state.host.write(code_base, &code).is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    *stored = Some((device, context));
    Some((device, context))
}

fn d3d11_annotation_method<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    annotation: usize,
    index: usize,
    refs: &AtomicU32,
    call: &mut ImportCall,
) {
    match index {
        0 => {
            let iid_ptr = call.u64(1) as usize;
            let output = call.u64(2) as usize;
            if iid_ptr == 0 || output == 0 {
                call.set_return_u64(0x8000_4003);
                return;
            }
            let mut iid = [0; 16];
            if state.host.read(iid_ptr, &mut iid).is_err() {
                call.set_return_u64(0x8000_4002);
            } else if iid == IID_ID3D_USER_DEFINED_ANNOTATION || iid == IID_IUNKNOWN {
                let result = if iid == IID_IUNKNOWN {
                    context
                } else {
                    annotation
                };
                if state
                    .host
                    .write(output, &(result as u64).to_le_bytes())
                    .is_ok()
                {
                    refs.fetch_add(1, Ordering::Relaxed);
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8000_4003);
                }
            } else {
                let _ = state.host.write(output, &0u64.to_le_bytes());
                call.set_return_u64(0x8000_4002);
            }
        }
        1 => call.set_return_u64(u64::from(refs.fetch_add(1, Ordering::Relaxed) + 1)),
        2 => call.set_return_u64(u64::from(
            refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1),
        )),
        // The runtime has no active annotation sink. Wine's GetStatus is
        // false, so BeginEvent/EndEvent report an inactive annotation too.
        3 | 4 => call.set_return_u64(0),
        5 => call.set_return_u64(0),
        6 => call.set_return_u64(0),
        _ => call.set_return_u64(0x8000_4001),
    }
}

fn d3d11_context_query_interface<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    context: usize,
    refs: &AtomicU32,
) {
    let iid_ptr = call.u64(1) as usize;
    let output = call.u64(2) as usize;
    if iid_ptr == 0 || output == 0 {
        call.set_return_u64(0x8000_4003);
        return;
    }
    let mut iid = [0; 16];
    if state.host.read(iid_ptr, &mut iid).is_err() {
        call.set_return_u64(0x8000_4002);
    } else if iid == IID_ID3D_USER_DEFINED_ANNOTATION {
        let annotation = context + 0x700;
        if state
            .host
            .write(output, &(annotation as u64).to_le_bytes())
            .is_ok()
        {
            refs.fetch_add(1, Ordering::Relaxed);
            call.set_return_u64(0);
        } else {
            call.set_return_u64(0x8000_4003);
        }
    } else {
        d3d11_query_interface(state, call, context, &IID_ID3D11_DEVICE_CONTEXT);
    }
}

fn d3d11_query_interface<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    object: usize,
    iid_supported: &[u8; 16],
) {
    let iid_ptr = call.u64(1) as usize;
    let output = call.u64(2) as usize;
    if iid_ptr == 0 || output == 0 {
        call.set_return_u64(0x8000_4003);
        return;
    }
    let mut iid = [0; 16];
    if state.host.read(iid_ptr, &mut iid).is_err() {
        call.set_return_u64(0x8000_4002);
    } else if d3d11_trace_enabled(state) {
        eprintln!("D3D11-QI object={object:#x} iid={iid:02x?}");
        if iid == IID_IUNKNOWN || iid == *iid_supported {
            if state
                .host
                .write(output, &(object as u64).to_le_bytes())
                .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4003);
            }
        } else {
            let _ = state.host.write(output, &0u64.to_le_bytes());
            call.set_return_u64(0x8000_4002);
        }
    } else if iid == IID_IUNKNOWN || iid == *iid_supported {
        if state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_ok()
        {
            call.set_return_u64(0);
        } else {
            call.set_return_u64(0x8000_4003);
        }
    } else {
        let _ = state.host.write(output, &0u64.to_le_bytes());
        call.set_return_u64(0x8000_4002);
    }
}

fn d3d11_device_method<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    context: usize,
    index: usize,
    refs: &AtomicU32,
    call: &mut ImportCall,
) {
    static LOGGED: [AtomicU64; 1] = [AtomicU64::new(0)];
    let bit = 1u64 << (index % 64);
    if d3d11_trace_enabled(state) && LOGGED[0].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        eprintln!("D3D11-DEVICE method={index}");
    }
    match index {
        0 => {
            let iid_ptr = call.u64(1) as usize;
            let output = call.u64(2) as usize;
            let mut iid = [0; 16];
            if iid_ptr == 0 || output == 0 {
                call.set_return_u64(0x8000_4003);
            } else if state.host.read(iid_ptr, &mut iid).is_err() {
                call.set_return_u64(0x8000_4002);
            } else if iid == IID_IUNKNOWN || iid == IID_ID3D11_DEVICE || iid == IID_ID3D11_DEVICE1 {
                if state
                    .host
                    .write(output, &(device as u64).to_le_bytes())
                    .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8000_4003);
                }
            } else if iid == IID_IDXGIOBJECT || iid == IID_IDXGIDEVICE {
                let Some(d3d10) = d3d10_device(state) else {
                    call.set_return_u64(0x8000_4005);
                    return;
                };
                let dxgi_device = d3d10 + 0x200;
                if state
                    .host
                    .write(output, &(dxgi_device as u64).to_le_bytes())
                    .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8000_4003);
                }
            } else {
                let _ = state.host.write(output, &0u64.to_le_bytes());
                call.set_return_u64(0x8000_4002);
            }
        }
        1 => call.set_return_u64(u64::from(refs.fetch_add(1, Ordering::Relaxed) + 1)),
        2 => call.set_return_u64(u64::from(
            refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1),
        )),
        // Return the feature level and device flags as the scalar result.
        37 => call.set_return_u64(0xb000), // D3D_FEATURE_LEVEL_11_0
        38 => call.set_return_u64(0),
        39 => call.set_return_u64(0),
        40 => {
            let output = call.u64(1) as usize;
            if output != 0
                && state
                    .host
                    .write(output, &(context as u64).to_le_bytes())
                    .is_ok()
            {
                call.set_return_u64(u64::from(refs.load(Ordering::Relaxed)));
            } else {
                call.set_return_u64(0);
            }
        }
        3 => d3d11_create_buffer(state, device, call),
        5 => d3d11_create_texture2d(state, device, call),
        7 | 9 => d3d11_create_view(state, device, index, call),
        // CreateBlendState1 uses the D3D11.1 descriptor layout. Its first
        // render-target descriptor has the same fields consumed by our
        // blend-state implementation.
        45 => d3d11_create_child(state, device, 27, call),
        11..=26 => d3d11_create_child(state, device, index, call),
        // Creation methods return HRESULT and must clear their output pointer
        // on failure until their resource types are implemented.
        4 | 6..=28 => {
            let output_index = match index {
                3 => 3,
                4..=10 => 3,
                11 => 5,
                12..=13 | 15..=18 => 4,
                14 => 9,
                19 | 27 => 1,
                20..=26 => 2,
                28 => 3,
                _ => 0,
            };
            let output = (output_index != 0)
                .then(|| call.u64(output_index) as usize)
                .unwrap_or(0);
            if output != 0 {
                let _ = state.host.write(output, &0u64.to_le_bytes());
            }
            call.set_return_u64(0x8000_4001); // E_NOTIMPL
        }
        29 => {
            // CheckFormatSupport(this, format, support*)
            let output = call.u64(2) as usize;
            if output != 0 {
                let _ = state.host.write(output, &0u32.to_le_bytes());
            }
            call.set_return_u64(0);
        }
        30 => {
            // CheckMultisampleQualityLevels(this, format, sample_count, levels*)
            let output = call.u64(3) as usize;
            if output != 0 {
                let _ = state.host.write(output, &0u32.to_le_bytes());
            }
            call.set_return_u64(0);
        }
        31 => call.set_return_u64(0), // CheckCounterInfo has no output pointer.
        33 => d3d11_check_feature_support(state, call),
        32 | 34..=36 => call.set_return_u64(0x8000_4001), // E_NOTIMPL
        _ => call.set_return_u64(0),
    }
}

fn d3d11_context_method<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    index: usize,
    refs: &AtomicU32,
    call: &mut ImportCall,
) {
    static LOGGED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let slot = index / 64;
    let bit = 1u64 << (index % 64);
    if d3d11_trace_enabled(state) && LOGGED[slot].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        eprintln!("D3D11-CONTEXT method={index}");
    }
    if d3d11_trace_enabled(state)
        && matches!(
            index,
            14 | 15 | 18 | 19 | 24 | 33..=36 | 43..=50 | 89 | 95
        )
    {
        eprintln!(
            "D3D11-CONTEXT-ARGS method={index} args={:x?}",
            (0..8)
                .map(|argument| call.u64(argument))
                .collect::<Vec<_>>()
        );
    }
    match index {
        0 => d3d11_context_query_interface(state, call, context, refs),
        1 => call.set_return_u64(u64::from(refs.fetch_add(1, Ordering::Relaxed) + 1)),
        2 => call.set_return_u64(u64::from(
            refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1),
        )),
        3 => {
            let output = call.u64(1) as usize;
            let device = state
                .d3d11_objects
                .lock()
                .ok()
                .and_then(|o| *o)
                .map(|o| o.0)
                .unwrap_or(0);
            if output != 0
                && state
                    .host
                    .write(output, &(device as u64).to_le_bytes())
                    .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4003);
            }
        }
        4..=6 => call.set_return_u64(0), // DeviceChild private-data methods.
        8 => d3d11_set_shader_resources(state, context, call),
        7 | 10 | 16 => d3d11_set_context_bindings(state, context, index, call),
        9 | 11 => {
            if let Ok(mut render) = state.d3d11_render.lock() {
                let bindings = render.entry(context).or_default();
                if index == 9 {
                    bindings.pixel_shader = call.u64(1) as usize;
                } else {
                    bindings.vertex_shader = call.u64(1) as usize;
                }
            }
            call.set_return_u64(0);
        }
        12 => d3d11_draw_indexed(state, context, call),
        14 => d3d11_map(state, call),
        15 => d3d11_unmap(state, call),
        17 => {
            if let Ok(mut render) = state.d3d11_render.lock() {
                render.entry(context).or_default().input_layout = call.u64(1) as usize;
            }
            call.set_return_u64(0);
        }
        18 => d3d11_set_vertex_buffers(state, context, call),
        19 => {
            if let Ok(mut render) = state.d3d11_render.lock() {
                let state = render.entry(context).or_default();
                let buffer = call.u64(1) as usize;
                state.index_buffer =
                    (buffer != 0).then_some((buffer, call.u64(2) as u32, call.u64(3) as u32));
            }
            call.set_return_u64(0);
        }
        24 => {
            if let Ok(mut render) = state.d3d11_render.lock() {
                render.entry(context).or_default().topology = call.u64(1) as u32;
            }
            call.set_return_u64(0);
        }
        28 => call.set_return_u64(0), // End: software rendering completes synchronously.
        29 => d3d11_get_query_data(state, call),
        33 => {
            let count = (call.u64(1) as usize).min(8);
            let views = call.u64(2) as usize;
            let mut first = [0; 8];
            let target = if count > 0 && views != 0 && state.host.read(views, &mut first).is_ok() {
                u64::from_le_bytes(first) as usize
            } else {
                0
            };
            if let Ok(mut render) = state.d3d11_render.lock() {
                render.entry(context).or_default().render_target = target;
            }
            call.set_return_u64(0);
        }
        35 | 36 | 43 => {
            if let Ok(mut render) = state.d3d11_render.lock() {
                let bindings = render.entry(context).or_default();
                match index {
                    35 => {
                        bindings.blend_state = call.u64(1) as usize;
                        bindings.blend_factor = [1.0; 4];
                        let factor_ptr = call.u64(2) as usize;
                        if factor_ptr != 0 {
                            let mut raw = [0; 16];
                            if state.host.read(factor_ptr, &mut raw).is_ok() {
                                bindings.blend_factor = std::array::from_fn(|i| {
                                    f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap())
                                });
                            }
                        }
                    }
                    36 => bindings.depth_stencil_state = call.u64(1) as usize,
                    _ => bindings.rasterizer_state = call.u64(1) as usize,
                }
            }
            call.set_return_u64(0);
        }
        44 => d3d11_set_viewports(state, context, call),
        45 => call.set_return_u64(0), // RSSetScissorRects is not used by this path.
        46 | 47 => d3d11_copy_resource(state, call, index == 46),
        48 => d3d11_update_resource(state, call),
        50 => d3d11_clear_render_target(state, call),
        89 => d3d11_get_render_targets(state, context, call),
        95 => d3d11_get_viewports(state, context, call),
        _ => call.set_return_u64(0), // Most context operations are void.
    }
}

fn d3d11_set_context_bindings<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    method: usize,
    call: &mut ImportCall,
) {
    let start = call.u64(1) as u32;
    let count = (call.u64(2) as usize).min(16);
    let objects = call.u64(3) as usize;
    for slot in 0..count {
        let mut raw = [0; 8];
        if objects == 0 || state.host.read(objects + slot * 8, &mut raw).is_err() {
            break;
        }
        let object = u64::from_le_bytes(raw) as usize;
        if let Ok(mut contexts) = state.d3d11_render.lock() {
            let bindings = contexts.entry(context).or_default();
            match method {
                7 => &mut bindings.vertex_constant_buffers,
                16 => &mut bindings.pixel_constant_buffers,
                10 => &mut bindings.pixel_samplers,
                _ => unreachable!(),
            }
            .insert(start + slot as u32, object);
        }
    }
    call.set_return_u64(0);
}

fn d3d11_get_render_targets<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let count = (call.u64(1) as usize).min(8);
    let output_views = call.u64(2) as usize;
    let output_depth = call.u64(3) as usize;
    let render_target = state
        .d3d11_render
        .lock()
        .ok()
        .and_then(|contexts| {
            contexts
                .get(&context)
                .map(|bindings| bindings.render_target)
        })
        .unwrap_or(0);
    if output_views != 0 {
        for index in 0..count {
            let view = if index == 0 { render_target } else { 0 };
            let _ = state
                .host
                .write(output_views + index * 8, &(view as u64).to_le_bytes());
        }
    }
    if output_depth != 0 {
        let _ = state.host.write(output_depth, &0u64.to_le_bytes());
    }
    call.set_return_u64(0);
}

fn d3d11_get_viewports<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let count_ptr = call.u64(1) as usize;
    let viewports_ptr = call.u64(2) as usize;
    if count_ptr == 0 {
        call.set_return_u64(0);
        return;
    }
    let mut raw_count = [0; 4];
    if state.host.read(count_ptr, &mut raw_count).is_err() {
        call.set_return_u64(0);
        return;
    }
    let requested = u32::from_le_bytes(raw_count) as usize;
    let viewports = state
        .d3d11_render
        .lock()
        .ok()
        .and_then(|contexts| {
            contexts
                .get(&context)
                .map(|bindings| bindings.viewports.clone())
        })
        .unwrap_or_default();
    let returned = viewports.len().min(requested).min(16);
    if viewports_ptr != 0 {
        for (index, viewport) in viewports.iter().take(returned).enumerate() {
            let mut raw = [0; 24];
            for (component, value) in viewport.iter().enumerate() {
                raw[component * 4..component * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            if state
                .host
                .write(viewports_ptr + index * raw.len(), &raw)
                .is_err()
            {
                break;
            }
        }
    }
    let _ = state
        .host
        .write(count_ptr, &(viewports.len() as u32).to_le_bytes());
    call.set_return_u64(0);
}

fn d3d11_set_vertex_buffers<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let start = call.u64(1) as u32;
    let count = (call.u64(2) as usize).min(16);
    let buffers = call.u64(3) as usize;
    let strides = call.u64(4) as usize;
    let offsets = call.u64(5) as usize;
    for index in 0..count {
        let mut ptr = [0; 8];
        let mut stride = [0; 4];
        let mut offset = [0; 4];
        if buffers == 0
            || strides == 0
            || offsets == 0
            || state.host.read(buffers + index * 8, &mut ptr).is_err()
            || state.host.read(strides + index * 4, &mut stride).is_err()
            || state.host.read(offsets + index * 4, &mut offset).is_err()
        {
            break;
        }
        let binding = (
            u64::from_le_bytes(ptr) as usize,
            u32::from_le_bytes(stride),
            u32::from_le_bytes(offset),
        );
        if let Ok(mut render) = state.d3d11_render.lock() {
            render
                .entry(context)
                .or_default()
                .vertex_buffers
                .insert(start + index as u32, binding);
        }
    }
    call.set_return_u64(0);
}

fn d3d11_set_shader_resources<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let start = call.u64(1) as u32;
    let count = (call.u64(2) as usize).min(16);
    let views = call.u64(3) as usize;
    for index in 0..count {
        let mut view = [0; 8];
        if views == 0 || state.host.read(views + index * 8, &mut view).is_err() {
            break;
        }
        if let Ok(mut render) = state.d3d11_render.lock() {
            render
                .entry(context)
                .or_default()
                .shader_resources
                .insert(start + index as u32, u64::from_le_bytes(view) as usize);
        }
    }
    call.set_return_u64(0);
}

fn d3d11_set_viewports<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let count = (call.u64(1) as usize).min(16);
    let viewports = call.u64(2) as usize;
    let mut result = Vec::with_capacity(count);
    for index in 0..count {
        let mut raw = [0; 24];
        if viewports == 0
            || state
                .host
                .read(viewports + index * raw.len(), &mut raw)
                .is_err()
        {
            break;
        }
        result.push(std::array::from_fn(|n| {
            f32::from_le_bytes(raw[n * 4..n * 4 + 4].try_into().unwrap())
        }));
    }
    if let Ok(mut render) = state.d3d11_render.lock() {
        render.entry(context).or_default().viewports = result;
    }
    call.set_return_u64(0);
}

fn d3d11_draw_indexed<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    context: usize,
    call: &mut ImportCall,
) {
    let count = call.u64(1) as u32;
    let start = call.u64(2) as u32;
    let base_vertex = call.u64(3) as i32;
    let render = state
        .d3d11_render
        .lock()
        .ok()
        .and_then(|r| r.get(&context).cloned());
    if let Some(render) = render.as_ref() {
        if d3d11_trace_enabled(state) {
            eprintln!(
                "D3D11-DRAWINDEXED count={count} start={start} base={base_vertex} topology={} vb_count={} ib={:?} target={:#x} vs={:#x} ps={:#x} srv={:?}",
                render.topology,
                render.vertex_buffers.len(),
                render.index_buffer,
                render.render_target,
                render.vertex_shader,
                render.pixel_shader,
                render.shader_resources
            );
        }
        d3d11_rasterize_fmx_text(state, render, count, start, base_vertex);
    }
    call.set_return_u64(0);
}

#[derive(Clone, Copy)]
struct D3d11TextVertex {
    position: [f32; 4],
    uv: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
enum D3d11PixelShaderKind {
    FireMonkeyAlphaGate,
    TextureModulate,
    BlurHorizontal,
    BlurVertical,
}

fn d3d11_pixel_shader_kind(bytecode: &[u8]) -> Option<D3d11PixelShaderKind> {
    if bytecode.len() == 956 {
        return Some(D3d11PixelShaderKind::FireMonkeyAlphaGate);
    }
    let hash = bytecode.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    match hash {
        0xd2dd66bbb0756693 => Some(D3d11PixelShaderKind::TextureModulate),
        0x023e8ba679ce9747 => Some(D3d11PixelShaderKind::BlurHorizontal),
        0x7d69423365de4053 => Some(D3d11PixelShaderKind::BlurVertical),
        _ => None,
    }
}

fn d3d11_rasterize_fmx_text<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    bindings: &D3d11RenderState,
    index_count: u32,
    start_index: u32,
    base_vertex: i32,
) {
    const DXGI_FORMAT_R32G32_FLOAT: u32 = 16;
    const DXGI_FORMAT_R32G32B32_FLOAT: u32 = 6;
    const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
    const D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST: u32 = 4;
    if bindings.topology != D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST
        || bindings.vertex_shader == 0
        || bindings.pixel_shader == 0
        || index_count < 3
    {
        return;
    }
    let (vertex_shader, pixel_shader, input_layout) = {
        let Ok(children) = state.d3d11_children.lock() else {
            return;
        };
        let (Some(vertex_shader), Some(pixel_shader), Some(input_layout)) = (
            children.get(&bindings.vertex_shader),
            children.get(&bindings.pixel_shader),
            children.get(&bindings.input_layout),
        ) else {
            return;
        };
        (
            vertex_shader.clone(),
            pixel_shader.clone(),
            input_layout.clone(),
        )
    };
    // FireMonkey uses one shared 1028-byte affine VS with several PS variants.
    // Recognize the exact DXBC blobs captured in Wine, including its
    // separable 15-tap alpha blur and texture-modulation passes.
    let pixel_shader_kind = d3d11_pixel_shader_kind(&pixel_shader.bytecode);
    if vertex_shader.kind != 12
        || pixel_shader.kind != 15
        || vertex_shader.bytecode.len() != 1028
        || pixel_shader_kind.is_none()
    {
        if d3d11_trace_enabled(state) {
            static UNSUPPORTED_DRAWS: AtomicU64 = AtomicU64::new(0);
            let sample = UNSUPPORTED_DRAWS.fetch_add(1, Ordering::Relaxed);
            if sample < 32 {
                let target_resource = state
                    .d3d11_views
                    .lock()
                    .ok()
                    .and_then(|views| views.get(&bindings.render_target).map(|v| v.resource));
                let target = target_resource.and_then(|resource| {
                    state
                        .d3d11_resources
                        .lock()
                        .ok()
                        .and_then(|resources| resources.get(&resource).copied())
                });
                let sampled = bindings
                    .shader_resources
                    .get(&0)
                    .and_then(|view| {
                        state
                            .d3d11_views
                            .lock()
                            .ok()
                            .and_then(|views| views.get(view).map(|v| v.resource))
                    })
                    .and_then(|resource| {
                        state
                            .d3d11_resources
                            .lock()
                            .ok()
                            .and_then(|resources| resources.get(&resource).copied())
                    });
                eprintln!(
                    "D3D11-UNSUPPORTED-DRAW sample={sample} topology={} indices={index_count} vs={:#x}/kind{}/{}bytes ps={:#x}/kind{}/{}bytes layout={:#x}/{}bytes target={:?} texture={:?}",
                    bindings.topology,
                    bindings.vertex_shader,
                    vertex_shader.kind,
                    vertex_shader.bytecode.len(),
                    bindings.pixel_shader,
                    pixel_shader.kind,
                    pixel_shader.bytecode.len(),
                    bindings.input_layout,
                    input_layout.desc.len(),
                    target.map(|r| (r.width, r.height, r.format, r.pitch)),
                    sampled.map(|r| (r.width, r.height, r.format, r.pitch)),
                );
                let _ = std::fs::write(
                    format!("/tmp/rm12-d3d11-unsupported-{sample}-vs.bin"),
                    &vertex_shader.bytecode,
                );
                let _ = std::fs::write(
                    format!("/tmp/rm12-d3d11-unsupported-{sample}-ps.bin"),
                    &pixel_shader.bytecode,
                );
                let _ = std::fs::write(
                    format!("/tmp/rm12-d3d11-unsupported-{sample}-layout.bin"),
                    &input_layout.desc,
                );
            }
        }
        if d3d11_fmx_trace_enabled(state) && d3d11_fmx_trace_sample() {
            eprintln!(
                "D3D11-FMX-SKIP topology={} indices={index_count} vs_kind={} vs_bytes={} ps_kind={} ps_bytes={} layout_bytes={}",
                bindings.topology,
                vertex_shader.kind,
                vertex_shader.bytecode.len(),
                pixel_shader.kind,
                pixel_shader.bytecode.len(),
                input_layout.desc.len(),
            );
        }
        return;
    }
    let pixel_shader_kind = pixel_shader_kind.unwrap();
    let mut position = None;
    let mut texcoord = None;
    let mut append_offsets = std::collections::HashMap::<u32, u32>::new();
    for element in input_layout.desc.chunks_exact(32) {
        let semantic_ptr = u64::from_le_bytes(element[0..8].try_into().unwrap()) as usize;
        let format = u32::from_le_bytes(element[12..16].try_into().unwrap());
        let slot = u32::from_le_bytes(element[16..20].try_into().unwrap());
        let requested_offset = u32::from_le_bytes(element[20..24].try_into().unwrap());
        let element_size = match format {
            DXGI_FORMAT_R32G32_FLOAT => 8,
            DXGI_FORMAT_R32G32B32_FLOAT => 12,
            DXGI_FORMAT_R32G32B32A32_FLOAT => 16,
            _ => 0,
        };
        let offset = if requested_offset == u32::MAX {
            append_offsets.get(&slot).copied().unwrap_or(0)
        } else {
            requested_offset
        };
        append_offsets.insert(slot, offset.saturating_add(element_size));
        let Some(semantic) = d3d11_read_string(state, semantic_ptr) else {
            continue;
        };
        match semantic.as_str() {
            "POSITION"
                if matches!(
                    format,
                    DXGI_FORMAT_R32G32_FLOAT
                        | DXGI_FORMAT_R32G32B32_FLOAT
                        | DXGI_FORMAT_R32G32B32A32_FLOAT
                ) =>
            {
                position = Some((slot, offset, format));
            }
            "TEXCOORD" if format == DXGI_FORMAT_R32G32_FLOAT => {
                texcoord = Some((slot, offset));
            }
            _ => {}
        }
    }
    let (Some((position_slot, position_offset, position_format)), Some((uv_slot, uv_offset))) =
        (position, texcoord)
    else {
        return;
    };
    let Some(&(position_buffer, position_stride, position_start)) =
        bindings.vertex_buffers.get(&position_slot)
    else {
        return;
    };
    let Some(&(uv_buffer, uv_stride, uv_start)) = bindings.vertex_buffers.get(&uv_slot) else {
        return;
    };
    if position_stride == 0 || uv_stride == 0 {
        return;
    }
    let Some(vertex_resource) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&position_buffer).copied())
    else {
        return;
    };
    let Some(uv_resource) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&uv_buffer).copied())
    else {
        return;
    };
    let Some((index_buffer, index_format, index_offset)) = bindings.index_buffer else {
        return;
    };
    let Some(index_resource) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&index_buffer).copied())
    else {
        return;
    };
    let index_size = match index_format {
        57 => 2usize, // DXGI_FORMAT_R16_UINT
        42 => 4usize, // DXGI_FORMAT_R32_UINT
        _ => return,
    };
    let Some(vs_cb) = bindings
        .vertex_constant_buffers
        .get(&0)
        .and_then(|ptr| state.d3d11_resources.lock().ok()?.get(ptr).copied())
    else {
        return;
    };
    let Some(ps_cb) = bindings
        .pixel_constant_buffers
        .get(&0)
        .and_then(|ptr| state.d3d11_resources.lock().ok()?.get(ptr).copied())
    else {
        return;
    };
    let ps_cb1 = bindings
        .pixel_constant_buffers
        .get(&1)
        .and_then(|ptr| state.d3d11_resources.lock().ok()?.get(ptr).copied());
    let Some(srv) = bindings.shader_resources.get(&0).copied() else {
        return;
    };
    let Some(texture_ptr) = state
        .d3d11_views
        .lock()
        .ok()
        .and_then(|views| views.get(&srv).map(|view| view.resource))
    else {
        return;
    };
    let Some(texture) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&texture_ptr).copied())
    else {
        return;
    };
    let Some(target_ptr) = state
        .d3d11_views
        .lock()
        .ok()
        .and_then(|views| views.get(&bindings.render_target).map(|view| view.resource))
    else {
        return;
    };
    let Some(target) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&target_ptr).copied())
    else {
        return;
    };
    let Some(viewport) = bindings.viewports.first().copied() else {
        return;
    };
    if target.width == 0 || target.height == 0 || texture.width == 0 || texture.height == 0 {
        return;
    }
    let mut matrix_bytes = [0; 64];
    let mut color_bytes = [0; 16];
    let mut color1_bytes = [0; 16];
    if state.host.read(vs_cb.backing, &mut matrix_bytes).is_err()
        || state.host.read(ps_cb.backing, &mut color_bytes).is_err()
        || (matches!(pixel_shader_kind, D3d11PixelShaderKind::BlurVertical)
            && ps_cb1.is_none_or(|cb| state.host.read(cb.backing, &mut color1_bytes).is_err()))
    {
        return;
    }
    let matrix: [[f32; 4]; 4] = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            f32::from_le_bytes(
                matrix_bytes[row * 16 + column * 4..row * 16 + column * 4 + 4]
                    .try_into()
                    .unwrap(),
            )
        })
    });
    let ps_color: [f32; 4] = std::array::from_fn(|i| {
        f32::from_le_bytes(color_bytes[i * 4..i * 4 + 4].try_into().unwrap())
    });
    let ps_color1: [f32; 4] = std::array::from_fn(|i| {
        f32::from_le_bytes(color1_bytes[i * 4..i * 4 + 4].try_into().unwrap())
    });
    if !matrix.iter().flatten().all(|v| v.is_finite()) || !ps_color.iter().all(|v| v.is_finite()) {
        return;
    }
    let mut vertex_bytes = vec![0; vertex_resource.backing_size];
    let mut uv_bytes = if uv_buffer == position_buffer {
        Vec::new()
    } else {
        vec![0; uv_resource.backing_size]
    };
    let mut index_bytes = vec![0; index_resource.backing_size];
    let mut texture_bytes = vec![0; texture.backing_size];
    let mut target_bytes = vec![0; target.backing_size];
    if state
        .host
        .read(vertex_resource.backing, &mut vertex_bytes)
        .is_err()
        || (uv_buffer != position_buffer
            && state.host.read(uv_resource.backing, &mut uv_bytes).is_err())
        || state
            .host
            .read(index_resource.backing, &mut index_bytes)
            .is_err()
        || state
            .host
            .read(texture.backing, &mut texture_bytes)
            .is_err()
        || state.host.read(target.backing, &mut target_bytes).is_err()
    {
        return;
    }
    static D3D11_FMX_CAPTURE_INDEX: AtomicU64 = AtomicU64::new(0);
    let capture_index = d3d11_trace_enabled(state)
        .then(|| D3D11_FMX_CAPTURE_INDEX.fetch_add(1, Ordering::Relaxed))
        .filter(|index| *index < 64);
    let get_vertex = |index: i32| -> Option<D3d11TextVertex> {
        let index = usize::try_from(index).ok()?;
        let base = position_start as usize + index.checked_mul(position_stride as usize)?;
        let uv_base = uv_start as usize + index.checked_mul(uv_stride as usize)?;
        let position_components = match position_format {
            DXGI_FORMAT_R32G32_FLOAT => 2,
            DXGI_FORMAT_R32G32B32_FLOAT => 3,
            _ => 4,
        };
        let mut input_position = [0.0f32; 4];
        input_position[3] = 1.0;
        for component in 0..position_components {
            let offset = base.checked_add(position_offset as usize + component * 4)?;
            let bytes = vertex_bytes.get(offset..offset + 4)?;
            input_position[component] = f32::from_le_bytes(bytes.try_into().ok()?);
        }
        let mut uv = [0.0; 2];
        for component in 0..2 {
            let offset = uv_base.checked_add(uv_offset as usize + component * 4)?;
            let bytes = if uv_buffer == position_buffer {
                &vertex_bytes
            } else {
                &uv_bytes
            };
            uv[component] = f32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?);
        }
        let clip: [f32; 4] = std::array::from_fn(|component| {
            input_position[0] * matrix[0][component]
                + input_position[1] * matrix[1][component]
                + input_position[2] * matrix[2][component]
                + input_position[3] * matrix[3][component]
        });
        if clip[3].abs() < 1e-7 || !clip.iter().all(|v| v.is_finite()) {
            return None;
        }
        let inverse_w = 1.0 / clip[3];
        Some(D3d11TextVertex {
            position: [
                viewport[0] + (clip[0] * inverse_w + 1.0) * viewport[2] * 0.5,
                viewport[1] + (1.0 - clip[1] * inverse_w) * viewport[3] * 0.5,
                clip[2] * inverse_w,
                inverse_w,
            ],
            uv,
        })
    };
    let indices = |element: usize| -> Option<i32> {
        let offset = index_offset as usize + element.checked_mul(index_size)?;
        let value = if index_size == 2 {
            u16::from_le_bytes(index_bytes.get(offset..offset + 2)?.try_into().ok()?) as i64
        } else {
            u32::from_le_bytes(index_bytes.get(offset..offset + 4)?.try_into().ok()?) as i64
        };
        i32::try_from(value + base_vertex as i64).ok()
    };
    let blend_desc = state
        .d3d11_children
        .lock()
        .ok()
        .and_then(|children| children.get(&bindings.blend_state).cloned());
    let blend_enable = blend_desc.as_ref().is_some_and(|desc| {
        matches!(desc.kind, 20 | 27)
            && desc.desc.len() >= 40
            && u32::from_le_bytes(desc.desc[8..12].try_into().unwrap()) != 0
    });
    let src_blend = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[12..16].try_into().unwrap()))
        .unwrap_or(2);
    let dst_blend = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[16..20].try_into().unwrap()))
        .unwrap_or(1);
    let blend_op = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[20..24].try_into().unwrap()))
        .unwrap_or(1);
    let src_blend_alpha = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[24..28].try_into().unwrap()))
        .unwrap_or(2);
    let dst_blend_alpha = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[28..32].try_into().unwrap()))
        .unwrap_or(1);
    let blend_op_alpha = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| u32::from_le_bytes(desc.desc[32..36].try_into().unwrap()))
        .unwrap_or(1);
    let write_mask = blend_desc
        .as_ref()
        .filter(|desc| desc.desc.len() >= 40)
        .map(|desc| desc.desc[36])
        .unwrap_or(0x0f);
    let linear = bindings
        .pixel_samplers
        .get(&0)
        .and_then(|sampler| state.d3d11_children.lock().ok()?.get(sampler).cloned())
        .is_some_and(|sampler| {
            sampler.kind == 23
                && sampler.desc.len() >= 4
                && u32::from_le_bytes(sampler.desc[..4].try_into().unwrap()) & 0x14 != 0
        });
    if d3d11_trace_enabled(state)
        || (d3d11_fmx_trace_enabled(state) && d3d11_fmx_trace_sample())
    {
        eprintln!(
            "D3D11-FMX-PIPELINE layout={:#x} pos=({position_slot},{position_offset},{position_format}) uv=({uv_slot},{uv_offset}) stride={position_stride} index_format={index_format} target={}x{} fmt={} texture={}x{} fmt={} viewport={viewport:?} vs_cb={matrix:?} ps_cb={ps_color:?} blend={blend_enable}:{src_blend}/{dst_blend}:{src_blend_alpha}/{dst_blend_alpha} linear={linear}",
            bindings.input_layout,
            target.width,
            target.height,
            target.format,
            texture.width,
            texture.height,
            texture.format,
        );
    }
    let clip_left = viewport[0].floor().max(0.0) as usize;
    let clip_top = viewport[1].floor().max(0.0) as usize;
    let clip_right = (viewport[0] + viewport[2])
        .ceil()
        .max(0.0)
        .min(target.width as f32) as usize;
    let clip_bottom = (viewport[1] + viewport[3])
        .ceil()
        .max(0.0)
        .min(target.height as f32) as usize;
    let pixel_bytes = match target.format {
        28 | 87 | 88 | 91 => 4usize,
        _ => return,
    };
    let texture_rgba = |u: f32, v: f32| -> [f32; 4] {
        let address = |value: f32| value.clamp(0.0, 1.0);
        let u = address(u);
        let v = address(v);
        let color_at = |x: usize, y: usize| -> [f32; 4] {
            match texture.format {
                61 => {
                    let offset = y * texture.pitch as usize + x;
                    let value = texture_bytes.get(offset).copied().unwrap_or(0) as f32 / 255.0;
                    [value, value, value, 1.0]
                }
                88 => {
                    let offset = y * texture.pitch as usize + x * 4;
                    let b = texture_bytes.get(offset..offset + 4).unwrap_or(&[0; 4]);
                    [
                        b[2] as f32 / 255.0,
                        b[1] as f32 / 255.0,
                        b[0] as f32 / 255.0,
                        1.0,
                    ]
                }
                65 => {
                    let offset = y * texture.pitch as usize + x;
                    [
                        1.0,
                        1.0,
                        1.0,
                        texture_bytes.get(offset).copied().unwrap_or(0) as f32 / 255.0,
                    ]
                }
                28 | 87 | 91 => {
                    let offset = y * texture.pitch as usize + x * 4;
                    let b = texture_bytes.get(offset..offset + 4).unwrap_or(&[0; 4]);
                    if texture.format == 28 {
                        [
                            b[0] as f32 / 255.0,
                            b[1] as f32 / 255.0,
                            b[2] as f32 / 255.0,
                            b[3] as f32 / 255.0,
                        ]
                    } else {
                        [
                            b[2] as f32 / 255.0,
                            b[1] as f32 / 255.0,
                            b[0] as f32 / 255.0,
                            b[3] as f32 / 255.0,
                        ]
                    }
                }
                _ => [0.0; 4],
            }
        };
        if linear {
            let fx = u * texture.width as f32 - 0.5;
            let fy = v * texture.height as f32 - 0.5;
            let x0 = fx.floor() as isize;
            let y0 = fy.floor() as isize;
            let tx = fx - fx.floor();
            let ty = fy - fy.floor();
            let clamp_x = |x: isize| x.clamp(0, texture.width.saturating_sub(1) as isize) as usize;
            let clamp_y = |y: isize| y.clamp(0, texture.height.saturating_sub(1) as isize) as usize;
            let a = color_at(clamp_x(x0), clamp_y(y0));
            let b = color_at(clamp_x(x0 + 1), clamp_y(y0));
            let c = color_at(clamp_x(x0), clamp_y(y0 + 1));
            let d = color_at(clamp_x(x0 + 1), clamp_y(y0 + 1));
            std::array::from_fn(|i| {
                (a[i] * (1.0 - tx) + b[i] * tx) * (1.0 - ty) + (c[i] * (1.0 - tx) + d[i] * tx) * ty
            })
        } else {
            let x = (u * texture.width as f32)
                .floor()
                .min((texture.width - 1) as f32) as usize;
            let y = (v * texture.height as f32)
                .floor()
                .min((texture.height - 1) as f32) as usize;
            color_at(x, y)
        }
    };
    let factor = |mode: u32, source: [f32; 4], destination: [f32; 4], component: usize| -> f32 {
        match mode {
            1 => 0.0, // ZERO
            2 => 1.0, // ONE
            3 => source[component],
            4 => 1.0 - source[component],
            5 => source[3],
            6 => 1.0 - source[3],
            7 => destination[3],
            8 => 1.0 - destination[3],
            9 => destination[component],
            10 => 1.0 - destination[component],
            11 if component == 3 => 1.0,
            11 => source[3].min(1.0 - destination[component]),
            14 => bindings.blend_factor[component],
            15 => 1.0 - bindings.blend_factor[component],
            _ => 1.0,
        }
    };
    let triangle_count = (index_count / 3).min(1_000_000) as usize;
    let mut shaded_samples = 0usize;
    for triangle_id in 0..triangle_count {
        let mut vertices = [D3d11TextVertex {
            position: [0.0; 4],
            uv: [0.0; 2],
        }; 3];
        let mut valid = true;
        for vertex in 0..3 {
            let Some(index) =
                indices(start_index as usize + triangle_id * 3 + vertex).and_then(get_vertex)
            else {
                valid = false;
                break;
            };
            vertices[vertex] = index;
        }
        if !valid {
            continue;
        }
        let p0 = vertices[0].position;
        let p1 = vertices[1].position;
        let p2 = vertices[2].position;
        let area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p2[0] - p0[0]) * (p1[1] - p0[1]);
        if area.abs() < 1e-6 {
            continue;
        }
        let min_x = p0[0].min(p1[0]).min(p2[0]).floor().max(clip_left as f32) as usize;
        let max_x = p0[0].max(p1[0]).max(p2[0]).ceil().min(clip_right as f32) as usize;
        let min_y = p0[1].min(p1[1]).min(p2[1]).floor().max(clip_top as f32) as usize;
        let max_y = p0[1].max(p1[1]).max(p2[1]).ceil().min(clip_bottom as f32) as usize;
        for y in min_y..max_y {
            for x in min_x..max_x {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let w0 = ((p1[0] - fx) * (p2[1] - fy) - (p2[0] - fx) * (p1[1] - fy)) / area;
                let w1 = ((p2[0] - fx) * (p0[1] - fy) - (p0[0] - fx) * (p2[1] - fy)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -0.001 || w1 < -0.001 || w2 < -0.001 {
                    continue;
                }
                let reciprocal_w = w0 * p0[3] + w1 * p1[3] + w2 * p2[3];
                if reciprocal_w.abs() < 1e-7 {
                    continue;
                }
                let u = (w0 * vertices[0].uv[0] * p0[3]
                    + w1 * vertices[1].uv[0] * p1[3]
                    + w2 * vertices[2].uv[0] * p2[3])
                    / reciprocal_w;
                let v = (w0 * vertices[0].uv[1] * p0[3]
                    + w1 * vertices[1].uv[1] * p1[3]
                    + w2 * vertices[2].uv[1] * p2[3])
                    / reciprocal_w;
                let sampled = texture_rgba(u, v);
                let alpha = sampled[3];
                if matches!(pixel_shader_kind, D3d11PixelShaderKind::FireMonkeyAlphaGate)
                    && alpha <= 0.0
                {
                    continue;
                }
                shaded_samples += 1;
                let source_rgba = match pixel_shader_kind {
                    D3d11PixelShaderKind::FireMonkeyAlphaGate => ps_color.map(|c| c * alpha),
                    D3d11PixelShaderKind::TextureModulate => sampled.map(|c| c * ps_color[0]),
                    D3d11PixelShaderKind::BlurHorizontal | D3d11PixelShaderKind::BlurVertical => {
                        const WEIGHT_BITS: [u32; 15] = [
                            0x3d0d7793, 0x3d45163b, 0x3d7595d8, 0x3d93026f, 0x3da919e7, 0x3dbae2be,
                            0x3dc6712c, 0x3dca736d, 0x3dc6712c, 0x3dbae2be, 0x3da919e7, 0x3d93026f,
                            0x3d7595d8, 0x3d45163b, 0x3d0d7793,
                        ];
                        let weights = WEIGHT_BITS.map(f32::from_bits);
                        let step = ps_color[0];
                        if !step.is_finite() || step.abs() < 1e-8 {
                            continue;
                        }
                        let sum = weights
                            .iter()
                            .enumerate()
                            .map(|(i, weight)| {
                                let delta = (i as f32 - 7.0) / step;
                                let (sample_u, sample_v) = if matches!(
                                    pixel_shader_kind,
                                    D3d11PixelShaderKind::BlurHorizontal
                                ) {
                                    (u + delta, v)
                                } else {
                                    (u, v + delta)
                                };
                                *weight * texture_rgba(sample_u, sample_v)[3]
                            })
                            .sum::<f32>();
                        if matches!(pixel_shader_kind, D3d11PixelShaderKind::BlurHorizontal) {
                            [0.0, 0.0, 0.0, sum]
                        } else {
                            ps_color1.map(|c| c * sum)
                        }
                    }
                };
                let offset = y * target.pitch as usize + x * pixel_bytes;
                if offset + 4 > target_bytes.len() {
                    continue;
                }
                let destination =
                    if target.format == 87 || target.format == 88 || target.format == 91 {
                        [
                            target_bytes[offset + 2],
                            target_bytes[offset + 1],
                            target_bytes[offset],
                            target_bytes[offset + 3],
                        ]
                    } else {
                        [
                            target_bytes[offset],
                            target_bytes[offset + 1],
                            target_bytes[offset + 2],
                            target_bytes[offset + 3],
                        ]
                    }
                    .map(|value| value as f32 / 255.0);
                let mut out: [f32; 4] = std::array::from_fn(|component| {
                    if !blend_enable {
                        return source_rgba[component];
                    }
                    let (src_factor, dst_factor, operation) = if component == 3 {
                        (
                            factor(src_blend_alpha, source_rgba, destination, component),
                            factor(dst_blend_alpha, source_rgba, destination, component),
                            blend_op_alpha,
                        )
                    } else {
                        (
                            factor(src_blend, source_rgba, destination, component),
                            factor(dst_blend, source_rgba, destination, component),
                            blend_op,
                        )
                    };
                    let source_term = source_rgba[component] * src_factor;
                    let destination_term = destination[component] * dst_factor;
                    match operation {
                        2 => (source_term - destination_term).max(0.0),
                        3 => (destination_term - source_term).max(0.0),
                        4 => source_term.min(destination_term),
                        5 => source_term.max(destination_term),
                        _ => source_term + destination_term,
                    }
                    .clamp(0.0, 1.0)
                });
                for component in 0..4 {
                    if write_mask & (1 << component) == 0 {
                        out[component] = destination[component];
                    }
                }
                let storage = if target.format == 87 || target.format == 88 || target.format == 91 {
                    [out[2], out[1], out[0], out[3]]
                } else {
                    out
                };
                for component in 0..4 {
                    target_bytes[offset + component] =
                        (storage[component].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        }
    }
    let _ = state.host.write(target.backing, &target_bytes);
    if let Some(index) = capture_index {
        let mut alpha_pgm = format!("P5\n{} {}\n255\n", texture.width, texture.height).into_bytes();
        for y in 0..texture.height as usize {
            for x in 0..texture.width as usize {
                let byte = match texture.format {
                    65 => texture_bytes.get(y * texture.pitch as usize + x),
                    61 => None,
                    28 | 87 | 91 => texture_bytes.get(y * texture.pitch as usize + x * 4 + 3),
                    _ => None,
                }
                .copied()
                .unwrap_or(255);
                alpha_pgm.push(byte);
            }
        }
        let _ = std::fs::write(
            format!(
                "/tmp/rm12-d3d11-source-alpha-{index}-{}x{}-fmt{}.pgm",
                texture.width, texture.height, texture.format
            ),
            alpha_pgm,
        );
        let mut target_ppm = format!("P6\n{} {}\n255\n", target.width, target.height).into_bytes();
        for y in 0..target.height as usize {
            for x in 0..target.width as usize {
                let offset = y * target.pitch as usize + x * pixel_bytes;
                if offset + 4 > target_bytes.len() {
                    target_ppm.extend_from_slice(&[0, 0, 0]);
                } else if matches!(target.format, 87 | 88 | 91) {
                    target_ppm.extend_from_slice(&[
                        target_bytes[offset + 2],
                        target_bytes[offset + 1],
                        target_bytes[offset],
                    ]);
                } else {
                    target_ppm.extend_from_slice(&target_bytes[offset..offset + 3]);
                }
            }
        }
        let _ = std::fs::write(
            format!(
                "/tmp/rm12-d3d11-draw-target-{index}-{}x{}-fmt{}.ppm",
                target.width, target.height, target.format
            ),
            target_ppm,
        );
    }
    if d3d11_trace_enabled(state)
        || (d3d11_fmx_trace_enabled(state) && d3d11_fmx_trace_sample())
    {
        eprintln!(
            "D3D11-FMX-DRAW triangles={triangle_count} shaded_samples={shaded_samples} index_count={index_count} target={target_ptr:#x}"
        );
    }
}

fn d3d11_read_string<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    address: usize,
) -> Option<String> {
    if address == 0 {
        return None;
    }
    let mut bytes = [0; 64];
    state.host.read(address, &mut bytes).ok()?;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

fn d3d11_clear_render_target<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let view = call.u64(1) as usize;
    let color_ptr = call.u64(2) as usize;
    let resource = state
        .d3d11_views
        .lock()
        .ok()
        .and_then(|v| v.get(&view).map(|v| v.resource));
    let Some(resource) = resource.and_then(|p| {
        state
            .d3d11_resources
            .lock()
            .ok()
            .and_then(|r| r.get(&p).copied())
    }) else {
        call.set_return_u64(0);
        return;
    };
    let mut color = [0; 16];
    if color_ptr == 0 || state.host.read(color_ptr, &mut color).is_err() {
        call.set_return_u64(0);
        return;
    }
    let rgba = std::array::from_fn::<_, 4, _>(|i| {
        (f32::from_le_bytes(color[i * 4..i * 4 + 4].try_into().unwrap()).clamp(0.0, 1.0) * 255.0
            + 0.5) as u8
    });
    let pixel = match resource.format {
        87 | 88 => [
            rgba[2],
            rgba[1],
            rgba[0],
            if resource.format == 88 { 255 } else { rgba[3] },
        ],
        _ => rgba,
    };
    let bpp = match resource.format {
        61 | 65 => 1,
        _ => 4,
    };
    if bpp == 4 {
        let row = vec![pixel; resource.width as usize]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        for y in 0..resource.height as usize {
            let _ = state
                .host
                .write(resource.backing + y * resource.pitch as usize, &row);
        }
    } else {
        let row = vec![pixel[3]; resource.width as usize];
        for y in 0..resource.height as usize {
            let _ = state
                .host
                .write(resource.backing + y * resource.pitch as usize, &row);
        }
    }
    call.set_return_u64(0);
}

fn d3d11_copy_resource<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    region: bool,
) {
    let dst_ptr = call.u64(1) as usize;
    let dst_x = if region { call.u64(3) as usize } else { 0 };
    let dst_y = if region { call.u64(4) as usize } else { 0 };
    let src_ptr = call.u64(if region { 6 } else { 2 }) as usize;
    let dst = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|r| r.get(&dst_ptr).copied());
    let src = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|r| r.get(&src_ptr).copied());
    if let (Some(dst), Some(src)) = (dst, src) {
        if matches!(dst.kind, D3d11ResourceKind::Buffer)
            && matches!(src.kind, D3d11ResourceKind::Buffer)
        {
            let byte_count = dst.backing_size.min(src.backing_size);
            let mut bytes = vec![0; byte_count];
            if state.host.read(src.backing, &mut bytes).is_ok() {
                let _ = state.host.write(dst.backing, &bytes);
            }
        } else if matches!(dst.kind, D3d11ResourceKind::Texture2D)
            && matches!(src.kind, D3d11ResourceKind::Texture2D)
            && dst.format == src.format
        {
            let bytes_per_pixel = match src.format {
                61 | 65 => 1usize,
                28 | 87 | 88 | 91 => 4,
                _ => 0,
            };
            if bytes_per_pixel != 0 {
                let mut left = 0usize;
                let mut top = 0usize;
                let mut right = src.width as usize;
                let mut bottom = src.height as usize;
                if region {
                    let box_ptr = call.u64(8) as usize;
                    if box_ptr != 0 {
                        let mut bounds = [0; 24];
                        if state.host.read(box_ptr, &mut bounds).is_err() {
                            call.set_return_u64(0);
                            return;
                        }
                        left = u32::from_le_bytes(bounds[0..4].try_into().unwrap()) as usize;
                        top = u32::from_le_bytes(bounds[4..8].try_into().unwrap()) as usize;
                        right = u32::from_le_bytes(bounds[12..16].try_into().unwrap()) as usize;
                        bottom = u32::from_le_bytes(bounds[16..20].try_into().unwrap()) as usize;
                    }
                }
                left = left.min(src.width as usize);
                top = top.min(src.height as usize);
                right = right.min(src.width as usize).max(left);
                bottom = bottom.min(src.height as usize).max(top);
                let copy_width = (right - left).min((dst.width as usize).saturating_sub(dst_x));
                let copy_height = (bottom - top).min((dst.height as usize).saturating_sub(dst_y));
                let row_bytes = copy_width.saturating_mul(bytes_per_pixel);
                let src_x_bytes = left.saturating_mul(bytes_per_pixel);
                let dst_x_bytes = dst_x.saturating_mul(bytes_per_pixel);
                let mut row = vec![0; row_bytes];
                for y in 0..copy_height {
                    let src_offset = (top + y)
                        .saturating_mul(src.pitch as usize)
                        .saturating_add(src_x_bytes);
                    let dst_offset = (dst_y + y)
                        .saturating_mul(dst.pitch as usize)
                        .saturating_add(dst_x_bytes);
                    if src_offset.saturating_add(row_bytes) > src.backing_size
                        || dst_offset.saturating_add(row_bytes) > dst.backing_size
                        || state.host.read(src.backing + src_offset, &mut row).is_err()
                        || state.host.write(dst.backing + dst_offset, &row).is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
    call.set_return_u64(0);
}

fn d3d11_update_resource<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let resource_ptr = call.u64(1) as usize;
    let dst_box_ptr = call.u64(3) as usize;
    let source = call.u64(4) as usize;
    let pitch = call.u64(5) as u32 as usize;
    let Some(resource) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|r| r.get(&resource_ptr).copied())
    else {
        call.set_return_u64(0);
        return;
    };
    if source == 0 {
        call.set_return_u64(0);
        return;
    }
    // UpdateSubresource's source pointer always addresses the first byte of
    // the update region. When DstBox is non-null, that region is copied into
    // the corresponding destination offset; it is not a full-resource upload.
    // FireMonkey uploads individual glyph masks into a shared atlas this way.
    let mut update_box = [0u8; 24];
    let region = if dst_box_ptr != 0 {
        if state.host.read(dst_box_ptr, &mut update_box).is_err() {
            call.set_return_u64(0);
            return;
        }
        Some(std::array::from_fn::<u32, 6, _>(|i| {
            u32::from_le_bytes(update_box[i * 4..i * 4 + 4].try_into().unwrap())
        }))
    } else {
        None
    };
    if d3d11_trace_enabled(state) {
        static UPDATE_LOGS: AtomicU64 = AtomicU64::new(0);
        if UPDATE_LOGS.fetch_add(1, Ordering::Relaxed) < 128 {
            eprintln!(
                "D3D11-UPDATE resource={resource_ptr:#x} kind={:?} size={}x{} fmt={} pitch={pitch} box={region:?}",
                resource.kind, resource.width, resource.height, resource.format
            );
        }
    }
    if matches!(resource.kind, D3d11ResourceKind::Buffer) {
        let (left, right) = region
            .map(|bounds| (bounds[0] as usize, bounds[3] as usize))
            .unwrap_or((0, resource.backing_size));
        let Some(length) = right.checked_sub(left) else {
            call.set_return_u64(0);
            return;
        };
        if right > resource.backing_size {
            call.set_return_u64(0);
            return;
        }
        let mut bytes = vec![0; length];
        if state.host.read(source, &mut bytes).is_ok() {
            let _ = state.host.write(resource.backing + left, &bytes);
        }
    } else {
        let (left, top, right, bottom) = region
            .map(|bounds| (bounds[0], bounds[1], bounds[3], bounds[4]))
            .unwrap_or((0, 0, resource.width, resource.height));
        let Some(width) = right.checked_sub(left).map(|value| value as usize) else {
            call.set_return_u64(0);
            return;
        };
        let Some(height) = bottom.checked_sub(top).map(|value| value as usize) else {
            call.set_return_u64(0);
            return;
        };
        if right > resource.width || bottom > resource.height {
            call.set_return_u64(0);
            return;
        }
        let bytes_per_pixel = if resource.format == 65 || resource.format == 61 {
            1
        } else {
            4
        };
        let row_bytes = width.saturating_mul(bytes_per_pixel);
        let source_pitch = if pitch == 0 { row_bytes } else { pitch };
        if source_pitch < row_bytes {
            call.set_return_u64(0);
            return;
        }
        let mut row = vec![0; row_bytes];
        let dst_x_bytes = (left as usize).saturating_mul(bytes_per_pixel);
        for y in 0..height {
            if state
                .host
                .read(source + y * source_pitch, &mut row)
                .is_err()
            {
                break;
            }
            let dst_offset = (top as usize + y)
                .saturating_mul(resource.pitch as usize)
                .saturating_add(dst_x_bytes);
            if dst_offset.saturating_add(row_bytes) > resource.backing_size {
                break;
            }
            let _ = state.host.write(resource.backing + dst_offset, &row);
        }
    }
    call.set_return_u64(0);
}

fn d3d11_allocate_resource<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    device: usize,
    kind: D3d11ResourceKind,
    width: u32,
    height: u32,
    format: u32,
    pitch: u32,
    desc: [u8; 44],
    backing_size: usize,
) -> Option<usize> {
    let backing_size = backing_size.max(1);
    let pages = backing_size.div_ceil(PAGE_SIZE);
    let allocation_size = PAGE_SIZE.checked_mul(pages.checked_add(1)?)?;
    let reservation = state.space.reserve(None, allocation_size).ok()?;
    let base = reservation.base;
    if state
        .space
        .commit(base, allocation_size, Protection::READ_WRITE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    let object = base + 0x100;
    let backing = base + PAGE_SIZE;
    let resource_vtable = device + 0x900;
    if state
        .host
        .write(object, &(resource_vtable as u64).to_le_bytes())
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    let resource = D3d11Resource {
        kind,
        backing,
        backing_size,
        width,
        height,
        format,
        pitch,
        device,
        desc,
    };
    state.d3d11_resources.lock().ok()?.insert(object, resource);
    Some(object)
}

fn d3d11_create_buffer<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    device: usize,
    call: &mut ImportCall,
) {
    let desc_ptr = call.u64(1) as usize;
    let initial_data_ptr = call.u64(2) as usize;
    let output = call.u64(3) as usize;
    if desc_ptr == 0 || output == 0 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let mut desc = [0; 24];
    if state.host.read(desc_ptr, &mut desc).is_err() {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let size = u32::from_le_bytes(desc[0..4].try_into().unwrap()) as usize;
    let usage = u32::from_le_bytes(desc[4..8].try_into().unwrap());
    let bind_flags = u32::from_le_bytes(desc[8..12].try_into().unwrap());
    let cpu_access_flags = u32::from_le_bytes(desc[12..16].try_into().unwrap());
    let misc_flags = u32::from_le_bytes(desc[16..20].try_into().unwrap());
    let structure_stride = u32::from_le_bytes(desc[20..24].try_into().unwrap());
    if size == 0 || size > 64 * 1024 * 1024 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    if d3d11_trace_enabled(state) {
        static BUFFER_LOGS: AtomicU64 = AtomicU64::new(0);
        let sample = BUFFER_LOGS.fetch_add(1, Ordering::Relaxed);
        if sample < 512 {
            eprintln!(
                "D3D11-BUFFER-CREATE sample={sample} bytes={size} usage={usage} bind={bind_flags:#x} cpu={cpu_access_flags:#x} misc={misc_flags:#x} stride={structure_stride} initial_data={:#x}",
                initial_data_ptr
            );
        }
    }
    let mut full_desc = [0; 44];
    full_desc[..24].copy_from_slice(&desc);
    let Some(object) = d3d11_allocate_resource(
        state,
        device,
        D3d11ResourceKind::Buffer,
        0,
        0,
        0,
        0,
        full_desc,
        size,
    ) else {
        call.set_return_u64(0x8007_000e);
        return;
    };
    if initial_data_ptr != 0 {
        let mut initial = [0; 16];
        if state.host.read(initial_data_ptr, &mut initial).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let source = u64::from_le_bytes(initial[..8].try_into().unwrap()) as usize;
        if source != 0 {
            let mut bytes = vec![0; size];
            if state.host.read(source, &mut bytes).is_err()
                || state
                    .host
                    .write(
                        state.d3d11_resources.lock().unwrap()[&object].backing,
                        &bytes,
                    )
                    .is_err()
            {
                call.set_return_u64(0x8007_0057);
                return;
            }
        }
    }
    let _ = state.host.write(output, &(object as u64).to_le_bytes());
    call.set_return_u64(0);
}

fn d3d11_create_texture2d<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    device: usize,
    call: &mut ImportCall,
) {
    let desc_ptr = call.u64(1) as usize;
    let initial_data_ptr = call.u64(2) as usize;
    let output = call.u64(3) as usize;
    if desc_ptr == 0 || output == 0 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let mut desc = [0; 44];
    if state.host.read(desc_ptr, &mut desc).is_err() {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let width = u32::from_le_bytes(desc[0..4].try_into().unwrap());
    let height = u32::from_le_bytes(desc[4..8].try_into().unwrap());
    let mip_levels = u32::from_le_bytes(desc[8..12].try_into().unwrap());
    let array_size = u32::from_le_bytes(desc[12..16].try_into().unwrap());
    let format = u32::from_le_bytes(desc[16..20].try_into().unwrap());
    let sample_count = u32::from_le_bytes(desc[20..24].try_into().unwrap());
    let usage = u32::from_le_bytes(desc[28..32].try_into().unwrap());
    let bind_flags = u32::from_le_bytes(desc[32..36].try_into().unwrap());
    let cpu_access_flags = u32::from_le_bytes(desc[36..40].try_into().unwrap());
    let bpp = match format {
        61 | 65 => 1, // R8_UNORM / A8_UNORM
        28 | 87 | 88 | 91 => 4,
        _ => 0,
    };
    let pitch = width.saturating_mul(bpp);
    let size = (pitch as usize).saturating_mul(height as usize);
    if d3d11_trace_enabled(state) {
        static TEXTURE_LOGS: AtomicU64 = AtomicU64::new(0);
        let sample = TEXTURE_LOGS.fetch_add(1, Ordering::Relaxed);
        if sample < 512 {
            let (initial_source, initial_pitch, initial_slice_pitch) = if initial_data_ptr == 0 {
                (0, 0, 0)
            } else {
                let mut data = [0; 16];
                if state.host.read(initial_data_ptr, &mut data).is_ok() {
                    (
                        u64::from_le_bytes(data[..8].try_into().unwrap()) as usize,
                        u32::from_le_bytes(data[8..12].try_into().unwrap()),
                        u32::from_le_bytes(data[12..16].try_into().unwrap()),
                    )
                } else {
                    (usize::MAX, 0, 0)
                }
            };
            eprintln!(
                "D3D11-TEXTURE-CREATE sample={sample} size={width}x{height} mips={mip_levels} array={array_size} fmt={format} samples={sample_count} usage={usage} bind={bind_flags:#x} cpu={cpu_access_flags:#x} initial={initial_source:#x} initial_pitch={initial_pitch} initial_slice={initial_slice_pitch} row_pitch={pitch} bytes={size}"
            );
        }
    }
    if width == 0 || height == 0 || bpp == 0 || size == 0 || size > 64 * 1024 * 1024 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let Some(object) = d3d11_allocate_resource(
        state,
        device,
        D3d11ResourceKind::Texture2D,
        width,
        height,
        format,
        pitch,
        desc,
        size,
    ) else {
        call.set_return_u64(0x8007_000e);
        return;
    };
    if initial_data_ptr != 0 {
        let mut subresource = [0; 16];
        if state.host.read(initial_data_ptr, &mut subresource).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let source = u64::from_le_bytes(subresource[..8].try_into().unwrap()) as usize;
        let source_pitch = u32::from_le_bytes(subresource[8..12].try_into().unwrap()) as usize;
        if source != 0 && source_pitch >= pitch as usize {
            let mut row = vec![0; pitch as usize];
            let backing = state.d3d11_resources.lock().unwrap()[&object].backing;
            for y in 0..height as usize {
                if state
                    .host
                    .read(source + y * source_pitch, &mut row)
                    .is_err()
                    || state
                        .host
                        .write(backing + y * pitch as usize, &row)
                        .is_err()
                {
                    call.set_return_u64(0x8007_0057);
                    return;
                }
            }
        }
    }
    let _ = state.host.write(output, &(object as u64).to_le_bytes());
    call.set_return_u64(0);
}

fn d3d11_create_view<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    device: usize,
    method: usize,
    call: &mut ImportCall,
) {
    let resource = call.u64(1) as usize;
    let output = call.u64(3) as usize;
    if output == 0
        || !state
            .d3d11_resources
            .lock()
            .is_ok_and(|r| r.contains_key(&resource))
    {
        if output != 0 {
            let _ = state.host.write(output, &0u64.to_le_bytes());
        }
        call.set_return_u64(0x8007_0057);
        return;
    }
    let reservation = match state.space.reserve(None, PAGE_SIZE) {
        Ok(reservation) => reservation,
        Err(_) => {
            call.set_return_u64(0x8007_000e);
            return;
        }
    };
    let base = reservation.base;
    if state
        .space
        .commit(base, PAGE_SIZE, Protection::READ_WRITE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        call.set_return_u64(0x8007_000e);
        return;
    }
    let object = base + 0x100;
    if state
        .host
        .write(object, &((device + 0x900) as u64).to_le_bytes())
        .is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        let _ = state.space.release(base);
        call.set_return_u64(0x8007_0057);
        return;
    }
    let kind = if method == 7 { 1 } else { 2 };
    if let Ok(mut views) = state.d3d11_views.lock() {
        views.insert(object, D3d11View { resource, kind });
    }
    call.set_return_u64(0);
}

fn d3d11_resource_method<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    index: usize,
    call: &mut ImportCall,
) {
    let object = call.u64(0) as usize;
    let resource = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|r| r.get(&object).copied());
    if resource.is_none() {
        let view = state
            .d3d11_views
            .lock()
            .ok()
            .and_then(|r| r.get(&object).copied());
        let child = state
            .d3d11_children
            .lock()
            .ok()
            .and_then(|r| r.get(&object).cloned());
        if let Some(child) = child {
            match index {
                0 => {
                    let iid_ptr = call.u64(1) as usize;
                    let output = call.u64(2) as usize;
                    let mut iid = [0; 16];
                    if iid_ptr == 0 || output == 0 {
                        call.set_return_u64(0x8000_4003);
                    } else if state.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(0x8000_4002);
                    } else if iid == IID_IUNKNOWN
                        || iid == IID_ID3D11_DEVICE_CHILD
                        || match child.kind {
                            11 => iid == IID_ID3D11_INPUT_LAYOUT,
                            12 => iid == IID_ID3D11_VERTEX_SHADER,
                            15 => iid == IID_ID3D11_PIXEL_SHADER,
                            20 => iid == IID_ID3D11_BLEND_STATE,
                            27 => iid == IID_ID3D11_BLEND_STATE || iid == IID_ID3D11_BLEND_STATE1,
                            21 => iid == IID_ID3D11_DEPTH_STENCIL_STATE,
                            22 => iid == IID_ID3D11_RASTERIZER_STATE,
                            23 => iid == IID_ID3D11_SAMPLER_STATE,
                            24 => iid == IID_ID3D11_QUERY,
                            _ => false,
                        }
                    {
                        let _ = state.host.write(output, &(object as u64).to_le_bytes());
                        call.set_return_u64(0);
                    } else {
                        let _ = state.host.write(output, &0u64.to_le_bytes());
                        call.set_return_u64(0x8000_4002);
                    }
                }
                1 | 2 => call.set_return_u64(1),
                3 => {
                    let output = call.u64(1) as usize;
                    let device = state
                        .d3d11_objects
                        .lock()
                        .ok()
                        .and_then(|o| *o)
                        .map(|o| o.0)
                        .unwrap_or(0);
                    if output != 0
                        && state
                            .host
                            .write(output, &(device as u64).to_le_bytes())
                            .is_ok()
                    {
                        call.set_return_u64(0);
                    } else {
                        call.set_return_u64(0x8000_4003);
                    }
                }
                7 => call.set_return_u64(child.kind as u64),
                _ => call.set_return_u64(0),
            }
            return;
        }
        let Some(view) = view else {
            call.set_return_u64(0x8000_4005);
            return;
        };
        match index {
            0 => {
                let iid_ptr = call.u64(1) as usize;
                let output = call.u64(2) as usize;
                let mut iid = [0; 16];
                if iid_ptr == 0 || output == 0 {
                    call.set_return_u64(0x8000_4003);
                } else if state.host.read(iid_ptr, &mut iid).is_err() {
                    call.set_return_u64(0x8000_4002);
                } else {
                    let specific = if view.kind == 1 {
                        IID_ID3D11_SHADER_RESOURCE_VIEW
                    } else {
                        IID_ID3D11_RENDER_TARGET_VIEW
                    };
                    if iid == IID_IUNKNOWN
                        || iid == IID_ID3D11_DEVICE_CHILD
                        || iid == IID_ID3D11_VIEW
                        || iid == specific
                    {
                        let _ = state.host.write(output, &(object as u64).to_le_bytes());
                        call.set_return_u64(0);
                    } else {
                        let _ = state.host.write(output, &0u64.to_le_bytes());
                        call.set_return_u64(0x8000_4002);
                    }
                }
            }
            1 | 2 => call.set_return_u64(1),
            3 => {
                let output = call.u64(1) as usize;
                if output != 0
                    && state
                        .host
                        .write(
                            output,
                            &(state
                                .d3d11_objects
                                .lock()
                                .ok()
                                .and_then(|o| *o)
                                .map(|o| o.0)
                                .unwrap_or(0) as u64)
                                .to_le_bytes(),
                        )
                        .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8000_4003);
                }
            }
            7 => {
                let output = call.u64(1) as usize;
                if output != 0
                    && state
                        .host
                        .write(output, &(view.resource as u64).to_le_bytes())
                        .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8000_4003);
                }
            }
            8 => {
                let output = call.u64(1) as usize;
                if output != 0 {
                    let _ = state.host.write(output, &[0; 32]);
                }
                call.set_return_u64(0);
            }
            _ => call.set_return_u64(0),
        }
        return;
    }
    let resource = resource.unwrap();
    match index {
        0 => {
            let iid_ptr = call.u64(1) as usize;
            let output = call.u64(2) as usize;
            let mut iid = [0; 16];
            if iid_ptr == 0 || output == 0 {
                call.set_return_u64(0x8000_4003);
            } else if state.host.read(iid_ptr, &mut iid).is_err() {
                call.set_return_u64(0x8000_4002);
            } else {
                let specific = match resource.kind {
                    D3d11ResourceKind::Buffer => IID_ID3D11_BUFFER,
                    D3d11ResourceKind::Texture2D => IID_ID3D11_TEXTURE2D,
                };
                if d3d11_trace_enabled(state) {
                    eprintln!("D3D11-RESOURCE-QI object={object:#x} iid={iid:02x?}");
                }
                if iid == IID_IUNKNOWN
                    || iid == IID_ID3D11_DEVICE_CHILD
                    || iid == IID_ID3D11_RESOURCE
                    || iid == IID_IDXGI_RESOURCE
                    || iid == specific
                {
                    if state
                        .host
                        .write(output, &(object as u64).to_le_bytes())
                        .is_ok()
                    {
                        call.set_return_u64(0);
                    } else {
                        call.set_return_u64(0x8000_4003);
                    }
                } else {
                    let _ = state.host.write(output, &0u64.to_le_bytes());
                    call.set_return_u64(0x8000_4002);
                }
            }
        }
        1 | 2 => call.set_return_u64(1),
        3 => {
            let output = call.u64(1) as usize;
            if output != 0
                && state
                    .host
                    .write(output, &(resource.device as u64).to_le_bytes())
                    .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4003);
            }
        }
        4..=6 => call.set_return_u64(0x8000_4001),
        7 => call.set_return_u64(match resource.kind {
            D3d11ResourceKind::Buffer => 1,
            D3d11ResourceKind::Texture2D => 3,
        }),
        8 => call.set_return_u64(0),
        9 => call.set_return_u64(0),
        10 => {
            let output = call.u64(1) as usize;
            let size = if matches!(resource.kind, D3d11ResourceKind::Buffer) {
                24
            } else {
                44
            };
            if output != 0 && state.host.write(output, &resource.desc[..size]).is_ok() {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4003);
            }
        }
        _ => call.set_return_u64(0),
    }
}

fn d3d11_create_child<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    device: usize,
    method: usize,
    call: &mut ImportCall,
) {
    let (output_index, desc_arg, desc_size, code_arg, code_len_arg) = match method {
        11 => (5, 1, (call.u64(2) as usize).min(64) * 32, 3, 4), // InputLayout
        12..=13 | 15..=18 => (4, 0, 0, 1, 2),
        14 => (9, 0, 0, 1, 2),
        19 => (1, 0, 0, 0, 0),
        20..=27 => {
            let size = match method {
                20 => 264,
                21 => 52,
                22 => 40,
                23 => 52,
                24 => 8, // D3D11_QUERY_DESC
                27 => 328,
                _ => 32,
            };
            (2, 1, size, 0, 0)
        }
        _ => {
            call.set_return_u64(0x8000_4001);
            return;
        }
    };
    let output = call.u64(output_index) as usize;
    if output == 0 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let reservation = match state.space.reserve(None, PAGE_SIZE) {
        Ok(reservation) => reservation,
        Err(_) => {
            call.set_return_u64(0x8007_000e);
            return;
        }
    };
    let base = reservation.base;
    if state
        .space
        .commit(base, PAGE_SIZE, Protection::READ_WRITE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        call.set_return_u64(0x8007_000e);
        return;
    }
    let object = base + 0x100;
    if state
        .host
        .write(object, &((device + 0x900) as u64).to_le_bytes())
        .is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        let _ = state.space.release(base);
        call.set_return_u64(0x8007_0057);
        return;
    }
    let mut desc = vec![0; desc_size];
    if desc_size != 0
        && (call.u64(desc_arg) == 0
            || state
                .host
                .read(call.u64(desc_arg) as usize, &mut desc)
                .is_err())
    {
        call.set_return_u64(0x8007_0057);
        return;
    }
    if method == 27 {
        // D3D11_BLEND_DESC1 inserts LogicOpEnable into each render-target
        // descriptor. Normalize RT0 into D3D11_BLEND_DESC layout for blending.
        let d3d11_1 = desc;
        desc = vec![0; 40];
        desc[..8].copy_from_slice(&d3d11_1[..8]);
        desc[8..12].copy_from_slice(&d3d11_1[8..12]);
        desc[12..16].copy_from_slice(&d3d11_1[16..20]);
        desc[16..20].copy_from_slice(&d3d11_1[20..24]);
        desc[20..24].copy_from_slice(&d3d11_1[24..28]);
        desc[24..28].copy_from_slice(&d3d11_1[28..32]);
        desc[28..32].copy_from_slice(&d3d11_1[32..36]);
        desc[32..36].copy_from_slice(&d3d11_1[36..40]);
        desc[36] = d3d11_1[44];
    }
    let code_len = if code_len_arg == 0 {
        0
    } else {
        (call.u64(code_len_arg) as usize).min(128 * 1024)
    };
    let mut bytecode = vec![0; code_len];
    if code_len != 0
        && (call.u64(code_arg) == 0
            || state
                .host
                .read(call.u64(code_arg) as usize, &mut bytecode)
                .is_err())
    {
        call.set_return_u64(0x8007_0057);
        return;
    }
    if let Ok(mut children) = state.d3d11_children.lock() {
        children.insert(
            object,
            D3d11Child {
                kind: method as u32,
                desc,
                bytecode,
            },
        );
    }
    call.set_return_u64(0);
}

fn d3d11_map<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let resource_ptr = call.u64(1) as usize;
    let map_type = call.u64(3) as u32;
    let output = call.u64(5) as usize;
    let Some(resource) = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|r| r.get(&resource_ptr).copied())
    else {
        call.set_return_u64(0x8007_0057);
        return;
    };
    let mut mapped = [0; 16];
    mapped[..8].copy_from_slice(&(resource.backing as u64).to_le_bytes());
    mapped[8..12].copy_from_slice(&resource.pitch.to_le_bytes());
    mapped[12..16].copy_from_slice(&(resource.pitch.saturating_mul(resource.height)).to_le_bytes());
    if output != 0 && state.host.write(output, &mapped).is_ok() {
        if d3d11_trace_enabled(state) {
            static MAP_LOGS: AtomicU64 = AtomicU64::new(0);
            let sample = MAP_LOGS.fetch_add(1, Ordering::Relaxed);
            if sample < 512 {
                eprintln!(
                    "D3D11-MAP sample={sample} resource={resource_ptr:#x} kind={:?} type={map_type} backing={:#x} bytes={} row_pitch={} depth_pitch={} output={output:#x}",
                    resource.kind,
                    resource.backing,
                    resource.backing_size,
                    resource.pitch,
                    resource.pitch.saturating_mul(resource.height),
                );
            }
        }
        call.set_return_u64(0);
    } else {
        call.set_return_u64(0x8007_0057);
    }
}

fn d3d11_unmap<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let resource_ptr = call.u64(1) as usize;
    let resource = state
        .d3d11_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&resource_ptr).copied());
    let resource = resource.filter(|resource| {
        matches!(resource.kind, D3d11ResourceKind::Texture2D)
            && resource.width == 216
            && resource.height >= 388
    });
    if d3d11_trace_enabled(state) {
        if let Some(resource) = resource {
            static ATLAS_DUMPS: AtomicU64 = AtomicU64::new(0);
            let sample = ATLAS_DUMPS.fetch_add(1, Ordering::Relaxed);
            if sample < 16 {
                let mut pixels = vec![0; resource.backing_size];
                if state.host.read(resource.backing, &mut pixels).is_ok() {
                    let mut ppm =
                        format!("P6\n{} {}\n255\n", resource.width, resource.height).into_bytes();
                    let mut alpha =
                        format!("P5\n{} {}\n255\n", resource.width, resource.height).into_bytes();
                    for y in 0..resource.height as usize {
                        let row = y * resource.pitch as usize;
                        for x in 0..resource.width as usize {
                            let offset = row + x * 4;
                            if offset + 4 > pixels.len() {
                                break;
                            }
                            ppm.extend_from_slice(&[
                                pixels[offset + 2],
                                pixels[offset + 1],
                                pixels[offset],
                            ]);
                            alpha.push(pixels[offset + 3]);
                        }
                    }
                    let _ = std::fs::write(format!("/tmp/rm12-d3d11-atlas-{sample}.ppm"), ppm);
                    let _ =
                        std::fs::write(format!("/tmp/rm12-d3d11-atlas-{sample}-alpha.pgm"), alpha);
                    eprintln!(
                    "D3D11-ATLAS-DUMP sample={sample} resource={resource_ptr:#x} size={}x{} pitch={} bytes={}",
                    resource.width,
                    resource.height,
                    resource.pitch,
                    resource.backing_size,
                );
                }
            }
        }
    }
    call.set_return_u64(0);
}

fn d3d11_check_feature_support<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let feature = call.u64(1) as u32;
    let output = call.u64(2) as usize;
    let size = call.u64(3) as usize;
    let expected_size = match feature {
        5 => 56,  // D3D11_FEATURE_DATA_D3D11_OPTIONS
        14 => 32, // D3D11_FEATURE_DATA_D3D11_OPTIONS2
        15 => 4,  // D3D11_FEATURE_DATA_D3D11_OPTIONS3
        _ => {
            call.set_return_u64(0x8000_4001); // E_NOTIMPL
            return;
        }
    };
    if output == 0 || size != expected_size {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
        return;
    }
    let mut data = vec![0; expected_size];
    if feature == 5 {
        // Match Wine's reported support: partial/offset constant-buffer
        // updates and no-overwrite mapping for dynamic constant/SRV buffers.
        for field in 6..10 {
            data[field * 4..field * 4 + 4].copy_from_slice(&1i32.to_le_bytes());
        }
    }
    if state.host.write(output, &data).is_ok() {
        call.set_return_u64(0);
    } else {
        call.set_return_u64(0x8000_4003); // E_POINTER
    }
}

fn d3d11_get_query_data<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let query = call.u64(1) as usize;
    let output = call.u64(2) as usize;
    let size = call.u64(3) as usize;
    let query_desc = state
        .d3d11_children
        .lock()
        .ok()
        .and_then(|children| children.get(&query).cloned())
        .filter(|child| child.kind == 24)
        .and_then(|child| child.desc.get(..4).map(|bytes| bytes.to_vec()));
    let Some(query_type) = query_desc.map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
    else {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
        return;
    };
    if query_type != 8 || (output == 0 && size != 0) || (output != 0 && size < 4) {
        call.set_return_u64(0x8007_0057);
        return;
    }
    // The software renderer executes its work synchronously, so an EVENT
    // query is signalled by the time End returns.
    if output != 0 && state.host.write(output, &1u32.to_le_bytes()).is_err() {
        call.set_return_u64(0x8007_0057);
    } else {
        call.set_return_u64(0); // S_OK: the event has completed.
    }
}

const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IDXGIOBJECT: [u8; 16] = [
    0xb8, 0x2f, 0xc2, 0xae, 0xf3, 0x76, 0x39, 0x46, 0x9b, 0xe0, 0x28, 0xeb, 0x43, 0xa6, 0x7a, 0x2e,
];
const IID_IDXGIDEVICE: [u8; 16] = [
    0xfa, 0x77, 0xec, 0x54, 0x77, 0x13, 0xe6, 0x44, 0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c,
];
const IID_IDXGIADAPTER: [u8; 16] = [
    0xe1, 0xe7, 0x11, 0x24, 0xac, 0x12, 0xcf, 0x4c, 0xbd, 0x14, 0x97, 0x98, 0xe8, 0x53, 0x4d, 0xc0,
];
const IID_IDXGIFACTORY: [u8; 16] = [
    0xec, 0x66, 0x71, 0x7b, 0xc7, 0x21, 0xae, 0x44, 0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69,
];
const IID_ID3D10DEVICE: [u8; 16] = [
    0x0f, 0x4c, 0x7e, 0x9b, 0x2c, 0x34, 0x06, 0x41, 0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0,
];

fn d3d10_get_parent<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    requested_iid: &[u8; 16],
    parent: usize,
) {
    let iid_ptr = call.u64(1) as usize;
    let output = call.u64(2) as usize;
    let mut iid = [0u8; 16];
    if iid_ptr == 0 || output == 0 {
        call.set_return_u64(0x8000_4003); // E_POINTER
    } else if state.host.read(iid_ptr, &mut iid).is_err() || &iid != requested_iid {
        let _ = state.host.write(output, &0u64.to_le_bytes());
        call.set_return_u64(0x8000_4002); // E_NOINTERFACE
    } else if state
        .host
        .write(output, &(parent as u64).to_le_bytes())
        .is_err()
    {
        call.set_return_u64(0x8000_4003); // E_POINTER
    } else {
        call.set_return_u64(0);
    }
}

fn d3d10_query_interface<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    interfaces: &[(&[u8; 16], usize)],
) {
    let iid_ptr = call.u64(1) as usize;
    let output = call.u64(2) as usize;
    let mut iid = [0u8; 16];
    if iid_ptr == 0 || output == 0 {
        call.set_return_u64(0x8000_4003); // E_POINTER
        return;
    }
    if state.host.read(iid_ptr, &mut iid).is_err() {
        let _ = state.host.write(output, &0u64.to_le_bytes());
        call.set_return_u64(0x8000_4002); // E_NOINTERFACE
        return;
    }
    let Some((_, object)) = interfaces.iter().find(|(supported, _)| **supported == iid) else {
        let _ = state.host.write(output, &0u64.to_le_bytes());
        call.set_return_u64(0x8000_4002); // E_NOINTERFACE
        return;
    };
    if state
        .host
        .write(output, &(*object as u64).to_le_bytes())
        .is_err()
    {
        call.set_return_u64(0x8000_4003); // E_POINTER
    } else {
        call.set_return_u64(0);
    }
}

/// Build the single shared guest `ID3D10Device`/`ID3D10Device1` object used
/// to answer `D3D10CreateDevice`/`D3D10CreateDevice1`. RootsMagic 12 only
/// calls these to "determine D3D support level" when opening a second
/// top-level window (its main window never probes D3D10 at all, going
/// straight to D3D9) — confirmed live, no method beyond `QueryInterface`/
/// `AddRef`/`Release` observed called yet, so every other vtable slot
/// (every index up to `ID3D10Device1`'s full 117, the stable count since
/// Direct3D 10's 2006 introduction: `ID3D10Device`'s 116 plus
/// `ID3D10Device1::GetFeatureLevel`) is left on the same shared
/// "xor eax,eax; ret" S_OK stub `d3d9_factory` uses for its own unmapped
/// slots, exactly as unqualified as D3D9's own sparse coverage started.
fn d3d10_device<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>) -> Option<usize> {
    const METHOD_COUNT: usize = 117;
    static LOGGED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

    let mut stored = state.d3d10_device.lock().ok()?;
    if let Some(object) = *stored {
        return Some(object);
    }
    let reservation = state.space.reserve(None, PAGE_SIZE * 2).ok()?;
    let base = reservation.base;
    if state
        .space
        .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }

    let object = base + 0x100;
    let vtable = base + 0x200;
    let dxgi_device = base + 0x300;
    let dxgi_device_vtable = base + 0x400;
    let adapter = base + 0x500;
    let adapter_vtable = base + 0x600;
    let factory = base + 0x700;
    let factory_vtable = base + 0x800;
    let mut code = vec![0x31, 0xc0, 0xc3]; // xor eax,eax; ret (S_OK)
    let mut methods = vec![base + PAGE_SIZE; METHOD_COUNT];
    let query = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            d3d10_query_interface(
                &state,
                call,
                &[
                    (&IID_IUNKNOWN, object),
                    (&IID_ID3D10DEVICE, object),
                    (&IID_IDXGIOBJECT, dxgi_device),
                    (&IID_IDXGIDEVICE, dxgi_device),
                ],
            );
        }
    });
    let count = d3d9_entry(state, base, &mut code, 1, |call| call.set_return_u64(1));
    methods[0] = query;
    methods[1] = count;
    methods[2] = count;

    // RootsMagic queries this device for IDXGIDevice and then calls
    // IDXGIObject::GetParent. That interface needs its own vtable; treating
    // its slot 6 as this D3D10 device's PSSetSamplers caused the invalid call.
    let weak = Arc::downgrade(state);
    let d3d10_trace = graphics_trace(state);
    for (index, method) in methods.iter_mut().enumerate().skip(3) {
        let weak = weak.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            let slot = index / 64;
            let bit = 1u64 << (index % 64);
            if d3d10_trace && LOGGED[slot].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                let args = (0..10)
                    .map(|argument| format!("{:#x}", call.u64(argument)))
                    .collect::<Vec<_>>();
                eprintln!("D3D10-DEVICE method={index} args={args:?}");
            }
            if weak.upgrade().is_some() {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4005);
            }
        }));
        *method = base + PAGE_SIZE + code.len();
        code.extend_from_slice(&entry.stub());
        state
            .graphics_entries
            .lock()
            .expect("graphics entries mutex")
            .push(entry);
    }

    let mut dxgi_methods = vec![base + PAGE_SIZE; 15]; // IDXGIDevice vtable
    dxgi_methods[0] = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            if let Some(state) = weak.upgrade() {
                d3d10_query_interface(
                    &state,
                    call,
                    &[
                        (&IID_IUNKNOWN, dxgi_device),
                        (&IID_IDXGIOBJECT, dxgi_device),
                        (&IID_IDXGIDEVICE, dxgi_device),
                    ],
                );
            }
        }
    });
    dxgi_methods[1] = count;
    dxgi_methods[2] = count;
    dxgi_methods[6] = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            if let Some(state) = weak.upgrade() {
                d3d10_get_parent(&state, call, &IID_IDXGIADAPTER, adapter);
            }
        }
    });
    dxgi_methods[7] = d3d9_entry(state, base, &mut code, 2, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(1) as usize;
            if output != 0
                && state
                    .host
                    .write(output, &(adapter as u64).to_le_bytes())
                    .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8000_4003);
            }
        }
    });

    let mut adapter_methods = vec![base + PAGE_SIZE; 10]; // IDXGIAdapter vtable
    adapter_methods[0] = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            if let Some(state) = weak.upgrade() {
                d3d10_query_interface(
                    &state,
                    call,
                    &[
                        (&IID_IUNKNOWN, adapter),
                        (&IID_IDXGIOBJECT, adapter),
                        (&IID_IDXGIADAPTER, adapter),
                    ],
                );
            }
        }
    });
    adapter_methods[1] = count;
    adapter_methods[2] = count;
    adapter_methods[6] = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            if let Some(state) = weak.upgrade() {
                d3d10_get_parent(&state, call, &IID_IDXGIFACTORY, factory);
            }
        }
    });

    let mut factory_methods = vec![base + PAGE_SIZE; 8]; // IDXGIFactory vtable prefix
    factory_methods[0] = d3d9_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            if let Some(state) = weak.upgrade() {
                d3d10_query_interface(
                    &state,
                    call,
                    &[
                        (&IID_IUNKNOWN, factory),
                        (&IID_IDXGIOBJECT, factory),
                        (&IID_IDXGIFACTORY, factory),
                    ],
                );
            }
        }
    });
    factory_methods[1] = count;
    factory_methods[2] = count;

    let vtable_bytes = |addresses: &[usize]| {
        addresses
            .iter()
            .flat_map(|address| (*address as u64).to_le_bytes())
            .collect::<Vec<_>>()
    };
    if state
        .host
        .write(object, &(vtable as u64).to_le_bytes())
        .is_err()
        || state.host.write(vtable, &vtable_bytes(&methods)).is_err()
        || state
            .host
            .write(dxgi_device, &(dxgi_device_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(dxgi_device_vtable, &vtable_bytes(&dxgi_methods))
            .is_err()
        || state
            .host
            .write(adapter, &(adapter_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(adapter_vtable, &vtable_bytes(&adapter_methods))
            .is_err()
        || state
            .host
            .write(factory, &(factory_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(factory_vtable, &vtable_bytes(&factory_methods))
            .is_err()
        || state.host.write(base + PAGE_SIZE, &code).is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    *stored = Some(object);
    Some(object)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum D3d9ResourceKind {
    Texture,
    Surface,
    VertexBuffer,
    IndexBuffer,
    Shader,
    VertexDeclaration,
}

/// A created D3D9 resource's backing memory, found again from the object
/// pointer the guest binds with `SetStreamSource`/`SetIndices`/`SetTexture`.
/// `format` is the `D3DFORMAT` for a texture and the index width (16 vs 32
/// bit) for an index buffer; it is unused for other kinds.
#[derive(Clone, Copy)]
pub(crate) struct D3d9Resource {
    pub(crate) kind: D3d9ResourceKind,
    pub(crate) backing: usize,
    pub(crate) backing_size: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: u32,
    /// Bytes between texture rows as reported by LockRect. Tequila keeps
    /// textures tightly packed, with the format determining the row size.
    pub(crate) pitch: u32,
    /// COM reference count, starting at 1 for the reference `Create*`
    /// returned. `AddRef`/`Release` keep this real so a long session frees
    /// resources instead of leaking every one ever created.
    pub(crate) refcount: u32,
    /// Texture storage backing a surface returned from GetSurfaceLevel.
    pub(crate) parent_texture: Option<usize>,
    /// This pixel shader samples glyph-atlas alpha and modulates it by c0.
    pub(crate) alpha_mask_shader: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum D3d11ResourceKind {
    Buffer,
    Texture2D,
}

/// Guest-visible D3D11 buffer/texture storage. `backing` is stable guest
/// memory so Map/Unmap can expose it directly to the application.
#[derive(Clone, Copy, Debug)]
pub(crate) struct D3d11Resource {
    pub(crate) kind: D3d11ResourceKind,
    pub(crate) backing: usize,
    pub(crate) backing_size: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: u32,
    pub(crate) pitch: u32,
    pub(crate) device: usize,
    pub(crate) desc: [u8; 44],
}

#[derive(Clone, Debug, Default)]
pub(crate) struct D3d11RenderState {
    pub(crate) vertex_buffers: std::collections::HashMap<u32, (usize, u32, u32)>,
    pub(crate) index_buffer: Option<(usize, u32, u32)>,
    pub(crate) input_layout: usize,
    pub(crate) topology: u32,
    pub(crate) vertex_shader: usize,
    pub(crate) pixel_shader: usize,
    pub(crate) vertex_constant_buffers: std::collections::HashMap<u32, usize>,
    pub(crate) pixel_constant_buffers: std::collections::HashMap<u32, usize>,
    pub(crate) pixel_samplers: std::collections::HashMap<u32, usize>,
    pub(crate) shader_resources: std::collections::HashMap<u32, usize>,
    pub(crate) render_target: usize,
    pub(crate) blend_state: usize,
    pub(crate) blend_factor: [f32; 4],
    pub(crate) depth_stencil_state: usize,
    pub(crate) rasterizer_state: usize,
    pub(crate) viewports: Vec<[f32; 6]>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct D3d11View {
    pub(crate) resource: usize,
    pub(crate) kind: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct D3d11Child {
    pub(crate) kind: u32,
    pub(crate) desc: Vec<u8>,
    pub(crate) bytecode: Vec<u8>,
}

/// One `D3DVERTEXELEMENT9`: where a vertex attribute lives in a stream.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct D3d9VertexElement {
    pub(crate) offset: u16,
    pub(crate) decl_type: u8,
    pub(crate) usage: u8,
    pub(crate) usage_index: u8,
}

/// The device's drawing-relevant state: what `DrawIndexedPrimitive` reads to
/// turn bound buffers and a texture into pixels on the target window's
/// surface. Tequila does not interpret arbitrary vertex/pixel shader bytecode;
/// it models the observed FireMonkey glyph alpha shader explicitly.
/// FireMonkey's D3D9 2D canvas context feeds vertex positions already in the
/// target's pixel space (INFERRED from observed draw calls using small
/// integer-ish coordinates matching window size, not NDC), so positions are
/// used directly without applying a transform matrix.
/// The real, DPI-correct size to treat as this window's D3D9 backbuffer:
/// its current client rect, or a safe fallback if the window isn't known
/// yet. FireMonkey creates its device with a `BackBufferWidth`/`Height` of
/// `2x2` (confirmed live) — a placeholder — then calls `Reset` with the
/// real size once known; real D3D9 also auto-initializes the viewport to
/// the backbuffer size on `CreateDevice`/`Reset`, which a caller that never
/// explicitly calls `SetViewport` itself relies on. Both call sites use
/// this instead of trusting the guest's placeholder/requested size, since
/// Tequila always renders into a surface tied to the real window anyway.
fn real_backbuffer_size<'h, H: Host + Sync>(state: &ProcessState<'h, H>, hwnd: u64) -> (u32, u32) {
    state
        .windows
        .lock()
        .ok()
        .and_then(|w| w.client_rect(hwnd))
        .map(|r| (r.width().max(0) as u32, r.height().max(0) as u32))
        .filter(|&(w, h)| w > 0 && h > 0)
        .unwrap_or((1920, 1080))
}

pub(crate) struct D3d9RenderState {
    pub(crate) hwnd: Option<u64>,
    pub(crate) backbuffer: Option<usize>,
    pub(crate) render_target: Option<usize>,
    pub(crate) stream0: Option<(usize, u32, u32)>,
    pub(crate) indices: Option<usize>,
    pub(crate) decl: Vec<D3d9VertexElement>,
    pub(crate) vertex_shader: Option<usize>,
    pub(crate) vertex_shader_constants: Vec<[f32; 4]>,
    pub(crate) transforms: [[f32; 16]; 3],
    pub(crate) transform_set: [bool; 3],
    pub(crate) textures: [Option<usize>; 4],
    /// Pixel shader currently bound with SetPixelShader and its float
    /// constants. FireMonkey's captured pixel shader uses c0 as the text
    /// brush color and the A8 glyph atlas as a coverage mask.
    pub(crate) pixel_shader: Option<usize>,
    pub(crate) pixel_shader_alpha_mask: bool,
    /// FireMonkey creates and identifies its glyph-mask shader, then binds
    /// NULL while drawing glyph atlases through the fixed-function path.
    /// Keep that observed pipeline capability after the unbind so those
    /// atlas draws still use coverage and the premultiplied blend state.
    pub(crate) glyph_alpha_mask_seen: bool,
    pub(crate) pixel_shader_constants: Vec<[f32; 4]>,
    /// (X, Y, Width, Height) from the last `SetViewport`.
    pub(crate) viewport: Option<(i32, i32, u32, u32)>,
    /// D3D9 fixed-function output-merger state used by FireMonkey's 2D
    /// canvas. D3D defaults are blending disabled, ONE/ZERO factors.
    pub(crate) alpha_blend_enabled: bool,
    pub(crate) src_blend: u32,
    pub(crate) dest_blend: u32,
}

impl Default for D3d9RenderState {
    fn default() -> Self {
        Self {
            hwnd: None,
            backbuffer: None,
            render_target: None,
            stream0: None,
            indices: None,
            decl: Vec::new(),
            vertex_shader: None,
            vertex_shader_constants: vec![[0.0; 4]; 256],
            transforms: [
                [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
                ],
                [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
                ],
                [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
                ],
            ],
            transform_set: [false; 3],
            textures: [None; 4],
            pixel_shader: None,
            pixel_shader_alpha_mask: false,
            glyph_alpha_mask_seen: false,
            pixel_shader_constants: vec![[0.0; 4]; 256],
            viewport: None,
            alpha_blend_enabled: false,
            src_blend: 2,  // D3DBLEND_ONE
            dest_blend: 1, // D3DBLEND_ZERO
        }
    }
}

/// `D3DFMT_A8`: an alpha-only texture format FireMonkey uses for glyph and
/// mask atlases.
const D3DFMT_A8: u32 = 28;
const D3DFMT_X8R8G8B8: u32 = 22;

fn d3d9_format_bytes_per_pixel(format: u32) -> usize {
    if format == D3DFMT_A8 {
        1
    } else {
        4
    }
}

static DWRITE_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_RENDER_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_DIAG_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_GLYPH_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_ANALYSIS_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_FORMAT_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_DPI_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_SCALE_ANALYSIS_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_SCALE_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_TEXTURE_BOUNDS_LOGS: AtomicU64 = AtomicU64::new(0);
static DWRITE_TEXTURE_DATA_LOGS: AtomicU64 = AtomicU64::new(0);
static D3D9_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);

fn trace_dwrite_draw<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    renderer: &str,
    target: usize,
    details: &str,
    text: &str,
) {
    let setting = std::env::var("TEQUILA_DWRITE_DRAW_TRACE")
        .ok()
        .or_else(|| state.env_get("TEQUILA_DWRITE_DRAW_TRACE"))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let enabled = !matches!(setting.as_str(), "" | "0" | "false" | "off");
    let sidebar_only = setting == "sidebar";
    let sidebar_label = matches!(
        text,
        "Home"
            | "File"
            | "People"
            | "Places"
            | "Sources"
            | "Media"
            | "Tasks"
            | "Addresses"
            | "Search"
            | "Publish"
            | "Tools"
            | "Settings"
            | "FamilySearch"
            | "Ancestry"
    );
    let hwnd = target_hwnd(state, target).unwrap_or_default();
    if enabled
        && (!sidebar_only || sidebar_label)
        && DWRITE_RENDER_LOGS.fetch_add(1, Ordering::Relaxed) < 4096
    {
        eprintln!(
            "DWRITE-DRAW renderer={renderer} target={target:#x} hwnd={hwnd:#x} {details} chars={}",
            text.chars().count()
        );
    }
}

fn d3d9_device_method<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    index: usize,
    call: &mut ImportCall,
) {
    // TEMPORARY: IDirect3DDevice9::UpdateSurface (30) and UpdateTexture (31)
    // are unimplemented (fall through to the generic no-op at the bottom of
    // this function). If Skia uploads its CPU-side glyph-coverage cache
    // (CreateAlphaTexture's destination resolves to `resource=None`, i.e. a
    // plain heap buffer, not a tracked D3D9 resource — see
    // DWRITE-ALPHA-DEST) into the GPU-sampled atlas via either of these,
    // a silent no-op would leave the atlas with stale/uninitialized data at
    // those UVs: a real candidate for the Edit Person Facts grid's dashed
    // text (docs/ROOTSMAGIC12_EDIT_PERSON_RENDERING.md). Confirm first.
    if std::env::var_os("TEQUILA_UPDATE_TRACE").is_some() && matches!(index, 30 | 31) {
        static UPDATE_LOGS: AtomicU64 = AtomicU64::new(0);
        if UPDATE_LOGS.fetch_add(1, Ordering::Relaxed) < 500 {
            eprintln!(
                "D3D9-UPDATE index={index} args={:x?}",
                (0..6).map(|i| call.u64(i)).collect::<Vec<_>>()
            );
        }
    }
    // Capture the shader programs supplied by FireMonkey before creating the
    // guest COM stand-in. This bounded dump lets us recognize the glyph
    // alpha shader rather than guessing at its texture/alpha behavior.
    if graphics_trace(state) && matches!(index, 91 | 106) {
        let bytecode = call.u64(1) as usize;
        let mut tokens = Vec::new();
        if bytecode != 0 {
            for word in 0..512usize {
                let mut raw = [0u8; 4];
                if state.host.read(bytecode + word * 4, &mut raw).is_err() {
                    break;
                }
                let token = u32::from_le_bytes(raw);
                tokens.push(token);
                if token == 0x0000_ffff {
                    break;
                }
            }
        }
        static SHADER_LOGS: AtomicU64 = AtomicU64::new(0);
        let sample = SHADER_LOGS.fetch_add(1, Ordering::Relaxed);
        if sample < 32 {
            eprintln!(
                "D3D9-SHADER sample={sample} kind={} ptr={bytecode:#x} words={} tokens={tokens:08x?}",
                if index == 91 { "vertex" } else { "pixel" },
                tokens.len()
            );
        }
    }
    // IDirect3DDevice9::SetPixelShader is slot 107 (slot 108 is GetPixelShader).
    // Keep the actual selected program so
    // the software rasterizer can distinguish FireMonkey's alpha-mask text
    // draws from the fixed-function draws it already handled.
    if index == 107 {
        let shader = (call.u64(1) != 0).then_some(call.u64(1) as usize);
        let is_alpha_mask = shader
            .and_then(|shader| d3d9_resource(state, shader))
            .is_some_and(|resource| resource.alpha_mask_shader);
        if let Ok(mut devices) = state.d3d9_render.lock() {
            let render = devices.entry(device).or_default();
            render.pixel_shader = shader;
            render.pixel_shader_alpha_mask = is_alpha_mask;
            render.glyph_alpha_mask_seen |= is_alpha_mask;
        }
        call.set_return_u64(0);
        return;
    }
    if index == 92 {
        let shader = (call.u64(1) != 0).then_some(call.u64(1) as usize);
        if let Ok(mut devices) = state.d3d9_render.lock() {
            devices.entry(device).or_default().vertex_shader = shader;
        }
        call.set_return_u64(0);
        return;
    }
    if index == 44 {
        let transform_type = call.u64(1) as usize;
        let matrix_pointer = call.u64(2) as usize;
        let slot = match transform_type {
            2 => Some(0),   // D3DTS_VIEW
            3 => Some(1),   // D3DTS_PROJECTION
            256 => Some(2), // D3DTS_WORLD
            _ => None,
        };
        if let (Some(slot), Some(values)) = (slot, read_floats(state, matrix_pointer, 16)) {
            if let Ok(mut devices) = state.d3d9_render.lock() {
                let render = devices.entry(device).or_default();
                render.transforms[slot].copy_from_slice(&values);
                render.transform_set[slot] = true;
            }
            if graphics_trace(state) {
                eprintln!("D3D9-TRANSFORM type={transform_type} matrix={values:?}");
            }
        }
        call.set_return_u64(0);
        return;
    }
    if index == 94 {
        let start = call.u64(1) as usize;
        let data = call.u64(2) as usize;
        let count = (call.u64(3) as usize).min(256usize.saturating_sub(start));
        if let Some(values) = read_floats(state, data, count.saturating_mul(4)) {
            if let Ok(mut devices) = state.d3d9_render.lock() {
                let constants = &mut devices.entry(device).or_default().vertex_shader_constants;
                for (index, value) in values.chunks_exact(4).enumerate() {
                    constants[start + index] = [value[0], value[1], value[2], value[3]];
                }
            }
            if graphics_trace(state) {
                static VS_CONSTANT_LOGS: AtomicU64 = AtomicU64::new(0);
                if VS_CONSTANT_LOGS.fetch_add(1, Ordering::Relaxed) < 48 {
                    eprintln!("D3D9-VS-CONSTANTS start={start} count={count} values={values:?}");
                }
            }
        }
        call.set_return_u64(0);
        return;
    }
    if index == 108 {
        let output = call.u64(1) as usize;
        let shader = state
            .d3d9_render
            .lock()
            .ok()
            .and_then(|devices| devices.get(&device).and_then(|render| render.pixel_shader))
            .unwrap_or(0);
        call.set_return_u64(
            if output != 0
                && state
                    .host
                    .write(output, &(shader as u64).to_le_bytes())
                    .is_ok()
            {
                0
            } else {
                0x8007_0057
            },
        );
        return;
    }
    // SetPixelShaderConstantF(device, startRegister, data, vector4fCount).
    // RootsMagic's observed shader uses c0 for brush color; retaining all
    // constants keeps the behavior correct for subsequent shader programs.
    if index == 109 {
        let start = call.u64(1) as usize;
        let data = call.u64(2) as usize;
        let count = (call.u64(3) as usize).min(256);
        if data == 0 || start.checked_add(count).is_none_or(|end| end > 256) {
            call.set_return_u64(0x8007_0057); // D3DERR_INVALIDCALL
            return;
        }
        let mut bytes = vec![0u8; count * 16];
        if state.host.read(data, &mut bytes).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        if let Ok(mut devices) = state.d3d9_render.lock() {
            let constants = &mut devices.entry(device).or_default().pixel_shader_constants;
            for (slot, raw) in constants[start..start + count]
                .iter_mut()
                .zip(bytes.chunks_exact(16))
            {
                *slot = std::array::from_fn(|channel| {
                    f32::from_le_bytes(raw[channel * 4..channel * 4 + 4].try_into().unwrap())
                });
            }
        }
        call.set_return_u64(0);
        return;
    }
    if matches!(index, 57 | 67 | 69) {
        if graphics_trace(state) {
            static FIXED_STATE_CALLS: AtomicU64 = AtomicU64::new(0);
            let sample = FIXED_STATE_CALLS.fetch_add(1, Ordering::Relaxed);
            if sample < 160 {
                eprintln!(
                    "D3D9-FIXED-STATE sample={sample} method={index} state={} value={:#x}",
                    call.u64(1),
                    call.u64(2)
                );
            }
        }
    }
    if matches!(index, 81 | 82) {
        if graphics_trace(state) {
            static DRAW_CALLS: AtomicU64 = AtomicU64::new(0);
            let sample = DRAW_CALLS.fetch_add(1, Ordering::Relaxed);
            if sample < 128 {
                eprintln!(
                    "D3D9-DIP sample={sample} args={:x?}",
                    (0..8)
                        .map(|argument| call.u64(argument))
                        .collect::<Vec<_>>()
                );
            }
        }
    }
    if index == 32 || index == 37 {
        if graphics_trace(state) {
            static TARGET_CALLS: AtomicU64 = AtomicU64::new(0);
            let sample = TARGET_CALLS.fetch_add(1, Ordering::Relaxed);
            if sample < 160 {
                let resource = state
                    .d3d9_resources
                    .lock()
                    .ok()
                    .and_then(|resources| resources.get(&(call.u64(2) as usize)).copied());
                eprintln!(
                    "D3D9-TARGET-CALL sample={sample} method={index} slot={} object={:#x} size={:?}",
                    call.u64(1),
                    call.u64(2),
                    resource.map(|r| (r.kind as u8, r.width, r.height, r.format))
                );
            }
        }
    }
    let output = match index {
        13 => call.u64(1) as usize,
        59 | 61 | 86 | 118 => call.u64(2) as usize,
        91 | 106 => call.u64(2) as usize,
        14 => call.u64(2) as usize,
        18 | 28 | 29 | 36 => call.u64(if index == 18 {
            4
        } else if index == 36 {
            5
        } else {
            7
        }) as usize,
        23 => call.u64(7) as usize,
        26 | 27 => call.u64(5) as usize,
        40 => call.u64(1) as usize,
        _ => 0,
    };

    let (kind, size, width, height, format) = match index {
        23 => (
            D3d9ResourceKind::Texture,
            (call.u64(1) as u32 as usize)
                .saturating_mul(call.u64(2) as u32 as usize)
                .saturating_mul(if call.u64(5) as u32 == D3DFMT_A8 {
                    1
                } else {
                    4
                }),
            call.u64(1) as u32,
            call.u64(2) as u32,
            call.u64(5) as u32,
        ),
        26 => (
            D3d9ResourceKind::VertexBuffer,
            call.u64(1) as u32 as usize,
            0,
            0,
            0,
        ),
        27 => (
            D3d9ResourceKind::IndexBuffer,
            call.u64(1) as u32 as usize,
            0,
            0,
            call.u64(3) as u32,
        ),
        28 | 29 | 36 => {
            let width = call.u64(1) as u32;
            let height = call.u64(2) as u32;
            let mut format = call.u64(3) as u32;
            if format == 0 {
                // RootsMagic creates the Edit Person readback surface with
                // D3DFMT_UNKNOWN, then copies its active render target into
                // it. Match the source format so GetRenderTargetData can
                // transfer the pixels instead of rejecting the pair.
                let inferred = state
                    .d3d9_render
                    .lock()
                    .ok()
                    .and_then(|devices| {
                        let render = devices.get(&device)?;
                        let target = render.render_target.or(render.backbuffer)?;
                        d3d9_resource(state, target).map(|resource| resource.format)
                    })
                    .filter(|format| *format != 0);
                format = inferred.unwrap_or(21); // D3DFMT_A8R8G8B8
            }
            (
                D3d9ResourceKind::Surface,
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(d3d9_format_bytes_per_pixel(format)),
                width,
                height,
                format,
            )
        }
        86 => (D3d9ResourceKind::VertexDeclaration, 0, 0, 0, 0),
        91 | 106 => (D3d9ResourceKind::Shader, 0, 0, 0, 0),
        43 => return d3d9_clear(state, device, call),
        57 => return d3d9_set_render_state(state, device, call),
        47 => return d3d9_set_viewport(state, device, call),
        65 => return d3d9_set_texture(state, device, call),
        81 => return d3d9_draw_primitives(state, device, call, false),
        82 => return d3d9_draw_primitives(state, device, call, true),
        83 | 84 => {
            let indexed = index == 84;
            let data = if indexed {
                let index_format = call.u64(6) as u32;
                if !matches!(index_format, 101 | 102) {
                    call.set_return_u64(0x8876_086c); // D3DERR_INVALIDCALL
                    return;
                }
                D3d9UpData {
                    vertices: call.u64(7) as usize,
                    stride: call.u64(8) as u32,
                    primitive_count: call.u64(4) as u32,
                    indices: Some((call.u64(5) as usize, index_format)),
                }
            } else {
                D3d9UpData {
                    vertices: call.u64(3) as usize,
                    stride: call.u64(4) as u32,
                    primitive_count: call.u64(2) as u32,
                    indices: None,
                }
            };
            if data.vertices == 0 || data.stride == 0 || (indexed && data.indices.is_none()) {
                call.set_return_u64(0x8876_086c); // D3DERR_INVALIDCALL
                return;
            }
            if graphics_trace(state) {
                static UP_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);
                let sample = UP_DRAW_LOGS.fetch_add(1, Ordering::Relaxed);
                if sample < 32 {
                    eprintln!(
                        "D3D9-UP-DRAW sample={sample} method={index} indexed={indexed} vertices={:#x} stride={} indices={:?} primitives={}",
                        data.vertices, data.stride, data.indices, data.primitive_count
                    );
                }
            }
            d3d9_draw_primitives_with_up(state, device, call, indexed, Some(data));
            return;
        }
        87 => return d3d9_set_vertex_declaration(state, device, call),
        100 => return d3d9_set_stream_source(state, device, call),
        104 => return d3d9_set_indices(state, device, call),
        32 => return d3d9_get_render_target_data(state, call),
        37 => return d3d9_set_render_target(state, device, call),
        38 => return d3d9_get_render_target(state, device, call),
        40 => {
            call.set_return_u64(0x8876_086a); // D3DERR_NOTFOUND: no depth surface
            return;
        }
        17 => {
            // IDirect3DDevice9::Present is the boundary at which the guest
            // expects its completed D3D frame to become visible. Drawing
            // updated Tequila's software bitmap, but treating Present as a
            // generic successful no-op left those pixels waiting for an
            // unrelated GDI/Direct2D paint to trigger a host presentation.
            let hwnd = state
                .d3d9_render
                .lock()
                .ok()
                .and_then(|render| render.get(&device).and_then(|r| r.hwnd))
                .and_then(|hwnd| d3d9_target_hwnd(state, hwnd));
            if let Some(hwnd) = hwnd {
                d3d9_sync_backbuffer_size(state, device);
                d3d9_present_backbuffer(state, device, hwnd);
                super::paint::present(state, hwnd);
            }
            call.set_return_u64(0);
            return;
        }
        _ => {
            match index {
                1 => call.set_return_u64(1), // AddRef
                2 => call.set_return_u64(1), // Release
                3
                | 4
                | 5
                | 7
                | 9
                | 11
                | 12
                | 17
                | 20
                | 21
                | 30..=36
                | 39
                | 41..=42
                | 44..=46
                | 49..=64
                | 66..=81
                | 83..=86
                | 88..=99
                | 101..=103
                | 105..=117 => call.set_return_u64(0),
                // Reset(D3DPRESENT_PARAMETERS*): a real no-op (it used to
                // be, silently) left `GetViewport`'s cache unset, so a
                // caller that trusts D3D9's documented "Reset
                // re-initializes the viewport to the backbuffer size"
                // behavior instead of calling SetViewport itself got back
                // GetViewport's hardcoded 1920x1080 fallback regardless of
                // the real screen/window size. Re-sync it to the real
                // window here the same way CreateDevice does.
                16 => {
                    let hwnd = state
                        .d3d9_render
                        .lock()
                        .ok()
                        .and_then(|render| render.get(&device).and_then(|r| r.hwnd));
                    if let Some(hwnd) = hwnd {
                        let (width, height) = real_backbuffer_size(state, hwnd);
                        if let Ok(mut render) = state.d3d9_render.lock() {
                            render.entry(device).or_default().viewport =
                                Some((0, 0, width, height));
                        }
                    }
                    call.set_return_u64(0);
                }
                48 => {
                    let viewport = call.u64(1) as usize;
                    let (x, y, width, height) = state
                        .d3d9_render
                        .lock()
                        .ok()
                        .and_then(|render| render.get(&device).and_then(|r| r.viewport))
                        .unwrap_or((0, 0, 1920, 1080));
                    let mut bytes = [0u8; 24];
                    bytes[0..4].copy_from_slice(&x.to_le_bytes());
                    bytes[4..8].copy_from_slice(&y.to_le_bytes());
                    bytes[8..12].copy_from_slice(&width.to_le_bytes());
                    bytes[12..16].copy_from_slice(&height.to_le_bytes());
                    bytes[16..20].copy_from_slice(&0f32.to_le_bytes());
                    bytes[20..24].copy_from_slice(&1f32.to_le_bytes());
                    if viewport != 0 && state.host.write(viewport, &bytes).is_ok() {
                        call.set_return_u64(0);
                    } else {
                        call.set_return_u64(0x8007_0057);
                    }
                }
                _ => call.set_return_u64(0),
            }
            return;
        }
    };

    if output == 0 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let resource = d3d9_create_resource(state, device, kind, size, width, height, format);
    match resource {
        Some(resource)
            if state
                .host
                .write(output, &(resource as u64).to_le_bytes())
                .is_ok() =>
        {
            if index == 86 {
                d3d9_store_vertex_declaration(state, resource, call.u64(1) as usize);
            } else if index == 106 {
                let alpha_mask = d3d9_is_glyph_alpha_pixel_shader(state, call.u64(1) as usize);
                if graphics_trace(state) {
                    static SHADER_CLASS_LOGS: AtomicU64 = AtomicU64::new(0);
                    if SHADER_CLASS_LOGS.fetch_add(1, Ordering::Relaxed) < 32 {
                        eprintln!(
                            "D3D9-SHADER-CLASS object={resource:#x} alpha_mask_glyph={alpha_mask}"
                        );
                    }
                }
                if let Ok(mut resources) = state.d3d9_resources.lock() {
                    if let Some(resource) = resources.get_mut(&resource) {
                        resource.alpha_mask_shader = alpha_mask;
                    }
                }
                if alpha_mask {
                    if let Ok(mut devices) = state.d3d9_render.lock() {
                        devices.entry(device).or_default().glyph_alpha_mask_seen = true;
                    }
                }
            }
            call.set_return_u64(0);
        }
        _ => {
            let _ = state.host.write(output, &0u64.to_le_bytes());
            call.set_return_u64(0x8007_000e);
        }
    }
}

/// Recognizes the FireMonkey pixel shader observed in RootsMagic 12. It
/// declares c1 as zero, samples t0, multiplies the sampled alpha by c0, and
/// writes the result. D3DSI comments (including CTAB) are skipped by length.
fn d3d9_is_glyph_alpha_pixel_shader<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    bytecode: usize,
) -> bool {
    if bytecode == 0 {
        return false;
    }
    let mut words = Vec::new();
    for index in 0..512usize {
        let mut raw = [0u8; 4];
        if state.host.read(bytecode + index * 4, &mut raw).is_err() {
            return false;
        }
        let word = u32::from_le_bytes(raw);
        words.push(word);
        if word == 0x0000_ffff {
            break;
        }
    }
    if words.first().is_none_or(|version| version >> 16 != 0xffff) {
        return false;
    }
    let mut cursor = 1usize;
    let mut opcodes = Vec::new();
    let mut defines_zero_c1 = false;
    while cursor < words.len() {
        let token = words[cursor];
        if token == 0x0000_ffff {
            break;
        }
        let opcode = token & 0xffff;
        if opcode == 0xfffe {
            let comment_words = ((token >> 16) & 0x7fff) as usize;
            cursor = cursor.saturating_add(1 + comment_words);
            continue;
        }
        if opcode == 0x51 && cursor + 5 < words.len() {
            // D3DSIO_DEF: destination c1 followed by four float values.
            if words[cursor + 1] == 0xa00f_0001
                && words[cursor + 2..cursor + 6].iter().all(|&v| v == 0)
            {
                defines_zero_c1 = true;
            }
        }
        opcodes.push(opcode);
        let operand_words = ((token >> 24) & 0x0f) as usize;
        cursor = cursor.saturating_add(1 + operand_words);
    }
    defines_zero_c1
        && opcodes
            .windows(4)
            .any(|ops| ops == [0x42, 0x05, 0x58, 0x01])
}

/// Records the fixed-function blend state used by Direct3D's output merger.
/// RootsMagic's FireMonkey canvas changes this per draw (including disabling
/// blending for opaque fills), so always source-over compositing every draw
/// produces incorrect pixels.
fn d3d9_set_render_state<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    const D3DRS_SRCBLEND: u32 = 19;
    const D3DRS_DESTBLEND: u32 = 20;
    const D3DRS_ALPHABLENDENABLE: u32 = 27;
    let render_state = call.u64(1) as u32;
    let value = call.u64(2) as u32;
    if let Ok(mut devices) = state.d3d9_render.lock() {
        let render = devices.entry(device).or_default();
        match render_state {
            D3DRS_SRCBLEND => render.src_blend = value,
            D3DRS_DESTBLEND => render.dest_blend = value,
            D3DRS_ALPHABLENDENABLE => render.alpha_blend_enabled = value != 0,
            _ => {}
        }
    }
    call.set_return_u64(0);
}

const D3DDECLUSAGE_POSITION: u8 = 0;
const D3DDECLUSAGE_TEXCOORD: u8 = 5;
const D3DDECLUSAGE_COLOR: u8 = 10;

fn d3d9_resource(state: &ProcessState<'_, impl Host>, object: usize) -> Option<D3d9Resource> {
    if object == 0 {
        return None;
    }
    state.d3d9_resources.lock().ok()?.get(&object).copied()
}

/// The window the device actually draws to. `CreateDevice`'s window is
/// often a zero-size helper FireMonkey creates just to obtain a device
/// before the real window exists, which Tequila gives no host surface
/// (`paint::create_surface`); if that window has none, fall back to the
/// newest top-level window that has a surface when a secondary FireMonkey
/// form reuses the helper device created before its own window existed.
fn d3d9_target_hwnd<H: Host + Sync>(state: &ProcessState<'_, H>, hwnd: u64) -> Option<u64> {
    if state.surfaces.lock().ok()?.contains_key(&hwnd) {
        return Some(hwnd);
    }
    let target = state
        .windows
        .lock()
        .ok()?
        .top_levels_z()
        .into_iter()
        .find(|candidate| {
            state
                .surfaces
                .lock()
                .is_ok_and(|surfaces| surfaces.contains_key(candidate))
        });
    static TARGET_LOGS: AtomicU64 = AtomicU64::new(0);
    if let Some(target) = target {
        let geom = state.windows.lock().ok().and_then(|windows| {
            Some((
                windows.top_level(hwnd)?,
                windows.offset_in_top_level(hwnd)?,
                windows.window_rect(hwnd)?,
            ))
        });
        if graphics_trace(state) && TARGET_LOGS.fetch_add(1, Ordering::Relaxed) < 32 {
            eprintln!("D3D9-TARGET hwnd={hwnd:#x} target={target:#x} geometry={geom:?}");
        }
        Some(target)
    } else {
        None
    }
}

fn d3d9_clear<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    const D3DCLEAR_TARGET: u32 = 1;
    let flags = call.u64(3) as u32;
    call.set_return_u64(0);
    if flags & D3DCLEAR_TARGET == 0 {
        return;
    }
    let color = call.u64(4) as u32;
    let render_target = state
        .d3d9_render
        .lock()
        .ok()
        .and_then(|render| render.get(&device).and_then(|render| render.render_target));
    if let Some(target) = render_target.and_then(|target| d3d9_resource(state, target)) {
        let count = (target.width as usize).saturating_mul(target.height as usize);
        if count == 0 || count.saturating_mul(4) > target.backing_size {
            return;
        }
        let bytes = color.to_le_bytes().repeat(count);
        let _ = state.host.write(target.backing, &bytes);
        return;
    }
    let Some(hwnd) = state
        .d3d9_render
        .lock()
        .ok()
        .and_then(|r| r.get(&device).and_then(|r| r.hwnd))
        .and_then(|hwnd| d3d9_target_hwnd(state, hwnd))
    else {
        return;
    };
    if let Ok(mut surfaces) = state.surfaces.lock() {
        if let Some(surface) = surfaces.get_mut(&hwnd) {
            let bounds = surface.bitmap.bounds();
            surface.bitmap.fill(&bounds, &bounds, color);
            surface.mark_dirty();
        }
    }
}

fn d3d9_set_viewport<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    let ptr = call.u64(1) as usize;
    let mut bytes = [0u8; 16];
    if ptr == 0 || state.host.read(ptr, &mut bytes).is_err() {
        return;
    }
    let field = |i: usize| i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    let viewport = (field(0), field(1), field(2) as u32, field(3) as u32);
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.entry(device).or_default().viewport = Some(viewport);
    }
}

fn d3d9_set_texture<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    let stage = call.u64(1) as usize;
    if stage >= 4 {
        return;
    }
    let texture = call.u64(2) as usize;
    let new_value = if texture == 0 { None } else { Some(texture) };
    let old = {
        let mut render = match state.d3d9_render.lock() {
            Ok(render) => render,
            Err(_) => return,
        };
        std::mem::replace(
            &mut render.entry(device).or_default().textures[stage],
            new_value,
        )
    };
    d3d9_rebind(state, old, new_value);
}

fn d3d9_set_stream_source<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    if call.u64(1) != 0 {
        return; // only stream 0 is used by FireMonkey's 2D canvas
    }
    let buffer = call.u64(2) as usize;
    let offset = call.u64(3) as u32;
    let stride = call.u64(4) as u32;
    let new_value = if buffer == 0 {
        None
    } else {
        Some((buffer, offset, stride))
    };
    let old = {
        let mut render = match state.d3d9_render.lock() {
            Ok(render) => render,
            Err(_) => return,
        };
        std::mem::replace(&mut render.entry(device).or_default().stream0, new_value)
    };
    d3d9_rebind(state, old.map(|(b, ..)| b), new_value.map(|(b, ..)| b));
}

fn d3d9_set_indices<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    let buffer = call.u64(1) as usize;
    let new_value = if buffer == 0 { None } else { Some(buffer) };
    let old = {
        let mut render = match state.d3d9_render.lock() {
            Ok(render) => render,
            Err(_) => return,
        };
        std::mem::replace(&mut render.entry(device).or_default().indices, new_value)
    };
    d3d9_rebind(state, old, new_value);
}

/// The device's own implicit reference to whatever is bound at a slot
/// (texture stage, stream, index buffer): `AddRef`s the newly bound
/// resource and `Release`s the one it replaces, matching real D3D9 — a
/// resource an app has otherwise dropped its own reference to must stay
/// alive while the device still has it bound. Without this, the resource
/// could be freed (by the app's own matching `Release`) while still bound,
/// and the next draw call would read freed memory.
fn d3d9_rebind<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    old: Option<usize>,
    new: Option<usize>,
) {
    if old == new {
        return;
    }
    if let Some(object) = new {
        d3d9_resource_addref(state, object);
    }
    if let Some(object) = old {
        d3d9_resource_release(state, object);
    }
}

/// Increments a D3D9 resource's reference count (the device's own implicit
/// reference while it is bound — see [`d3d9_rebind`]) and returns the new
/// count (1 if `object` is not a tracked resource).
fn d3d9_resource_addref<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize) -> u32 {
    let mut resources = state.d3d9_resources.lock().expect("d3d9 resources mutex");
    match resources.get_mut(&object) {
        Some(resource) => {
            resource.refcount = resource.refcount.saturating_add(1);
            resource.refcount
        }
        None => 1,
    }
}

/// Decrements a D3D9 resource's reference count and returns the new count
/// (0 if `object` is not a tracked resource). Does *not* free it at zero —
/// see [`reclaim_unreferenced_d3d9_resources`] for why and when it is
/// actually freed.
fn d3d9_resource_release<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize) -> u32 {
    let mut resources = state.d3d9_resources.lock().expect("d3d9 resources mutex");
    match resources.get_mut(&object) {
        Some(resource) => {
            resource.refcount = resource.refcount.saturating_sub(1);
            resource.refcount
        }
        None => 0,
    }
}

/// Frees every D3D9 resource whose refcount has reached zero. Called only
/// when a new resource's own `reserve` has already failed — see the comment
/// at that call site in `d3d9_create_resource` for why reclaiming isn't
/// done the instant a refcount hits zero instead.
fn reclaim_unreferenced_d3d9_resources<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>) {
    let unreferenced: Vec<usize> = state
        .d3d9_resources
        .lock()
        .expect("d3d9 resources mutex")
        .iter()
        .filter(|(_, resource)| resource.refcount == 0)
        .map(|(&object, _)| object)
        .collect();
    for object in unreferenced {
        let resource = state
            .d3d9_resources
            .lock()
            .expect("d3d9 resources mutex")
            .remove(&object);
        let _ = state.space.release(object - D3D9_RESOURCE_OBJECT);
        if let Some(parent) = resource.and_then(|resource| resource.parent_texture) {
            d3d9_resource_release(state, parent);
        }
    }
}

fn d3d9_store_vertex_declaration<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    resource: usize,
    elements_ptr: usize,
) {
    if elements_ptr == 0 {
        return;
    }
    let mut elements = Vec::new();
    for i in 0..32 {
        let mut raw = [0u8; 8];
        if state.host.read(elements_ptr + i * 8, &mut raw).is_err() {
            break;
        }
        let stream = u16::from_le_bytes([raw[0], raw[1]]);
        // D3DDECL_END uses Stream=0x00ff, Type=D3DDECLTYPE_UNUSED.
        // Stop here before the following memory (which is not part of the
        // declaration) can be misread as random color/texture attributes.
        if stream == 0x00ff {
            break;
        }
        elements.push(D3d9VertexElement {
            offset: u16::from_le_bytes([raw[2], raw[3]]),
            decl_type: raw[4],
            usage: raw[6],
            usage_index: raw[7],
        });
    }
    if let Ok(mut decls) = state.d3d9_decls.lock() {
        decls.insert(resource, elements);
    }
}

fn d3d9_set_vertex_declaration<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    let declaration = call.u64(1) as usize;
    let elements = if declaration == 0 {
        Vec::new()
    } else {
        state
            .d3d9_decls
            .lock()
            .ok()
            .and_then(|decls| decls.get(&declaration).cloned())
            .unwrap_or_default()
    };
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.entry(device).or_default().decl = elements;
    }
}

/// Reads `count` floats from `address`, or `None` past end of memory.
fn read_floats<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    address: usize,
    count: usize,
) -> Option<Vec<f32>> {
    let mut bytes = vec![0u8; count * 4];
    state.host.read(address, &mut bytes).ok()?;
    Some(
        bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect(),
    )
}

/// Modulates (multiplies) two 0xAARRGGBB colors channel by channel.
fn modulate_color(a: u32, b: u32) -> u32 {
    let mix = |shift: u32| -> u32 { ((a >> shift) & 0xff) * ((b >> shift) & 0xff) / 255 };
    (mix(24) << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// Draws `ID3DDevice9::DrawIndexedPrimitive`. Tequila does not run arbitrary
/// shader bytecode. FireMonkey's D3D9 2D canvas context feeds vertex
/// positions already in the render target's pixel space, so positions are
/// taken directly. Its observed glyph alpha shader is modeled explicitly;
/// other draws use the standard texture/vertex-color approximation.
fn d3d9_draw_primitives<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
    indexed: bool,
) {
    d3d9_draw_primitives_with_up(state, device, call, indexed, None);
}

#[derive(Clone, Copy)]
struct D3d9UpData {
    vertices: usize,
    stride: u32,
    primitive_count: u32,
    indices: Option<(usize, u32)>,
}

fn d3d9_draw_primitives_with_up<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
    indexed: bool,
    up: Option<D3d9UpData>,
) {
    call.set_return_u64(0);
    const D3DPT_TRIANGLELIST: u64 = 4;
    if call.u64(1) != D3DPT_TRIANGLELIST {
        return;
    }
    let base_vertex = if up.is_some() { 0 } else { call.u64(2) as i32 };
    let start_index = if indexed && up.is_none() {
        call.u64(5) as u32
    } else {
        0
    };
    let primitive_count = up.map_or_else(
        || call.u64(if indexed { 6 } else { 3 }) as u32,
        |data| data.primitive_count,
    );

    let (
        hwnd,
        stream0,
        indices,
        decl,
        vertex_shader,
        vertex_shader_constants,
        transforms,
        transform_set,
        texture_slot,
        pixel_shader,
        pixel_shader_alpha_mask,
        glyph_alpha_mask_seen,
        pixel_shader_color,
        viewport,
        alpha_blend_enabled,
        src_blend,
        dest_blend,
        render_target,
    ) = {
        let Ok(render) = state.d3d9_render.lock() else {
            return;
        };
        let Some(render) = render.get(&device) else {
            return;
        };
        (
            render.hwnd,
            render.stream0,
            render.indices,
            render.decl.clone(),
            render.vertex_shader,
            render.vertex_shader_constants.clone(),
            render.transforms,
            render.transform_set,
            render.textures[0],
            render.pixel_shader,
            render.pixel_shader_alpha_mask,
            render.glyph_alpha_mask_seen,
            render.pixel_shader_constants[0],
            render.viewport,
            render.alpha_blend_enabled,
            render.src_blend,
            render.dest_blend,
            render.render_target,
        )
    };
    let stream0 = up.map_or(stream0, |data| Some((0, 0, data.stride)));
    let (Some(hwnd), Some((vb, vb_offset, stride))) = (hwnd, stream0) else {
        return;
    };
    let ib_resource = if indexed {
        if let Some((backing, index_format)) = up.and_then(|data| data.indices) {
            let index_size = if index_format == 102 { 4 } else { 2 };
            Some(D3d9Resource {
                kind: D3d9ResourceKind::IndexBuffer,
                backing,
                backing_size: (primitive_count as usize).saturating_mul(3 * index_size),
                width: 0,
                height: 0,
                format: index_format,
                pitch: 0,
                refcount: 1,
                parent_texture: None,
                alpha_mask_shader: false,
            })
        } else {
            let Some(ib) = indices.and_then(|ib| d3d9_resource(state, ib)) else {
                return;
            };
            Some(ib)
        }
    } else {
        None
    };
    let Some(hwnd) = d3d9_target_hwnd(state, hwnd) else {
        return;
    };
    let target_resource = render_target.and_then(|target| d3d9_resource(state, target));
    if render_target.is_some() && target_resource.is_none() {
        return;
    }
    // TEMPORARY: a full, uncapped inventory of every distinct render-target
    // size this session draws into, each logged once. The Edit Person Facts
    // grid's broken Details text has never been traced to any specific draw
    // call; this is a backward search from app startup for a render target
    // shaped like a grid row/cell that the bounded, size-matched traces
    // elsewhere in this file (tuned to earlier, different investigations)
    // never happened to cover.
    if std::env::var_os("TEQUILA_RT_INVENTORY").is_some() {
        static SEEN_SIZES: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashSet<(u32, u32)>>,
        > = std::sync::OnceLock::new();
        if let Some((w, h)) = target_resource.map(|info| (info.width, info.height)) {
            let seen = SEEN_SIZES.get_or_init(Default::default);
            if seen.lock().unwrap().insert((w, h)) {
                eprintln!(
                    "RT-INVENTORY size={w}x{h} target={:#x} primitives={primitive_count}",
                    render_target.unwrap_or(0)
                );
            }
        }
    }
    let backbuffer_draw_sample = if super::state::render_timing_enabled()
        && target_resource.is_none_or(|info| info.width > 128 || info.height > 128)
    {
        static BACKBUFFER_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);
        let sample = BACKBUFFER_DRAW_LOGS.fetch_add(1, Ordering::Relaxed);
        (sample < 96).then_some(sample)
    } else {
        None
    };
    let vb_resource = if let Some(data) = up {
        D3d9Resource {
            kind: D3d9ResourceKind::VertexBuffer,
            backing: data.vertices,
            backing_size: usize::MAX,
            width: 0,
            height: 0,
            format: 0,
            pitch: data.stride,
            refcount: 1,
            parent_texture: None,
            alpha_mask_shader: false,
        }
    } else {
        let Some(resource) = d3d9_resource(state, vb) else {
            return;
        };
        resource
    };
    let index_size = ib_resource.map_or(2, |ib| if ib.format == 102 { 4 } else { 2 });
    let texture = texture_slot.and_then(|ptr| d3d9_resource(state, ptr));
    if std::env::var_os("TEQUILA_RT_INVENTORY").is_some() {
        static SEEN_TEXTURE_SIZES: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashSet<(u32, u32)>>,
        > = std::sync::OnceLock::new();
        if let Some((w, h)) = texture.map(|info| (info.width, info.height)) {
            let seen = SEEN_TEXTURE_SIZES.get_or_init(Default::default);
            if seen.lock().unwrap().insert((w, h)) {
                eprintln!(
                    "TEXTURE-INVENTORY size={w}x{h} texture={:#x} primitives={primitive_count}",
                    texture_slot.unwrap_or(0)
                );
            }
        }
        // Untextured backbuffer draws with more than a couple of triangles
        // are the shape a flattened glyph-outline fill would take (a quad
        // icon/line is 2 triangles; a flattened letter is many more). The
        // existing D3D9-DRAW/BACKBUFFER-DRAW traces elsewhere in this file
        // are capped at 48/96 total for the whole session and were tuned
        // for earlier investigations, so by the time Edit Person opens
        // they may already be exhausted. This one is uncapped (bounded
        // only to avoid runaway log size) specifically to catch that.
        if target_resource.is_none() && texture.is_none() && primitive_count > 4 {
            static UNTEXTURED_LOGS: AtomicU64 = AtomicU64::new(0);
            let sample = UNTEXTURED_LOGS.fetch_add(1, Ordering::Relaxed);
            if sample < 2000 {
                eprintln!(
                    "UNTEXTURED-GEOMETRY sample={sample} hwnd={hwnd:#x} primitives={primitive_count} viewport={viewport:?} vs_constants={:?}",
                    &vertex_shader_constants[..vertex_shader_constants.len().min(4)]
                );
            }
        }
    }
    if let Some(sample) = backbuffer_draw_sample {
        eprintln!(
            "D3D9-BACKBUFFER-DRAW sample={sample} indexed={indexed} hwnd={hwnd:#x} rt={:?} viewport={viewport:?} primitives={primitive_count} start_index={start_index} stride={:?} shader={pixel_shader:?} alpha_mask={pixel_shader_alpha_mask} c0={pixel_shader_color:?} texture={:?}",
            target_resource.map(|info| (info.width, info.height, info.format)),
            stream0.map(|(_, _, stride)| stride),
            texture.map(|info| (info.width, info.height, info.format)),
        );
    }
    // The live editor trace uses a 12x54 texture for the glyph atlas. Keep
    // this fallback narrow: the same render pass also draws 64x64 icons.
    let fixed_function_glyph_atlas =
        glyph_alpha_mask_seen && texture.is_some_and(|info| info.width <= 16 && info.height <= 64);
    if pixel_shader_alpha_mask || fixed_function_glyph_atlas {
        let (x, y, width, height) = viewport.unwrap_or((0, 0, 0, 0));
        trace_text_profile(
            state,
            "D3D9Glyph",
            hwnd as usize,
            primitive_count as usize,
            tequila_gdi::Rect::new(
                x,
                y,
                x.saturating_add(width as i32),
                y.saturating_add(height as i32),
            ),
        );
    }
    let texture_bytes = texture.and_then(|info| {
        let mut bytes = vec![0u8; info.backing_size];
        state.host.read(info.backing, &mut bytes).ok()?;
        Some((info, bytes))
    });
    // Focused, uncapped trace for glyph composites only (the fill color a
    // mask/atlas run is drawn with, and where on screen). Unlike D3D9-DRAW it
    // is not capped at the first 48 draws, so a later hover/highlight repaint
    // is captured. Low volume because it fires only on glyph draws.
    let glyph_fill_trace = std::env::var_os("TEQUILA_GLYPH_FILL_TRACE").is_some();
    if super::state::render_timing_enabled() {
        let draw_sample = D3D9_DRAW_LOGS.fetch_add(1, Ordering::Relaxed);
        if draw_sample < 48 {
            if std::env::var_os("TEQUILA_D3D9_TEXTURE_TRACE").is_some() {
                if let Some((info, bytes)) = texture_bytes.as_ref() {
                    if draw_sample < 32 {
                        let _ = std::fs::write(
                            format!("/tmp/rm12-d3d9-texture-{draw_sample}.raw"),
                            bytes,
                        );
                        eprintln!(
                            "D3D9-TEXTURE-TRACE sample={draw_sample} size={}x{} format={} pitch={} bytes={}",
                            info.width, info.height, info.format, info.pitch, bytes.len()
                        );
                    }
                }
            }
            let texture_info = texture.map(|info| {
                let nonzero = texture_bytes
                    .as_ref()
                    .map(|(_, bytes)| bytes.iter().filter(|&&byte| byte != 0).count())
                    .unwrap_or(0);
                let alpha_nonzero = texture_bytes
                    .as_ref()
                    .map(|(_, bytes)| bytes.chunks_exact(4).filter(|pixel| pixel[3] != 0).count())
                    .unwrap_or(0);
                format!(
                    "ptr={:#x} size={}x{} format={} bytes={} nonzero={} alpha_nonzero={}",
                    texture_slot.unwrap_or(0),
                    info.width,
                    info.height,
                    info.format,
                    info.backing_size,
                    nonzero,
                    alpha_nonzero
                )
            });
            eprintln!(
                "D3D9-DRAW sample={draw_sample} hwnd={hwnd:#x} primitive_count={primitive_count} base_vertex={base_vertex} start_index={start_index} stride={:?} decl={decl:?} vertex_shader={vertex_shader:?} vs_constants={:?} pixel_shader={pixel_shader:?} alpha_mask={pixel_shader_alpha_mask} c0={pixel_shader_color:?} texture={texture_info:?}",
                stream0.map(|(_, _, stride)| stride)
                , &vertex_shader_constants[..vertex_shader_constants.len().min(4)]
            );
        }
    }

    let pos_offset = decl
        .iter()
        .find(|e| e.usage == D3DDECLUSAGE_POSITION)
        .map(|e| e.offset as usize);
    let Some(pos_offset) = pos_offset else {
        return;
    };
    let color_offset = decl
        .iter()
        .find(|e| e.usage == D3DDECLUSAGE_COLOR)
        .map(|e| e.offset as usize);
    let uv_offset = decl
        .iter()
        .find(|e| e.usage == D3DDECLUSAGE_TEXCOORD && e.usage_index == 0)
        .map(|e| e.offset as usize);

    let mut target_bitmap = if let Some(info) = target_resource {
        let pixel_count = (info.width as usize).saturating_mul(info.height as usize);
        let byte_count = pixel_count.saturating_mul(4);
        if byte_count == 0 || byte_count > info.backing_size {
            return;
        }
        let mut bytes = vec![0u8; byte_count];
        if state.host.read(info.backing, &mut bytes).is_err() {
            return;
        }
        let pixels = bytes
            .chunks_exact(4)
            .map(|pixel| u32::from_le_bytes(pixel.try_into().unwrap()))
            .collect();
        tequila_gdi::Bitmap::from_pixels(info.width, info.height, pixels)
    } else {
        let Ok(surfaces) = state.surfaces.lock() else {
            return;
        };
        let Some(surface) = surfaces.get(&hwnd) else {
            return;
        };
        surface.bitmap.clone()
    };
    let bounds = target_bitmap.bounds();
    // Window surfaces are opaque; A8R8G8B8 offscreen surfaces carry coverage
    // between passes (RootsMagic uses these for its glyph masks). Preserve
    // their blended alpha until the final window presentation.
    let opaque_alpha = target_resource.is_none_or(|info| info.format == D3DFMT_X8R8G8B8);
    let clip = match viewport {
        Some((x, y, width, height)) => tequila_gdi::Rect::new(
            x,
            y,
            x.saturating_add(width as i32),
            y.saturating_add(height as i32),
        )
        .intersect(&bounds),
        None => bounds,
    };

    let read_vertex = |vertex_index: i32| -> Option<([f32; 2], u32, [f32; 2])> {
        let vertex_number = vertex_index.checked_add(base_vertex)?;
        if vertex_number < 0 {
            return None;
        }
        let vertex_address = vb_resource
            .backing
            .checked_add(vb_offset as usize)?
            .checked_add((vertex_number as usize).checked_mul(stride as usize)?)?;
        let position = read_floats(state, vertex_address + pos_offset, 2)?;
        let color = color_offset
            .and_then(|offset| {
                let mut raw = [0u8; 4];
                state
                    .host
                    .read(vertex_address + offset, &mut raw)
                    .ok()
                    .map(|_| u32::from_le_bytes(raw))
            })
            .unwrap_or(0xffff_ffff);
        let uv = uv_offset
            .and_then(|offset| read_floats(state, vertex_address + offset, 2))
            .map(|v| [v[0], v[1]])
            .unwrap_or([0.0, 0.0]);
        let mut position = [position[0], position[1]];
        // RootsMagic's FireMonkey fixed-function canvas uploads its 2D
        // projection through c0..c3, even while SetVertexShader is NULL.
        // The coefficients map a 64x64 glyph tile into clip space; applying
        // the viewport transform is what places the glyphs across the D3D
        // target instead of leaving them packed into its upper-left corner.
        let constants = &vertex_shader_constants;
        let fmx_projection = target_resource.is_some_and(|info| info.width > 128)
            && (0.01..=0.07).contains(&constants[0][0])
            && constants[1][1] < 0.0
            && (constants[0][0] + constants[1][1]).abs() < 0.0001
            && (constants[3][0] + 2.0).abs() < 0.01
            && (constants[3][1] - 2.0).abs() < 0.01
            && constants[3][3].abs() > 0.001;
        if fmx_projection {
            let input = [position[0], position[1], 0.0, 1.0];
            let mut clip_position = [0.0f32; 4];
            for component in 0..4 {
                clip_position[component] = (0..4)
                    .map(|row| input[row] * constants[row][component])
                    .sum();
            }
            if clip_position[3].abs() > f32::EPSILON {
                let viewport =
                    viewport.unwrap_or((0, 0, bounds.width() as u32, bounds.height() as u32));
                position = [
                    viewport.0 as f32
                        + (clip_position[0] / clip_position[3] + 1.0) * viewport.2 as f32 * 0.5,
                    viewport.1 as f32
                        + (1.0 - clip_position[1] / clip_position[3]) * viewport.3 as f32 * 0.5,
                ];
            }
        } else if transform_set.iter().any(|&set| set) {
            let input = [position[0], position[1], 0.0, 1.0];
            let mut point = input;
            for matrix in transforms {
                let mut next = [0.0f32; 4];
                for column in 0..4 {
                    next[column] = (0..4)
                        .map(|row| point[row] * matrix[row * 4 + column])
                        .sum();
                }
                point = next;
            }
            if point[3].abs() > f32::EPSILON {
                let viewport =
                    viewport.unwrap_or((0, 0, bounds.width() as u32, bounds.height() as u32));
                position = [
                    viewport.0 as f32 + (point[0] / point[3] + 1.0) * viewport.2 as f32 * 0.5,
                    viewport.1 as f32 + (1.0 - point[1] / point[3]) * viewport.3 as f32 * 0.5,
                ];
            }
        }
        Some((position, color, uv))
    };

    for primitive in 0..primitive_count {
        let base = start_index as usize + primitive as usize * 3;
        let mut triangle = [([0.0f32; 2], 0xffff_ffffu32, [0.0f32; 2]); 3];
        let mut ok = true;
        for (slot, triangle_vertex) in triangle.iter_mut().enumerate() {
            let vertex_index = if let Some(ib_resource) = ib_resource {
                let index_address = ib_resource.backing + (base + slot) * index_size;
                let mut raw = [0u8; 4];
                if index_size == 2 {
                    let mut small = [0u8; 2];
                    if state.host.read(index_address, &mut small).is_err() {
                        ok = false;
                        break;
                    }
                    u16::from_le_bytes(small) as i32
                } else {
                    if state.host.read(index_address, &mut raw).is_err() {
                        ok = false;
                        break;
                    }
                    u32::from_le_bytes(raw) as i32
                }
            } else {
                (primitive * 3 + slot as u32) as i32
            };
            match read_vertex(vertex_index) {
                Some(v) => *triangle_vertex = v,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        if backbuffer_draw_sample.is_some() && primitive == 0 {
            eprintln!(
                "D3D9-BACKBUFFER-GEOMETRY sample={:?} triangle={triangle:?}",
                backbuffer_draw_sample
            );
        }
        if glyph_fill_trace
            && primitive == 0
            && (pixel_shader_alpha_mask || fixed_function_glyph_atlas)
        {
            eprintln!(
                "GLYPH-FILL hwnd={hwnd:#x} alpha_mask={pixel_shader_alpha_mask} atlas={fixed_function_glyph_atlas} c0={pixel_shader_color:?} vtx_colors=[{:#010x},{:#010x},{:#010x}] pos=[{:?},{:?},{:?}] clip={clip:?} tex={}x{} blend=({src_blend},{dest_blend})",
                triangle[0].1,
                triangle[1].1,
                triangle[2].1,
                triangle[0].0,
                triangle[1].0,
                triangle[2].0,
                texture.map_or(0, |info| info.width),
                texture.map_or(0, |info| info.height),
            );
        }
        if fixed_function_glyph_atlas {
            static GLYPH_TRIANGLE_LOGS: AtomicU64 = AtomicU64::new(0);
            let sample = GLYPH_TRIANGLE_LOGS.fetch_add(1, Ordering::Relaxed);
            if super::state::render_timing_enabled() && sample < 12 {
                eprintln!(
                    "D3D9-GLYPH-TRIANGLE sample={sample} viewport={viewport:?} clip={clip:?} vertices={triangle:?} texture={}x{} format={} pitch={} blend=({src_blend},{dest_blend})",
                    texture.map_or(0, |info| info.width),
                    texture.map_or(0, |info| info.height),
                    texture.map_or(0, |info| info.format),
                    texture.map_or(0, |info| info.pitch),
                );
            }
        }
        rasterize_triangle(
            &mut target_bitmap,
            &clip,
            &triangle,
            uv_offset.is_some(),
            texture_bytes
                .as_ref()
                .map(|(info, bytes)| (info, bytes.as_slice())),
            alpha_blend_enabled || fixed_function_glyph_atlas,
            if fixed_function_glyph_atlas {
                2
            } else {
                src_blend
            },
            if fixed_function_glyph_atlas {
                6
            } else {
                dest_blend
            },
            (pixel_shader_alpha_mask || fixed_function_glyph_atlas).then_some(pixel_shader_color),
            opaque_alpha,
        );
    }
    if let Some(info) = target_resource {
        if std::env::var_os("TEQUILA_D3D9_TEXTURE_TRACE").is_some()
            && matches!((info.width, info.height), (372, 254) | (360, 208))
        {
            static TEXT_TARGET_DUMPS: AtomicU64 = AtomicU64::new(0);
            let dump = TEXT_TARGET_DUMPS.fetch_add(1, Ordering::Relaxed);
            if dump < 12 {
                let _ = std::fs::write(
                    format!("/tmp/rm12-d3d9-target-{dump}.bgra"),
                    target_bitmap.bytes(),
                );
                eprintln!(
                    "D3D9-TARGET-TRACE sample={dump} size={}x{} target={:#x}",
                    info.width,
                    info.height,
                    render_target.unwrap_or(0)
                );
            }
        }
        // TEMPORARY, uncapped: an exhaustive sweep (RT/TEXTURE-INVENTORY)
        // found the Facts-grid render target at 1256x88, alongside two small
        // icon targets. Capture the grid surface after each draw so we can
        // see whether its text is already fragmented before compositing.
        if std::env::var_os("TEQUILA_RT_DUMP_ALL").is_some()
            && matches!(
                (info.width, info.height),
                (12, 54) | (216, 194) | (1256, 88)
            )
        {
            static RT_DUMPS: AtomicU64 = AtomicU64::new(0);
            let dump = RT_DUMPS.fetch_add(1, Ordering::Relaxed);
            if dump < 64 {
                let _ = std::fs::write(
                    format!("/tmp/rm12-rt-{}x{}-{dump}.bgra", info.width, info.height),
                    target_bitmap.bytes(),
                );
                eprintln!(
                    "D3D9-RT-DUMP sample={dump} size={}x{} target={:#x} primitives={primitive_count} textured={}",
                    info.width,
                    info.height,
                    render_target.unwrap_or(0),
                    texture.is_some(),
                );
            }
        }
        if super::state::render_timing_enabled()
            && (info.width, info.height) == (216, 388)
            && texture.is_some_and(|tex| (tex.width, tex.height) == (216, 388))
        {
            static EDITOR_SURFACE_DUMPS: AtomicU64 = AtomicU64::new(0);
            let dump = EDITOR_SURFACE_DUMPS.fetch_add(1, Ordering::Relaxed);
            if dump < 4 {
                if let Some((_, bytes)) = texture_bytes.as_ref() {
                    let _ = std::fs::write(format!("/tmp/rm12-editor-source-{dump}.bgra"), bytes);
                }
                let _ = std::fs::write(
                    format!("/tmp/rm12-editor-target-{dump}.bgra"),
                    target_bitmap.bytes(),
                );
                eprintln!("D3D9-EDITOR-SURFACE-DUMP sample={dump} source=216x388 target=216x388");
            }
        }
        if super::state::render_timing_enabled()
            && (info.width, info.height) == (64, 64)
            && texture.is_some_and(|tex| (tex.width, tex.height) == (64, 64))
        {
            static CACHE_DUMPS: AtomicU64 = AtomicU64::new(0);
            let dump = CACHE_DUMPS.fetch_add(1, Ordering::Relaxed);
            if dump < 8 {
                if let Some((_, bytes)) = texture_bytes.as_ref() {
                    let _ = std::fs::write(format!("/tmp/rm12-cache-source-{dump}.bgra"), bytes);
                }
                let _ = std::fs::write(
                    format!("/tmp/rm12-cache-target-{dump}.bgra"),
                    target_bitmap.bytes(),
                );
                eprintln!(
                    "D3D9-CACHE-DUMP sample={dump} source=64x64 destination={}x{}",
                    info.width, info.height
                );
            }
        }
        if super::state::render_timing_enabled()
            && fixed_function_glyph_atlas
            && (info.width, info.height) == (64, 64)
            && texture.is_some_and(|tex| (tex.width, tex.height) == (12, 54))
        {
            static GLYPH_BITMAP_DUMPS: AtomicU64 = AtomicU64::new(0);
            let dump = GLYPH_BITMAP_DUMPS.fetch_add(1, Ordering::Relaxed);
            if dump < 8 {
                if let Some((_, bytes)) = texture_bytes.as_ref() {
                    let _ = std::fs::write(format!("/tmp/rm12-glyph-source-{dump}.bgra"), bytes);
                }
                let _ = std::fs::write(
                    format!("/tmp/rm12-glyph-target-{dump}.bgra"),
                    target_bitmap.bytes(),
                );
                eprintln!(
                    "D3D9-GLYPH-DUMP sample={dump} source={}x{} format={} destination={}x{} alpha_opaque={opaque_alpha}",
                    texture.map_or(0, |tex| tex.width),
                    texture.map_or(0, |tex| tex.height),
                    texture.map_or(0, |tex| tex.format),
                    info.width,
                    info.height,
                );
            }
        }
        let _ = state.host.write(info.backing, &target_bitmap.bytes());
    } else if let Ok(mut surfaces) = state.surfaces.lock() {
        if let Some(surface) = surfaces.get_mut(&hwnd) {
            surface.bitmap = target_bitmap;
            surface.mark_dirty();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_triangle(
    bitmap: &mut tequila_gdi::Bitmap,
    clip: &tequila_gdi::Rect,
    triangle: &[([f32; 2], u32, [f32; 2]); 3],
    has_uv: bool,
    texture: Option<(&D3d9Resource, &[u8])>,
    alpha_blend_enabled: bool,
    src_blend: u32,
    dest_blend: u32,
    pixel_shader_color: Option<[f32; 4]>,
    opaque_alpha: bool,
) {
    let (p0, c0, uv0) = triangle[0];
    let (p1, c1, uv1) = triangle[1];
    let (p2, c2, uv2) = triangle[2];
    let min_x = p0[0].min(p1[0]).min(p2[0]).floor().max(clip.left as f32) as i32;
    let max_x = p0[0].max(p1[0]).max(p2[0]).ceil().min(clip.right as f32) as i32;
    let min_y = p0[1].min(p1[1]).min(p2[1]).floor().max(clip.top as f32) as i32;
    let max_y = p0[1].max(p1[1]).max(p2[1]).ceil().min(clip.bottom as f32) as i32;
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    let area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p2[0] - p0[0]) * (p1[1] - p0[1]);
    if area.abs() < 1e-6 {
        return;
    }
    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let w0 = ((p1[0] - fx) * (p2[1] - fy) - (p2[0] - fx) * (p1[1] - fy)) / area;
            let w1 = ((p2[0] - fx) * (p0[1] - fy) - (p0[0] - fx) * (p2[1] - fy)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < -0.001 || w1 < -0.001 || w2 < -0.001 {
                continue;
            }
            let mix = |shift: u32| -> u32 {
                let v = w0 * ((c0 >> shift) & 0xff) as f32
                    + w1 * ((c1 >> shift) & 0xff) as f32
                    + w2 * ((c2 >> shift) & 0xff) as f32;
                v.clamp(0.0, 255.0) as u32
            };
            let mut color = (mix(24) << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0);
            if has_uv {
                if let Some((info, bytes)) = texture {
                    let u = w0 * uv0[0] + w1 * uv1[0] + w2 * uv2[0];
                    let v = w0 * uv0[1] + w1 * uv1[1] + w2 * uv2[1];
                    let tx = (u * info.width as f32)
                        .floor()
                        .clamp(0.0, (info.width.max(1) - 1) as f32)
                        as u32;
                    let ty = (v * info.height as f32)
                        .floor()
                        .clamp(0.0, (info.height.max(1) - 1) as f32)
                        as u32;
                    color = if let Some(shader_color) = pixel_shader_color {
                        // The captured FireMonkey PS 2.0 shader is precisely
                        // `sampled alpha * c0`. The atlas is stored as
                        // A8R8G8B8, so sampling only its alpha matters.
                        let sampled_alpha = if info.format == D3DFMT_A8 {
                            bytes
                                .get((ty * info.pitch + tx) as usize)
                                .copied()
                                .unwrap_or(0)
                        } else {
                            bytes
                                .get((ty * info.pitch + tx * 4 + 3) as usize)
                                .copied()
                                .unwrap_or(0)
                        } as u32;
                        // D3D shader constants are RGBA vectors; software
                        // bitmap pixels are stored as 0xAARRGGBB.
                        let [red, green, blue, brush_alpha] = shader_color
                            .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u32);
                        let brush = (brush_alpha << 24) | (red << 16) | (green << 8) | blue;
                        let coverage = (sampled_alpha << 24)
                            | (sampled_alpha << 16)
                            | (sampled_alpha << 8)
                            | sampled_alpha;
                        modulate_color(brush, coverage)
                    } else if info.format == D3DFMT_A8 {
                        let offset = (ty * info.pitch + tx) as usize;
                        let alpha = bytes.get(offset).copied().unwrap_or(0) as u32;
                        ((alpha * (color >> 24) / 255) << 24) | (color & 0x00ff_ffff)
                    } else {
                        let offset = (ty * info.pitch + tx * 4) as usize;
                        match bytes.get(offset..offset + 4) {
                            Some(texel) => {
                                modulate_color(color, u32::from_le_bytes(texel.try_into().unwrap()))
                            }
                            None => color,
                        }
                    };
                }
            }
            if alpha_blend_enabled {
                let destination = bitmap.pixel(px, py).unwrap_or(0xff00_0000);
                let blend = |channel: u32| -> u32 {
                    let source_component = (color >> channel) & 0xff;
                    let destination_component = (destination >> channel) & 0xff;
                    let source_alpha = color >> 24;
                    let destination_alpha = destination >> 24;
                    let source_factor = d3d9_blend_factor(
                        src_blend,
                        source_component,
                        destination_component,
                        source_alpha,
                        destination_alpha,
                    );
                    let destination_factor = d3d9_blend_factor(
                        dest_blend,
                        source_component,
                        destination_component,
                        source_alpha,
                        destination_alpha,
                    );
                    (source_component * source_factor + destination_component * destination_factor)
                        .div_ceil(255)
                        .min(255)
                };
                let output_alpha = if opaque_alpha { 0xff } else { blend(24) };
                let output = (output_alpha << 24) | (blend(16) << 16) | (blend(8) << 8) | blend(0);
                bitmap.set_pixel(px, py, clip, output);
            } else {
                // X8R8G8B8 window surfaces must remain opaque; A8R8G8B8
                // intermediate surfaces retain their source alpha.
                let output = if opaque_alpha {
                    color | 0xff00_0000
                } else {
                    color
                };
                bitmap.set_pixel(px, py, clip, output);
            }
        }
    }
}

/// Returns one 8-bit D3DBLEND factor. The color and alpha components are
/// passed separately because SRCALPHA/DESTALPHA apply the same factor to
/// each color channel.
fn d3d9_blend_factor(
    factor: u32,
    source_component: u32,
    destination_component: u32,
    source_alpha: u32,
    destination_alpha: u32,
) -> u32 {
    match factor {
        1 => 0,   // ZERO
        2 => 255, // ONE
        3 => source_component,
        4 => 255 - source_component,
        5 => source_alpha,
        6 => 255 - source_alpha,
        7 => destination_alpha,
        8 => 255 - destination_alpha,
        9 => destination_component,
        10 => 255 - destination_component,
        11 => source_alpha.min(255 - destination_alpha), // SRCALPHASAT
        _ => 0,
    }
}

/// Offsets within a D3D9 resource's own private reservation (`base` below):
/// its object-to-vtable pointer, and the vtable itself. `Release` reaching
/// zero needs the first to turn an `object` pointer back into that `base`.
const D3D9_RESOURCE_OBJECT: usize = 0x100;
const D3D9_RESOURCE_VTABLE: usize = 0x200;

fn d3d9_create_resource<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    kind: D3d9ResourceKind,
    requested_size: usize,
    width: u32,
    height: u32,
    format: u32,
) -> Option<usize> {
    let method_count = match kind {
        // IDirect3DTexture9 adds eleven methods after IDirect3DResource9's
        // fourteen slots. IDirect3DSurface9 adds four.
        D3d9ResourceKind::Texture => 25,
        D3d9ResourceKind::Surface => 18,
        D3d9ResourceKind::VertexBuffer | D3d9ResourceKind::IndexBuffer => 14,
        D3d9ResourceKind::Shader => 3,
        D3d9ResourceKind::VertexDeclaration => 5,
    };
    let backing_size = requested_size.max(4096).min(16 * 1024 * 1024);
    let backing_pages = backing_size.div_ceil(PAGE_SIZE);
    let total_pages = 2 + backing_pages;
    let reservation = match state.space.reserve(None, total_pages * PAGE_SIZE) {
        Ok(reservation) => reservation,
        // Out of address space: real D3D9 apps commonly keep a resource
        // alive past their own last `Release` by relying on it staying
        // bound (or on some other reference pattern Tequila's binding-only
        // AddRef/Release in `d3d9_rebind` doesn't capture) — freeing the
        // instant a tracked refcount hits zero proved to free resources
        // the app still expected to use, a worse bug than the leak this
        // was meant to fix. So a zero-refcount resource is left allocated
        // (matching every other resource until the user's own session
        // genuinely runs out of room), and only reclaimed here, lazily,
        // under real address-space pressure.
        Err(_) => {
            reclaim_unreferenced_d3d9_resources(state);
            state.space.reserve(None, total_pages * PAGE_SIZE).ok()?
        }
    };
    let base = reservation.base;
    if state
        .space
        .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
        .is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    let object = base + D3D9_RESOURCE_OBJECT;
    let vtable = base + D3D9_RESOURCE_VTABLE;
    let backing = base + PAGE_SIZE * 2;
    let mut code = Vec::with_capacity(method_count * 32);
    let mut methods = Vec::with_capacity(method_count);
    for index in 0..method_count {
        let weak = Arc::downgrade(state);
        let entry = Box::new(ImportEntry::new(6, move |call| {
            let Some(state) = weak.upgrade() else {
                call.set_return_u64(0x8000_4005);
                return;
            };
            d3d9_resource_method(&state, object, device, kind, index, call);
        }));
        let address = base + PAGE_SIZE + code.len();
        code.extend_from_slice(&entry.stub());
        methods.push(address);
        state
            .graphics_entries
            .lock()
            .expect("graphics entries mutex")
            .push(entry);
    }
    let vtable_bytes: Vec<u8> = methods
        .iter()
        .flat_map(|address| (*address as u64).to_le_bytes())
        .collect();
    if state
        .host
        .write(object, &(vtable as u64).to_le_bytes())
        .is_err()
        || state.host.write(vtable, &vtable_bytes).is_err()
        || state.host.write(base + PAGE_SIZE, &code).is_err()
    {
        let _ = state.space.release(base);
        return None;
    }
    if let Ok(mut resources) = state.d3d9_resources.lock() {
        resources.insert(
            object,
            D3d9Resource {
                kind,
                backing,
                backing_size,
                width,
                height,
                format,
                pitch: width.saturating_mul(d3d9_format_bytes_per_pixel(format) as u32),
                refcount: 1,
                parent_texture: None,
                alpha_mask_shader: false,
            },
        );
    }
    Some(object)
}

fn d3d9_create_surface_view<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    texture: usize,
) -> Option<usize> {
    let parent = state.d3d9_resources.lock().ok()?.get(&texture).copied()?;
    if !matches!(parent.kind, D3d9ResourceKind::Texture) {
        return None;
    }
    let surface = d3d9_create_resource(
        state,
        device,
        D3d9ResourceKind::Surface,
        parent.backing_size,
        parent.width,
        parent.height,
        parent.format,
    )?;
    d3d9_resource_addref(state, texture);
    if let Ok(mut resources) = state.d3d9_resources.lock() {
        if let Some(view) = resources.get_mut(&surface) {
            view.backing = parent.backing;
            view.backing_size = parent.backing_size;
            view.pitch = parent.pitch;
            view.format = parent.format;
            view.parent_texture = Some(texture);
        }
    }
    Some(surface)
}

fn d3d9_get_render_target_data<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    call: &mut ImportCall,
) {
    let source_ptr = call.u64(1) as usize;
    let destination_ptr = call.u64(2) as usize;
    let mut resources = match state.d3d9_resources.lock() {
        Ok(resources) => resources,
        Err(_) => {
            call.set_return_u64(0x8000_4005);
            return;
        }
    };
    let (Some(source), Some(destination)) = (
        resources.get(&source_ptr).copied(),
        resources.get(&destination_ptr).copied(),
    ) else {
        call.set_return_u64(0x8876_086c); // D3DERR_INVALIDCALL
        return;
    };
    let mut destination = destination;
    if destination.format == 0
        && matches!(source.kind, D3d9ResourceKind::Surface)
        && source.width == destination.width
        && source.height == destination.height
    {
        // Some RootsMagic offscreen readback surfaces arrive as UNKNOWN.
        // The source render target defines the format for this copy.
        destination.format = source.format;
        destination.pitch = source.pitch;
        if let Some(stored) = resources.get_mut(&destination_ptr) {
            stored.format = source.format;
            stored.pitch = source.pitch;
        }
    }
    drop(resources);
    if !matches!(source.kind, D3d9ResourceKind::Surface)
        || !matches!(destination.kind, D3d9ResourceKind::Surface)
        || source.width != destination.width
        || source.height != destination.height
        || source.format != destination.format
    {
        call.set_return_u64(0x8876_086c);
        return;
    }
    let row_bytes = source.width as usize * d3d9_format_bytes_per_pixel(source.format);
    let rows = source.height as usize;
    let mut row = vec![0u8; row_bytes];
    for y in 0..rows {
        let source_offset = source.backing + y * source.pitch as usize;
        let destination_offset = destination.backing + y * destination.pitch as usize;
        if state.host.read(source_offset, &mut row).is_err()
            || state.host.write(destination_offset, &row).is_err()
        {
            call.set_return_u64(0x8007_0057);
            return;
        }
    }
    call.set_return_u64(0);
}

fn d3d9_get_render_target<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    let index = call.u64(1) as u32;
    let output = call.u64(2) as usize;
    if index != 0 || output == 0 {
        call.set_return_u64(0x8876_086c);
        return;
    }
    let existing = state.d3d9_render.lock().ok().and_then(|render| {
        render
            .get(&device)
            .and_then(|render| render.render_target.or(render.backbuffer))
    });
    let target = if let Some(target) = existing {
        target
    } else {
        let hwnd = state
            .d3d9_render
            .lock()
            .ok()
            .and_then(|render| render.get(&device).and_then(|render| render.hwnd));
        let Some(hwnd) = hwnd else {
            call.set_return_u64(0x8876_086c);
            return;
        };
        let surface_size = state.surfaces.lock().ok().and_then(|surfaces| {
            surfaces
                .get(&hwnd)
                .map(|surface| (surface.bitmap.width(), surface.bitmap.height()))
        });
        let (width, height) = surface_size.unwrap_or_else(|| real_backbuffer_size(state, hwnd));
        let Some(target) = d3d9_create_resource(
            state,
            device,
            D3d9ResourceKind::Surface,
            width as usize * height as usize * 4,
            width,
            height,
            21,
        ) else {
            call.set_return_u64(0x8007_000e);
            return;
        };
        if let Ok(mut render) = state.d3d9_render.lock() {
            let render = render.entry(device).or_default();
            render.backbuffer = Some(target);
        }
        target
    };
    d3d9_resource_addref(state, target);
    if state
        .host
        .write(output, &(target as u64).to_le_bytes())
        .is_ok()
    {
        call.set_return_u64(0);
    } else {
        call.set_return_u64(0x8007_0057);
    }
}

fn d3d9_present_backbuffer<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    hwnd: u64,
) {
    let backbuffer = state
        .d3d9_render
        .lock()
        .ok()
        .and_then(|render| render.get(&device).and_then(|render| render.backbuffer));
    let Some(info) = backbuffer.and_then(|target| d3d9_resource(state, target)) else {
        return;
    };
    let count = (info.width as usize).saturating_mul(info.height as usize);
    let byte_count = count.saturating_mul(4);
    if byte_count == 0 || byte_count > info.backing_size {
        return;
    }
    let mut bytes = vec![0u8; byte_count];
    if state.host.read(info.backing, &mut bytes).is_err() {
        return;
    }
    let pixels = bytes
        .chunks_exact(4)
        .map(|pixel| u32::from_le_bytes(pixel.try_into().unwrap()))
        .collect();
    if let Ok(mut surfaces) = state.surfaces.lock() {
        if let Some(surface) = surfaces.get_mut(&hwnd) {
            surface.bitmap = tequila_gdi::Bitmap::from_pixels(info.width, info.height, pixels);
            surface.mark_dirty();
        }
    }
}

fn d3d9_set_render_target<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    call: &mut ImportCall,
) {
    d3d9_sync_backbuffer_size(state, device);
    if call.u64(1) != 0 {
        call.set_return_u64(0x8876_086c);
        return;
    }
    let requested = call.u64(2) as usize;
    let target = if requested == 0 {
        state
            .d3d9_render
            .lock()
            .ok()
            .and_then(|render| render.get(&device).and_then(|render| render.backbuffer))
    } else {
        Some(requested)
    };
    let Some(target) = target else {
        call.set_return_u64(0x8876_086c);
        return;
    };
    if !state.d3d9_resources.lock().ok().is_some_and(|resources| {
        resources
            .get(&target)
            .is_some_and(|resource| matches!(resource.kind, D3d9ResourceKind::Surface))
    }) {
        call.set_return_u64(0x8876_086c);
        return;
    }
    d3d9_resource_addref(state, target);
    let old = state.d3d9_render.lock().ok().and_then(|mut render| {
        let render = render.entry(device).or_default();
        std::mem::replace(&mut render.render_target, Some(target))
    });
    if let Some(old) = old {
        d3d9_resource_release(state, old);
    }
    call.set_return_u64(0);
}

fn d3d9_sync_backbuffer_size<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, device: usize) {
    let (hwnd, backbuffer) = state
        .d3d9_render
        .lock()
        .ok()
        .and_then(|render| {
            render
                .get(&device)
                .map(|render| (render.hwnd, render.backbuffer))
        })
        .unwrap_or((None, None));
    let (Some(hwnd), Some(backbuffer)) = (hwnd, backbuffer) else {
        return;
    };
    let Some((width, height)) = state.surfaces.lock().ok().and_then(|surfaces| {
        surfaces
            .get(&hwnd)
            .map(|surface| (surface.bitmap.width(), surface.bitmap.height()))
    }) else {
        return;
    };
    if width == 0 || height == 0 {
        return;
    }
    if let Ok(mut resources) = state.d3d9_resources.lock() {
        if let Some(resource) = resources.get_mut(&backbuffer) {
            resource.width = width;
            resource.height = height;
            resource.pitch = width.saturating_mul(4);
        }
    }
    if let Ok(mut render) = state.d3d9_render.lock() {
        if let Some(render) = render.get_mut(&device) {
            render.viewport = Some((0, 0, width, height));
        }
    }
}

fn d3d9_resource_method<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    object: usize,
    device: usize,
    kind: D3d9ResourceKind,
    index: usize,
    call: &mut ImportCall,
) {
    let Some(resource) = state
        .d3d9_resources
        .lock()
        .ok()
        .and_then(|resources| resources.get(&object).copied())
    else {
        call.set_return_u64(0x8000_4005);
        return;
    };
    let D3d9Resource {
        backing,
        backing_size,
        width,
        height,
        format,
        ..
    } = resource;
    static LOGGED: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    let kind_index = match kind {
        D3d9ResourceKind::Texture => 0,
        D3d9ResourceKind::Surface => 1,
        D3d9ResourceKind::VertexBuffer
        | D3d9ResourceKind::IndexBuffer
        | D3d9ResourceKind::VertexDeclaration => 2,
        D3d9ResourceKind::Shader => return,
    };
    let bit = 1u64 << (index % 64);
    if LOGGED[kind_index].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        let args = (0..6)
            .map(|argument| format!("{:#x}", call.u64(argument)))
            .collect::<Vec<_>>();
        eprintln!("D3D9-RESOURCE kind={kind_index} method={index} args={args:?}");
    }
    let output_pointer = |slot: usize, bytes: &[u8]| {
        let output = call.u64(slot) as usize;
        output != 0 && state.host.write(output, bytes).is_ok()
    };
    match index {
        0 => {
            let output = call.u64(2) as usize;
            if output != 0
                && state
                    .host
                    .write(output, &(object as u64).to_le_bytes())
                    .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        1 => call.set_return_u64(u64::from(d3d9_resource_addref(state, object))),
        2 => {
            // Release. Does not free the resource immediately at zero —
            // see `reclaim_unreferenced_d3d9_resources` for why.
            call.set_return_u64(u64::from(d3d9_resource_release(state, object)));
        }
        3 => {
            if output_pointer(1, &(device as u64).to_le_bytes()) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        7 => call.set_return_u64(0), // SetPriority
        8 => call.set_return_u64(0), // GetPriority
        9 | 14 if !matches!(kind, D3d9ResourceKind::Surface) => call.set_return_u64(0),
        15 if !matches!(kind, D3d9ResourceKind::Surface) => call.set_return_u64(0),
        10 => call.set_return_u64(match kind {
            D3d9ResourceKind::Surface => 1,
            D3d9ResourceKind::Texture => 3,
            D3d9ResourceKind::VertexBuffer => 5,
            D3d9ResourceKind::IndexBuffer => 6,
            D3d9ResourceKind::Shader => 0,
            D3d9ResourceKind::VertexDeclaration => 0,
        }),
        11 if matches!(
            kind,
            D3d9ResourceKind::VertexBuffer | D3d9ResourceKind::IndexBuffer
        ) =>
        {
            let offset = call.u64(1) as u32 as usize;
            let size = (call.u64(2) as u32 as usize).min(backing_size.saturating_sub(offset));
            let data = backing.saturating_add(offset.min(backing_size.saturating_sub(1)));
            if size > 0 && output_pointer(3, &(data as u64).to_le_bytes()) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        12 if matches!(
            kind,
            D3d9ResourceKind::VertexBuffer | D3d9ResourceKind::IndexBuffer
        ) =>
        {
            call.set_return_u64(0);
        }
        13 if matches!(
            kind,
            D3d9ResourceKind::VertexBuffer | D3d9ResourceKind::IndexBuffer
        ) =>
        {
            let mut desc = [0u8; 24];
            desc[0..4].copy_from_slice(&(backing_size as u32).to_le_bytes());
            if output_pointer(1, &desc) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        17 if matches!(kind, D3d9ResourceKind::Texture) => {
            let mut desc = [0u8; 32];
            desc[0..4].copy_from_slice(&format.to_le_bytes());
            desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3DRTYPE_SURFACE
            desc[24..28].copy_from_slice(&width.to_le_bytes());
            desc[28..32].copy_from_slice(&height.to_le_bytes());
            if output_pointer(2, &desc) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        18 if matches!(kind, D3d9ResourceKind::Texture) => {
            if call.u64(1) != 0 {
                call.set_return_u64(0x8007_0057);
                return;
            }
            let output = call.u64(2) as usize;
            if output == 0 {
                call.set_return_u64(0x8000_4003);
                return;
            }
            let Some(surface) = d3d9_create_surface_view(state, device, object) else {
                call.set_return_u64(0x8000_4005);
                return;
            };
            if state
                .host
                .write(output, &(surface as u64).to_le_bytes())
                .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        12 if matches!(kind, D3d9ResourceKind::Surface) => {
            let mut desc = [0u8; 32];
            desc[0..4].copy_from_slice(&format.to_le_bytes());
            desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3DRTYPE_SURFACE
            desc[24..28].copy_from_slice(&width.to_le_bytes());
            desc[28..32].copy_from_slice(&height.to_le_bytes());
            if output_pointer(1, &desc) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        // The caller's observed texture interface places LockRect at slot 19
        // (it passes level, LOCKED_RECT*, RECT*, flags there). Populate it;
        // returning success with the output untouched leaves pBits as -1 and
        // makes RootsMagic fault while copying the locked pixels.
        19 if matches!(kind, D3d9ResourceKind::Texture) => {
            let mut locked = [0u8; 16];
            let pitch = width.saturating_mul(if format == D3DFMT_A8 { 1 } else { 4 });
            locked[0..4].copy_from_slice(&(pitch as i32).to_le_bytes());
            locked[8..16].copy_from_slice(&(backing as u64).to_le_bytes());
            if output_pointer(2, &locked) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        13 if matches!(kind, D3d9ResourceKind::Surface) => {
            let mut locked = [0u8; 16];
            locked[0..4].copy_from_slice(&(resource.pitch as i32).to_le_bytes());
            locked[8..16].copy_from_slice(&(backing as u64).to_le_bytes());
            if output_pointer(1, &locked) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        20 if matches!(kind, D3d9ResourceKind::Texture) => {
            if std::env::var_os("TEQUILA_D3D9_TEXTURE_TRACE").is_some() {
                static UNLOCK_DUMPS: AtomicU64 = AtomicU64::new(0);
                let sample = UNLOCK_DUMPS.fetch_add(1, Ordering::Relaxed);
                if sample < 32 {
                    let mut bytes = vec![0u8; backing_size];
                    if state.host.read(backing, &mut bytes).is_ok() {
                        let nonzero = bytes.iter().filter(|&&byte| byte != 0).count();
                        let _ =
                            std::fs::write(format!("/tmp/rm12-d3d9-unlock-{sample}.raw"), &bytes);
                        eprintln!(
                            "D3D9-UNLOCK-TRACE sample={sample} size={}x{} format={format} pitch={} bytes={} nonzero={nonzero}",
                            width, height, resource.pitch, bytes.len()
                        );
                    }
                }
            }
            // TEMPORARY, uncapped: every one of the 4 texture sizes this
            // app draws with (including the 1256x88 Facts-grid surface)
            // gets dumped on every unlock, not just
            // the global first-32. The existing cap above is shared across
            // the whole session and is exhausted long before Edit Person
            // opens, which is how 216x194 went unseen before.
            if std::env::var_os("TEQUILA_UNLOCK_ALL").is_some()
                && matches!(
                    (width, height),
                    (12, 54) | (64, 64) | (48, 48) | (216, 194) | (1256, 88)
                )
            {
                static ALL_UNLOCK_DUMPS: AtomicU64 = AtomicU64::new(0);
                let sample = ALL_UNLOCK_DUMPS.fetch_add(1, Ordering::Relaxed);
                if sample < 64 {
                    let mut bytes = vec![0u8; backing_size];
                    if state.host.read(backing, &mut bytes).is_ok() {
                        let nonzero = bytes.iter().filter(|&&byte| byte != 0).count();
                        let _ = std::fs::write(
                            format!("/tmp/rm12-unlock-all-{width}x{height}-{sample}.raw"),
                            &bytes,
                        );
                        eprintln!(
                            "D3D9-UNLOCK-ALL sample={sample} size={width}x{height} format={format} pitch={} bytes={} nonzero={nonzero}",
                            resource.pitch,
                            bytes.len()
                        );
                    }
                }
            }
            call.set_return_u64(0);
        }
        14 if matches!(kind, D3d9ResourceKind::Surface) => {
            // Surfaces obtained via GetSurfaceLevel share the parent
            // texture's `kind`-tagging gap in the Texture-only unlock dump
            // above: a texture locked through its surface view (common for
            // render-target-backed textures) never hit that trace. Same
            // uncapped, size-filtered dump here.
            if std::env::var_os("TEQUILA_UNLOCK_ALL").is_some()
                && matches!(
                    (width, height),
                    (12, 54) | (64, 64) | (48, 48) | (216, 194) | (1256, 88)
                )
            {
                static ALL_SURFACE_UNLOCK_DUMPS: AtomicU64 = AtomicU64::new(0);
                let sample = ALL_SURFACE_UNLOCK_DUMPS.fetch_add(1, Ordering::Relaxed);
                if sample < 64 {
                    let mut bytes = vec![0u8; backing_size];
                    if state.host.read(backing, &mut bytes).is_ok() {
                        let nonzero = bytes.iter().filter(|&&byte| byte != 0).count();
                        let _ = std::fs::write(
                            format!("/tmp/rm12-unlock-surface-{width}x{height}-{sample}.raw"),
                            &bytes,
                        );
                        eprintln!(
                            "D3D9-UNLOCK-SURFACE-ALL sample={sample} size={width}x{height} format={format} pitch={} bytes={} nonzero={nonzero}",
                            resource.pitch,
                            bytes.len()
                        );
                    }
                }
            }
            call.set_return_u64(0)
        }
        _ => call.set_return_u64(0),
    }
}

/// A `D3DCAPS9` reporting a generic, generously capable Shader-Model-3 HAL
/// device: real D3D9 apps (FireMonkey's `FMX.Context.DX9` among them) read
/// this once at startup and gate later device/context creation on it, so a
/// caps struct left zeroed (the previous behavior, since this vtable slot
/// was unimplemented and fell through to the generic "xor eax,eax; ret
/// S_OK" stub shared by every unmapped `IDirect3D9` method) silently told
/// the guest no texture, shader, or multi-render-target capability
/// exists — confirmed live as the cause of RootsMagic 12's "Cannot create
/// Direct3D device" error when opening a second top-level window (Edit
/// Person), which validates against these cached-at-startup caps before
/// ever calling `CreateDevice` again. Bit-flag fields report every bit set
/// (claim support for everything Tequila doesn't itself refuse elsewhere,
/// e.g. in `check_device_type`/`check_device_format`); numeric limit
/// fields use generous, internally-consistent real-GPU-like values. Field
/// order and sizes follow the stable, unchanged-since-DirectX-9.0
/// `D3DCAPS9` layout (`d3d9caps.h`), which is pointer-free and so has an
/// identical layout on x86 and x64.
fn d3d9_caps9_bytes() -> [u8; 300] {
    const ALL_BITS: u32 = 0xffff_ffff;
    let ints: [u32; 64] = [
        1,        // DeviceType = D3DDEVTYPE_HAL
        0,        // AdapterOrdinal
        ALL_BITS, // Caps
        ALL_BITS, // Caps2
        ALL_BITS, // Caps3
        ALL_BITS, // PresentationIntervals
        ALL_BITS, // CursorCaps
        ALL_BITS, // DevCaps
        ALL_BITS, // PrimitiveMiscCaps
        ALL_BITS, // RasterCaps
        ALL_BITS, // ZCmpCaps
        ALL_BITS, // SrcBlendCaps
        ALL_BITS, // DestBlendCaps
        ALL_BITS, // AlphaCmpCaps
        ALL_BITS, // ShadeCaps
        ALL_BITS, // TextureCaps
        ALL_BITS, // TextureFilterCaps
        ALL_BITS, // CubeTextureFilterCaps
        ALL_BITS, // VolumeTextureFilterCaps
        ALL_BITS, // TextureAddressCaps
        ALL_BITS, // VolumeTextureAddressCaps
        ALL_BITS, // LineCaps
        8192,     // MaxTextureWidth
        8192,     // MaxTextureHeight
        2048,     // MaxVolumeExtent
        8192,     // MaxTextureRepeat
        8192,     // MaxTextureAspectRatio
        16,       // MaxAnisotropy
        // MaxVertexW, GuardBand{Left,Top,Right,Bottom}, ExtentsAdjust: floats, filled below
        0,
        0,
        0,
        0,
        0,
        0,
        ALL_BITS,    // StencilCaps
        ALL_BITS,    // FVFCaps
        ALL_BITS,    // TextureOpCaps
        8,           // MaxTextureBlendStages
        16,          // MaxSimultaneousTextures
        ALL_BITS,    // VertexProcessingCaps
        8,           // MaxActiveLights
        6,           // MaxUserClipPlanes
        4,           // MaxVertexBlendMatrices
        8,           // MaxVertexBlendMatrixIndex
        0,           // MaxPointSize: float, filled below
        0x000f_ffff, // MaxPrimitiveCount
        0x00ff_ffff, // MaxVertexIndex
        16,          // MaxStreams
        508,         // MaxStreamStride
        0xffff_0300, // VertexShaderVersion = D3DVS_VERSION(3,0)
        256,         // MaxVertexShaderConst
        0xffff_0300, // PixelShaderVersion = D3DPS_VERSION(3,0)
        0,           // PixelShader1xMaxValue: float, filled below
        ALL_BITS,    // DevCaps2
        0,           // MaxNpatchTessellationLevel: float, filled below
        0,           // Reserved5
        0,           // MasterAdapterOrdinal
        0,           // AdapterOrdinalInGroup
        1,           // NumberOfAdaptersInGroup
        ALL_BITS,    // DeclTypes
        4,           // NumSimultaneousRTs
        ALL_BITS,    // StretchRectFilterCaps
        ALL_BITS,    // VS20Caps.Caps
        24,          // VS20Caps.DynamicFlowControlDepth
    ];
    let floats: [(usize, f32); 7] = [
        (28, 1.0e10), // MaxVertexW
        (29, 1.0e4),  // GuardBandLeft
        (30, 1.0e4),  // GuardBandTop
        (31, 1.0e4),  // GuardBandRight
        (32, 1.0e4),  // GuardBandBottom
        (33, 0.0),    // ExtentsAdjust
        (44, 256.0),  // MaxPointSize
    ];
    let mut words = ints.to_vec();
    for (index, value) in floats {
        words[index] = value.to_bits();
    }
    words[52] = (65504.0f32).to_bits(); // PixelShader1xMaxValue
    words[54] = (1.0f32).to_bits(); // MaxNpatchTessellationLevel
                                    // VS20Caps.{NumTemps, StaticFlowControlDepth}, MaxVShaderInstructionsExecuted,
                                    // MaxVertexShader30InstructionSlots, PS20Caps.{Caps, DynamicFlowControlDepth,
                                    // NumTemps, StaticFlowControlDepth, NumInstructionSlots},
                                    // MaxPShaderInstructionsExecuted, MaxPixelShader30InstructionSlots.
    words.extend_from_slice(&[
        32,       // VS20Caps.NumTemps
        4,        // VS20Caps.StaticFlowControlDepth
        0xffff,   // MaxVShaderInstructionsExecuted
        32768,    // MaxVertexShader30InstructionSlots
        ALL_BITS, // PS20Caps.Caps
        24,       // PS20Caps.DynamicFlowControlDepth
        32,       // PS20Caps.NumTemps
        4,        // PS20Caps.StaticFlowControlDepth
        512,      // PS20Caps.NumInstructionSlots
        0xffff,   // MaxPShaderInstructionsExecuted
        32768,    // MaxPixelShader30InstructionSlots
    ]);
    let mut bytes = [0u8; 300];
    for (index, word) in words.iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

fn d3d9_entry<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    base: usize,
    code: &mut Vec<u8>,
    arity: usize,
    handler: impl Fn(&mut ImportCall) + Send + Sync + 'h,
) -> usize {
    let entry = Box::new(ImportEntry::new(arity, handler));
    let address = base + PAGE_SIZE + code.len();
    code.extend_from_slice(&entry.stub());
    state
        .graphics_entries
        .lock()
        .expect("graphics entries mutex")
        .push(entry);
    address
}

const D2D_FACTORY_IID: [u8; 16] = [
    0x47, 0x22, 0x15, 0x06, 0x50, 0x6f, 0x5a, 0x46, 0x92, 0x45, 0x11, 0x8b, 0xfd, 0x3b, 0x60, 0x07,
];

fn guest_objects<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>) -> Option<GuestObjects> {
    let mut stored = state.graphics_objects.lock().ok()?;
    let base = if let Some(base) = *stored {
        base
    } else {
        let reservation = state.space.reserve(None, PAGE_SIZE * PAGE_COUNT).ok()?;
        let base = reservation.base;
        if state
            .space
            .commit(base, reservation.size, Protection::READ_WRITE_EXECUTE, 0)
            .is_err()
        {
            let _ = state.space.release(base);
            return None;
        }
        if initialize_objects(state, base).is_err() {
            let _ = state.space.release(base);
            return None;
        }
        *stored = Some(base);
        base
    };
    Some(GuestObjects {
        factory: base + FACTORY_OBJECT,
        write_factory: base + WRITE_FACTORY_OBJECT,
    })
}

fn initialize_objects<'h, H: Host + Sync>(
    state: &Arc<ProcessState<'h, H>>,
    base: usize,
) -> Result<(), ()> {
    let factory = base + FACTORY_OBJECT;
    let target = base + TARGET_OBJECT;
    let dc_target = base + DC_TARGET_OBJECT;
    let resource = base + RESOURCE_OBJECT;
    let write_factory = base + WRITE_FACTORY_OBJECT;
    let fallback_builder = base + FALLBACK_BUILDER_OBJECT;
    let font_collection = base + FONT_COLLECTION_OBJECT;
    let font_family = base + FONT_FAMILY_OBJECT;
    let font = base + FONT_OBJECT;
    let font_face = base + FONT_FACE_OBJECT;
    let font_names = base + FONT_NAMES_OBJECT;
    let font_file = base + FONT_FILE_OBJECT;
    let font_file_loader = base + FONT_FILE_LOADER_OBJECT;
    let font_file_stream = base + FONT_FILE_STREAM_OBJECT;
    let selected_font = tequila_gdi::Font::create(-16, 0, 400, false, false, false, 0, "Segoe UI");
    let font_bytes = super::text::font_data(&selected_font).ok_or(())?;
    if FONT_FILE_DATA_OFFSET + font_bytes.len() > PAGE_SIZE * PAGE_COUNT
        || state
            .host
            .write(base + FONT_FILE_DATA_OFFSET, &font_bytes)
            .is_err()
    {
        return Err(());
    }
    let font_file_size = font_bytes.len() as u64;
    let mut code = Vec::new();

    let no_op = add_code_stub(&mut code, base, vec![0x31, 0xc0, 0xc3]); // xor eax,eax; ret
    let add_ref = add_code_stub(&mut code, base, vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let qi_factory = add_code_stub(&mut code, base, output_object_stub(2, factory, 0));
    let qi_target = add_code_stub(&mut code, base, output_object_stub(2, target, 0));
    let qi_resource = add_code_stub(&mut code, base, output_object_stub(2, resource, 0));
    let qi_write_factory = add_code_stub(&mut code, base, output_object_stub(2, write_factory, 0));
    let qi_fallback_builder =
        add_code_stub(&mut code, base, output_object_stub(2, fallback_builder, 0));
    let qi_font_collection =
        add_code_stub(&mut code, base, output_object_stub(2, font_collection, 0));
    let qi_font_family = add_code_stub(&mut code, base, output_object_stub(2, font_family, 0));
    let weak = Arc::downgrade(state);
    let qi_font = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let iid_ptr = call.u64(1) as usize;
        let output = call.u64(2) as usize;
        if iid_ptr == 0 || output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let mut iid = [0u8; 16];
        if state.host.read(iid_ptr, &mut iid).is_err() {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if graphics_trace(&state) && DWRITE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            eprintln!("DWRITE-QI font iid={iid:02x?}");
        }
        if iid == IID_IUNKNOWN || iid == IID_IDWRITE_FONT {
            if state
                .host
                .write(output, &call.u64(0).to_le_bytes())
                .is_err()
            {
                call.set_return_u64(0x8000_4003);
            } else {
                call.set_return_u64(0);
            }
        } else {
            let _ = state.host.write(output, &0u64.to_le_bytes());
            call.set_return_u64(0x8000_4002);
        }
    });
    let weak = Arc::downgrade(state);
    let qi_font_face = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let iid_ptr = call.u64(1) as usize;
        let output = call.u64(2) as usize;
        if iid_ptr == 0 || output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let mut iid = [0u8; 16];
        if state.host.read(iid_ptr, &mut iid).is_err() {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if graphics_trace(&state) && DWRITE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            eprintln!("DWRITE-QI font_face iid={iid:02x?}");
        }
        // IDWriteFontFace5 has methods beyond the vtable we implement. Do
        // not claim support: Skia checks this HRESULT and falls back to the
        // IDWriteFontFace3 methods that this object provides.
        const IID_FONT_FACE5: [u8; 16] = [
            0xa5, 0xf3, 0xef, 0x98, 0x67, 0xb6, 0x9a, 0x47, 0xb1, 0x45, 0xe2, 0xfa, 0x5b, 0x9f,
            0xdc, 0x29,
        ];
        if iid == IID_FONT_FACE5 {
            let _ = state.host.write(output, &0u64.to_le_bytes());
            call.set_return_u64(0x8000_4002);
        } else if state
            .host
            .write(output, &(font_face as u64).to_le_bytes())
            .is_ok()
        {
            call.set_return_u64(0);
        } else {
            call.set_return_u64(0x8007_0057);
        }
    });
    let qi_font_names = add_code_stub(&mut code, base, output_object_stub(2, font_names, 0));
    let get_factory = add_code_stub(&mut code, base, output_object_stub(1, factory, 0));
    let create_text_format = graphics_entry(state, base, &mut code, 9, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(8) as usize;
            if output == 0 {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            if !write_null_interface(&state, output) {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            let size = call.f32(6).clamp(1.0, 256.0);
            let weight = call.u64(3) as u32;
            let style = call.u64(4) as u32;
            let stretch = call.u64(5) as u32;
            let key = (size.to_bits(), weight, style, stretch);
            let Ok(mut formats) = state.graphics_text_formats.lock() else {
                call.set_return_u64(0x8007_000E);
                return;
            };
            if let Some(&object) = formats.get(&key) {
                if state
                    .host
                    .write(output, &(object as u64).to_le_bytes())
                    .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8007_0057);
                }
                return;
            }
            let index = formats.len();
            if index >= TEXT_FORMAT_CAPACITY {
                call.set_return_u64(0x8007_000E);
                return;
            }
            let object = base + TEXT_FORMATS_OFFSET + index * 32;
            if graphics_trace(&state) && DWRITE_FORMAT_LOGS.fetch_add(1, Ordering::Relaxed) < 32 {
                eprintln!(
                    "DWRITE-SCALE text-format size_dip={size:?} system_dpi={} weight={} style={} family_ptr={:#x}",
                    state.display.dpi(),
                    weight,
                    style,
                    call.u64(1)
                );
            }
            let _ = state
                .host
                .write(object, &((base + RESOURCE_VTABLE) as u64).to_le_bytes());
            let _ = state.host.write(object + 8, &size.to_le_bytes());
            let _ = state.host.write(object + 12, &weight.to_le_bytes());
            let _ = state.host.write(object + 16, &style.to_le_bytes());
            let _ = state.host.write(object + 20, &stretch.to_le_bytes());
            if state
                .host
                .write(output, &(object as u64).to_le_bytes())
                .is_ok()
            {
                formats.insert(key, object);
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
    });
    let create_text_layout = text_layout_entry(state, base, &mut code, false);
    let create_gdi_text_layout = text_layout_entry(state, base, &mut code, true);
    let get_font_family = add_code_stub(&mut code, base, output_object_stub(2, font_family, 0));
    let get_font_collection =
        add_code_stub(&mut code, base, output_object_stub(1, font_collection, 0));
    let get_font = add_code_stub(&mut code, base, output_object_stub(2, font, 0));
    let font_variants = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let get_first_matching_font = {
        let weak = Arc::downgrade(state);
        let font_variants = Arc::clone(&font_variants);
        graphics_entry(state, base, &mut code, 5, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let weight = call.u64(1) as u32;
            let stretch = call.u64(2) as u32;
            let style = call.u64(3) as u32;
            if graphics_trace(&state) {
                eprintln!("DWRITE-SEQ matchfont weight={weight} stretch={stretch} style={style}");
            }
            let out = call.u64(4) as usize;
            if out == 0 {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            if !write_null_interface(&state, out) {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            let object = if (weight, stretch, style) == (400, 5, 0) {
                font
            } else {
                let key = (weight, stretch, style);
                let Ok(mut variants) = font_variants.lock() else {
                    call.set_return_u64(0x8007_000E);
                    return;
                };
                if let Some(&object) = variants.get(&key) {
                    object
                } else {
                    let index = variants.len();
                    if index >= FONT_VARIANT_CAPACITY {
                        call.set_return_u64(0x8007_000E);
                        return;
                    }
                    let object = base + FONT_VARIANTS_OFFSET + index * 32;
                    if state
                        .host
                        .write(object, &((base + FONT_VTABLE) as u64).to_le_bytes())
                        .is_err()
                        || state.host.write(object + 8, &weight.to_le_bytes()).is_err()
                        || state
                            .host
                            .write(object + 12, &stretch.to_le_bytes())
                            .is_err()
                        || state.host.write(object + 16, &style.to_le_bytes()).is_err()
                    {
                        call.set_return_u64(0x8007_0057);
                        return;
                    }
                    variants.insert(key, object);
                    object
                }
            };
            if state
                .host
                .write(out, &(object as u64).to_le_bytes())
                .is_ok()
            {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        })
    };
    let get_one = add_code_stub(&mut code, base, vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let get_dpi = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 3, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let dpi = state.display.dpi() as f32;
            let (dpi_x, dpi_y) = (call.u64(1) as usize, call.u64(2) as usize);
            let _ = state.host.write(dpi_x, &dpi.to_le_bytes());
            let _ = state.host.write(dpi_y, &dpi.to_le_bytes());
        })
    };
    let get_target_hwnd = add_code_stub(&mut code, base, vec![0x48, 0x8b, 0x41, 0x08, 0xc3]);
    let get_pixel_size = add_code_stub(
        &mut code,
        base,
        vec![
            0x8b, 0x41, 0x10, // mov eax, [rcx+16] (width)
            0x8b, 0x51, 0x14, // mov edx, [rcx+20] (height)
            0x48, 0xc1, 0xe2, 0x20, // shl rdx, 32
            0x48, 0x09, 0xd0, // or rax, rdx
            0xc3,
        ],
    );
    let get_size = add_code_stub(
        &mut code,
        base,
        vec![
            0x48, 0xb8, 0x00, 0x00, 0x48, 0x44, 0x00, 0x00, 0x16, 0x44, 0xc3,
        ],
    ); // 800.0f x 600.0f
    let get_pixel_format = add_code_stub(
        &mut code,
        base,
        vec![
            0x48, 0xb8, 0x57, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xc3,
        ],
    );
    let get_max_bitmap_size =
        add_code_stub(&mut code, base, vec![0xb8, 0x00, 0x40, 0x00, 0x00, 0xc3]);
    // SetTransform/GetTransform: FireMonkey/Skia establish the render
    // target's device scale by calling SetTransform with a scale matrix
    // (D2D1::Matrix3x2F::Scale), not just SetDpi — some draws reach their
    // real on-screen size only through this path. A hardcoded-identity
    // GetTransform (the previous stub) and a no-op SetTransform meant that
    // scale was silently dropped: text and shapes stayed rendered at 1x
    // DIP==pixel while the surrounding, already-DPI-correct layout expected
    // them at the real scale, undersizing them and leaving them blurry
    // where the app then stretched the result to fit. Only the uniform
    // scale (m11) is honored, matching the DWRITE_MATRIX handling above:
    // Tequila has no real rotate/skew transform support.
    let set_transform = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 2, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let target = call.u64(0) as usize;
            let matrix = call.u64(1) as usize;
            if matrix == 0 {
                return;
            }
            let mut raw = [0u8; 24];
            if state.host.read(matrix, &mut raw).is_err() {
                return;
            }
            let values: [f32; 6] = std::array::from_fn(|i| {
                f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap())
            });
            state
                .graphics_target_transform
                .lock()
                .expect("graphics target transform mutex")
                .insert(target, values);
        })
    };
    let get_transform = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 2, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let target = call.u64(0) as usize;
            let output = call.u64(1) as usize;
            if output == 0 {
                return;
            }
            let values = target_transform(&state, target);
            let mut bytes = [0u8; 24];
            for (i, v) in values.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            let _ = state.host.write(output, &bytes);
        })
    };
    let get_zero_u32 = add_code_stub(&mut code, base, vec![0x31, 0xc0, 0xc3]);
    let get_tags = add_code_stub(
        &mut code,
        base,
        vec![
            0x48, 0x85, 0xd2, 0x74, 0x04, 0x48, 0x89, 0x02, 0x4d, 0x85, 0xc0, 0x74, 0x04, 0x49,
            0x89, 0x00, 0xc3,
        ],
    );
    let resize = add_code_stub(&mut code, base, vec![0x31, 0xc0, 0xc3]); // S_OK
    let weak = Arc::downgrade(state);
    let create_hwnd_target = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let properties = call.u64(2) as usize;
        let output = call.u64(3) as usize;
        if properties == 0 || output == 0 {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let mut hwnd_bytes = [0u8; 8];
        if state.host.read(properties, &mut hwnd_bytes).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let hwnd = u64::from_le_bytes(hwnd_bytes);
        let size = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| {
                windows
                    .client_rect(hwnd)
                    .map(|r| (r.width().max(0) as u32, r.height().max(0) as u32))
            })
            .unwrap_or((800, 600));
        let _ = state.host.write(target + 8, &hwnd.to_le_bytes());
        let _ = state.host.write(target + 16, &size.0.to_le_bytes());
        let _ = state.host.write(target + 20, &size.1.to_le_bytes());
        let _ = state.host.write(output, &(target as u64).to_le_bytes());
        call.set_return_u64(0);
    });

    let mut factory_vtable = vec![no_op; 23];
    factory_vtable[0] = qi_factory;
    factory_vtable[1] = add_ref;
    factory_vtable[2] = add_ref;
    factory_vtable[4] = get_dpi;
    // ID2D1Factory slots 13 and 14 are CreateWicBitmapRenderTarget and
    // CreateHwndRenderTarget respectively.
    factory_vtable[14] = create_hwnd_target;
    let weak = Arc::downgrade(state);
    let create_wic_target = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(3) as usize;
        if output == 0 {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let hwnd = state
            .surfaces
            .lock()
            .ok()
            .and_then(|surfaces| {
                surfaces
                    .iter()
                    .max_by_key(|(_, surface)| {
                        surface.bitmap.width() as u64 * surface.bitmap.height() as u64
                    })
                    .map(|(hwnd, _)| *hwnd)
            })
            .unwrap_or(0);
        let size = state
            .windows
            .lock()
            .ok()
            .and_then(|windows| {
                windows
                    .client_rect(hwnd)
                    .map(|r| (r.width().max(0) as u32, r.height().max(0) as u32))
            })
            .unwrap_or((800, 600));
        let _ = state.host.write(target + 8, &hwnd.to_le_bytes());
        let _ = state.host.write(target + 16, &size.0.to_le_bytes());
        let _ = state.host.write(target + 20, &size.1.to_le_bytes());
        let _ = state.host.write(output, &(target as u64).to_le_bytes());
        call.set_return_u64(0);
    });
    factory_vtable[13] = create_wic_target;
    factory_vtable[15] = add_code_stub(&mut code, base, output_object_stub(3, 0, 0x887A_0004));
    let create_dc_target = add_code_stub(&mut code, base, output_object_stub(2, dc_target, 0));
    factory_vtable[16] = create_dc_target;
    for table in [
        base + FACTORY_VTABLE,
        base + TARGET_VTABLE,
        base + RESOURCE_VTABLE,
        base + WRITE_FACTORY_VTABLE,
        base + FALLBACK_BUILDER_VTABLE,
        base + FONT_COLLECTION_VTABLE,
        base + FONT_FAMILY_VTABLE,
        base + FONT_VTABLE,
        base + FONT_FACE_VTABLE,
        base + GLYPH_ANALYSIS_VTABLE,
        base + FONT_NAMES_VTABLE,
        base + D2D_BITMAP_VTABLE,
    ] {
        // Delphi's interface cleanup helper calls the fourth negative vtable
        // slot with a release flag. Keep that private slot valid alongside
        // the normal COM IUnknown entries.
        put_vtable(state, table - 4 * 8, &[no_op; 4])?;
    }
    put_vtable(state, base + FACTORY_VTABLE, &factory_vtable)?;

    let mut target_vtable = vec![no_op; 60];
    target_vtable[0] = qi_target;
    target_vtable[1] = add_ref;
    target_vtable[2] = add_ref;
    target_vtable[3] = get_factory;
    for (slot, out_index) in [
        (4usize, 5usize),
        (5, 3),
        (6, 4),
        (7, 4),
        (8, 3),
        (9, 5),
        (10, 4),
        (11, 4),
        (12, 5),
        (13, 2),
        (14, 1),
    ] {
        target_vtable[slot] =
            add_code_stub(&mut code, base, output_object_stub(out_index, resource, 0));
    }
    target_vtable[31] = get_transform;
    target_vtable[33] = get_zero_u32;
    target_vtable[35] = get_zero_u32;
    target_vtable[37] = add_code_stub(&mut code, base, output_object_stub(1, 0, 0));
    target_vtable[39] = get_tags;
    let weak = Arc::downgrade(state);
    let clear = graphics_entry(state, base, &mut code, 2, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let hwnd = target_hwnd(&state, call.u64(0) as usize);
        let color_ptr = call.u64(1) as usize;
        if let Some(hwnd) = hwnd {
            let pixel = read_color(&state, color_ptr).unwrap_or(0);
            if let Ok(mut surfaces) = state.surfaces.lock() {
                if let Some(surface) = surfaces.get_mut(&hwnd) {
                    let bounds = surface.bitmap.bounds();
                    surface.bitmap.fill(&bounds, &bounds, pixel);
                    surface.mark_dirty();
                }
            }
        }
    });
    let weak = Arc::downgrade(state);
    let fill_rect = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let target = call.u64(0) as usize;
        let hwnd = target_hwnd(&state, target);
        let rect_ptr = call.u64(1) as usize;
        let brush = call.u64(2) as usize;
        let mut bytes = [0u8; 16];
        let mut color_bytes = [0u8; 4];
        let rect_ok = rect_ptr != 0 && state.host.read(rect_ptr, &mut bytes).is_ok();
        let color_ok = brush != 0
            && state
                .host
                .read(brush.saturating_add(8), &mut color_bytes)
                .is_ok();
        if let (Some(hwnd), true, true) = (hwnd, rect_ok, color_ok) {
            let scale = target_scale(&state, target);
            let values: [f32; 4] = std::array::from_fn(|i| {
                f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()) * scale
            });
            let rect = tequila_gdi::Rect::new(
                values[0].floor() as i32,
                values[1].floor() as i32,
                values[2].ceil() as i32,
                values[3].ceil() as i32,
            );
            let color = u32::from_le_bytes(color_bytes);
            if let Ok(mut surfaces) = state.surfaces.lock() {
                if let Some(surface) = surfaces.get_mut(&hwnd) {
                    let bounds = surface.bitmap.bounds();
                    surface.bitmap.fill(&rect, &bounds, color);
                    surface.mark_dirty();
                }
            }
        }
    });
    let weak = Arc::downgrade(state);
    let create_bitmap = graphics_entry(state, base, &mut code, 6, move |call| {
        let Some(state) = weak.upgrade() else { return };
        d2d_create_bitmap(&state, base, call);
    });
    let weak = Arc::downgrade(state);
    let draw_bitmap = graphics_entry(state, base, &mut code, 6, move |call| {
        let Some(state) = weak.upgrade() else { return };
        d2d_draw_bitmap(&state, call);
    });
    let draw_text = graphics_entry(state, base, &mut code, 8, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            draw_dwrite_text(
                &state,
                call.u64(0) as usize,
                call.u64(1) as usize,
                call.u64(2) as usize,
                call.u64(3) as usize,
                call.u64(4) as usize,
                call.u64(5) as usize,
            );
        }
    });
    let draw_text_layout = graphics_entry(state, base, &mut code, 5, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let point = call.u64(1);
            draw_dwrite_layout(
                &state,
                call.u64(0) as usize,
                point,
                call.u64(2) as usize,
                call.u64(3) as usize,
            );
        }
    });
    let draw_glyph_run = graphics_entry(state, base, &mut code, 5, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            draw_dwrite_glyph_run(
                &state,
                call.u64(0) as usize,
                call.u64(1),
                call.u64(2) as usize,
                call.u64(3) as usize,
            );
        }
    });
    let begin_draw = add_code_stub(&mut code, base, vec![0xc3]);
    let weak = Arc::downgrade(state);
    let end_draw = graphics_entry(state, base, &mut code, 1, move |call| {
        if let Some(state) = weak.upgrade() {
            if let Some(hwnd) = target_hwnd(&state, call.u64(0) as usize) {
                super::paint::present(&state, hwnd);
            }
        }
        call.set_return_u64(0);
    });
    // SetDpi/GetDpi: a render target draws in DIPs (device-independent
    // pixels), scaled to device pixels by its own DPI, which starts at the
    // host's real DPI (the same "system DPI" GetDesktopDpi reports) and can
    // be changed with SetDpi. Every DIP-consuming draw call above
    // (fill_rect, draw_text, draw_text_layout, draw_glyph_run) looks this
    // up to convert; without it they would treat DIPs as device pixels
    // outright, undersizing everything on a HiDPI host.
    let set_dpi = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 3, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let target = call.u64(0) as usize;
            let dpi_x = call.f32(1);
            let dpi_y = call.f32(2);
            if graphics_trace(&state) && DWRITE_DPI_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
                eprintln!(
                    "DWRITE-SCALE SetDpi target={target:#x} dpi=({dpi_x:?},{dpi_y:?}) system_dpi={}",
                    state.display.dpi()
                );
            }
            if dpi_x.is_finite() && dpi_x > 0.0 {
                state
                    .graphics_target_dpi
                    .lock()
                    .expect("graphics target dpi mutex")
                    .insert(target, dpi_x);
            }
        })
    };
    let get_target_dpi = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 3, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let dpi = target_dpi(&state, call.u64(0) as usize);
            let (dpi_x, dpi_y) = (call.u64(1) as usize, call.u64(2) as usize);
            let _ = state.host.write(dpi_x, &dpi.to_le_bytes());
            let _ = state.host.write(dpi_y, &dpi.to_le_bytes());
        })
    };
    target_vtable[17] = fill_rect;
    target_vtable[4] = create_bitmap;
    target_vtable[26] = draw_bitmap;
    target_vtable[27] = draw_text;
    target_vtable[28] = draw_text_layout;
    target_vtable[29] = draw_glyph_run;
    target_vtable[30] = set_transform;
    target_vtable[31] = get_transform;
    target_vtable[47] = clear;
    target_vtable[48] = begin_draw;
    target_vtable[49] = end_draw;
    target_vtable[50] = get_pixel_format;
    target_vtable[51] = set_dpi;
    target_vtable[52] = get_target_dpi;
    target_vtable[53] = get_size;
    target_vtable[54] = get_pixel_size;
    target_vtable[55] = get_max_bitmap_size;
    target_vtable[57] = get_zero_u32; // CheckWindowState
    target_vtable[58] = resize;
    target_vtable[59] = get_target_hwnd;
    put_vtable(state, base + TARGET_VTABLE, &target_vtable)?;

    // ID2D1Bitmap resources returned by CreateBitmap need their own stable
    // object addresses: DrawBitmap receives those pointers later, after the
    // caller has released its creation buffers.
    let mut bitmap_vtable = vec![no_op; 11];
    let weak = Arc::downgrade(state);
    bitmap_vtable[0] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(2) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003);
        } else if state.host.write(output, &call.u64(0).to_le_bytes()).is_ok() {
            call.set_return_u64(0);
        } else {
            call.set_return_u64(0x8007_0057);
        }
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[1] = graphics_entry(state, base, &mut code, 1, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let object = call.u64(0) as usize;
        call.set_return_u64(u64::from(d2d_bitmap_addref(&state, object)));
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[2] = graphics_entry(state, base, &mut code, 1, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let object = call.u64(0) as usize;
        // Release. Does not free the bitmap immediately at zero — see
        // `reclaim_unreferenced_d2d_bitmaps` for why.
        call.set_return_u64(u64::from(d2d_bitmap_release(&state, object)));
    });
    bitmap_vtable[3] = add_code_stub(&mut code, base, output_object_stub(1, factory, 0));
    let weak = Arc::downgrade(state);
    bitmap_vtable[4] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let bitmap = call.u64(0) as usize;
        let (Some(info), dpi_x, dpi_y) = (
            state
                .graphics_bitmaps
                .lock()
                .ok()
                .and_then(|items| items.get(&bitmap).cloned()),
            call.u64(1) as usize,
            call.u64(2) as usize,
        ) else {
            call.set_return_u64(0x8007_0057);
            return;
        };
        let _ = state.host.write(dpi_x, &info.dpi_x.to_le_bytes());
        let _ = state.host.write(dpi_y, &info.dpi_y.to_le_bytes());
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[5] = graphics_entry(state, base, &mut code, 1, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let bitmap = call.u64(0) as usize;
        if let Some(info) = state
            .graphics_bitmaps
            .lock()
            .ok()
            .and_then(|items| items.get(&bitmap).cloned())
        {
            let width = (info.width as f32 * 96.0 / info.dpi_x.max(1.0)).to_bits() as u64;
            let height = (info.height as f32 * 96.0 / info.dpi_y.max(1.0)).to_bits() as u64;
            call.set_return_u64(width | (height << 32));
        } else {
            call.set_return_u64(0);
        }
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[6] = graphics_entry(state, base, &mut code, 1, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let bitmap = call.u64(0) as usize;
        if let Some(info) = state
            .graphics_bitmaps
            .lock()
            .ok()
            .and_then(|items| items.get(&bitmap).cloned())
        {
            call.set_return_u64(u64::from(info.width) | (u64::from(info.height) << 32));
        } else {
            call.set_return_u64(0);
        }
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[7] = graphics_entry(state, base, &mut code, 1, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let bitmap = call.u64(0) as usize;
        if let Some(info) = state
            .graphics_bitmaps
            .lock()
            .ok()
            .and_then(|items| items.get(&bitmap).cloned())
        {
            call.set_return_u64(u64::from(info.pixel_format) | (u64::from(info.alpha_mode) << 32));
        } else {
            call.set_return_u64(0);
        }
    });
    let weak = Arc::downgrade(state);
    bitmap_vtable[10] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        d2d_bitmap_copy_from_memory(&state, call);
    });
    put_vtable(state, base + D2D_BITMAP_VTABLE, &bitmap_vtable)?;

    let bind_dc = graphics_entry(state, base, &mut code, 3, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let this = call.u64(0) as usize;
            let dc = call.u64(1);
            let hwnd = state
                .gdi
                .lock()
                .ok()
                .and_then(|gdi| gdi.dcs.get(&dc).map(|dc| dc.hwnd));
            if let Some(hwnd) = hwnd {
                let _ = state.host.write(this + 8, &hwnd.to_le_bytes());
                let size = state.windows.lock().ok().and_then(|windows| {
                    windows
                        .client_rect(hwnd)
                        .map(|r| (r.width().max(0) as u32, r.height().max(0) as u32))
                });
                if let Some((width, height)) = size {
                    let _ = state.host.write(this + 16, &width.to_le_bytes());
                    let _ = state.host.write(this + 20, &height.to_le_bytes());
                }
            }
        }
    });
    let mut dc_target_vtable = target_vtable.clone();
    dc_target_vtable[57] = bind_dc;
    put_vtable(state, base + DC_TARGET_VTABLE, &dc_target_vtable)?;

    let create_brush = graphics_entry(state, base, &mut code, 4, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let color_ptr = call.u64(1) as usize;
            let output = call.u64(3) as usize;
            if output == 0 {
                call.set_return_u64(0x8007_0057);
                return;
            }
            if !write_null_interface(&state, output) {
                call.set_return_u64(0x8007_0057);
                return;
            }
            let Some(color) = read_color(&state, color_ptr) else {
                call.set_return_u64(0x8007_0057);
                return;
            };
            let index = state
                .graphics_brush_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                as usize;
            if index >= 128 {
                call.set_return_u64(0x8007_000E);
                return;
            }
            let brush = base + BRUSHES_OFFSET + index * 16;
            let _ = state
                .host
                .write(brush, &((base + RESOURCE_VTABLE) as u64).to_le_bytes());
            let _ = state.host.write(brush + 8, &color.to_le_bytes());
            let _ = state.host.write(output, &(brush as u64).to_le_bytes());
            call.set_return_u64(0);
        }
    });
    target_vtable[8] = create_brush;
    put_vtable(state, base + TARGET_VTABLE, &target_vtable)?;

    // `resource` doubles as the stand-in for IDWriteFont, IDWriteFontFace,
    // IDWriteLocalizedStrings and more, all through one flat vtable, so a
    // slot's "real" meaning depends on which interface a caller thinks it
    // queried. A blind no-op is still the safe default: several of these
    // methods (GetWeight, GetStretch, GetStyle, IsSymbolFont, ...) return a
    // plain value in eax with no output pointer at all, so unconditionally
    // writing a pointer to [rdx] for "unhandled, might be pointer-shaped"
    // slots is itself unsafe (CONFIRMED: doing that wrote `resource`'s
    // address through whatever garbage the caller happened to leave in rdx
    // for a value-returning method, segfaulting Tequila's own process, not
    // a simulated guest exception). Only slots whose shape is actually
    // known get a real implementation below; everything else stays no_op.
    let mut resource_vtable: Vec<usize> = (0..24)
        .map(|i| logged_no_op(state, base, &mut code, "resource", i))
        .collect();
    resource_vtable[0] = qi_resource;
    resource_vtable[1] = add_ref;
    resource_vtable[2] = add_ref;
    resource_vtable[15] = create_text_format;
    resource_vtable[18] = create_text_layout;
    resource_vtable[19] = create_gdi_text_layout;
    // IDWriteFontFace::GetMetrics (slot 8) and IDWriteFont::GetMetrics
    // (slot 11) are the same shape (void, one output DWRITE_FONT_METRICS*)
    // on both interfaces this object stands in for; back both with the
    // host's real font metrics.
    let weak = Arc::downgrade(state);
    let get_metrics = graphics_entry(state, base, &mut code, 2, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let this = call.u64(0) as usize;
        let out = call.u64(1) as usize;
        static LOGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if std::env::var_os("TEQUILA_GRAPHICS_TRACE").is_some()
            && LOGS.fetch_add(1, Ordering::Relaxed) < 2000
        {
            eprintln!(
                "DWRITE-GET-METRICS this={this:#x} this_minus_base={:#x} out={out:#x}",
                this.wrapping_sub(base)
            );
        }
        write_font_metrics(&state, out);
    });
    resource_vtable[8] = get_metrics;
    resource_vtable[11] = get_metrics;
    put_vtable(state, base + RESOURCE_VTABLE, &resource_vtable)?;

    // IDWriteTextLayout inherits the format interface, then adds methods
    // through GetOverhangMetrics (slot 61). Its object must not share the
    // short generic resource vtable: slot 60 is GetMetrics and slot 61 is
    // GetOverhangMetrics.
    let get_text_metrics = {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, &mut code, 2, move |call| {
            if let Some(state) = weak.upgrade() {
                write_text_layout_metrics(&state, call.u64(0) as usize, call.u64(1) as usize);
            }
            call.set_return_u64(0);
        })
    };
    let mut text_layout_vtable = resource_vtable.clone();
    text_layout_vtable.resize(64, no_op);
    text_layout_vtable[60] = get_text_metrics;
    let weak = Arc::downgrade(state);
    text_layout_vtable[61] = graphics_entry(state, base, &mut code, 2, move |call| {
        if let Some(state) = weak.upgrade() {
            let output = call.u64(1) as usize;
            if output != 0 {
                let _ = state.host.write(output, &[0; 16]);
            }
        }
        call.set_return_u64(0);
    });
    put_vtable(state, base + TEXT_LAYOUT_VTABLE, &text_layout_vtable)?;

    // Expose the selected host font through distinct IDWriteFont and
    // IDWriteFontFace objects. Their vtables are not interchangeable: slot 13
    // is CreateFontFace on IDWriteFont and ReleaseFontTable on IDWriteFontFace.
    let mut font_vtable: Vec<usize> = (0..14)
        .map(|i| logged_no_op(state, base, &mut code, "font", i))
        .collect();
    font_vtable[0] = qi_font;
    font_vtable[1] = add_ref;
    font_vtable[2] = add_ref;
    font_vtable[3] = add_code_stub(&mut code, base, output_object_stub(1, font_family, 0));
    let font_property = |offset: usize, code: &mut Vec<u8>| {
        let weak = Arc::downgrade(state);
        graphics_entry(state, base, code, 1, move |call| {
            let Some(state) = weak.upgrade() else { return };
            let this = call.u64(0) as usize;
            let mut bytes = [0u8; 4];
            if this == 0 || state.host.read(this + offset, &mut bytes).is_err() {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(u32::from_le_bytes(bytes) as u64);
            }
        })
    };
    font_vtable[4] = font_property(8, &mut code); // GetWeight
    font_vtable[5] = font_property(12, &mut code); // GetStretch
    font_vtable[6] = font_property(16, &mut code); // GetStyle
    font_vtable[7] = add_code_stub(&mut code, base, vec![0x31, 0xc0, 0xc3]);
    // IDWriteFont::GetFaceNames(this, names**) has its output in argument 1.
    // Writing argument 2 leaves the caller's pointer uninitialized and turns
    // a successful family lookup into a later access violation in FireMonkey.
    font_vtable[8] = add_code_stub(&mut code, base, output_object_stub(1, font_names, 0));
    let weak = Arc::downgrade(state);
    font_vtable[9] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let names_out = call.u64(2) as usize;
        let exists_out = call.u64(3) as usize;
        if names_out == 0 || exists_out == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if !write_null_interface(&state, names_out)
            || state.host.write(exists_out, &0u32.to_le_bytes()).is_err()
        {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let ok = state
            .host
            .write(names_out, &(font_names as u64).to_le_bytes())
            .is_ok()
            && state.host.write(exists_out, &1u32.to_le_bytes()).is_ok();
        call.set_return_u64(if ok { 0 } else { 0x8007_0057 });
    });
    font_vtable[10] = add_code_stub(&mut code, base, vec![0x31, 0xc0, 0xc3]);
    font_vtable[11] = get_metrics;
    let weak = Arc::downgrade(state);
    font_vtable[12] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let codepoint = call.u64(1) as u32;
        let exists = char::from_u32(codepoint)
            .and_then(|ch| host_font().and_then(|face| face.glyph_index(ch)))
            .is_some();
        let output = call.u64(2) as usize;
        if output == 0
            || state
                .host
                .write(output, &u32::from(exists).to_le_bytes())
                .is_err()
        {
            call.set_return_u64(0x8000_4003);
        } else {
            call.set_return_u64(0);
        }
    });
    font_vtable[13] = add_code_stub(&mut code, base, output_object_stub(1, font_face, 0));
    put_vtable(state, base + FONT_VTABLE, &font_vtable)?;

    let table_font_bytes = font_bytes.clone();
    let weak = Arc::downgrade(state);
    let try_get_font_table = graphics_entry(state, base, &mut code, 6, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (data_ptr, size_ptr, context_ptr, exists_ptr) = (
            call.u64(2) as usize,
            call.u64(3) as usize,
            call.u64(4) as usize,
            call.u64(5) as usize,
        );
        if [data_ptr, size_ptr, context_ptr, exists_ptr].contains(&0) {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let _ = state.host.write(data_ptr, &0u64.to_le_bytes());
        let _ = state.host.write(size_ptr, &0u32.to_le_bytes());
        let _ = state.host.write(context_ptr, &0u64.to_le_bytes());
        let _ = state.host.write(exists_ptr, &0u32.to_le_bytes());
        let windows_tag = call.u64(1) as u32;
        // DWRITE_FONT_FACE::TryGetFontTable uses the four character tag in
        // big endian form (same representation as an OpenType table tag).
        let Some((table_offset, table_size)) =
            sfnt_table_range(&table_font_bytes, windows_tag.to_be_bytes())
        else {
            call.set_return_u64(0);
            return;
        };
        // Tables point into the same immutable font image returned by the
        // font-file stream. Keep their original offsets and full lengths:
        // small hash slots truncated large tables such as cmap and collided
        // when Skia retained several table pointers at once.
        let table_address = base + FONT_FILE_DATA_OFFSET + table_offset;
        if state
            .host
            .write(data_ptr, &(table_address as u64).to_le_bytes())
            .is_err()
            || state
                .host
                .write(size_ptr, &(table_size as u32).to_le_bytes())
                .is_err()
            || state.host.write(exists_ptr, &1u32.to_le_bytes()).is_err()
        {
            call.set_return_u64(0x8000_4005);
            return;
        }
        call.set_return_u64(0);
    });
    // FireMonkey queries newer IDWriteFontFace interfaces as well. Their
    // inherited vtable can be used through slot 25 (byte offset 0xC8), so
    // keep valid handlers across the complete IDWriteFontFace3 surface even
    // though the newer methods are currently conservative stubs.
    let mut font_face_vtable: Vec<usize> = (0..58)
        .map(|i| logged_no_op(state, base, &mut code, "font_face", i))
        .collect();
    font_face_vtable[0] = qi_font_face;
    font_face_vtable[1] = add_ref;
    font_face_vtable[2] = add_ref;
    font_face_vtable[8] = get_metrics;
    let weak = Arc::downgrade(state);
    font_face_vtable[4] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (count_out, files_out) = (call.u64(1) as usize, call.u64(2) as usize);
        if graphics_trace(&state) && DWRITE_GLYPH_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            eprintln!("DWRITE-GetFiles count_out={count_out:#x} files_out={files_out:#x}");
        }
        if count_out == 0 {
            call.set_return_u64(0x8007_0057);
            return;
        }
        if state.host.write(count_out, &1u32.to_le_bytes()).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        if files_out != 0 {
            if state
                .host
                .write(files_out, &(font_file as u64).to_le_bytes())
                .is_err()
            {
                call.set_return_u64(0x8007_0057);
                return;
            }
        }
        call.set_return_u64(0);
    });
    let glyph_count = host_font().map(|face| face.number_of_glyphs()).unwrap_or(0);
    let mut get_glyph_count = vec![0xb8]; // mov eax, glyph_count
    get_glyph_count.extend_from_slice(&(glyph_count as u32).to_le_bytes());
    get_glyph_count.push(0xc3);
    font_face_vtable[9] = add_code_stub(&mut code, base, get_glyph_count);
    let weak = Arc::downgrade(state);
    font_face_vtable[10] = graphics_entry(state, base, &mut code, 5, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (glyphs_ptr, count, metrics_ptr) = (
            call.u64(1) as usize,
            (call.u64(2) as usize).min(65_536),
            call.u64(3) as usize,
        );
        if count != 0 && (glyphs_ptr == 0 || metrics_ptr == 0) {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let Some(face) = host_font() else {
            call.set_return_u64(0x8000_4005);
            return;
        };
        let mut glyph_bytes = vec![0; count * 2];
        if !glyph_bytes.is_empty() && state.host.read(glyphs_ptr, &mut glyph_bytes).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let units_per_em = i32::from(face.units_per_em());
        let mut metrics = Vec::with_capacity(count * 28);
        for bytes in glyph_bytes.chunks_exact(2) {
            let id = ttf_parser::GlyphId(u16::from_le_bytes([bytes[0], bytes[1]]));
            let advance = i32::from(face.glyph_hor_advance(id).unwrap_or(0));
            let bounds = face.glyph_bounding_box(id);
            let (left, top, right, bottom) = bounds
                .map(|bounds| {
                    (
                        i32::from(bounds.x_min),
                        i32::from(bounds.y_max),
                        i32::from(bounds.x_max),
                        i32::from(bounds.y_min),
                    )
                })
                .unwrap_or((0, 0, 0, 0));
            for value in [
                left,
                advance as u32 as i32,
                advance - right,
                units_per_em - top,
                units_per_em as u32 as i32,
                bottom,
                top,
            ] {
                metrics.extend_from_slice(&value.to_le_bytes());
            }
        }
        if state.host.write(metrics_ptr, &metrics).is_err() {
            call.set_return_u64(0x8007_0057);
        } else {
            call.set_return_u64(0);
        }
    });
    let weak = Arc::downgrade(state);
    font_face_vtable[11] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (codepoints_ptr, count, glyphs_ptr) = (
            call.u64(1) as usize,
            (call.u64(2) as usize).min(65_536),
            call.u64(3) as usize,
        );
        if count != 0 && (codepoints_ptr == 0 || glyphs_ptr == 0) {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let Some(face) = host_font() else {
            call.set_return_u64(0x8000_4005);
            return;
        };
        let mut codepoint_bytes = vec![0; count * 4];
        if !codepoint_bytes.is_empty()
            && state
                .host
                .read(codepoints_ptr, &mut codepoint_bytes)
                .is_err()
        {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let mut glyphs = Vec::with_capacity(count * 2);
        let mut codepoints = Vec::with_capacity(count);
        let mut misses = 0u32;
        for bytes in codepoint_bytes.chunks_exact(4) {
            let codepoint = u32::from_le_bytes(bytes.try_into().unwrap());
            codepoints.push(codepoint);
            let glyph = char::from_u32(codepoint)
                .and_then(|character| face.glyph_index(character))
                .map_or(0, |glyph| glyph.0);
            if glyph == 0 && codepoint != 0 {
                misses += 1;
            }
            glyphs.extend_from_slice(&glyph.to_le_bytes());
        }
        // GetGlyphIndices has no dedicated trace of its own elsewhere in
        // this file; a codepoint this host font's cmap can't resolve comes
        // back as glyph 0 (.notdef), which most fonts render as a small
        // box or dash -- log any such miss (capped) so a run that reaches
        // this with unresolvable codepoints is visible without a separate
        // env var.
        static GLYPH_INDEX_MISS_LOGS: AtomicU64 = AtomicU64::new(0);
        static GLYPH_INDEX_CALL_LOGS: AtomicU64 = AtomicU64::new(0);
        if graphics_trace(&state) {
            let call_sample = GLYPH_INDEX_CALL_LOGS.fetch_add(1, Ordering::Relaxed);
            if misses > 0 && GLYPH_INDEX_MISS_LOGS.fetch_add(1, Ordering::Relaxed) < 500 {
                eprintln!("DWRITE-GLYPH-INDEX-MISS misses={misses}/{count}");
            } else if call_sample < 50_000 {
                // Capped sample of every call (not just misses) so a run can
                // confirm whether GetGlyphIndices is reached for a given screen.
                eprintln!("DWRITE-GLYPH-INDEX-CALL sample={call_sample} count={count}");
            }
        }
        if state.host.write(glyphs_ptr, &glyphs).is_err() {
            call.set_return_u64(0x8007_0057);
        } else {
            call.set_return_u64(0);
        }
    });
    font_face_vtable[12] = try_get_font_table;
    font_face_vtable[13] = no_op;
    // IDWriteFontFace::GetGlyphRunOutline(emSize, glyphIndices, glyphAdvances,
    // glyphOffsets, glyphCount, isSideways, isRightToLeft, geometrySink):
    // RootsMagic calls this (CONFIRMED live, docs/
    // ROOTSMAGIC12_EDIT_PERSON_RENDERING.md's 2026-10-26 differential
    // session) for the same Facts-grid content whose text renders squashed
    // to near-zero height. This was entirely unimplemented before (silently
    // no-op'd: returns S_OK without ever calling the guest-supplied sink),
    // so any caller that measures a glyph run's extent by walking the
    // geometry this call reports would see an empty outline. Report each
    // glyph's extent as a closed rectangle; this three-point AddLines payload
    // was the last version that produced visible output in RootsMagic.
    let weak = Arc::downgrade(state);
    font_face_vtable[14] = graphics_entry(state, base, &mut code, 9, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let em_size = call.f32(1);
        let glyphs_ptr = call.u64(2) as usize;
        let advances_ptr = call.u64(3) as usize;
        let offsets_ptr = call.u64(4) as usize;
        // glyphCount is a UINT32 stack argument; its upper 32 bits are
        // undefined, so mask before use (reading the full u64 yields a huge
        // bogus count and reads garbage past the real glyph indices).
        let count = (call.u64(5) as u32 as usize).min(4096);
        let sink = call.u64(8) as usize;
        if graphics_trace(&state) && DWRITE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < 24 {
            eprintln!("DWRITE-GLYPH-RUN-OUTLINE em_size={em_size} count={count} sink={sink:#x}");
        }
        if count == 0 || glyphs_ptr == 0 || sink == 0 {
            call.set_return_u64(0);
            return;
        }
        let Some(face) = host_font() else {
            call.set_return_u64(0x8000_4005);
            return;
        };
        let mut glyph_bytes = vec![0u8; count * 2];
        if state.host.read(glyphs_ptr, &mut glyph_bytes).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let mut advance_bytes = vec![0u8; count * 4];
        let has_advances =
            advances_ptr != 0 && state.host.read(advances_ptr, &mut advance_bytes).is_ok();
        let mut offset_bytes = vec![0u8; count * 8];
        let has_offsets =
            offsets_ptr != 0 && state.host.read(offsets_ptr, &mut offset_bytes).is_ok();
        let units_per_em = f32::from(face.units_per_em());
        let scale = if units_per_em > 0.0 {
            em_size / units_per_em
        } else {
            0.0
        };
        let mut vtable_bytes = [0u8; 8];
        if state.host.read(sink, &mut vtable_bytes).is_err() {
            call.set_return_u64(0);
            return;
        }
        let sink_vtable = u64::from_le_bytes(vtable_bytes) as usize;
        let read_slot = |slot: usize| -> u64 {
            let mut b = [0u8; 8];
            if state.host.read(sink_vtable + slot * 8, &mut b).is_err() {
                0
            } else {
                u64::from_le_bytes(b)
            }
        };
        let begin_figure = read_slot(5);
        let add_lines = read_slot(6);
        let add_beziers = read_slot(7);
        let end_figure = read_slot(8);
        if begin_figure == 0 || add_lines == 0 || end_figure == 0 {
            call.set_return_u64(0);
            return;
        }
        let pack = |x: f32, y: f32| (u64::from(x.to_bits())) | (u64::from(y.to_bits()) << 32);
        let scratch = base + GEOMETRY_SINK_SCRATCH_OFFSET;
        let mut pen_x = 0.0f32;
        for i in 0..count {
            let id = ttf_parser::GlyphId(u16::from_le_bytes([
                glyph_bytes[i * 2],
                glyph_bytes[i * 2 + 1],
            ]));
            let advance = if has_advances {
                f32::from_le_bytes(advance_bytes[i * 4..i * 4 + 4].try_into().unwrap())
            } else {
                f32::from(face.glyph_hor_advance(id).unwrap_or(0)) * scale
            };
            let (offset_x, offset_y) = if has_offsets {
                (
                    f32::from_le_bytes(offset_bytes[i * 8..i * 8 + 4].try_into().unwrap()),
                    f32::from_le_bytes(offset_bytes[i * 8 + 4..i * 8 + 8].try_into().unwrap()),
                )
            } else {
                (0.0, 0.0)
            };
            let origin_x = pen_x + offset_x;
            pen_x += advance;
            // Emit the glyph's real contours (not its bounding box) so bold text
            // synthesized from outlines reads as letterforms rather than solid
            // blocks. Record ttf_parser's outline, then replay it onto the D2D
            // geometry sink, converting quadratic splines to the cubic beziers
            // the sink expects. Font units are y-up; the sink is y-down.
            enum Seg {
                Move(f32, f32),
                Line(f32, f32),
                Quad(f32, f32, f32, f32),
                Cubic(f32, f32, f32, f32, f32, f32),
                Close,
            }
            #[derive(Default)]
            struct Recorder(Vec<Seg>);
            impl ttf_parser::OutlineBuilder for Recorder {
                fn move_to(&mut self, x: f32, y: f32) {
                    self.0.push(Seg::Move(x, y));
                }
                fn line_to(&mut self, x: f32, y: f32) {
                    self.0.push(Seg::Line(x, y));
                }
                fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
                    self.0.push(Seg::Quad(x1, y1, x, y));
                }
                fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
                    self.0.push(Seg::Cubic(x1, y1, x2, y2, x, y));
                }
                fn close(&mut self) {
                    self.0.push(Seg::Close);
                }
            }
            let mut rec = Recorder::default();
            if face.outline_glyph(id, &mut rec).is_none() {
                continue;
            }
            let tx = |x: f32, y: f32| (origin_x + x * scale, -offset_y - y * scale);
            let bezier = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
                let mut buf = [0u8; 24];
                buf[0..8].copy_from_slice(&pack(a.0, a.1).to_le_bytes());
                buf[8..16].copy_from_slice(&pack(b.0, b.1).to_le_bytes());
                buf[16..24].copy_from_slice(&pack(c.0, c.1).to_le_bytes());
                buf
            };
            let mut open = false;
            let mut last = (0.0f32, 0.0f32);
            for seg in rec.0 {
                match seg {
                    Seg::Move(x, y) => {
                        if open {
                            let _ = super::window::call_guest(end_figure, &[sink as u64, 1]);
                        }
                        let p = tx(x, y);
                        let _ = super::window::call_guest(
                            begin_figure,
                            &[sink as u64, pack(p.0, p.1), 0],
                        );
                        open = true;
                        last = p;
                    }
                    Seg::Line(x, y) => {
                        let p = tx(x, y);
                        if state.host.write(scratch, &pack(p.0, p.1).to_le_bytes()).is_ok() {
                            let _ = super::window::call_guest(
                                add_lines,
                                &[sink as u64, scratch as u64, 1],
                            );
                        }
                        last = p;
                    }
                    Seg::Quad(x1, y1, x, y) => {
                        let c = tx(x1, y1);
                        let e = tx(x, y);
                        let c1 = (
                            last.0 + 2.0 / 3.0 * (c.0 - last.0),
                            last.1 + 2.0 / 3.0 * (c.1 - last.1),
                        );
                        let c2 = (e.0 + 2.0 / 3.0 * (c.0 - e.0), e.1 + 2.0 / 3.0 * (c.1 - e.1));
                        if add_beziers != 0 && state.host.write(scratch, &bezier(c1, c2, e)).is_ok()
                        {
                            let _ = super::window::call_guest(
                                add_beziers,
                                &[sink as u64, scratch as u64, 1],
                            );
                        }
                        last = e;
                    }
                    Seg::Cubic(x1, y1, x2, y2, x, y) => {
                        let (c1, c2, e) = (tx(x1, y1), tx(x2, y2), tx(x, y));
                        if add_beziers != 0 && state.host.write(scratch, &bezier(c1, c2, e)).is_ok()
                        {
                            let _ = super::window::call_guest(
                                add_beziers,
                                &[sink as u64, scratch as u64, 1],
                            );
                        }
                        last = e;
                    }
                    Seg::Close => {
                        if open {
                            let _ = super::window::call_guest(end_figure, &[sink as u64, 1]);
                            open = false;
                        }
                    }
                }
            }
            if open {
                let _ = super::window::call_guest(end_figure, &[sink as u64, 1]);
            }
            let _ = last;
        }
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    font_face_vtable[18] = graphics_entry(state, base, &mut code, 2, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let metrics = call.u64(1) as usize;
        if metrics == 0 {
            return;
        }
        // GetMetrics1 writes 48 bytes. This fallback font has only the
        // standard metrics populated; leave optional glyph-box/script
        // metrics zero so DirectWrite uses the base metrics consistently.
        write_font_metrics(&state, metrics);
        let _ = state.host.write(metrics + 20, &[0u8; 28]);
    });
    // Skia probes the DirectWrite variable-font path at slot 55. This face is
    // backed by a static DejaVu font, so return the successful false/empty
    // result and let Skia continue with the ordinary glyph methods. A null
    // vtable entry turns this optional probe into an access violation.
    let weak = Arc::downgrade(state);
    font_face_vtable[55] = graphics_entry(state, base, &mut code, 1, move |call| {
        if weak.upgrade().is_some() && DWRITE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < 24 {
            eprintln!("DWRITE-FACE5 slot55 static-font fallback");
        }
        call.set_return_u64(0);
    });
    put_vtable(state, base + FONT_FACE_VTABLE, &font_face_vtable)?;

    let qi_font_file = add_code_stub(&mut code, base, output_object_stub(2, font_file, 0));
    let qi_font_file_stream =
        add_code_stub(&mut code, base, output_object_stub(2, font_file_stream, 0));
    let weak = Arc::downgrade(state);
    let mut file_vtable: Vec<usize> = (0..6)
        .map(|i| logged_no_op(state, base, &mut code, "font_file", i))
        .collect();
    file_vtable[0] = qi_font_file;
    file_vtable[1] = add_ref;
    file_vtable[2] = add_ref;
    file_vtable[3] = graphics_entry(state, base, &mut code, 3, {
        let weak = weak.clone();
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let (key_out, size_out) = (call.u64(1) as usize, call.u64(2) as usize);
            if graphics_trace(&state) && DWRITE_DIAG_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
                eprintln!("DWRITE-GetReferenceKey key_out={key_out:#x} size_out={size_out:#x}");
            }
            if key_out == 0 || size_out == 0 {
                call.set_return_u64(0x8000_4003);
                return;
            }
            let key = (base + FONT_FILE_DATA_OFFSET) as u64;
            let ok = state.host.write(key_out, &key.to_le_bytes()).is_ok()
                && state
                    .host
                    .write(size_out, &(font_file_size as u32).to_le_bytes())
                    .is_ok();
            call.set_return_u64(if ok { 0 } else { 0x8007_0057 });
        }
    });
    file_vtable[4] = graphics_entry(state, base, &mut code, 2, {
        let weak = weak.clone();
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(1) as usize;
            let ok = output != 0
                && state
                    .host
                    .write(output, &(font_file_loader as u64).to_le_bytes())
                    .is_ok();
            call.set_return_u64(if ok { 0 } else { 0x8000_4003 });
        }
    });
    file_vtable[5] = graphics_entry(state, base, &mut code, 5, {
        let weak = weak.clone();
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let outputs = [call.u64(1), call.u64(2), call.u64(3), call.u64(4)];
            let values = [1u32, 2u32, 2u32, 1u32];
            let ok = outputs.into_iter().zip(values).all(|(ptr, value)| {
                ptr != 0 && state.host.write(ptr as usize, &value.to_le_bytes()).is_ok()
            });
            call.set_return_u64(if ok { 0 } else { 0x8000_4003 });
        }
    });
    put_vtable(state, base + FONT_FILE_VTABLE, &file_vtable)?;

    let weak = Arc::downgrade(state);
    let mut loader_vtable: Vec<usize> = (0..4)
        .map(|i| logged_no_op(state, base, &mut code, "font_file_loader", i))
        .collect();
    loader_vtable[0] = add_code_stub(&mut code, base, output_object_stub(2, font_file_loader, 0));
    loader_vtable[1] = add_ref;
    loader_vtable[2] = add_ref;
    loader_vtable[3] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (key, key_size, output) = (
            call.u64(1) as usize,
            call.u64(2) as usize,
            call.u64(3) as usize,
        );
        if output == 0 || key == 0 || key_size == 0 {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let ok = state
            .host
            .write(output, &(font_file_stream as u64).to_le_bytes())
            .is_ok();
        call.set_return_u64(if ok { 0 } else { 0x8007_0057 });
    });
    put_vtable(state, base + FONT_FILE_LOADER_VTABLE, &loader_vtable)?;

    let weak = Arc::downgrade(state);
    let mut stream_vtable: Vec<usize> = (0..7)
        .map(|i| logged_no_op(state, base, &mut code, "font_file_stream", i))
        .collect();
    stream_vtable[0] = qi_font_file_stream;
    stream_vtable[1] = add_ref;
    stream_vtable[2] = add_ref;
    stream_vtable[3] = graphics_entry(state, base, &mut code, 5, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (fragment_out, offset, size, context_out) = (
            call.u64(1) as usize,
            call.u64(2),
            call.u64(3),
            call.u64(4) as usize,
        );
        if fragment_out == 0
            || offset
                .checked_add(size)
                .is_none_or(|end| end > font_file_size)
        {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let fragment = (base + FONT_FILE_DATA_OFFSET) as u64 + offset;
        let ok = state
            .host
            .write(fragment_out, &fragment.to_le_bytes())
            .is_ok()
            && (context_out == 0 || state.host.write(context_out, &0u64.to_le_bytes()).is_ok());
        call.set_return_u64(if ok { 0 } else { 0x8007_0057 });
    });
    stream_vtable[4] = add_code_stub(&mut code, base, vec![0xc3]);
    let weak = Arc::downgrade(state);
    stream_vtable[5] = graphics_entry(state, base, &mut code, 2, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(1) as usize;
        let ok = output != 0
            && state
                .host
                .write(output, &font_file_size.to_le_bytes())
                .is_ok();
        call.set_return_u64(if ok { 0 } else { 0x8000_4003 });
    });
    let weak = Arc::downgrade(state);
    stream_vtable[6] = graphics_entry(state, base, &mut code, 2, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(1) as usize;
        let ok = output != 0 && state.host.write(output, &0u64.to_le_bytes()).is_ok();
        call.set_return_u64(if ok { 0 } else { 0x8000_4003 });
    });
    put_vtable(state, base + FONT_FILE_STREAM_VTABLE, &stream_vtable)?;

    let mut names_vtable: Vec<usize> = (0..9)
        .map(|i| logged_no_op(state, base, &mut code, "font_names", i))
        .collect();
    names_vtable[0] = qi_font_names;
    names_vtable[1] = add_ref;
    names_vtable[2] = add_ref;
    names_vtable[3] = add_code_stub(&mut code, base, vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let weak = Arc::downgrade(state);
    names_vtable[4] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let index_ptr = call.u64(2) as usize;
        let exists_ptr = call.u64(3) as usize;
        if index_ptr != 0 {
            let _ = state.host.write(index_ptr, &0u32.to_le_bytes());
        }
        if exists_ptr != 0 {
            let _ = state.host.write(exists_ptr, &1u32.to_le_bytes());
        }
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    names_vtable[5] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let ptr = call.u64(2) as usize;
        if ptr != 0 {
            let _ = state.host.write(ptr, &2u32.to_le_bytes());
        }
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    names_vtable[6] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let ptr = call.u64(2) as usize;
        let size = call.u64(3) as usize;
        if ptr != 0 && size >= 6 {
            let _ = state.host.write(ptr, &[b'e', 0, b'n', 0, 0, 0]);
        }
        call.set_return_u64(0);
    });
    // IDWriteLocalizedStrings::GetStringLength / GetString. Report the family
    // RootsMagic actually asks for ("Segoe UI"), with a length that matches the
    // string written below. The previous name ("Trebuchet MS") disagreed with
    // the requested family and its reported length (11) was one short of the
    // string, which can make Skia's by-name font/style matching fail.
    const FAMILY_NAME: &str = "Segoe UI";
    let weak = Arc::downgrade(state);
    names_vtable[7] = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let ptr = call.u64(2) as usize;
        if ptr != 0 {
            let _ = state
                .host
                .write(ptr, &(FAMILY_NAME.len() as u32).to_le_bytes());
        }
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    names_vtable[8] = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let ptr = call.u64(2) as usize;
        let size = call.u64(3) as usize;
        if ptr != 0 && size > FAMILY_NAME.len() {
            let bytes: Vec<u8> = FAMILY_NAME
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            let _ = state.host.write(ptr, &bytes);
        }
        call.set_return_u64(0);
    });
    put_vtable(state, base + FONT_NAMES_VTABLE, &names_vtable)?;

    // Text format and layout objects store the small subset of DirectWrite
    // metadata needed by the software render target.
    // IDWriteFactory2 extends the original factory through slot 28. Skia
    // uses slot 26 (CreateFontFallbackBuilder) during startup.
    let mut write_factory_vtable: Vec<usize> = (0..32)
        .map(|i| logged_no_op(state, base, &mut code, "write_factory", i))
        .collect();
    write_factory_vtable[0] = qi_write_factory;
    write_factory_vtable[1] = add_ref;
    write_factory_vtable[2] = add_ref;
    // IDWriteFactory::GetSystemFontCollection. RootsMagic draws no text at
    // all when this fails (CONFIRMED: every icon, border and shape renders
    // correctly; no GetGlyphOutline/GetFontData/ExtTextOut call ever
    // happens, even under a Windows-oracle Wine trace, which instead shows
    // RootsMagic backed by a real, FreeType-driven DirectWrite): Skia's
    // fallback for "no collection" is to skip text entirely rather than
    // switch APIs. But succeeding here crashes RootsMagic itself in
    // unrelated code (EAccessViolation reading near address 0x18 at PE
    // offset 0x7F8CF4: disassembly identifies this as `TFormBorder.Styling`
    // 's property setter, called on a null `Self`) until the font-fallback
    // infinite-loop fix below (AddMapping failing instead of silently
    // succeeding) let startup actually finish. CONFIRMED (by testing this
    // failing again, with all other fixes kept) that FireMonkey does not
    // fall back to classic GDI text drawing either way: GetTextExtentExPointW/
    // GetGlyphOutlineW/TextOutW/ExtTextOutW are never called regardless of
    // whether this succeeds or fails. A Windows-oracle Wine trace's GDI/
    // FreeType font activity is most likely WebView2's own Chromium
    // renderer (RootsMagic ships `WebView2Loader.dll`), not the family
    // tree's Skia/FireMonkey canvas — a separate engine out of scope here,
    // not evidence of a GDI fallback path to restore. Left succeeding since
    // that is the Windows-realistic outcome and gets furthest (loads the
    // real database, shows the tree, no crash); wherever Skia actually
    // gets glyph data from remains unidentified.
    write_factory_vtable[3] =
        add_code_stub(&mut code, base, output_object_stub(1, font_collection, 0));
    // RootsMagic reaches these Factory methods, so don't let the diagnostic
    // no-op entries report success without producing the required objects.
    // Custom collection loaders aren't implemented; report that explicitly.
    let weak = Arc::downgrade(state);
    write_factory_vtable[4] = graphics_entry(state, base, &mut code, 5, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(4) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003); // E_POINTER
            return;
        }
        if state.host.write(output, &0u64.to_le_bytes()).is_err() {
            call.set_return_u64(0x8000_4003);
        } else if call.u64(1) == 0 {
            call.set_return_u64(0x8007_0057); // E_INVALIDARG: null loader
        } else {
            call.set_return_u64(0x8000_4001); // E_NOTIMPL
        }
    });
    let weak = Arc::downgrade(state);
    write_factory_vtable[5] = graphics_entry(state, base, &mut code, 2, move |call| {
        if weak.upgrade().is_none() {
            return;
        }
        call.set_return_u64(if call.u64(1) == 0 {
            0x8007_0057 // E_INVALIDARG: null loader
        } else {
            0x8000_4001 // E_NOTIMPL
        });
    });
    write_factory_vtable[15] = create_text_format;
    write_factory_vtable[18] = create_text_layout;
    write_factory_vtable[19] = create_gdi_text_layout;
    let create_fallback_builder =
        add_code_stub(&mut code, base, output_object_stub(1, fallback_builder, 0));
    write_factory_vtable[26] = create_fallback_builder;
    // This shim only exposes monochrome glyphs. DirectWrite expects
    // DWRITE_E_NOCOLOR and a null enumerator so the caller draws the original
    // glyph run normally.
    let weak = Arc::downgrade(state);
    write_factory_vtable[28] = graphics_entry(state, base, &mut code, 9, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(8) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003); // E_POINTER
        } else if state.host.write(output, &0u64.to_le_bytes()).is_err() {
            call.set_return_u64(0x8000_4003); // E_POINTER
        } else {
            call.set_return_u64(0x8898_500c); // DWRITE_E_NOCOLOR
        }
    });
    // CreateCustomRenderingParams isn't backed by a rendering-params object
    // yet. Clear the out-parameter and fail honestly so callers can fall back.
    let weak = Arc::downgrade(state);
    write_factory_vtable[29] = graphics_entry(state, base, &mut code, 9, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(8) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003); // E_POINTER
        } else if state.host.write(output, &0u64.to_le_bytes()).is_err() {
            call.set_return_u64(0x8000_4003); // E_POINTER
        } else {
            call.set_return_u64(0x8000_4001); // E_NOTIMPL
        }
    });
    // IDWriteFactory::CreateNumberSubstitution(method, localeName,
    // ignoreUserOverride, numberSubstitution*): FireMonkey calls this once
    // per fallback-table entry while building its font fallback chain
    // (CONFIRMED via DWRITE-DEBUG logging: paired with
    // fallback_builder[3]/AddMapping, ~13,000 times in a row before timing
    // out). Leaving its output pointer unset left that loop reading
    // whatever garbage was on the caller's stack as the "number
    // substitution" object each time, which plausibly never satisfies
    // whatever condition the loop is building toward. Hand back `resource`
    // like the other object-returning slots instead of nothing.
    write_factory_vtable[22] = add_code_stub(&mut code, base, output_object_stub(4, resource, 0));
    let weak = Arc::downgrade(state);
    write_factory_vtable[23] = graphics_entry(state, base, &mut code, 9, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(8) as usize;
        if graphics_trace(&state) && DWRITE_ANALYSIS_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
            eprintln!(
                "DWRITE-CreateGlyphRunAnalysis this={:#x} glyph_run={:#x} ppd={:?} transform={:#x} rendering={} measuring={} baseline=({:?},{:?}) output={output:#x} return={:#x}",
                call.u64(0),
                call.u64(1),
                call.f32(2),
                call.u64(3),
                call.u64(4),
                call.u64(5),
                call.f32(6),
                call.f32(7),
                call.return_address()
            );
        }
        if output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if !write_null_interface(&state, output) {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let Some(glyph_run) = read_glyph_run(&state, call.u64(1) as usize) else {
            trace_glyph_analysis_failure(&state, "factory", 0x8007_0057, call.u64(1) as usize);
            call.set_return_u64(0x8007_0057);
            return;
        };
        let em_size = glyph_run.em_size;
        let glyph_count = glyph_run.glyphs.len();
        let pixels_per_dip = call.f32(2).clamp(0.25, 8.0);
        let baseline_x = call.f32(6);
        let baseline_y = call.f32(7);
        let analysis = GlyphAnalysis {
            glyph_run,
            pixels_per_dip,
            baseline_x,
            baseline_y,
        };
        let (object, reused, allocated) = match intern_glyph_analysis(&state, base, analysis) {
            Ok(result) => result,
            Err(status) => {
                trace_glyph_analysis_failure(&state, "factory", status, call.u64(1) as usize);
                call.set_return_u64(status as u64);
                return;
            }
        };
        trace_glyph_analysis_intern(
            &state,
            if reused { "reuse" } else { "new" },
            allocated,
            object,
            glyph_count,
            em_size,
            pixels_per_dip,
            baseline_x,
            baseline_y,
        );
        if state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
        {
            call.set_return_u64(0x8000_4005);
            return;
        }
        call.set_return_u64(0);
    });
    // IDWriteFactory3 adds an overload of CreateGlyphRunAnalysis at slot 30.
    // FireMonkey prefers this overload; returning S_OK from the diagnostic
    // no-op left its output pointer null and Skia dereferenced it.
    let weak = Arc::downgrade(state);
    write_factory_vtable[30] = graphics_entry(state, base, &mut code, 10, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(9) as usize;
        let glyph_run_ptr = call.u64(1) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if !write_null_interface(&state, output) {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let Some(glyph_run) = read_glyph_run(&state, glyph_run_ptr) else {
            trace_glyph_analysis_failure(&state, "factory3", 0x8007_0057, glyph_run_ptr);
            call.set_return_u64(0x8007_0057);
            return;
        };
        // This `IDWriteFactory3` overload has no separate `pixelsPerDip`
        // argument (unlike the original `CreateGlyphRunAnalysis`, handled
        // above) — the caller folds its DPI scale into `transform`
        // (`DWRITE_MATRIX`: m11, m12, m21, m22, dx, dy) instead, the same
        // place a rotation or skew would go. Tequila does not support a
        // real rotate/skew text transform, so only the uniform-scale case
        // (m11) is read. CONFIRMED live (temporary diagnostic logging) that
        // RootsMagic 12's FireMonkey/Skia canvas always passes an identity
        // transform here (`m11` exactly `1.0`) regardless of the host's
        // real DPI, with `em_size` values (8/12/16/18/24/32/36) that are
        // plain 96-DPI point sizes — this call site never carries real DPI
        // info at all. Scaling the rendered glyph bitmap alone (tried and
        // reverted) makes it worse: FireMonkey's own row/list layout is
        // computed from these same unscaled numbers, so an inflated glyph
        // overflows the slot FireMonkey allocated for it, overlapping
        // neighboring rows instead of just looking small. Fixing this for
        // real needs FireMonkey to see the larger scale before it lays
        // out, not a bigger bitmap handed back after the fact — still
        // unresolved; see next_step.md.
        let transform = call.u64(2) as usize;
        // Read the full DWRITE_MATRIX (m11,m12,m21,m22,dx,dy) so an
        // anisotropic transform (m22 != m11) is visible -- the code below
        // historically only read m11.
        let matrix = if transform != 0 {
            let mut raw = [0u8; 24];
            if state.host.read(transform, &mut raw).is_ok() {
                Some(std::array::from_fn::<f32, 6, _>(|i| {
                    f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap())
                }))
            } else {
                None
            }
        } else {
            None
        };
        let pixels_per_dip = matrix.map_or(1.0, |m| m[0]);
        if graphics_trace(&state) {
            let sample = DWRITE_SCALE_ANALYSIS_LOGS.fetch_add(1, Ordering::Relaxed);
            if sample < 24 || sample % 64 == 0 {
                eprintln!(
                    "DWRITE-SCALE glyph-analysis sample={sample} em_dip={:?} matrix={matrix:?} baseline=({:?},{:?}) system_dpi={} ret={:#x}",
                    glyph_run.em_size,
                    call.f32(7),
                    call.f32(8),
                    state.display.dpi(),
                    call.return_address(),
                );
            }
        }
        if rm12_glyph_trace(&state) && glyph_run.em_size <= 18.0 {
            static SMALL_RUNS: AtomicU64 = AtomicU64::new(0);
            let sample = SMALL_RUNS.fetch_add(1, Ordering::Relaxed);
            if sample < 1024 {
                eprintln!(
                    "RM12-GLYPH-ANALYSIS sample={sample} source=factory3 em_dip={} ppd={} matrix={matrix:?} baseline=({},{}) glyph_count={} glyph_ids={:?} advances={:?} offsets={:?} ret={:#x}",
                    glyph_run.em_size,
                    pixels_per_dip,
                    call.f32(7),
                    call.f32(8),
                    glyph_run.glyphs.len(),
                    glyph_run.glyphs,
                    glyph_run.advances,
                    glyph_run.offsets,
                    call.return_address(),
                );
            }
        }
        let em_size = glyph_run.em_size;
        let glyph_count = glyph_run.glyphs.len();
        let baseline_x = call.f32(7);
        let baseline_y = call.f32(8);
        let analysis = GlyphAnalysis {
            glyph_run,
            pixels_per_dip: if pixels_per_dip.is_finite() && pixels_per_dip > 0.0 {
                pixels_per_dip
            } else {
                1.0
            },
            baseline_x,
            baseline_y,
        };
        let (object, reused, allocated) = match intern_glyph_analysis(&state, base, analysis) {
            Ok(result) => result,
            Err(status) => {
                trace_glyph_analysis_failure(&state, "factory3", status, glyph_run_ptr);
                call.set_return_u64(status as u64);
                return;
            }
        };
        trace_glyph_analysis_intern(
            &state,
            if reused { "reuse" } else { "new" },
            allocated,
            object,
            glyph_count,
            em_size,
            if pixels_per_dip.is_finite() && pixels_per_dip > 0.0 {
                pixels_per_dip
            } else {
                1.0
            },
            baseline_x,
            baseline_y,
        );
        if state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
        {
            call.set_return_u64(0x8000_4005);
            return;
        }
        call.set_return_u64(0);
    });
    put_vtable(state, base + WRITE_FACTORY_VTABLE, &write_factory_vtable)?;

    let weak = Arc::downgrade(state);
    let qi_analysis = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(2) as usize;
        if output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let _ = state.host.write(output, &call.u64(0).to_le_bytes());
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    let get_alpha_texture_bounds = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let output = call.u64(2) as usize;
        if graphics_trace(&state) && DWRITE_GLYPH_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            eprintln!(
                "DWRITE-GetAlphaTextureBounds this={:#x} output={output:#x}",
                call.u64(0)
            );
        }
        if output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let analysis = state
            .graphics_glyph_analyses
            .lock()
            .ok()
            .and_then(|analyses| analyses.get(&(call.u64(0) as usize)).cloned());
        let Some(bounds) = analysis.as_ref().and_then(glyph_run_bounds) else {
            if rm12_glyph_trace(&state) {
                eprintln!(
                    "RM12-GLYPH-BOUNDS result=failed this={:#x} analysis={analysis:?} ret={:#x}",
                    call.u64(0),
                    call.return_address(),
                );
            }
            call.set_return_u64(0x8007_0057);
            return;
        };
        if rm12_glyph_trace(&state)
            && analysis
                .as_ref()
                .is_some_and(|item| item.glyph_run.em_size <= 18.0)
        {
            static BOUNDS: AtomicU64 = AtomicU64::new(0);
            let sample = BOUNDS.fetch_add(1, Ordering::Relaxed);
            if sample < 4096 {
                let item = analysis.as_ref().expect("checked above");
                eprintln!(
                    "RM12-GLYPH-BOUNDS sample={sample} this={:#x} bounds={bounds:?} em_dip={} ppd={} glyph_ids={:?} ret={:#x}",
                    call.u64(0),
                    item.glyph_run.em_size,
                    item.pixels_per_dip,
                    item.glyph_run.glyphs,
                    call.return_address(),
                );
            }
        }
        let sample = DWRITE_TEXTURE_BOUNDS_LOGS.fetch_add(1, Ordering::Relaxed);
        if graphics_trace(&state) && (sample < 8 || sample % 256 == 0) {
            let analysis = analysis.as_ref().expect("bounds require glyph analysis");
            eprintln!(
                "DWRITE-SCALE texture-bounds sample={sample} em_dip={:?} pixels_per_dip={:?} dpi={} bounds={bounds:?} size={}x{}",
                analysis.glyph_run.em_size,
                analysis.pixels_per_dip,
                state.display.dpi(),
                bounds[2] - bounds[0],
                bounds[3] - bounds[1]
            );
        }
        let mut bytes = [0u8; 16];
        for (index, value) in bounds.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        if state.host.write(output, &bytes).is_err() {
            call.set_return_u64(0x8000_4005);
            return;
        }
        call.set_return_u64(0);
    });
    let weak = Arc::downgrade(state);
    let create_alpha_texture = graphics_entry(state, base, &mut code, 5, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let bounds_ptr = call.u64(2) as usize;
        let texture_ptr = call.u64(3) as usize;
        if bounds_ptr == 0 || texture_ptr == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        let mut bounds_bytes = [0u8; 16];
        if state.host.read(bounds_ptr, &mut bounds_bytes).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        let bounds = std::array::from_fn(|index| {
            i32::from_le_bytes(bounds_bytes[index * 4..index * 4 + 4].try_into().unwrap())
        });
        let analysis = state
            .graphics_glyph_analyses
            .lock()
            .ok()
            .and_then(|analyses| analyses.get(&(call.u64(0) as usize)).cloned());
        let Some(analysis) = analysis else {
            call.set_return_u64(0x8007_0057);
            return;
        };
        let texture_type = call.u64(1) as u32;
        if graphics_trace(&state) {
            eprintln!(
                "DWRITE-DRAWGLYPH em={} glyphs={:?} bounds={bounds:?}",
                analysis.glyph_run.em_size, analysis.glyph_run.glyphs
            );
        }
        let Some(bytes) = render_glyph_run_alpha(&analysis, bounds, texture_type) else {
            call.set_return_u64(0x8007_0057);
            return;
        };
        let dwrite_alpha_trace_enabled = std::env::var_os("TEQUILA_DWRITE_ALPHA_TRACE").is_some()
            || state
                .env_get("TEQUILA_DWRITE_ALPHA_TRACE")
                .is_some_and(|value| {
                    !matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "" | "0" | "false" | "off"
                    )
                });
        if dwrite_alpha_trace_enabled {
            static ALPHA_BITMAP_DUMPS: AtomicU64 = AtomicU64::new(0);
            let sample = ALPHA_BITMAP_DUMPS.fetch_add(1, Ordering::Relaxed);
            // The 12-DIP grid font is a 24-pixel em at 192 DPI. Keep runs up
            // to 28 pixels so those masks are included without logging the
            // large banner glyphs.
            static SMALL_ALPHA_BITMAP_DUMPS: AtomicU64 = AtomicU64::new(0);
            let small_sample = (analysis.glyph_run.em_size <= 28.0)
                .then(|| SMALL_ALPHA_BITMAP_DUMPS.fetch_add(1, Ordering::Relaxed));
            let capture_small = small_sample.is_some_and(|sample| sample < 32 || sample % 64 == 0);
            if sample < 32 || capture_small {
                let width = bounds[2].saturating_sub(bounds[0]).max(0) as usize;
                let height = bounds[3].saturating_sub(bounds[1]).max(0) as usize;
                let channels = if texture_type == 1 { 3 } else { 1 };
                let header = format!("P5\n{width} {height}\n255\n");
                let mut pgm = header.into_bytes();
                pgm.extend(bytes.chunks_exact(channels).map(|pixel| pixel[0]));
                let label = if capture_small {
                    format!("small-{}", small_sample.unwrap())
                } else {
                    sample.to_string()
                };
                let _ = std::fs::write(format!("/tmp/rm12-dwrite-alpha-{label}.pgm"), pgm);
                eprintln!(
                    "DWRITE-ALPHA-TRACE sample={sample} small={small_sample:?} em={:?} bounds={bounds:?} glyphs={:?} nonzero={}",
                    analysis.glyph_run.em_size,
                    analysis.glyph_run.glyphs,
                    bytes.iter().filter(|&&value| value != 0).count()
                );
            }
        }
        // Was capped at the first 32 destinations total, which startup's
        // icon/banner glyphs alone exhaust before a dialog opened later in
        // the session (e.g. Edit Person) ever rasterizes a single glyph --
        // raised so a live capture can see where *its* glyph masks land,
        // not just whatever rasterized first.
        static ALPHA_DEST_LOGS: AtomicU64 = AtomicU64::new(0);
        if graphics_trace(&state) {
            let small_dest_sample = ALPHA_DEST_LOGS.fetch_add(1, Ordering::Relaxed);
            if small_dest_sample < 50_000 {
                let destination = state.d3d9_resources.lock().ok().and_then(|resources| {
                    resources.iter().find_map(|(object, resource)| {
                        let start = resource.backing;
                        let end = start.saturating_add(resource.backing_size);
                        // `then_some` evaluates its argument eagerly even when
                        // the condition is false, so `texture_ptr - start`
                        // underflowed (and panicked, in an overflow-checked
                        // build) on every non-matching entry whose backing
                        // range starts above `texture_ptr` -- `then(|| ...)`
                        // only evaluates the closure once the condition holds.
                        (texture_ptr >= start && texture_ptr < end).then(|| {
                            (
                                *object,
                                resource.width,
                                resource.height,
                                resource.format,
                                texture_ptr - start,
                                resource.pitch,
                            )
                        })
                    })
                });
                let destination_d3d11 = state.d3d11_resources.lock().ok().and_then(|resources| {
                    resources.iter().find_map(|(object, resource)| {
                        let start = resource.backing;
                        let end = start.saturating_add(resource.backing_size);
                        (texture_ptr >= start && texture_ptr < end).then(|| {
                            (
                                *object,
                                resource.kind,
                                resource.width,
                                resource.height,
                                resource.format,
                                texture_ptr - start,
                                resource.pitch,
                            )
                        })
                    })
                });
                eprintln!(
                "DWRITE-ALPHA-DEST type={texture_type} data={texture_ptr:#x} len={} em={:?} bounds={bounds:?} small_sample={small_dest_sample} d3d9={destination:?} d3d11={destination_d3d11:?}",
                bytes.len(),
                analysis.glyph_run.em_size
            );
            }
        }
        let sample = DWRITE_TEXTURE_DATA_LOGS.fetch_add(1, Ordering::Relaxed);
        if graphics_trace(&state) && (sample < 8 || sample % 256 == 0) {
            eprintln!(
                "DWRITE-SCALE texture-data sample={sample} em_dip={:?} pixels_per_dip={:?} dpi={} texture_type={texture_type} size={}x{} bytes={}",
                analysis.glyph_run.em_size,
                analysis.pixels_per_dip,
                state.display.dpi(),
                bounds[2] - bounds[0],
                bounds[3] - bounds[1],
                bytes.len()
            );
        }
        if rm12_glyph_trace(&state) && analysis.glyph_run.em_size <= 18.0 {
            static MASKS: AtomicU64 = AtomicU64::new(0);
            let sample = MASKS.fetch_add(1, Ordering::Relaxed);
            if sample < 4096 {
                let mut hash = 0xcbf29ce484222325u64;
                for &byte in &bytes {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
                eprintln!(
                    "RM12-GLYPH-MASK sample={sample} em_dip={} ppd={} texture_type={texture_type} bounds={bounds:?} mask={}x{} bytes={} fnv64={hash:016x} nonzero={} data={texture_ptr:#x} capacity={} glyph_ids={:?} advances={:?} offsets={:?} baseline=({},{}) ret={:#x}",
                    analysis.glyph_run.em_size,
                    analysis.pixels_per_dip,
                    bounds[2] - bounds[0],
                    bounds[3] - bounds[1],
                    bytes.len(),
                    bytes.iter().filter(|&&byte| byte != 0).count(),
                    call.u64(4) as u32,
                    analysis.glyph_run.glyphs,
                    analysis.glyph_run.advances,
                    analysis.glyph_run.offsets,
                    analysis.baseline_x,
                    analysis.baseline_y,
                    call.return_address(),
                );
            }
        }
        let buffer_size = call.u64(4) as u32 as usize;
        if buffer_size < bytes.len() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        if state.host.write(texture_ptr, &bytes).is_err() {
            call.set_return_u64(0x8000_4005);
            return;
        }
        call.set_return_u64(0);
    });
    let mut analysis_vtable = vec![no_op; 5];
    analysis_vtable[0] = qi_analysis;
    analysis_vtable[1] = add_ref;
    analysis_vtable[2] = add_ref;
    analysis_vtable[3] = get_alpha_texture_bounds;
    analysis_vtable[4] = create_alpha_texture;
    put_vtable(state, base + GLYPH_ANALYSIS_VTABLE, &analysis_vtable)?;

    let mut fallback_builder_vtable: Vec<usize> = (0..8)
        .map(|i| logged_no_op(state, base, &mut code, "fallback_builder", i))
        .collect();
    fallback_builder_vtable[0] = qi_fallback_builder;
    fallback_builder_vtable[1] = add_ref;
    fallback_builder_vtable[2] = add_ref;
    fallback_builder_vtable[5] = add_code_stub(&mut code, base, output_object_stub(1, resource, 0));
    // IDWriteFontFallbackBuilder::AddMapping: FireMonkey calls this in a
    // genuine infinite loop with identical arguments every time (CONFIRMED
    // via DWRITE-DEBUG logging, 13,000+ consecutive calls), presumably
    // retrying on some condition that success (S_OK, 0) never satisfies.
    // Report failure instead and see whether that breaks the retry.
    fallback_builder_vtable[3] =
        add_code_stub(&mut code, base, vec![0xb8, 0x01, 0x40, 0x00, 0x80, 0xc3]); // mov eax,0x80004001; ret
    put_vtable(
        state,
        base + FALLBACK_BUILDER_VTABLE,
        &fallback_builder_vtable,
    )?;

    // GetFontFamilyCount (slot 3) reports zero families: an empty, valid
    // collection, not a family whose properties are themselves unimplemented
    // stubs. A caller that reads the family index FireMonkey asked for
    // Collection family lookups must match the host face that backs our
    // DirectWrite objects. RootsMagic asks for Segoe UI, which this Wine
    // prefix lacks; resolve it to the installed Trebuchet MS face.
    let mut font_collection_vtable: Vec<usize> = (0..8)
        .map(|i| logged_no_op(state, base, &mut code, "font_collection", i))
        .collect();
    font_collection_vtable[0] = qi_font_collection;
    font_collection_vtable[1] = add_ref;
    font_collection_vtable[2] = add_ref;
    font_collection_vtable[3] = get_one;
    font_collection_vtable[4] = get_font_family;
    // IDWriteFontCollection::GetFontFromFontFace(face, font*) returns the
    // one host-backed font exposed by this collection.
    let weak = Arc::downgrade(state);
    let get_font_from_face = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let face = call.u64(1) as usize;
        let output = call.u64(2) as usize;
        if face == 0 || output == 0 {
            call.set_return_u64(0x8000_4003);
            return;
        }
        if state
            .host
            .write(output, &(font as u64).to_le_bytes())
            .is_ok()
        {
            call.set_return_u64(0);
        } else {
            call.set_return_u64(0x8007_0057);
        }
    });
    font_collection_vtable[5] = get_font_from_face;
    // IDWriteFontCollection::FindFamilyName(name, index*, exists*).
    let weak = Arc::downgrade(state);
    let find_family_name = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let name_ptr = call.u64(1) as usize;
        let (index_ptr, exists_ptr) = (call.u64(2) as usize, call.u64(3) as usize);
        let mut name_bytes = Vec::new();
        if name_ptr != 0 {
            for index in 0..128 {
                let mut unit = [0u8; 2];
                if state.host.read(name_ptr + index * 2, &mut unit).is_err() {
                    break;
                }
                if unit == [0, 0] {
                    break;
                }
                name_bytes.extend_from_slice(&unit);
            }
        }
        let requested = String::from_utf16_lossy(
            &name_bytes
                .chunks_exact(2)
                .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
                .collect::<Vec<_>>(),
        );
        if graphics_trace(&state) && DWRITE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            eprintln!("DWRITE-FAMILY requested={requested:?}");
        }
        // Every family resolves to the single host font, so report any
        // requested family as present (index 0). A hardcoded whitelist here
        // made Skia treat an unlisted family (e.g. a bold/semibold subfamily
        // FMX requests for a selected label) as missing and skip the run.
        let _ = &requested;
        let found = true;
        if index_ptr != 0 {
            let _ = state.host.write(
                index_ptr,
                &(if found { 0u32 } else { u32::MAX }).to_le_bytes(),
            );
        }
        if exists_ptr != 0 {
            let _ = state.host.write(exists_ptr, &(found as u32).to_le_bytes());
        }
        call.set_return_u64(0);
    });
    font_collection_vtable[6] = find_family_name;
    put_vtable(
        state,
        base + FONT_COLLECTION_VTABLE,
        &font_collection_vtable,
    )?;

    let mut font_family_vtable: Vec<usize> = (0..9)
        .map(|i| logged_no_op(state, base, &mut code, "font_family", i))
        .collect();
    font_family_vtable[0] = qi_font_family;
    font_family_vtable[1] = add_ref;
    font_family_vtable[2] = add_ref;
    font_family_vtable[3] = get_font_collection;
    font_family_vtable[4] = get_one;
    font_family_vtable[5] = get_font;
    font_family_vtable[6] = add_code_stub(&mut code, base, output_object_stub(1, font_names, 0));
    font_family_vtable[7] = get_first_matching_font;
    put_vtable(state, base + FONT_FAMILY_VTABLE, &font_family_vtable)?;

    for (object, table) in [
        (factory, base + FACTORY_VTABLE),
        (target, base + TARGET_VTABLE),
        (dc_target, base + DC_TARGET_VTABLE),
        (resource, base + RESOURCE_VTABLE),
        (write_factory, base + WRITE_FACTORY_VTABLE),
        (fallback_builder, base + FALLBACK_BUILDER_VTABLE),
        (font_collection, base + FONT_COLLECTION_VTABLE),
        (font_family, base + FONT_FAMILY_VTABLE),
        (font, base + FONT_VTABLE),
        (font_face, base + FONT_FACE_VTABLE),
        (font_names, base + FONT_NAMES_VTABLE),
        (font_file, base + FONT_FILE_VTABLE),
        (font_file_loader, base + FONT_FILE_LOADER_VTABLE),
        (font_file_stream, base + FONT_FILE_STREAM_VTABLE),
    ] {
        state
            .host
            .write(object, &(table as u64).to_le_bytes())
            .map_err(|_| ())?;
    }
    state
        .host
        .write(font + 8, &400u32.to_le_bytes())
        .map_err(|_| ())?;
    state
        .host
        .write(font + 12, &5u32.to_le_bytes())
        .map_err(|_| ())?;
    state
        .host
        .write(font + 16, &0u32.to_le_bytes())
        .map_err(|_| ())?;
    state
        .host
        .write(base + CODE_OFFSET, &code)
        .map_err(|_| ())?;
    Ok(())
}

fn graphics_entry<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    base: usize,
    code: &mut Vec<u8>,
    arity: usize,
    handler: impl Fn(&mut ImportCall) + Send + Sync + 'h,
) -> usize {
    let entry = Box::new(ImportEntry::new(arity, handler));
    let address = base + CODE_OFFSET + code.len();
    code.extend_from_slice(&entry.stub());
    state
        .graphics_entries
        .lock()
        .expect("graphics entries mutex")
        .push(entry);
    address
}

/// A diagnostic stand-in for an unimplemented vtable slot: logs the call
/// (arguments only; reading past what the caller actually passed is safe,
/// writing to an unknown slot is not) and returns 0, writing nothing —
/// exactly `no_op`'s behavior, but observable. Used to find out which
/// DirectWrite methods FireMonkey actually calls instead of guessing at
/// vtable layouts from the SDK and risking another wild write.
fn logged_no_op<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    base: usize,
    code: &mut Vec<u8>,
    label: &'static str,
    slot: usize,
) -> usize {
    static LOGGED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<(&'static str, usize)>>,
    > = std::sync::OnceLock::new();
    let trace = graphics_trace(state);
    graphics_entry(state, base, code, 8, move |call| {
        if trace {
            let seen = LOGGED.get_or_init(Default::default);
            if seen.lock().unwrap().insert((label, slot)) {
                let args: Vec<u64> = (0..8).map(|i| call.u64(i)).collect();
                eprintln!("DWRITE-DEBUG {label}[{slot}] args={args:x?}");
            }
        }
        call.set_return_u64(0);
    })
}

fn text_layout_entry<'h, H: Host + Sync>(
    state: &Arc<ProcessState<'h, H>>,
    base: usize,
    code: &mut Vec<u8>,
    gdi_compatible: bool,
) -> usize {
    let arity = if gdi_compatible { 10 } else { 7 };
    let output_index = if gdi_compatible { 9 } else { 6 };
    graphics_entry(state, base, code, arity, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(output_index) as usize;
            if output == 0 {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            if !write_null_interface(&state, output) {
                call.set_return_u64(0x8000_4003); // E_POINTER
                return;
            }
            let text_ptr = call.u64(1) as usize;
            let length = (call.u64(2) as usize).min(2000);
            let Some(bytes) = read_utf16(&state, text_ptr, length) else {
                call.set_return_u64(0x8007_0057);
                return;
            };
            let max_width = call.f32(4).max(0.0);
            let max_height = call.f32(5).max(0.0);
            let key = TextLayoutKey {
                format: call.u64(3) as usize,
                max_width: max_width.to_bits(),
                max_height: max_height.to_bits(),
                text: bytes.clone(),
                gdi_compatible,
                pixels_per_dip: if gdi_compatible {
                    call.f32(6).to_bits()
                } else {
                    0
                },
                use_gdi_natural: if gdi_compatible { call.u64(7) } else { 0 },
                transform: if gdi_compatible { call.u64(8) } else { 0 },
            };
            let Ok(mut layouts) = state.graphics_text_layouts.lock() else {
                call.set_return_u64(0x8007_000E);
                return;
            };
            if let Some(&object) = layouts.get(&key) {
                if state
                    .host
                    .write(output, &(object as u64).to_le_bytes())
                    .is_ok()
                {
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(0x8007_0057);
                }
                return;
            }
            let index = state
                .graphics_text_layout_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                as usize;
            if index >= TEXT_LAYOUT_CAPACITY {
                call.set_return_u64(0x8007_000E);
                return;
            }
            let object = base + TEXT_LAYOUTS_OFFSET + index * 4096;
            let _ = state
                .host
                .write(object, &((base + TEXT_LAYOUT_VTABLE) as u64).to_le_bytes());
            let _ = state.host.write(object + 8, &call.u64(3).to_le_bytes());
            let _ = state.host.write(object + 16, &max_width.to_le_bytes());
            let _ = state.host.write(object + 20, &max_height.to_le_bytes());
            let _ = state
                .host
                .write(object + 24, &(length as u32).to_le_bytes());
            let _ = state.host.write(object + 32, &bytes);
            if state
                .host
                .write(output, &(object as u64).to_le_bytes())
                .is_ok()
            {
                layouts.insert(key, object);
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
    })
}

/// Writes the IDWriteTextLayout::GetMetrics result for Tequila's compact
/// layout object. DirectWrite reports these dimensions in DIPs; the renderer
/// applies the target scale later, so do the same here.
fn write_text_layout_metrics<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    layout: usize,
    output: usize,
) {
    if layout == 0 || output == 0 {
        return;
    }
    let mut raw = [0u8; 24];
    if state.host.read(layout + 8, &mut raw).is_err() {
        return;
    }
    let format = u64::from_le_bytes(raw[0..8].try_into().expect("format pointer")) as usize;
    let layout_width = f32::from_le_bytes(raw[8..12].try_into().expect("layout width"));
    let layout_height = f32::from_le_bytes(raw[12..16].try_into().expect("layout height"));
    let length =
        (u32::from_le_bytes(raw[16..20].try_into().expect("text length")) as usize).min(2000);
    let mut size_bytes = [0u8; 4];
    let size = if format != 0 && state.host.read(format + 8, &mut size_bytes).is_ok() {
        f32::from_le_bytes(size_bytes).clamp(1.0, 256.0)
    } else {
        16.0
    };
    let text = read_utf16(state, layout + 32, length)
        .map(|bytes| {
            String::from_utf16_lossy(
                &bytes
                    .chunks_exact(2)
                    .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_default();
    let plain_chars = text
        .chars()
        .filter(|ch| !matches!(ch, '<' | '>' | '&' | ';'))
        .count();
    let line_count = if text.is_empty() {
        0
    } else {
        let lower = text.to_ascii_lowercase();
        1 + text.matches('\n').count() + lower.matches("<br").count()
    };
    let line_height = size * 1.2;
    let width = ((plain_chars as f32) * size * 0.55).min(layout_width.max(0.0));
    // DWRITE_TEXT_METRICS.height is the formatted content height. The
    // layoutHeight field is only the initial layout-box constraint and may be
    // smaller than the content height; clamping to it collapses callers that
    // use a 1-DIP layout box to measure text.
    let height = if text.is_empty() {
        size
    } else {
        line_height * line_count as f32
    };
    static MARKUP_METRICS_LOGS: AtomicU64 = AtomicU64::new(0);
    static METRICS_LOGS: AtomicU64 = AtomicU64::new(0);
    static SHORT_METRICS_LOGS: AtomicU64 = AtomicU64::new(0);
    let markup = text.contains('<') || text.contains('&');
    if graphics_trace(state)
        && (((height <= 2.0 || layout_height <= 2.0)
            && SHORT_METRICS_LOGS.fetch_add(1, Ordering::Relaxed) < 256)
            || (markup && MARKUP_METRICS_LOGS.fetch_add(1, Ordering::Relaxed) < 128)
            || METRICS_LOGS.fetch_add(1, Ordering::Relaxed) < 64)
    {
        eprintln!(
            "DWRITE-LAYOUT-METRICS markup={markup} layout={layout:#x} output={output:#x} format={format:#x} size={size} chars={} max=({layout_width},{layout_height}) result=({width},{height}) lines={line_count}",
            text.chars().count()
        );
    }
    let mut metrics = [0u8; 36];
    for (index, value) in [0.0, 0.0, width, width, height, layout_width, layout_height]
        .into_iter()
        .enumerate()
    {
        metrics[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    metrics[28..32].copy_from_slice(&u32::from(line_count != 0).to_le_bytes());
    metrics[32..36].copy_from_slice(&(line_count as u32).to_le_bytes());
    let _ = state.host.write(output, &metrics);
}

fn read_utf16<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    ptr: usize,
    len: usize,
) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len.checked_mul(2)?];
    if ptr == 0 || state.host.read(ptr, &mut bytes).is_err() {
        return None;
    }
    Some(bytes)
}

/// A real host font, used to back DirectWrite's `IDWriteFont`/
/// `IDWriteFontFace` metric queries with genuine data instead of blind
/// no-op stubs (which leave output structures zeroed). A zeroed
/// `DWRITE_FONT_METRICS` (0 units-per-em, 0 ascent, ...) is apparently not
/// something FireMonkey's own startup handles defensively: letting
/// `GetSystemFontCollection` succeed with an all-stub font object crashes
/// RootsMagic itself in unrelated window-border setup code (CONFIRMED via
/// disassembly: a null-`Self` call into `TFormBorder.Styling`'s setter),
/// matching how a Windows-oracle Wine trace shows RootsMagic relies on a
/// real, FreeType-backed DirectWrite rather than tolerating a hollow one.
fn host_font() -> Option<&'static ttf_parser::Face<'static>> {
    static FONT: std::sync::OnceLock<Option<ttf_parser::Face<'static>>> =
        std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        let font = tequila_gdi::Font::create(-16, 0, 400, false, false, false, 0, "Segoe UI");
        let bytes = super::text::font_data(&font)?;
        let leaked: &'static [u8] = Box::leak(bytes.to_vec().into_boxed_slice());
        ttf_parser::Face::parse(leaked, 0).ok()
    })
    .as_ref()
}

/// Writes a `DWRITE_FONT_METRICS` (20 bytes) at `ptr` from the host font,
/// or a reasonable fixed fallback if none could be loaded.
fn write_font_metrics<'h, H: Host + Sync>(state: &ProcessState<'h, H>, ptr: usize) {
    if ptr == 0 {
        return;
    }
    let (units_per_em, ascent, descent, line_gap, cap_height, x_height, underline, strikeout) =
        match host_font() {
            Some(face) => (
                face.units_per_em(),
                face.ascender().unsigned_abs(),
                face.descender().unsigned_abs(),
                face.line_gap(),
                face.capital_height().unwrap_or(0).unsigned_abs(),
                face.x_height().unwrap_or(0).unsigned_abs(),
                face.underline_metrics(),
                face.strikeout_metrics(),
            ),
            None => (2048, 1854, 434, 67, 1409, 1064, None, None),
        };
    let (underline_pos, underline_thick) = underline
        .map(|m| (m.position, m.thickness.unsigned_abs()))
        .unwrap_or((-200, 100));
    let (strike_pos, strike_thick) = strikeout
        .map(|m| (m.position, m.thickness.unsigned_abs()))
        .unwrap_or((530, 100));
    let mut m = [0u8; 20];
    m[0..2].copy_from_slice(&units_per_em.to_le_bytes());
    m[2..4].copy_from_slice(&(ascent as u16).to_le_bytes());
    m[4..6].copy_from_slice(&(descent as u16).to_le_bytes());
    m[6..8].copy_from_slice(&line_gap.to_le_bytes());
    m[8..10].copy_from_slice(&(cap_height as u16).to_le_bytes());
    m[10..12].copy_from_slice(&(x_height as u16).to_le_bytes());
    m[12..14].copy_from_slice(&underline_pos.to_le_bytes());
    m[14..16].copy_from_slice(&(underline_thick as u16).to_le_bytes());
    m[16..18].copy_from_slice(&strike_pos.to_le_bytes());
    m[18..20].copy_from_slice(&(strike_thick as u16).to_le_bytes());
    let _ = state.host.write(ptr, &m);
}

/// `format`'s font, its DIP em-size scaled to the render target's device
/// pixels (`scale` is `target_dpi / 96`).
fn dwrite_font<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    format: usize,
    scale: f32,
) -> tequila_gdi::Font {
    let mut data = [0u8; 12];
    let _ = state.host.read(format.saturating_add(8), &mut data);
    let size =
        (f32::from_le_bytes(data[0..4].try_into().unwrap()) * scale).clamp(6.0, 512.0) as i32;
    let weight = u32::from_le_bytes(data[4..8].try_into().unwrap()) as i32;
    let style = u32::from_le_bytes(data[8..12].try_into().unwrap());
    tequila_gdi::Font::create(-size, 0, weight, style != 0, false, false, 0, "Segoe UI")
}

#[derive(Clone, Debug)]
struct GlyphRunData {
    em_size: f32,
    glyphs: Vec<u16>,
    advances: Vec<f32>,
    offsets: Vec<(f32, f32)>,
}

fn read_glyph_run<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    glyph_run: usize,
) -> Option<GlyphRunData> {
    if glyph_run == 0 {
        return None;
    }
    let mut raw = [0u8; 48];
    state.host.read(glyph_run, &mut raw).ok()?;
    let em_size = f32::from_le_bytes(raw[8..12].try_into().ok()?).clamp(4.0, 256.0);
    let count = (u32::from_le_bytes(raw[12..16].try_into().ok()?) as usize).min(4096);
    let indices = u64::from_le_bytes(raw[16..24].try_into().ok()?) as usize;
    let advances_ptr = u64::from_le_bytes(raw[24..32].try_into().ok()?) as usize;
    let offsets_ptr = u64::from_le_bytes(raw[32..40].try_into().ok()?) as usize;
    if count > 0 && indices == 0 {
        return None;
    }
    let mut glyph_bytes = vec![0; count.saturating_mul(2)];
    if !glyph_bytes.is_empty() {
        state.host.read(indices, &mut glyph_bytes).ok()?;
    }
    let glyphs = glyph_bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let mut advances = vec![0.0; count];
    if advances_ptr != 0 && count != 0 {
        let mut bytes = vec![0; count.saturating_mul(4)];
        state.host.read(advances_ptr, &mut bytes).ok()?;
        for (advance, bytes) in advances.iter_mut().zip(bytes.chunks_exact(4)) {
            *advance = f32::from_le_bytes(bytes.try_into().ok()?);
        }
    }
    let mut offsets = vec![(0.0, 0.0); count];
    if offsets_ptr != 0 && count != 0 {
        let mut bytes = vec![0; count.saturating_mul(8)];
        state.host.read(offsets_ptr, &mut bytes).ok()?;
        for (offset, bytes) in offsets.iter_mut().zip(bytes.chunks_exact(8)) {
            *offset = (
                f32::from_le_bytes(bytes[0..4].try_into().ok()?),
                f32::from_le_bytes(bytes[4..8].try_into().ok()?),
            );
        }
    }
    Some(GlyphRunData {
        em_size,
        glyphs,
        advances,
        offsets,
    })
}

fn glyph_analysis_key(analysis: &GlyphAnalysis) -> GlyphAnalysisKey {
    GlyphAnalysisKey {
        em_size: analysis.glyph_run.em_size.to_bits(),
        glyphs: analysis.glyph_run.glyphs.clone(),
        advances: analysis
            .glyph_run
            .advances
            .iter()
            .map(|value| value.to_bits())
            .collect(),
        offsets: analysis
            .glyph_run
            .offsets
            .iter()
            .map(|(x, y)| (x.to_bits(), y.to_bits()))
            .collect(),
        pixels_per_dip: analysis.pixels_per_dip.to_bits(),
        baseline_x: analysis.baseline_x.to_bits(),
        baseline_y: analysis.baseline_y.to_bits(),
    }
}

/// Reuse the stable glyph-analysis COM object for identical runs. The guest
/// calls Release on these objects, but the existing COM stub does not reclaim
/// storage; interning prevents each repaint from consuming another arena slot.
fn intern_glyph_analysis<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    base: usize,
    analysis: GlyphAnalysis,
) -> Result<(usize, bool, usize), u32> {
    let key = glyph_analysis_key(&analysis);
    let mut keys = state
        .graphics_glyph_analysis_keys
        .lock()
        .map_err(|_| 0x8000_4005u32)?;
    let count = state
        .graphics_glyph_analysis_count
        .load(std::sync::atomic::Ordering::Relaxed) as usize;
    if let Some(&object) = keys.get(&key) {
        return Ok((object, true, count));
    }
    if count >= GLYPH_ANALYSIS_CAPACITY {
        return Err(0x8007_000E);
    }

    let object = base + GLYPH_ANALYSIS_OFFSET + count * 16;
    let mut analyses = state
        .graphics_glyph_analyses
        .lock()
        .map_err(|_| 0x8000_4005u32)?;
    state
        .host
        .write(
            object,
            &((base + GLYPH_ANALYSIS_VTABLE) as u64).to_le_bytes(),
        )
        .map_err(|_| 0x8000_4005u32)?;
    analyses.insert(object, analysis);
    keys.insert(key, object);
    state
        .graphics_glyph_analysis_count
        .store((count + 1) as u32, std::sync::atomic::Ordering::Relaxed);
    Ok((object, false, count + 1))
}

fn trace_glyph_analysis_intern<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    action: &str,
    allocated: usize,
    object: usize,
    glyph_count: usize,
    em_size: f32,
    pixels_per_dip: f32,
    baseline_x: f32,
    baseline_y: f32,
) {
    static LOGS: AtomicU64 = AtomicU64::new(0);
    if graphics_trace(state) && LOGS.fetch_add(1, Ordering::Relaxed) < 128 {
        eprintln!(
            "DWRITE-GLYPH-ANALYSIS {action} allocated={allocated}/{GLYPH_ANALYSIS_CAPACITY} object={object:#x} glyphs={} em={} ppd={} baseline=({}, {})",
            glyph_count,
            em_size,
            pixels_per_dip,
            baseline_x,
            baseline_y
        );
    }
}

fn trace_glyph_analysis_failure<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    overload: &str,
    status: u32,
    glyph_run: usize,
) {
    static LOGS: AtomicU64 = AtomicU64::new(0);
    let allocated = state
        .graphics_glyph_analysis_count
        .load(std::sync::atomic::Ordering::Relaxed);
    if graphics_trace(state) && LOGS.fetch_add(1, Ordering::Relaxed) < 128 {
        eprintln!(
            "DWRITE-GLYPH-ANALYSIS-FAIL overload={overload} status={status:#010x} allocated={allocated}/{GLYPH_ANALYSIS_CAPACITY} glyph_run={glyph_run:#x}"
        );
    }
}

fn sfnt_table_range(font: &[u8], tag: [u8; 4]) -> Option<(usize, usize)> {
    let count = u16::from_be_bytes(font.get(4..6)?.try_into().ok()?) as usize;
    for index in 0..count {
        let start = 12usize.checked_add(index.checked_mul(16)?)?;
        let record = font.get(start..start.checked_add(16)?)?;
        if record[..4] != tag {
            continue;
        }
        let offset = u32::from_be_bytes(record[8..12].try_into().ok()?) as usize;
        let size = u32::from_be_bytes(record[12..16].try_into().ok()?) as usize;
        font.get(offset..offset.checked_add(size)?)?;
        return Some((offset, size));
    }
    None
}

fn glyph_char(glyph: u16) -> char {
    static GLYPH_CHARS: std::sync::OnceLock<HashMap<u16, char>> = std::sync::OnceLock::new();
    GLYPH_CHARS
        .get_or_init(|| {
            let mut glyph_chars = HashMap::new();
            if let Some(face) = host_font() {
                // RootsMagic's DirectWrite face is backed by this host font.
                // Build the reverse cmap once instead of rescanning hundreds
                // of codepoints for every glyph the software rasterizer draws.
                for ch in (0x20u32..=0x024f)
                    .chain(0x2000..=0x206f)
                    .filter_map(char::from_u32)
                {
                    if let Some(glyph) = face.glyph_index(ch) {
                        glyph_chars.entry(glyph.0).or_insert(ch);
                    }
                }
            }
            glyph_chars
        })
        .get(&glyph)
        .copied()
        .unwrap_or('?')
}

fn glyph_run_bounds(analysis: &GlyphAnalysis) -> Option<[i32; 4]> {
    let run = &analysis.glyph_run;
    let face = host_font()?;
    let scale =
        run.em_size * analysis.pixels_per_dip.clamp(0.25, 8.0) / f32::from(face.units_per_em());
    let ppd = analysis.pixels_per_dip.clamp(0.25, 8.0);
    let mut pen_x = 0.0f32;
    let (mut left, mut top, mut right, mut bottom) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for (index, glyph) in run.glyphs.iter().enumerate() {
        let (x_offset, y_offset) = run.offsets[index];
        if let Some(box_) = face.glyph_bounding_box(ttf_parser::GlyphId(*glyph)) {
            let glyph_left = analysis.baseline_x + pen_x + x_offset * ppd;
            let glyph_top = analysis.baseline_y - y_offset * ppd;
            left = left.min(glyph_left + f32::from(box_.x_min) * scale);
            right = right.max(glyph_left + f32::from(box_.x_max) * scale);
            top = top.min(glyph_top - f32::from(box_.y_max) * scale);
            bottom = bottom.max(glyph_top - f32::from(box_.y_min) * scale);
        }
        let advance = if run.advances[index] == 0.0 {
            face.glyph_hor_advance(ttf_parser::GlyphId(*glyph))
                .map_or(0.0, |value| f32::from(value) * scale)
        } else {
            run.advances[index] * ppd
        };
        pen_x += advance;
    }
    if !left.is_finite() {
        let baseline_x = analysis.baseline_x;
        let baseline_y = analysis.baseline_y;
        return Some([
            baseline_x.floor() as i32,
            baseline_y.floor() as i32,
            (baseline_x + pen_x).ceil() as i32,
            baseline_y.floor() as i32,
        ]);
    }
    Some([
        left.floor() as i32,
        top.floor() as i32,
        right.ceil() as i32,
        bottom.ceil() as i32,
    ])
}

fn render_glyph_run_alpha(
    analysis: &GlyphAnalysis,
    bounds: [i32; 4],
    texture_type: u32,
) -> Option<Vec<u8>> {
    let run = &analysis.glyph_run;
    let width = bounds[2].checked_sub(bounds[0])? as usize;
    let height = bounds[3].checked_sub(bounds[1])? as usize;
    let len = width.checked_mul(height)?;
    if width == 0 || height == 0 {
        return Some(Vec::new());
    }
    if len > 16 * 1024 * 1024 {
        return None;
    }
    let scale = analysis.pixels_per_dip.clamp(0.25, 8.0);
    let size = (run.em_size * scale).ceil().clamp(4.0, 256.0) as i32;
    let font = tequila_gdi::Font::create(-size, 0, 400, false, false, false, 0, "Segoe UI");
    let font_ascent = host_font()
        .map(|face| f32::from(face.ascender()) * size as f32 / f32::from(face.units_per_em()))
        .unwrap_or(font.ascent() as f32);
    let font_data = super::text::font_data(&font);
    let mut bitmap = tequila_gdi::Bitmap::new(width as u32, height as u32, 0);
    let clip = bitmap.bounds();
    let mut x = analysis.baseline_x;
    let baseline_y = analysis.baseline_y;
    let mut positioned = Vec::with_capacity(run.glyphs.len());
    for (index, glyph) in run.glyphs.iter().enumerate() {
        let (x_offset, y_offset) = run.offsets[index];
        let left = (x + x_offset * scale).floor() as i32 - bounds[0];
        let top = (baseline_y - y_offset * scale - font_ascent).floor() as i32 - bounds[1];
        positioned.push((*glyph, left, top));
        let advance = run.advances[index];
        x += if advance == 0.0 {
            host_font()
                .and_then(|face| face.glyph_hor_advance(ttf_parser::GlyphId(*glyph)))
                .map_or(0.0, |value| {
                    f32::from(value) * run.em_size / f32::from(host_font().unwrap().units_per_em())
                })
        } else {
            advance
        } * scale;
    }
    let drawn = font_data.as_ref().is_some_and(|data| {
        bitmap.text_with_ttf_glyphs_positioned(&font, data, &positioned, &clip, 0xffff_ffff)
    });
    if !drawn {
        for &(glyph, left, top) in &positioned {
            let ch = glyph_char(glyph);
            let character = ch.to_string();
            bitmap.text_in(&font, left, top, &character, &clip, 0xffff_ffff, None);
        }
    }
    let channels = if texture_type == 1 { 3 } else { 1 };
    let mut alpha = Vec::with_capacity(len.saturating_mul(channels));
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            // DirectWrite's alpha textures carry per-pixel coverage. Keeping
            // the rasterizer's coverage values preserves antialiased edges;
            // thresholding them to 0/255 made small glyph strokes disappear
            // or look broken after FireMonkey scaled the atlas.
            let value = (bitmap.pixel(x, y).unwrap_or(0) >> 24) as u8;
            alpha.extend(std::iter::repeat_n(value, channels));
        }
    }
    Some(alpha)
}

/// Counts draw calls without logging their text. Popup contents can include
/// private genealogy names, so diagnostics record only geometry and counts.
fn trace_text_profile<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    renderer: &str,
    target: usize,
    count: usize,
    rect: tequila_gdi::Rect,
) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_TEXT_PROFILE").is_some()
            || state.env_get("TEQUILA_TEXT_PROFILE").is_some_and(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "" | "0" | "false" | "off"
                )
            })
    }) {
        return;
    }
    static LOGS: std::sync::OnceLock<Mutex<HashMap<usize, usize>>> = std::sync::OnceLock::new();
    let sample = LOGS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .map(|mut counts| {
            let count = counts.entry(target).or_default();
            let sample = *count;
            *count += 1;
            sample
        });
    if sample.is_some_and(|sample| sample < 64) {
        eprintln!(
            "TEXT-PROFILE renderer={renderer} target={target:#x} count={count} rect={rect:?}"
        );
    }
}

fn render_text<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    target: usize,
    text: &str,
    format: usize,
    rect: tequila_gdi::Rect,
    brush: usize,
) {
    let timing_started = super::state::render_timing_enabled().then(std::time::Instant::now);
    let Some(hwnd) = target_hwnd(state, target) else {
        return;
    };
    let scale = target_scale(state, target);
    let font = dwrite_font(state, format, scale);
    let font_data = super::text::font_data(&font);
    let color = read_brush_color(state, brush).unwrap_or(0xff00_0000);
    let lines = tequila_gdi::layout(
        &font,
        text,
        rect.width().max(0),
        tequila_gdi::LayoutFlags {
            word_break: true,
            no_prefix: true,
            ..Default::default()
        },
    );
    if let Ok(mut surfaces) = state.surfaces.lock() {
        if let Some(surface) = surfaces.get_mut(&hwnd) {
            let bounds = surface.bitmap.bounds();
            let clip = tequila_gdi::Rect::new(
                rect.left.max(bounds.left),
                rect.top.max(bounds.top),
                rect.right.min(bounds.right),
                rect.bottom.min(bounds.bottom),
            );
            let mut y = rect.top;
            for line in lines {
                if y >= rect.bottom {
                    break;
                }
                if !font_data.as_ref().is_some_and(|data| {
                    surface
                        .bitmap
                        .text_with_ttf(&font, data, rect.left, y, &line.text, &clip, color, None)
                }) {
                    surface
                        .bitmap
                        .text_in(&font, rect.left, y, &line.text, &clip, color, None);
                }
                y = y.saturating_add(font.height);
            }
            surface.mark_dirty();
        }
    }
    if let Some(started) = timing_started {
        let elapsed = started.elapsed();
        if elapsed >= std::time::Duration::from_millis(10) {
            eprintln!(
                "RENDER-SLOW text hwnd={hwnd:#x} chars={} elapsed_us={}",
                text.chars().count(),
                elapsed.as_micros()
            );
        }
    }
}

fn draw_dwrite_text<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    target: usize,
    text_ptr: usize,
    length: usize,
    format: usize,
    rect_ptr: usize,
    brush: usize,
) {
    if text_ptr == 0 || format == 0 || rect_ptr == 0 {
        return;
    }
    let length = length.min(2000);
    let Some(bytes) = read_utf16(state, text_ptr, length) else {
        return;
    };
    let text = String::from_utf16_lossy(
        &bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>(),
    );
    let mut raw = [0u8; 16];
    if state.host.read(rect_ptr, &mut raw).is_err() {
        return;
    }
    let scale = target_scale(state, target);
    let v: [f32; 4] = std::array::from_fn(|i| {
        f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) * scale
    });
    let rect = tequila_gdi::Rect::new(
        v[0].floor() as i32,
        v[1].floor() as i32,
        v[2].ceil() as i32,
        v[3].ceil() as i32,
    );
    trace_text_profile(state, "DrawText", target, text.chars().count(), rect);
    trace_dwrite_draw(
        state,
        "DrawText",
        target,
        &format!(
            "scale={scale:?} format={format:#x} rect={rect:?} brush_color={:#010x}",
            read_brush_color(state, brush).unwrap_or(0xff00_0000)
        ),
        &text,
    );
    render_text(state, target, &text, format, rect, brush);
}

fn draw_dwrite_layout<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    target: usize,
    point: u64,
    layout: usize,
    brush: usize,
) {
    if layout == 0 {
        return;
    }
    let mut raw = [0u8; 32];
    if state.host.read(layout + 8, &mut raw).is_err() {
        return;
    }
    let format = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize;
    let scale = target_scale(state, target);
    let width = (f32::from_le_bytes(raw[8..12].try_into().unwrap()) * scale).ceil() as i32;
    let height = (f32::from_le_bytes(raw[12..16].try_into().unwrap()) * scale).ceil() as i32;
    let len = (u32::from_le_bytes(raw[16..20].try_into().unwrap()) as usize).min(2000);
    let x = (f32::from_bits(point as u32) * scale).floor() as i32;
    let y = (f32::from_bits((point >> 32) as u32) * scale).floor() as i32;
    let Some(bytes) = read_utf16(state, layout + 32, len) else {
        return;
    };
    let text = String::from_utf16_lossy(
        &bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>(),
    );
    let rect = tequila_gdi::Rect::new(x, y, x.saturating_add(width), y.saturating_add(height));
    trace_text_profile(state, "DrawTextLayout", target, text.chars().count(), rect);
    trace_dwrite_draw(
        state,
        "DrawTextLayout",
        target,
        &format!(
            "scale={scale:?} format={format:#x} rect={rect:?} brush_color={:#010x}",
            read_brush_color(state, brush).unwrap_or(0xff00_0000)
        ),
        &text,
    );
    render_text(state, target, &text, format, rect, brush);
}

/// Draws ID2D1RenderTarget::DrawGlyphRun. Tequila's software face uses
/// Unicode codepoints as glyph IDs, which keeps runs produced by its
/// DirectWrite stubs readable while preserving per-glyph positioning.
fn draw_dwrite_glyph_run<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    target: usize,
    baseline: u64,
    glyph_run: usize,
    brush: usize,
) {
    if glyph_run == 0 {
        return;
    }
    let mut raw = [0u8; 48];
    if state.host.read(glyph_run, &mut raw).is_err() {
        return;
    }
    let scale = target_scale(state, target);
    let em_dip = f32::from_le_bytes(raw[8..12].try_into().unwrap());
    let em_size = (em_dip * scale).clamp(4.0, 512.0);
    let count = (u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize).min(2000);
    let indices = u64::from_le_bytes(raw[16..24].try_into().unwrap()) as usize;
    let advances = u64::from_le_bytes(raw[24..32].try_into().unwrap()) as usize;
    let offsets = u64::from_le_bytes(raw[32..40].try_into().unwrap()) as usize;
    if indices == 0 {
        return;
    }
    let sample = DWRITE_SCALE_DRAW_LOGS.fetch_add(1, Ordering::Relaxed);
    if sample < 8 || sample % 128 == 0 {
        eprintln!(
            "DWRITE-SCALE DrawGlyphRun sample={sample} target={target:#x} dpi={:?} scale={scale:?} em_dip={em_dip:?} em_pixels={em_size:?} glyphs={count}",
            target_dpi(state, target)
        );
    }
    let baseline_x = f32::from_bits(baseline as u32) * scale;
    let baseline_y = f32::from_bits((baseline >> 32) as u32) * scale;
    trace_text_profile(
        state,
        "DrawGlyphRun",
        target,
        count,
        tequila_gdi::Rect::new(
            baseline_x.floor() as i32,
            baseline_y.floor() as i32,
            baseline_x.ceil() as i32,
            baseline_y.ceil() as i32,
        ),
    );
    trace_dwrite_draw(
        state,
        "DrawGlyphRun",
        target,
        &format!(
            "baseline=({baseline_x:?},{baseline_y:?}) scale={scale:?} em_dip={em_dip:?} em_pixels={em_size:?} glyph_count={count}"
        ),
        &format!("{count} glyphs"),
    );

    let mut glyph_bytes = vec![0; count.saturating_mul(2)];
    if state.host.read(indices, &mut glyph_bytes).is_err() {
        return;
    }
    let mut advance_bytes = vec![0; count.saturating_mul(4)];
    if advances != 0 && state.host.read(advances, &mut advance_bytes).is_err() {
        return;
    }
    let mut offset_bytes = vec![0; count.saturating_mul(8)];
    if offsets != 0 && state.host.read(offsets, &mut offset_bytes).is_err() {
        return;
    }

    let font = tequila_gdi::Font::create(
        -(em_size.ceil() as i32),
        0,
        400,
        false,
        false,
        false,
        0,
        "Segoe UI",
    );
    let font_data = super::text::font_data(&font);
    let color = read_brush_color(state, brush).unwrap_or(0xff00_0000);
    let origin_x = f32::from_bits(baseline as u32) * scale;
    let origin_y = f32::from_bits((baseline >> 32) as u32) * scale;
    let mut x = origin_x;
    let font_ascent = host_font()
        .map(|face| {
            let size = font.requested_height.unsigned_abs() as f32;
            f32::from(face.ascender()) * size / f32::from(face.units_per_em())
        })
        .unwrap_or(font.ascent() as f32);
    let y = origin_y - font_ascent;
    let Some(hwnd) = target_hwnd(state, target) else {
        return;
    };
    if let Ok(mut surfaces) = state.surfaces.lock() {
        let Some(surface) = surfaces.get_mut(&hwnd) else {
            return;
        };
        let clip = surface.bitmap.bounds();
        let mut positioned = Vec::with_capacity(count);
        for i in 0..count {
            let start = i * 2;
            let glyph = u16::from_le_bytes([glyph_bytes[start], glyph_bytes[start + 1]]);
            let (advance, x_offset, y_offset) = if advances != 0 {
                let start = i * 4;
                let advance =
                    f32::from_le_bytes(advance_bytes[start..start + 4].try_into().unwrap()) * scale;
                let (x_offset, y_offset) = if offsets != 0 {
                    let start = i * 8;
                    (
                        f32::from_le_bytes(offset_bytes[start..start + 4].try_into().unwrap())
                            * scale,
                        f32::from_le_bytes(offset_bytes[start + 4..start + 8].try_into().unwrap())
                            * scale,
                    )
                } else {
                    (0.0, 0.0)
                };
                (advance, x_offset, y_offset)
            } else {
                (font.advance as f32, 0.0, 0.0)
            };
            let glyph_x = (x + x_offset).round() as i32;
            let glyph_y = (y - y_offset).round() as i32;
            positioned.push((glyph, glyph_x, glyph_y));
            x += advance;
        }
        let drawn = font_data.as_ref().is_some_and(|data| {
            surface
                .bitmap
                .text_with_ttf_glyphs_positioned(&font, data, &positioned, &clip, color)
        });
        if !drawn {
            for &(glyph, glyph_x, glyph_y) in &positioned {
                let ch = glyph_char(glyph);
                let character = ch.to_string();
                surface
                    .bitmap
                    .text_in(&font, glyph_x, glyph_y, &character, &clip, color, None);
            }
        }
        surface.mark_dirty();
    }
}

fn add_code_stub(code: &mut Vec<u8>, base: usize, bytes: Vec<u8>) -> usize {
    let address = base + CODE_OFFSET + code.len();
    code.extend(bytes);
    address
}

fn d2d_bitmap_addref<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize) -> u32 {
    let mut bitmaps = state.graphics_bitmaps.lock().expect("graphics bitmaps mutex");
    match bitmaps.get_mut(&object) {
        Some(bitmap) => {
            bitmap.refcount = bitmap.refcount.saturating_add(1);
            bitmap.refcount
        }
        None => 1,
    }
}

/// Decrements a D2D bitmap's reference count and returns the new count (0 if
/// `object` is not a tracked bitmap). Does *not* free it at zero — see
/// `reclaim_unreferenced_d2d_bitmaps`, which mirrors
/// `reclaim_unreferenced_d3d9_resources`'s same reasoning for D3D9
/// resources: a real app can hold a bitmap alive past its own last
/// `Release` in ways this reference count doesn't capture, so freeing the
/// instant it hits zero risks freeing something still in use.
fn d2d_bitmap_release<H: Host + Sync>(state: &ProcessState<'_, H>, object: usize) -> u32 {
    let mut bitmaps = state.graphics_bitmaps.lock().expect("graphics bitmaps mutex");
    match bitmaps.get_mut(&object) {
        Some(bitmap) => {
            bitmap.refcount = bitmap.refcount.saturating_sub(1);
            bitmap.refcount
        }
        None => 0,
    }
}

/// Frees every D2D bitmap whose refcount has reached zero and returns its
/// fixed-size slot (see `D2D_BITMAP_OBJECTS_OFFSET`) to the free list for
/// reuse. Called only once `d2d_create_bitmap`'s own 128-slot array has
/// been exhausted at least once, the same lazy-reclaim timing
/// `reclaim_unreferenced_d3d9_resources` uses and for the same reason.
fn reclaim_unreferenced_d2d_bitmaps<H: Host + Sync>(state: &ProcessState<'_, H>) {
    let unreferenced: Vec<usize> = {
        let mut bitmaps = state.graphics_bitmaps.lock().expect("graphics bitmaps mutex");
        let unreferenced: Vec<usize> = bitmaps
            .iter()
            .filter(|(_, bitmap)| bitmap.refcount == 0)
            .map(|(&object, _)| object)
            .collect();
        for object in &unreferenced {
            bitmaps.remove(object);
        }
        unreferenced
    };
    if let Ok(mut slots) = state.graphics_bitmap_free_slots.lock() {
        slots.extend(unreferenced);
    }
}

fn d2d_create_bitmap<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    base: usize,
    call: &mut ImportCall,
) {
    let size_ptr = call.u64(1) as usize;
    let source = call.u64(2) as usize;
    let pitch = call.u64(3) as u32 as usize;
    let properties = call.u64(4) as usize;
    let output = call.u64(5) as usize;
    if size_ptr == 0 || properties == 0 || output == 0 {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
        return;
    }
    // Every early return below leaves this cleared rather than whatever
    // stale value the caller's stack slot already held, so a caller that
    // releases its output slot unconditionally (real Delphi-generated
    // cleanup helpers do) never releases a bogus pointer on failure.
    if !write_null_interface(state, output) {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let mut size = [0u8; 8];
    let mut props = [0u8; 16];
    if state.host.read(size_ptr, &mut size).is_err()
        || state.host.read(properties, &mut props).is_err()
    {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let width = u32::from_le_bytes(size[0..4].try_into().unwrap());
    let height = u32::from_le_bytes(size[4..8].try_into().unwrap());
    let pixel_format = u32::from_le_bytes(props[0..4].try_into().unwrap());
    let alpha_mode = u32::from_le_bytes(props[4..8].try_into().unwrap());
    let dpi_x = f32::from_le_bytes(props[8..12].try_into().unwrap());
    let dpi_y = f32::from_le_bytes(props[12..16].try_into().unwrap());
    let valid_dimensions = width > 0
        && height > 0
        && width <= 8192
        && height <= 8192
        && width.saturating_mul(height) <= 16 * 1024 * 1024;
    let bytes_per_pixel = match pixel_format {
        65 => 1,                // DXGI_FORMAT_A8_UNORM
        28 | 87 | 88 | 91 => 4, // RGBA8/BGRA8/BGRX8 formats
        _ => 0,
    };
    let row_bytes = (width as usize).saturating_mul(bytes_per_pixel);
    let pitch = if pitch == 0 { row_bytes } else { pitch };
    if !valid_dimensions || bytes_per_pixel == 0 || pitch < row_bytes {
        call.set_return_u64(0x8007_0057); // E_INVALIDARG
        return;
    }

    let reused = state
        .graphics_bitmap_free_slots
        .lock()
        .ok()
        .and_then(|mut slots| slots.pop());
    let object = if let Some(object) = reused {
        object
    } else {
        let count = state.graphics_bitmap_count.fetch_add(1, Ordering::Relaxed) as usize;
        if count >= 128 {
            // The fixed-size slot array is exhausted at least once in this
            // process's lifetime (the counter never goes back down) — see
            // if any previously-created bitmap has since been released
            // before giving up, mirroring `d3d9_create_resource`'s own
            // lazy reclaim under real exhaustion.
            reclaim_unreferenced_d2d_bitmaps(state);
            match state
                .graphics_bitmap_free_slots
                .lock()
                .ok()
                .and_then(|mut slots| slots.pop())
            {
                Some(object) => object,
                None => {
                    call.set_return_u64(0x8007_000E); // E_OUTOFMEMORY
                    return;
                }
            }
        } else {
            base + D2D_BITMAP_OBJECTS_OFFSET + count * 0x40
        }
    };
    let mut pixels = vec![0u32; width as usize * height as usize];
    if source != 0 {
        let mut row = vec![0u8; row_bytes];
        for y in 0..height as usize {
            if state.host.read(source + y * pitch, &mut row).is_err() {
                call.set_return_u64(0x8007_0057);
                return;
            }
            for x in 0..width as usize {
                let bytes = &row[x * bytes_per_pixel..(x + 1) * bytes_per_pixel];
                let mut pixel = match pixel_format {
                    65 => {
                        let alpha = u32::from(bytes[0]);
                        (alpha << 24) | 0x00ff_ffff
                    }
                    28 => {
                        u32::from(bytes[3]) << 24
                            | u32::from(bytes[0]) << 16
                            | u32::from(bytes[1]) << 8
                            | u32::from(bytes[2])
                    }
                    88 => {
                        u32::from(bytes[2]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[0])
                    }
                    _ => u32::from_le_bytes(bytes.try_into().unwrap()), // BGRA in memory
                };
                if pixel_format != 65 && alpha_mode == 2 {
                    pixel |= 0xff00_0000;
                } else if pixel_format != 65 && alpha_mode == 1 {
                    let alpha = pixel >> 24;
                    if alpha != 0 && alpha != 255 {
                        let unpremultiply =
                            |shift: u32| (((pixel >> shift) & 0xff) * 255 / alpha).min(255);
                        pixel = (alpha << 24)
                            | (unpremultiply(16) << 16)
                            | (unpremultiply(8) << 8)
                            | unpremultiply(0);
                    }
                }
                pixels[y * width as usize + x] = pixel;
            }
        }
    }
    let bitmap = D2dBitmap {
        width,
        height,
        dpi_x: if dpi_x.is_finite() && dpi_x > 0.0 {
            dpi_x
        } else {
            96.0
        },
        dpi_y: if dpi_y.is_finite() && dpi_y > 0.0 {
            dpi_y
        } else {
            96.0
        },
        pixel_format,
        alpha_mode,
        pixels,
        refcount: 1,
    };
    if state
        .host
        .write(object, &((base + D2D_BITMAP_VTABLE) as u64).to_le_bytes())
        .is_err()
        || state
            .host
            .write(output, &(object as u64).to_le_bytes())
            .is_err()
    {
        call.set_return_u64(0x8007_0057);
        return;
    }
    if let Ok(mut bitmaps) = state.graphics_bitmaps.lock() {
        bitmaps.insert(object, bitmap);
    }
    call.set_return_u64(0);
}

fn d2d_bitmap_copy_from_memory<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let object = call.u64(0) as usize;
    let rect_ptr = call.u64(1) as usize;
    let source = call.u64(2) as usize;
    let pitch = call.u64(3) as u32 as usize;
    if source == 0 {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let Some(mut bitmap) = state
        .graphics_bitmaps
        .lock()
        .ok()
        .and_then(|items| items.get(&object).cloned())
    else {
        call.set_return_u64(0x8007_0057);
        return;
    };
    let (left, top, right, bottom) = if rect_ptr == 0 {
        (0, 0, bitmap.width, bitmap.height)
    } else {
        let mut raw = [0u8; 16];
        if state.host.read(rect_ptr, &mut raw).is_err() {
            call.set_return_u64(0x8007_0057);
            return;
        }
        (
            u32::from_le_bytes(raw[0..4].try_into().unwrap()),
            u32::from_le_bytes(raw[4..8].try_into().unwrap()),
            u32::from_le_bytes(raw[8..12].try_into().unwrap()),
            u32::from_le_bytes(raw[12..16].try_into().unwrap()),
        )
    };
    let bytes_per_pixel = if bitmap.pixel_format == 65 { 1 } else { 4 };
    let row_bytes = (right.saturating_sub(left) as usize).saturating_mul(bytes_per_pixel);
    let pitch = if pitch == 0 { row_bytes } else { pitch };
    if left > right
        || top > bottom
        || right > bitmap.width
        || bottom > bitmap.height
        || pitch < row_bytes
    {
        call.set_return_u64(0x8007_0057);
        return;
    }
    let mut row = vec![0u8; row_bytes];
    for y in top..bottom {
        if state
            .host
            .read(source + (y - top) as usize * pitch, &mut row)
            .is_err()
        {
            call.set_return_u64(0x8007_0057);
            return;
        }
        for x in left..right {
            let offset = (x - left) as usize * bytes_per_pixel;
            let pixel = if bitmap.pixel_format == 65 {
                (u32::from(row[offset]) << 24) | 0x00ff_ffff
            } else {
                u32::from_le_bytes(row[offset..offset + 4].try_into().unwrap())
            };
            bitmap.pixels[y as usize * bitmap.width as usize + x as usize] = pixel;
        }
    }
    if let Ok(mut bitmaps) = state.graphics_bitmaps.lock() {
        bitmaps.insert(object, bitmap);
    }
    call.set_return_u64(0);
}

fn d2d_draw_bitmap<H: Host + Sync>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    static LOGS: AtomicU64 = AtomicU64::new(0);
    let target = call.u64(0) as usize;
    let bitmap_object = call.u64(1) as usize;
    let dest_ptr = call.u64(2) as usize;
    let opacity = call.f32(3).clamp(0.0, 1.0);
    let interpolation = call.u64(4) as u32;
    let source_ptr = call.u64(5) as usize;
    let Some(bitmap) = state
        .graphics_bitmaps
        .lock()
        .ok()
        .and_then(|items| items.get(&bitmap_object).cloned())
    else {
        if graphics_trace(state) && LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            eprintln!("D2D-DRAWBITMAP missing bitmap={bitmap_object:#x} target={target:#x}");
        }
        return;
    };
    let Some(hwnd) = target_hwnd(state, target) else {
        return;
    };
    let target_scale = target_scale(state, target);
    let (dest_left, dest_top, dest_right, dest_bottom) = if dest_ptr == 0 {
        (
            0.0,
            0.0,
            bitmap.width as f32 * 96.0 / bitmap.dpi_x * target_scale,
            bitmap.height as f32 * 96.0 / bitmap.dpi_y * target_scale,
        )
    } else {
        let mut raw = [0u8; 16];
        if state.host.read(dest_ptr, &mut raw).is_err() {
            return;
        }
        let values: [f32; 4] = std::array::from_fn(|index| {
            f32::from_le_bytes(raw[index * 4..index * 4 + 4].try_into().unwrap()) * target_scale
        });
        (values[0], values[1], values[2], values[3])
    };
    let (src_left, src_top, src_right, src_bottom) = if source_ptr == 0 {
        (0.0, 0.0, bitmap.width as f32, bitmap.height as f32)
    } else {
        let mut raw = [0u8; 16];
        if state.host.read(source_ptr, &mut raw).is_err() {
            return;
        }
        let source_scale_x = bitmap.dpi_x / 96.0;
        let source_scale_y = bitmap.dpi_y / 96.0;
        (
            f32::from_le_bytes(raw[0..4].try_into().unwrap()) * source_scale_x,
            f32::from_le_bytes(raw[4..8].try_into().unwrap()) * source_scale_y,
            f32::from_le_bytes(raw[8..12].try_into().unwrap()) * source_scale_x,
            f32::from_le_bytes(raw[12..16].try_into().unwrap()) * source_scale_y,
        )
    };
    let dest_width = dest_right - dest_left;
    let dest_height = dest_bottom - dest_top;
    let src_width = src_right - src_left;
    let src_height = src_bottom - src_top;
    if dest_width <= 0.0 || dest_height <= 0.0 || src_width <= 0.0 || src_height <= 0.0 {
        return;
    }
    if LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
        eprintln!(
            "D2D-DRAWBITMAP target={target:#x} hwnd={hwnd:#x} bitmap={bitmap_object:#x} size={}x{} dest=({dest_left:.1},{dest_top:.1},{dest_right:.1},{dest_bottom:.1}) interpolation={interpolation}",
            bitmap.width, bitmap.height
        );
    }
    let Ok(mut surfaces) = state.surfaces.lock() else {
        return;
    };
    let Some(surface) = surfaces.get_mut(&hwnd) else {
        return;
    };
    let clip = surface.bitmap.bounds();
    let left = dest_left.floor().max(clip.left as f32) as i32;
    let top = dest_top.floor().max(clip.top as f32) as i32;
    let right = dest_right.ceil().min(clip.right as f32) as i32;
    let bottom = dest_bottom.ceil().min(clip.bottom as f32) as i32;
    for y in top..bottom {
        let v = ((y as f32 + 0.5 - dest_top) / dest_height).clamp(0.0, 1.0);
        for x in left..right {
            let u = ((x as f32 + 0.5 - dest_left) / dest_width).clamp(0.0, 1.0);
            let sx = src_left + u * src_width;
            let sy = src_top + v * src_height;
            let mut pixel = if interpolation == 0 {
                bitmap_pixel(&bitmap, sx.floor() as i32, sy.floor() as i32)
            } else {
                bitmap_pixel_linear(&bitmap, sx - 0.5, sy - 0.5)
            };
            let alpha = (((pixel >> 24) as f32) * opacity).round().clamp(0.0, 255.0) as u32;
            pixel = (pixel & 0x00ff_ffff) | (alpha << 24);
            surface.bitmap.blend_pixel(x, y, &clip, pixel);
        }
    }
    surface.mark_dirty();
}

fn bitmap_pixel(bitmap: &D2dBitmap, x: i32, y: i32) -> u32 {
    let x = x.clamp(0, bitmap.width.saturating_sub(1) as i32) as usize;
    let y = y.clamp(0, bitmap.height.saturating_sub(1) as i32) as usize;
    bitmap.pixels[y * bitmap.width as usize + x]
}

fn bitmap_pixel_linear(bitmap: &D2dBitmap, x: f32, y: f32) -> u32 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();
    let p00 = bitmap_pixel(bitmap, x0, y0);
    let p10 = bitmap_pixel(bitmap, x0 + 1, y0);
    let p01 = bitmap_pixel(bitmap, x0, y0 + 1);
    let p11 = bitmap_pixel(bitmap, x0 + 1, y0 + 1);
    let channel = |shift: u32| -> u32 {
        let a = ((p00 >> shift) & 0xff) as f32 * (1.0 - fx) + ((p10 >> shift) & 0xff) as f32 * fx;
        let b = ((p01 >> shift) & 0xff) as f32 * (1.0 - fx) + ((p11 >> shift) & 0xff) as f32 * fx;
        (a * (1.0 - fy) + b * fy).round().clamp(0.0, 255.0) as u32
    };
    (channel(24) << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn target_hwnd<'h, H: Host + Sync>(state: &ProcessState<'h, H>, object: usize) -> Option<u64> {
    let mut bytes = [0u8; 8];
    state.host.read(object.checked_add(8)?, &mut bytes).ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// A render target's DPI (set by `SetDpi`, or the host's real DPI by
/// default — see the comment at `target_vtable[51]`'s registration).
fn target_dpi<'h, H: Host + Sync>(state: &ProcessState<'h, H>, target: usize) -> f32 {
    state
        .graphics_target_dpi
        .lock()
        .expect("graphics target dpi mutex")
        .get(&target)
        .copied()
        .unwrap_or(state.display.dpi() as f32)
}

/// A render target's current transform (set by `SetTransform`), or the
/// identity matrix by default — see the comment at `target_vtable[30]`'s
/// registration.
fn target_transform<'h, H: Host + Sync>(state: &ProcessState<'h, H>, target: usize) -> [f32; 6] {
    state
        .graphics_target_transform
        .lock()
        .expect("graphics target transform mutex")
        .get(&target)
        .copied()
        .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
}

/// The combined DIP-to-pixel scale for a render target: its DPI scale
/// (`SetDpi`) and its transform's uniform scale (`SetTransform`'s `m11`)
/// multiply, matching real Direct2D semantics. Translation/rotation/skew
/// are not applied (see `target_vtable[30]`'s registration comment).
fn target_scale<'h, H: Host + Sync>(state: &ProcessState<'h, H>, target: usize) -> f32 {
    let m11 = target_transform(state, target)[0];
    let transform_scale = if m11.is_finite() && m11 > 0.0 {
        m11
    } else {
        1.0
    };
    target_dpi(state, target) / 96.0 * transform_scale
}

fn read_color<'h, H: Host + Sync>(state: &ProcessState<'h, H>, address: usize) -> Option<u32> {
    if address == 0 {
        return Some(0);
    }
    let mut bytes = [0u8; 16];
    state.host.read(address, &mut bytes).ok()?;
    let c = [
        f32::from_le_bytes(bytes[0..4].try_into().ok()?),
        f32::from_le_bytes(bytes[4..8].try_into().ok()?),
        f32::from_le_bytes(bytes[8..12].try_into().ok()?),
        f32::from_le_bytes(bytes[12..16].try_into().ok()?),
    ];
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    Some((b(c[3]) << 24) | (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2]))
}

/// Reads the packed color from the ID2D1SolidColorBrush stand-in created by
/// `CreateSolidColorBrush`. The brush stores its ARGB value after its vtable
/// pointer; `read_color` is for the D2D1_COLOR_F argument used to create it.
fn read_brush_color<'h, H: Host + Sync>(state: &ProcessState<'h, H>, brush: usize) -> Option<u32> {
    if brush == 0 {
        return None;
    }
    let mut bytes = [0u8; 4];
    state.host.read(brush.checked_add(8)?, &mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// COM methods with interface out parameters leave those outputs null when
/// they fail. Some callers retain the output slot even after a failed call,
/// so never let its previous stack contents masquerade as an interface.
fn write_null_interface<H: Host>(state: &ProcessState<'_, H>, output: usize) -> bool {
    output != 0 && state.host.write(output, &0u64.to_le_bytes()).is_ok()
}

fn output_object_stub(arg_index: usize, object: usize, result: u32) -> Vec<u8> {
    let mut code = Vec::new();
    match arg_index {
        1 => code.extend_from_slice(&[0x4c, 0x8b, 0xda]), // r11 = rdx
        2 => code.extend_from_slice(&[0x4d, 0x8b, 0xd8]), // r11 = r8
        3 => code.extend_from_slice(&[0x4d, 0x8b, 0xd9]), // r11 = r9
        index => {
            let displacement = 0x28 + (index - 4) * 8;
            code.extend_from_slice(&[0x4c, 0x8b, 0x5c, 0x24, displacement as u8]);
            // r11 = [rsp+disp]
        }
    }
    // COM methods return E_POINTER when their required output argument is null.
    // Check it before writing the object so callers can safely probe methods.
    // Move the output-pointer load ahead of the object load, preserve it in r11,
    // then branch to the normal object store only when it is non-null.
    let pointer_load = code;
    let mut result_code = Vec::new();
    result_code.extend(pointer_load);
    result_code.extend_from_slice(&[0x4d, 0x85, 0xdb]); // test r11, r11
    result_code.extend_from_slice(&[0x75, 0x06]); // jne over E_POINTER return
    result_code.push(0xb8);
    result_code.extend_from_slice(&0x8000_4003u32.to_le_bytes()); // E_POINTER
    result_code.push(0xc3);
    result_code.extend_from_slice(&[0x48, 0xb8]);
    result_code.extend_from_slice(&(object as u64).to_le_bytes());
    result_code.extend_from_slice(&[0x49, 0x89, 0x03]); // [r11] = rax
    result_code.push(0xb8);
    result_code.extend_from_slice(&result.to_le_bytes());
    result_code.push(0xc3);
    result_code
}

fn put_vtable<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    address: usize,
    functions: &[usize],
) -> Result<(), ()> {
    let mut bytes = Vec::with_capacity(functions.len() * 8);
    for function in functions {
        bytes.extend_from_slice(&(*function as u64).to_le_bytes());
    }
    state.host.write(address, &bytes).map_err(|_| ())
}

fn register_failure<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
    dll: &'static str,
    name: &'static str,
    argc: usize,
    output_mask: u16,
    result: u64,
) {
    let state = state.clone();
    registry.register(
        "GRAPHICS.UNAVAILABLE",
        Evidence::Inferred,
        &[dll],
        name,
        argc,
        move |call| {
            if std::env::var_os("TEQUILA_GRAPHICS_TRACE").is_some()
                && matches!(name, "D3D11CreateDevice" | "D3D10CreateDevice" | "D3D10CreateDevice1")
            {
                eprintln!(
                    "GRAPHICS-DEVICE-UNAVAILABLE dll={dll} name={name} args={:x?} result={result:#x}",
                    (0..argc.min(10)).map(|argument| call.u64(argument)).collect::<Vec<_>>()
                );
            }
            for index in 0..16 {
                if output_mask & (1 << index) != 0 {
                    let out = call.u64(index) as usize;
                    if out != 0 {
                        let _ = state.host.write(out, &0u64.to_le_bytes());
                    }
                }
            }
            call.set_return_u64(result);
        },
    );
}
