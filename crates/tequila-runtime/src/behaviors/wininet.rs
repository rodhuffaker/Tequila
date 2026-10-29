//! WinINet request support for guest applications' online content.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use tequila_abi::ImportCall;
use tequila_host::Host;

use super::{
    guest::read_wide,
    state::ProcessState,
    web::{self, Response},
};
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["wininet.dll"];
const SESSION: u64 = 0x7fff_ff10_0001;
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(0x7fff_ff10_1000);

#[derive(Default)]
struct Connection {
    host: String,
    port: u16,
    https: bool,
}
#[derive(Default)]
struct Request {
    url: String,
    method: String,
    headers: Vec<String>,
    response: Option<Response>,
    cursor: usize,
    pending_body: Vec<u8>,
}
#[derive(Default)]
struct Handles {
    connections: HashMap<u64, Connection>,
    requests: HashMap<u64, Request>,
}

fn handle() -> u64 {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

fn query<H: Host + Sync>(
    s: &ProcessState<'_, H>,
    response: &Response,
    level: u32,
    buffer: usize,
    size_ptr: usize,
    call: &mut ImportCall<'_>,
) {
    let value = match level & 0xffff {
        19 => Some(response.status.to_string()),
        21 | 22 => Some(format!("{}\r\n", response.raw_headers)),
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
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let handles = Arc::new(Mutex::new(Handles::default()));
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
        |call| {
            if std::env::var_os("TEQUILA_HTTP_TRACE").is_some() {
                eprintln!(
                    "WININET-SET-OPTION handle={:#x} option={} value_ptr={:#x} value_len={}",
                    call.u64(0),
                    call.u64(1),
                    call.u64(2),
                    call.u64(3)
                );
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.CONNECT",
        Evidence::Inferred,
        DLLS,
        "InternetConnectW",
        8,
        move |call| {
            let host = read_wide(s.host, call.u64(1) as usize, 2048).unwrap_or_default();
            let port = call.u64(2) as u16;
            let https = port == 443;
            let id = handle();
            if let Ok(mut h) = h.lock() {
                h.connections.insert(id, Connection { host, port, https });
            }
            call.set_return_u64(id);
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.OPEN",
        Evidence::Inferred,
        DLLS,
        "HttpOpenRequestW",
        8,
        move |call| {
            let id_conn = call.u64(0);
            let method =
                read_wide(s.host, call.u64(1) as usize, 64).unwrap_or_else(|_| "GET".into());
            let path = read_wide(s.host, call.u64(2) as usize, 8192).unwrap_or_else(|_| "/".into());
            let (host, port, https) = h
                .lock()
                .ok()
                .and_then(|h| {
                    h.connections
                        .get(&id_conn)
                        .map(|c| (c.host.clone(), c.port, c.https))
                })
                .unwrap_or_default();
            let scheme = if https { "https" } else { "http" };
            let authority = if (https && port == 443) || (!https && port == 80) {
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
        "WININET.REQUEST.URL.OPEN",
        Evidence::Inferred,
        DLLS,
        "InternetOpenUrlW",
        6,
        move |call| {
            let url = read_wide(s.host, call.u64(1) as usize, 16384).unwrap_or_default();
            let header_text = read_wide(s.host, call.u64(2) as usize, 32768).unwrap_or_default();
            let mut headers = header_text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !headers
                .iter()
                .any(|v| v.to_ascii_lowercase().starts_with("user-agent:"))
            {
                headers.push("User-Agent: RootsMagic/12".into());
            }
            let response = web::request("GET", &url, &headers, &[]);
            match response {
                Ok(response) => {
                    let id = handle();
                    if let Ok(mut h) = h.lock() {
                        h.requests.insert(
                            id,
                            Request {
                                url,
                                method: "GET".into(),
                                headers,
                                response: Some(response),
                                cursor: 0,
                                pending_body: Vec::new(),
                            },
                        );
                    }
                    call.set_return_u64(id);
                }
                Err(_) => {
                    s.set_last_error(12029);
                    call.set_return_u64(0);
                }
            }
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.SEND",
        Evidence::Inferred,
        DLLS,
        "HttpSendRequestW",
        5,
        move |call| {
            let id = call.u64(0);
            let text = read_wide(s.host, call.u64(1) as usize, 32768).unwrap_or_default();
            let mut body = vec![0; (call.u64(4) as usize).min(16 * 1024 * 1024)];
            if !body.is_empty() && s.host.read(call.u64(3) as usize, &mut body).is_err() {
                s.set_last_error(87);
                call.set_return_u64(0);
                return;
            }
            let Some((url, method, mut headers)) = h.lock().ok().and_then(|mut hs| {
                hs.requests.get_mut(&id).map(|r| {
                    r.headers.extend(
                        text.lines()
                            .filter(|l| !l.trim().is_empty())
                            .map(str::to_owned),
                    );
                    (r.url.clone(), r.method.clone(), r.headers.clone())
                })
            }) else {
                s.set_last_error(6);
                call.set_return_u64(0);
                return;
            };
            if !headers
                .iter()
                .any(|v| v.to_ascii_lowercase().starts_with("user-agent:"))
            {
                headers.push("User-Agent: RootsMagic/12".into());
            }
            match web::request(&method, &url, &headers, &body) {
                Ok(response) => {
                    if let Ok(mut hs) = h.lock() {
                        if let Some(r) = hs.requests.get_mut(&id) {
                            r.response = Some(response);
                            r.cursor = 0;
                        }
                    }
                    call.set_return_u64(1);
                }
                Err(_) => {
                    s.set_last_error(12029);
                    call.set_return_u64(0);
                }
            }
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.HEADERS.QUERY",
        Evidence::Inferred,
        DLLS,
        "HttpQueryInfoW",
        5,
        move |call| {
            let id = call.u64(0);
            let level = call.u64(1) as u32;
            let response = h
                .lock()
                .ok()
                .and_then(|h| h.requests.get(&id).and_then(|r| r.response.clone()));
            if let Some(response) = response {
                query(
                    &s,
                    &response,
                    level,
                    call.u64(2) as usize,
                    call.u64(3) as usize,
                    call,
                );
            } else {
                s.set_last_error(12150);
                call.set_return_u64(0);
            }
        },
    );

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.RESPONSE.READ",
        Evidence::Inferred,
        DLLS,
        "InternetReadFile",
        4,
        move |call| {
            let id = call.u64(0);
            let output = call.u64(1) as usize;
            let length = (call.u64(2) as usize).min(16 * 1024 * 1024);
            let read_ptr = call.u64(3) as usize;
            let mut count = 0usize;
            if let Ok(mut hs) = h.lock() {
                if let Some(r) = hs.requests.get_mut(&id) {
                    if let Some(response) = &r.response {
                        count = length.min(response.body.len().saturating_sub(r.cursor));
                        if count != 0 {
                            let _ = s
                                .host
                                .write(output, &response.body[r.cursor..r.cursor + count]);
                            r.cursor += count;
                        }
                    }
                }
            }
            if read_ptr != 0 {
                let _ = s.host.write(read_ptr, &(count as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.RESPONSE.AVAILABLE",
        Evidence::Inferred,
        DLLS,
        "InternetQueryDataAvailable",
        4,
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

    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.HEADERS.ADD",
        Evidence::Inferred,
        DLLS,
        "HttpAddRequestHeadersW",
        4,
        move |call| {
            let id = call.u64(0);
            let text = read_wide(s.host, call.u64(1) as usize, 32768).unwrap_or_default();
            if std::env::var_os("TEQUILA_HTTP_TRACE").is_some() {
                eprintln!("WININET-ADD-HEADERS id={id:#x} text={text:?}");
            }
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
    // HttpSendRequestExW/InternetWriteFile/HttpEndRequestW: the async/chunked
    // send path. InternetWriteFile stages the body in `pending_body` instead
    // of performing any I/O; HttpEndRequestW is where the real request
    // actually goes out, mirroring HttpSendRequestW's own body-then-send
    // shape but spread across three calls.
    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.SEND.EX",
        Evidence::Inferred,
        DLLS,
        "HttpSendRequestExW",
        5,
        move |call| {
            let id = call.u64(0);
            if std::env::var_os("TEQUILA_HTTP_TRACE").is_some() {
                eprintln!("WININET-SEND-REQUEST-EX id={id:#x}");
            }
            if let Ok(mut h) = h.lock() {
                if let Some(r) = h.requests.get_mut(&id) {
                    r.pending_body.clear();
                } else {
                    s.set_last_error(6);
                    call.set_return_u64(0);
                    return;
                }
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.WRITE",
        Evidence::Inferred,
        DLLS,
        "InternetWriteFile",
        4,
        move |call| {
            let id = call.u64(0);
            let input = call.u64(1) as usize;
            let length = (call.u64(2) as usize).min(16 * 1024 * 1024);
            let mut chunk = vec![0u8; length];
            let read_ok = length == 0 || s.host.read(input, &mut chunk).is_ok();
            if read_ok {
                if let Ok(mut h) = h.lock() {
                    if let Some(r) = h.requests.get_mut(&id) {
                        r.pending_body.extend_from_slice(&chunk);
                    }
                }
            }
            if std::env::var_os("TEQUILA_HTTP_TRACE").is_some() {
                eprintln!("WININET-WRITE id={id:#x} len={length} ok={read_ok}");
            }
            let written = call.u64(3) as usize;
            if written != 0 {
                let _ = s.host.write(
                    written,
                    &(if read_ok { length } else { 0 } as u32).to_le_bytes(),
                );
            }
            call.set_return_u64(u64::from(read_ok));
        },
    );
    let s = state.clone();
    let h = handles.clone();
    registry.register(
        "WININET.REQUEST.END",
        Evidence::Inferred,
        DLLS,
        "HttpEndRequestW",
        4,
        move |call| {
            let id = call.u64(0);
            let Some((url, method, mut headers, body)) = h.lock().ok().and_then(|hs| {
                hs.requests.get(&id).map(|r| {
                    (
                        r.url.clone(),
                        r.method.clone(),
                        r.headers.clone(),
                        r.pending_body.clone(),
                    )
                })
            }) else {
                s.set_last_error(6);
                call.set_return_u64(0);
                return;
            };
            if !headers
                .iter()
                .any(|v| v.to_ascii_lowercase().starts_with("user-agent:"))
            {
                headers.push("User-Agent: RootsMagic/12".into());
            }
            if std::env::var_os("TEQUILA_HTTP_TRACE").is_some() {
                eprintln!(
                    "WININET-END-REQUEST id={id:#x} method={method} url={url:?} headers={headers:?} body_len={}",
                    body.len()
                );
            }
            match web::request(&method, &url, &headers, &body) {
                Ok(response) => {
                    if let Ok(mut hs) = h.lock() {
                        if let Some(r) = hs.requests.get_mut(&id) {
                            r.response = Some(response);
                            r.cursor = 0;
                            r.pending_body.clear();
                        }
                    }
                    call.set_return_u64(1);
                }
                Err(_) => {
                    s.set_last_error(12029);
                    call.set_return_u64(0);
                }
            }
        },
    );
    let h = handles;
    registry.register(
        "WININET.HANDLE.CLOSE",
        Evidence::Inferred,
        DLLS,
        "InternetCloseHandle",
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
}
