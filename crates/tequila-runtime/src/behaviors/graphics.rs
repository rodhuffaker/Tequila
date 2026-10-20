//! A small guest COM surface that lets applications complete the Direct2D
//! and DirectWrite factory setup path and draws supported text on software
//! surfaces.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tequila_abi::{ImportCall, ImportEntry};
use tequila_host::{Host, Protection};
use tequila_memory::PAGE_SIZE;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DXGI_ERROR_UNSUPPORTED: u64 = 0x887A_0004;
const PAGE_COUNT: usize = 64;
const FACTORY_OBJECT: usize = 0x100;
const TARGET_OBJECT: usize = 0x120;
const DC_TARGET_OBJECT: usize = 0x1a0;
const RESOURCE_OBJECT: usize = 0x130;
const WRITE_FACTORY_OBJECT: usize = 0x140;
const FALLBACK_BUILDER_OBJECT: usize = 0x150;
const FONT_COLLECTION_OBJECT: usize = 0x160;
const FONT_FAMILY_OBJECT: usize = 0x170;
const FACTORY_VTABLE: usize = 0x200;
const TARGET_VTABLE: usize = 0x300;
const DC_TARGET_VTABLE: usize = 0xa00;
const RESOURCE_VTABLE: usize = 0x500;
const WRITE_FACTORY_VTABLE: usize = 0x600;
const FALLBACK_BUILDER_VTABLE: usize = 0x700;
const FONT_COLLECTION_VTABLE: usize = 0x800;
const FONT_FAMILY_VTABLE: usize = 0x900;
const BRUSHES_OFFSET: usize = 0xB00;
const TEXT_FORMATS_OFFSET: usize = 0x10000;
const TEXT_LAYOUTS_OFFSET: usize = 0x12000;
const CODE_OFFSET: usize = PAGE_SIZE;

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
        ("D3D11CreateDevice", 10, (1 << 7) | (1 << 8) | (1 << 9)),
        ("D3D10CreateDevice", 6, 1 << 5),
        ("D3D10CreateDevice1", 7, 1 << 6),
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
            // D3DDISPLAYMODE: width, height, refresh rate, D3DFORMAT.
            let mut mode = [0u8; 16];
            mode[0..4].copy_from_slice(&1920u32.to_le_bytes());
            mode[4..8].copy_from_slice(&1080u32.to_le_bytes());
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
            if let Ok(mut render) = state.d3d9_render.lock() {
                render.hwnd = Some(hwnd);
            }
            let Some(device) = d3d9_device(&state) else {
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
    });
    methods[0] = query;
    methods[1] = count;
    methods[2] = count;
    methods[4] = count; // GetAdapterCount
    methods[8] = display_mode;
    methods[9] = check_device_type;
    methods[10] = check_device_format;
    methods[16] = create_device;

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

/// Create the guest COM device object. The method thunks currently provide
/// the D3D9 call surface. Method logging is bounded to one message per
/// vtable slot so the call stream stays readable while the renderer is built.
fn d3d9_device<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>) -> Option<usize> {
    const METHOD_COUNT: usize = 119;
    static LOGGED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

    let mut stored = state.d3d9_device.lock().ok()?;
    if let Some(device) = *stored {
        return Some(device);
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
    let mut code = Vec::with_capacity(METHOD_COUNT * 32);
    let mut methods = Vec::with_capacity(METHOD_COUNT);
    let weak = Arc::downgrade(state);
    for index in 0..METHOD_COUNT {
        let weak = weak.clone();
        let entry = Box::new(ImportEntry::new(10, move |call| {
            let slot = index / 64;
            let bit = 1u64 << (index % 64);
            if LOGGED[slot].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                let args = (0..10)
                    .map(|argument| format!("{:#x}", call.u64(argument)))
                    .collect::<Vec<_>>();
                eprintln!("D3D9-DEVICE method={index} args={args:?}");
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
    *stored = Some(object);
    Some(object)
}

#[derive(Clone, Copy)]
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
/// surface. Tequila does not interpret vertex/pixel shader bytecode;
/// FireMonkey's D3D9 2D canvas context feeds vertex positions already in the
/// target's pixel space (INFERRED from observed draw calls using small
/// integer-ish coordinates matching window size, not NDC), so positions are
/// used directly without applying a transform matrix.
#[derive(Default)]
pub(crate) struct D3d9RenderState {
    pub(crate) hwnd: Option<u64>,
    pub(crate) stream0: Option<(usize, u32, u32)>,
    pub(crate) indices: Option<usize>,
    pub(crate) decl: Vec<D3d9VertexElement>,
    pub(crate) textures: [Option<usize>; 4],
    /// (X, Y, Width, Height) from the last `SetViewport`.
    pub(crate) viewport: Option<(i32, i32, u32, u32)>,
}

/// `D3DFMT_A8`: an alpha-only texture format FireMonkey uses for glyph and
/// mask atlases.
const D3DFMT_A8: u32 = 28;

fn d3d9_device_method<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    device: usize,
    index: usize,
    call: &mut ImportCall,
) {
    let output = match index {
        13 => call.u64(1) as usize,
        59 | 61 | 86 | 118 => call.u64(2) as usize,
        91 | 106 => call.u64(2) as usize,
        14 | 38 => call.u64(2) as usize,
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
                .saturating_mul(if call.u64(5) as u32 == D3DFMT_A8 { 1 } else { 4 }),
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
        28 | 29 | 36 => (
            D3d9ResourceKind::Surface,
            (call.u64(1) as u32 as usize)
                .saturating_mul(call.u64(2) as u32 as usize)
                .saturating_mul(4),
            call.u64(1) as u32,
            call.u64(2) as u32,
            0,
        ),
        38 | 40 => (D3d9ResourceKind::Surface, 4, 1, 1, 0),
        86 => (D3d9ResourceKind::VertexDeclaration, 0, 0, 0, 0),
        91 | 106 => (D3d9ResourceKind::Shader, 0, 0, 0, 0),
        43 => return d3d9_clear(state, call),
        47 => return d3d9_set_viewport(state, call),
        65 => return d3d9_set_texture(state, call),
        82 => return d3d9_draw_indexed_primitive(state, call),
        87 => return d3d9_set_vertex_declaration(state, call),
        100 => return d3d9_set_stream_source(state, call),
        104 => return d3d9_set_indices(state, call),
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
                | 16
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
                48 => {
                    let viewport = call.u64(1) as usize;
                    let (x, y, width, height) = state
                        .d3d9_render
                        .lock()
                        .ok()
                        .and_then(|render| render.viewport)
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
            }
            call.set_return_u64(0);
        }
        _ => {
            let _ = state.host.write(output, &0u64.to_le_bytes());
            call.set_return_u64(0x8007_000e);
        }
    }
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
/// first top-level window that does (INFERRED: there is normally exactly
/// one visible top-level window this early in startup).
fn d3d9_target_hwnd<H: Host + Sync>(state: &ProcessState<'_, H>, hwnd: u64) -> Option<u64> {
    if state
        .surfaces
        .lock()
        .ok()?
        .contains_key(&hwnd)
    {
        return Some(hwnd);
    }
    state
        .windows
        .lock()
        .ok()?
        .top_levels()
        .into_iter()
        .find(|candidate| {
            state
                .surfaces
                .lock()
                .is_ok_and(|surfaces| surfaces.contains_key(candidate))
        })
}

fn d3d9_clear<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    const D3DCLEAR_TARGET: u32 = 1;
    let flags = call.u64(3) as u32;
    call.set_return_u64(0);
    if flags & D3DCLEAR_TARGET == 0 {
        return;
    }
    let color = call.u64(4) as u32;
    let Some(hwnd) = state
        .d3d9_render
        .lock()
        .ok()
        .and_then(|r| r.hwnd)
        .and_then(|hwnd| d3d9_target_hwnd(state, hwnd))
    else {
        return;
    };
    if let Ok(mut surfaces) = state.surfaces.lock() {
        if let Some(surface) = surfaces.get_mut(&hwnd) {
            let bounds = surface.bitmap.bounds();
            surface.bitmap.fill(&bounds, &bounds, color);
            surface.last_presented_hash = None;
        }
    }
}

fn d3d9_set_viewport<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    call.set_return_u64(0);
    let ptr = call.u64(1) as usize;
    let mut bytes = [0u8; 16];
    if ptr == 0 || state.host.read(ptr, &mut bytes).is_err() {
        return;
    }
    let field = |i: usize| i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    let viewport = (field(0), field(1), field(2) as u32, field(3) as u32);
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.viewport = Some(viewport);
    }
}

fn d3d9_set_texture<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    call.set_return_u64(0);
    let stage = call.u64(1) as usize;
    if stage >= 4 {
        return;
    }
    let texture = call.u64(2) as usize;
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.textures[stage] = if texture == 0 { None } else { Some(texture) };
    }
}

fn d3d9_set_stream_source<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    call.set_return_u64(0);
    if call.u64(1) != 0 {
        return; // only stream 0 is used by FireMonkey's 2D canvas
    }
    let buffer = call.u64(2) as usize;
    let offset = call.u64(3) as u32;
    let stride = call.u64(4) as u32;
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.stream0 = if buffer == 0 {
            None
        } else {
            Some((buffer, offset, stride))
        };
    }
}

fn d3d9_set_indices<H: Host + Sync>(state: &Arc<ProcessState<'_, H>>, call: &mut ImportCall) {
    call.set_return_u64(0);
    let buffer = call.u64(1) as usize;
    if let Ok(mut render) = state.d3d9_render.lock() {
        render.indices = if buffer == 0 { None } else { Some(buffer) };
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
        if stream == 0xffff {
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
        render.decl = elements;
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

/// Draws `ID3DDevice9::DrawIndexedPrimitive`. Tequila does not run vertex or
/// pixel shader bytecode: FireMonkey's D3D9 2D canvas context feeds vertex
/// positions already in the render target's pixel space, so positions are
/// taken directly, and the pixel shader's effect is approximated as the
/// standard "sample texture, modulate by vertex color" used for solid fills,
/// images and glyph atlases alike (INFERRED).
fn d3d9_draw_indexed_primitive<H: Host + Sync>(
    state: &Arc<ProcessState<'_, H>>,
    call: &mut ImportCall,
) {
    call.set_return_u64(0);
    const D3DPT_TRIANGLELIST: u64 = 4;
    if call.u64(1) != D3DPT_TRIANGLELIST {
        return;
    }
    let base_vertex = call.u64(2) as i32;
    let start_index = call.u64(5) as u32;
    let primitive_count = call.u64(6) as u32;

    let (hwnd, stream0, indices, decl, texture_slot, viewport) = {
        let Ok(render) = state.d3d9_render.lock() else {
            return;
        };
        (
            render.hwnd,
            render.stream0,
            render.indices,
            render.decl.clone(),
            render.textures[0],
            render.viewport,
        )
    };
    let (Some(hwnd), Some((vb, vb_offset, stride)), Some(ib)) = (hwnd, stream0, indices) else {
        return;
    };
    let Some(hwnd) = d3d9_target_hwnd(state, hwnd) else {
        return;
    };
    let Some(vb_resource) = d3d9_resource(state, vb) else {
        return;
    };
    let Some(ib_resource) = d3d9_resource(state, ib) else {
        return;
    };
    let index_size = if ib_resource.format == 102 { 4 } else { 2 };
    let texture = texture_slot.and_then(|ptr| d3d9_resource(state, ptr));
    let texture_bytes = texture.and_then(|info| {
        let mut bytes = vec![0u8; info.backing_size];
        state.host.read(info.backing, &mut bytes).ok()?;
        Some((info, bytes))
    });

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

    let Ok(mut surfaces) = state.surfaces.lock() else {
        return;
    };
    let Some(surface) = surfaces.get_mut(&hwnd) else {
        return;
    };
    let bounds = surface.bitmap.bounds();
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
        Some(([position[0], position[1]], color, uv))
    };

    for primitive in 0..primitive_count {
        let base = start_index as usize + primitive as usize * 3;
        let mut triangle = [([0.0f32; 2], 0xffff_ffffu32, [0.0f32; 2]); 3];
        let mut ok = true;
        for (slot, triangle_vertex) in triangle.iter_mut().enumerate() {
            let index_address = ib_resource.backing + (base + slot) * index_size;
            let mut raw = [0u8; 4];
            let vertex_index = if index_size == 2 {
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
        rasterize_triangle(
            &mut surface.bitmap,
            &clip,
            &triangle,
            uv_offset.is_some(),
            texture_bytes.as_ref().map(|(info, bytes)| (info, bytes.as_slice())),
        );
    }
    surface.last_presented_hash = None;
}

#[allow(clippy::too_many_arguments)]
fn rasterize_triangle(
    bitmap: &mut tequila_gdi::Bitmap,
    clip: &tequila_gdi::Rect,
    triangle: &[([f32; 2], u32, [f32; 2]); 3],
    has_uv: bool,
    texture: Option<(&D3d9Resource, &[u8])>,
) {
    let (p0, c0, uv0) = triangle[0];
    let (p1, c1, uv1) = triangle[1];
    let (p2, c2, uv2) = triangle[2];
    let min_x = p0[0].min(p1[0]).min(p2[0]).floor().max(clip.left as f32) as i32;
    let max_x = p0[0]
        .max(p1[0])
        .max(p2[0])
        .ceil()
        .min(clip.right as f32) as i32;
    let min_y = p0[1].min(p1[1]).min(p2[1]).floor().max(clip.top as f32) as i32;
    let max_y = p0[1]
        .max(p1[1])
        .max(p2[1])
        .ceil()
        .min(clip.bottom as f32) as i32;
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
                        .clamp(0.0, (info.width.max(1) - 1) as f32) as u32;
                    let ty = (v * info.height as f32)
                        .floor()
                        .clamp(0.0, (info.height.max(1) - 1) as f32) as u32;
                    color = if info.format == D3DFMT_A8 {
                        let offset = (ty * info.width + tx) as usize;
                        let alpha = bytes.get(offset).copied().unwrap_or(0) as u32;
                        ((alpha * (color >> 24) / 255) << 24) | (color & 0x00ff_ffff)
                    } else {
                        let offset = (ty * info.width + tx) as usize * 4;
                        match bytes.get(offset..offset + 4) {
                            Some(texel) => {
                                modulate_color(color, u32::from_le_bytes(texel.try_into().unwrap()))
                            }
                            None => color,
                        }
                    };
                }
            }
            bitmap.blend_pixel(px, py, clip, color);
        }
    }
}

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
    let reservation = state.space.reserve(None, total_pages * PAGE_SIZE).ok()?;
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
            d3d9_resource_method(
                &state,
                object,
                device,
                kind,
                index,
                backing,
                backing_size,
                width,
                height,
                call,
            );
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
            },
        );
    }
    Some(object)
}

fn d3d9_resource_method<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    object: usize,
    device: usize,
    kind: D3d9ResourceKind,
    index: usize,
    backing: usize,
    backing_size: usize,
    width: u32,
    height: u32,
    call: &mut ImportCall,
) {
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
        1 | 2 => call.set_return_u64(1),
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
        16 if matches!(kind, D3d9ResourceKind::Texture) => call.set_return_u64(1),
        20 if matches!(kind, D3d9ResourceKind::Texture) => {
            let mut desc = [0u8; 32];
            desc[0..4].copy_from_slice(&21u32.to_le_bytes()); // D3DFMT_A8R8G8B8
            desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3DRTYPE_SURFACE
            desc[24..28].copy_from_slice(&width.to_le_bytes());
            desc[28..32].copy_from_slice(&height.to_le_bytes());
            if output_pointer(2, &desc) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        15 if matches!(kind, D3d9ResourceKind::Surface) => {
            let mut desc = [0u8; 32];
            desc[0..4].copy_from_slice(&21u32.to_le_bytes()); // D3DFMT_A8R8G8B8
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
        19 | 22 if matches!(kind, D3d9ResourceKind::Texture) => {
            let mut locked = [0u8; 16];
            locked[0..4].copy_from_slice(&(width.saturating_mul(4) as i32).to_le_bytes());
            locked[8..16].copy_from_slice(&(backing as u64).to_le_bytes());
            if output_pointer(2, &locked) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        16 if matches!(kind, D3d9ResourceKind::Surface) => {
            let mut locked = [0u8; 16];
            locked[0..4].copy_from_slice(&(width.saturating_mul(4) as i32).to_le_bytes());
            locked[8..16].copy_from_slice(&(backing as u64).to_le_bytes());
            if output_pointer(1, &locked) {
                call.set_return_u64(0);
            } else {
                call.set_return_u64(0x8007_0057);
            }
        }
        _ => call.set_return_u64(0),
    }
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
    let get_factory = add_code_stub(&mut code, base, output_object_stub(1, factory, 0));
    let create_text_format = graphics_entry(state, base, &mut code, 9, {
        let weak = Arc::downgrade(state);
        move |call| {
            let Some(state) = weak.upgrade() else { return };
            let output = call.u64(8) as usize;
            if output == 0 {
                call.set_return_u64(0x8007_0057);
                return;
            }
            let index = state
                .graphics_text_format_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                as usize;
            if index >= 128 {
                call.set_return_u64(0x8007_000E);
                return;
            }
            let object = base + TEXT_FORMATS_OFFSET + index * 32;
            let size = call.f32(6).clamp(1.0, 256.0);
            let _ = state
                .host
                .write(object, &((base + RESOURCE_VTABLE) as u64).to_le_bytes());
            let _ = state.host.write(object + 8, &size.to_le_bytes());
            let _ = state
                .host
                .write(object + 12, &(call.u64(3) as u32).to_le_bytes());
            let _ = state
                .host
                .write(object + 16, &(call.u64(4) as u32).to_le_bytes());
            let _ = state.host.write(output, &(object as u64).to_le_bytes());
            call.set_return_u64(0);
        }
    });
    let create_text_layout = text_layout_entry(state, base, &mut code, false);
    let create_gdi_text_layout = text_layout_entry(state, base, &mut code, true);
    let get_font_family = add_code_stub(&mut code, base, output_object_stub(2, font_family, 0));
    let get_font_collection =
        add_code_stub(&mut code, base, output_object_stub(1, font_collection, 0));
    let get_font = add_code_stub(&mut code, base, output_object_stub(2, resource, 0));
    let get_first_matching_font =
        add_code_stub(&mut code, base, output_object_stub(4, resource, 0));
    let get_one = add_code_stub(&mut code, base, vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let get_dpi = add_code_stub(
        &mut code,
        base,
        vec![
            0xc7, 0x02, 0x00, 0x00, 0xc0, 0x42, // mov dword ptr [rdx], 96.0f
            0x41, 0xc7, 0x00, 0x00, 0x00, 0xc0, 0x42, // mov dword ptr [r8], 96.0f
            0xc3,
        ],
    );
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
    let get_transform = add_code_stub(
        &mut code,
        base,
        vec![
            0xc7, 0x02, 0x00, 0x00, 0x80, 0x3f, 0xc7, 0x42, 0x04, 0x00, 0x00, 0x00, 0x00, 0xc7,
            0x42, 0x08, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x42, 0x0c, 0x00, 0x00, 0x00, 0x00, 0xc7,
            0x42, 0x10, 0x00, 0x00, 0x80, 0x3f, 0xc7, 0x42, 0x14, 0x00, 0x00, 0x00, 0x00, 0xc3,
        ],
    );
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
                    surface.last_presented_hash = None;
                }
            }
        }
    });
    let weak = Arc::downgrade(state);
    let fill_rect = graphics_entry(state, base, &mut code, 3, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let hwnd = target_hwnd(&state, call.u64(0) as usize);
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
            let values: [f32; 4] = std::array::from_fn(|i| {
                f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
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
                    surface.last_presented_hash = None;
                }
            }
        }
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
    target_vtable[17] = fill_rect;
    target_vtable[27] = draw_text;
    target_vtable[28] = draw_text_layout;
    target_vtable[29] = draw_glyph_run;
    target_vtable[47] = clear;
    target_vtable[48] = begin_draw;
    target_vtable[49] = end_draw;
    target_vtable[50] = get_pixel_format;
    target_vtable[52] = get_dpi;
    target_vtable[53] = get_size;
    target_vtable[54] = get_pixel_size;
    target_vtable[55] = get_max_bitmap_size;
    target_vtable[57] = get_zero_u32; // CheckWindowState
    target_vtable[58] = resize;
    target_vtable[59] = get_target_hwnd;
    put_vtable(state, base + TARGET_VTABLE, &target_vtable)?;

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
        write_font_metrics(&state, call.u64(1) as usize);
    });
    resource_vtable[8] = get_metrics;
    resource_vtable[11] = get_metrics;
    put_vtable(state, base + RESOURCE_VTABLE, &resource_vtable)?;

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
    write_factory_vtable[3] = add_code_stub(&mut code, base, output_object_stub(1, font_collection, 0));
    write_factory_vtable[15] = create_text_format;
    write_factory_vtable[18] = create_text_layout;
    write_factory_vtable[19] = create_gdi_text_layout;
    let create_fallback_builder =
        add_code_stub(&mut code, base, output_object_stub(1, fallback_builder, 0));
    write_factory_vtable[26] = create_fallback_builder;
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
    put_vtable(state, base + WRITE_FACTORY_VTABLE, &write_factory_vtable)?;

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
    // crashed on a null/garbage pointer once a stub "family" claimed to
    // exist (CONFIRMED: a real RootsMagic run reached an EAccessViolation
    // in its own code reading near address 0x18, right after this
    // succeeded). "No fonts installed" is a state real apps must already
    // handle defensively; "one family with no real data" is not.
    let mut font_collection_vtable: Vec<usize> = (0..8)
        .map(|i| logged_no_op(state, base, &mut code, "font_collection", i))
        .collect();
    font_collection_vtable[0] = qi_font_collection;
    font_collection_vtable[1] = add_ref;
    font_collection_vtable[2] = add_ref;
    font_collection_vtable[4] = get_font_family;
    // IDWriteFontCollection::FindFamilyName(name, index*, exists*): honestly
    // report "not found" (CONFIRMED FireMonkey calls this, from DWRITE-DEBUG
    // logging: `font_collection[5]`, with a name pointer and two adjacent
    // small-stack output-pointer args). Leaving `exists` unset let the
    // caller read whatever garbage was already on its stack there, which
    // can easily look like "found" and send it chasing a fake index into a
    // collection that doesn't really have the family — a well-handled,
    // normal case for a real app, unlike a null object reference.
    let weak = Arc::downgrade(state);
    let find_family_name = graphics_entry(state, base, &mut code, 4, move |call| {
        let Some(state) = weak.upgrade() else { return };
        let (index_ptr, exists_ptr) = (call.u64(2) as usize, call.u64(3) as usize);
        if index_ptr != 0 {
            let _ = state.host.write(index_ptr, &0u32.to_le_bytes());
        }
        if exists_ptr != 0 {
            let _ = state.host.write(exists_ptr, &0u32.to_le_bytes()); // FALSE
        }
        call.set_return_u64(0);
    });
    font_collection_vtable[5] = find_family_name;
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
    font_family_vtable[6] = add_code_stub(&mut code, base, output_object_stub(1, resource, 0));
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
    ] {
        state
            .host
            .write(object, &(table as u64).to_le_bytes())
            .map_err(|_| ())?;
    }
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
    static LOGGED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<(&'static str, usize)>>> =
        std::sync::OnceLock::new();
    graphics_entry(state, base, code, 8, move |call| {
        let seen = LOGGED.get_or_init(Default::default);
        if seen.lock().unwrap().insert((label, slot)) {
            let args: Vec<u64> = (0..8).map(|i| call.u64(i)).collect();
            eprintln!("DWRITE-DEBUG {label}[{slot}] args={args:x?}");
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
                call.set_return_u64(0x8007_0057);
                return;
            }
            let index = state
                .graphics_text_layout_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                as usize;
            if index >= 32 {
                call.set_return_u64(0x8007_000E);
                return;
            }
            let object = base + TEXT_LAYOUTS_OFFSET + index * 4096;
            let text_ptr = call.u64(1) as usize;
            let length = (call.u64(2) as usize).min(2000);
            let Some(bytes) = read_utf16(&state, text_ptr, length) else {
                call.set_return_u64(0x8007_0057);
                return;
            };
            let max_width = call.f32(4).max(0.0);
            let max_height = call.f32(5).max(0.0);
            let _ = state
                .host
                .write(object, &((base + RESOURCE_VTABLE) as u64).to_le_bytes());
            let _ = state.host.write(object + 8, &call.u64(3).to_le_bytes());
            let _ = state.host.write(object + 16, &max_width.to_le_bytes());
            let _ = state.host.write(object + 20, &max_height.to_le_bytes());
            let _ = state
                .host
                .write(object + 24, &(length as u32).to_le_bytes());
            let _ = state.host.write(object + 32, &bytes);
            let _ = state.host.write(output, &(object as u64).to_le_bytes());
            call.set_return_u64(0);
        }
    })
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
        for path in [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                if let Ok(face) = ttf_parser::Face::parse(leaked, 0) {
                    return Some(face);
                }
            }
        }
        None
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

fn dwrite_font<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    format: usize,
) -> tequila_gdi::Font {
    let mut data = [0u8; 12];
    let _ = state.host.read(format.saturating_add(8), &mut data);
    let size = f32::from_le_bytes(data[0..4].try_into().unwrap()).clamp(6.0, 96.0) as i32;
    let weight = u32::from_le_bytes(data[4..8].try_into().unwrap()) as i32;
    let style = u32::from_le_bytes(data[8..12].try_into().unwrap());
    tequila_gdi::Font::create(-size, 0, weight, style != 0, false, false, 0, "Segoe UI")
}

fn render_text<'h, H: Host + Sync>(
    state: &ProcessState<'h, H>,
    target: usize,
    text: &str,
    format: usize,
    rect: tequila_gdi::Rect,
    brush: usize,
) {
    let Some(hwnd) = target_hwnd(state, target) else {
        return;
    };
    let font = dwrite_font(state, format);
    let color = read_color(state, brush).unwrap_or(0xff00_0000);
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
                surface
                    .bitmap
                    .text_in(&font, rect.left, y, &line.text, &clip, color, None);
                y = y.saturating_add(font.height);
            }
            surface.last_presented_hash = None;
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
    let v: [f32; 4] =
        std::array::from_fn(|i| f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()));
    render_text(
        state,
        target,
        &text,
        format,
        tequila_gdi::Rect::new(
            v[0].floor() as i32,
            v[1].floor() as i32,
            v[2].ceil() as i32,
            v[3].ceil() as i32,
        ),
        brush,
    );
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
    let width = f32::from_le_bytes(raw[8..12].try_into().unwrap()).ceil() as i32;
    let height = f32::from_le_bytes(raw[12..16].try_into().unwrap()).ceil() as i32;
    let len = (u32::from_le_bytes(raw[16..20].try_into().unwrap()) as usize).min(2000);
    let x = f32::from_bits(point as u32).floor() as i32;
    let y = f32::from_bits((point >> 32) as u32).floor() as i32;
    let Some(bytes) = read_utf16(state, layout + 32, len) else {
        return;
    };
    let text = String::from_utf16_lossy(
        &bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>(),
    );
    render_text(
        state,
        target,
        &text,
        format,
        tequila_gdi::Rect::new(x, y, x.saturating_add(width), y.saturating_add(height)),
        brush,
    );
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
    let format = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize;
    let count = (u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize).min(2000);
    let indices = u64::from_le_bytes(raw[16..24].try_into().unwrap()) as usize;
    let advances = u64::from_le_bytes(raw[24..32].try_into().unwrap()) as usize;
    let offsets = u64::from_le_bytes(raw[32..40].try_into().unwrap()) as usize;
    if indices == 0 || format == 0 {
        return;
    }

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

    let font = dwrite_font(state, format);
    let color = read_color(state, brush).unwrap_or(0xff00_0000);
    let origin_x = f32::from_bits(baseline as u32);
    let origin_y = f32::from_bits((baseline >> 32) as u32);
    let mut x = origin_x;
    let y = origin_y - font.height as f32 * 0.8;
    let Some(hwnd) = target_hwnd(state, target) else {
        return;
    };
    if let Ok(mut surfaces) = state.surfaces.lock() {
        let Some(surface) = surfaces.get_mut(&hwnd) else {
            return;
        };
        let clip = surface.bitmap.bounds();
        for i in 0..count {
            let start = i * 2;
            let glyph = u16::from_le_bytes([glyph_bytes[start], glyph_bytes[start + 1]]);
            let ch = char::from_u32(glyph as u32).unwrap_or('?');
            let (advance, x_offset, y_offset) = if advances != 0 {
                let start = i * 4;
                let advance =
                    f32::from_le_bytes(advance_bytes[start..start + 4].try_into().unwrap());
                let (x_offset, y_offset) = if offsets != 0 {
                    let start = i * 8;
                    (
                        f32::from_le_bytes(offset_bytes[start..start + 4].try_into().unwrap()),
                        f32::from_le_bytes(offset_bytes[start + 4..start + 8].try_into().unwrap()),
                    )
                } else {
                    (0.0, 0.0)
                };
                (advance, x_offset, y_offset)
            } else {
                (font.advance as f32, 0.0, 0.0)
            };
            surface.bitmap.text_in(
                &font,
                (x + x_offset).round() as i32,
                (y - y_offset).round() as i32,
                &ch.to_string(),
                &clip,
                color,
                None,
            );
            x += advance;
        }
        surface.last_presented_hash = None;
    }
}

fn add_code_stub(code: &mut Vec<u8>, base: usize, bytes: Vec<u8>) -> usize {
    let address = base + CODE_OFFSET + code.len();
    code.extend(bytes);
    address
}

fn target_hwnd<'h, H: Host + Sync>(state: &ProcessState<'h, H>, object: usize) -> Option<u64> {
    let mut bytes = [0u8; 8];
    state.host.read(object.checked_add(8)?, &mut bytes).ok()?;
    Some(u64::from_le_bytes(bytes))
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

fn output_object_stub(arg_index: usize, object: usize, result: u32) -> Vec<u8> {
    let mut code = Vec::new();
    match arg_index {
        1 => code.extend_from_slice(&[0x48, 0x89, 0x02]), // [rdx] = rax
        2 => code.extend_from_slice(&[0x49, 0x89, 0x00]), // [r8] = rax
        3 => code.extend_from_slice(&[0x49, 0x89, 0x01]), // [r9] = rax
        index => {
            let displacement = 0x28 + (index - 4) * 8;
            code.extend_from_slice(&[0x4c, 0x8b, 0x54, 0x24, displacement as u8]); // r10 = [rsp+disp]
            code.extend_from_slice(&[0x49, 0x89, 0x02]); // [r10] = rax
        }
    }
    // The caller preloads RAX with the resource address for output methods.
    // Patch the prologue here so every method is self contained.
    let store = code;
    let mut result_code = vec![0x48, 0xb8];
    result_code.extend_from_slice(&(object as u64).to_le_bytes());
    result_code.extend(store);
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
