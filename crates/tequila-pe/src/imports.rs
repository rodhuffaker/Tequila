use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_cstr, read_u16, read_u64};
use crate::sections::SectionTable;

const IMPORT_DESCRIPTOR_SIZE: usize = 20;
const THUNK_SIZE: usize = 8; // PE32+ thunks are 64-bit.
const ORDINAL_FLAG: u64 = 0x8000_0000_0000_0000;
/// Defends against a corrupt or hostile import table producing an
/// unbounded thunk chain.
const MAX_FUNCTIONS_PER_MODULE: usize = 16_384;
const MAX_MODULES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFunction {
    pub name: Option<String>,
    pub ordinal: Option<u16>,
    pub hint: Option<u16>,
    /// RVA of this function's slot in the Import Address Table: the 8-byte
    /// cell a loader overwrites with the resolved address, and the one
    /// the image's code calls through.
    pub iat_rva: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedModule {
    pub name: String,
    /// RVA of this module's Import Address Table (`FirstThunk`); function
    /// `i` has its slot at `iat_rva + 8 * i`.
    pub iat_rva: u32,
    pub functions: Vec<ImportedFunction>,
}

fn rva_to_offset(sections: &SectionTable, rva: u32, context: &'static str) -> Result<u32, PeError> {
    sections.rva_to_offset(rva).ok_or(PeError::Malformed(context))
}

fn read_thunk_chain(
    data: &[u8],
    sections: &SectionTable,
    thunk_table_rva: u32,
    iat_rva: u32,
) -> Result<Vec<ImportedFunction>, PeError> {
    let mut functions = Vec::new();
    let mut i = 0usize;
    loop {
        if i >= MAX_FUNCTIONS_PER_MODULE {
            return Err(PeError::Malformed("import thunk chain exceeds sanity limit"));
        }
        let thunk_rva = thunk_table_rva as usize + i * THUNK_SIZE;
        let thunk_offset = rva_to_offset(sections, thunk_rva as u32, "import thunk entry")?;
        let thunk = read_u64(data, thunk_offset as usize, "import thunk value")?;
        if thunk == 0 {
            break;
        }

        let iat_rva = iat_rva
            .checked_add((i * THUNK_SIZE) as u32)
            .ok_or(PeError::Malformed("import address table extends past 4 GiB"))?;

        if thunk & ORDINAL_FLAG != 0 {
            functions.push(ImportedFunction {
                name: None,
                ordinal: Some((thunk & 0xffff) as u16),
                hint: None,
                iat_rva,
            });
        } else {
            let ibn_rva = (thunk & 0x7fff_ffff) as u32;
            let ibn_offset = rva_to_offset(sections, ibn_rva, "IMAGE_IMPORT_BY_NAME")?;
            let hint = read_u16(data, ibn_offset as usize, "import hint")?;
            let name = read_cstr(data, ibn_offset as usize + 2, "import name")?;
            functions.push(ImportedFunction {
                name: Some(name),
                ordinal: None,
                hint: Some(hint),
                iat_rva,
            });
        }
        i += 1;
    }
    Ok(functions)
}

pub fn parse_imports(data: &[u8], sections: &SectionTable, dir: DataDirectory) -> Result<Vec<ImportedModule>, PeError> {
    let mut modules = Vec::new();
    let mut i = 0usize;
    loop {
        if i >= MAX_MODULES {
            return Err(PeError::Malformed("import directory exceeds sanity limit"));
        }
        let descriptor_rva = dir.virtual_address as usize + i * IMPORT_DESCRIPTOR_SIZE;
        // The import directory table is terminated by a null descriptor;
        // running past its declared size before finding one is malformed.
        if descriptor_rva as u32 >= dir.virtual_address + dir.size {
            return Err(PeError::Malformed("import directory missing null terminator"));
        }
        let descriptor_offset = rva_to_offset(sections, descriptor_rva as u32, "import descriptor")?;

        let original_first_thunk = crate::reader::read_u32(data, descriptor_offset as usize, "OriginalFirstThunk")?;
        let name_rva = crate::reader::read_u32(data, descriptor_offset as usize + 12, "import Name")?;
        let first_thunk = crate::reader::read_u32(data, descriptor_offset as usize + 16, "FirstThunk")?;

        if original_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }

        let name_offset = rva_to_offset(sections, name_rva, "import module name")?;
        let name = read_cstr(data, name_offset as usize, "import module name")?;

        let thunk_table_rva = if original_first_thunk != 0 { original_first_thunk } else { first_thunk };
        let functions = read_thunk_chain(data, sections, thunk_table_rva, first_thunk)?;

        modules.push(ImportedModule {
            name,
            iat_rva: first_thunk,
            functions,
        });
        i += 1;
    }
    Ok(modules)
}
