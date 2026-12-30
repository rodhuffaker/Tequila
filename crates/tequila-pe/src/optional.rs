use crate::error::PeError;
use crate::reader::{read_u16, read_u32, read_u64};

pub const PE32_PLUS_MAGIC: u16 = 0x20b;
pub const PE32_MAGIC: u16 = 0x10b;
/// The specification allows more, but every real linker emits 16 and a
/// larger count is a sign of a malicious or corrupted file; we clamp reads
/// to this so a bogus count can't force an unbounded allocation.
pub const MAX_DATA_DIRECTORIES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DataDirectory {
    pub virtual_address: u32,
    pub size: u32,
}

impl DataDirectory {
    pub fn is_present(&self) -> bool {
        self.virtual_address != 0 && self.size != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirectoryIndex {
    Export = 0,
    Import = 1,
    Resource = 2,
    Exception = 3,
    Security = 4,
    BaseReloc = 5,
    Debug = 6,
    Architecture = 7,
    GlobalPtr = 8,
    Tls = 9,
    LoadConfig = 10,
    BoundImport = 11,
    Iat = 12,
    DelayImport = 13,
    ComDescriptor = 14,
    Reserved = 15,
}

/// `IMAGE_OPTIONAL_HEADER64`. PE32 (`0x10b`) headers are rejected at parse
/// time — 32-bit is out of scope per the project constitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalHeader64 {
    pub magic: u16,
    pub address_of_entry_point: u32,
    pub image_base: u64,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub size_of_stack_reserve: u64,
    pub size_of_stack_commit: u64,
    pub size_of_heap_reserve: u64,
    pub size_of_heap_commit: u64,
    pub number_of_rva_and_sizes: u32,
    pub data_directories: Vec<DataDirectory>,
}

impl OptionalHeader64 {
    /// `size_of_optional_header` is the COFF-header-declared size; it bounds
    /// how many data directory entries we're allowed to read even if the
    /// declared `NumberOfRvaAndSizes` claims more.
    pub fn parse(
        data: &[u8],
        offset: usize,
        size_of_optional_header: u16,
    ) -> Result<Self, PeError> {
        let magic = read_u16(data, offset, "optional header magic")?;
        if magic == PE32_MAGIC {
            return Err(PeError::UnsupportedOptionalHeaderMagic(magic));
        }
        if magic != PE32_PLUS_MAGIC {
            return Err(PeError::UnsupportedOptionalHeaderMagic(magic));
        }

        let address_of_entry_point = read_u32(data, offset + 16, "AddressOfEntryPoint")?;
        let image_base = read_u64(data, offset + 24, "ImageBase")?;
        let section_alignment = read_u32(data, offset + 32, "SectionAlignment")?;
        let file_alignment = read_u32(data, offset + 36, "FileAlignment")?;
        let size_of_image = read_u32(data, offset + 56, "SizeOfImage")?;
        let size_of_headers = read_u32(data, offset + 60, "SizeOfHeaders")?;
        let subsystem = read_u16(data, offset + 68, "Subsystem")?;
        let dll_characteristics = read_u16(data, offset + 70, "DllCharacteristics")?;
        let size_of_stack_reserve = read_u64(data, offset + 72, "SizeOfStackReserve")?;
        let size_of_stack_commit = read_u64(data, offset + 80, "SizeOfStackCommit")?;
        let size_of_heap_reserve = read_u64(data, offset + 88, "SizeOfHeapReserve")?;
        let size_of_heap_commit = read_u64(data, offset + 96, "SizeOfHeapCommit")?;
        let number_of_rva_and_sizes = read_u32(data, offset + 108, "NumberOfRvaAndSizes")?;

        let fixed_part_size: usize = 112;
        let declared_dirs = number_of_rva_and_sizes as usize;
        let room_for_dirs = (size_of_optional_header as usize).saturating_sub(fixed_part_size) / 8;
        let dir_count = declared_dirs.min(room_for_dirs).min(MAX_DATA_DIRECTORIES);

        let mut data_directories = Vec::with_capacity(dir_count);
        for i in 0..dir_count {
            let dir_offset = offset + fixed_part_size + i * 8;
            let virtual_address = read_u32(data, dir_offset, "data directory RVA")?;
            let size = read_u32(data, dir_offset + 4, "data directory size")?;
            data_directories.push(DataDirectory {
                virtual_address,
                size,
            });
        }

        Ok(Self {
            magic,
            address_of_entry_point,
            image_base,
            section_alignment,
            file_alignment,
            size_of_image,
            size_of_headers,
            subsystem,
            dll_characteristics,
            size_of_stack_reserve,
            size_of_stack_commit,
            size_of_heap_reserve,
            size_of_heap_commit,
            number_of_rva_and_sizes,
            data_directories,
        })
    }

    pub fn data_directory(&self, index: DataDirectoryIndex) -> Option<DataDirectory> {
        let dir = *self.data_directories.get(index as usize)?;
        dir.is_present().then_some(dir)
    }
}

/// `IMAGE_OPTIONAL_HEADER32`: the PE32 (32-bit) counterpart of
/// [`OptionalHeader64`], for Tequila's 32-bit compatibility-mode support
/// (`tequila-abi32`). Same field set in spirit, but laid out differently —
/// PE32 has an extra `base_of_data` field `OptionalHeader64` does not, and
/// `image_base`/the stack and heap reserve/commit sizes are 4 bytes here,
/// not 8 — so this is a separate parser rather than a width parameter on
/// the existing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalHeader32 {
    pub magic: u16,
    pub address_of_entry_point: u32,
    pub base_of_code: u32,
    /// PE32-only; `OptionalHeader64` has no equivalent field.
    pub base_of_data: u32,
    pub image_base: u32,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub size_of_stack_reserve: u32,
    pub size_of_stack_commit: u32,
    pub size_of_heap_reserve: u32,
    pub size_of_heap_commit: u32,
    pub number_of_rva_and_sizes: u32,
    pub data_directories: Vec<DataDirectory>,
}

impl OptionalHeader32 {
    /// As [`OptionalHeader64::parse`], but for the PE32 field layout.
    pub fn parse(
        data: &[u8],
        offset: usize,
        size_of_optional_header: u16,
    ) -> Result<Self, PeError> {
        let magic = read_u16(data, offset, "optional header magic")?;
        if magic == PE32_PLUS_MAGIC {
            return Err(PeError::UnsupportedOptionalHeaderMagic(magic));
        }
        if magic != PE32_MAGIC {
            return Err(PeError::UnsupportedOptionalHeaderMagic(magic));
        }

        let address_of_entry_point = read_u32(data, offset + 16, "AddressOfEntryPoint")?;
        let base_of_code = read_u32(data, offset + 20, "BaseOfCode")?;
        let base_of_data = read_u32(data, offset + 24, "BaseOfData")?;
        let image_base = read_u32(data, offset + 28, "ImageBase")?;
        let section_alignment = read_u32(data, offset + 32, "SectionAlignment")?;
        let file_alignment = read_u32(data, offset + 36, "FileAlignment")?;
        let size_of_image = read_u32(data, offset + 56, "SizeOfImage")?;
        let size_of_headers = read_u32(data, offset + 60, "SizeOfHeaders")?;
        let subsystem = read_u16(data, offset + 68, "Subsystem")?;
        let dll_characteristics = read_u16(data, offset + 70, "DllCharacteristics")?;
        let size_of_stack_reserve = read_u32(data, offset + 72, "SizeOfStackReserve")?;
        let size_of_stack_commit = read_u32(data, offset + 76, "SizeOfStackCommit")?;
        let size_of_heap_reserve = read_u32(data, offset + 80, "SizeOfHeapReserve")?;
        let size_of_heap_commit = read_u32(data, offset + 84, "SizeOfHeapCommit")?;
        let number_of_rva_and_sizes = read_u32(data, offset + 92, "NumberOfRvaAndSizes")?;

        let fixed_part_size: usize = 96;
        let declared_dirs = number_of_rva_and_sizes as usize;
        let room_for_dirs = (size_of_optional_header as usize).saturating_sub(fixed_part_size) / 8;
        let dir_count = declared_dirs.min(room_for_dirs).min(MAX_DATA_DIRECTORIES);

        let mut data_directories = Vec::with_capacity(dir_count);
        for i in 0..dir_count {
            let dir_offset = offset + fixed_part_size + i * 8;
            let virtual_address = read_u32(data, dir_offset, "data directory RVA")?;
            let size = read_u32(data, dir_offset + 4, "data directory size")?;
            data_directories.push(DataDirectory {
                virtual_address,
                size,
            });
        }

        Ok(Self {
            magic,
            address_of_entry_point,
            base_of_code,
            base_of_data,
            image_base,
            section_alignment,
            file_alignment,
            size_of_image,
            size_of_headers,
            subsystem,
            dll_characteristics,
            size_of_stack_reserve,
            size_of_stack_commit,
            size_of_heap_reserve,
            size_of_heap_commit,
            number_of_rva_and_sizes,
            data_directories,
        })
    }

    pub fn data_directory(&self, index: DataDirectoryIndex) -> Option<DataDirectory> {
        let dir = *self.data_directories.get(index as usize)?;
        dir.is_present().then_some(dir)
    }
}
