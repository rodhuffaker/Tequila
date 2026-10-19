//! A small guest COM surface that lets applications complete the Direct2D
//! and DirectWrite factory setup path. It currently provides no-op drawing.

use std::sync::Arc;

use tequila_host::{Host, Protection};
use tequila_memory::PAGE_SIZE;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DXGI_ERROR_UNSUPPORTED: u64 = 0x887A_0004;
const PAGE_COUNT: usize = 4;
const FACTORY_OBJECT: usize = 0x100;
const TARGET_OBJECT: usize = 0x120;
const RESOURCE_OBJECT: usize = 0x130;
const WRITE_FACTORY_OBJECT: usize = 0x140;
const FALLBACK_BUILDER_OBJECT: usize = 0x150;
const FONT_COLLECTION_OBJECT: usize = 0x160;
const FONT_FAMILY_OBJECT: usize = 0x170;
const FACTORY_VTABLE: usize = 0x200;
const TARGET_VTABLE: usize = 0x300;
const RESOURCE_VTABLE: usize = 0x500;
const WRITE_FACTORY_VTABLE: usize = 0x600;
const FALLBACK_BUILDER_VTABLE: usize = 0x700;
const FONT_COLLECTION_VTABLE: usize = 0x800;
const FONT_FAMILY_VTABLE: usize = 0x900;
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
        |call| call.set_return_u64(0),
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

    registry.register(
        "GRAPHICS.OPENGL.PROBE",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglGetCurrentContext",
        0,
        |call| call.set_return_u64(0),
    );
    registry.register(
        "GRAPHICS.OPENGL.PROBE",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglGetProcAddress",
        1,
        |call| call.set_return_u64(0),
    );
}

const D2D_FACTORY_IID: [u8; 16] = [
    0x47, 0x22, 0x15, 0x06, 0x50, 0x6f, 0x5a, 0x46, 0x92, 0x45, 0x11, 0x8b, 0xfd, 0x3b, 0x60, 0x07,
];

fn guest_objects<'h, H: Host + Sync>(state: &ProcessState<'h, H>) -> Option<GuestObjects> {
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
    state: &ProcessState<'h, H>,
    base: usize,
) -> Result<(), ()> {
    let factory = base + FACTORY_OBJECT;
    let target = base + TARGET_OBJECT;
    let resource = base + RESOURCE_OBJECT;
    let write_factory = base + WRITE_FACTORY_OBJECT;
    let fallback_builder = base + FALLBACK_BUILDER_OBJECT;
    let font_collection = base + FONT_COLLECTION_OBJECT;
    let font_family = base + FONT_FAMILY_OBJECT;
    let mut code = Vec::new();

    let mut add_stub = |bytes: Vec<u8>| {
        let address = base + CODE_OFFSET + code.len();
        code.extend(bytes);
        address
    };
    let no_op = add_stub(vec![0x31, 0xc0, 0xc3]); // xor eax,eax; ret
    let add_ref = add_stub(vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let qi_factory = add_stub(output_object_stub(2, factory, 0));
    let qi_target = add_stub(output_object_stub(2, target, 0));
    let qi_resource = add_stub(output_object_stub(2, resource, 0));
    let qi_write_factory = add_stub(output_object_stub(2, write_factory, 0));
    let qi_fallback_builder = add_stub(output_object_stub(2, fallback_builder, 0));
    let qi_font_collection = add_stub(output_object_stub(2, font_collection, 0));
    let qi_font_family = add_stub(output_object_stub(2, font_family, 0));
    let get_factory = add_stub(output_object_stub(1, factory, 0));
    let create_target = add_stub(output_object_stub(3, target, 0));
    let create_text_format = add_stub(output_object_stub(8, resource, 0));
    let create_text_layout = add_stub(output_object_stub(6, resource, 0));
    let create_gdi_text_layout = add_stub(output_object_stub(9, resource, 0));
    let get_font_family = add_stub(output_object_stub(2, font_family, 0));
    let get_font_collection = add_stub(output_object_stub(1, font_collection, 0));
    let get_font = add_stub(output_object_stub(2, resource, 0));
    let get_first_matching_font = add_stub(output_object_stub(4, resource, 0));
    let get_one = add_stub(vec![0xb8, 1, 0, 0, 0, 0xc3]);
    let get_dpi = add_stub(vec![
        0xc7, 0x02, 0x00, 0x00, 0xc0, 0x42, // mov dword ptr [rdx], 96.0f
        0x41, 0xc7, 0x00, 0x00, 0x00, 0xc0, 0x42, // mov dword ptr [r8], 96.0f
        0xc3,
    ]);
    let get_target_hwnd = add_stub(vec![0x48, 0x8b, 0x41, 0x08, 0xc3]);
    let get_pixel_size = add_stub(vec![
        0x48, 0xb8, 0x20, 0x03, 0x00, 0x00, 0x58, 0x02, 0x00, 0x00, 0xc3,
    ]); // 800 x 600
    let get_size = add_stub(vec![
        0x48, 0xb8, 0x00, 0x00, 0x48, 0x44, 0x00, 0x00, 0x16, 0x44, 0xc3,
    ]); // 800.0f x 600.0f
    let get_pixel_format = add_stub(vec![
        0x48, 0xb8, 0x57, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xc3,
    ]);
    let get_max_bitmap_size = add_stub(vec![0xb8, 0x00, 0x40, 0x00, 0x00, 0xc3]);
    let get_transform = add_stub(vec![
        0xc7, 0x02, 0x00, 0x00, 0x80, 0x3f, 0xc7, 0x42, 0x04, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x42,
        0x08, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x42, 0x0c, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x42, 0x10,
        0x00, 0x00, 0x80, 0x3f, 0xc7, 0x42, 0x14, 0x00, 0x00, 0x00, 0x00, 0xc3,
    ]);
    let get_zero_u32 = add_stub(vec![0x31, 0xc0, 0xc3]);
    let get_tags = add_stub(vec![
        0x48, 0x85, 0xd2, 0x74, 0x04, 0x48, 0x89, 0x02, 0x4d, 0x85, 0xc0, 0x74, 0x04, 0x49, 0x89,
        0x00, 0xc3,
    ]);
    let end_draw = add_stub(vec![0x31, 0xc0, 0xc3]); // S_OK
    let resize = add_stub(vec![0x31, 0xc0, 0xc3]); // S_OK
    let create_hwnd_target = add_stub(vec![
        0x48,
        0xb8, // mov rax, target
        (target as u64).to_le_bytes()[0],
        (target as u64).to_le_bytes()[1],
        (target as u64).to_le_bytes()[2],
        (target as u64).to_le_bytes()[3],
        (target as u64).to_le_bytes()[4],
        (target as u64).to_le_bytes()[5],
        (target as u64).to_le_bytes()[6],
        (target as u64).to_le_bytes()[7],
        0x4d,
        0x8b,
        0x10, // r10 = hwnd properties' hwnd
        0x4c,
        0x89,
        0x50,
        0x08, // [target+8] = hwnd
        0x49,
        0x89,
        0x01, // [r9] = target
        0x31,
        0xc0,
        0xc3,
    ]);

    let mut factory_vtable = vec![no_op; 23];
    factory_vtable[0] = qi_factory;
    factory_vtable[1] = add_ref;
    factory_vtable[2] = add_ref;
    factory_vtable[4] = get_dpi;
    // The app first asks for a window render target. The DC and DXGI paths
    // share the same window-backed software target until those paths exist.
    factory_vtable[14] = create_hwnd_target;
    factory_vtable[15] = create_target;
    factory_vtable[16] = create_target;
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
        target_vtable[slot] = add_stub(output_object_stub(out_index, resource, 0));
    }
    target_vtable[31] = get_transform;
    target_vtable[33] = get_zero_u32;
    target_vtable[35] = get_zero_u32;
    target_vtable[39] = get_tags;
    target_vtable[42] = get_tags;
    target_vtable[49] = end_draw;
    target_vtable[50] = get_pixel_format;
    target_vtable[52] = get_dpi;
    target_vtable[53] = get_size;
    target_vtable[54] = get_pixel_size;
    target_vtable[55] = get_max_bitmap_size;
    target_vtable[57] = get_target_hwnd;
    target_vtable[58] = get_zero_u32;
    target_vtable[59] = resize;
    put_vtable(state, base + TARGET_VTABLE, &target_vtable)?;

    let mut resource_vtable = vec![no_op; 24];
    resource_vtable[0] = qi_resource;
    resource_vtable[1] = add_ref;
    resource_vtable[2] = add_ref;
    resource_vtable[15] = create_text_format;
    resource_vtable[18] = create_text_layout;
    resource_vtable[19] = create_gdi_text_layout;
    put_vtable(state, base + RESOURCE_VTABLE, &resource_vtable)?;

    // IDWriteTextFormat and IDWriteTextLayout share a harmless IUnknown
    // object here; the software render target currently discards text draws.
    // IDWriteFactory2 extends the original factory through slot 28. Skia
    // uses slot 26 (CreateFontFallbackBuilder) during startup.
    let mut write_factory_vtable = vec![no_op; 32];
    write_factory_vtable[0] = qi_write_factory;
    write_factory_vtable[1] = add_ref;
    write_factory_vtable[2] = add_ref;
    write_factory_vtable[3] = add_stub(output_object_stub(1, 0, 0x8000_4001));
    write_factory_vtable[15] = create_text_format;
    write_factory_vtable[18] = create_text_layout;
    write_factory_vtable[19] = create_gdi_text_layout;
    let create_fallback_builder = add_stub(output_object_stub(1, fallback_builder, 0));
    write_factory_vtable[26] = create_fallback_builder;
    put_vtable(state, base + WRITE_FACTORY_VTABLE, &write_factory_vtable)?;

    let mut fallback_builder_vtable = vec![no_op; 8];
    fallback_builder_vtable[0] = qi_fallback_builder;
    fallback_builder_vtable[1] = add_ref;
    fallback_builder_vtable[2] = add_ref;
    fallback_builder_vtable[5] = add_stub(output_object_stub(1, resource, 0));
    put_vtable(
        state,
        base + FALLBACK_BUILDER_VTABLE,
        &fallback_builder_vtable,
    )?;

    let mut font_collection_vtable = vec![no_op; 8];
    font_collection_vtable[0] = qi_font_collection;
    font_collection_vtable[1] = add_ref;
    font_collection_vtable[2] = add_ref;
    font_collection_vtable[3] = get_one;
    font_collection_vtable[4] = get_font_family;
    put_vtable(
        state,
        base + FONT_COLLECTION_VTABLE,
        &font_collection_vtable,
    )?;

    let mut font_family_vtable = vec![no_op; 9];
    font_family_vtable[0] = qi_font_family;
    font_family_vtable[1] = add_ref;
    font_family_vtable[2] = add_ref;
    font_family_vtable[3] = get_font_collection;
    font_family_vtable[4] = get_one;
    font_family_vtable[5] = get_font;
    font_family_vtable[6] = add_stub(output_object_stub(1, resource, 0));
    font_family_vtable[7] = get_first_matching_font;
    put_vtable(state, base + FONT_FAMILY_VTABLE, &font_family_vtable)?;

    for (object, table) in [
        (factory, base + FACTORY_VTABLE),
        (target, base + TARGET_VTABLE),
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
