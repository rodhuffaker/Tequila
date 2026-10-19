//! The Windows registry namespace (Phase 9 / TQ19): open/create/close keys
//! and get/set/delete their values. `tequila_registry` is the pure tree
//! (case-insensitive paths, sharing, subkey/value lifetime); this adapter
//! is the Win32 encoding on top of it — `HKEY` values, `REG_*` type codes,
//! ANSI/wide value payloads — the same split `behaviors/file.rs` makes
//! between `tequila_fs` and its own byte-level decisions.
//!
//! Registry functions are unlike most of kernel32: they return their
//! Windows error code directly (`LSTATUS`, `0` for `ERROR_SUCCESS`)
//! instead of a `BOOL` plus `GetLastError`, so no adapter here calls
//! `set_last_error`.
//!
//! Naming note: this file registers into `crate::registry::Registry`, the
//! ABI symbol table every behavior module registers into, same as
//! `file.rs` or `heap.rs` do. The *Windows* registry it implements is a
//! different type entirely, `tequila_registry::Registry`, held by
//! `ProcessState::registry`; the two happen to share a name because both
//! are, in their own domains, "the thing everything else is looked up in."

use std::sync::Arc;

use tequila_host::Host;
use tequila_objects::{HandleAttributes, KernelObject, RegistryKey};
use tequila_registry::{Hive, Key, RegistryError, Value};

use super::guest::{read_ansi, read_wide, StringError};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const REGISTRY_KEY_OPEN: &str = "REGISTRY.KEY.OPEN";
pub const REGISTRY_KEY_CREATE: &str = "REGISTRY.KEY.CREATE";
pub const REGISTRY_KEY_CLOSE: &str = "REGISTRY.KEY.CLOSE";
pub const REGISTRY_KEY_DELETE: &str = "REGISTRY.KEY.DELETE";
pub const REGISTRY_VALUE_GET: &str = "REGISTRY.VALUE.GET";
pub const REGISTRY_VALUE_SET: &str = "REGISTRY.VALUE.SET";
pub const REGISTRY_VALUE_DELETE: &str = "REGISTRY.VALUE.DELETE";

/// The registry lives in `advapi32.dll`, not `kernel32.dll`.
const DLLS: &[&str] = &["advapi32.dll"];

const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const HKEY_CURRENT_USER: u32 = 0x8000_0001;
const HKEY_LOCAL_MACHINE: u32 = 0x8000_0002;
const HKEY_USERS: u32 = 0x8000_0003;
const HKEY_CURRENT_CONFIG: u32 = 0x8000_0005;

const REG_NONE: u32 = 0;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const REG_QWORD: u32 = 11;

const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

const ERROR_MORE_DATA: u32 = 234;

/// Registry names are limited to far more than a file path (`MAX_PATH`
/// does not apply here); 16,383 is the documented limit for a value name.
const MAX_NAME_CHARS: usize = 16_383;

/// The predefined root a `HKEY` value stands for, if it is one of the five
/// this crate models. These are fixed constants, never real handles: they
/// do not go through the handle table, and closing one is a no-op.
fn hive_of(value: u64) -> Option<Hive> {
    match value as u32 {
        HKEY_CLASSES_ROOT => Some(Hive::ClassesRoot),
        HKEY_CURRENT_USER => Some(Hive::CurrentUser),
        HKEY_LOCAL_MACHINE => Some(Hive::LocalMachine),
        HKEY_USERS => Some(Hive::Users),
        HKEY_CURRENT_CONFIG => Some(Hive::CurrentConfig),
        _ => None,
    }
}

/// The key a `HKEY` argument refers to: one of the predefined roots, or a
/// previously opened/created key looked up in the handle table.
fn key_of<H: Host>(state: &ProcessState<'_, H>, handle: u64) -> Result<Arc<Key>, u32> {
    if let Some(hive) = hive_of(handle) {
        return Ok(state.registry.hive(hive));
    }
    let resolved = state.resolve(handle).ok_or(ERROR_INVALID_HANDLE)?;
    resolved
        .object
        .object()
        .as_any()
        .downcast_ref::<RegistryKey>()
        .map(|k| k.key().clone())
        .ok_or(ERROR_INVALID_HANDLE)
}

/// A subkey or value name. `NULL` (or, since nothing distinguishes an
/// absent pointer from an empty string once read, an empty string too)
/// documented to mean "this key" or "the key's unnamed default value" —
/// unlike a file path, where an absent name is refused.
fn read_name<H: Host>(state: &ProcessState<'_, H>, wide: bool, ptr: u64) -> Result<String, u32> {
    let ptr = ptr as usize;
    if ptr == 0 {
        return Ok(String::new());
    }
    let read = if wide {
        read_wide(state.host, ptr, MAX_NAME_CHARS)
    } else {
        read_ansi(state.host, ptr, MAX_NAME_CHARS)
    };
    read.map_err(|e| match e {
        StringError::Unreadable => ERROR_NOACCESS,
        StringError::TooLong => ERROR_INVALID_PARAMETER,
    })
}

fn encode_text(s: &str, wide: bool) -> Vec<u8> {
    let mut bytes: Vec<u8> = if wide {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        s.chars()
            .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
            .collect()
    };
    bytes.extend(if wide { &[0, 0][..] } else { &[0][..] });
    bytes
}

fn decode_text(bytes: &[u8], wide: bool) -> String {
    let s = if wide {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        bytes.iter().map(|&b| char::from(b)).collect()
    };
    s.trim_end_matches('\0').to_string()
}

/// `REG_MULTI_SZ`'s wire form is a run of NUL-terminated strings ending in
/// an extra NUL; splitting on the unit and dropping empty runs recovers
/// the strings and both terminators at once. A genuinely empty string in
/// the middle of the list is indistinguishable from a stray separator and
/// is dropped; Tequila-specific, not a Windows behavior claim.
fn decode_multi(bytes: &[u8], wide: bool) -> Vec<String> {
    if wide {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        units
            .split(|&u| u == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    } else {
        bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| s.iter().map(|&b| char::from(b)).collect())
            .collect()
    }
}

/// A value as `RegQueryValueEx` would encode it for the ANSI or wide entry
/// point: its `REG_*` type code and the bytes `lpcbData` counts.
fn encode_value(value: &Value, wide: bool) -> (u32, Vec<u8>) {
    match value {
        Value::Sz(s) => (REG_SZ, encode_text(s, wide)),
        Value::ExpandSz(s) => (REG_EXPAND_SZ, encode_text(s, wide)),
        Value::MultiSz(items) => {
            let mut bytes = Vec::new();
            for item in items {
                bytes.extend(encode_text(item, wide));
            }
            bytes.extend(if wide { &[0, 0][..] } else { &[0][..] });
            (REG_MULTI_SZ, bytes)
        }
        Value::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
        Value::Qword(v) => (REG_QWORD, v.to_le_bytes().to_vec()),
        Value::Binary(b) => (REG_BINARY, b.clone()),
    }
}

/// The reverse of [`encode_value`]: bytes `RegSetValueEx` was given, and
/// the `REG_*` type code naming how to read them. A type this crate does
/// not model (`REG_LINK`, `REG_RESOURCE_LIST`, ...) is refused rather than
/// stored as something it is not.
fn decode_value(type_code: u32, bytes: &[u8], wide: bool) -> Result<Value, u32> {
    match type_code {
        REG_SZ => Ok(Value::Sz(decode_text(bytes, wide))),
        REG_EXPAND_SZ => Ok(Value::ExpandSz(decode_text(bytes, wide))),
        REG_MULTI_SZ => Ok(Value::MultiSz(decode_multi(bytes, wide))),
        REG_DWORD => bytes
            .get(..4)
            .and_then(|s| s.try_into().ok())
            .map(|a| Value::Dword(u32::from_le_bytes(a)))
            .ok_or(ERROR_INVALID_PARAMETER),
        REG_QWORD => bytes
            .get(..8)
            .and_then(|s| s.try_into().ok())
            .map(|a| Value::Qword(u64::from_le_bytes(a)))
            .ok_or(ERROR_INVALID_PARAMETER),
        REG_BINARY | REG_NONE => Ok(Value::Binary(bytes.to_vec())),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// Creates a key object for `key` and inserts it into the process's handle
/// table. Access is recorded as given but not yet enforced (see
/// docs/BEHAVIOR_LEDGER.md); the handle is not inheritable, since neither
/// `RegOpenKeyEx` nor `RegCreateKeyEx` document a way to make a registry
/// handle so.
fn open_handle<H: Host + Sync>(state: &ProcessState<'_, H>, access: u32, key: Arc<Key>) -> u64 {
    let object = state
        .objects
        .create(Arc::new(RegistryKey::new(key)) as Arc<dyn KernelObject>);
    state.handles.insert(
        object,
        access,
        HandleAttributes {
            inherit: false,
            protect_from_close: false,
        },
    )
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // LSTATUS RegOpenKeyExA(HKEY, LPCSTR, DWORD, REGSAM, PHKEY)
    for (function, wide) in [("RegOpenKeyExA", false), ("RegOpenKeyExW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_KEY_OPEN,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                let (hkey, subkey, access, out) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(3) as u32,
                    call.u64(4) as usize,
                );
                let result = (|| -> Result<u64, u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, subkey)?;
                    let opened = key.open(&name).map_err(|_| ERROR_FILE_NOT_FOUND)?;
                    Ok(open_handle(&s, access, opened))
                })();
                match result {
                    Ok(handle) if out == 0 || s.host.write(out, &handle.to_le_bytes()).is_ok() => {
                        call.set_return_u64(0)
                    }
                    Ok(_) => call.set_return_u64(u64::from(ERROR_NOACCESS)),
                    Err(code) => call.set_return_u64(u64::from(code)),
                }
            },
        );
    }

    // LSTATUS RegCreateKeyExA(HKEY, LPCSTR, DWORD, LPSTR, DWORD, REGSAM,
    //     LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD)
    for (function, wide) in [("RegCreateKeyExA", false), ("RegCreateKeyExW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_KEY_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            9,
            move |call| {
                let (hkey, subkey, access, out, disposition_out) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(5) as u32,
                    call.u64(7) as usize,
                    call.u64(8) as usize,
                );
                let result = (|| -> Result<(u64, u32), u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, subkey)?;
                    let (created, existed) = key.create(&name);
                    let handle = open_handle(&s, access, created);
                    let disposition = if existed {
                        REG_OPENED_EXISTING_KEY
                    } else {
                        REG_CREATED_NEW_KEY
                    };
                    Ok((handle, disposition))
                })();
                let (handle, disposition) = match result {
                    Ok(v) => v,
                    Err(code) => return call.set_return_u64(u64::from(code)),
                };
                if out != 0 && s.host.write(out, &handle.to_le_bytes()).is_err() {
                    return call.set_return_u64(u64::from(ERROR_NOACCESS));
                }
                if disposition_out != 0
                    && s.host
                        .write(disposition_out, &disposition.to_le_bytes())
                        .is_err()
                {
                    return call.set_return_u64(u64::from(ERROR_NOACCESS));
                }
                call.set_return_u64(0);
            },
        );
    }

    // LONG RegCloseKey(HKEY)
    let s = state.clone();
    registry.register(
        REGISTRY_KEY_CLOSE,
        Evidence::Documented,
        DLLS,
        "RegCloseKey",
        1,
        move |call| {
            let hkey = call.u64(0);
            // Documented: closing a predefined key is harmless, since it
            // was never really opened.
            let code = if hive_of(hkey).is_some() {
                0
            } else {
                match s.handles.close(hkey) {
                    Ok(()) => 0,
                    Err(_) => ERROR_INVALID_HANDLE,
                }
            };
            call.set_return_u64(u64::from(code));
        },
    );

    // LSTATUS RegQueryValueExA(HKEY, LPCSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD)
    for (function, wide) in [("RegQueryValueExA", false), ("RegQueryValueExW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_VALUE_GET,
            Evidence::Documented,
            DLLS,
            function,
            6,
            move |call| {
                let (hkey, name_ptr, type_out, data_out, size_inout) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(3) as usize,
                    call.u64(4) as usize,
                    call.u64(5) as usize,
                );
                let result = (|| -> Result<(u32, Vec<u8>), u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, name_ptr)?;
                    let value = key.value(&name).ok_or(ERROR_FILE_NOT_FOUND)?;
                    Ok(encode_value(&value, wide))
                })();
                let (type_code, bytes) = match result {
                    Ok(v) => v,
                    Err(code) => return call.set_return_u64(u64::from(code)),
                };
                if type_out != 0 && s.host.write(type_out, &type_code.to_le_bytes()).is_err() {
                    return call.set_return_u64(u64::from(ERROR_NOACCESS));
                }
                // Documented: with lpData NULL, only the size is reported
                // (a common two-call pattern: ask the size, then supply a
                // big-enough buffer). Otherwise a too-small buffer is
                // ERROR_MORE_DATA and copies nothing.
                let capacity = if size_inout != 0 {
                    let mut raw = [0u8; 4];
                    if s.host.read(size_inout, &mut raw).is_err() {
                        return call.set_return_u64(u64::from(ERROR_NOACCESS));
                    }
                    u32::from_le_bytes(raw) as usize
                } else {
                    0
                };
                if size_inout != 0
                    && s.host
                        .write(size_inout, &(bytes.len() as u32).to_le_bytes())
                        .is_err()
                {
                    return call.set_return_u64(u64::from(ERROR_NOACCESS));
                }
                if data_out == 0 {
                    return call.set_return_u64(0);
                }
                if bytes.len() > capacity {
                    return call.set_return_u64(u64::from(ERROR_MORE_DATA));
                }
                match s.host.write(data_out, &bytes) {
                    Ok(()) => call.set_return_u64(0),
                    Err(_) => call.set_return_u64(u64::from(ERROR_NOACCESS)),
                }
            },
        );
    }

    // LSTATUS RegGetValueW(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID,
    //     LPDWORD). WebView2Loader uses this to locate the installed Edge
    // WebView runtime. The registry view is the same one used by the other
    // registry APIs above.
    let s = state.clone();
    registry.register(
        REGISTRY_VALUE_GET,
        Evidence::Documented,
        DLLS,
        "RegGetValueW",
        7,
        move |call| {
            let (hkey, subkey_ptr, name_ptr, flags, type_out, data_out, size_ptr) = (
                call.u64(0),
                call.u64(1),
                call.u64(2),
                call.u64(3) as u32,
                call.u64(4) as usize,
                call.u64(5) as usize,
                call.u64(6) as usize,
            );
            let result = (|| -> Result<(u32, Vec<u8>), u32> {
                let base = key_of(&s, hkey)?;
                let subkey = read_name(&s, true, subkey_ptr)?;
                let key = if subkey.is_empty() {
                    base
                } else {
                    base.open(&subkey).map_err(|_| ERROR_FILE_NOT_FOUND)?
                };
                let name = read_name(&s, true, name_ptr)?;
                let value = key.value(&name).ok_or(ERROR_FILE_NOT_FOUND)?;
                let (type_code, bytes) = encode_value(&value, true);
                let requested = flags & 0xFFFF;
                if requested != 0 && requested != 0xFFFF {
                    let bit = match type_code {
                        REG_NONE => 0x01,
                        REG_SZ => 0x02,
                        REG_EXPAND_SZ => 0x04,
                        REG_BINARY => 0x08,
                        REG_DWORD => 0x10,
                        REG_MULTI_SZ => 0x20,
                        REG_QWORD => 0x40,
                        _ => 0,
                    };
                    let dword_ok = type_code == REG_BINARY && bytes.len() == 4;
                    let qword_ok = type_code == REG_BINARY && bytes.len() == 8;
                    let allowed = requested & bit != 0
                        || (dword_ok && requested & 0x10 != 0)
                        || (qword_ok && requested & 0x40 != 0);
                    if !allowed {
                        return Err(1630); // ERROR_UNSUPPORTED_TYPE
                    }
                }
                Ok((type_code, bytes))
            })();
            let (type_code, bytes) = match result {
                Ok(value) => value,
                Err(code) => return call.set_return_u64(u64::from(code)),
            };
            if type_out != 0 && s.host.write(type_out, &type_code.to_le_bytes()).is_err() {
                return call.set_return_u64(u64::from(ERROR_NOACCESS));
            }
            let mut capacity = if size_ptr != 0 {
                let mut raw = [0u8; 4];
                if s.host.read(size_ptr, &mut raw).is_err() {
                    return call.set_return_u64(u64::from(ERROR_NOACCESS));
                }
                u32::from_le_bytes(raw) as usize
            } else {
                0
            };
            if data_out == 0 {
                capacity = 0;
            }
            if data_out != 0 && size_ptr == 0 {
                return call.set_return_u64(u64::from(ERROR_INVALID_PARAMETER));
            }
            if data_out != 0 && capacity < bytes.len() {
                let _ = s.host.write(size_ptr, &(bytes.len() as u32).to_le_bytes());
                return call.set_return_u64(u64::from(ERROR_MORE_DATA));
            }
            if data_out != 0 && s.host.write(data_out, &bytes).is_err() {
                return call.set_return_u64(u64::from(ERROR_NOACCESS));
            }
            if size_ptr != 0
                && s.host
                    .write(size_ptr, &(bytes.len() as u32).to_le_bytes())
                    .is_err()
            {
                return call.set_return_u64(u64::from(ERROR_NOACCESS));
            }
            call.set_return_u64(0);
        },
    );

    // LSTATUS RegSetValueExA(HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD)
    for (function, wide) in [("RegSetValueExA", false), ("RegSetValueExW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_VALUE_SET,
            Evidence::Documented,
            DLLS,
            function,
            6,
            move |call| {
                let (hkey, name_ptr, type_code, data_ptr, size) = (
                    call.u64(0),
                    call.u64(1),
                    call.u64(3) as u32,
                    call.u64(4) as usize,
                    // `cbData` is a stack-passed DWORD: only its low 32
                    // bits are meaningful (the Win64 ABI leaves the rest of
                    // a spilled stack slot unspecified), so it must be
                    // truncated to u32 before being widened to a usize
                    // length, not read as a 64-bit value directly.
                    call.u64(5) as u32 as usize,
                );
                let result = (|| -> Result<(), u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, name_ptr)?;
                    let mut bytes = vec![0u8; size];
                    if size > 0 {
                        s.host
                            .read(data_ptr, &mut bytes)
                            .map_err(|_| ERROR_NOACCESS)?;
                    }
                    let value = decode_value(type_code, &bytes, wide)?;
                    key.set_value(&name, value);
                    Ok(())
                })();
                call.set_return_u64(match result {
                    Ok(()) => 0,
                    Err(code) => u64::from(code),
                });
            },
        );
    }

    // LSTATUS RegDeleteValueA(HKEY, LPCSTR)
    for (function, wide) in [("RegDeleteValueA", false), ("RegDeleteValueW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_VALUE_DELETE,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let (hkey, name_ptr) = (call.u64(0), call.u64(1));
                let result = (|| -> Result<(), u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, name_ptr)?;
                    key.delete_value(&name).map_err(|_| ERROR_FILE_NOT_FOUND)
                })();
                call.set_return_u64(match result {
                    Ok(()) => 0,
                    Err(code) => u64::from(code),
                });
            },
        );
    }

    // LSTATUS RegDeleteKeyA(HKEY, LPCSTR)
    for (function, wide) in [("RegDeleteKeyA", false), ("RegDeleteKeyW", true)] {
        let s = state.clone();
        registry.register(
            REGISTRY_KEY_DELETE,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let (hkey, subkey) = (call.u64(0), call.u64(1));
                let result = (|| -> Result<(), u32> {
                    let key = key_of(&s, hkey)?;
                    let name = read_name(&s, wide, subkey)?;
                    key.delete_subkey(&name).map_err(|e| match e {
                        RegistryError::NotFound => ERROR_FILE_NOT_FOUND,
                        // INFERRED: widely reported, not itself confirmed
                        // against a Windows SDK reference for every version.
                        RegistryError::HasSubkeys => ERROR_ACCESS_DENIED,
                    })
                })();
                call.set_return_u64(match result {
                    Ok(()) => 0,
                    Err(code) => u64::from(code),
                });
            },
        );
    }
}
