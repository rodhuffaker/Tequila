use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_cstr, read_u16, read_u64};
use crate::sections::SectionTable;

const IMPORT_DESCRIPTOR_SIZE: usize = 20;
const THUNK_SIZE64: usize = 8;
const THUNK_SIZE32: usize = 4;
const ORDINAL_FLAG64: u64 = 0x8000_0000_0000_0000;
const ORDINAL_FLAG32: u64 = 0x8000_0000;
/// Defends against a corrupt or hostile import table producing an
/// unbounded thunk chain.
const MAX_FUNCTIONS_PER_MODULE: usize = 16_384;
const MAX_MODULES: usize = 4_096;
const MAX_TOTAL_FUNCTIONS: usize = 262_144;
const MAX_TOTAL_NAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct ImportBudget {
    functions: usize,
    name_bytes: usize,
}

impl ImportBudget {
    fn add_function(&mut self) -> Result<(), PeError> {
        self.functions = self
            .functions
            .checked_add(1)
            .filter(|&count| count <= MAX_TOTAL_FUNCTIONS)
            .ok_or(PeError::Malformed(
                "import table exceeds total function limit",
            ))?;
        Ok(())
    }

    fn add_name(&mut self, name: &str) -> Result<(), PeError> {
        self.name_bytes = self
            .name_bytes
            .checked_add(name.len())
            .filter(|&bytes| bytes <= MAX_TOTAL_NAME_BYTES)
            .ok_or(PeError::Malformed("import names exceed total size limit"))?;
        Ok(())
    }
}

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
    sections
        .rva_to_offset(rva)
        .ok_or(PeError::Malformed(context))
}

fn read_thunk_chain(
    data: &[u8],
    sections: &SectionTable,
    thunk_table_rva: u32,
    iat_rva: u32,
    thunk_size: usize,
    budget: &mut ImportBudget,
) -> Result<Vec<ImportedFunction>, PeError> {
    let ordinal_flag = if thunk_size == 8 {
        ORDINAL_FLAG64
    } else {
        ORDINAL_FLAG32
    };
    let mut functions = Vec::new();
    let mut i = 0usize;
    loop {
        if i >= MAX_FUNCTIONS_PER_MODULE {
            return Err(PeError::Malformed(
                "import thunk chain exceeds sanity limit",
            ));
        }
        let thunk_rva = thunk_table_rva
            .checked_add((i * thunk_size) as u32)
            .ok_or(PeError::Malformed("import thunk RVA overflow"))?;
        let thunk_offset = rva_to_offset(sections, thunk_rva, "import thunk entry")?;
        let thunk: u64 = if thunk_size == 8 {
            read_u64(data, thunk_offset as usize, "import thunk value")?
        } else {
            crate::reader::read_u32(data, thunk_offset as usize, "import thunk value")? as u64
        };
        if thunk == 0 {
            break;
        }
        budget.add_function()?;

        let iat_rva = iat_rva
            .checked_add((i * thunk_size) as u32)
            .ok_or(PeError::Malformed(
                "import address table extends past 4 GiB",
            ))?;

        if thunk & ordinal_flag != 0 {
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
            budget.add_name(&name)?;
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

/// PE32+'s import table: 8-byte thunks.
pub fn parse_imports(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<ImportedModule>, PeError> {
    parse_imports_sized(data, sections, dir, THUNK_SIZE64)
}

/// PE32's import table: 4-byte thunks, otherwise identical in shape.
pub fn parse_imports32(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<ImportedModule>, PeError> {
    parse_imports_sized(data, sections, dir, THUNK_SIZE32)
}

fn parse_imports_sized(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
    thunk_size: usize,
) -> Result<Vec<ImportedModule>, PeError> {
    let mut modules = Vec::new();
    let mut i = 0usize;
    let mut budget = ImportBudget::default();
    let directory_end = dir
        .virtual_address
        .checked_add(dir.size)
        .ok_or(PeError::Malformed("import directory range overflow"))?;
    loop {
        if i >= MAX_MODULES {
            return Err(PeError::Malformed("import directory exceeds sanity limit"));
        }
        let descriptor_rva = dir
            .virtual_address
            .checked_add((i * IMPORT_DESCRIPTOR_SIZE) as u32)
            .ok_or(PeError::Malformed("import descriptor RVA overflow"))?;
        let descriptor_end = descriptor_rva
            .checked_add(IMPORT_DESCRIPTOR_SIZE as u32)
            .ok_or(PeError::Malformed("import descriptor range overflow"))?;
        // The import directory table is terminated by a null descriptor;
        // running past its declared size before finding one is malformed.
        if descriptor_end > directory_end {
            return Err(PeError::Malformed(
                "import directory missing null terminator",
            ));
        }
        let descriptor_offset = rva_to_offset(sections, descriptor_rva, "import descriptor")?;

        let original_first_thunk =
            crate::reader::read_u32(data, descriptor_offset as usize, "OriginalFirstThunk")?;
        let name_rva =
            crate::reader::read_u32(data, descriptor_offset as usize + 12, "import Name")?;
        let first_thunk =
            crate::reader::read_u32(data, descriptor_offset as usize + 16, "FirstThunk")?;

        if original_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }

        let name_offset = rva_to_offset(sections, name_rva, "import module name")?;
        let name = read_cstr(data, name_offset as usize, "import module name")?;
        budget.add_name(&name)?;

        let thunk_table_rva = if original_first_thunk != 0 {
            original_first_thunk
        } else {
            first_thunk
        };
        let functions = read_thunk_chain(
            data,
            sections,
            thunk_table_rva,
            first_thunk,
            thunk_size,
            &mut budget,
        )?;

        modules.push(ImportedModule {
            name,
            iat_rva: first_thunk,
            functions,
        });
        i += 1;
    }
    Ok(modules)
}

const DELAY_DESCRIPTOR_SIZE: usize = 32;

/// The delay-load import directory (`IMAGE_DELAYLOAD_DESCRIPTOR`s), as the
/// same modules-and-functions a normal import table gives: each function's
/// `iat_rva` is its slot in the delay-load address table, which initially
/// points at a thunk that loads the module on first use. A loader that
/// binds those slots up front makes the delay a no-op, which is what
/// Tequila does. Only the RVA form (attribute bit 0, what every modern
/// linker writes) is understood.
/// PE32+'s delay-load import table: 8-byte thunks.
pub fn parse_delay_imports(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<ImportedModule>, PeError> {
    parse_delay_imports_sized(data, sections, dir, THUNK_SIZE64)
}

/// PE32's delay-load import table: 4-byte thunks.
pub fn parse_delay_imports32(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<Vec<ImportedModule>, PeError> {
    parse_delay_imports_sized(data, sections, dir, THUNK_SIZE32)
}

fn parse_delay_imports_sized(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
    thunk_size: usize,
) -> Result<Vec<ImportedModule>, PeError> {
    let mut modules = Vec::new();
    let mut budget = ImportBudget::default();
    let directory_end = dir
        .virtual_address
        .checked_add(dir.size)
        .ok_or(PeError::Malformed("delay import directory range overflow"))?;
    for i in 0..MAX_MODULES {
        let at = dir
            .virtual_address
            .checked_add((i * DELAY_DESCRIPTOR_SIZE) as u32)
            .ok_or(PeError::Malformed("delay import descriptor RVA overflow"))?;
        if at >= directory_end {
            break; // the directory's size ended without a terminator; accept it
        }
        let descriptor_end = at
            .checked_add(DELAY_DESCRIPTOR_SIZE as u32)
            .ok_or(PeError::Malformed("delay import descriptor range overflow"))?;
        if descriptor_end > directory_end {
            return Err(PeError::Malformed("partial delay import descriptor"));
        }
        let offset = rva_to_offset(sections, at, "delay import descriptor")? as usize;
        let attributes = crate::reader::read_u32(data, offset, "delay import attributes")?;
        let name_rva = crate::reader::read_u32(data, offset + 4, "delay import name")?;
        let iat_rva = crate::reader::read_u32(data, offset + 12, "delay import address table")?;
        let int_rva = crate::reader::read_u32(data, offset + 16, "delay import name table")?;
        if attributes == 0 && name_rva == 0 && iat_rva == 0 && int_rva == 0 {
            break;
        }
        if attributes & 1 == 0 {
            return Err(PeError::Malformed(
                "delay import descriptor uses virtual addresses",
            ));
        }
        let name_offset = rva_to_offset(sections, name_rva, "delay import module name")?;
        let name = read_cstr(data, name_offset as usize, "delay import module name")?;
        budget.add_name(&name)?;
        let functions =
            read_thunk_chain(data, sections, int_rva, iat_rva, thunk_size, &mut budget)?;
        modules.push(ImportedModule {
            name,
            iat_rva,
            functions,
        });
    }
    Ok(modules)
}
