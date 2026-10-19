use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::Host;
use tequila_memory::{SpaceError, PAGE_SIZE};

use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const MEMORY_ALLOCATE: &str = "MEMORY.ALLOCATE";
pub const MEMORY_FREE: &str = "MEMORY.FREE";
pub const MEMORY_PROTECT: &str = "MEMORY.PROTECT";

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
/// Accepted, and ignored: placement hints do not change correctness.
const MEM_TOP_DOWN: u32 = 0x10_0000;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "MEMORY.HEAP.QUERY",
        Evidence::Documented,
        DLLS,
        "HeapQueryInformation",
        5,
        move |call| {
            let class = call.u64(1) as u32;
            let output = call.u64(2) as usize;
            let size = call.u64(3) as usize;
            let needed: u32 = 4;
            if class != 0 {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            }
            if call.u64(4) != 0 {
                let _ = s.host.write(call.u64(4) as usize, &needed.to_le_bytes());
            }
            if output == 0 || size < 4 {
                s.set_last_error(122);
                return call.set_return_u64(0);
            }
            if s.host.write(output, &0u32.to_le_bytes()).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                s.set_last_error(0);
                call.set_return_u64(1);
            }
        },
    );
    for name in ["EncodePointer", "DecodePointer"] {
        registry.register(
            "MEMORY.POINTER.ENCODE",
            Evidence::Documented,
            &["kernel32.dll", "kernelbase.dll"],
            name,
            1,
            |call| call.set_return_u64(call.u64(0)),
        );
    }
    registry.register(
        "MEMORY.DEBUGGER.QUERY",
        Evidence::Documented,
        DLLS,
        "IsDebuggerPresent",
        0,
        |call| call.set_return_u64(0),
    );
    registry.register(
        "MEMORY.PROCESSOR.FEATURE",
        Evidence::Documented,
        DLLS,
        "IsProcessorFeaturePresent",
        1,
        |call| {
            call.set_return_u64(u64::from(matches!(
                call.u64(0) as u32,
                6 | 10 | 12 | 13 | 14 | 17 | 39 | 40
            )))
        },
    );
    let s = state.clone();
    registry.register(
        "MEMORY.DEBUGGER.QUERY",
        Evidence::Documented,
        DLLS,
        "CheckRemoteDebuggerPresent",
        2,
        move |call| {
            if call.u64(1) == 0
                || s.host
                    .write(call.u64(1) as usize, &0u32.to_le_bytes())
                    .is_err()
            {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                call.set_return_u64(1);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "MEMORY.SLIST.INIT",
        Evidence::Documented,
        DLLS,
        "InitializeSListHead",
        1,
        move |call| {
            if s.host.write(call.u64(0) as usize, &[0; 16]).is_err() {
                s.set_last_error(ERROR_NOACCESS);
            }
        },
    );
    for (name, push_pop) in [
        ("InterlockedFlushSList", 0u8),
        ("InterlockedPopEntrySList", 1),
    ] {
        let s = state.clone();
        registry.register(
            "MEMORY.SLIST.REMOVE",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let header = call.u64(0) as usize;
                let mut raw = [0u8; 16];
                if s.host.read(header, &mut raw).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                let first = u64::from_le_bytes(raw[0..8].try_into().expect("header pointer"));
                if first == 0 {
                    return call.set_return_u64(0);
                }
                let next = if push_pop == 0 {
                    0
                } else {
                    let mut next = [0u8; 8];
                    if s.host.read(first as usize, &mut next).is_err() {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                    u64::from_le_bytes(next)
                };
                raw[0..8].copy_from_slice(&next.to_le_bytes());
                let depth = u16::from_le_bytes([raw[8], raw[9]]).saturating_sub(1);
                raw[8..10].copy_from_slice(&depth.to_le_bytes());
                if s.host.write(header, &raw).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(first);
                }
            },
        );
    }
    let s = state.clone();
    registry.register(
        "MEMORY.SLIST.PUSH",
        Evidence::Documented,
        DLLS,
        "InterlockedPushEntrySList",
        2,
        move |call| {
            let (header, entry) = (call.u64(0) as usize, call.u64(1) as usize);
            let mut raw = [0u8; 16];
            if s.host.read(header, &mut raw).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            let first = u64::from_le_bytes(raw[0..8].try_into().expect("header pointer"));
            if s.host.write(entry, &first.to_le_bytes()).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            raw[0..8].copy_from_slice(&(entry as u64).to_le_bytes());
            let depth = u16::from_le_bytes([raw[8], raw[9]]).saturating_add(1);
            raw[8..10].copy_from_slice(&depth.to_le_bytes());
            if s.host.write(header, &raw).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                call.set_return_u64(first);
            }
        },
    );

    // LPVOID VirtualAlloc(LPVOID lpAddress, SIZE_T dwSize,
    //                     DWORD flAllocationType, DWORD flProtect)
    let s = state.clone();
    registry.register(
        MEMORY_ALLOCATE,
        Evidence::Documented,
        DLLS,
        "VirtualAlloc",
        4,
        move |call| virtual_alloc(&s, call),
    );
    // BOOL VirtualFree(LPVOID lpAddress, SIZE_T dwSize, DWORD dwFreeType)
    let s = state.clone();
    registry.register(
        MEMORY_FREE,
        Evidence::Documented,
        DLLS,
        "VirtualFree",
        3,
        move |call| virtual_free(&s, call),
    );
    // BOOL VirtualProtect(LPVOID lpAddress, SIZE_T dwSize,
    //                     DWORD flNewProtect, PDWORD lpflOldProtect)
    let s = state.clone();
    registry.register(
        MEMORY_PROTECT,
        Evidence::Documented,
        DLLS,
        "VirtualProtect",
        4,
        move |call| virtual_protect(&s, call),
    );
}

/// Fails the call: sets the last error and returns NULL / FALSE.
fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

fn virtual_alloc<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let address = call.u64(0) as usize;
    let size = call.u64(1) as usize;
    let kind = call.u64(2) as u32;
    let page = call.u64(3) as u32;

    let reserve = kind & MEM_RESERVE != 0;
    let commit = kind & MEM_COMMIT != 0;
    let unsupported = kind & !(MEM_RESERVE | MEM_COMMIT | MEM_TOP_DOWN) != 0;
    let Some(protection) = protection_of(page) else {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    };
    if unsupported || !(reserve || commit) {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    }

    let result: Result<usize, SpaceError> = (|| {
        let base = if reserve || address == 0 {
            // MEM_COMMIT alone with no address allocates fresh space too.
            state
                .space
                .reserve((address != 0).then_some(address), size)?
                .base
        } else {
            address & !(PAGE_SIZE - 1)
        };
        if commit {
            let at = if address != 0 { address } else { base };
            state.space.commit(at, size, protection, page)?;
        }
        Ok(base)
    })();

    match result {
        Ok(base) => call.set_return_u64(base as u64),
        Err(e) => fail(state, call, error_of_space(&e)),
    }
}

fn virtual_free<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let address = call.u64(0) as usize;
    let size = call.u64(1) as usize;
    let kind = call.u64(2) as u32;

    let result: Result<(), SpaceError> = match kind {
        MEM_RELEASE => {
            if size != 0 {
                Err(SpaceError::InvalidParameter)
            } else {
                state.space.release(address)
            }
        }
        MEM_DECOMMIT => {
            if size == 0 {
                // Size zero at a reservation's base means all of it.
                match state.space.reservation_at(address) {
                    Some(r) if r.base == address => state.space.decommit(r.base, r.size),
                    Some(_) => Err(SpaceError::InvalidParameter),
                    None => Err(SpaceError::InvalidAddress),
                }
            } else {
                state.space.decommit(address, size)
            }
        }
        _ => Err(SpaceError::InvalidParameter),
    };

    match result {
        Ok(()) => call.set_return_u64(1),
        Err(e) => fail(state, call, error_of_space(&e)),
    }
}

fn virtual_protect<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let address = call.u64(0) as usize;
    let size = call.u64(1) as usize;
    let page = call.u64(2) as u32;
    let old_out = call.u64(3) as usize;

    let Some(protection) = protection_of(page) else {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    };
    // The old-protection output must be writable, and is checked before
    // anything changes, so a bad pointer leaves the memory as it was.
    let mut probe = [0u8; 4];
    if old_out == 0
        || state.host.read(old_out, &mut probe).is_err()
        || state.host.write(old_out, &probe).is_err()
    {
        return fail(state, call, ERROR_NOACCESS);
    }

    match state.space.protect(address, size, protection, page) {
        Ok(old) => {
            // Cannot fail: probed above.
            let _ = state.host.write(old_out, &old.to_le_bytes());
            call.set_return_u64(1);
        }
        Err(e) => fail(state, call, error_of_space(&e)),
    }
}
