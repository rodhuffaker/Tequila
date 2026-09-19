use tequila_host::{HostMemory, Protection};
use tequila_memory::{MappedRegion, MemoryError};

const PAGE_SIZE: usize = 0x1000;

/// Smallest stack a guest gets, whatever its header asks for.
pub const MIN_STACK_SIZE: usize = 64 * 1024;
/// Largest stack a guest gets. A header claiming more is clamped rather
/// than trusted: `SizeOfStackReserve` is attacker-controlled input.
pub const MAX_STACK_SIZE: usize = 64 * 1024 * 1024;

/// A guest thread stack: a read-write range with an inaccessible guard
/// page below it, so running off the bottom faults instead of silently
/// corrupting whatever lies beneath. Released on drop.
pub struct GuestStack<'h, H: HostMemory> {
    region: MappedRegion<'h, H>,
    usable: usize,
}

impl<'h, H: HostMemory> GuestStack<'h, H> {
    /// Creates a stack of about `requested` bytes, clamped to
    /// [`MIN_STACK_SIZE`]..=[`MAX_STACK_SIZE`] and rounded up to whole
    /// pages. Windows reserves the stack up front and commits it lazily;
    /// the host does the equivalent on first touch of each page.
    pub fn create(host: &'h H, requested: u64) -> Result<Self, MemoryError> {
        let usable = (requested.clamp(MIN_STACK_SIZE as u64, MAX_STACK_SIZE as u64) as usize)
            .next_multiple_of(PAGE_SIZE);
        let region = MappedRegion::reserve(host, PAGE_SIZE + usable, None)?;
        // The reservation starts inaccessible, which is exactly what the
        // guard page at offset 0 should stay.
        region.protect(PAGE_SIZE, usable, Protection::READ_WRITE)?;
        Ok(Self { region, usable })
    }

    /// Lowest usable address (the first byte above the guard page).
    pub fn limit(&self) -> usize {
        self.region.base() + PAGE_SIZE
    }

    /// One past the highest usable address; where the stack pointer
    /// starts. Always page aligned, hence 16-byte aligned.
    pub fn top(&self) -> usize {
        self.region.base() + PAGE_SIZE + self.usable
    }

    /// Usable size in bytes, excluding the guard page.
    pub fn size(&self) -> usize {
        self.usable
    }
}
