//! Minimal offline WinINet responses for startup connection checks.

use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["wininet.dll"];
const SESSION: u64 = 0x7fff_ff10_0001;
const CONNECTION: u64 = 0x7fff_ff10_0002;
const REQUEST: u64 = 0x7fff_ff10_0003;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "WININET.SESSION.OPEN",
        Evidence::Inferred,
        DLLS,
        "InternetOpenW",
        5,
        |call| call.set_return_u64(SESSION),
    );
    registry.register(
        "WININET.SESSION.OPTION",
        Evidence::Inferred,
        DLLS,
        "InternetSetOptionW",
        4,
        |call| call.set_return_u64(1),
    );
    registry.register(
        "WININET.CONNECT",
        Evidence::Inferred,
        DLLS,
        "InternetConnectW",
        8,
        |call| call.set_return_u64(CONNECTION),
    );
    registry.register(
        "WININET.REQUEST.OPEN",
        Evidence::Inferred,
        DLLS,
        "HttpOpenRequestW",
        8,
        |call| call.set_return_u64(REQUEST),
    );
    registry.register(
        "WININET.REQUEST.URL.OPEN",
        Evidence::Inferred,
        DLLS,
        "InternetOpenUrlW",
        6,
        |call| call.set_return_u64(REQUEST),
    );
    for (name, arity) in [
        ("HttpAddRequestHeadersW", 4),
        ("HttpSendRequestW", 5),
        ("HttpSendRequestExW", 5),
        ("HttpEndRequestW", 4),
        ("InternetCloseHandle", 1),
    ] {
        registry.register(
            "WININET.REQUEST.NOOP",
            Evidence::Inferred,
            DLLS,
            name,
            arity,
            |call| call.set_return_u64(1),
        );
    }

    let s = state.clone();
    registry.register(
        "WININET.REQUEST.WRITE",
        Evidence::Inferred,
        DLLS,
        "InternetWriteFile",
        4,
        move |call| {
            let written = call.u64(3) as usize;
            if written != 0 {
                let _ = s.host.write(written, &(call.u64(2) as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "WININET.HEADERS.QUERY",
        Evidence::Inferred,
        DLLS,
        "HttpQueryInfoW",
        5,
        move |call| {
            let size = call.u64(3) as usize;
            if size != 0 {
                let _ = s.host.write(size, &0u32.to_le_bytes());
            }
            s.set_last_error(12150); // ERROR_HTTP_HEADER_NOT_FOUND
            call.set_return_u64(0);
        },
    );
    for (name, arity, available_index) in [
        ("InternetReadFile", 4, 3),
        ("InternetQueryDataAvailable", 4, 1),
    ] {
        let s = state.clone();
        registry.register(
            "WININET.RESPONSE.EMPTY",
            Evidence::Inferred,
            DLLS,
            name,
            arity,
            move |call| {
                let output = call.u64(available_index) as usize;
                if output != 0 {
                    let _ = s.host.write(output, &0u32.to_le_bytes());
                }
                call.set_return_u64(1);
            },
        );
    }
}
