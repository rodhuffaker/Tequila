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
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const MAX_MULTI_QI: usize = 64;
static NEXT_GUID: AtomicU64 = AtomicU64::new(1);

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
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
            if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                return call.set_return_u64(E_POINTER);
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
