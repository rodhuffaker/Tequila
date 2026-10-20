//! Minimal WinHTTP session creation, used by a background startup check.

use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["winhttp.dll"];
const SESSION: u64 = 0x7fff_ff00_0001;
const CONNECTION: u64 = 0x7fff_ff00_0002;
const REQUEST: u64 = 0x7fff_ff00_0003;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "WINHTTP.SESSION.OPEN",
        Evidence::Inferred,
        DLLS,
        "WinHttpOpen",
        5,
        |call| call.set_return_u64(SESSION),
    );
    registry.register(
        "WINHTTP.CALLBACK.SET",
        Evidence::Inferred,
        DLLS,
        "WinHttpSetStatusCallback",
        4,
        |call| call.set_return_u64(0), // no previous callback
    );
    registry.register(
        "WINHTTP.OPTION.SET",
        Evidence::Inferred,
        DLLS,
        "WinHttpSetOption",
        4,
        |call| call.set_return_u64(1), // accept startup/session options
    );
    let s = state.clone();
    registry.register(
        "WINHTTP.PROXY.CURRENT_USER",
        Evidence::Inferred,
        DLLS,
        "WinHttpGetIEProxyConfigForCurrentUser",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                s.set_last_error(87);
                call.set_return_u64(0);
            } else {
                // WINHTTP_CURRENT_USER_IE_PROXY_CONFIG: no auto-detect,
                // auto-config URL, proxy or bypass list.
                let _ = s.host.write(output, &[0; 32]);
                call.set_return_u64(1);
            }
        },
    );
    for (behavior, name, arity, result) in [
        ("WINHTTP.CONNECT", "WinHttpConnect", 4, CONNECTION),
        ("WINHTTP.REQUEST.OPEN", "WinHttpOpenRequest", 7, REQUEST),
        ("WINHTTP.REQUEST.SEND", "WinHttpSendRequest", 7, 1),
        (
            "WINHTTP.REQUEST.HEADERS.ADD",
            "WinHttpAddRequestHeaders",
            4,
            1,
        ),
        ("WINHTTP.RESPONSE.RECEIVE", "WinHttpReceiveResponse", 2, 1),
        ("WINHTTP.TIMEOUT.SET", "WinHttpSetTimeouts", 5, 1),
        ("WINHTTP.HANDLE.CLOSE", "WinHttpCloseHandle", 1, 1),
    ] {
        registry.register(
            behavior,
            Evidence::Inferred,
            DLLS,
            name,
            arity,
            move |call| {
                call.set_return_u64(result);
            },
        );
    }
    let s = state.clone();
    registry.register(
        "WINHTTP.PROXY.URL",
        Evidence::Inferred,
        DLLS,
        "WinHttpGetProxyForUrl",
        4,
        move |call| {
            let output = call.u64(3) as usize;
            if output == 0 {
                s.set_last_error(87);
                call.set_return_u64(0);
            } else {
                // WINHTTP_PROXY_INFO: no proxy, no bypass list.
                let mut info = [0u8; 24];
                info[..4].copy_from_slice(&1u32.to_le_bytes()); // NO_PROXY
                let _ = s.host.write(output, &info);
                call.set_return_u64(1);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "WINHTTP.HEADERS.QUERY",
        Evidence::Inferred,
        DLLS,
        "WinHttpQueryHeaders",
        6,
        move |call| {
            let info_level = call.u64(1) as u32 & 0xffff;
            let buffer = call.u64(3) as usize;
            let size_ptr = call.u64(4) as usize;

            // The startup check asks for WINHTTP_QUERY_STATUS_CODE (19).
            // WinHttpQueryHeaders returns that value as a UTF-16 string and,
            // on its first call with no buffer, reports the required size.
            if info_level == 19 {
                let required = 8u32; // "200" plus the null terminator
                let available = if size_ptr == 0 {
                    0
                } else {
                    let mut bytes = [0; 4];
                    if s.host.read(size_ptr, &mut bytes).is_ok() {
                        u32::from_le_bytes(bytes)
                    } else {
                        0
                    }
                };
                if size_ptr != 0 {
                    let _ = s.host.write(size_ptr, &required.to_le_bytes());
                }
                if buffer == 0 || available < required {
                    s.set_last_error(122); // ERROR_INSUFFICIENT_BUFFER
                    call.set_return_u64(0);
                } else {
                    let _ = s.host.write(buffer, &[b'2', 0, b'0', 0, b'0', 0, 0, 0]);
                    call.set_return_u64(1);
                }
            } else {
                if size_ptr != 0 {
                    let _ = s.host.write(size_ptr, &0u32.to_le_bytes());
                }
                s.set_last_error(12150); // ERROR_WINHTTP_HEADER_NOT_FOUND
                call.set_return_u64(0);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "WINHTTP.DATA.READ",
        Evidence::Inferred,
        DLLS,
        "WinHttpReadData",
        4,
        move |call| {
            let bytes_read = call.u64(3) as usize;
            if bytes_read != 0 {
                let _ = s.host.write(bytes_read, &0u32.to_le_bytes());
            }
            call.set_return_u64(1); // successful end of the empty response
        },
    );
    let s = state.clone();
    registry.register(
        "WINHTTP.DATA.WRITE",
        Evidence::Inferred,
        DLLS,
        "WinHttpWriteData",
        4,
        move |call| {
            let written = call.u64(3) as usize;
            if written != 0 {
                let _ = s.host.write(written, &(call.u64(2) as u32).to_le_bytes());
            }
            call.set_return_u64(1); // accept request bytes; no host network is used
        },
    );
}
