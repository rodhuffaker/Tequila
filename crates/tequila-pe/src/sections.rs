use crate::error::PeError;
use crate::reader::{read_bytes, read_u16, read_u32};

pub const SECTION_HEADER_SIZE: usize = 40;

/// `IMAGE_SECTION_HEADER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionHeader {
    pub raw_name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub size_of_raw_data: u32,
    pub pointer_to_raw_data: u32,
    pub pointer_to_relocations: u32,
    pub pointer_to_linenumbers: u32,
    pub number_of_relocations: u16,
    pub number_of_linenumbers: u16,
    pub characteristics: u32,
}

impl SectionHeader {
    pub fn parse(data: &[u8], offset: usize) -> Result<Self, PeError> {
        let name_bytes = read_bytes(data, offset, 8, "section name")?;
        let mut raw_name = [0u8; 8];
        raw_name.copy_from_slice(name_bytes);

        Ok(Self {
            raw_name,
            virtual_size: read_u32(data, offset + 8, "section VirtualSize")?,
            virtual_address: read_u32(data, offset + 12, "section VirtualAddress")?,
            size_of_raw_data: read_u32(data, offset + 16, "section SizeOfRawData")?,
            pointer_to_raw_data: read_u32(data, offset + 20, "section PointerToRawData")?,
            pointer_to_relocations: read_u32(data, offset + 24, "section PointerToRelocations")?,
            pointer_to_linenumbers: read_u32(data, offset + 28, "section PointerToLinenumbers")?,
            number_of_relocations: read_u16(data, offset + 32, "section NumberOfRelocations")?,
            number_of_linenumbers: read_u16(data, offset + 34, "section NumberOfLinenumbers")?,
            characteristics: read_u32(data, offset + 36, "section Characteristics")?,
        })
    }

    pub fn name(&self) -> String {
        let end = self.raw_name.iter().position(|&b| b == 0).unwrap_or(8);
        String::from_utf8_lossy(&self.raw_name[..end]).into_owned()
    }

    /// The in-memory extent of the section once mapped. Some linkers leave
    /// `VirtualSize` at zero, in which case `SizeOfRawData` is the fallback
    /// as the spec allows.
    fn mapped_size(&self) -> u32 {
        if self.virtual_size != 0 {
            self.virtual_size
        } else {
            self.size_of_raw_data
        }
    }

    fn contains_rva(&self, rva: u32) -> bool {
        rva >= self.virtual_address
            && self
                .virtual_address
                .checked_add(self.mapped_size())
                .is_some_and(|end| rva < end)
    }
}

/// The section table, in file order, plus RVA <-> file-offset translation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SectionTable(pub Vec<SectionHeader>);

impl SectionTable {
    pub fn parse(data: &[u8], offset: usize, count: u16) -> Result<Self, PeError> {
        let mut sections = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            sections.push(SectionHeader::parse(
                data,
                offset + i * SECTION_HEADER_SIZE,
            )?);
        }
        Ok(Self(sections))
    }

    /// Translates an RVA into a file offset by locating the section that
    /// maps it, returning `None` if no section covers it (e.g. it falls in
    /// the zero-filled tail of a section's virtual size, past its raw data).
    pub fn rva_to_offset(&self, rva: u32) -> Option<u32> {
        let section = self.0.iter().find(|s| s.contains_rva(rva))?;
        let delta = rva - section.virtual_address;
        if delta >= section.size_of_raw_data {
            return None;
        }
        section.pointer_to_raw_data.checked_add(delta)
    }
}
