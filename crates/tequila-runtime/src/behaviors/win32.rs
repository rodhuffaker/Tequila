//! Windows constants and conventions shared by behavior adapters. The
//! adapters are where Windows vocabulary lives; the crates below them
//! (`tequila-memory` and friends) speak in Tequila's own types.

use tequila_host::Protection;
use tequila_memory::{HeapError, SpaceError};

pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_NOT_OWNER: u32 = 288;
pub const ERROR_TOO_MANY_POSTS: u32 = 298;
pub const ERROR_PATH_NOT_FOUND: u32 = 3;
pub const ERROR_INVALID_FUNCTION: u32 = 1;
pub const ERROR_BAD_NETPATH: u32 = 53;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_FILE_EXISTS: u32 = 80;
pub const ERROR_INVALID_NAME: u32 = 123;
pub const ERROR_DIR_NOT_EMPTY: u32 = 145;
pub const ERROR_NEGATIVE_SEEK: u32 = 131;
pub const ERROR_DISK_FULL: u32 = 112;
pub const ERROR_DIRECTORY: u32 = 267;
pub const ERROR_GEN_FAILURE: u32 = 31;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_NOACCESS: u32 = 998;
pub const ERROR_INVALID_ADDRESS: u32 = 487;
pub const ERROR_BAD_EXE_FORMAT: u32 = 193;
pub const ERROR_DLL_INIT_FAILED: u32 = 1114;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_NOCACHE: u32 = 0x200;
pub const PAGE_WRITECOMBINE: u32 = 0x400;

/// Turns a `PAGE_*` value into a host protection, or `None` if it is not
/// a single valid base protection this implementation supports for private
/// memory. Copy-on-write protections apply to mapped views only, and
/// guard pages are not implemented yet, so both are refused.
/// `PAGE_NOCACHE` and `PAGE_WRITECOMBINE` are accepted and have no effect.
pub fn protection_of(page: u32) -> Option<Protection> {
    let modifiers = PAGE_NOCACHE | PAGE_WRITECOMBINE;
    match page & !modifiers {
        PAGE_NOACCESS => Some(Protection::NONE),
        PAGE_READONLY => Some(Protection::READ),
        PAGE_READWRITE => Some(Protection::READ_WRITE),
        PAGE_EXECUTE => Some(Protection {
            read: false,
            write: false,
            execute: true,
        }),
        PAGE_EXECUTE_READ => Some(Protection::READ_EXECUTE),
        PAGE_EXECUTE_READWRITE => Some(Protection::READ_WRITE_EXECUTE),
        _ => None, // WRITECOPY, GUARD, several bases at once, unknown bits
    }
}

pub fn error_of_space(e: &SpaceError) -> u32 {
    match e {
        SpaceError::InvalidParameter => ERROR_INVALID_PARAMETER,
        SpaceError::InvalidAddress => ERROR_INVALID_ADDRESS,
        SpaceError::OutOfMemory | SpaceError::Host(_) => ERROR_NOT_ENOUGH_MEMORY,
    }
}

pub fn error_of_heap(e: &HeapError) -> u32 {
    match e {
        HeapError::InvalidHeap => ERROR_INVALID_HANDLE,
        HeapError::InvalidPointer | HeapError::InvalidParameter | HeapError::Undestroyable => {
            ERROR_INVALID_PARAMETER
        }
        HeapError::OutOfMemory | HeapError::TooLarge => ERROR_NOT_ENOUGH_MEMORY,
        HeapError::Space(e) => error_of_space(e),
        HeapError::Host(_) => ERROR_NOT_ENOUGH_MEMORY,
    }
}
