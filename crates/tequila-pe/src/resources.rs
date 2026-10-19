use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_u16, read_u32, read_utf16_fixed};
use crate::sections::SectionTable;

const DIRECTORY_HEADER_SIZE: u32 = 16;
const DIRECTORY_ENTRY_SIZE: u32 = 8;
const NAME_FLAG: u32 = 0x8000_0000;
/// Real resource trees are exactly 3 levels (Type/Name/Language). Anything
/// deeper only happens via a hostile self-referential offset; bail out
/// rather than recursing indefinitely.
const MAX_DEPTH: u32 = 8;
/// Bound total work and allocations across the entire expanded tree. Resource
/// directory offsets may alias or form cycles, so per-directory limits alone
/// do not constrain a hostile image.
const MAX_RESOURCE_ENTRIES: usize = 65_536;
const MAX_RESOURCE_NAME_UNITS: usize = 1_048_576;

struct ParseBudget {
    entries: usize,
    name_units: usize,
}

impl ParseBudget {
    fn entries(&mut self, count: usize) -> Result<(), PeError> {
        self.entries = self
            .entries
            .checked_sub(count)
            .ok_or(PeError::Malformed("resource tree exceeds entry limit"))?;
        Ok(())
    }

    fn name_units(&mut self, count: usize) -> Result<(), PeError> {
        self.name_units = self
            .name_units
            .checked_sub(count)
            .ok_or(PeError::Malformed("resource names exceed size limit"))?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceId {
    Name(String),
    Id(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceDataEntry {
    pub data_rva: u32,
    pub size: u32,
    pub code_page: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceNode {
    Directory(ResourceDirectory),
    Data(ResourceDataEntry),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEntry {
    pub id: ResourceId,
    pub node: ResourceNode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceDirectory {
    pub characteristics: u32,
    pub time_date_stamp: u32,
    pub major_version: u16,
    pub minor_version: u16,
    pub entries: Vec<ResourceEntry>,
}

/// `section_base` is the file offset of the start of the resource section
/// (i.e. of `dir.virtual_address`); every offset inside the resource
/// directory tree is relative to it, not to RVA 0.
fn parse_directory(
    data: &[u8],
    section_base: u32,
    rel_offset: u32,
    depth: u32,
    budget: &mut ParseBudget,
) -> Result<ResourceDirectory, PeError> {
    if depth > MAX_DEPTH {
        return Err(PeError::Malformed(
            "resource directory tree exceeds maximum depth",
        ));
    }

    let abs = section_base as usize + rel_offset as usize;
    let characteristics = read_u32(data, abs, "resource directory Characteristics")?;
    let time_date_stamp = read_u32(data, abs + 4, "resource directory TimeDateStamp")?;
    let major_version = read_u16(data, abs + 8, "resource directory MajorVersion")?;
    let minor_version = read_u16(data, abs + 10, "resource directory MinorVersion")?;
    let number_of_named_entries = read_u16(data, abs + 12, "resource NumberOfNamedEntries")?;
    let number_of_id_entries = read_u16(data, abs + 14, "resource NumberOfIdEntries")?;
    let total_entries = number_of_named_entries as u32 + number_of_id_entries as u32;
    budget.entries(total_entries as usize)?;

    let mut entries = Vec::with_capacity(total_entries as usize);
    for i in 0..total_entries {
        let entry_offset =
            abs + DIRECTORY_HEADER_SIZE as usize + i as usize * DIRECTORY_ENTRY_SIZE as usize;
        let name_field = read_u32(data, entry_offset as usize, "resource entry Name/Id")?;
        let offset_field = read_u32(
            data,
            entry_offset as usize + 4,
            "resource entry OffsetToData",
        )?;

        let id = if name_field & NAME_FLAG != 0 {
            let string_rel = name_field & 0x7fff_ffff;
            let string_abs = section_base as usize + string_rel as usize;
            let len = read_u16(data, string_abs, "resource name length")? as usize;
            budget.name_units(len)?;
            ResourceId::Name(read_utf16_fixed(
                data,
                string_abs + 2,
                len,
                "resource name",
            )?)
        } else {
            ResourceId::Id(name_field)
        };

        let node = if offset_field & NAME_FLAG != 0 {
            let subdir_rel = offset_field & 0x7fff_ffff;
            ResourceNode::Directory(parse_directory(
                data,
                section_base,
                subdir_rel,
                depth + 1,
                budget,
            )?)
        } else {
            let data_abs = section_base as usize + offset_field as usize;
            ResourceNode::Data(ResourceDataEntry {
                data_rva: read_u32(data, data_abs, "resource data OffsetToData")?,
                size: read_u32(data, data_abs + 4, "resource data Size")?,
                code_page: read_u32(data, data_abs + 8, "resource data CodePage")?,
            })
        };

        entries.push(ResourceEntry { id, node });
    }

    Ok(ResourceDirectory {
        characteristics,
        time_date_stamp,
        major_version,
        minor_version,
        entries,
    })
}

pub fn parse_resources(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<ResourceDirectory, PeError> {
    let section_base = sections
        .rva_to_offset(dir.virtual_address)
        .ok_or(PeError::Malformed("resource directory"))?;
    let mut budget = ParseBudget {
        entries: MAX_RESOURCE_ENTRIES,
        name_units: MAX_RESOURCE_NAME_UNITS,
    };
    parse_directory(data, section_base, 0, 0, &mut budget)
}
