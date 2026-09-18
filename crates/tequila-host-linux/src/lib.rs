//! tequila-host-linux: the Linux implementation of `tequila-host`'s
//! [`HostMemory`] trait, built directly on `mmap`/`mprotect`/`munmap`.
//!
//! This is the only place in the crate where raw pointers and libc FFI
//! appear; everything above this crate deals exclusively in the safe,
//! host-neutral `tequila-host` API.

use std::io;
use std::ptr;

use tequila_host::{HostError, HostMemory, Protection};

/// The Linux host memory backend. Reservations are anonymous, private
/// `mmap` mappings; there is no per-instance state, so constructing one is
/// always cheap and infallible.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxHostMemory;

impl LinuxHostMemory {
    pub fn new() -> Self {
        Self
    }
}

fn to_prot_flags(protection: Protection) -> libc::c_int {
    let mut flags = libc::PROT_NONE;
    if protection.read {
        flags |= libc::PROT_READ;
    }
    if protection.write {
        flags |= libc::PROT_WRITE;
    }
    if protection.execute {
        flags |= libc::PROT_EXEC;
    }
    flags
}

impl HostMemory for LinuxHostMemory {
    fn reserve(&self, len: usize, preferred_base: Option<usize>) -> Result<usize, HostError> {
        if len == 0 {
            return Err(HostError::ReserveFailed {
                len,
                source: io::Error::from(io::ErrorKind::InvalidInput),
            });
        }

        // Try the preferred base first with MAP_FIXED_NOREPLACE so a busy
        // or non-canonical address fails this attempt rather than silently
        // clobbering an existing mapping; either way we fall back to an
        // unconstrained reservation, so a caller must compare the returned
        // address against its preference to know whether it was honored.
        if let Some(base) = preferred_base {
            let addr = base as *mut libc::c_void;
            let result = unsafe {
                libc::mmap(
                    addr,
                    len,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
                    -1,
                    0,
                )
            };
            if result != libc::MAP_FAILED && result == addr {
                return Ok(result as usize);
            }
        }

        let result = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if result == libc::MAP_FAILED {
            return Err(HostError::ReserveFailed {
                len,
                source: io::Error::last_os_error(),
            });
        }
        Ok(result as usize)
    }

    fn protect(&self, base: usize, len: usize, protection: Protection) -> Result<(), HostError> {
        let rc =
            unsafe { libc::mprotect(base as *mut libc::c_void, len, to_prot_flags(protection)) };
        if rc != 0 {
            return Err(HostError::ProtectFailed {
                base,
                len,
                source: io::Error::last_os_error(),
            });
        }
        Ok(())
    }

    unsafe fn release(&self, base: usize, len: usize) -> Result<(), HostError> {
        let rc = unsafe { libc::munmap(base as *mut libc::c_void, len) };
        if rc != 0 {
            return Err(HostError::ReleaseFailed {
                base,
                len,
                source: io::Error::last_os_error(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_protect_release_round_trip() {
        let host = LinuxHostMemory::new();
        let len = 3 * 0x1000;
        let base = host.reserve(len, None).expect("reserve should succeed");
        assert_ne!(base, 0);
        assert_eq!(base % 0x1000, 0, "mmap must return a page-aligned address");

        host.protect(base, len, Protection::READ_WRITE)
            .expect("protect should succeed");
        unsafe {
            ptr::write_bytes(base as *mut u8, 0xAB, len);
            assert_eq!(*(base as *const u8), 0xAB);
        }

        unsafe { host.release(base, len).expect("release should succeed") };
    }

    #[test]
    fn reserve_falls_back_when_preferred_base_unavailable() {
        let host = LinuxHostMemory::new();
        let len = 0x1000;
        // Address 4 is never a valid page-aligned mmap target; the backend
        // must still succeed by placing the reservation elsewhere.
        let base = host
            .reserve(len, Some(4))
            .expect("reserve should fall back, not fail");
        assert_ne!(base, 4);
        unsafe { host.release(base, len).expect("release should succeed") };
    }
}
