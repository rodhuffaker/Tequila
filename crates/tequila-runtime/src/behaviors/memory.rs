use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::{Host, Protection};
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
        "MEMORY.LOCAL.ALLOC",
        Evidence::Documented,
        DLLS,
        "LocalAlloc",
        2,
        move |call| {
            let size = call.u64(1) as usize;
            let pointer = s
                .heaps
                .process_heap()
                .ok()
                .and_then(|heap| s.heaps.alloc(heap, size, call.u64(0) & 0x40 != 0).ok())
                .unwrap_or(0);
            call.set_return_u64(pointer as u64);
        },
    );
    let s = state.clone();
    registry.register(
        "MEMORY.LOCAL.FREE",
        Evidence::Documented,
        DLLS,
        "LocalFree",
        1,
        move |call| {
            let pointer = call.u64(0) as usize;
            if pointer == 0 {
                return call.set_return_u64(0);
            }
            let freed = s
                .heaps
                .process_heap()
                .and_then(|heap| s.heaps.free(heap, pointer));
            call.set_return_u64(if freed.is_ok() { 0 } else { pointer as u64 });
        },
    );
    let s = state.clone();
    registry.register(
        "MEMORY.LOCAL.FREE",
        Evidence::Documented,
        DLLS,
        "GlobalFree",
        1,
        move |call| {
            let pointer = call.u64(0) as usize;
            if pointer == 0 {
                return call.set_return_u64(0);
            }
            let freed = s
                .heaps
                .process_heap()
                .and_then(|heap| s.heaps.free(heap, pointer));
            call.set_return_u64(if freed.is_ok() { 0 } else { pointer as u64 });
        },
    );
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

fn page_protection_of(protection: Protection) -> u32 {
    match (protection.read, protection.write, protection.execute) {
        (false, false, false) => PAGE_NOACCESS,
        (true, false, false) => PAGE_READONLY,
        (true, true, false) => PAGE_READWRITE,
        (false, false, true) => PAGE_EXECUTE,
        (true, false, true) => PAGE_EXECUTE_READ,
        (true, true, true) => PAGE_EXECUTE_READWRITE,
        // This permission set has no Windows PAGE_* representation.
        (false, true, _) => PAGE_NOACCESS,
    }
}

fn protect_image_pages<H: Host>(
    state: &ProcessState<'_, H>,
    address: usize,
    size: usize,
    protection: Protection,
) -> Option<u32> {
    let end = address.checked_add(size).filter(|_| size != 0)?;
    let start = address & !(PAGE_SIZE - 1);
    let end = end.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    let mut modules = state.modules.lock().expect("modules mutex");
    let module = modules.iter_mut().find(|module| {
        let base = module.base as usize;
        start >= base && end <= base.saturating_add(module.size)
    })?;
    let offset = start.checked_sub(module.base as usize)?;
    let offset_end = end.checked_sub(module.base as usize)?;
    let section = module.sections.iter_mut().find(|section| {
        let section_start = section.rva as usize & !(PAGE_SIZE - 1);
        let section_end =
            (section.rva as usize + section.size as usize).next_multiple_of(PAGE_SIZE);
        offset >= section_start && offset_end <= section_end
    })?;
    // A section that is currently executable is code that may be running
    // right now (this very call, for the main image): a real host
    // `mprotect` stripping its PAGE_EXECUTE would fault on the next
    // instruction fetch from it. Only a DLL's non-code sections (.data,
    // .rdata, …), legitimately rewritten during its own DllMain, take the
    // real host protect below; anything else matches VirtualFree's
    // documented refusal of memory the caller does not own.
    if section.protection.execute {
        return None;
    }
    let old = page_protection_of(section.protection);
    state.host.protect(start, end - start, protection).ok()?;
    section.protection = protection;
    Some(old)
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

    let old_protection = match state.space.protect(address, size, protection, page) {
        Ok(old) => Ok(old),
        Err(space_error) => {
            // Image pages are owned by MappedImage rather than VirtualSpace.
            // Module metadata also covers DLLs during DllMain, before the
            // dynamic loader publishes their MappedImage owners.
            match protect_image_pages(state, address, size, protection) {
                Some(old) => Ok(old),
                None => Err(error_of_space(&space_error)),
            }
        }
    };

    match old_protection {
        Ok(old) => {
            // Cannot fail: probed above.
            let _ = state.host.write(old_out, &old.to_le_bytes());
            call.set_return_u64(1);
        }
        Err(code) => fail(state, call, code),
    }
}
