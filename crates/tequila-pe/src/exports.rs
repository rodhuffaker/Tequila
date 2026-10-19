use std::collections::HashMap;

use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_cstr, read_u16, read_u32};
use crate::sections::SectionTable;

const MAX_EXPORTS: usize = 65_536;
const MAX_TOTAL_NAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedFunction {
    pub name: Option<String>,
    pub ordinal: u32,
    /// `None` when this ordinal slot is unused (a hole in the ordinal range).
    pub rva: Option<u32>,
    /// Set instead of a usable RVA when this export forwards to
    /// `OtherDll.Function`.
    pub forwarder: Option<String>,
}

fn rva_to_offset(sections: &SectionTable, rva: u32, context: &'static str) -> Result<u32, PeError> {
    sections
        .rva_to_offset(rva)
        .ok_or(PeError::Malformed(context))
}

pub fn parse_exports(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<ExportedFunction>, PeError> {
    let base = rva_to_offset(sections, dir.virtual_address, "export directory")?;
    let directory_end = dir
        .virtual_address
        .checked_add(dir.size)
        .ok_or(PeError::Malformed("export directory range overflow"))?;

    let base_ordinal = read_u32(data, base as usize + 16, "export Base")?;
    let number_of_functions =
        read_u32(data, base as usize + 20, "export NumberOfFunctions")? as usize;
    let number_of_names = read_u32(data, base as usize + 24, "export NumberOfNames")? as usize;
    let address_of_functions = read_u32(data, base as usize + 28, "export AddressOfFunctions")?;
    let address_of_names = read_u32(data, base as usize + 32, "export AddressOfNames")?;
    let address_of_name_ordinals =
        read_u32(data, base as usize + 36, "export AddressOfNameOrdinals")?;

    if number_of_functions > MAX_EXPORTS || number_of_names > MAX_EXPORTS {
        return Err(PeError::Malformed("export directory exceeds sanity limit"));
    }

    // Map each name back to the ordinal-table index it names, via the
    // parallel AddressOfNames / AddressOfNameOrdinals arrays.
    let mut names_by_index: HashMap<u16, String> = HashMap::with_capacity(number_of_names);
    let mut total_name_bytes = 0usize;
    if number_of_names > 0 {
        let names_offset = rva_to_offset(sections, address_of_names, "export name table")?;
        let ordinals_offset = rva_to_offset(
            sections,
            address_of_name_ordinals,
            "export name ordinal table",
        )?;
        for i in 0..number_of_names {
            let name_rva = read_u32(data, names_offset as usize + i * 4, "export name RVA")?;
            let index = read_u16(
                data,
                ordinals_offset as usize + i * 2,
                "export name ordinal index",
            )?;
            let name_str_offset = rva_to_offset(sections, name_rva, "export name string")?;
            let name = read_cstr(data, name_str_offset as usize, "export name string")?;
            total_name_bytes = total_name_bytes
                .checked_add(name.len())
                .filter(|&bytes| bytes <= MAX_TOTAL_NAME_BYTES)
                .ok_or(PeError::Malformed("export names exceed total size limit"))?;
            names_by_index.insert(index, name);
        }
    }

    let mut exports = Vec::with_capacity(number_of_functions);
    if number_of_functions > 0 {
        let functions_offset =
            rva_to_offset(sections, address_of_functions, "export address table")?;
        for i in 0..number_of_functions {
            let rva = read_u32(
                data,
                functions_offset as usize + i * 4,
                "export function RVA",
            )?;
            if rva == 0 {
                continue;
            }
            let ordinal = base_ordinal
                .checked_add(i as u32)
                .ok_or(PeError::Malformed("export ordinal overflow"))?;
            let name = names_by_index.get(&(i as u16)).cloned();

            // A forwarder RVA points back inside the export directory
            // itself; anything else is a real code address.
            let is_forwarder = rva >= dir.virtual_address && rva < directory_end;
            let (rva, forwarder) = if is_forwarder {
                let fwd_offset = rva_to_offset(sections, rva, "export forwarder string")?;
                let forwarder = read_cstr(data, fwd_offset as usize, "export forwarder string")?;
                total_name_bytes = total_name_bytes
                    .checked_add(forwarder.len())
                    .filter(|&bytes| bytes <= MAX_TOTAL_NAME_BYTES)
                    .ok_or(PeError::Malformed("export names exceed total size limit"))?;
                (None, Some(forwarder))
            } else {
                (Some(rva), None)
            };

            exports.push(ExportedFunction {
                name,
                ordinal,
                rva,
                forwarder,
            });
        }
    }

    Ok(exports)
}
