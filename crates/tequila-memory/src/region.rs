use tequila_host::{HostMemory, Protection};

use crate::error::MemoryError;

/// An owned, reserved range of host address space, backed by some
/// [`HostMemory`] implementation.
///
/// All access is bounds-checked against the reserved length and expressed
/// as region-relative offsets; the underlying pointer arithmetic and raw
/// memory writes are contained entirely within this type. The reservation
/// is released when the region is dropped.
pub struct MappedRegion<'h, H: HostMemory> {
    host: &'h H,
    base: usize,
    len: usize,
}

impl<'h, H: HostMemory> MappedRegion<'h, H> {
    /// Reserves `len` bytes of address space via `host`. The reservation
    /// starts with no access permissions; use [`MappedRegion::protect`]
    /// before reading or writing any part of it.
    pub fn reserve(
        host: &'h H,
        len: usize,
        preferred_base: Option<usize>,
    ) -> Result<Self, MemoryError> {
        let base = host.reserve(len, preferred_base)?;
        Ok(Self { host, base, len })
    }

    pub fn base(&self) -> usize {
        self.base
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Changes protection for `offset..offset+len` within this region.
    pub fn protect(
        &self,
        offset: usize,
        len: usize,
        protection: Protection,
    ) -> Result<(), MemoryError> {
        self.bounds_check(offset, len)?;
        self.host.protect(self.base + offset, len, protection)?;
        Ok(())
    }

    /// Copies `data` into the region at `offset`. The caller is responsible
    /// for having granted write permission over that range first.
    pub fn write_at(&self, offset: usize, data: &[u8]) -> Result<(), MemoryError> {
        self.bounds_check(offset, data.len())?;
        // Safety: `bounds_check` guarantees `offset..offset+data.len()`
        // lies within `[base, base+len)`, a range this region owns
        // exclusively for its lifetime.
        unsafe {
            let dst = (self.base + offset) as *mut u8;
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        }
        Ok(())
    }

    /// Zero-fills `len` bytes at `offset`. The caller is responsible for
    /// having granted write permission over that range first.
    pub fn zero_at(&self, offset: usize, len: usize) -> Result<(), MemoryError> {
        self.bounds_check(offset, len)?;
        // Safety: see `write_at`.
        unsafe {
            std::ptr::write_bytes((self.base + offset) as *mut u8, 0, len);
        }
        Ok(())
    }

    /// Copies `len` bytes at `offset` out into a fresh `Vec`. Intended for
    /// diagnostics and tests, not hot-path reads.
    pub fn read_at(&self, offset: usize, len: usize) -> Result<Vec<u8>, MemoryError> {
        self.bounds_check(offset, len)?;
        let mut buf = vec![0u8; len];
        // Safety: see `write_at`.
        unsafe {
            std::ptr::copy_nonoverlapping((self.base + offset) as *const u8, buf.as_mut_ptr(), len);
        }
        Ok(buf)
    }

    fn bounds_check(&self, offset: usize, len: usize) -> Result<(), MemoryError> {
        let end = offset.checked_add(len);
        if end.is_none_or(|end| end > self.len) {
            return Err(MemoryError::OutOfRange {
                offset,
                len,
                region_len: self.len,
            });
        }
        Ok(())
    }
}

impl<'h, H: HostMemory> Drop for MappedRegion<'h, H> {
    fn drop(&mut self) {
        if self.len == 0 {
            return;
        }
        // Safety: `base`/`len` are exactly the values this region's
        // `reserve` call obtained, this is the only release of them, and no
        // method taking `&self` can run afterward.
        let _ = unsafe { self.host.release(self.base, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use tequila_host_linux::LinuxHostMemory;

    use super::*;

    #[test]
    fn write_read_round_trip_within_bounds() {
        let host = LinuxHostMemory::new();
        let region = MappedRegion::reserve(&host, 0x1000, None).expect("reserve should succeed");
        region
            .protect(0, region.len(), Protection::READ_WRITE)
            .expect("protect should succeed");

        region
            .write_at(0x10, &[1, 2, 3, 4])
            .expect("write should succeed");
        assert_eq!(region.read_at(0x10, 4).unwrap(), vec![1, 2, 3, 4]);

        region.zero_at(0x10, 4).expect("zero should succeed");
        assert_eq!(region.read_at(0x10, 4).unwrap(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn rejects_out_of_range_access() {
        let host = LinuxHostMemory::new();
        let region = MappedRegion::reserve(&host, 0x1000, None).expect("reserve should succeed");
        assert!(matches!(
            region.write_at(0xffd, &[1, 2, 3, 4]),
            Err(MemoryError::OutOfRange { .. })
        ));
        assert!(matches!(
            region.read_at(usize::MAX, 1),
            Err(MemoryError::OutOfRange { .. })
        ));
    }
}
