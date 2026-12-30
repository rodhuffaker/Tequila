//! A minimal PE32 loader for `tequila-abi32`'s compatibility-mode CPU
//! transition: enough to load a real 32-bit image into low (under 4 GiB)
//! memory, apply its base relocations, and run its entry point via
//! [`tequila_abi32::call32`], the third concrete piece of real 32-bit
//! support (after the CPU transition and `tequila-pe`'s PE32 parser).
//!
//! Deliberately NOT built on `tequila-host`/`tequila-memory`: those
//! traits have no way to ask for memory under 4 GiB (every backend's
//! `reserve` takes a `preferred_base` *hint*, never a hard upper bound a
//! 32-bit guest's own addressing can't exceed), and retrofitting that
//! constraint through the whole host abstraction is a separate, larger
//! decision this slice does not make. This crate goes straight to
//! `tequila_abi32`'s own `MAP_32BIT` allocator instead — the same way
//! `tequila-abi32` itself stands alongside `tequila-abi` rather than
//! inside it.
//!
//! What a real loader has that this one deliberately does not, yet:
//! import binding (nothing resolves a 32-bit import — an image that
//! imports anything it actually calls will run into whatever garbage the
//! file put in its IAT slots), TLS, exceptions, resources, and
//! per-section memory protection (everything stays read/write/execute
//! rather than locked down to each section's real characteristics).
//! This loads one image, runs its entry point to completion on the
//! calling thread, and hands back whatever it left in `EAX`.
//!
//! **Running genuinely malformed guest code can crash the host process,
//! not just return an `Err`.** Header-level validation (bad magic,
//! `SizeOfImage`/entry-point sanity, a bad relocation table) is caught
//! and reported as [`LoadError`]; but a file truncated or corrupted
//! *past* its headers can still parse as a structurally valid image
//! whose actual code bytes at the entry point were never copied in
//! (left as the zero fill a fresh mapping starts with), and executing
//! that — real 32-bit instructions, just not the ones the file intended
//! — can dereference garbage addresses and raise a real hardware fault.
//! Real Windows has the identical property for a truncated PE (it would
//! fault too); the difference here is that nothing in this loader turns
//! that fault into a graceful error the way Windows's own SEH, or a
//! future `tequila-host`-level fault handler, would — that is the same
//! "exceptions: not yet" gap named above, not a new one. Only call this
//! with trusted input, or input already sandboxed by some other means.

use tequila_abi32::{mmap32bit_at, munmap32, PROT_EXEC, PROT_READ, PROT_WRITE};
use tequila_pe::{PeError, PeImage32, Relocation, RelocationType};

/// 64 KiB: generous for a guest that does not call back into anything
/// that needs real stack depth (nothing here supports guest imports yet,
/// so there is nothing deep to call into).
const DEFAULT_STACK_SIZE: usize = 64 * 1024;
const PAGE_SIZE: usize = 0x1000;

#[derive(Debug)]
pub enum LoadError {
    Pe(PeError),
    Malformed(&'static str),
}

impl From<PeError> for LoadError {
    fn from(e: PeError) -> Self {
        LoadError::Pe(e)
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Pe(e) => write!(f, "{e}"),
            LoadError::Malformed(reason) => write!(f, "malformed PE32 image: {reason}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Loads `data` as a PE32 image into fresh low memory and runs its entry
/// point to completion on the calling thread, returning whatever it left
/// in `EAX`.
///
/// # Safety
/// Runs arbitrary machine code from `data` directly, in real (not
/// emulated) 32-bit CPU mode, on the calling thread. Only call this with
/// trusted input, or input already sandboxed by some other means —
/// nothing here sandboxes it, and a structurally-valid-but-truncated or
/// corrupted image can crash the calling process with a real hardware
/// fault rather than return an `Err` (see this module's doc).
pub unsafe fn load_and_run(data: &[u8]) -> Result<u32, LoadError> {
    let image = PeImage32::parse(data)?;
    let opt = &image.optional_header;

    if opt.size_of_image == 0 {
        return Err(LoadError::Malformed("SizeOfImage is zero"));
    }
    if opt.size_of_headers > opt.size_of_image {
        return Err(LoadError::Malformed("SizeOfHeaders exceeds SizeOfImage"));
    }
    if opt.address_of_entry_point >= opt.size_of_image {
        return Err(LoadError::Malformed(
            "AddressOfEntryPoint is outside SizeOfImage",
        ));
    }

    let image_len = (opt.size_of_image as usize).next_multiple_of(PAGE_SIZE);
    let base = mmap32bit_at(
        opt.image_base as usize,
        image_len,
        PROT_READ | PROT_WRITE | PROT_EXEC,
    );
    // Safety: `base` is a fresh anonymous mapping exactly `image_len`
    // bytes long, just allocated above with read/write permission.
    let mem = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, image_len) };

    let header_len = (opt.size_of_headers as usize)
        .min(data.len())
        .min(mem.len());
    mem[..header_len].copy_from_slice(&data[..header_len]);

    for section in &image.sections.0 {
        let offset = section.virtual_address as usize;
        let virtual_size = if section.virtual_size != 0 {
            section.virtual_size
        } else {
            section.size_of_raw_data
        } as usize;
        let end = offset
            .checked_add(virtual_size)
            .ok_or(LoadError::Malformed("section extent overflows"))?;
        if end > mem.len() {
            return Err(LoadError::Malformed("section extends past SizeOfImage"));
        }

        let raw_available = data
            .len()
            .saturating_sub(section.pointer_to_raw_data as usize);
        let copy_len = (section.size_of_raw_data as usize)
            .min(virtual_size)
            .min(raw_available);
        if copy_len > 0 {
            let start = section.pointer_to_raw_data as usize;
            mem[offset..offset + copy_len].copy_from_slice(&data[start..start + copy_len]);
        }
        // Any remainder (e.g. .bss's tail) is already zero: a fresh
        // anonymous mapping always reads as zero.
    }

    // Relocate while the delta is known, before anything else reads the
    // mapped addresses.
    let delta = base as i64 - opt.image_base as i64;
    if delta != 0 {
        let relocations = image.base_relocations()?;
        if relocations.is_empty() {
            return Err(LoadError::Malformed(
                "image could not be placed at its preferred base and has no base relocations",
            ));
        }
        for reloc in &relocations {
            apply_relocation(mem, reloc, delta)?;
        }
    }

    let stack_base = mmap32bit_at(0, DEFAULT_STACK_SIZE, PROT_READ | PROT_WRITE);
    let esp32 = (stack_base + DEFAULT_STACK_SIZE) as u32;
    let eip = base as u32 + opt.address_of_entry_point;

    // Safety: `eip` is inside the image just mapped above, with execute
    // permission; every address from `esp32 - 20` through `esp32`
    // (exclusive) is inside the freshly mapped, writable guest stack.
    let result = unsafe { tequila_abi32::call32(eip, esp32) };

    // This loader supports exactly one image per call and nothing it ran
    // can still reference this memory once call32 has returned (no
    // guest threads, no callbacks into it), so it is safe, and
    // necessary, to free both mappings now rather than leak them: a
    // caller loading more than one image in the same process (as every
    // test in this crate does) would otherwise exhaust low, under-4-GiB
    // address space, or collide with the next image's own preferred-base
    // hint, after only a few loads.
    // Safety: `base`/`image_len` and `stack_base`/`DEFAULT_STACK_SIZE`
    // are exactly the still-live mappings allocated above, unused again
    // after this point.
    unsafe {
        munmap32(base, image_len);
        munmap32(stack_base, DEFAULT_STACK_SIZE);
    }

    Ok(result)
}

/// PE32's legacy, absolute-address relocation kinds, applied directly
/// against the mapped image bytes (`mem`) rather than through
/// `tequila-loader`'s `HostMemory`-generic `apply_relocations`, since
/// this loader has no `MappedRegion` to hand it — a raw slice is enough
/// for what a relocation site actually needs.
fn apply_relocation(mem: &mut [u8], reloc: &Relocation, delta: i64) -> Result<(), LoadError> {
    let rva = reloc.rva as usize;
    let bad_rva = || LoadError::Malformed("relocation RVA outside the mapped image");
    match reloc.kind {
        RelocationType::HighLow => {
            let at: [u8; 4] = mem.get(rva..rva + 4).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u32::from_le_bytes(at);
            mem[rva..rva + 4]
                .copy_from_slice(&value.wrapping_add(delta as i32 as u32).to_le_bytes());
        }
        RelocationType::High => {
            let at: [u8; 2] = mem.get(rva..rva + 2).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u16::from_le_bytes(at);
            let high = ((delta as i32 as u32) >> 16) as u16;
            mem[rva..rva + 2].copy_from_slice(&value.wrapping_add(high).to_le_bytes());
        }
        RelocationType::Low => {
            let at: [u8; 2] = mem.get(rva..rva + 2).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u16::from_le_bytes(at);
            let low = (delta as i32 as u32 & 0xffff) as u16;
            mem[rva..rva + 2].copy_from_slice(&value.wrapping_add(low).to_le_bytes());
        }
        RelocationType::Dir64 => {
            return Err(LoadError::Malformed(
                "PE32 image carries a PE32+-only Dir64 relocation",
            ));
        }
        RelocationType::Absolute => {}
        RelocationType::Unknown(_) => {
            return Err(LoadError::Malformed("unsupported base relocation type"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// `load_and_run` asks for its preferred base as an `mmap` *hint*
    /// (see `mmap32bit_at`), honored only if that range happens to be
    /// free. `entry_const32.exe` carries no relocations at all, so it
    /// can only ever run at that exact address; two of these tests
    /// racing for the same hint at once would make whichever loses
    /// legitimately fail (no relocations to fall back on) — a hazard of
    /// several tests in one process contending for one shared low-memory
    /// resource, not of real Tequila use (one process loads one image).
    /// Serializing the tests that call `load_and_run` is the honest fix.
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn runs_a_real_32_bit_image_and_returns_its_constant() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run(exe) }.expect("fixture should load and run");
        assert_eq!(result, 0xC0DE_C0DE);
    }

    #[test]
    fn runs_the_same_image_several_times_in_a_row() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // Each call allocates a fresh mapping; nothing about running the
        // same image twice should corrupt the one from before.
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        for _ in 0..5 {
            // Safety: as above.
            let result = unsafe { load_and_run(exe) }.expect("fixture should load and run");
            assert_eq!(result, 0xC0DE_C0DE);
        }
    }

    #[test]
    fn rejects_a_real_64_bit_image() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe/entry_const.exe");
        // Safety: never reaches call32 - PeImage32::parse rejects it first.
        let result = unsafe { load_and_run(exe) };
        assert!(matches!(result, Err(LoadError::Pe(_))));
    }

    /// Truncation short enough that header/section-table parsing itself
    /// fails is caught cleanly, before anything is ever mapped or run.
    /// Truncation long enough to leave valid-looking headers but missing
    /// code bytes at the entry point is a different, *not* yet handled
    /// case — see the crash-safety note on this module and on
    /// [`load_and_run`] — and deliberately not exercised here, since the
    /// documented, accepted outcome for that case is a real host-process
    /// fault, not a catchable error this test could assert on.
    #[test]
    fn truncation_before_the_section_table_is_rejected_cleanly() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        for len in [0, 1, 64] {
            // Safety: short enough that PeImage32::parse itself fails,
            // well before anything would be mapped or run.
            let result = unsafe { load_and_run(&exe[..len]) };
            assert!(matches!(result, Err(LoadError::Pe(_))));
        }
    }
}
