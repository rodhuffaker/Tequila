use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use tequila_host::{HostError, HostMemory, Protection};

use crate::space::{SpaceError, VirtualSpace};

/// Every block starts at a multiple of this, as Windows guarantees on
/// x86-64 (`MEMORY_ALLOCATION_ALIGNMENT`).
pub const HEAP_ALIGNMENT: usize = 16;
/// A growable heap grows by at least this much at a time.
const MIN_CHUNK: usize = 256 * 1024;
/// A single request larger than this can never be satisfied.
const MAX_REQUEST: usize = 1 << 46;

/// A heap's identity: the address of its first chunk, so it is unique,
/// nonzero, and looks like the pointer Windows code expects a heap handle
/// to be.
pub type HeapId = usize;

#[derive(Debug)]
pub enum HeapError {
    /// No such heap (never created, or already destroyed).
    InvalidHeap,
    /// The pointer is not the start of a live block of this heap.
    InvalidPointer,
    /// The heap cannot provide the memory (and may not grow).
    OutOfMemory,
    /// The request is beyond anything a heap can hold.
    TooLarge,
    /// The heap may not be destroyed (the process heap).
    Undestroyable,
    /// Bad creation parameters.
    InvalidParameter,
    Space(SpaceError),
    Host(HostError),
}

impl std::fmt::Display for HeapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HeapError::InvalidHeap => write!(f, "not a heap"),
            HeapError::InvalidPointer => write!(f, "not a block of this heap"),
            HeapError::OutOfMemory => write!(f, "heap out of memory"),
            HeapError::TooLarge => write!(f, "allocation too large"),
            HeapError::Undestroyable => write!(f, "the process heap cannot be destroyed"),
            HeapError::InvalidParameter => write!(f, "invalid heap parameter"),
            HeapError::Space(e) => write!(f, "{e}"),
            HeapError::Host(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HeapError {}

impl From<SpaceError> for HeapError {
    fn from(e: SpaceError) -> Self {
        HeapError::Space(e)
    }
}

impl From<HostError> for HeapError {
    fn from(e: HostError) -> Self {
        HeapError::Host(e)
    }
}

struct Block {
    /// Bytes the block occupies, a multiple of [`HEAP_ALIGNMENT`].
    capacity: usize,
    /// Bytes the caller asked for (what `HeapSize` reports).
    requested: usize,
    free: bool,
    chunk: usize,
    /// Address of the immediately preceding block in this chunk.
    prev: Option<usize>,
}

struct Heap {
    /// Base and size of each chunk of address space this heap owns.
    chunks: Vec<(usize, usize)>,
    /// Every block of every chunk, by address, allocated or free.
    blocks: HashMap<usize, Block>,
    /// Free blocks ordered by capacity so allocation does not scan every
    /// live block from the start of the address map.
    free_blocks: BTreeSet<(usize, usize)>,
    /// Whether it may take more address space when full.
    growable: bool,
    process_heap: bool,
}

#[derive(Default)]
struct State {
    heaps: HashMap<HeapId, Heap>,
    process_heap: Option<HeapId>,
}

/// Heap allocators over a [`VirtualSpace`]. Block bookkeeping lives here,
/// not in guest memory: a guest that scribbles beyond its block corrupts
/// its neighbor's data but never the allocator.
pub struct Heaps<'h, H: HostMemory> {
    host: &'h H,
    space: Arc<VirtualSpace<'h, H>>,
    state: Mutex<State>,
}

fn round_up(v: usize, to: usize) -> usize {
    v.div_ceil(to) * to
}

impl<'h, H: HostMemory> Heaps<'h, H> {
    pub fn new(host: &'h H, space: Arc<VirtualSpace<'h, H>>) -> Self {
        Self {
            host,
            space,
            state: Mutex::new(State::default()),
        }
    }

    /// Creates a heap. `maximum == 0` makes it growable without limit;
    /// otherwise it is fixed at `maximum` bytes (rounded up to a page) and
    /// `initial` must not exceed it.
    pub fn create(&self, initial: usize, maximum: usize) -> Result<HeapId, HeapError> {
        if maximum != 0 && initial > maximum {
            return Err(HeapError::InvalidParameter);
        }
        let first = if maximum != 0 {
            round_up(maximum, crate::PAGE_SIZE)
        } else {
            round_up(initial.max(MIN_CHUNK), crate::ALLOCATION_GRANULARITY)
        };
        let base = self.new_chunk(first)?;
        let mut heap = Heap {
            chunks: vec![(base, first)],
            blocks: HashMap::new(),
            free_blocks: BTreeSet::from([(first, base)]),
            growable: maximum == 0,
            process_heap: false,
        };
        heap.blocks.insert(
            base,
            Block {
                capacity: first,
                requested: 0,
                free: true,
                chunk: 0,
                prev: None,
            },
        );
        self.state
            .lock()
            .expect("heap mutex")
            .heaps
            .insert(base, heap);
        Ok(base)
    }

    /// The process's default heap, created on first use. Growable, and
    /// not destroyable.
    pub fn process_heap(&self) -> Result<HeapId, HeapError> {
        let existing = self.state.lock().expect("heap mutex").process_heap;
        if let Some(id) = existing {
            return Ok(id);
        }
        let id = self.create(0, 0)?;
        let mut state = self.state.lock().expect("heap mutex");
        state.heaps.get_mut(&id).expect("just created").process_heap = true;
        state.process_heap = Some(id);
        Ok(id)
    }

    pub fn destroy(&self, heap: HeapId) -> Result<(), HeapError> {
        let mut state = self.state.lock().expect("heap mutex");
        match state.heaps.get(&heap) {
            None => return Err(HeapError::InvalidHeap),
            Some(h) if h.process_heap => return Err(HeapError::Undestroyable),
            Some(_) => {}
        }
        let removed = state.heaps.remove(&heap).expect("checked above");
        for (base, _) in removed.chunks {
            self.space.release(base)?;
        }
        Ok(())
    }

    /// Allocates `size` bytes (zero is allowed and yields a distinct
    /// block), 16-byte aligned. With `zero`, the block reads as zeros.
    pub fn alloc(&self, heap: HeapId, size: usize, zero: bool) -> Result<usize, HeapError> {
        let mut state = self.state.lock().expect("heap mutex");
        let h = state.heaps.get_mut(&heap).ok_or(HeapError::InvalidHeap)?;
        let address = self.alloc_in(h, size)?;
        if zero {
            self.zero(address, round_up(size.max(1), HEAP_ALIGNMENT))?;
        }
        Ok(address)
    }

    pub fn free(&self, heap: HeapId, ptr: usize) -> Result<(), HeapError> {
        let mut state = self.state.lock().expect("heap mutex");
        let h = state.heaps.get_mut(&heap).ok_or(HeapError::InvalidHeap)?;
        match h.blocks.get_mut(&ptr) {
            Some(b) if !b.free => {
                b.free = true;
                h.free_blocks.insert((b.capacity, ptr));
            }
            _ => return Err(HeapError::InvalidPointer),
        }
        coalesce(h, ptr);
        Ok(())
    }

    /// The size the caller asked for when it allocated `ptr`.
    pub fn size(&self, heap: HeapId, ptr: usize) -> Result<usize, HeapError> {
        let state = self.state.lock().expect("heap mutex");
        let h = state.heaps.get(&heap).ok_or(HeapError::InvalidHeap)?;
        match h.blocks.get(&ptr) {
            Some(b) if !b.free => Ok(b.requested),
            _ => Err(HeapError::InvalidPointer),
        }
    }

    /// Resizes the block at `ptr`. It keeps its address when it can:
    /// shrinking always does, and so does growing within its capacity.
    /// Otherwise (unless `in_place_only`, which fails instead) a new block
    /// is allocated, the old contents copied, and the old block freed. With
    /// `zero`, bytes added beyond the old size read as zero.
    pub fn realloc(
        &self,
        heap: HeapId,
        ptr: usize,
        size: usize,
        zero: bool,
        in_place_only: bool,
    ) -> Result<usize, HeapError> {
        let mut state = self.state.lock().expect("heap mutex");
        let h = state.heaps.get_mut(&heap).ok_or(HeapError::InvalidHeap)?;
        let (capacity, old_size) = match h.blocks.get(&ptr) {
            Some(b) if !b.free => (b.capacity, b.requested),
            _ => return Err(HeapError::InvalidPointer),
        };
        if size > MAX_REQUEST {
            return Err(HeapError::TooLarge);
        }

        if round_up(size.max(1), HEAP_ALIGNMENT) <= capacity {
            h.blocks.get_mut(&ptr).expect("checked").requested = size;
            if zero && size > old_size {
                self.zero(ptr + old_size, size - old_size)?;
            }
            return Ok(ptr);
        }
        if in_place_only {
            return Err(HeapError::OutOfMemory);
        }

        let new = self.alloc_in(h, size)?;
        let mut contents = vec![0u8; old_size.min(size)];
        self.host.read(ptr, &mut contents)?;
        self.host.write(new, &contents)?;
        if zero && size > old_size {
            self.zero(new + old_size, size - old_size)?;
        }
        let block = h.blocks.get_mut(&ptr).expect("checked");
        block.free = true;
        h.free_blocks.insert((block.capacity, ptr));
        coalesce(h, ptr);
        Ok(new)
    }

    /// Finds or makes room for `size` bytes in `h` and marks the block used.
    fn alloc_in(&self, h: &mut Heap, size: usize) -> Result<usize, HeapError> {
        if size > MAX_REQUEST {
            return Err(HeapError::TooLarge);
        }
        let need = round_up(size.max(1), HEAP_ALIGNMENT);

        let found = h.free_blocks.range((need, 0)..).next().map(|&(_, a)| a);
        let address = match found {
            Some(address) => {
                let capacity = h.blocks[&address].capacity;
                h.free_blocks.remove(&(capacity, address));
                address
            }
            None => {
                if !h.growable {
                    return Err(HeapError::OutOfMemory);
                }
                let chunk_size = round_up(need.max(MIN_CHUNK), crate::ALLOCATION_GRANULARITY);
                let base = self.new_chunk(chunk_size)?;
                h.chunks.push((base, chunk_size));
                h.blocks.insert(
                    base,
                    Block {
                        capacity: chunk_size,
                        requested: 0,
                        free: true,
                        chunk: h.chunks.len() - 1,
                        prev: None,
                    },
                );
                h.free_blocks.insert((chunk_size, base));
                h.free_blocks.remove(&(chunk_size, base));
                base
            }
        };

        let (capacity, chunk) = {
            let block = h.blocks.get(&address).expect("found or inserted");
            (block.capacity, block.chunk)
        };
        let remainder = capacity - need;
        let old_end = address + capacity;
        let block = h.blocks.get_mut(&address).expect("found or inserted");
        block.capacity = need;
        block.requested = size;
        block.free = false;
        if remainder >= HEAP_ALIGNMENT {
            h.blocks.insert(
                address + need,
                Block {
                    capacity: remainder,
                    requested: 0,
                    free: true,
                    chunk,
                    prev: Some(address),
                },
            );
            h.free_blocks.insert((remainder, address + need));
            if let Some(next) = h.blocks.get_mut(&old_end) {
                next.prev = Some(address + need);
            }
        } else {
            h.blocks.get_mut(&address).expect("present").capacity += remainder;
        }
        Ok(address)
    }

    /// A committed read-write chunk of address space.
    fn new_chunk(&self, size: usize) -> Result<usize, HeapError> {
        let r = self.space.reserve(None, size)?;
        if let Err(e) = self.space.commit(r.base, r.size, Protection::READ_WRITE, 0) {
            let _ = self.space.release(r.base);
            return Err(e.into());
        }
        Ok(r.base)
    }

    fn zero(&self, addr: usize, len: usize) -> Result<(), HeapError> {
        const ZEROS: [u8; 4096] = [0; 4096];
        let mut done = 0;
        while done < len {
            let n = (len - done).min(ZEROS.len());
            self.host.write(addr + done, &ZEROS[..n])?;
            done += n;
        }
        Ok(())
    }
}

/// Merges the free block at `at` with free neighbors in the same chunk.
fn coalesce(h: &mut Heap, at: usize) {
    let mut start = at;
    let block = &h.blocks[&at];
    let mut capacity = block.capacity;
    let chunk = block.chunk;
    let previous = block.prev;
    let current_end = at + capacity;
    h.free_blocks.remove(&(capacity, at));
    if let Some(prev) = previous {
        let previous_block = &h.blocks[&prev];
        if previous_block.free
            && previous_block.chunk == chunk
            && prev + previous_block.capacity == at
        {
            let previous_capacity = previous_block.capacity;
            h.free_blocks.remove(&(previous_capacity, prev));
            h.blocks.remove(&at).expect("present");
            capacity += previous_capacity;
            start = prev;
            h.blocks.get_mut(&start).expect("present").capacity = capacity;
            if let Some(next) = h.blocks.get_mut(&current_end) {
                next.prev = Some(start);
            }
        }
    }
    h.free_blocks.insert((capacity, start));
    let next = start + capacity;
    if let Some(n) = h.blocks.get(&next) {
        if n.free && n.chunk == chunk {
            let next_capacity = n.capacity;
            h.free_blocks.remove(&(capacity, start));
            h.free_blocks.remove(&(next_capacity, next));
            h.blocks.remove(&next).expect("present");
            capacity += next_capacity;
            h.blocks.get_mut(&start).expect("present").capacity = capacity;
            if let Some(after_next) = h.blocks.get_mut(&(next + next_capacity)) {
                after_next.prev = Some(start);
            }
            h.free_blocks.insert((capacity, start));
        }
    }
}

#[cfg(test)]
mod tests {
    use tequila_host_linux::LinuxHostMemory;

    use super::*;
    use crate::test_support::serial;

    fn fixture(host: &LinuxHostMemory) -> Heaps<'_, LinuxHostMemory> {
        Heaps::new(host, Arc::new(VirtualSpace::new(host)))
    }

    fn fill(host: &LinuxHostMemory, addr: usize, len: usize, byte: u8) {
        host.write(addr, &vec![byte; len]).unwrap();
    }

    fn holds(host: &LinuxHostMemory, addr: usize, len: usize, byte: u8) -> bool {
        let mut got = vec![0u8; len];
        host.read(addr, &mut got).unwrap();
        got.iter().all(|&b| b == byte)
    }

    #[test]
    fn blocks_are_aligned_usable_distinct_and_report_the_requested_size() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let heap = heaps.create(0, 0).unwrap();
        let mut blocks = Vec::new();
        for size in [1usize, 15, 16, 17, 100, 4096, 70_000] {
            let p = heaps.alloc(heap, size, false).unwrap();
            assert_eq!(p % HEAP_ALIGNMENT, 0);
            assert_eq!(heaps.size(heap, p).unwrap(), size);
            fill(&host, p, size, size as u8);
            blocks.push((p, size));
        }
        for (p, size) in &blocks {
            assert!(
                holds(&host, *p, *size, *size as u8),
                "block of {size} was overwritten"
            );
        }
        let unique: std::collections::HashSet<_> = blocks.iter().map(|b| b.0).collect();
        assert_eq!(unique.len(), blocks.len());
    }

    #[test]
    fn zero_byte_allocations_succeed_and_are_distinct() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let heap = heaps.create(0, 0).unwrap();
        let a = heaps.alloc(heap, 0, false).unwrap();
        let b = heaps.alloc(heap, 0, false).unwrap();
        assert_ne!(a, b);
        assert_eq!(heaps.size(heap, a).unwrap(), 0);
        heaps.free(heap, a).unwrap();
        heaps.free(heap, b).unwrap();
    }

    #[test]
    fn zero_flag_clears_reused_memory() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let heap = heaps.create(0, 0).unwrap();
        let p = heaps.alloc(heap, 200, false).unwrap();
        fill(&host, p, 200, 0xAA);
        heaps.free(heap, p).unwrap();
        let q = heaps.alloc(heap, 200, true).unwrap();
        assert_eq!(q, p, "the freed block is reused");
        assert!(holds(&host, q, 200, 0));
    }

    #[test]
    fn freeing_coalesces_so_the_space_can_be_reused_whole() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        // A fixed 64 KiB heap: three quarter-blocks then a request for
        // three quarters only fits if the frees merged.
        let heap = heaps.create(0, 0x10000).unwrap();
        let a = heaps.alloc(heap, 0x4000, false).unwrap();
        let b = heaps.alloc(heap, 0x4000, false).unwrap();
        let c = heaps.alloc(heap, 0x4000, false).unwrap();
        let _d = heaps.alloc(heap, 0x3000, false).unwrap();
        assert!(matches!(
            heaps.alloc(heap, 0x8000, false),
            Err(HeapError::OutOfMemory)
        ));
        heaps.free(heap, b).unwrap();
        heaps.free(heap, a).unwrap(); // merges backwards into b's
        heaps.free(heap, c).unwrap(); // and forwards
        let big = heaps.alloc(heap, 0xC000, false).unwrap();
        assert_eq!(big, a);
    }

    #[test]
    fn a_fixed_size_heap_refuses_to_grow_and_a_growable_one_does() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let fixed = heaps.create(0, 0x4000).unwrap();
        heaps.alloc(fixed, 0x3000, false).unwrap();
        assert!(matches!(
            heaps.alloc(fixed, 0x2000, false),
            Err(HeapError::OutOfMemory)
        ));

        let growable = heaps.create(0, 0).unwrap();
        let p = heaps.alloc(growable, 8 << 20, false).unwrap(); // far past the first chunk
        fill(&host, p, 8 << 20, 1);
        assert!(matches!(
            heaps.alloc(growable, MAX_REQUEST + 1, false),
            Err(HeapError::TooLarge)
        ));
        assert!(matches!(
            heaps.create(0x8000, 0x4000),
            Err(HeapError::InvalidParameter)
        ));
    }

    #[test]
    fn invalid_frees_and_lookups_are_errors_not_corruption() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let one = heaps.create(0, 0).unwrap();
        let two = heaps.create(0, 0).unwrap();
        let p = heaps.alloc(one, 64, false).unwrap();

        assert!(
            matches!(heaps.free(one, p + 16), Err(HeapError::InvalidPointer)),
            "interior pointer"
        );
        assert!(
            matches!(heaps.free(two, p), Err(HeapError::InvalidPointer)),
            "wrong heap"
        );
        assert!(
            matches!(heaps.free(one, 0), Err(HeapError::InvalidPointer)),
            "null"
        );
        assert!(matches!(heaps.free(0x1234, p), Err(HeapError::InvalidHeap)));
        heaps.free(one, p).unwrap();
        assert!(
            matches!(heaps.free(one, p), Err(HeapError::InvalidPointer)),
            "double free"
        );
        assert!(matches!(heaps.size(one, p), Err(HeapError::InvalidPointer)));
    }

    #[test]
    fn realloc_keeps_contents_and_zeroes_only_the_growth() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let heap = heaps.create(0, 0).unwrap();
        let p = heaps.alloc(heap, 20, false).unwrap();
        fill(&host, p, 20, 0x5A);

        // Within the block's capacity (32): same address; new bytes zeroed on request.
        fill(&host, p + 20, 12, 0xEE);
        let q = heaps.realloc(heap, p, 30, true, false).unwrap();
        assert_eq!(q, p);
        assert_eq!(heaps.size(heap, q).unwrap(), 30);
        assert!(holds(&host, q, 20, 0x5A) && holds(&host, q + 20, 10, 0));

        // Beyond it: a new block with the old contents.
        let r = heaps.realloc(heap, q, 5000, true, false).unwrap();
        assert!(holds(&host, r, 20, 0x5A) && holds(&host, r + 30, 4970, 0));
        assert!(matches!(heaps.size(heap, q), Err(HeapError::InvalidPointer)) || q == r);

        // Shrinking keeps the address.
        assert_eq!(heaps.realloc(heap, r, 8, false, false).unwrap(), r);
        assert!(holds(&host, r, 8, 0x5A));
        // In-place-only fails rather than move.
        assert!(matches!(
            heaps.realloc(heap, r, 1 << 20, false, true),
            Err(HeapError::OutOfMemory)
        ));
        assert_eq!(
            heaps.size(heap, r).unwrap(),
            8,
            "a failed realloc changes nothing"
        );
    }

    #[test]
    fn the_process_heap_is_stable_and_cannot_be_destroyed() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let a = heaps.process_heap().unwrap();
        assert_eq!(heaps.process_heap().unwrap(), a);
        assert!(matches!(heaps.destroy(a), Err(HeapError::Undestroyable)));
        assert!(heaps.alloc(a, 10, false).is_ok());
        let other = heaps.create(0, 0).unwrap();
        assert_ne!(other, a);
        heaps.destroy(other).unwrap();
        assert!(matches!(
            heaps.alloc(other, 10, false),
            Err(HeapError::InvalidHeap)
        ));
        assert!(matches!(heaps.destroy(other), Err(HeapError::InvalidHeap)));
    }

    #[test]
    fn destroying_a_heap_releases_its_address_space() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = Arc::new(VirtualSpace::new(&host));
        let heaps = Heaps::new(&host, space.clone());
        let heap = heaps.create(0, 0).unwrap();
        let p = heaps.alloc(heap, 10, false).unwrap();
        assert!(space.reservation_at(p).is_some());
        heaps.destroy(heap).unwrap();
        assert!(space.reservation_at(p).is_none());
        assert!(host.read(p, &mut [0u8; 1]).is_err());
    }

    /// Random allocate/free/realloc against a model of live blocks: every
    /// block keeps its own pattern, none overlap, all are aligned.
    #[test]
    fn random_use_never_overlaps_or_corrupts_blocks() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let heaps = fixture(&host);
        let heap = heaps.create(0, 0).unwrap();
        let mut live: Vec<(usize, usize, u8)> = Vec::new(); // (ptr, size, pattern)

        let mut seed: u64 = 0xD1B54A32D192ED03;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for step in 0..4000u32 {
            match next() % 4 {
                0 | 1 => {
                    let size = match next() % 4 {
                        0 => (next() % 64) as usize,
                        1 => (next() % 1024) as usize,
                        2 => (next() % 20_000) as usize,
                        _ => (next() % 400_000) as usize,
                    };
                    let p = heaps.alloc(heap, size, next() % 2 == 0).unwrap();
                    assert_eq!(p % HEAP_ALIGNMENT, 0);
                    let pattern = (step % 251) as u8 + 1;
                    fill(&host, p, size, pattern);
                    live.push((p, size, pattern));
                }
                2 if !live.is_empty() => {
                    let i = (next() % live.len() as u64) as usize;
                    let (p, size, pattern) = live.swap_remove(i);
                    assert!(
                        holds(&host, p, size, pattern),
                        "step {step}: block {p:#x} corrupted"
                    );
                    heaps.free(heap, p).unwrap();
                }
                3 if !live.is_empty() => {
                    let i = (next() % live.len() as u64) as usize;
                    let (p, size, pattern) = live[i];
                    let new_size = (next() % 30_000) as usize;
                    let q = heaps.realloc(heap, p, new_size, false, false).unwrap();
                    let kept = size.min(new_size);
                    assert!(
                        holds(&host, q, kept, pattern),
                        "step {step}: realloc lost data"
                    );
                    fill(&host, q, new_size, pattern);
                    live[i] = (q, new_size, pattern);
                }
                _ => {}
            }
            if step % 200 == 0 {
                let mut spans: Vec<(usize, usize)> =
                    live.iter().map(|&(p, s, _)| (p, p + s.max(1))).collect();
                spans.sort();
                for pair in spans.windows(2) {
                    assert!(
                        pair[0].1 <= pair[1].0,
                        "step {step}: blocks overlap: {pair:x?}"
                    );
                }
            }
        }
        for (p, size, pattern) in live {
            assert!(holds(&host, p, size, pattern));
        }
    }
}
