use std::sync::Arc;

use tequila_host::HostMemory;

use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const HEAP_CREATE: &str = "HEAP.CREATE";
pub const HEAP_DESTROY: &str = "HEAP.DESTROY";
pub const HEAP_PROCESS: &str = "HEAP.PROCESS";
pub const HEAP_ALLOCATE: &str = "HEAP.ALLOCATE";
pub const HEAP_FREE: &str = "HEAP.FREE";
pub const HEAP_REALLOCATE: &str = "HEAP.REALLOCATE";
pub const HEAP_SIZE: &str = "HEAP.SIZE";

const HEAP_ZERO_MEMORY: u32 = 0x08;
const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x10;
/// `HeapSize` failure value, `(SIZE_T)-1`.
const HEAP_SIZE_FAILED: u64 = u64::MAX;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: HostMemory + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HANDLE HeapCreate(DWORD flOptions, SIZE_T dwInitialSize, SIZE_T dwMaximumSize)
    let s = state.clone();
    registry.register(
        HEAP_CREATE,
        Evidence::Documented,
        DLLS,
        "HeapCreate",
        3,
        move |call| {
            let (initial, maximum) = (call.u64(1) as usize, call.u64(2) as usize);
            match s.heaps.create(initial, maximum) {
                Ok(heap) => call.set_return_u64(heap as u64),
                Err(e) => {
                    s.set_last_error(error_of_heap(&e));
                    call.set_return_u64(0);
                }
            }
        },
    );

    // BOOL HeapDestroy(HANDLE hHeap)
    let s = state.clone();
    registry.register(
        HEAP_DESTROY,
        Evidence::Documented,
        DLLS,
        "HeapDestroy",
        1,
        move |call| match s.heaps.destroy(call.u64(0) as usize) {
            Ok(()) => call.set_return_u64(1),
            Err(e) => {
                s.set_last_error(error_of_heap(&e));
                call.set_return_u64(0);
            }
        },
    );

    // HANDLE GetProcessHeap(void)
    let s = state.clone();
    registry.register(
        HEAP_PROCESS,
        Evidence::Documented,
        DLLS,
        "GetProcessHeap",
        0,
        move |call| match s.heaps.process_heap() {
            Ok(heap) => call.set_return_u64(heap as u64),
            Err(e) => {
                s.set_last_error(error_of_heap(&e));
                call.set_return_u64(0);
            }
        },
    );

    // LPVOID HeapAlloc(HANDLE hHeap, DWORD dwFlags, SIZE_T dwBytes)
    // Documented: on failure it does not set the last error.
    let s = state.clone();
    registry.register(
        HEAP_ALLOCATE,
        Evidence::Documented,
        DLLS,
        "HeapAlloc",
        3,
        move |call| {
            let (heap, flags, bytes) = (
                call.u64(0) as usize,
                call.u64(1) as u32,
                call.u64(2) as usize,
            );
            let zero = flags & HEAP_ZERO_MEMORY != 0;
            match s.heaps.alloc(heap, bytes, zero) {
                Ok(ptr) => call.set_return_u64(ptr as u64),
                Err(_) => call.set_return_u64(0),
            }
        },
    );

    // BOOL HeapFree(HANDLE hHeap, DWORD dwFlags, LPVOID lpMem)
    let s = state.clone();
    registry.register(
        HEAP_FREE,
        Evidence::Documented,
        DLLS,
        "HeapFree",
        3,
        move |call| {
            let (heap, ptr) = (call.u64(0) as usize, call.u64(2) as usize);
            if ptr == 0 {
                // The documentation calls freeing NULL undefined; real
                // Windows returns TRUE, which is what programs rely on.
                return call.set_return_u64(1);
            }
            match s.heaps.free(heap, ptr) {
                Ok(()) => call.set_return_u64(1),
                Err(e) => {
                    s.set_last_error(error_of_heap(&e));
                    call.set_return_u64(0);
                }
            }
        },
    );

    // LPVOID HeapReAlloc(HANDLE hHeap, DWORD dwFlags, LPVOID lpMem, SIZE_T dwBytes)
    // Documented: on failure the original block is left as it was.
    let s = state.clone();
    registry.register(
        HEAP_REALLOCATE,
        Evidence::Documented,
        DLLS,
        "HeapReAlloc",
        4,
        move |call| {
            let (heap, flags) = (call.u64(0) as usize, call.u64(1) as u32);
            let (ptr, bytes) = (call.u64(2) as usize, call.u64(3) as usize);
            let zero = flags & HEAP_ZERO_MEMORY != 0;
            let in_place = flags & HEAP_REALLOC_IN_PLACE_ONLY != 0;
            match s.heaps.realloc(heap, ptr, bytes, zero, in_place) {
                Ok(new) => call.set_return_u64(new as u64),
                Err(_) => call.set_return_u64(0),
            }
        },
    );

    // SIZE_T HeapSize(HANDLE hHeap, DWORD dwFlags, LPCVOID lpMem)
    let s = state.clone();
    registry.register(
        HEAP_SIZE,
        Evidence::Documented,
        DLLS,
        "HeapSize",
        3,
        move |call| match s.heaps.size(call.u64(0) as usize, call.u64(2) as usize) {
            Ok(size) => call.set_return_u64(size as u64),
            Err(_) => call.set_return_u64(HEAP_SIZE_FAILED),
        },
    );
}
