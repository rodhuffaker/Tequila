use tequila_host::HostMemory;
use tequila_memory::MappedRegion;
use tequila_pe::{Relocation, RelocationType};

use crate::error::LoaderError;

/// Applies `relocations` to `region`, adding the signed base delta (actual
/// base minus preferred `ImageBase`) to each relocation site. `region` must
/// still be writable at every relocation's RVA; the mapper applies these
/// before locking sections down to their final protection.
pub fn apply_relocations<H: HostMemory>(
    region: &MappedRegion<H>,
    relocations: &[Relocation],
    delta: i64,
) -> Result<(), LoaderError> {
    for reloc in relocations {
        apply_one(region, reloc, delta)?;
    }
    Ok(())
}

fn apply_one<H: HostMemory>(
    region: &MappedRegion<H>,
    reloc: &Relocation,
    delta: i64,
) -> Result<(), LoaderError> {
    let rva = reloc.rva as usize;
    match reloc.kind {
        RelocationType::Dir64 => {
            let value = u64::from_le_bytes(region.read_at(rva, 8)?.try_into().unwrap());
            region.write_at(rva, &value.wrapping_add(delta as u64).to_le_bytes())?;
        }
        // HighLow/High/Low are legacy 32-bit-only relocation forms; PE32+
        // images use Dir64 almost exclusively, but the format still allows
        // these so we honor them against the delta truncated to 32 bits.
        RelocationType::HighLow => {
            let value = u32::from_le_bytes(region.read_at(rva, 4)?.try_into().unwrap());
            region.write_at(rva, &value.wrapping_add(delta as i32 as u32).to_le_bytes())?;
        }
        RelocationType::High => {
            let value = u16::from_le_bytes(region.read_at(rva, 2)?.try_into().unwrap());
            let high = ((delta as i32 as u32) >> 16) as u16;
            region.write_at(rva, &value.wrapping_add(high).to_le_bytes())?;
        }
        RelocationType::Low => {
            let value = u16::from_le_bytes(region.read_at(rva, 2)?.try_into().unwrap());
            let low = (delta as i32 as u32 & 0xffff) as u16;
            region.write_at(rva, &value.wrapping_add(low).to_le_bytes())?;
        }
        // Padding entries; `tequila_pe` already filters these out of the
        // parsed relocation list, so this arm exists only for exhaustiveness.
        RelocationType::Absolute => {}
        RelocationType::Unknown(_) => {
            return Err(LoaderError::Malformed("unsupported base relocation type"));
        }
    }
    Ok(())
}
