use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::read_u32;
use crate::sections::SectionTable;

const RUNTIME_FUNCTION_SIZE: u32 = 12;
const MAX_RUNTIME_FUNCTIONS: u32 = 1_000_000;

/// `IMAGE_RUNTIME_FUNCTION_ENTRY`: one per unwindable x86-64 function,
/// forming the `.pdata` exception directory. This is the foundation SEH
/// and stack unwinding are built on (Phase 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin_address: u32,
    pub end_address: u32,
    pub unwind_info_address: u32,
}

pub fn parse_exception_table(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<RuntimeFunction>, PeError> {
    let base = sections
        .rva_to_offset(dir.virtual_address)
        .ok_or(PeError::Malformed("exception directory"))?;
    if !dir.size.is_multiple_of(RUNTIME_FUNCTION_SIZE) {
        return Err(PeError::Malformed(
            "exception directory size is not a multiple of entry size",
        ));
    }
    let count = dir.size / RUNTIME_FUNCTION_SIZE;
    if count > MAX_RUNTIME_FUNCTIONS {
        return Err(PeError::Malformed(
            "exception directory exceeds entry limit",
        ));
    }

    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count {
        let offset = base
            .checked_add(
                i.checked_mul(RUNTIME_FUNCTION_SIZE)
                    .ok_or(PeError::Malformed("exception directory offset overflows"))?,
            )
            .ok_or(PeError::Malformed("exception directory offset overflows"))?;
        entries.push(RuntimeFunction {
            begin_address: read_u32(data, offset as usize, "RUNTIME_FUNCTION BeginAddress")?,
            end_address: read_u32(data, offset as usize + 4, "RUNTIME_FUNCTION EndAddress")?,
            unwind_info_address: read_u32(
                data,
                offset as usize + 8,
                "RUNTIME_FUNCTION UnwindInfoAddress",
            )?,
        });
    }
    Ok(entries)
}
