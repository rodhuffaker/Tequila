use crate::coff::CoffHeader;
use crate::dos::DosHeader;
use crate::error::PeError;
use crate::exceptions::{self, RuntimeFunction};
use crate::exports::{self, ExportedFunction};
use crate::imports::{self, ImportedModule};
use crate::optional::{DataDirectoryIndex, OptionalHeader32, OptionalHeader64};
use crate::relocations::{self, Relocation};
use crate::resources::{self, ResourceDirectory};
use crate::sections::SectionTable;
use crate::tls::{self, TlsDirectory, TlsDirectory32};

/// A parsed PE32+ image. Parsing the headers and section table happens
/// eagerly (`parse`); data-directory contents (imports, exports,
/// relocations, TLS, exceptions, resources) are parsed lazily on request
/// since not every caller needs every directory and some are expensive to
/// walk (large resource trees, large relocation tables).
pub struct PeImage<'a> {
    data: &'a [u8],
    pub dos_header: DosHeader,
    pub coff_header: CoffHeader,
    pub optional_header: OptionalHeader64,
    pub sections: SectionTable,
}

impl<'a> PeImage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, PeError> {
        let dos_header = DosHeader::parse(data)?;
        let (coff_header, optional_header_offset) =
            CoffHeader::parse(data, dos_header.e_lfanew as usize)?;
        let optional_header = OptionalHeader64::parse(
            data,
            optional_header_offset,
            coff_header.size_of_optional_header,
        )?;
        let section_table_offset =
            optional_header_offset + coff_header.size_of_optional_header as usize;
        let sections =
            SectionTable::parse(data, section_table_offset, coff_header.number_of_sections)?;

        Ok(Self {
            data,
            dos_header,
            coff_header,
            optional_header,
            sections,
        })
    }

    pub fn imports(&self) -> Result<Vec<ImportedModule>, PeError> {
        let mut modules = match self
            .optional_header
            .data_directory(DataDirectoryIndex::Import)
        {
            Some(dir) => imports::parse_imports(self.data, &self.sections, dir)?,
            None => Vec::new(),
        };
        // Delay-load imports are listed after the ordinary ones.
        if let Some(dir) = self
            .optional_header
            .data_directory(DataDirectoryIndex::DelayImport)
        {
            modules.extend(imports::parse_delay_imports(
                self.data,
                &self.sections,
                dir,
            )?);
        }
        Ok(modules)
    }

    pub fn exports(&self) -> Result<Vec<ExportedFunction>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Export)
        {
            Some(dir) => exports::parse_exports(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    pub fn base_relocations(&self) -> Result<Vec<Relocation>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::BaseReloc)
        {
            Some(dir) => relocations::parse_base_relocations(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    pub fn tls_directory(&self) -> Result<Option<TlsDirectory>, PeError> {
        match self.optional_header.data_directory(DataDirectoryIndex::Tls) {
            Some(dir) => tls::parse_tls(self.data, &self.sections, dir).map(Some),
            None => Ok(None),
        }
    }

    pub fn exception_table(&self) -> Result<Vec<RuntimeFunction>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Exception)
        {
            Some(dir) => exceptions::parse_exception_table(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    pub fn resources(&self) -> Result<Option<ResourceDirectory>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Resource)
        {
            Some(dir) => resources::parse_resources(self.data, &self.sections, dir).map(Some),
            None => Ok(None),
        }
    }
}

/// A parsed PE32 (32-bit) image, for `tequila-abi32`'s compatibility-mode
/// support — Tequila's PE32+ path (`PeImage`) and this one share whatever
/// genuinely does not depend on pointer width (the DOS/COFF headers, the
/// section table, and every data directory here except imports, which
/// RVAs alone fully describe), and differ only where the format actually
/// does: the optional header's own layout, and import-thunk width (4
/// bytes here, 8 for PE32+).
pub struct PeImage32<'a> {
    data: &'a [u8],
    pub dos_header: DosHeader,
    pub coff_header: CoffHeader,
    pub optional_header: OptionalHeader32,
    pub sections: SectionTable,
}

impl<'a> PeImage32<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, PeError> {
        let dos_header = DosHeader::parse(data)?;
        let (coff_header, optional_header_offset) =
            CoffHeader::parse(data, dos_header.e_lfanew as usize)?;
        let optional_header = OptionalHeader32::parse(
            data,
            optional_header_offset,
            coff_header.size_of_optional_header,
        )?;
        let section_table_offset =
            optional_header_offset + coff_header.size_of_optional_header as usize;
        let sections =
            SectionTable::parse(data, section_table_offset, coff_header.number_of_sections)?;

        Ok(Self {
            data,
            dos_header,
            coff_header,
            optional_header,
            sections,
        })
    }

    pub fn imports(&self) -> Result<Vec<ImportedModule>, PeError> {
        let mut modules = match self
            .optional_header
            .data_directory(DataDirectoryIndex::Import)
        {
            Some(dir) => imports::parse_imports32(self.data, &self.sections, dir)?,
            None => Vec::new(),
        };
        if let Some(dir) = self
            .optional_header
            .data_directory(DataDirectoryIndex::DelayImport)
        {
            modules.extend(imports::parse_delay_imports32(
                self.data,
                &self.sections,
                dir,
            )?);
        }
        Ok(modules)
    }

    pub fn exports(&self) -> Result<Vec<ExportedFunction>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Export)
        {
            Some(dir) => exports::parse_exports(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    pub fn base_relocations(&self) -> Result<Vec<Relocation>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::BaseReloc)
        {
            Some(dir) => relocations::parse_base_relocations(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    /// [`TlsDirectory32`] - `IMAGE_TLS_DIRECTORY32`'s own, narrower
    /// 24-byte layout, not [`TlsDirectory`]'s 40-byte PE32+ one (an
    /// earlier version called [`tls::parse_tls`] here directly, which
    /// read every field at the wrong offset against a real PE32 image).
    pub fn tls_directory(&self) -> Result<Option<TlsDirectory32>, PeError> {
        match self.optional_header.data_directory(DataDirectoryIndex::Tls) {
            Some(dir) => tls::parse_tls32(self.data, &self.sections, dir).map(Some),
            None => Ok(None),
        }
    }

    pub fn exception_table(&self) -> Result<Vec<RuntimeFunction>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Exception)
        {
            Some(dir) => exceptions::parse_exception_table(self.data, &self.sections, dir),
            None => Ok(Vec::new()),
        }
    }

    pub fn resources(&self) -> Result<Option<ResourceDirectory>, PeError> {
        match self
            .optional_header
            .data_directory(DataDirectoryIndex::Resource)
        {
            Some(dir) => resources::parse_resources(self.data, &self.sections, dir).map(Some),
            None => Ok(None),
        }
    }
}
