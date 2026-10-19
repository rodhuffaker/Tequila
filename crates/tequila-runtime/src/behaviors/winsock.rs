//! Minimal Winsock startup needed by applications that probe network state.

use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["ws2_32.dll", "wsock32.dll"];
const WSAEFAULT: u64 = 10014;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "WINSOCK.STARTUP",
        Evidence::Documented,
        DLLS,
        "WSAStartup",
        2,
        move |call| {
            let output = call.u64(1) as usize;
            if output == 0 {
                return call.set_return_u64(WSAEFAULT);
            }
            let mut data = [0u8; 408];
            data[0..2].copy_from_slice(&call.u64(0).to_le_bytes()[..2]);
            data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
            let description = b"Tequila Winsock compatibility layer";
            data[4..4 + description.len()].copy_from_slice(description);
            data[261..261 + 2].copy_from_slice(b"OK");
            if s.host.write(output, &data).is_err() {
                call.set_return_u64(WSAEFAULT);
            } else {
                call.set_return_u64(0);
            }
        },
    );
    for (behavior, name, argc) in [
        ("WINSOCK.CLEANUP", "WSACleanup", 0),
        ("WINSOCK.ERROR", "WSAGetLastError", 0),
    ] {
        registry.register(behavior, Evidence::Documented, DLLS, name, argc, |call| {
            call.set_return_u64(0);
        });
    }
}
