//! Basic COM apartment and activation behaviors.
//!
//! These keep applications which probe optional COM classes on their
//! documented failure path. Tequila does not register classes it cannot
//! provide.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["ole32.dll"];
const S_OK: u64 = 0;
const E_POINTER: u64 = 0x8000_4003;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
// RootsMagic probes this optional class to learn Windows network status.
const CLSID_NETWORK_LIST_MANAGER: [u8; 16] = [
    0x01, 0x0c, 0xb0, 0xdc, 0x0f, 0x57, 0x9b, 0x4a, 0x8d, 0x69, 0x19, 0x9f, 0xdb, 0xa5, 0x72, 0x3b,
];
const MAX_MULTI_QI: usize = 64;
static NEXT_GUID: AtomicU64 = AtomicU64::new(1);

fn allocate_network_list_manager<H: Host + Sync>(
    state: &ProcessState<'_, H>,
) -> Option<(usize, usize)> {
    let names = [
        "NlmQueryInterface",
        "NlmAddRef",
        "NlmRelease",
        "NlmNetworkMethod",
        "NlmGetNetwork",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
    ];
    let methods: Vec<u64> = names
        .iter()
        .map(|name| {
            state
                .symbols
                .lock()
                .expect("symbols mutex")
                .get(&("ole32.dll".to_string(), (*name).to_string()))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    if methods.contains(&0) {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    let manager = state.heaps.alloc(heap, 16, true).ok()?;
    let network = state.heaps.alloc(heap, 8, true).ok()?;
    let manager_vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let network_vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(manager_vtable, &table).is_err()
        || state.host.write(network_vtable, &table).is_err()
        || state
            .host
            .write(manager, &(manager_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(network, &(network_vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some((manager, network))
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (symbol, argc) in [
        ("NlmQueryInterface", 3),
        ("NlmAddRef", 1),
        ("NlmRelease", 1),
        ("NlmGetNetwork", 3),
        ("NlmNetworkMethod", 3),
    ] {
        let s = state.clone();
        registry.register(
            "COM.NETWORK.STUB",
            Evidence::Inferred,
            DLLS,
            symbol,
            argc,
            move |call| match symbol {
                "NlmQueryInterface" => {
                    let this = call.u64(0);
                    let out = call.u64(2) as usize;
                    if out == 0 || s.host.write(out, &this.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "NlmAddRef" | "NlmRelease" => call.set_return_u64(1),
                "NlmGetNetwork" => {
                    let this = call.u64(0) as usize;
                    let out = call.u64(2) as usize;
                    let mut network = [0u8; 8];
                    if out == 0
                        || s.host.read(this + 8, &mut network).is_err()
                        || s.host.write(out, &network).is_err()
                    {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                _ => call.set_return_u64(S_OK),
            },
        );
    }
    for (name, argc) in [
        ("CoInitialize", 1),
        ("CoInitializeEx", 2),
        ("OleInitialize", 1),
    ] {
        let check_reserved = name == "CoInitializeEx" || name == "OleInitialize";
        registry.register(
            "COM.APARTMENT.INIT",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            move |call| {
                if check_reserved && call.u64(0) != 0 {
                    call.set_return_u64(E_INVALIDARG);
                } else {
                    call.set_return_u64(S_OK);
                }
            },
        );
    }
    registry.register(
        "COM.APARTMENT.UNINIT",
        Evidence::Documented,
        DLLS,
        "CoUninitialize",
        0,
        |_| {},
    );
    for (name, argc) in [("RegisterDragDrop", 2), ("RevokeDragDrop", 1)] {
        registry.register(
            "COM.DRAGDROP.REGISTER",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            |call| call.set_return_u64(S_OK),
        );
    }

    for name in ["StringFromCLSID", "StringFromIID"] {
        let s = state.clone();
        registry.register(
            "COM.GUID.STRING",
            Evidence::Documented,
            DLLS,
            name,
            2,
            move |call| {
                let (guid_ptr, output_ptr) = (call.u64(0) as usize, call.u64(1) as usize);
                if guid_ptr == 0 || output_ptr == 0 {
                    return call.set_return_u64(E_POINTER);
                }
                let mut guid = [0u8; 16];
                if s.host.read(guid_ptr, &mut guid).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                let data1 = u32::from_le_bytes(guid[0..4].try_into().unwrap());
                let data2 = u16::from_le_bytes(guid[4..6].try_into().unwrap());
                let data3 = u16::from_le_bytes(guid[6..8].try_into().unwrap());
                let text = format!(
                    "{{{data1:08X}-{data2:04X}-{data3:04X}-{:02X}{:02X}-",
                    guid[8], guid[9]
                );
                let text = format!(
                    "{text}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                    guid[10], guid[11], guid[12], guid[13], guid[14], guid[15]
                );
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                wide.push(0);
                let Some(bytes) = wide.len().checked_mul(2) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let ptr = s
                    .heaps
                    .process_heap()
                    .ok()
                    .and_then(|heap| s.heaps.alloc(heap, bytes, false).ok())
                    .unwrap_or(0);
                if ptr == 0 {
                    return call.set_return_u64(E_OUTOFMEMORY);
                }
                let raw: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
                if s.host.write(ptr, &raw).is_err()
                    || s.host
                        .write(output_ptr, &(ptr as u64).to_le_bytes())
                        .is_err()
                {
                    if let Ok(heap) = s.heaps.process_heap() {
                        let _ = s.heaps.free(heap, ptr);
                    }
                    return call.set_return_u64(E_POINTER);
                }
                call.set_return_u64(S_OK);
            },
        );
    }

    // CoTaskMem is the allocator WebView2Loader uses for COM-owned
    // buffers. Tequila's guest heap provides the same process lifetime and
    // pointer ownership contract needed by this loader.
    let s = state.clone();
    registry.register(
        "COM.TASKMEM.ALLOCATE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemAlloc",
        1,
        move |call| {
            let size = (call.u64(0) as usize).max(1);
            let ptr = s
                .heaps
                .process_heap()
                .ok()
                .and_then(|heap| s.heaps.alloc(heap, size, false).ok());
            call.set_return_u64(ptr.unwrap_or(0) as u64);
        },
    );
    let s = state.clone();
    registry.register(
        "COM.TASKMEM.REALLOCATE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemRealloc",
        2,
        move |call| {
            let (ptr, size) = (call.u64(0) as usize, call.u64(1) as usize);
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(0);
            };
            if size == 0 {
                if ptr != 0 {
                    let _ = s.heaps.free(heap, ptr);
                }
                return call.set_return_u64(0);
            }
            let result = if ptr == 0 {
                s.heaps.alloc(heap, size, false)
            } else {
                s.heaps.realloc(heap, ptr, size, false, false)
            };
            call.set_return_u64(result.unwrap_or(0) as u64);
        },
    );

    let s = state.clone();
    registry.register(
        "COM.TASKMEM.FREE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemFree",
        1,
        move |call| {
            let ptr = call.u64(0) as usize;
            if ptr != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, ptr);
                }
            }
        },
    );
    let s = state.clone();
    registry.register(
        "COM.GUID.CREATE",
        Evidence::Documented,
        DLLS,
        "CoCreateGuid",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                return call.set_return_u64(E_POINTER);
            }
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            let sequence = NEXT_GUID.fetch_add(1, Ordering::Relaxed);
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&(time ^ sequence.rotate_left(21)).to_le_bytes());
            bytes[8..].copy_from_slice(&(time.rotate_left(17) ^ sequence).to_le_bytes());
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            if s.host.write(output, &bytes).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            call.set_return_u64(S_OK);
        },
    );

    let s = state.clone();
    registry.register(
        "COM.CLASS.ACTIVATE",
        Evidence::Documented,
        DLLS,
        "CoCreateInstance",
        5,
        move |call| {
            let output = call.u64(4) as usize;
            if output == 0 {
                return call.set_return_u64(E_POINTER);
            }
            let mut clsid = [0u8; 16];
            if s.host.read(call.u64(0) as usize, &mut clsid).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            if s.host.write(output, &0u64.to_le_bytes()).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            if clsid == CLSID_NETWORK_LIST_MANAGER {
                let Some((manager, network)) = allocate_network_list_manager(&s) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let _ = s.host.write(manager + 8, &(network as u64).to_le_bytes());
                if s.host
                    .write(output, &(manager as u64).to_le_bytes())
                    .is_err()
                {
                    return call.set_return_u64(E_POINTER);
                }
                return call.set_return_u64(S_OK);
            }
            call.set_return_u64(u64::from(REGDB_E_CLASSNOTREG));
        },
    );
    registry.register(
        "COM.APARTMENT.UNINIT",
        Evidence::Documented,
        DLLS,
        "OleUninitialize",
        0,
        |_| {},
    );

    let s = state.clone();
    registry.register(
        "COM.CLASS.ACTIVATE",
        Evidence::Documented,
        DLLS,
        "CoCreateInstanceEx",
        6,
        move |call| {
            let (count, multi_qi) = (call.u64(4) as usize, call.u64(5) as usize);
            if multi_qi == 0 {
                return call.set_return_u64(E_POINTER);
            }
            if count == 0 || count > MAX_MULTI_QI {
                return call.set_return_u64(E_INVALIDARG);
            }
            // MULTI_QI is { IID*, IUnknown*, HRESULT } with 8-byte alignment
            // on Win64. No interface is returned for an unregistered class.
            let Some(byte_count) = count.checked_mul(24) else {
                return call.set_return_u64(E_INVALIDARG);
            };
            let mut results = vec![0u8; byte_count];
            if s.host.read(multi_qi, &mut results).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            for i in 0..count {
                let base = i * 24;
                results[base + 8..base + 16].fill(0);
                results[base + 16..base + 20].copy_from_slice(&REGDB_E_CLASSNOTREG.to_le_bytes());
            }
            if s.host.write(multi_qi, &results).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            call.set_return_u64(u64::from(REGDB_E_CLASSNOTREG));
        },
    );

    for name in ["CoResumeClassObjects", "CoSuspendClassObjects"] {
        registry.register(
            "COM.CLASS.SUSPEND",
            Evidence::Documented,
            DLLS,
            name,
            0,
            |call| call.set_return_u64(S_OK),
        );
    }
    registry.register(
        "COM.SERVER.ADDREF",
        Evidence::Documented,
        DLLS,
        "CoAddRefServerProcess",
        0,
        |call| call.set_return_u64(1),
    );
    registry.register(
        "COM.SERVER.RELEASE",
        Evidence::Documented,
        DLLS,
        "CoReleaseServerProcess",
        0,
        |call| call.set_return_u64(0),
    );
}
