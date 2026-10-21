use tequila_host::{HostError, HostMemory, Protection};

use crate::space::VirtualSpace;

/// A [`HostMemory`] that tries `space`'s own bookkeeping before `host`'s
/// syscall-based `read`/`write`: a direct copy, no syscall, for any range
/// `space` can vouch for (see [`VirtualSpace::try_read`] and
/// [`VirtualSpace::try_write`]), falling back to `host` unchanged for
/// everything else, including ranges `space` does not own at all (the
/// main PE image, for instance -- see `tequila-runtime`'s
/// `behaviors::memory::protect_image_pages`). Every other operation
/// delegates to `host` directly.
///
/// Drop-in: anywhere generic over `H: HostMemory` that would otherwise
/// take `host` directly can take a `&FastMemory<'_, H>` instead, with
/// identical observable behavior and no syscall for addresses `space`
/// already tracks.
pub struct FastMemory<'a, H: HostMemory> {
    host: &'a H,
    space: &'a VirtualSpace<'a, H>,
}

impl<'a, H: HostMemory> FastMemory<'a, H> {
    pub fn new(host: &'a H, space: &'a VirtualSpace<'a, H>) -> Self {
        Self { host, space }
    }
}

impl<H: HostMemory> HostMemory for FastMemory<'_, H> {
    fn reserve(&self, len: usize, preferred_base: Option<usize>) -> Result<usize, HostError> {
        self.host.reserve(len, preferred_base)
    }

    fn protect(&self, base: usize, len: usize, protection: Protection) -> Result<(), HostError> {
        self.host.protect(base, len, protection)
    }

    fn decommit(&self, base: usize, len: usize) -> Result<(), HostError> {
        self.host.decommit(base, len)
    }

    fn read(&self, addr: usize, out: &mut [u8]) -> Result<(), HostError> {
        if self.space.try_read(addr, out) {
            return Ok(());
        }
        self.host.read(addr, out)
    }

    fn write(&self, addr: usize, data: &[u8]) -> Result<(), HostError> {
        if self.space.try_write(addr, data) {
            return Ok(());
        }
        self.host.write(addr, data)
    }

    unsafe fn release(&self, base: usize, len: usize) -> Result<(), HostError> {
        // Safety: forwarded to `host` unchanged; the caller's obligation
        // to this method carries over to that call.
        unsafe { self.host.release(base, len) }
    }
}

#[cfg(test)]
mod tests {
    use tequila_host_linux::LinuxHostMemory;

    use super::*;
    use crate::test_support::serial;

    #[test]
    fn reads_and_writes_agree_with_the_host_through_either_path() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x2000).unwrap();
        space
            .commit(r.base, 0x1000, Protection::READ_WRITE, 0)
            .unwrap();
        let fast = FastMemory::new(&host, &space);

        // Tracked by `space`: the fast path handles it.
        fast.write(r.base + 4, b"fast").unwrap();
        let mut out = [0u8; 4];
        fast.read(r.base + 4, &mut out).unwrap();
        assert_eq!(&out, b"fast");

        // Outside anything `space` was told about (the second page was
        // never committed): falls back to the host, which refuses it
        // exactly as it would without `FastMemory` in front of it.
        assert!(fast.read(r.base + 0x1000, &mut [0u8; 1]).is_err());
        assert!(fast.write(r.base + 0x1000, &[0u8; 1]).is_err());
    }
}
