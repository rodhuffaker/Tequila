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

            // The startup check reads both the status code and raw response
            // headers. The request stub represents an empty successful
            // response, so return consistent values for both queries.
            let value = match info_level {
                19 => Some("200"),
                22 => Some("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
                _ => None,
            };
            if let Some(value) = value {
                let mut encoded: Vec<u8> =
                    value.encode_utf16().flat_map(u16::to_le_bytes).collect();
                encoded.extend_from_slice(&[0, 0]);
                let required = encoded.len() as u32;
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
                    let _ = s.host.write(buffer, &encoded);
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
        "WINHTTP.DATA.AVAILABLE",
        Evidence::Inferred,
        DLLS,
        "WinHttpQueryDataAvailable",
        2,
        move |call| {
            let available = call.u64(1) as usize;
            if available != 0 {
                let _ = s.host.write(available, &0u32.to_le_bytes());
            }
            call.set_return_u64(1); // no further data; matches the empty response stub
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
