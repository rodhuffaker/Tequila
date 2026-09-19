use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::HostMemory;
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

pub(super) fn register<'h, H: HostMemory + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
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
fn fail<H: HostMemory>(state: &ProcessState<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

fn virtual_alloc<H: HostMemory>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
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

fn virtual_free<H: HostMemory>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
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

fn virtual_protect<H: HostMemory>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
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
