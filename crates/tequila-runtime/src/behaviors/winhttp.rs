//! WinHTTP session and request support used by RootsMagic's web features.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use tequila_host::Host;

use super::{
    guest::read_wide,
    state::ProcessState,
    web::{self, Response},
};
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["winhttp.dll"];
const SESSION: u64 = 0x7fff_ff00_0001;
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(0x7fff_ff00_1000);

#[derive(Default)]
struct Connection {
    host: String,
    port: u16,
}
#[derive(Default)]
struct Request {
    url: String,
    method: String,
    headers: Vec<String>,
    response: Option<Response>,
    cursor: usize,
}
#[derive(Default)]
struct Handles {
    connections: HashMap<u64, Connection>,
    requests: HashMap<u64, Request>,
}

fn handle() -> u64 {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let handles = Arc::new(Mutex::new(Handles::default()));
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
        |call| call.set_return_u64(0),
    );
    registry.register(
        "WINHTTP.OPTION.SET",
        Evidence::Inferred,
        DLLS,
        "WinHttpSetOption",
        4,
        |call| call.set_return_u64(1),
    );

    let s = state.clone();
    registry.register(
        "WINHTTP.PROXY.CURRENT_USER",
        Evidence::Inferred,
        DLLS,
        "WinHttpGetIEProxyConfigForCurrentUser",
        1,
        move |call| {
            let out = call.u64(0) as usize;
            if out == 0 {
                s.set_last_error(87);
                call.set_return_u64(0);
            } else {
                let _ = s.host.write(out, &[0; 32]);
                call.set_return_u64(1);
            }
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.CONNECT",
        Evidence::Inferred,
        DLLS,
        "WinHttpConnect",
        4,
        move |call| {
            let host = read_wide(s.host, call.u64(1) as usize, 2048).unwrap_or_default();
            let port = call.u64(2) as u16;
            let id = handle();
            if let Ok(mut h) = h.lock() {
                h.connections.insert(id, Connection { host, port });
            }
            call.set_return_u64(id);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.REQUEST.OPEN",
        Evidence::Inferred,
        DLLS,
        "WinHttpOpenRequest",
        7,
        move |call| {
            let connection = call.u64(0);
            let method =
                read_wide(s.host, call.u64(1) as usize, 64).unwrap_or_else(|_| "GET".into());
            let path = read_wide(s.host, call.u64(2) as usize, 8192).unwrap_or_else(|_| "/".into());
            let flags = call.u64(6) as u32;
            let (host, port) = h
                .lock()
                .ok()
                .and_then(|h| {
                    h.connections
                        .get(&connection)
                        .map(|c| (c.host.clone(), c.port))
                })
                .unwrap_or_default();
            let scheme = if flags & 0x0080_0000 != 0 || port == 443 {
                "https"
            } else {
                "http"
            };
            let authority =
                if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
                    host
                } else {
                    format!("{host}:{port}")
                };
            let id = handle();
            if let Ok(mut h) = h.lock() {
                h.requests.insert(
                    id,
                    Request {
                        url: format!("{scheme}://{authority}{path}"),
                        method,
                        ..Request::default()
                    },
                );
            }
            call.set_return_u64(id);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.REQUEST.HEADERS.ADD",
        Evidence::Inferred,
        DLLS,
        "WinHttpAddRequestHeaders",
        4,
        move |call| {
            let id = call.u64(0);
            let text = read_wide(s.host, call.u64(1) as usize, 32768).unwrap_or_default();
            if let Ok(mut h) = h.lock() {
                if let Some(r) = h.requests.get_mut(&id) {
                    r.headers.extend(
                        text.lines()
                            .filter(|l| !l.trim().is_empty())
                            .map(str::to_owned),
                    );
                }
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.REQUEST.SEND",
        Evidence::Inferred,
        DLLS,
        "WinHttpSendRequest",
        7,
        move |call| {
            let id = call.u64(0);
            let headers = read_wide(s.host, call.u64(1) as usize, 32768).unwrap_or_default();
            let mut body = vec![0; (call.u64(4) as usize).min(16 * 1024 * 1024)];
            if !body.is_empty() && s.host.read(call.u64(3) as usize, &mut body).is_err() {
                s.set_last_error(87);
                call.set_return_u64(0);
                return;
            }
            let (url, method, mut request_headers) = {
                let Ok(mut hs) = h.lock() else {
                    call.set_return_u64(0);
                    return;
                };
                let Some(r) = hs.requests.get_mut(&id) else {
                    s.set_last_error(6);
                    call.set_return_u64(0);
                    return;
                };
                (r.url.clone(), r.method.clone(), {
                    r.headers.extend(
                        headers
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .map(str::to_owned),
                    );
                    r.headers.clone()
                })
            };
            if !request_headers
                .iter()
                .any(|v| v.to_ascii_lowercase().starts_with("user-agent:"))
            {
                request_headers.push("User-Agent: RootsMagic/12".into());
            }
            let response = match web::request(&method, &url, &request_headers, &body) {
                Ok(r) => r,
                Err(_) => {
                    s.set_last_error(12029);
                    call.set_return_u64(0);
                    return;
                }
            };
            if let Ok(mut hs) = h.lock() {
                if let Some(r) = hs.requests.get_mut(&id) {
                    r.response = Some(response);
                    r.cursor = 0;
                }
            }
            call.set_return_u64(1);
        },
    );

    for (behavior, name, arity, result) in [
        ("WINHTTP.RESPONSE.RECEIVE", "WinHttpReceiveResponse", 2, 1),
        ("WINHTTP.TIMEOUT.SET", "WinHttpSetTimeouts", 5, 1),
    ] {
        registry.register(
            behavior,
            Evidence::Inferred,
            DLLS,
            name,
            arity,
            move |call| call.set_return_u64(result),
        );
    }

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.HEADERS.QUERY",
        Evidence::Inferred,
        DLLS,
        "WinHttpQueryHeaders",
        6,
        move |call| {
            let id = call.u64(0);
            let level = call.u64(1) as u32 & 0xffff;
            let buffer = call.u64(3) as usize;
            let size_ptr = call.u64(4) as usize;
            let response = h
                .lock()
                .ok()
                .and_then(|h| h.requests.get(&id).and_then(|r| r.response.clone()));
            let Some(response) = response else {
                s.set_last_error(12150);
                call.set_return_u64(0);
                return;
            };
            let value = match level {
                19 => Some(response.status.to_string()),
                22 => Some(format!("{}\r\n", response.raw_headers)),
                5 => response
                    .headers
                    .get("content-length")
                    .cloned()
                    .or_else(|| Some(response.body.len().to_string())),
                1 => response.headers.get("content-type").cloned(),
                _ => None,
            };
            let Some(value) = value else {
                s.set_last_error(12150);
                call.set_return_u64(0);
                return;
            };
            let mut bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
            bytes.extend_from_slice(&[0, 0]);
            let available = if size_ptr == 0 {
                0
            } else {
                let mut b = [0; 4];
                if s.host.read(size_ptr, &mut b).is_ok() {
                    u32::from_le_bytes(b) as usize
                } else {
                    0
                }
            };
            if size_ptr != 0 {
                let _ = s.host.write(size_ptr, &(bytes.len() as u32).to_le_bytes());
            }
            if buffer == 0 || available < bytes.len() {
                s.set_last_error(122);
                call.set_return_u64(0);
            } else {
                let _ = s.host.write(buffer, &bytes);
                call.set_return_u64(1);
            }
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.DATA.READ",
        Evidence::Inferred,
        DLLS,
        "WinHttpReadData",
        4,
        move |call| {
            let id = call.u64(0);
            let output = call.u64(1) as usize;
            let length = (call.u64(2) as usize).min(16 * 1024 * 1024);
            let read_ptr = call.u64(3) as usize;
            let mut read = 0usize;
            if let Ok(mut hs) = h.lock() {
                if let Some(r) = hs.requests.get_mut(&id) {
                    if let Some(response) = &r.response {
                        read = length.min(response.body.len().saturating_sub(r.cursor));
                        if read != 0 {
                            let _ = s
                                .host
                                .write(output, &response.body[r.cursor..r.cursor + read]);
                            r.cursor += read;
                        }
                    }
                }
            }
            if read_ptr != 0 {
                let _ = s.host.write(read_ptr, &(read as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WINHTTP.DATA.AVAILABLE",
        Evidence::Inferred,
        DLLS,
        "WinHttpQueryDataAvailable",
        2,
        move |call| {
            let id = call.u64(0);
            let out = call.u64(1) as usize;
            let available = h
                .lock()
                .ok()
                .and_then(|h| {
                    h.requests.get(&id).and_then(|r| {
                        r.response
                            .as_ref()
                            .map(|x| x.body.len().saturating_sub(r.cursor))
                    })
                })
                .unwrap_or(0);
            if out != 0 {
                let _ = s.host.write(out, &(available as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        },
    );

    registry.register(
        "WINHTTP.DATA.WRITE",
        Evidence::Inferred,
        DLLS,
        "WinHttpWriteData",
        4,
        |call| call.set_return_u64(1),
    );
    let h = handles;
    registry.register(
        "WINHTTP.HANDLE.CLOSE",
        Evidence::Inferred,
        DLLS,
        "WinHttpCloseHandle",
        1,
        move |call| {
            let id = call.u64(0);
            if let Ok(mut h) = h.lock() {
                h.requests.remove(&id);
                h.connections.remove(&id);
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "WINHTTP.PROXY.URL",
        Evidence::Inferred,
        DLLS,
        "WinHttpGetProxyForUrl",
        4,
        move |call| {
            let out = call.u64(3) as usize;
            if out == 0 {
                s.set_last_error(87);
                call.set_return_u64(0);
            } else {
                let mut info = [0u8; 24];
                info[..4].copy_from_slice(&1u32.to_le_bytes());
                let _ = s.host.write(out, &info);
                call.set_return_u64(1);
            }
        },
    );
}
