use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_u16, read_u32};
use crate::sections::SectionTable;

const BLOCK_HEADER_SIZE: u32 = 8;
const MAX_RELOCATIONS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocationType {
    Absolute,
    High,
    Low,
    HighLow,
    Dir64,
    Unknown(u8),
}

impl RelocationType {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => RelocationType::Absolute,
            1 => RelocationType::High,
            2 => RelocationType::Low,
            3 => RelocationType::HighLow,
            10 => RelocationType::Dir64,
            other => RelocationType::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relocation {
    pub rva: u32,
    pub kind: RelocationType,
}

/// Walks `.reloc`-style base relocation blocks. Each block covers a 4K page
/// (`VirtualAddress`) and is followed by `(SizeOfBlock - 8) / 2` 16-bit
/// entries packing a 4-bit type and 12-bit page offset.
pub fn parse_base_relocations(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<Relocation>, PeError> {
    let mut relocations = Vec::new();
    let dir_offset = sections
        .rva_to_offset(dir.virtual_address)
        .ok_or(PeError::Malformed("base relocation directory"))?;

    let mut consumed: u32 = 0;
    while consumed < dir.size {
        let block_offset = dir_offset
            .checked_add(consumed)
            .ok_or(PeError::Malformed("base relocation offset overflows"))?;
        let block_virtual_address =
            read_u32(data, block_offset as usize, "reloc block VirtualAddress")?;
        let size_of_block = read_u32(data, block_offset as usize + 4, "reloc block SizeOfBlock")?;

        if size_of_block < BLOCK_HEADER_SIZE
            || size_of_block > dir.size - consumed
            || !(size_of_block - BLOCK_HEADER_SIZE).is_multiple_of(2)
        {
            return Err(PeError::Malformed("invalid base relocation block size"));
        }

        let entry_count = (size_of_block - BLOCK_HEADER_SIZE) / 2;
        let actual_count = usize::try_from(entry_count)
            .map_err(|_| PeError::Malformed("too many base relocations"))?;
        if relocations
            .len()
            .checked_add(actual_count)
            .filter(|&count| count <= MAX_RELOCATIONS)
            .is_none()
        {
            return Err(PeError::Malformed("base relocation count exceeds limit"));
        }
        for i in 0..entry_count {
            let entry_offset = block_offset
                .checked_add(BLOCK_HEADER_SIZE)
                .and_then(|offset| offset.checked_add(i * 2))
                .ok_or(PeError::Malformed("base relocation entry offset overflows"))?;
            let entry = read_u16(data, entry_offset as usize, "reloc entry")?;
            let kind = RelocationType::from_u8((entry >> 12) as u8);
            if matches!(kind, RelocationType::Absolute) {
                continue; // Padding entry; carries no relocation.
            }
            let page_offset = entry & 0x0fff;
            let rva = block_virtual_address
                .checked_add(page_offset as u32)
                .ok_or(PeError::Malformed("base relocation RVA overflows"))?;
            relocations.push(Relocation { rva, kind });
        }

        consumed = consumed
            .checked_add(size_of_block)
            .ok_or(PeError::Malformed("base relocation directory overflows"))?;
    }

    Ok(relocations)
}
