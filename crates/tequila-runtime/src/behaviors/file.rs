//! Files, devices, directories and the standard streams.
//!
//! The Windows namespace lives in `tequila-fs` and the file semantics in
//! `tequila-objects`; what is here is the adapter: which argument is which,
//! how a create/open disposition becomes an open mode, and which Windows
//! error each failure is.

use std::sync::Arc;
use std::time::Instant;

use tequila_abi::ImportCall;
use tequila_fs::{parse, resolve, AbsPath, Device, Parsed, PathError, Resolution, ResolveError};
use tequila_host::{EntryKind, FileErrorKind, FileKind, Host, OpenMode, Stdio};
use tequila_objects::{File, HandleAttributes, SeekError, SeekMethod};

use super::guest::{read_ansi, read_wide, StringError};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const FILE_CREATE: &str = "FILE.CREATE";
pub const FILE_READ: &str = "FILE.READ";
pub const FILE_WRITE: &str = "FILE.WRITE";
pub const FILE_SEEK: &str = "FILE.SEEK";
pub const FILE_SIZE: &str = "FILE.SIZE";
pub const FILE_SET_END: &str = "FILE.SET_END";
pub const FILE_FLUSH: &str = "FILE.FLUSH";
pub const FILE_TYPE: &str = "FILE.TYPE";
pub const FILE_DELETE: &str = "FILE.DELETE";
pub const FILE_ATTRIBUTES_GET: &str = "FILE.ATTRIBUTES.GET";
pub const FILE_ATTRIBUTES_SET: &str = "FILE.ATTRIBUTES.SET";
pub const DIRECTORY_CREATE: &str = "DIRECTORY.CREATE";
pub const DIRECTORY_REMOVE: &str = "DIRECTORY.REMOVE";
pub const DIRECTORY_CURRENT_GET: &str = "DIRECTORY.CURRENT.GET";
pub const DIRECTORY_CURRENT_SET: &str = "DIRECTORY.CURRENT.SET";
pub const STDIO_GET: &str = "STDIO.GET";
pub const STDIO_SET: &str = "STDIO.SET";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const INVALID_SET_FILE_POINTER: u64 = 0xFFFF_FFFF;
const INVALID_FILE_ATTRIBUTES: u64 = 0xFFFF_FFFF;
/// Paths (and current-directory buffers) up to this many characters.
const MAX_PATH_CHARS: usize = 32_767;
/// Bytes moved between guest memory and a file at a time.
const CHUNK: usize = 1 << 20;

thread_local! {
    /// Reuse the scratch space for frequent small database reads instead of
    /// allocating a fresh Vec for every guest ReadFile call.
    static READ_BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_GENERIC_READ: u32 = 0x12_0089;
const FILE_GENERIC_WRITE: u32 = 0x12_0116;
const FILE_GENERIC_EXECUTE: u32 = 0x12_00A0;
const FILE_ALL_ACCESS: u32 = 0x1F_01FF;
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_APPEND_DATA: u32 = 0x4;

const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;

const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x1;
const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x2;
const ERROR_LOCK_VIOLATION: u32 = 33;
const ERROR_NO_MORE_FILES: u32 = 18;

const FILE_ATTRIBUTE_DIRECTORY: u64 = 0x10;
const FILE_ATTRIBUTE_ARCHIVE: u64 = 0x20;
const FILE_ATTRIBUTE_REPARSE_POINT: u64 = 0x400;

const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;

/// What guest code hands over a name as: `char *` or `WCHAR *`.
#[derive(Clone, Copy)]
enum Text {
    Ansi,
    Wide,
}

/// Replaces `GENERIC_*` bits with the specific rights they stand for.
fn map_generic(access: u32) -> u32 {
    let mut mapped = access & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL);
    if access & GENERIC_READ != 0 {
        mapped |= FILE_GENERIC_READ;
    }
    if access & GENERIC_WRITE != 0 {
        mapped |= FILE_GENERIC_WRITE;
    }
    if access & GENERIC_EXECUTE != 0 {
        mapped |= FILE_GENERIC_EXECUTE;
    }
    if access & GENERIC_ALL != 0 {
        mapped |= FILE_ALL_ACCESS;
    }
    mapped
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

/// A host failure as the Windows error that best describes it. `missing` is
/// what "not found" means for the operation at hand.
fn error_of_file(kind: FileErrorKind, missing: u32) -> u32 {
    match kind {
        FileErrorKind::NotFound => missing,
        FileErrorKind::AlreadyExists => ERROR_ALREADY_EXISTS,
        FileErrorKind::Busy => ERROR_LOCK_VIOLATION,
        FileErrorKind::PermissionDenied | FileErrorKind::IsADirectory => ERROR_ACCESS_DENIED,
        FileErrorKind::NotADirectory => ERROR_PATH_NOT_FOUND,
        FileErrorKind::DirectoryNotEmpty => ERROR_DIR_NOT_EMPTY,
        FileErrorKind::InvalidInput => ERROR_INVALID_PARAMETER,
        FileErrorKind::ResourceExhausted => ERROR_DISK_FULL,
        FileErrorKind::Other => ERROR_GEN_FAILURE,
    }
}

fn read_path<H: Host>(state: &ProcessState<'_, H>, text: Text, ptr: usize) -> Result<String, u32> {
    if ptr == 0 {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let read = match text {
        Text::Ansi => read_ansi(state.host, ptr, MAX_PATH_CHARS),
        Text::Wide => read_wide(state.host, ptr, MAX_PATH_CHARS),
    };
    read.map_err(|e| match e {
        StringError::Unreadable => ERROR_NOACCESS,
        StringError::TooLong => ERROR_FILENAME_EXCED_RANGE,
    })
}

/// Where a Windows name leads.
enum Target {
    Device(Device),
    Path(AbsPath, Resolution),
}

/// Parses and resolves a Windows name against the process's drives and
/// current directory. The error is the Windows code for why it failed.
fn locate<H: Host>(state: &ProcessState<'_, H>, name: &str) -> Result<Target, u32> {
    let cwd = state.cwd.lock().expect("cwd mutex").clone();
    let parsed = parse(name, &cwd).map_err(|e| match e {
        PathError::Empty => ERROR_PATH_NOT_FOUND,
        PathError::InvalidName => ERROR_INVALID_NAME,
        PathError::NameTooLong => ERROR_FILENAME_EXCED_RANGE,
        PathError::Unsupported("UNC path") => ERROR_BAD_NETPATH,
        PathError::Unsupported(_) => ERROR_NOT_SUPPORTED,
    })?;
    match parsed {
        Parsed::Device(device) => Ok(Target::Device(device)),
        Parsed::Path(path) => {
            let resolved = resolve(&state.namespace, state.host, &path);
            let resolution = resolved.map_err(|e| match e {
                ResolveError::NoSuchDrive | ResolveError::PathNotFound => ERROR_PATH_NOT_FOUND,
                ResolveError::InvalidName => ERROR_INVALID_NAME,
                ResolveError::Host(e) => error_of_file(e.kind, ERROR_PATH_NOT_FOUND),
            })?;
            Ok(Target::Path(path, resolution))
        }
    }
}

/// Looks up `handle` as a file, and runs `use_file` with it and the access
/// the handle grants. `Err` is the Windows code.
fn with_file<H: Host, R>(
    state: &ProcessState<'_, H>,
    handle: u64,
    use_file: impl FnOnce(&File, u32) -> R,
) -> Result<R, u32> {
    let resolved = state.resolve(handle).ok_or(ERROR_INVALID_HANDLE)?;
    let file = resolved
        .object
        .object()
        .as_any()
        .downcast_ref::<File>()
        .ok_or(ERROR_INVALID_HANDLE)?;
    Ok(use_file(file, resolved.access))
}

/// Reads the byte offset stored in an OVERLAPPED structure (the Offset and
/// OffsetHigh fields at byte 16) and combines the low/high length words.
fn overlapped_range<H: Host>(
    state: &ProcessState<'_, H>,
    overlapped: usize,
    low_length: u32,
    high_length: u32,
) -> Result<(u64, u64), u32> {
    let address = overlapped.checked_add(16).ok_or(ERROR_INVALID_PARAMETER)?;
    if overlapped == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut bytes = [0u8; 8];
    state
        .host
        .read(address, &mut bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    let offset = u64::from(u32::from_le_bytes(bytes[..4].try_into().unwrap()))
        | (u64::from(u32::from_le_bytes(bytes[4..].try_into().unwrap())) << 32);
    let length = u64::from(low_length) | (u64::from(high_length) << 32);
    Ok((offset, length))
}

fn lock_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, extended: bool) {
    let (offset, length, exclusive, wait) = if extended {
        let flags = call.u64(1) as u32;
        if flags & !(LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK) != 0 || call.u64(2) != 0 {
            return fail(state, call, 0, ERROR_INVALID_PARAMETER);
        }
        match overlapped_range(
            state,
            call.u64(5) as usize,
            call.u64(3) as u32,
            call.u64(4) as u32,
        ) {
            Ok((offset, length)) => (
                offset,
                length,
                flags & LOCKFILE_EXCLUSIVE_LOCK != 0,
                flags & LOCKFILE_FAIL_IMMEDIATELY == 0,
            ),
            Err(code) => return fail(state, call, 0, code),
        }
    } else {
        (
            u64::from(call.u64(1) as u32) | (u64::from(call.u64(2) as u32) << 32),
            u64::from(call.u64(3) as u32) | (u64::from(call.u64(4) as u32) << 32),
            true,
            true,
        )
    };
    if length == 0 {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER);
    }
    let result = with_file(state, call.u64(0), |file, _| {
        file.lock_range(offset, length, exclusive, wait)
    });
    match result {
        Ok(Ok(())) => call.set_return_u64(1),
        Ok(Err(error)) => fail(
            state,
            call,
            0,
            error_of_file(error.kind, ERROR_LOCK_VIOLATION),
        ),
        Err(code) => fail(state, call, 0, code),
    }
}

fn unlock_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, extended: bool) {
    let (offset, length) = if extended {
        match overlapped_range(
            state,
            call.u64(4) as usize,
            call.u64(2) as u32,
            call.u64(3) as u32,
        ) {
            Ok(range) => range,
            Err(code) => return fail(state, call, 0, code),
        }
    } else {
        (
            u64::from(call.u64(1) as u32) | (u64::from(call.u64(2) as u32) << 32),
            u64::from(call.u64(3) as u32) | (u64::from(call.u64(4) as u32) << 32),
        )
    };
    if length == 0 {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER);
    }
    let result = with_file(state, call.u64(0), |file, _| {
        file.unlock_range(offset, length)
    });
    match result {
        Ok(Ok(())) => call.set_return_u64(1),
        Ok(Err(error)) => fail(
            state,
            call,
            0,
            error_of_file(error.kind, ERROR_LOCK_VIOLATION),
        ),
        Err(code) => fail(state, call, 0, code),
    }
}

/// Checks the first and last byte of `[addr, addr+len)` can be read and
/// written back. Not exhaustive, but it catches a null, wild or
/// too-short buffer before any file position moves.
fn probe_writable<H: Host>(state: &ProcessState<'_, H>, addr: usize, len: usize) -> bool {
    state.space.try_probe_writable(addr, len) || state.host.probe_writable(addr, len).is_ok()
}

fn probe_readable<H: Host>(state: &ProcessState<'_, H>, addr: usize, len: usize) -> bool {
    let probe = |at: usize| state.host.read(at, &mut [0u8; 1]).is_ok();
    len == 0 || (probe(addr) && probe(addr + len - 1))
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (function, text) in [("CreateFileA", Text::Ansi), ("CreateFileW", Text::Wide)] {
        let s = state.clone();
        registry.register(
            FILE_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            7,
            move |call| create_file(&s, call, text),
        );
    }
    for (function, text) in [
        ("GetLongPathNameA", Text::Ansi),
        ("GetLongPathNameW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            "DIRECTORY.LONG_PATH.GET",
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let input = match read_path(&s, text, call.u64(0) as usize) {
                    Ok(value) => value,
                    Err(_) => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                };
                let encoded = match text {
                    Text::Ansi => input.as_bytes().to_vec(),
                    Text::Wide => input.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                };
                let char_len = if matches!(text, Text::Wide) {
                    encoded.len() / 2
                } else {
                    encoded.len()
                };
                if call.u64(2) as usize <= char_len {
                    return call.set_return_u64((char_len + 1) as u64);
                }
                let output = call.u64(1) as usize;
                if output == 0 {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let mut bytes = encoded;
                bytes.resize(
                    bytes.len() + if matches!(text, Text::Wide) { 2 } else { 1 },
                    0,
                );
                if s.host.write(output, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(char_len as u64);
            },
        );
    }
    let s = state.clone();
    registry.register(
        FILE_READ,
        Evidence::Documented,
        DLLS,
        "ReadFile",
        5,
        move |call| read_file(&s, call),
    );
    let s = state.clone();
    registry.register(
        FILE_WRITE,
        Evidence::Documented,
        DLLS,
        "WriteFile",
        5,
        move |call| write_file(&s, call),
    );
    for (name, extended) in [("LockFile", false), ("LockFileEx", true)] {
        let s = state.clone();
        registry.register(
            "FILE.LOCK",
            Evidence::Documented,
            DLLS,
            name,
            if extended { 6 } else { 5 },
            move |call| lock_file(&s, call, extended),
        );
    }
    for (name, extended) in [("UnlockFile", false), ("UnlockFileEx", true)] {
        let s = state.clone();
        registry.register(
            "FILE.UNLOCK",
            Evidence::Documented,
            DLLS,
            name,
            5,
            move |call| unlock_file(&s, call, extended),
        );
    }
    let s = state.clone();
    registry.register(
        FILE_SEEK,
        Evidence::Documented,
        DLLS,
        "SetFilePointerEx",
        4,
        move |call| set_file_pointer_ex(&s, call),
    );
    let s = state.clone();
    registry.register(
        FILE_SEEK,
        Evidence::Documented,
        DLLS,
        "SetFilePointer",
        4,
        move |call| set_file_pointer(&s, call),
    );
    let s = state.clone();
    registry.register(
        FILE_SIZE,
        Evidence::Documented,
        DLLS,
        "GetFileSizeEx",
        2,
        move |call| get_file_size_ex(&s, call),
    );
    let s = state.clone();
    registry.register(
        FILE_SIZE,
        Evidence::Documented,
        DLLS,
        "GetFileSize",
        2,
        move |call| get_file_size(&s, call),
    );
    let s = state.clone();
    registry.register(
        FILE_SET_END,
        Evidence::Documented,
        DLLS,
        "SetEndOfFile",
        1,
        move |call| {
            let handle = call.u64(0);
            match with_file(&s, handle, |f, access| {
                if access & (FILE_WRITE_DATA | FILE_APPEND_DATA) == 0 {
                    return Err(ERROR_ACCESS_DENIED);
                }
                f.set_end_of_file()
                    .map_err(|e| error_of_file(e.kind, ERROR_GEN_FAILURE))
            }) {
                Ok(Ok(())) => call.set_return_u64(1),
                Ok(Err(code)) | Err(code) => fail(&s, call, 0, code),
            }
        },
    );
    let s = state.clone();
    registry.register(
        FILE_FLUSH,
        Evidence::Documented,
        DLLS,
        "FlushFileBuffers",
        1,
        move |call| {
            let handle = call.u64(0);
            match with_file(&s, handle, |f, access| {
                if access & (FILE_WRITE_DATA | FILE_APPEND_DATA) == 0 {
                    return Err(ERROR_ACCESS_DENIED);
                }
                f.flush()
                    .map_err(|e| error_of_file(e.kind, ERROR_GEN_FAILURE))
            }) {
                Ok(Ok(())) => call.set_return_u64(1),
                Ok(Err(code)) | Err(code) => fail(&s, call, 0, code),
            }
        },
    );
    let s = state.clone();
    registry.register(
        FILE_TYPE,
        Evidence::Documented,
        DLLS,
        "GetFileType",
        1,
        move |call| {
            // FILE_TYPE_UNKNOWN (0) with a last error for a handle that is not
            // a file (documented for an invalid handle).
            match with_file(&s, call.u64(0), |f, _| match f.kind() {
                FileKind::Disk => 1,
                FileKind::Char | FileKind::Null => 2,
                FileKind::Pipe => 3,
            }) {
                Ok(kind) => call.set_return_u64(kind),
                Err(code) => fail(&s, call, 0, code),
            }
        },
    );
    let s = state.clone();
    registry.register(
        FILE_ATTRIBUTES_GET,
        Evidence::Documented,
        DLLS,
        "GetFileInformationByHandle",
        2,
        move |call| {
            let output = call.u64(1) as usize;
            if output == 0 {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            match with_file(&s, call.u64(0), |_, _| Ok(())) {
                Ok(Ok(())) => {
                    let mut info = [0u8; 52];
                    info[0..4].copy_from_slice(&FILE_ATTRIBUTE_ARCHIVE.to_le_bytes());
                    if s.host.write(output, &info).is_ok() {
                        call.set_return_u64(1);
                    } else {
                        fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                    }
                }
                Ok(Err(code)) | Err(code) => fail(&s, call, 0, code),
            }
        },
    );
    for (function, text) in [("DeleteFileA", Text::Ansi), ("DeleteFileW", Text::Wide)] {
        let s = state.clone();
        registry.register(
            FILE_DELETE,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| delete_file(&s, call, text),
        );
    }
    for (function, text) in [
        ("GetFileAttributesA", Text::Ansi),
        ("GetFileAttributesW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            FILE_ATTRIBUTES_GET,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| get_file_attributes(&s, call, text),
        );
    }
    for (function, text) in [
        ("SetFileAttributesA", Text::Ansi),
        ("SetFileAttributesW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            FILE_ATTRIBUTES_SET,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| set_file_attributes(&s, call, text),
        );
    }
    for (function, text) in [
        ("GetFileAttributesExA", Text::Ansi),
        ("GetFileAttributesExW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            FILE_ATTRIBUTES_GET,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| get_file_attributes_ex(&s, call, text),
        );
    }
    for (function, text, arity, data_arg) in [
        ("FindFirstFileA", Text::Ansi, 2, 1),
        ("FindFirstFileW", Text::Wide, 2, 1),
        ("FindFirstFileExA", Text::Ansi, 6, 2),
        ("FindFirstFileExW", Text::Wide, 6, 2),
    ] {
        let s = state.clone();
        registry.register(
            "FILE.FIND.FIRST",
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| find_first(&s, call, text, data_arg),
        );
    }
    let s = state.clone();
    registry.register(
        "FILE.FIND.CLOSE",
        Evidence::Documented,
        DLLS,
        "FindClose",
        1,
        move |call| find_close(&s, call),
    );
    for (function, text) in [("FindNextFileA", Text::Ansi), ("FindNextFileW", Text::Wide)] {
        let s = state.clone();
        registry.register(
            "FILE.FIND.NEXT",
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| find_next(&s, call, text),
        );
    }
    for (function, text) in [
        ("CreateDirectoryA", Text::Ansi),
        ("CreateDirectoryW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            DIRECTORY_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| create_directory(&s, call, text),
        );
    }
    for (function, text) in [
        ("RemoveDirectoryA", Text::Ansi),
        ("RemoveDirectoryW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            DIRECTORY_REMOVE,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| remove_directory(&s, call, text),
        );
    }
    for (function, text) in [
        ("GetCurrentDirectoryA", Text::Ansi),
        ("GetCurrentDirectoryW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            DIRECTORY_CURRENT_GET,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| get_current_directory(&s, call, text),
        );
    }
    for (function, text) in [
        ("SetCurrentDirectoryA", Text::Ansi),
        ("SetCurrentDirectoryW", Text::Wide),
    ] {
        let s = state.clone();
        registry.register(
            DIRECTORY_CURRENT_SET,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| set_current_directory(&s, call, text),
        );
        if function.ends_with('W') {
            let s = state.clone();
            registry.register(
                DIRECTORY_CURRENT_GET,
                Evidence::Documented,
                DLLS,
                "GetFullPathNameW",
                4,
                move |call| {
                    let input = match read_wide(s.host, call.u64(0) as usize, MAX_PATH_CHARS) {
                        Ok(value) => value,
                        Err(_) => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                    };
                    let cwd = s.cwd.lock().expect("cwd mutex").clone();
                    let path = match parse(&input, &cwd) {
                        Ok(Parsed::Path(path)) => path.to_windows(),
                        _ => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                    };
                    let units: Vec<u16> = path.encode_utf16().collect();
                    // GetFullPathNameW's second argument is the buffer
                    // capacity; the third argument is the output buffer.
                    let capacity = call.u64(1) as usize;
                    if capacity <= units.len() {
                        return call.set_return_u64((units.len() + 1) as u64);
                    }
                    let output = call.u64(2) as usize;
                    if output == 0 {
                        return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                    }
                    let bytes: Vec<u8> = units
                        .iter()
                        .copied()
                        .flat_map(u16::to_le_bytes)
                        .chain([0, 0])
                        .collect();
                    if s.host.write(output, &bytes).is_err() {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    }
                    let file_name = path.rfind('\\').map_or(0, |index| index + 1);
                    if call.u64(3) != 0 {
                        let part = (output + file_name * 2).to_le_bytes();
                        if s.host.write(call.u64(3) as usize, &part).is_err() {
                            return fail(&s, call, 0, ERROR_NOACCESS);
                        }
                    }
                    call.set_return_u64(units.len() as u64);
                },
            );
        }
    }
    let s = state.clone();
    registry.register(
        "DIRECTORY.TEMP.GET",
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "GetTempPathW",
        2,
        move |call| {
            let capacity = call.u64(0) as usize;
            let output = call.u64(1) as usize;
            let mut path = s
                .env_get("TMP")
                .filter(|value| !value.is_empty())
                .or_else(|| s.env_get("TEMP").filter(|value| !value.is_empty()))
                .unwrap_or_else(|| "C:\\Temp\\".to_string());
            if !path.ends_with(['\\', '/']) {
                path.push('\\');
            }
            let units: Vec<u16> = path.encode_utf16().collect();
            if capacity <= units.len() {
                return call.set_return_u64((units.len() + 1) as u64);
            }
            if output == 0 {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            let bytes: Vec<u8> = units
                .iter()
                .copied()
                .flat_map(u16::to_le_bytes)
                .chain([0, 0])
                .collect();
            if s.host.write(output, &bytes).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(units.len() as u64);
        },
    );
    let s = state.clone();
    registry.register(
        STDIO_GET,
        Evidence::Documented,
        DLLS,
        "GetStdHandle",
        1,
        move |call| {
            let slot = match call.u64(0) as u32 {
                STD_INPUT_HANDLE => 0,
                STD_OUTPUT_HANDLE => 1,
                STD_ERROR_HANDLE => 2,
                _ => return fail(&s, call, INVALID_HANDLE_VALUE, ERROR_INVALID_HANDLE),
            };
            call.set_return_u64(s.std_handles.lock().expect("std handles mutex")[slot]);
        },
    );
    for function in [
        "ReadConsoleA",
        "ReadConsoleW",
        "WriteConsoleA",
        "WriteConsoleW",
    ] {
        let s = state.clone();
        registry.register(
            STDIO_GET,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                if call.u64(4) != 0 {
                    let _ = s.host.write(call.u64(4) as usize, &0u32.to_le_bytes());
                }
                fail(&s, call, 0, ERROR_INVALID_HANDLE);
            },
        );
    }
    let s = state.clone();
    registry.register(
        STDIO_GET,
        Evidence::Documented,
        DLLS,
        "PeekNamedPipe",
        6,
        move |call| {
            for index in [3usize, 4, 5] {
                let pointer = call.u64(index) as usize;
                if pointer != 0 && s.host.write(pointer, &0u32.to_le_bytes()).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            fail(&s, call, 0, ERROR_INVALID_HANDLE);
        },
    );
    let s = state.clone();
    registry.register(
        STDIO_SET,
        Evidence::Documented,
        DLLS,
        "SetStdHandle",
        2,
        move |call| {
            let slot = match call.u64(0) as u32 {
                STD_INPUT_HANDLE => 0,
                STD_OUTPUT_HANDLE => 1,
                STD_ERROR_HANDLE => 2,
                _ => return fail(&s, call, 0, ERROR_INVALID_HANDLE),
            };
            s.std_handles.lock().expect("std handles mutex")[slot] = call.u64(1);
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        STDIO_GET,
        Evidence::Documented,
        DLLS,
        "GetConsoleMode",
        2,
        move |call| {
            let handle = call.u64(0);
            let is_standard = s
                .std_handles
                .lock()
                .expect("std handles mutex")
                .contains(&handle);
            if !is_standard || call.u64(1) == 0 {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let mode: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0008;
            if s.host
                .write(call.u64(1) as usize, &mode.to_le_bytes())
                .is_err()
            {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            call.set_return_u64(1);
        },
    );
    for function in ["GetConsoleOutputCP"] {
        registry.register(
            STDIO_GET,
            Evidence::Documented,
            DLLS,
            function,
            0,
            |_call| _call.set_return_u64(1252),
        );
    }
}

// ---- CreateFile -------------------------------------------------------------

fn create_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let name_ptr = call.u64(0) as usize;
    let access = map_generic(call.u64(1) as u32);
    let attributes_ptr = call.u64(3) as usize;
    let disposition = call.u64(4) as u32;
    let flags = call.u64(5) as u32;
    let bad = |call: &mut ImportCall, code| fail(state, call, INVALID_HANDLE_VALUE, code);

    let name = match read_path(state, text, name_ptr) {
        Ok(n) => n,
        Err(code) => return bad(call, code),
    };
    let inherit = match super::event::inherit_flag(state, attributes_ptr) {
        Ok(v) => v,
        Err(code) => {
            return bad(call, code);
        }
    };
    if !(CREATE_NEW..=TRUNCATE_EXISTING).contains(&disposition) {
        return bad(call, ERROR_INVALID_PARAMETER);
    }
    // Delete-on-close changes handle lifetime semantics, which are not
    // implemented.
    if flags & FILE_FLAG_DELETE_ON_CLOSE != 0 {
        return bad(call, ERROR_NOT_SUPPORTED);
    }
    let writes = access & (FILE_WRITE_DATA | FILE_APPEND_DATA) != 0;
    if disposition == TRUNCATE_EXISTING && !writes {
        return bad(call, ERROR_INVALID_PARAMETER);
    }

    let target = match locate(state, &name) {
        Ok(t) => t,
        Err(code) => return bad(call, code),
    };
    let (host_file, display, already_existed) = match target {
        Target::Device(device) => {
            let reads = access & FILE_READ_DATA != 0;
            let file = match device {
                Device::Null => state.host.null(),
                Device::ConsoleIn => state.host.stdio(Stdio::In),
                Device::ConsoleOut => state.host.stdio(Stdio::Out),
                Device::Console if reads && !writes => state.host.stdio(Stdio::In),
                Device::Console => state.host.stdio(Stdio::Out),
            };
            (file, name.clone(), false)
        }
        Target::Path(path, resolution) => {
            if resolution.existing == Some(EntryKind::Directory) {
                // A directory can only be opened with backup semantics, and
                // directory handles are not implemented.
                let code = if flags & FILE_FLAG_BACKUP_SEMANTICS == 0 {
                    ERROR_ACCESS_DENIED
                } else {
                    ERROR_NOT_SUPPORTED
                };
                return bad(call, code);
            }
            if path.trailing_separator {
                return bad(call, ERROR_INVALID_NAME);
            }
            let exists = resolution.existing.is_some();
            let mode = match disposition {
                CREATE_NEW => {
                    if exists {
                        return bad(call, ERROR_FILE_EXISTS);
                    }
                    OpenMode {
                        create_new: true,
                        ..Default::default()
                    }
                }
                CREATE_ALWAYS => OpenMode {
                    create: true,
                    truncate: true,
                    ..Default::default()
                },
                OPEN_ALWAYS => OpenMode {
                    create: true,
                    ..Default::default()
                },
                OPEN_EXISTING => {
                    if !exists {
                        return bad(call, ERROR_FILE_NOT_FOUND);
                    }
                    OpenMode::default()
                }
                _ => {
                    // TRUNCATE_EXISTING
                    if !exists {
                        return bad(call, ERROR_FILE_NOT_FOUND);
                    }
                    OpenMode {
                        truncate: true,
                        ..Default::default()
                    }
                }
            };
            let mode = OpenMode {
                read: access & FILE_READ_DATA != 0,
                write: writes,
                ..mode
            };
            let display = path.to_windows();
            match state.host.open(&resolution.host, mode) {
                Ok(f) => (f, display, exists),
                Err(e) => {
                    return bad(call, error_of_file(e.kind, ERROR_FILE_NOT_FOUND));
                }
            }
        }
    };

    // Documented: with CREATE_ALWAYS or OPEN_ALWAYS the last error says
    // whether the file was already there, even on success.
    if disposition == CREATE_ALWAYS || disposition == OPEN_ALWAYS {
        state.set_last_error(if already_existed {
            ERROR_ALREADY_EXISTS
        } else {
            0
        });
    }
    let append = access & FILE_APPEND_DATA != 0 && access & FILE_WRITE_DATA == 0;
    let object = state
        .objects
        .create(Arc::new(File::new(host_file, append, display)));
    let handle = state.handles.insert(
        object,
        access,
        HandleAttributes {
            inherit,
            protect_from_close: false,
        },
    );
    call.set_return_u64(handle);
}

// ---- ReadFile / WriteFile ---------------------------------------------------

fn read_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, buffer, count) = (
        call.u64(0),
        call.u64(1) as usize,
        call.u64(2) as u32 as usize,
    );
    let (read_out, overlapped) = (call.u64(3) as usize, call.u64(4) as usize);
    if read_out == 0 && overlapped == 0 {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER);
    }
    if (read_out != 0 && !probe_writable(state, read_out, 4))
        || !probe_writable(state, buffer, count)
    {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    // A non-null lpOverlapped on a handle opened without
    // FILE_FLAG_OVERLAPPED is not asynchronous I/O: real Windows reads its
    // Offset/OffsetHigh fields and performs an ordinary, synchronous
    // positioned read at that byte offset (verified against MSDN's
    // ReadFile docs and Raymond Chen's "the seek-and-read combo"; SQLite's
    // Windows VFS relies on exactly this to avoid a separate
    // SetFilePointer call). hEvent is ignored.
    let offset = if overlapped != 0 {
        match overlapped_range(state, overlapped, count as u32, 0) {
            Ok((offset, _)) => Some(offset),
            Err(code) => return fail(state, call, 0, code),
        }
    } else {
        None
    };

    let outcome = with_file(state, handle, |file, access| {
        // Documented: a handle opened without read access cannot read.
        if access & FILE_READ_DATA == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if let Some(offset) = offset {
            if !file.seekable() {
                return Err(ERROR_INVALID_FUNCTION);
            }
            if offset > i64::MAX as u64 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            // A zero-byte positioned read still moves the synchronous file
            // pointer to its requested offset.
            if count == 0 {
                file.seek(offset as i64, SeekMethod::Begin)
                    .map_err(|_| ERROR_INVALID_PARAMETER)?;
            }
        }
        let total = READ_BUFFER.with(|scratch| {
            let mut chunk = scratch.borrow_mut();
            chunk.resize(count.min(CHUNK), 0);
            let mut total = 0;
            while total < count {
                let want = (count - total).min(chunk.len());
                let read = if let Some(offset) = offset {
                    let read_offset = offset
                        .checked_add(total as u64)
                        .ok_or(ERROR_INVALID_PARAMETER)?;
                    file.read_at_and_advance(read_offset, &mut chunk[..want])
                } else {
                    file.read(&mut chunk[..want])
                };
                let got = read.map_err(|e| error_of_file(e.kind, ERROR_GEN_FAILURE))?;
                if got == 0 {
                    break; // end of file: success with fewer bytes (or none)
                }
                let destination = buffer + total;
                if !state.space.try_write(destination, &chunk[..got])
                    && state.host.write(destination, &chunk[..got]).is_err()
                {
                    return Err(ERROR_NOACCESS);
                }
                total += got;
                // A stream returns what it has; a file is read until full or
                // exhausted.
                if !file.seekable() || got < want {
                    break;
                }
            }
            Ok::<usize, u32>(total)
        })?;
        Ok(total)
    });
    match outcome {
        Ok(Ok(total)) => {
            if read_out != 0 {
                let _ = state.host.write(read_out, &(total as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        }
        Ok(Err(code)) | Err(code) => fail(state, call, 0, code),
    }
}

fn write_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, buffer, count) = (
        call.u64(0),
        call.u64(1) as usize,
        call.u64(2) as u32 as usize,
    );
    let (written_out, overlapped) = (call.u64(3) as usize, call.u64(4) as usize);
    if written_out == 0 && overlapped == 0 {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER);
    }
    if (written_out != 0 && !probe_writable(state, written_out, 4))
        || !probe_readable(state, buffer, count)
    {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    // See the matching comment in `read_file`: a non-null lpOverlapped on a
    // synchronous handle is a positioned write, not asynchronous I/O.
    let offset = if overlapped != 0 {
        match overlapped_range(state, overlapped, count as u32, 0) {
            Ok((offset, _)) => Some(offset),
            Err(code) => return fail(state, call, 0, code),
        }
    } else {
        None
    };

    let outcome = with_file(state, handle, |file, access| {
        if access & (FILE_WRITE_DATA | FILE_APPEND_DATA) == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if let Some(offset) = offset {
            if !file.seekable() {
                return Err(ERROR_INVALID_FUNCTION);
            }
            file.seek(offset as i64, SeekMethod::Begin)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
        }
        let mut chunk = vec![0u8; count.min(CHUNK)];
        let mut total = 0;
        while total < count {
            let n = (count - total).min(chunk.len());
            if state.host.read(buffer + total, &mut chunk[..n]).is_err() {
                return Err(ERROR_NOACCESS);
            }
            // A stream may take part of a write; keep going until it is all
            // written, as a blocking Windows write does.
            let mut done = 0;
            while done < n {
                let wrote = file
                    .write(&chunk[done..n])
                    .map_err(|e| error_of_file(e.kind, ERROR_GEN_FAILURE))?;
                if wrote == 0 {
                    return Err(ERROR_GEN_FAILURE);
                }
                done += wrote;
            }
            total += n;
        }
        Ok(total)
    });
    match outcome {
        Ok(Ok(total)) => {
            if written_out != 0 {
                let _ = state.host.write(written_out, &(total as u32).to_le_bytes());
            }
            call.set_return_u64(1);
        }
        Ok(Err(code)) | Err(code) => fail(state, call, 0, code),
    }
}

// ---- positions and sizes ----------------------------------------------------

fn seek_method(method: u32) -> Option<SeekMethod> {
    match method {
        0 => Some(SeekMethod::Begin),
        1 => Some(SeekMethod::Current),
        2 => Some(SeekMethod::End),
        _ => None,
    }
}

fn seek<H: Host>(
    state: &ProcessState<'_, H>,
    handle: u64,
    distance: i64,
    method: u32,
) -> Result<u64, u32> {
    let method = seek_method(method).ok_or(ERROR_INVALID_PARAMETER)?;
    with_file(state, handle, |file, _| {
        file.seek(distance, method).map_err(|e| match e {
            SeekError::Negative => ERROR_NEGATIVE_SEEK,
            SeekError::NotSeekable => ERROR_INVALID_FUNCTION,
            SeekError::Host(e) => error_of_file(e.kind, ERROR_GEN_FAILURE),
        })
    })?
}

fn set_file_pointer_ex<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, distance) = (call.u64(0), call.u64(1) as i64);
    let (new_out, method) = (call.u64(2) as usize, call.u64(3) as u32);
    if new_out != 0 && !probe_writable(state, new_out, 8) {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    match seek(state, handle, distance, method) {
        Ok(position) => {
            if new_out != 0 {
                let _ = state.host.write(new_out, &position.to_le_bytes());
            }
            call.set_return_u64(1);
        }
        Err(code) => fail(state, call, 0, code),
    }
}

fn set_file_pointer<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, low) = (call.u64(0), call.u64(1) as u32 as i32);
    let (high_ptr, method) = (call.u64(2) as usize, call.u64(3) as u32);
    // With no high part the distance is the signed low part; with one, the
    // two form a signed 64-bit distance.
    let distance = if high_ptr == 0 {
        i64::from(low)
    } else {
        let mut high = [0u8; 4];
        if state.host.read(high_ptr, &mut high).is_err() {
            return fail(state, call, INVALID_SET_FILE_POINTER, ERROR_NOACCESS);
        }
        (i64::from(i32::from_le_bytes(high)) << 32) | i64::from(low as u32)
    };
    match seek(state, handle, distance, method) {
        Ok(position) => {
            if high_ptr != 0 {
                let _ = state
                    .host
                    .write(high_ptr, &((position >> 32) as u32).to_le_bytes());
            }
            // A low part of 0xFFFFFFFF is a valid answer, so success must
            // clear the error for the caller to tell it from failure.
            state.set_last_error(0);
            call.set_return_u64(position & 0xFFFF_FFFF);
        }
        Err(code) => fail(state, call, INVALID_SET_FILE_POINTER, code),
    }
}

fn file_size<H: Host>(state: &ProcessState<'_, H>, handle: u64) -> Result<u64, u32> {
    with_file(state, handle, |file, _| {
        file.size().map_err(|e| match e.kind {
            FileErrorKind::Other => ERROR_INVALID_FUNCTION,
            kind => error_of_file(kind, ERROR_GEN_FAILURE),
        })
    })?
}

fn get_file_size_ex<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, out) = (call.u64(0), call.u64(1) as usize);
    if !probe_writable(state, out, 8) {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    match file_size(state, handle) {
        Ok(size) => {
            let _ = state.host.write(out, &size.to_le_bytes());
            call.set_return_u64(1);
        }
        Err(code) => fail(state, call, 0, code),
    }
}

fn get_file_size<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (handle, high_ptr) = (call.u64(0), call.u64(1) as usize);
    if high_ptr != 0 && !probe_writable(state, high_ptr, 4) {
        return fail(state, call, INVALID_SET_FILE_POINTER, ERROR_NOACCESS);
    }
    match file_size(state, handle) {
        Ok(size) => {
            if high_ptr != 0 {
                let _ = state
                    .host
                    .write(high_ptr, &((size >> 32) as u32).to_le_bytes());
            }
            state.set_last_error(0);
            call.set_return_u64(size & 0xFFFF_FFFF);
        }
        Err(code) => fail(state, call, INVALID_SET_FILE_POINTER, code),
    }
}

// ---- names: delete, attributes, directories ---------------------------------

fn path_target<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    text: Text,
    failure: u64,
) -> Option<(AbsPath, Resolution)> {
    let name = match read_path(state, text, call.u64(0) as usize) {
        Ok(n) => n,
        Err(code) => {
            fail(state, call, failure, code);
            return None;
        }
    };
    match locate(state, &name) {
        Ok(Target::Path(path, resolution)) => Some((path, resolution)),
        // A device name is not a file that can be deleted or listed.
        Ok(Target::Device(_)) => {
            fail(state, call, failure, ERROR_FILE_NOT_FOUND);
            None
        }
        Err(code) => {
            fail(state, call, failure, code);
            None
        }
    }
}

fn delete_file<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((path, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    let code = match resolution.existing {
        None => ERROR_FILE_NOT_FOUND,
        Some(EntryKind::Directory) => ERROR_ACCESS_DENIED,
        Some(EntryKind::File) if path.trailing_separator => ERROR_INVALID_NAME,
        Some(EntryKind::File) => match state.host.remove_file(&resolution.host) {
            Ok(()) => return call.set_return_u64(1),
            Err(e) => error_of_file(e.kind, ERROR_FILE_NOT_FOUND),
        },
    };
    fail(state, call, 0, code);
}

fn get_file_attributes<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((path, resolution)) = path_target(state, call, text, INVALID_FILE_ATTRIBUTES) else {
        return;
    };
    match resolution.existing {
        None => fail(state, call, INVALID_FILE_ATTRIBUTES, ERROR_FILE_NOT_FOUND),
        Some(EntryKind::Directory) => call.set_return_u64(FILE_ATTRIBUTE_DIRECTORY),
        Some(EntryKind::File) if path.trailing_separator => {
            fail(state, call, INVALID_FILE_ATTRIBUTES, ERROR_INVALID_NAME)
        }
        Some(EntryKind::File) => call.set_return_u64(FILE_ATTRIBUTE_ARCHIVE),
    }
}

/// RootsMagic sets file flags during ordinary file handling. Tequila's
/// namespace currently derives attributes from the mapped host entry, so
/// accept a set request for an existing path without altering host metadata.
fn set_file_attributes<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((path, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    match resolution.existing {
        None => fail(state, call, 0, ERROR_FILE_NOT_FOUND),
        Some(EntryKind::File) if path.trailing_separator => {
            fail(state, call, 0, ERROR_INVALID_NAME)
        }
        Some(EntryKind::File | EntryKind::Directory) => call.set_return_u64(1),
    }
}

fn wildcard_match(pattern: &str, name: &str) -> bool {
    let pattern = if pattern == "*.*" { "*" } else { pattern };
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut i, mut j, mut star, mut retry) = (0, 0, None, 0);
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            i += 1;
            retry = j;
        } else if let Some(s) = star {
            retry += 1;
            j = retry;
            i = s + 1;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

fn write_find_data<H: Host>(
    state: &ProcessState<'_, H>,
    out: usize,
    text: Text,
    entry: &(String, bool, u64, bool),
) -> bool {
    let (name, directory, size, reparse_point) = entry;
    let wide = matches!(text, Text::Wide);
    let mut data = vec![0u8; if wide { 592 } else { 320 }];
    data[0..4].copy_from_slice(
        &((if *directory {
            FILE_ATTRIBUTE_DIRECTORY as u32
        } else {
            FILE_ATTRIBUTE_ARCHIVE as u32
        }) | if *reparse_point {
            FILE_ATTRIBUTE_REPARSE_POINT as u32
        } else {
            0
        })
        .to_le_bytes(),
    );
    data[28..32].copy_from_slice(&((*size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(*size as u32).to_le_bytes());
    if wide {
        for (index, unit) in name.encode_utf16().take(259).enumerate() {
            data[44 + index * 2..46 + index * 2].copy_from_slice(&unit.to_le_bytes());
        }
    } else {
        for (index, byte) in name.chars().take(259).enumerate() {
            data[44 + index] = if (byte as u32) <= 255 {
                byte as u8
            } else {
                b'?'
            };
        }
    }
    state.host.write(out, &data).is_ok()
}

fn find_first<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    text: Text,
    data_arg: usize,
) {
    let Some(pattern) = read_path(state, text, call.u64(0) as usize).ok() else {
        return fail(state, call, INVALID_HANDLE_VALUE, ERROR_INVALID_PARAMETER);
    };
    let out = call.u64(data_arg) as usize;
    let size = if matches!(text, Text::Wide) { 592 } else { 320 };
    if !probe_writable(state, out, size) {
        return fail(state, call, INVALID_HANDLE_VALUE, ERROR_NOACCESS);
    }
    let split = pattern.rfind(['\\', '/']);
    let (directory, mask) = match split {
        Some(index) => {
            let parent = &pattern[..index];
            (
                if parent.ends_with(':') {
                    format!("{parent}\\")
                } else if parent.is_empty() {
                    "\\".into()
                } else {
                    parent.into()
                },
                &pattern[index + 1..],
            )
        }
        None => (".".to_string(), pattern.as_str()),
    };
    let (dir_path, dir_resolution) = match locate(state, &directory) {
        Ok(Target::Path(path, resolution)) if resolution.existing == Some(EntryKind::Directory) => {
            (path, resolution)
        }
        Ok(_) => return fail(state, call, INVALID_HANDLE_VALUE, ERROR_PATH_NOT_FOUND),
        Err(code) => return fail(state, call, INVALID_HANDLE_VALUE, code),
    };
    let trace_scan = directory
        .to_ascii_lowercase()
        .contains("\\react_plus\\reactos\\output-mingw-amd64\\sdk\\lib\\vkd3d");
    let scan_started = Instant::now();
    if trace_scan {
        eprintln!(
            "FILE-FIND enter pattern={pattern:?} directory={directory:?} host={:?}",
            dir_resolution.host
        );
    }
    let names = match state.host.list_dir(&dir_resolution.host) {
        Ok(names) => names,
        Err(error) => {
            return fail(
                state,
                call,
                INVALID_HANDLE_VALUE,
                error_of_file(error.kind, ERROR_PATH_NOT_FOUND),
            )
        }
    };
    if trace_scan {
        eprintln!(
            "FILE-FIND listed directory={directory:?} names={} elapsed={:?}",
            names.len(),
            scan_started.elapsed()
        );
    }
    let mut entries = Vec::new();
    for name in names.into_iter().filter(|name| wildcard_match(mask, name)) {
        let mut child = dir_path.clone();
        child.components.push(name.clone());
        let host_child = dir_resolution.host.join(&name);
        // The directory has already been resolved inside the namespace, and
        // `name` came directly from that directory. For ordinary children we
        // can stat the joined host path directly. Resolving the full guest
        // path again repeated a case-insensitive lookup and several metadata
        // calls for every entry; RootsMagic recursively enumerates Documents,
        // so that multiplied into a long UI-blocking scan. Symlinks still go
        // through the full namespace resolver, which enforces the mapped-root
        // boundary before following them.
        let is_symlink = state.host.is_symlink(&host_child).ok() == Some(true);
        if !is_symlink {
            if let Ok(metadata) = state.host.stat(&host_child) {
                entries.push((
                    name,
                    metadata.kind == EntryKind::Directory,
                    metadata.size,
                    false,
                ));
            }
        } else if let Ok(resolution) = resolve(&state.namespace, state.host, &child) {
            if let Some(kind) = resolution.existing {
                let size = state
                    .host
                    .stat(&resolution.host)
                    .map(|m| m.size)
                    .unwrap_or(0);
                entries.push((name, kind == EntryKind::Directory, size, true));
            }
        }
    }
    entries.sort_by_key(|entry| entry.0.to_lowercase());
    if trace_scan {
        eprintln!(
            "FILE-FIND complete directory={directory:?} entries={} elapsed={:?}",
            entries.len(),
            scan_started.elapsed()
        );
    }
    let Some(first) = entries.first() else {
        return fail(state, call, INVALID_HANDLE_VALUE, ERROR_FILE_NOT_FOUND);
    };
    if !write_find_data(state, out, text, first) {
        return fail(state, call, INVALID_HANDLE_VALUE, ERROR_NOACCESS);
    }
    let handle = state
        .next_file_search
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state
        .file_searches
        .lock()
        .expect("file search mutex")
        .insert(handle, (entries, 1));
    call.set_return_u64(handle);
}

fn find_next<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let handle = call.u64(0);
    let out = call.u64(1) as usize;
    let size = if matches!(text, Text::Wide) { 592 } else { 320 };
    if !probe_writable(state, out, size) {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    let mut searches = state.file_searches.lock().expect("file search mutex");
    let Some((entries, index)) = searches.get_mut(&handle) else {
        return fail(state, call, 0, ERROR_INVALID_HANDLE);
    };
    if *index >= entries.len() {
        return fail(state, call, 0, ERROR_NO_MORE_FILES);
    }
    if !write_find_data(state, out, text, &entries[*index]) {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    *index += 1;
    call.set_return_u64(1);
}

fn find_close<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    if state
        .file_searches
        .lock()
        .expect("file search mutex")
        .remove(&call.u64(0))
        .is_some()
    {
        call.set_return_u64(1);
    } else {
        fail(state, call, 0, ERROR_INVALID_HANDLE);
    }
}

fn get_file_attributes_ex<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((path, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    let Some(kind) = resolution.existing else {
        return fail(state, call, 0, ERROR_FILE_NOT_FOUND);
    };
    if kind == EntryKind::File && path.trailing_separator {
        return fail(state, call, 0, ERROR_INVALID_NAME);
    }
    let attributes = match kind {
        EntryKind::Directory => FILE_ATTRIBUTE_DIRECTORY,
        EntryKind::File => FILE_ATTRIBUTE_ARCHIVE,
    };
    let size = match state.host.stat(&resolution.host) {
        Ok(metadata) if metadata.kind == kind => metadata.size,
        Ok(_) => return fail(state, call, 0, ERROR_FILE_NOT_FOUND),
        Err(error) => {
            return fail(
                state,
                call,
                0,
                error_of_file(error.kind, ERROR_FILE_NOT_FOUND),
            )
        }
    };
    // WIN32_FILE_ATTRIBUTE_DATA: attributes, three FILETIMEs, and the
    // high/low halves of the file size. The host abstraction does not expose
    // timestamps, so report zero FILETIMEs while preserving type and size.
    let mut data = [0u8; 36];
    data[..4].copy_from_slice(&(attributes as u32).to_le_bytes());
    data[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(size as u32).to_le_bytes());
    let output = call.u64(2) as usize;
    if output == 0 || state.host.write(output, &data).is_err() {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    state.set_last_error(0);
    call.set_return_u64(1);
}

fn create_directory<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((_, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    if resolution.existing.is_some() {
        return fail(state, call, 0, ERROR_ALREADY_EXISTS);
    }
    match state.host.create_dir(&resolution.host) {
        Ok(()) => call.set_return_u64(1),
        Err(e) => fail(state, call, 0, error_of_file(e.kind, ERROR_PATH_NOT_FOUND)),
    }
}

fn remove_directory<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((_, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    let code = match resolution.existing {
        None => ERROR_FILE_NOT_FOUND,
        Some(EntryKind::File) => ERROR_DIRECTORY,
        Some(EntryKind::Directory) => match state.host.remove_dir(&resolution.host) {
            Ok(()) => return call.set_return_u64(1),
            Err(e) => error_of_file(e.kind, ERROR_FILE_NOT_FOUND),
        },
    };
    fail(state, call, 0, code);
}

fn get_current_directory<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let (capacity, buffer) = (call.u64(0) as u32 as usize, call.u64(1) as usize);
    let cwd = state.cwd.lock().expect("cwd mutex").to_windows();
    let bytes: Vec<u8> = match text {
        Text::Ansi => cwd
            .chars()
            .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
            .collect(),
        Text::Wide => cwd.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    };
    let unit = match text {
        Text::Ansi => 1,
        Text::Wide => 2,
    };
    let length = bytes.len() / unit;
    // Documented: if the buffer is too small the result is the size needed,
    // including the terminator, and nothing is written.
    if capacity < length + 1 {
        return call.set_return_u64((length + 1) as u64);
    }
    let mut with_nul = bytes;
    with_nul.extend(std::iter::repeat_n(0u8, unit));
    if state.host.write(buffer, &with_nul).is_err() {
        return fail(state, call, 0, ERROR_NOACCESS);
    }
    call.set_return_u64(length as u64);
}

fn set_current_directory<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, text: Text) {
    let Some((path, resolution)) = path_target(state, call, text, 0) else {
        return;
    };
    match resolution.existing {
        Some(EntryKind::Directory) => {
            *state.cwd.lock().expect("cwd mutex") = tequila_fs::WinCwd {
                drive: path.drive,
                dir: path.components,
            };
            call.set_return_u64(1);
        }
        Some(EntryKind::File) => fail(state, call, 0, ERROR_DIRECTORY),
        None => fail(state, call, 0, ERROR_FILE_NOT_FOUND),
    }
}
