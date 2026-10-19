//! Page backed file mapping handles used by optional native graphics modules.

use std::sync::Arc;

use tequila_host::{Host, Protection};
use tequila_objects::{Event, HandleAttributes};

use super::state::ProcessState;
use super::win32::*;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const MAX_MAPPING: usize = 256 * 1024 * 1024;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for name in ["CreateFileMappingA", "CreateFileMappingW"] {
        let s = state.clone();
        registry.register(
            "MEMORY.FILE.MAPPING.CREATE",
            Evidence::Documented,
            DLLS,
            name,
            6,
            move |call| {
                let size = ((call.u64(3) as u32 as u64) << 32) | (call.u64(4) as u32 as u64);
                if size == 0 || size as usize > MAX_MAPPING {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let object =
                    s.objects
                        .create(Arc::new(Event::new(s.dispatcher.clone(), false, false)));
                let handle = s.handles.insert(
                    object,
                    0x000F_001F,
                    HandleAttributes {
                        inherit: false,
                        protect_from_close: false,
                    },
                );
                s.file_mappings
                    .lock()
                    .expect("file mappings mutex")
                    .insert(handle, size as usize);
                call.set_return_u64(handle);
            },
        );
    }

    for (name, arity, base_arg) in [("MapViewOfFile", 5, None), ("MapViewOfFileEx", 6, Some(5))] {
        let s = state.clone();
        registry.register(
            "MEMORY.FILE.MAPPING.VIEW",
            Evidence::Documented,
            DLLS,
            name,
            arity,
            move |call| {
                let handle = call.u64(0);
                let offset = ((call.u64(2) as u32 as u64) << 32) | (call.u64(3) as u32 as u64);
                let requested = call.u64(4) as usize;
                let Some(&total) = s
                    .file_mappings
                    .lock()
                    .expect("file mappings mutex")
                    .get(&handle)
                else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                if offset as usize >= total {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let length = if requested == 0 {
                    total - offset as usize
                } else {
                    requested
                };
                let Some(allocation_size) = (offset as usize).checked_add(length) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                if length == 0 || allocation_size > MAX_MAPPING {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let requested_base = base_arg.map(|index| call.u64(index) as usize);
                let reservation = match s.space.reserve(requested_base, allocation_size) {
                    Ok(reservation) => reservation,
                    Err(_) => return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY),
                };
                if s.space
                    .commit(
                        reservation.base,
                        reservation.size,
                        Protection::READ_WRITE,
                        0,
                    )
                    .is_err()
                {
                    let _ = s.space.release(reservation.base);
                    return fail(&s, call, 0, ERROR_NOT_ENOUGH_MEMORY);
                }
                let view = reservation.base + offset as usize;
                s.mapped_views
                    .lock()
                    .expect("mapped views mutex")
                    .insert(view, (reservation.base, reservation.size));
                call.set_return_u64(view as u64);
            },
        );
    }

    let s = state.clone();
    registry.register(
        "MEMORY.FILE.MAPPING.UNVIEW",
        Evidence::Documented,
        DLLS,
        "UnmapViewOfFile",
        1,
        move |call| {
            let view = call.u64(0) as usize;
            let Some((base, _size)) = s
                .mapped_views
                .lock()
                .expect("mapped views mutex")
                .remove(&view)
            else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            match s.space.release(base) {
                Ok(()) => call.set_return_u64(1),
                Err(_) => fail(&s, call, 0, ERROR_INVALID_PARAMETER),
            }
        },
    );

    let s = state.clone();
    registry.register(
        "MEMORY.FILE.MAPPING.FLUSH",
        Evidence::Documented,
        DLLS,
        "FlushViewOfFile",
        2,
        move |call| {
            let view = call.u64(0) as usize;
            let valid = s
                .mapped_views
                .lock()
                .expect("mapped views mutex")
                .contains_key(&view);
            if valid {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
        },
    );
}

fn fail<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut tequila_abi::ImportCall,
    value: u64,
    error: u32,
) {
    state.set_last_error(error);
    call.set_return_u64(value);
}
