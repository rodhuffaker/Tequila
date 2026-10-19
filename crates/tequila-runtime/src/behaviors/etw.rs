//! Event Tracing for Windows provider calls.
//!
//! Tequila does not expose an ETW session to guest processes. Provider
//! registration therefore succeeds with an opaque process-local handle,
//! event writes succeed without recording data, and provider enabled checks
//! report that no session is listening. This lets optional diagnostics stay
//! optional, as they are on Windows.

use std::sync::atomic::{AtomicU64, Ordering};

use tequila_host::Host;

use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::registry::Registry;

const DLLS: &[&str] = &["advapi32.dll", "kernel32.dll", "kernelbase.dll"];
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_NOACCESS: u64 = 998;
static NEXT_REGISTRATION: AtomicU64 = AtomicU64::new(1);

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &std::sync::Arc<ProcessState<'h, H>>,
) {
    // ULONG EventRegister(LPCGUID, PENABLECALLBACK, PVOID, PREGHANDLE).
    let s = state.clone();
    registry.register(
        "ETW.PROVIDER.REGISTER",
        Evidence::Documented,
        DLLS,
        "EventRegister",
        4,
        move |call| {
            let (provider, output) = (call.u64(0) as usize, call.u64(3) as usize);
            if provider == 0 || output == 0 {
                return call.set_return_u64(ERROR_INVALID_PARAMETER);
            }
            let mut guid = [0u8; 16];
            if s.host.read(provider, &mut guid).is_err() {
                return call.set_return_u64(ERROR_NOACCESS);
            }
            let handle = NEXT_REGISTRATION.fetch_add(1, Ordering::Relaxed).max(1);
            if s.host.write(output, &handle.to_le_bytes()).is_err() {
                return call.set_return_u64(ERROR_NOACCESS);
            }
            call.set_return_u64(0);
        },
    );

    // ULONG EventUnregister(REGHANDLE).
    registry.register(
        "ETW.PROVIDER.UNREGISTER",
        Evidence::Documented,
        DLLS,
        "EventUnregister",
        1,
        |call| call.set_return_u64(0),
    );

    // ETW writes are successful no-ops because Tequila has no active ETW
    // session. Keep the exact ABI arity for each API.
    for (function, argc) in [
        ("EventWrite", 4),
        ("EventWriteTransfer", 6),
        ("EventWriteEx", 8),
        ("EventWriteString", 4),
        ("EventSetInformation", 4),
    ] {
        registry.register(
            "ETW.EVENT.WRITE",
            Evidence::Documented,
            DLLS,
            function,
            argc,
            |call| call.set_return_u64(0),
        );
    }

    // No provider can be enabled without an ETW session.
    for (function, argc) in [("EventProviderEnabled", 3), ("EventEnabled", 2)] {
        registry.register(
            "ETW.PROVIDER.ENABLED",
            Evidence::Documented,
            DLLS,
            function,
            argc,
            |call| call.set_return_u64(0),
        );
    }
}
