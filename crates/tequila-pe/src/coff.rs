use crate::error::PeError;
use crate::reader::{read_u16, read_u32};

pub const PE_SIGNATURE: [u8; 4] = *b"PE\0\0";
pub const COFF_HEADER_SIZE: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Amd64,
    I386,
    Arm64,
    Unknown(u16),
}

impl Machine {
    fn from_u16(value: u16) -> Self {
        match value {
            0x8664 => Machine::Amd64,
            0x014c => Machine::I386,
            0xaa64 => Machine::Arm64,
            other => Machine::Unknown(other),
        }
    }
}

/// `IMAGE_FILE_HEADER`. `characteristics` is kept as the raw bitfield;
/// helpers below decode the flags Tequila currently cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoffHeader {
    pub machine: Machine,
    pub number_of_sections: u16,
    pub time_date_stamp: u32,
    pub pointer_to_symbol_table: u32,
    pub number_of_symbols: u32,
    pub size_of_optional_header: u16,
    pub characteristics: u16,
}

const IMAGE_FILE_DLL: u16 = 0x2000;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;

impl CoffHeader {
    /// Parses the PE signature and COFF header located at `pe_header_offset`
    /// (i.e. `DosHeader::e_lfanew`), returning the header and the offset of
    /// the optional header that immediately follows it.
    pub fn parse(data: &[u8], pe_header_offset: usize) -> Result<(Self, usize), PeError> {
        let signature = crate::reader::read_bytes(data, pe_header_offset, 4, "PE signature")?;
        if signature != PE_SIGNATURE {
            let mut sig = [0u8; 4];
            sig.copy_from_slice(signature);
            return Err(PeError::BadPeSignature(sig));
        }

        let base = pe_header_offset + 4;
        let machine = Machine::from_u16(read_u16(data, base, "COFF machine")?);
        let number_of_sections = read_u16(data, base + 2, "COFF number of sections")?;
        let time_date_stamp = read_u32(data, base + 4, "COFF timestamp")?;
        let pointer_to_symbol_table = read_u32(data, base + 8, "COFF symbol table pointer")?;
        let number_of_symbols = read_u32(data, base + 12, "COFF number of symbols")?;
        let size_of_optional_header = read_u16(data, base + 16, "COFF size of optional header")?;
        let characteristics = read_u16(data, base + 18, "COFF characteristics")?;

        let header = CoffHeader {
            machine,
            number_of_sections,
            time_date_stamp,
            pointer_to_symbol_table,
            number_of_symbols,
            size_of_optional_header,
            characteristics,
        };
        Ok((header, base + COFF_HEADER_SIZE))
    }

    pub fn is_dll(&self) -> bool {
        self.characteristics & IMAGE_FILE_DLL != 0
    }

    pub fn is_executable_image(&self) -> bool {
        self.characteristics & IMAGE_FILE_EXECUTABLE_IMAGE != 0
    }
}
