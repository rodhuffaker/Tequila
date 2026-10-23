//! Process environment variables (Phase 9 / TQ20, Campaign 2). A fresh
//! process starts with none at all — no synthesized `PATH`, `TEMP` or
//! `SystemRoot` the way a real Windows process inherits from its parent —
//! and gains only what `tequila run --env` gave it or the guest sets for
//! itself; see docs/BEHAVIOR_LEDGER.md.

use std::sync::Arc;

use tequila_host::Host;

use super::guest::{read_ansi, read_wide, StringError};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const ENVIRONMENT_GET: &str = "ENVIRONMENT.GET";
pub const ENVIRONMENT_SET: &str = "ENVIRONMENT.SET";
pub const ENVIRONMENT_STRINGS_GET: &str = "ENVIRONMENT.STRINGS.GET";
pub const ENVIRONMENT_STRINGS_FREE: &str = "ENVIRONMENT.STRINGS.FREE";
pub const ENVIRONMENT_EXPAND: &str = "ENVIRONMENT.EXPAND";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

/// `GetLastError` when a named variable is not set.
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;
/// Environment variables (and the strings `ExpandEnvironmentStrings`
/// reads) are limited to the same 32,767 `UNICODE_STRING` characters as a
/// path.
const MAX_CHARS: usize = 32_767;

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut tequila_abi::ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

fn read_str<H: Host>(state: &ProcessState<'_, H>, wide: bool, ptr: u64) -> Result<String, u32> {
    if ptr == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let read = if wide {
        read_wide(state.host, ptr as usize, MAX_CHARS)
    } else {
        read_ansi(state.host, ptr as usize, MAX_CHARS)
    };
    read.map_err(|e| match e {
        StringError::Unreadable => ERROR_NOACCESS,
        StringError::TooLong => ERROR_FILENAME_EXCED_RANGE,
    })
}

/// `s`, NUL-terminated in the encoding `wide` asks for.
fn encode(s: &str, wide: bool) -> Vec<u8> {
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

/// Writes `text` (already including its terminator) into the caller's
/// buffer, following `GetCurrentDirectory`'s and `GetEnvironmentVariable`'s
/// shared, documented idiom: too small, nothing is written and the length
/// needed, counting the terminator, is returned. On success, whether the
/// terminator is counted differs by function (`counts_terminator`):
/// `ExpandEnvironmentStrings` documents that it does; `GetEnvironmentVariable`
/// and `GetCurrentDirectory` document that they do not.
fn write_sized<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut tequila_abi::ImportCall,
    wide: bool,
    text: &[u8],
    capacity_chars: u32,
    buffer: usize,
    counts_terminator: bool,
) {
    let unit = if wide { 2 } else { 1 };
    let chars_with_nul = (text.len() / unit) as u32;
    if capacity_chars < chars_with_nul {
        return call.set_return_u64(u64::from(chars_with_nul));
    }
    if buffer != 0 && state.host.write(buffer, text).is_err() {
        return fail(state, call, ERROR_NOACCESS);
    }
    let written = if counts_terminator {
        chars_with_nul
    } else {
        chars_with_nul - 1
    };
    call.set_return_u64(u64::from(written))
}

/// Expands `%NAME%` references in `src` against the process's own
/// environment. An unrecognized name (or an unterminated `%`) is left
/// exactly as written, documented behavior; `%%` is not treated specially
/// (Tequila-specific simplification — see docs/BEHAVIOR_LEDGER.md).
fn expand(state: &impl Fn(&str) -> Option<String>, src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match state(name) {
                    Some(value) => out.push_str(&value),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                // No closing `%` (or `%%`, an empty name): left as-is.
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "ENVIRONMENT.LOGICAL_DRIVES.GET",
        Evidence::Documented,
        DLLS,
        "GetLogicalDrives",
        0,
        move |call| {
            // The result is a bitmask indexed from A: = bit 0. Advertise
            // only drives explicitly exposed in this process namespace.
            let mask = s.namespace.drives().fold(0u32, |mask, (letter, _)| {
                mask | (1 << (letter as u8 - b'A'))
            });
            call.set_return_u64(u64::from(mask));
        },
    );

    registry.register(
        "ENVIRONMENT.DRIVE_TYPE",
        Evidence::Documented,
        DLLS,
        "GetDriveTypeW",
        1,
        move |call| {
            if call.u64(0) == 0 {
                call.set_return_u64(1); // DRIVE_NO_ROOT_DIR
            } else {
                call.set_return_u64(3); // DRIVE_FIXED
            }
        },
    );

    // DWORD GetEnvironmentVariableA(LPCSTR, LPSTR, DWORD)
    for (function, wide) in [
        ("GetEnvironmentVariableA", false),
        ("GetEnvironmentVariableW", true),
    ] {
        let s = state.clone();
        registry.register(
            ENVIRONMENT_GET,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (name_ptr, buffer, capacity) =
                    (call.u64(0), call.u64(1) as usize, call.u64(2) as u32);
                let name = match read_str(&s, wide, name_ptr) {
                    Ok(n) => n,
                    Err(code) => return fail(&s, call, code),
                };
                match s.env_get(&name) {
                    Some(value) => write_sized(
                        &s,
                        call,
                        wide,
                        &encode(&value, wide),
                        capacity,
                        buffer,
                        false,
                    ),
                    None => fail(&s, call, ERROR_ENVVAR_NOT_FOUND),
                }
            },
        );
    }

    // BOOL SetEnvironmentVariableA(LPCSTR, LPCSTR)
    for (function, wide) in [
        ("SetEnvironmentVariableA", false),
        ("SetEnvironmentVariableW", true),
    ] {
        let s = state.clone();
        registry.register(
            ENVIRONMENT_SET,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let (name_ptr, value_ptr) = (call.u64(0), call.u64(1));
                let name = match read_str(&s, wide, name_ptr) {
                    Ok(n) => n,
                    Err(code) => return fail(&s, call, code),
                };
                // INFERRED: an empty name, or one containing `=`, is
                // refused rather than stored (see docs/BEHAVIOR_LEDGER.md).
                if name.is_empty() || name.contains('=') {
                    return fail(&s, call, ERROR_INVALID_PARAMETER);
                }
                if value_ptr == 0 {
                    // Documented: a NULL value deletes the variable.
                    // Tequila-specific: this reports success whether or
                    // not it was set (see docs/BEHAVIOR_LEDGER.md).
                    s.env_set(&name, None);
                    return call.set_return_u64(1);
                }
                let value = match read_str(&s, wide, value_ptr) {
                    Ok(v) => v,
                    Err(code) => return fail(&s, call, code),
                };
                s.env_set(&name, Some(&value));
                call.set_return_u64(1);
            },
        );
    }

    // LPCH GetEnvironmentStrings(void); LPWCH GetEnvironmentStringsW(void).
    // Unlike almost everything else here, the ANSI entry point has no `A`
    // suffix — documented, and a real Windows-ism, not a typo.
    for (function, wide) in [
        ("GetEnvironmentStrings", false),
        ("GetEnvironmentStringsW", true),
    ] {
        let s = state.clone();
        registry.register(
            ENVIRONMENT_STRINGS_GET,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                // Each "NAME=VALUE" entry, already NUL-terminated by
                // `encode`, one after another, plus one more empty string
                // (a bare terminator) marking the end of the block.
                let mut bytes = Vec::new();
                for (name, value) in s.env_snapshot() {
                    bytes.extend(encode(&format!("{name}={value}"), wide));
                }
                bytes.extend(if wide { &[0, 0][..] } else { &[0][..] });
                let heap = match s.heaps.process_heap() {
                    Ok(h) => h,
                    Err(e) => return fail(&s, call, error_of_heap(&e)),
                };
                let ptr = match s.heaps.alloc(heap, bytes.len(), false) {
                    Ok(p) => p,
                    Err(e) => return fail(&s, call, error_of_heap(&e)),
                };
                if s.host.write(ptr, &bytes).is_err() {
                    return fail(&s, call, ERROR_NOACCESS);
                }
                call.set_return_u64(ptr as u64);
            },
        );
    }

    // BOOL FreeEnvironmentStringsA(LPCH); BOOL FreeEnvironmentStringsW(LPWCH).
    // Unlike its ANSI counterpart above, both `Free` entry points do have
    // the usual `A`/`W` suffixes.
    for function in ["FreeEnvironmentStringsA", "FreeEnvironmentStringsW"] {
        let s = state.clone();
        registry.register(
            ENVIRONMENT_STRINGS_FREE,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let ptr = call.u64(0) as usize;
                let heap = match s.heaps.process_heap() {
                    Ok(h) => h,
                    Err(e) => return fail(&s, call, error_of_heap(&e)),
                };
                match s.heaps.free(heap, ptr) {
                    Ok(()) => call.set_return_u64(1),
                    Err(e) => fail(&s, call, error_of_heap(&e)),
                }
            },
        );
    }

    // DWORD ExpandEnvironmentStringsA(LPCSTR, LPSTR, DWORD)
    for (function, wide) in [
        ("ExpandEnvironmentStringsA", false),
        ("ExpandEnvironmentStringsW", true),
    ] {
        let s = state.clone();
        registry.register(
            ENVIRONMENT_EXPAND,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (src_ptr, buffer, capacity) =
                    (call.u64(0), call.u64(1) as usize, call.u64(2) as u32);
                let src = match read_str(&s, wide, src_ptr) {
                    Ok(v) => v,
                    Err(code) => return fail(&s, call, code),
                };
                let expanded = expand(&|name| s.env_get(name), &src);
                write_sized(
                    &s,
                    call,
                    wide,
                    &encode(&expanded, wide),
                    capacity,
                    buffer,
                    true,
                );
            },
        );
    }

    for (function, directory, wide) in [
        ("GetSystemDirectoryA", "C:\\windows\\system32", false),
        ("GetSystemDirectoryW", "C:\\windows\\system32", true),
        ("GetWindowsDirectoryA", "C:\\windows", false),
        ("GetWindowsDirectoryW", "C:\\windows", true),
        ("GetSystemWindowsDirectoryA", "C:\\windows", false),
        ("GetSystemWindowsDirectoryW", "C:\\windows", true),
        ("GetSystemWow64DirectoryA", "C:\\windows\\SysWOW64", false),
        ("GetSystemWow64DirectoryW", "C:\\windows\\SysWOW64", true),
    ] {
        let s = state.clone();
        registry.register(
            "ENVIRONMENT.DIRECTORY.SYSTEM",
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let text = encode(directory, wide);
                write_sized(
                    &s,
                    call,
                    wide,
                    &text,
                    call.u64(1) as u32,
                    call.u64(0) as usize,
                    false,
                );
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::expand;

    #[test]
    fn expands_known_names_and_leaves_unknown_ones_as_written() {
        let get = |name: &str| match name {
            "NAME" => Some("Tequila".to_string()),
            _ => None,
        };
        assert_eq!(expand(&get, "hi %NAME%!"), "hi Tequila!");
        assert_eq!(expand(&get, "%NOPE% stays"), "%NOPE% stays");
        assert_eq!(expand(&get, "no percent here"), "no percent here");
        assert_eq!(expand(&get, "unterminated %NAME"), "unterminated %NAME");
        assert_eq!(expand(&get, "%%"), "%%", "an empty name is left as-is");
        assert_eq!(expand(&get, "%NAME%/%NAME%"), "Tequila/Tequila");
    }
}
