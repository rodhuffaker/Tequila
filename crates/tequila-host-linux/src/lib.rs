//! tequila-host-linux: the Linux implementation of `tequila-host`'s
//! [`HostMemory`] and [`HostFiles`](tequila_host::HostFiles) traits: memory
//! directly on `mmap`/`mprotect`/`munmap`, files on the standard library and
//! a little `libc` for the standard streams.
//!
//! This is the only place in the crate where raw pointers and libc FFI
//! appear; everything above this crate deals exclusively in the safe,
//! host-neutral `tequila-host` API.

use std::io;
use std::ptr;

use tequila_host::{HostError, HostMemory, Protection};

mod faults;
mod files;

/// The Linux host backend: memory through `mmap`, files through the
/// standard library and `libc`. Reservations are anonymous, private `mmap`
/// mappings. File pickers are enabled explicitly for interactive sessions.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxHost {
    pub(crate) interactive: bool,
}

impl LinuxHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_file_dialogs(mut self, enabled: bool) -> Self {
        self.interactive = enabled;
        self
    }
}

/// The name this type had when it only did memory.
pub type LinuxHostMemory = LinuxHost;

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

/// Turns a `process_vm_readv`/`writev` result into a whole-or-nothing
/// success: a short transfer means part of the range was inaccessible.
fn finish_access(n: isize, addr: usize, len: usize, write: bool) -> Result<(), HostError> {
    if n < 0 {
        return Err(HostError::AccessFailed {
            addr,
            len,
            write,
            source: io::Error::last_os_error(),
        });
    }
    if n as usize != len {
        return Err(HostError::AccessFailed {
            addr,
            len,
            write,
            source: io::Error::from_raw_os_error(libc::EFAULT),
        });
    }
    Ok(())
}

impl HostMemory for LinuxHost {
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

    fn decommit(&self, base: usize, len: usize) -> Result<(), HostError> {
        // Mapping fresh anonymous PROT_NONE pages over the range drops
        // whatever it held (a plain mprotect would keep the data) and
        // leaves it reserved.
        let result = unsafe {
            libc::mmap(
                base as *mut libc::c_void,
                len,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if result == libc::MAP_FAILED {
            return Err(HostError::DecommitFailed {
                base,
                len,
                source: io::Error::last_os_error(),
            });
        }
        Ok(())
    }

    fn read(&self, addr: usize, out: &mut [u8]) -> Result<(), HostError> {
        if out.is_empty() {
            return Ok(());
        }
        // process_vm_readv on our own process: unlike a plain copy, the
        // kernel reports EFAULT for an unmapped or unreadable range
        // instead of delivering SIGSEGV to us.
        let local = libc::iovec {
            iov_base: out.as_mut_ptr() as *mut libc::c_void,
            iov_len: out.len(),
        };
        let remote = libc::iovec {
            iov_base: addr as *mut libc::c_void,
            iov_len: out.len(),
        };
        let n = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
        finish_access(n, addr, out.len(), false)
    }

    fn write(&self, addr: usize, data: &[u8]) -> Result<(), HostError> {
        if data.is_empty() {
            return Ok(());
        }
        let local = libc::iovec {
            iov_base: data.as_ptr() as *mut libc::c_void,
            iov_len: data.len(),
        };
        let remote = libc::iovec {
            iov_base: addr as *mut libc::c_void,
            iov_len: data.len(),
        };
        let n = unsafe { libc::process_vm_writev(libc::getpid(), &local, 1, &remote, 1, 0) };
        finish_access(n, addr, data.len(), true)
    }

    fn probe_writable(&self, addr: usize, len: usize) -> Result<(), HostError> {
        if len == 0 {
            return Ok(());
        }
        let last = addr
            .checked_add(len - 1)
            .ok_or_else(|| HostError::AccessFailed {
                addr,
                len,
                write: true,
                source: io::Error::from_raw_os_error(libc::EFAULT),
            })?;
        let mut bytes = [0u8; 2];
        let mut local = [
            libc::iovec {
                iov_base: bytes.as_mut_ptr() as *mut libc::c_void,
                iov_len: 1,
            },
            libc::iovec {
                iov_base: unsafe { bytes.as_mut_ptr().add(1) } as *mut libc::c_void,
                iov_len: 1,
            },
        ];
        let mut remote = [
            libc::iovec {
                iov_base: addr as *mut libc::c_void,
                iov_len: 1,
            },
            libc::iovec {
                iov_base: last as *mut libc::c_void,
                iov_len: 1,
            },
        ];
        let count = if last == addr { 1 } else { 2 };
        let transferred = unsafe {
            libc::process_vm_readv(
                libc::getpid(),
                local.as_mut_ptr(),
                count as libc::c_ulong,
                remote.as_mut_ptr(),
                count as libc::c_ulong,
                0,
            )
        };
        finish_access(transferred, addr, count, false)?;
        let transferred = unsafe {
            libc::process_vm_writev(
                libc::getpid(),
                local.as_mut_ptr(),
                count as libc::c_ulong,
                remote.as_mut_ptr(),
                count as libc::c_ulong,
                0,
            )
        };
        finish_access(transferred, addr, count, true)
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

    #[test]
    fn read_and_write_report_bad_pointers_instead_of_faulting() {
        let host = LinuxHostMemory::new();
        let len = 3 * 0x1000;
        let base = host.reserve(len, None).unwrap();
        host.protect(base, 0x1000, Protection::READ_WRITE).unwrap();
        host.protect(base + 0x1000, 0x1000, Protection::READ)
            .unwrap();
        // The third page stays PROT_NONE.

        host.write(base + 8, &[1, 2, 3, 4]).unwrap();
        let mut out = [0u8; 4];
        host.read(base + 8, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4]);

        // Readable but not writable.
        assert!(host.read(base + 0x1000, &mut out).is_ok());
        assert!(host.write(base + 0x1000, &[9]).is_err());
        // No access at all, unmapped, and a range straddling the edge of
        // what is accessible: each an error, none a crash.
        assert!(host.read(base + 0x2000, &mut out).is_err());
        assert!(host.read(8, &mut out).is_err());
        assert!(host.read(0, &mut out).is_err());
        let mut straddle = [0u8; 16];
        assert!(host.read(base + 0x2000 - 8, &mut straddle).is_err());
        assert!(host.write(usize::MAX - 2, &[1, 2, 3, 4]).is_err());
        // Zero-length transfers succeed anywhere.
        assert!(host.read(0, &mut []).is_ok());

        unsafe { host.release(base, len).unwrap() };
    }

    #[test]
    fn decommit_discards_contents_and_keeps_the_range_reserved() {
        let host = LinuxHostMemory::new();
        let len = 2 * 0x1000;
        let base = host.reserve(len, None).unwrap();
        host.protect(base, len, Protection::READ_WRITE).unwrap();
        host.write(base, &[0xAB; 16]).unwrap();

        host.decommit(base, 0x1000).unwrap();
        let mut out = [0u8; 16];
        assert!(
            host.read(base, &mut out).is_err(),
            "decommitted pages are inaccessible"
        );
        // The second page was not touched.
        host.write(base + 0x1000, &[0xCD]).unwrap();

        // Recommitting yields zeros, not the old contents.
        host.protect(base, 0x1000, Protection::READ_WRITE).unwrap();
        host.read(base, &mut out).unwrap();
        assert_eq!(out, [0; 16]);
        let mut second = [0u8; 1];
        host.read(base + 0x1000, &mut second).unwrap();
        assert_eq!(second, [0xCD]);

        unsafe { host.release(base, len).unwrap() };
    }
}
