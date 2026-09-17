use crate::error::PeError;
use crate::reader::{read_u16, read_u32};

pub const MZ_MAGIC: u16 = 0x5A4D;

/// The subset of `IMAGE_DOS_HEADER` Tequila actually needs: the magic
/// number (validated, not stored) and `e_lfanew`, which locates the real
/// PE header. Nothing depends on the DOS stub itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DosHeader {
    pub e_lfanew: u32,
}

impl DosHeader {
    pub fn parse(data: &[u8]) -> Result<Self, PeError> {
        let magic = read_u16(data, 0, "DOS header e_magic")?;
        if magic != MZ_MAGIC {
            return Err(PeError::BadDosMagic(magic));
        }
        let e_lfanew = read_u32(data, 0x3c, "DOS header e_lfanew")?;
        Ok(Self { e_lfanew })
    }
}
