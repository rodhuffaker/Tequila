//! Winsock startup plus a real, client-side TCP socket bridge.
//!
//! RootsMagic's FamilySearch integration opens raw `ws2_32` sockets and runs
//! its own TLS over them, so the bytes crossing `send`/`recv` are already
//! encrypted by the guest -- Tequila only has to move them faithfully to and
//! from a real host TCP connection and the guest's transport security works
//! transparently. The sockets are driven with blocking `std::net` underneath;
//! `ioctlsocket(FIONBIO)` is accepted but the socket stays blocking, and
//! `select` reports the requested descriptors ready, so a guest that sets
//! non-blocking mode and polls with `select` still makes forward progress
//! (its subsequent blocking `recv`/`send` simply wait for the data). This is
//! sufficient for the request/response auth and sync flow; it is not a full
//! overlapped/async Winsock.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tequila_host::Host;

use super::guest::{read_ansi, read_wide};
use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["ws2_32.dll", "wsock32.dll"];

// Winsock error codes (winerror.h / winsock2.h).
const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSAENOTSOCK: u32 = 10038;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAECONNREFUSED: u32 = 10061;
const WSAHOST_NOT_FOUND: u32 = 11001;

const INVALID_SOCKET: u64 = u64::MAX; // (SOCKET)(~0) on Win64 (UINT_PTR).
const SOCKET_ERROR: u64 = u32::MAX as u64; // (int)-1.

const AF_INET: u64 = 2;
const AF_INET6: u64 = 23;
const SOCK_STREAM: u64 = 1;

enum Sock {
    /// `socket()` returned the handle but it is not connected yet.
    Created,
    /// A `bind()` + `listen()` server socket (e.g. a localhost OAuth redirect
    /// catcher). `std`'s `TcpListener` is already listening once bound.
    Listener(TcpListener),
    /// A connected stream. Cloned (not moved out) for each blocking I/O so
    /// the lock is never held across a network wait.
    Stream(TcpStream),
}

#[derive(Default)]
struct Sockets {
    next: u64,
    table: HashMap<u64, Sock>,
    last_error: u32,
}

impl Sockets {
    fn allocate(&mut self) -> u64 {
        // Start above the small integers Windows itself tends to hand out and
        // step by 4 so a handle is never 0 or `INVALID_SOCKET`.
        if self.next == 0 {
            self.next = 0x40;
        }
        let handle = self.next;
        self.next = self.next.wrapping_add(4);
        self.table.insert(handle, Sock::Created);
        handle
    }
}

type Shared = Arc<Mutex<Sockets>>;

fn set_error(shared: &Shared, code: u32) {
    if let Ok(mut s) = shared.lock() {
        s.last_error = code;
    }
}

/// A connected stream handle cloned out of the table, or `None` with the WSA
/// error already set if the handle is unknown or not yet connected.
fn stream_clone(shared: &Shared, handle: u64) -> Option<TcpStream> {
    let guard = shared.lock().ok()?;
    match guard.table.get(&handle) {
        Some(Sock::Stream(stream)) => stream.try_clone().ok(),
        _ => None,
    }
}

/// Bytes currently readable on a connected stream, for `ioctlsocket(FIONREAD)`
/// / `WSAIoctl`. Peeks without consuming: the stream is briefly switched to
/// non-blocking so the peek returns immediately with whatever TCP has
/// buffered (0 if nothing is waiting yet), then restored to blocking. The fd
/// is shared with the clone, so restoring here restores the guest's handle
/// too; this is safe because the guest drives recv/ioctl serially on one
/// thread.
fn available_bytes(shared: &Shared, handle: u64) -> Option<u32> {
    let stream = stream_clone(shared, handle)?;
    stream.set_nonblocking(true).ok()?;
    let mut buf = [0u8; 65536];
    let available = match stream.peek(&mut buf) {
        Ok(n) => n as u32,
        Err(_) => 0, // WouldBlock (nothing yet) or a real error -> report 0.
    };
    let _ = stream.set_nonblocking(false);
    Some(available)
}

/// The local address of a connected stream or a bound listener.
fn local_addr(shared: &Shared, handle: u64) -> Option<SocketAddr> {
    let guard = shared.lock().ok()?;
    match guard.table.get(&handle) {
        Some(Sock::Stream(stream)) => stream.local_addr().ok(),
        Some(Sock::Listener(listener)) => listener.local_addr().ok(),
        _ => None,
    }
}

/// Reads a `sockaddr` (IPv4 or IPv6) from guest memory into a `SocketAddr`.
fn read_sockaddr<H: Host>(host: &H, ptr: usize, len: usize) -> Option<SocketAddr> {
    if ptr == 0 || len < 8 {
        return None;
    }
    let mut family = [0u8; 2];
    host.read(ptr, &mut family).ok()?;
    match u16::from_le_bytes(family) as u64 {
        AF_INET => {
            let mut buf = [0u8; 16];
            host.read(ptr, &mut buf).ok()?;
            let port = u16::from_be_bytes([buf[2], buf[3]]);
            let ip = Ipv4Addr::new(buf[4], buf[5], buf[6], buf[7]);
            Some(SocketAddr::from((ip, port)))
        }
        AF_INET6 if len >= 28 => {
            let mut buf = [0u8; 28];
            host.read(ptr, &mut buf).ok()?;
            let port = u16::from_be_bytes([buf[2], buf[3]]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&buf[8..24]);
            Some(SocketAddr::from((Ipv6Addr::from(octets), port)))
        }
        _ => None,
    }
}

/// Serializes a `SocketAddr` into a Windows `sockaddr_in`/`sockaddr_in6`.
fn sockaddr_bytes(addr: &SocketAddr) -> Vec<u8> {
    match addr {
        SocketAddr::V4(v4) => {
            let mut bytes = vec![0u8; 16];
            bytes[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
            bytes[2..4].copy_from_slice(&v4.port().to_be_bytes());
            bytes[4..8].copy_from_slice(&v4.ip().octets());
            bytes
        }
        SocketAddr::V6(v6) => {
            let mut bytes = vec![0u8; 28];
            bytes[0..2].copy_from_slice(&(AF_INET6 as u16).to_le_bytes());
            bytes[2..4].copy_from_slice(&v6.port().to_be_bytes());
            bytes[8..24].copy_from_slice(&v6.ip().octets());
            bytes
        }
    }
}

/// Reads a Windows `fd_set` (`{ u32 fd_count; SOCKET fd_array[]; }`, the
/// array 8-byte aligned so it begins at offset 8 on Win64).
fn read_fd_set<H: Host>(host: &H, ptr: usize) -> Vec<u64> {
    if ptr == 0 {
        return Vec::new();
    }
    let mut count = [0u8; 4];
    if host.read(ptr, &mut count).is_err() {
        return Vec::new();
    }
    let count = u32::from_le_bytes(count).min(1024) as usize;
    let mut sockets = Vec::with_capacity(count);
    for i in 0..count {
        let mut handle = [0u8; 8];
        if host.read(ptr + 8 + i * 8, &mut handle).is_err() {
            break;
        }
        sockets.push(u64::from_le_bytes(handle));
    }
    sockets
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let sockets: Shared = Arc::new(Mutex::new(Sockets::default()));

    // Diagnostic trace of the socket operations (`TEQUILA_WINSOCK_TRACE`),
    // read once at registration since the environment is fixed at startup.
    // Copied (bool) into each closure so it stays silent and cost-free on a
    // normal run.
    let trace = std::env::var_os("TEQUILA_WINSOCK_TRACE").is_some()
        || state.env_get("TEQUILA_WINSOCK_TRACE").is_some_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "off"
            )
        });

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
                return call.set_return_u64(u64::from(WSAEFAULT));
            }
            let mut data = [0u8; 408];
            data[0..2].copy_from_slice(&call.u64(0).to_le_bytes()[..2]);
            data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
            let description = b"Tequila Winsock compatibility layer";
            data[4..4 + description.len()].copy_from_slice(description);
            data[261..261 + 2].copy_from_slice(b"OK");
            if s.host.write(output, &data).is_err() {
                call.set_return_u64(u64::from(WSAEFAULT));
            } else {
                call.set_return_u64(0);
            }
        },
    );

    registry.register(
        "WINSOCK.CLEANUP",
        Evidence::Documented,
        DLLS,
        "WSACleanup",
        0,
        |call| call.set_return_u64(0),
    );

    // WSAGetLastError / WSASetLastError share the per-process last-error slot.
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.ERROR.GET",
        Evidence::Documented,
        DLLS,
        "WSAGetLastError",
        0,
        move |call| {
            let code = shared.lock().map(|s| s.last_error).unwrap_or(0);
            call.set_return_u64(u64::from(code));
        },
    );
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.ERROR.SET",
        Evidence::Documented,
        DLLS,
        "WSASetLastError",
        1,
        move |call| {
            set_error(&shared, call.u64(0) as u32);
        },
    );

    // Byte-order conversion helpers: pure integer byte swaps (network order is
    // big-endian), safe to implement with no socket behind them. Leaving
    // `htonl` unimplemented previously aborted the whole process on the
    // FamilySearch path. `to_be`/`from_be` are correct on any host endianness.
    registry.register(
        "WINSOCK.HTONL",
        Evidence::Documented,
        DLLS,
        "htonl",
        1,
        |call| {
            call.set_return_u64(u64::from((call.u64(0) as u32).to_be()));
        },
    );
    registry.register(
        "WINSOCK.NTOHL",
        Evidence::Documented,
        DLLS,
        "ntohl",
        1,
        |call| {
            call.set_return_u64(u64::from(u32::from_be(call.u64(0) as u32)));
        },
    );
    registry.register(
        "WINSOCK.HTONS",
        Evidence::Documented,
        DLLS,
        "htons",
        1,
        |call| {
            call.set_return_u64(u64::from((call.u64(0) as u16).to_be()));
        },
    );
    registry.register(
        "WINSOCK.NTOHS",
        Evidence::Documented,
        DLLS,
        "ntohs",
        1,
        |call| {
            call.set_return_u64(u64::from(u16::from_be(call.u64(0) as u16)));
        },
    );

    // socket(af, type, protocol): only AF_INET/AF_INET6 stream sockets.
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.SOCKET",
        Evidence::Inferred,
        DLLS,
        "socket",
        3,
        move |call| {
            let (af, kind) = (call.u64(0), call.u64(1));
            if af != AF_INET && af != AF_INET6 {
                set_error(&shared, WSAEAFNOSUPPORT);
                return call.set_return_u64(INVALID_SOCKET);
            }
            if kind != SOCK_STREAM {
                set_error(&shared, WSAEINVAL);
                return call.set_return_u64(INVALID_SOCKET);
            }
            let handle = match shared.lock() {
                Ok(mut s) => s.allocate(),
                Err(_) => return call.set_return_u64(INVALID_SOCKET),
            };
            if trace {
                eprintln!("WINSOCK socket af={af} type={kind} -> handle={handle:#x}");
            }
            call.set_return_u64(handle);
        },
    );

    // bind(s, name*, namelen): bind a server socket to the parsed local
    // address (RootsMagic uses a localhost listener to catch the FamilySearch
    // OAuth redirect). `TcpListener::bind` begins listening immediately; a
    // later `connect` on this handle just replaces it, so a client that binds
    // a source address before connecting also works.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.BIND",
        Evidence::Inferred,
        DLLS,
        "bind",
        3,
        move |call| {
            let handle = call.u64(0);
            let Some(addr) = read_sockaddr(s.host, call.u64(1) as usize, call.u64(2) as usize)
            else {
                set_error(&shared, WSAEFAULT);
                return call.set_return_u64(SOCKET_ERROR);
            };
            {
                let known = shared
                    .lock()
                    .map(|s| s.table.contains_key(&handle))
                    .unwrap_or(false);
                if !known {
                    set_error(&shared, WSAENOTSOCK);
                    return call.set_return_u64(SOCKET_ERROR);
                }
            }
            match TcpListener::bind(addr) {
                Ok(listener) => {
                    let actual = listener.local_addr().ok();
                    if let Ok(mut s) = shared.lock() {
                        s.table.insert(handle, Sock::Listener(listener));
                    }
                    if trace {
                        eprintln!(
                            "WINSOCK bind handle={handle:#x} addr={addr} actual={actual:?} -> ok"
                        );
                    }
                    call.set_return_u64(0);
                }
                Err(e) => {
                    if trace {
                        eprintln!("WINSOCK bind handle={handle:#x} addr={addr} -> ERR {e}");
                    }
                    set_error(&shared, WSAEINVAL);
                    call.set_return_u64(SOCKET_ERROR);
                }
            }
        },
    );

    // listen(s, backlog): the bound TcpListener is already listening; just
    // confirm the handle is a bound socket.
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.LISTEN",
        Evidence::Inferred,
        DLLS,
        "listen",
        2,
        move |call| {
            let is_listener = shared
                .lock()
                .map(|s| matches!(s.table.get(&call.u64(0)), Some(Sock::Listener(_))))
                .unwrap_or(false);
            if trace {
                eprintln!(
                    "WINSOCK listen handle={:#x} is_listener={is_listener}",
                    call.u64(0)
                );
            }
            if is_listener {
                call.set_return_u64(0);
            } else {
                set_error(&shared, WSAEINVAL);
                call.set_return_u64(SOCKET_ERROR);
            }
        },
    );

    // accept(s, addr*, addrlen*): block for the next incoming connection,
    // register it as a new stream handle, and report the peer address.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.ACCEPT",
        Evidence::Inferred,
        DLLS,
        "accept",
        3,
        move |call| {
            let listener = {
                let guard = match shared.lock() {
                    Ok(guard) => guard,
                    Err(_) => return call.set_return_u64(INVALID_SOCKET),
                };
                match guard.table.get(&call.u64(0)) {
                    Some(Sock::Listener(listener)) => listener.try_clone().ok(),
                    _ => None,
                }
            };
            let Some(listener) = listener else {
                if trace {
                    eprintln!("WINSOCK accept handle={:#x} -> NOT A LISTENER", call.u64(0));
                }
                set_error(&shared, WSAENOTSOCK);
                return call.set_return_u64(INVALID_SOCKET);
            };
            if trace {
                eprintln!(
                    "WINSOCK accept handle={:#x} waiting for connection...",
                    call.u64(0)
                );
            }
            match listener.accept() {
                Ok((stream, peer)) => {
                    let handle = match shared.lock() {
                        Ok(mut guard) => {
                            let handle = guard.allocate();
                            guard.table.insert(handle, Sock::Stream(stream));
                            handle
                        }
                        Err(_) => return call.set_return_u64(INVALID_SOCKET),
                    };
                    let name_ptr = call.u64(1) as usize;
                    let len_ptr = call.u64(2) as usize;
                    let bytes = sockaddr_bytes(&peer);
                    if name_ptr != 0 {
                        let capacity = if len_ptr != 0 {
                            let mut raw = [0u8; 4];
                            s.host.read(len_ptr, &mut raw).ok();
                            u32::from_le_bytes(raw) as usize
                        } else {
                            bytes.len()
                        };
                        if capacity >= bytes.len() {
                            let _ = s.host.write(name_ptr, &bytes);
                        }
                    }
                    if len_ptr != 0 {
                        let _ = s.host.write(len_ptr, &(bytes.len() as u32).to_le_bytes());
                    }
                    if trace {
                        eprintln!("WINSOCK accept -> new handle={handle:#x} peer={peer}");
                    }
                    call.set_return_u64(handle);
                }
                Err(e) => {
                    if trace {
                        eprintln!("WINSOCK accept -> ERR {e}");
                    }
                    set_error(&shared, WSAECONNREFUSED);
                    call.set_return_u64(INVALID_SOCKET);
                }
            }
        },
    );

    // connect(s, name*, namelen): blocking connect to the parsed address.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.CONNECT",
        Evidence::Inferred,
        DLLS,
        "connect",
        3,
        move |call| {
            let handle = call.u64(0);
            let Some(addr) = read_sockaddr(s.host, call.u64(1) as usize, call.u64(2) as usize)
            else {
                set_error(&shared, WSAEFAULT);
                return call.set_return_u64(SOCKET_ERROR);
            };
            {
                let known = shared
                    .lock()
                    .map(|s| s.table.contains_key(&handle))
                    .unwrap_or(false);
                if !known {
                    set_error(&shared, WSAENOTSOCK);
                    return call.set_return_u64(SOCKET_ERROR);
                }
            }
            match TcpStream::connect_timeout(&addr, Duration::from_secs(30)) {
                Ok(stream) => {
                    if let Ok(mut s) = shared.lock() {
                        s.table.insert(handle, Sock::Stream(stream));
                    }
                    if trace {
                        eprintln!("WINSOCK connect handle={handle:#x} addr={addr} -> ok");
                    }
                    call.set_return_u64(0);
                }
                Err(e) => {
                    if trace {
                        eprintln!("WINSOCK connect handle={handle:#x} addr={addr} -> ERR {e}");
                    }
                    set_error(&shared, WSAECONNREFUSED);
                    call.set_return_u64(SOCKET_ERROR);
                }
            }
        },
    );

    // send(s, buf*, len, flags): write the guest's bytes, blocking.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.SEND",
        Evidence::Inferred,
        DLLS,
        "send",
        4,
        move |call| {
            let handle = call.u64(0);
            let len = (call.u64(2) as usize).min(16 * 1024 * 1024);
            let mut buf = vec![0u8; len];
            if len != 0 && s.host.read(call.u64(1) as usize, &mut buf).is_err() {
                set_error(&shared, WSAEFAULT);
                return call.set_return_u64(SOCKET_ERROR);
            }
            let Some(mut stream) = stream_clone(&shared, handle) else {
                set_error(&shared, WSAENOTSOCK);
                return call.set_return_u64(SOCKET_ERROR);
            };
            match stream.write(&buf) {
                Ok(written) => {
                    if trace {
                        let head = String::from_utf8_lossy(&buf[..written.min(160)]);
                        eprintln!("WINSOCK send handle={handle:#x} len={len} wrote={written} head={head:?}");
                    }
                    call.set_return_u64(written as u64)
                }
                Err(e) => {
                    if trace {
                        eprintln!("WINSOCK send handle={handle:#x} len={len} -> ERR {e}");
                    }
                    set_error(&shared, WSAECONNREFUSED);
                    call.set_return_u64(SOCKET_ERROR);
                }
            }
        },
    );

    // recv(s, buf*, len, flags): blocking read; 0 means the peer closed.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.RECV",
        Evidence::Inferred,
        DLLS,
        "recv",
        4,
        move |call| {
            let handle = call.u64(0);
            let out = call.u64(1) as usize;
            let len = (call.u64(2) as usize).min(16 * 1024 * 1024);
            let Some(mut stream) = stream_clone(&shared, handle) else {
                set_error(&shared, WSAENOTSOCK);
                return call.set_return_u64(SOCKET_ERROR);
            };
            let mut buf = vec![0u8; len];
            match stream.read(&mut buf) {
                Ok(read) => {
                    if read != 0 && out != 0 && s.host.write(out, &buf[..read]).is_err() {
                        set_error(&shared, WSAEFAULT);
                        return call.set_return_u64(SOCKET_ERROR);
                    }
                    if trace {
                        let head = String::from_utf8_lossy(&buf[..read.min(160)]);
                        eprintln!(
                            "WINSOCK recv handle={handle:#x} cap={len} read={read} head={head:?}"
                        );
                    }
                    call.set_return_u64(read as u64);
                }
                Err(e) => {
                    if trace {
                        eprintln!("WINSOCK recv handle={handle:#x} cap={len} -> ERR {e}");
                    }
                    set_error(&shared, WSAECONNREFUSED);
                    call.set_return_u64(SOCKET_ERROR);
                }
            }
        },
    );

    // closesocket(s): drop the stream, closing the host connection.
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.CLOSE",
        Evidence::Inferred,
        DLLS,
        "closesocket",
        1,
        move |call| {
            let handle = call.u64(0);
            let removed = shared
                .lock()
                .map(|mut s| s.table.remove(&handle).is_some())
                .unwrap_or(false);
            if removed {
                call.set_return_u64(0);
            } else {
                set_error(&shared, WSAENOTSOCK);
                call.set_return_u64(SOCKET_ERROR);
            }
        },
    );

    // shutdown(s, how): shut down one or both directions.
    let shared = sockets.clone();
    registry.register(
        "WINSOCK.SHUTDOWN",
        Evidence::Inferred,
        DLLS,
        "shutdown",
        2,
        move |call| {
            let how = match call.u64(1) {
                0 => Shutdown::Read,
                1 => Shutdown::Write,
                _ => Shutdown::Both,
            };
            if let Some(stream) = stream_clone(&shared, call.u64(0)) {
                let _ = stream.shutdown(how);
                call.set_return_u64(0);
            } else {
                set_error(&shared, WSAENOTSOCK);
                call.set_return_u64(SOCKET_ERROR);
            }
        },
    );

    // ioctlsocket(s, cmd, argp*): FIONREAD must report the bytes currently
    // readable -- RootsMagic's redirect server reads one byte, then asks
    // FIONREAD how much of the request remains and bails (404) if the answer
    // is 0. A no-op that leaves `argp` at 0 therefore truncated every request
    // after its first byte. FIONBIO is accepted but the socket stays blocking
    // underneath (see the module note).
    const FIONREAD: u64 = 0x4004_667F;
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.IOCTL",
        Evidence::Inferred,
        DLLS,
        "ioctlsocket",
        3,
        move |call| {
            let (handle, cmd, argp) = (call.u64(0), call.u64(1), call.u64(2) as usize);
            if cmd == FIONREAD {
                let available = available_bytes(&shared, handle).unwrap_or(0);
                if argp != 0 {
                    let _ = s.host.write(argp, &available.to_le_bytes());
                }
                if trace {
                    eprintln!("WINSOCK ioctl FIONREAD handle={handle:#x} -> available={available}");
                }
            } else if trace {
                eprintln!("WINSOCK ioctl handle={handle:#x} cmd={cmd:#x}");
            }
            call.set_return_u64(0);
        },
    );

    // setsockopt: accepted and ignored (options like NODELAY/timeouts do not
    // change the faithful byte transport this bridge provides).
    registry.register(
        "WINSOCK.SETSOCKOPT",
        Evidence::Inferred,
        DLLS,
        "setsockopt",
        5,
        |call| call.set_return_u64(0),
    );

    // getsockopt: report success with a zeroed value; in particular SO_ERROR
    // (level SOL_SOCKET 0xffff, optname 0x1007) reads back 0 (no error).
    let s = state.clone();
    registry.register(
        "WINSOCK.GETSOCKOPT",
        Evidence::Inferred,
        DLLS,
        "getsockopt",
        5,
        move |call| {
            let value_ptr = call.u64(3) as usize;
            let len_ptr = call.u64(4) as usize;
            let mut width = 4u32;
            if len_ptr != 0 {
                let mut raw = [0u8; 4];
                if s.host.read(len_ptr, &mut raw).is_ok() {
                    width = u32::from_le_bytes(raw).min(64);
                }
            }
            if value_ptr != 0 {
                let _ = s.host.write(value_ptr, &vec![0u8; width as usize]);
            }
            call.set_return_u64(0);
        },
    );

    // getsockname(s, name*, namelen*): report the stream's local address.
    let shared = sockets.clone();
    let s = state.clone();
    registry.register(
        "WINSOCK.GETSOCKNAME",
        Evidence::Inferred,
        DLLS,
        "getsockname",
        3,
        move |call| {
            let name_ptr = call.u64(1) as usize;
            let len_ptr = call.u64(2) as usize;
            let local = local_addr(&shared, call.u64(0));
            let Some(local) = local else {
                set_error(&shared, WSAENOTSOCK);
                return call.set_return_u64(SOCKET_ERROR);
            };
            let bytes = sockaddr_bytes(&local);
            let capacity = if len_ptr != 0 {
                let mut raw = [0u8; 4];
                s.host.read(len_ptr, &mut raw).ok();
                u32::from_le_bytes(raw) as usize
            } else {
                bytes.len()
            };
            if name_ptr != 0 && capacity >= bytes.len() {
                let _ = s.host.write(name_ptr, &bytes);
            }
            if len_ptr != 0 {
                let _ = s.host.write(len_ptr, &(bytes.len() as u32).to_le_bytes());
            }
            call.set_return_u64(0);
        },
    );

    // select(nfds, readfds, writefds, exceptfds, timeout): report the
    // requested read/write descriptors ready (the sets are left as-is, which
    // leaves exactly those sockets selected), clear exceptfds. A guest that
    // polls with select then issues a blocking recv/send that actually waits.
    let s = state.clone();
    registry.register(
        "WINSOCK.SELECT",
        Evidence::Inferred,
        DLLS,
        "select",
        5,
        move |call| {
            let read_ready = read_fd_set(s.host, call.u64(1) as usize).len();
            let write_ready = read_fd_set(s.host, call.u64(2) as usize).len();
            let except_ptr = call.u64(3) as usize;
            if except_ptr != 0 {
                let _ = s.host.write(except_ptr, &0u32.to_le_bytes());
            }
            call.set_return_u64((read_ready + write_ready) as u64);
        },
    );

    // __WSAFDIsSet(s, set*): FD_ISSET -- membership test used by select loops.
    let s = state.clone();
    registry.register(
        "WINSOCK.FDISSET",
        Evidence::Inferred,
        DLLS,
        "__WSAFDIsSet",
        2,
        move |call| {
            let handle = call.u64(0);
            let member = read_fd_set(s.host, call.u64(1) as usize).contains(&handle);
            call.set_return_u64(u64::from(member));
        },
    );

    // inet_addr(cp): dotted-quad IPv4 string -> network-order u32.
    let s = state.clone();
    registry.register(
        "WINSOCK.INET_ADDR",
        Evidence::Inferred,
        DLLS,
        "inet_addr",
        1,
        move |call| {
            let text = read_ansi(s.host, call.u64(0) as usize, 64).unwrap_or_default();
            match text.trim().parse::<Ipv4Addr>() {
                Ok(ip) => call.set_return_u64(u64::from(u32::from_le_bytes(ip.octets()))),
                Err(_) => call.set_return_u64(u64::from(u32::MAX)), // INADDR_NONE
            }
        },
    );

    // getaddrinfo / GetAddrInfoW: resolve on the host and write an addrinfo
    // chain into a reserved guest region. freeaddrinfo is then a no-op.
    for (behavior, name, wide) in [
        ("WINSOCK.GETADDRINFO.A", "getaddrinfo", false),
        ("WINSOCK.GETADDRINFO.W", "GetAddrInfoW", true),
    ] {
        let s = state.clone();
        let shared = sockets.clone();
        registry.register(behavior, Evidence::Inferred, DLLS, name, 4, move |call| {
            let node = read_host_string(s.host, call.u64(0) as usize, wide);
            let service = read_host_string(s.host, call.u64(1) as usize, wide);
            let result_ptr = call.u64(3) as usize;
            if result_ptr == 0 {
                set_error(&shared, WSAEFAULT);
                return call.set_return_u64(u64::from(WSAEFAULT));
            }
            let family_filter = read_hints_family(s.host, call.u64(2) as usize);
            let port = service.as_deref().and_then(parse_service).unwrap_or(0);
            let host_name = node.unwrap_or_else(|| "localhost".to_string());
            let addrs: Vec<SocketAddr> = match (host_name.as_str(), port).to_socket_addrs() {
                Ok(iter) => iter
                    .filter(|addr| match family_filter {
                        Some(AF_INET) => addr.is_ipv4(),
                        Some(AF_INET6) => addr.is_ipv6(),
                        _ => true,
                    })
                    .collect(),
                Err(_) => Vec::new(),
            };
            if addrs.is_empty() {
                set_error(&shared, WSAHOST_NOT_FOUND);
                return call.set_return_u64(u64::from(WSAHOST_NOT_FOUND));
            }
            match write_addrinfo_chain(&s, &addrs) {
                Some(head) => {
                    let _ = s.host.write(result_ptr, &(head as u64).to_le_bytes());
                    call.set_return_u64(0);
                }
                None => {
                    set_error(&shared, WSAEFAULT);
                    call.set_return_u64(u64::from(WSAEFAULT));
                }
            }
        });
    }
    for (behavior, name) in [
        ("WINSOCK.FREEADDRINFO.A", "freeaddrinfo"),
        ("WINSOCK.FREEADDRINFO.W", "FreeAddrInfoW"),
    ] {
        // The chain lives in a reserved region held for the process lifetime;
        // nothing to free per call.
        registry.register(behavior, Evidence::Inferred, DLLS, name, 1, |_| {});
    }
}

/// Reads an ANSI or UTF-16 string, returning `None` for a null pointer.
fn read_host_string<H: Host>(host: &H, ptr: usize, wide: bool) -> Option<String> {
    if ptr == 0 {
        return None;
    }
    if wide {
        read_wide(host, ptr, 512).ok()
    } else {
        read_ansi(host, ptr, 512).ok()
    }
}

/// A service string is either a port number or a well-known service name.
fn parse_service(service: &str) -> Option<u16> {
    let service = service.trim();
    if let Ok(port) = service.parse::<u16>() {
        return Some(port);
    }
    match service.to_ascii_lowercase().as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// Reads `hints->ai_family` (offset 4), or `None` when hints is null/AF_UNSPEC.
fn read_hints_family<H: Host>(host: &H, ptr: usize) -> Option<u64> {
    if ptr == 0 {
        return None;
    }
    let mut raw = [0u8; 4];
    host.read(ptr + 4, &mut raw).ok()?;
    match u32::from_le_bytes(raw) as u64 {
        family @ (AF_INET | AF_INET6) => Some(family),
        _ => None,
    }
}

/// Lays out an `addrinfo` chain (each node followed by its `sockaddr`) in a
/// freshly reserved guest region and returns the head pointer.
fn write_addrinfo_chain<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    addrs: &[SocketAddr],
) -> Option<usize> {
    const ADDRINFO: usize = 48; // Win64 ADDRINFOA/ADDRINFOW size.
    let sockaddrs: Vec<Vec<u8>> = addrs.iter().map(sockaddr_bytes).collect();
    let total: usize = sockaddrs
        .iter()
        .map(|addr| ADDRINFO + addr.len())
        .sum::<usize>()
        .max(1);
    let base = state
        .host
        .reserve(total.next_multiple_of(4096), None)
        .ok()?;
    let mut cursor = base;
    for (index, (addr, bytes)) in addrs.iter().zip(&sockaddrs).enumerate() {
        let node = cursor;
        let sockaddr = node + ADDRINFO;
        let next = if index + 1 == addrs.len() {
            0
        } else {
            sockaddr + bytes.len()
        };
        let family: u32 = if addr.is_ipv4() {
            AF_INET as u32
        } else {
            AF_INET6 as u32
        };
        let mut record = [0u8; ADDRINFO];
        record[0..4].copy_from_slice(&0u32.to_le_bytes()); // ai_flags
        record[4..8].copy_from_slice(&family.to_le_bytes()); // ai_family
        record[8..12].copy_from_slice(&(SOCK_STREAM as u32).to_le_bytes()); // ai_socktype
        record[12..16].copy_from_slice(&6u32.to_le_bytes()); // ai_protocol = IPPROTO_TCP
        record[16..24].copy_from_slice(&(bytes.len() as u64).to_le_bytes()); // ai_addrlen
        record[24..32].copy_from_slice(&0u64.to_le_bytes()); // ai_canonname
        record[32..40].copy_from_slice(&(sockaddr as u64).to_le_bytes()); // ai_addr
        record[40..48].copy_from_slice(&(next as u64).to_le_bytes()); // ai_next
        state.host.write(node, &record).ok()?;
        state.host.write(sockaddr, bytes).ok()?;
        cursor = sockaddr + bytes.len();
    }
    Some(base)
}
