//! Fixture-based tests for the PE32+ parser.
//!
//! Fixtures are hand-assembled byte-for-byte via [`Writer`]/[`build_pe`]
//! rather than produced by an external toolchain, so every field's meaning
//! is pinned down explicitly and forward references (e.g. an import
//! descriptor pointing at a name string written later) are recorded at
//! write time and patched in, rather than computed by hand up front.

use std::collections::HashMap;

use crate::{
    DataDirectory, DataDirectoryIndex, Machine, PeError, PeImage, PeImage32, RelocationType,
    ResourceId, ResourceNode, PE32_PLUS_MAGIC,
};

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn pos(&self) -> u32 {
        self.buf.len() as u32
    }

    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    fn cstr(&mut self, s: &str) {
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    fn pad_to(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    fn patch_u32(&mut self, at: u32, v: u32) {
        self.buf[at as usize..at as usize + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn patch_u64(&mut self, at: u32, v: u64) {
        self.buf[at as usize..at as usize + 8].copy_from_slice(&v.to_le_bytes());
    }
}

fn align_up(v: u32, align: u32) -> u32 {
    v.div_ceil(align) * align
}

struct SectionSpec {
    name: &'static str,
    virtual_address: u32,
    data: Vec<u8>,
    characteristics: u32,
}

const FILE_ALIGNMENT: u32 = 0x200;
const SECTION_ALIGNMENT: u32 = 0x1000;
const NUM_DIRS: u32 = 16;

/// Assembles a complete, well-formed PE32+ image from a section list and a
/// sparse set of data directory entries (by [`DataDirectoryIndex`]).
fn build_pe(sections: &[SectionSpec], data_directories: &HashMap<usize, DataDirectory>) -> Vec<u8> {
    let pe_header_offset: u32 = 0x40;
    let optional_header_size: u32 = 112 + NUM_DIRS * 8;
    let section_table_offset = pe_header_offset + 4 + 20 + optional_header_size;
    let headers_size_raw = section_table_offset + sections.len() as u32 * 40;
    let size_of_headers = align_up(headers_size_raw, FILE_ALIGNMENT);

    let mut section_file_infos = Vec::new();
    let mut file_offset = size_of_headers;
    for s in sections {
        let raw_size = align_up(s.data.len() as u32, FILE_ALIGNMENT);
        section_file_infos.push((file_offset, raw_size));
        file_offset += raw_size;
    }

    let size_of_image = sections
        .iter()
        .map(|s| align_up(s.virtual_address + s.data.len() as u32, SECTION_ALIGNMENT))
        .max()
        .unwrap_or(SECTION_ALIGNMENT);

    let mut w = Writer::new();

    // DOS header: only e_magic and e_lfanew are meaningful to the parser.
    w.bytes(b"MZ");
    while w.pos() < 0x3c {
        w.u8(0);
    }
    w.u32(pe_header_offset);
    while w.pos() < pe_header_offset {
        w.u8(0);
    }

    // PE signature + COFF header.
    w.bytes(b"PE\0\0");
    w.u16(0x8664); // IMAGE_FILE_MACHINE_AMD64
    w.u16(sections.len() as u16);
    w.u32(0); // TimeDateStamp
    w.u32(0); // PointerToSymbolTable
    w.u32(0); // NumberOfSymbols
    w.u16(optional_header_size as u16);
    w.u16(0x0002); // IMAGE_FILE_EXECUTABLE_IMAGE

    // Optional header (PE32+).
    let optional_header_start = w.pos();
    w.u16(PE32_PLUS_MAGIC);
    w.u8(0);
    w.u8(0); // linker version
    w.u32(0); // SizeOfCode
    w.u32(0); // SizeOfInitializedData
    w.u32(0); // SizeOfUninitializedData
    w.u32(
        sections
            .first()
            .map(|s| s.virtual_address)
            .unwrap_or(0x1000),
    ); // AddressOfEntryPoint
    w.u32(
        sections
            .first()
            .map(|s| s.virtual_address)
            .unwrap_or(0x1000),
    ); // BaseOfCode
    w.u64(0x1_4000_0000); // ImageBase
    w.u32(SECTION_ALIGNMENT);
    w.u32(FILE_ALIGNMENT);
    w.u16(6);
    w.u16(0); // OS version
    w.u16(0);
    w.u16(0); // image version
    w.u16(6);
    w.u16(0); // subsystem version
    w.u32(0); // Win32VersionValue
    w.u32(size_of_image);
    w.u32(size_of_headers);
    w.u32(0); // CheckSum
    w.u16(3); // IMAGE_SUBSYSTEM_WINDOWS_CUI
    w.u16(0); // DllCharacteristics
    w.u64(0x100000);
    w.u64(0x1000); // stack reserve/commit
    w.u64(0x100000);
    w.u64(0x1000); // heap reserve/commit
    w.u32(0); // LoaderFlags
    w.u32(NUM_DIRS);
    for i in 0..NUM_DIRS {
        let dir = data_directories
            .get(&(i as usize))
            .copied()
            .unwrap_or_default();
        w.u32(dir.virtual_address);
        w.u32(dir.size);
    }
    assert_eq!(w.pos() - optional_header_start, optional_header_size);

    // Section headers.
    for (i, s) in sections.iter().enumerate() {
        let mut name_bytes = [0u8; 8];
        let raw = s.name.as_bytes();
        let n = raw.len().min(8);
        name_bytes[..n].copy_from_slice(&raw[..n]);
        w.bytes(&name_bytes);
        w.u32(s.data.len() as u32); // VirtualSize
        w.u32(s.virtual_address);
        w.u32(section_file_infos[i].1); // SizeOfRawData
        w.u32(section_file_infos[i].0); // PointerToRawData
        w.u32(0);
        w.u32(0);
        w.u16(0);
        w.u16(0);
        w.u32(s.characteristics);
    }

    while w.pos() < size_of_headers {
        w.u8(0);
    }

    for (i, s) in sections.iter().enumerate() {
        assert_eq!(
            w.pos(),
            section_file_infos[i].0,
            "section {} landed at unexpected file offset",
            s.name
        );
        w.bytes(&s.data);
        while w.pos() < section_file_infos[i].0 + section_file_infos[i].1 {
            w.u8(0);
        }
    }

    w.buf
}

fn minimal_pe() -> Vec<u8> {
    let text = vec![0xC3u8; 16]; // `ret`
    let sections = [SectionSpec {
        name: ".text",
        virtual_address: 0x1000,
        data: text,
        characteristics: 0x6000_0020,
    }];
    build_pe(&sections, &HashMap::new())
}

#[test]
fn parses_minimal_headers_and_sections() {
    let data = minimal_pe();
    let image = PeImage::parse(&data).expect("minimal PE should parse");

    assert_eq!(image.coff_header.machine, Machine::Amd64);
    assert_eq!(image.coff_header.number_of_sections, 1);
    assert_eq!(image.optional_header.magic, PE32_PLUS_MAGIC);
    assert_eq!(image.sections.0.len(), 1);
    assert_eq!(image.sections.0[0].name(), ".text");
    assert!(image.imports().unwrap().is_empty());
    assert!(image.exports().unwrap().is_empty());
    assert!(image.base_relocations().unwrap().is_empty());
    assert!(image.tls_directory().unwrap().is_none());
    assert!(image.exception_table().unwrap().is_empty());
    assert!(image.resources().unwrap().is_none());
}

#[test]
fn rejects_empty_input() {
    assert!(matches!(
        PeImage::parse(&[]),
        Err(PeError::Truncated { .. })
    ));
}

#[test]
fn rejects_bad_dos_magic() {
    let mut data = minimal_pe();
    data[0] = b'X';
    assert!(matches!(
        PeImage::parse(&data),
        Err(PeError::BadDosMagic(_))
    ));
}

#[test]
fn rejects_truncated_dos_header() {
    let data = minimal_pe();
    let truncated = &data[..40];
    assert!(matches!(
        PeImage::parse(truncated),
        Err(PeError::Truncated { .. })
    ));
}

#[test]
fn rejects_e_lfanew_past_end_of_file() {
    let mut data = minimal_pe();
    let far_offset = data.len() as u32 * 4;
    data[0x3c..0x40].copy_from_slice(&far_offset.to_le_bytes());
    assert!(matches!(
        PeImage::parse(&data),
        Err(PeError::Truncated { .. })
    ));
}

#[test]
fn rejects_bad_pe_signature() {
    let mut data = minimal_pe();
    data[0x40] = b'X';
    assert!(matches!(
        PeImage::parse(&data),
        Err(PeError::BadPeSignature(_))
    ));
}

#[test]
fn rejects_pe32_optional_header() {
    let mut data = minimal_pe();
    // Optional header magic lives right after the 20-byte COFF header.
    let magic_offset = 0x40 + 4 + 20;
    data[magic_offset..magic_offset + 2].copy_from_slice(&0x10bu16.to_le_bytes());
    assert!(matches!(
        PeImage::parse(&data),
        Err(PeError::UnsupportedOptionalHeaderMagic(0x10b))
    ));
}

#[test]
fn rejects_file_truncated_mid_section_table() {
    let data = minimal_pe();
    // Cut off partway through the (single) section header.
    let truncated = &data[..0x40 + 4 + 20 + (112 + 16 * 8) + 10];
    assert!(matches!(
        PeImage::parse(truncated),
        Err(PeError::Truncated { .. })
    ));
}

fn build_import_export_fixture() -> Vec<u8> {
    let rdata_rva = 0x2000u32;
    let mut w = Writer::new();

    let descriptor_pos = w.pos();
    w.u32(0); // OriginalFirstThunk
    w.u32(0); // TimeDateStamp
    w.u32(0); // ForwarderChain
    let name_field = w.pos();
    w.u32(0); // Name (patched)
    let first_thunk_field = w.pos();
    w.u32(0); // FirstThunk (patched)
    for _ in 0..5 {
        w.u32(0); // null terminator descriptor
    }

    let iat_pos = w.pos();
    let iat_entry_field = w.pos();
    w.u64(0); // patched to IMAGE_IMPORT_BY_NAME RVA
    w.u64(0); // null terminator

    let ibn_pos = w.pos();
    w.u16(0); // hint
    w.cstr("ExitProcess");

    let dll_name_pos = w.pos();
    w.cstr("KERNEL32.dll");
    w.pad_to(4);

    let export_dir_pos = w.pos();
    w.u32(0); // Characteristics
    w.u32(0); // TimeDateStamp
    w.u16(0);
    w.u16(0); // version
    let export_name_field = w.pos();
    w.u32(0); // Name (patched)
    w.u32(1); // Base
    w.u32(1); // NumberOfFunctions
    w.u32(1); // NumberOfNames
    let addr_functions_field = w.pos();
    w.u32(0);
    let addr_names_field = w.pos();
    w.u32(0);
    let addr_ordinals_field = w.pos();
    w.u32(0);

    let functions_array_pos = w.pos();
    w.u32(0x1000); // exported function RVA, into .text

    let names_array_pos = w.pos();
    let name_rva_field = w.pos();
    w.u32(0); // patched to exported name string

    let ordinals_array_pos = w.pos();
    w.u16(0); // ordinal index 0 -> functions[0]

    let export_module_name_pos = w.pos();
    w.cstr("testmod.dll");

    let export_func_name_pos = w.pos();
    w.cstr("TestExport");

    w.patch_u32(name_field, rdata_rva + dll_name_pos);
    w.patch_u32(first_thunk_field, rdata_rva + iat_pos);
    w.patch_u64(iat_entry_field, (rdata_rva + ibn_pos) as u64);
    w.patch_u32(export_name_field, rdata_rva + export_module_name_pos);
    w.patch_u32(addr_functions_field, rdata_rva + functions_array_pos);
    w.patch_u32(addr_names_field, rdata_rva + names_array_pos);
    w.patch_u32(addr_ordinals_field, rdata_rva + ordinals_array_pos);
    w.patch_u32(name_rva_field, rdata_rva + export_func_name_pos);

    let export_dir_rva = rdata_rva + export_dir_pos;
    let export_size = w.pos() - export_dir_pos;
    let import_dir_size = 40u32;

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::Import as usize,
        DataDirectory {
            virtual_address: rdata_rva + descriptor_pos,
            size: import_dir_size,
        },
    );
    dirs.insert(
        DataDirectoryIndex::Export as usize,
        DataDirectory {
            virtual_address: export_dir_rva,
            size: export_size,
        },
    );

    let sections = [
        SectionSpec {
            name: ".text",
            virtual_address: 0x1000,
            data: vec![0xC3u8; 16],
            characteristics: 0x6000_0020,
        },
        SectionSpec {
            name: ".rdata",
            virtual_address: rdata_rva,
            data: w.buf,
            characteristics: 0x4000_0040,
        },
    ];
    build_pe(&sections, &dirs)
}

#[test]
fn parses_imports_and_exports() {
    let data = build_import_export_fixture();
    let image = PeImage::parse(&data).expect("fixture should parse");

    let imports = image.imports().expect("imports should parse");
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].name, "KERNEL32.dll");
    assert_eq!(imports[0].functions.len(), 1);
    assert_eq!(imports[0].functions[0].name.as_deref(), Some("ExitProcess"));
    assert_eq!(imports[0].functions[0].ordinal, None);

    let exports = image.exports().expect("exports should parse");
    assert_eq!(exports.len(), 1);
    assert_eq!(exports[0].name.as_deref(), Some("TestExport"));
    assert_eq!(exports[0].ordinal, 1);
    assert_eq!(exports[0].rva, Some(0x1000));
    assert_eq!(exports[0].forwarder, None);
}

#[test]
fn parses_base_relocations_and_skips_absolute_padding() {
    let reloc_rva = 0x3000u32;
    let mut w = Writer::new();
    w.u32(0x1000); // VirtualAddress (page base)
    w.u32(14); // SizeOfBlock: 8 header + 3 entries * 2
    w.u16((3u16 << 12) | 0x004); // HIGHLOW
    w.u16((10u16 << 12) | 0x008); // DIR64
    w.u16(0); // ABSOLUTE padding, must be skipped

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::BaseReloc as usize,
        DataDirectory {
            virtual_address: reloc_rva,
            size: w.pos(),
        },
    );

    let sections = [SectionSpec {
        name: ".reloc",
        virtual_address: reloc_rva,
        data: w.buf,
        characteristics: 0x4200_0040,
    }];
    let data = build_pe(&sections, &dirs);
    let image = PeImage::parse(&data).expect("fixture should parse");

    let relocs = image.base_relocations().expect("relocations should parse");
    assert_eq!(relocs.len(), 2);
    assert_eq!(relocs[0].rva, 0x1004);
    assert_eq!(relocs[0].kind, RelocationType::HighLow);
    assert_eq!(relocs[1].rva, 0x1008);
    assert_eq!(relocs[1].kind, RelocationType::Dir64);
}

#[test]
fn parses_tls_directory() {
    let tls_rva = 0x4000u32;
    let mut w = Writer::new();
    w.u64(0x1_4000_2000);
    w.u64(0x1_4000_2010);
    w.u64(0x1_4000_3000);
    w.u64(0);
    w.u32(0);
    w.u32(0x30_0000);

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::Tls as usize,
        DataDirectory {
            virtual_address: tls_rva,
            size: w.pos(),
        },
    );

    let sections = [SectionSpec {
        name: ".tls",
        virtual_address: tls_rva,
        data: w.buf,
        characteristics: 0xC000_0040,
    }];
    let data = build_pe(&sections, &dirs);
    let image = PeImage::parse(&data).expect("fixture should parse");

    let tls = image
        .tls_directory()
        .expect("TLS directory should parse")
        .expect("TLS directory should be present");
    assert_eq!(tls.start_address_of_raw_data, 0x1_4000_2000);
    assert_eq!(tls.address_of_index, 0x1_4000_3000);
}

#[test]
fn parses_exception_table() {
    let pdata_rva = 0x5000u32;
    let mut w = Writer::new();
    w.u32(0x1000);
    w.u32(0x1010);
    w.u32(0x6000);

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::Exception as usize,
        DataDirectory {
            virtual_address: pdata_rva,
            size: w.pos(),
        },
    );

    let sections = [SectionSpec {
        name: ".pdata",
        virtual_address: pdata_rva,
        data: w.buf,
        characteristics: 0x4000_0040,
    }];
    let data = build_pe(&sections, &dirs);
    let image = PeImage::parse(&data).expect("fixture should parse");

    let entries = image
        .exception_table()
        .expect("exception table should parse");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].begin_address, 0x1000);
    assert_eq!(entries[0].end_address, 0x1010);
    assert_eq!(entries[0].unwind_info_address, 0x6000);
}

#[test]
fn parses_two_level_resource_tree() {
    let rsrc_rva = 0x6000u32;
    const NAME_FLAG: u32 = 0x8000_0000;
    let mut w = Writer::new();

    w.u32(0);
    w.u32(0);
    w.u16(0);
    w.u16(0);
    w.u16(0); // named entries
    w.u16(1); // id entries
    w.u32(6); // resource type ID
    let top_offset_field = w.pos();
    w.u32(0); // patched: subdirectory offset | NAME_FLAG

    let sub_pos = w.pos();
    w.u32(0);
    w.u32(0);
    w.u16(0);
    w.u16(0);
    w.u16(0);
    w.u16(1);
    w.u32(1033); // language ID
    let sub_offset_field = w.pos();
    w.u32(0); // patched: data entry offset, no flag

    let data_entry_pos = w.pos();
    w.u32(0x1000); // OffsetToData (RVA, not section-relative)
    w.u32(4); // Size
    w.u32(0); // CodePage
    w.u32(0); // Reserved

    w.patch_u32(top_offset_field, sub_pos | NAME_FLAG);
    w.patch_u32(sub_offset_field, data_entry_pos);

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::Resource as usize,
        DataDirectory {
            virtual_address: rsrc_rva,
            size: w.pos(),
        },
    );

    let sections = [SectionSpec {
        name: ".rsrc",
        virtual_address: rsrc_rva,
        data: w.buf,
        characteristics: 0x4000_0040,
    }];
    let data = build_pe(&sections, &dirs);
    let image = PeImage::parse(&data).expect("fixture should parse");

    let root = image
        .resources()
        .expect("resources should parse")
        .expect("resource directory should be present");
    assert_eq!(root.entries.len(), 1);
    assert_eq!(root.entries[0].id, ResourceId::Id(6));
    let ResourceNode::Directory(sub) = &root.entries[0].node else {
        panic!("expected a subdirectory node");
    };
    assert_eq!(sub.entries.len(), 1);
    assert_eq!(sub.entries[0].id, ResourceId::Id(1033));
    let ResourceNode::Data(leaf) = &sub.entries[0].node else {
        panic!("expected a data leaf node");
    };
    assert_eq!(leaf.data_rva, 0x1000);
    assert_eq!(leaf.size, 4);
}

/// Two modules: `ALPHA.dll` has a separate lookup table (INT) and IAT and
/// imports by name, by ordinal, then by name again; `GAMMA.dll` has no INT,
/// so its IAT doubles as the lookup table.
fn build_multi_import_fixture() -> (Vec<u8>, u32) {
    let rdata_rva = 0x2000u32;
    let mut w = Writer::new();

    let descriptors_pos = w.pos();
    let a_int_field = w.pos();
    w.u32(0); // A: OriginalFirstThunk
    w.u32(0);
    w.u32(0);
    let a_name_field = w.pos();
    w.u32(0);
    let a_iat_field = w.pos();
    w.u32(0);
    w.u32(0); // B: OriginalFirstThunk absent
    w.u32(0);
    w.u32(0);
    let b_name_field = w.pos();
    w.u32(0);
    let b_iat_field = w.pos();
    w.u32(0);
    for _ in 0..5 {
        w.u32(0); // terminator descriptor
    }

    let a_int_pos = w.pos();
    let a_int_slots = w.pos();
    for _ in 0..4 {
        w.u64(0);
    }
    let a_iat_pos = w.pos();
    let a_iat_slots = w.pos();
    for _ in 0..4 {
        w.u64(0);
    }
    let b_iat_pos = w.pos();
    let b_iat_slots = w.pos();
    w.u64(0);
    w.u64(0);

    let ibn = |w: &mut Writer, name: &str| {
        let pos = w.pos();
        w.u16(0x11); // hint
        w.cstr(name);
        w.pad_to(2);
        pos
    };
    let alpha = ibn(&mut w, "Alpha");
    let beta = ibn(&mut w, "Beta");
    let gamma = ibn(&mut w, "Gamma");

    let a_name = w.pos();
    w.cstr("ALPHA.dll");
    let b_name = w.pos();
    w.cstr("GAMMA.dll");

    let ordinal_thunk = 0x8000_0000_0000_0000u64 | 7;
    for slots in [a_int_slots, a_iat_slots] {
        w.patch_u64(slots, (rdata_rva + alpha) as u64);
        w.patch_u64(slots + 8, ordinal_thunk);
        w.patch_u64(slots + 16, (rdata_rva + beta) as u64);
    }
    w.patch_u64(b_iat_slots, (rdata_rva + gamma) as u64);
    w.patch_u32(a_int_field, rdata_rva + a_int_pos);
    w.patch_u32(a_name_field, rdata_rva + a_name);
    w.patch_u32(a_iat_field, rdata_rva + a_iat_pos);
    w.patch_u32(b_name_field, rdata_rva + b_name);
    w.patch_u32(b_iat_field, rdata_rva + b_iat_pos);

    let mut dirs = HashMap::new();
    dirs.insert(
        DataDirectoryIndex::Import as usize,
        DataDirectory {
            virtual_address: rdata_rva + descriptors_pos,
            size: 60,
        },
    );
    let sections = [
        SectionSpec {
            name: ".text",
            virtual_address: 0x1000,
            data: vec![0xC3u8; 16],
            characteristics: 0x6000_0020,
        },
        SectionSpec {
            name: ".rdata",
            virtual_address: rdata_rva,
            data: w.buf,
            characteristics: 0x4000_0040,
        },
    ];
    (build_pe(&sections, &dirs), rdata_rva)
}

#[test]
fn imports_record_where_each_function_lands_in_the_iat() {
    let (data, rdata_rva) = build_multi_import_fixture();
    let image = PeImage::parse(&data).expect("fixture should parse");
    let modules = image.imports().expect("imports should parse");
    assert_eq!(modules.len(), 2);

    let alpha = &modules[0];
    assert_eq!(alpha.name, "ALPHA.dll");
    let names: Vec<_> = alpha
        .functions
        .iter()
        .map(|f| (f.name.as_deref(), f.ordinal))
        .collect();
    assert_eq!(
        names,
        [(Some("Alpha"), None), (None, Some(7)), (Some("Beta"), None)]
    );
    assert_eq!(
        alpha.functions[1].hint, None,
        "an ordinal import has no hint"
    );
    let alpha_iat = alpha.iat_rva;
    assert!(alpha_iat >= rdata_rva);
    let slots: Vec<u32> = alpha.functions.iter().map(|f| f.iat_rva).collect();
    assert_eq!(slots, [alpha_iat, alpha_iat + 8, alpha_iat + 16]);

    let gamma = &modules[1];
    assert_eq!(gamma.name, "GAMMA.dll");
    assert_eq!(gamma.functions.len(), 1);
    assert_eq!(gamma.functions[0].name.as_deref(), Some("Gamma"));
    assert_eq!(gamma.functions[0].iat_rva, gamma.iat_rva);
    assert_eq!(
        gamma.iat_rva,
        alpha_iat + 4 * 8,
        "GAMMA's IAT follows ALPHA's (3 slots + null)"
    );
}

/// The parser must agree with binutils' `objdump -p` on a real MinGW-linked
/// image. `.imports` files are produced by `tools/build-pe-fixtures.sh`
/// from objdump's output, not from Tequila.
#[test]
fn imports_agree_with_objdump_on_a_real_multi_dll_executable() {
    let exe = include_bytes!("../../../tests/pe/entry_imports_multi.exe");
    let oracle = include_str!("../../../tests/pe/entry_imports_multi.imports");

    let image = PeImage::parse(exe).expect("fixture should parse");
    let modules = image.imports().expect("imports should parse");

    let mut ours = String::new();
    for module in &modules {
        ours.push_str(&format!("{} iat={:#010x}\n", module.name, module.iat_rva));
        for f in &module.functions {
            ours.push_str(&format!(
                "  {} hint={}\n",
                f.name.as_deref().expect("all fixture imports are by name"),
                f.hint.expect("by-name imports have hints")
            ));
        }
    }
    assert_eq!(ours, oracle);

    // Each function's slot follows from its module's IAT.
    for module in &modules {
        for (i, f) in module.functions.iter().enumerate() {
            assert_eq!(f.iat_rva, module.iat_rva + 8 * i as u32);
        }
    }
}

fn import_directory_field(data: &[u8]) -> usize {
    // PE signature offset + 4 (signature) + 20 (COFF header) puts us at the
    // optional header; directories start 112 bytes in, and Import is #1.
    let pe = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
    pe + 24 + 112 + 8
}

#[test]
fn import_directory_without_a_null_terminator_is_malformed() {
    let (mut data, _) = build_multi_import_fixture();
    // Shrink the directory to exactly the two real descriptors.
    let size_field = import_directory_field(&data) + 4;
    data[size_field..size_field + 4].copy_from_slice(&40u32.to_le_bytes());
    let image = PeImage::parse(&data).expect("headers are still valid");
    assert!(matches!(image.imports(), Err(PeError::Malformed(_))));
}

#[test]
fn import_directory_outside_every_section_is_malformed() {
    let (mut data, _) = build_multi_import_fixture();
    let rva_field = import_directory_field(&data);
    data[rva_field..rva_field + 4].copy_from_slice(&0x0090_0000u32.to_le_bytes());
    let image = PeImage::parse(&data).expect("headers are still valid");
    assert!(matches!(image.imports(), Err(PeError::Malformed(_))));
}

#[test]
fn import_name_pointing_outside_the_image_is_malformed() {
    let (mut data, rdata_rva) = build_multi_import_fixture();
    // The first descriptor's Name field is 12 bytes into it; the
    // descriptors start at the beginning of .rdata's raw data.
    let image = PeImage::parse(&data).unwrap();
    let rdata = image
        .sections
        .0
        .iter()
        .find(|s| s.name() == ".rdata")
        .unwrap();
    assert_eq!(rdata.virtual_address, rdata_rva);
    let name_field = rdata.pointer_to_raw_data as usize + 12;
    data[name_field..name_field + 4].copy_from_slice(&0x00ff_0000u32.to_le_bytes());
    let image = PeImage::parse(&data).unwrap();
    assert!(matches!(image.imports(), Err(PeError::Malformed(_))));
}

/// Truncating a real image at every possible length, and corrupting every
/// byte of it in turn, may produce errors but must never panic or hang:
/// the import walker follows attacker-controlled RVAs.
#[test]
fn import_parsing_survives_truncation_and_corruption_everywhere() {
    let real = include_bytes!("../../../tests/pe/entry_imports_multi.exe").to_vec();
    let (synthetic, _) = build_multi_import_fixture();

    for data in [real, synthetic] {
        for len in 0..data.len() {
            if let Ok(image) = PeImage::parse(&data[..len]) {
                let _ = image.imports();
            }
        }
        for at in 0..data.len() {
            for value in [0x00u8, 0xff, 0x80] {
                let mut corrupted = data.clone();
                corrupted[at] = value;
                if let Ok(image) = PeImage::parse(&corrupted) {
                    let _ = image.imports();
                }
            }
        }
    }
}

/// [`PeImage32`] against real, MinGW-linked PE32 (32-bit) images, built the
/// same way as the PE32+ fixtures above but with `i686-w64-mingw32-gcc`
/// instead of `x86_64-w64-mingw32-gcc` — see `tests/pe32/`. Unlike the
/// PE32+ fixtures, these are not rebuilt by `tools/build-pe-fixtures.sh`
/// (which is wired to the 64-bit toolchain only); see `tests/pe32/README.md`.
mod pe32 {
    use super::*;
    use crate::PE32_MAGIC;

    #[test]
    fn parses_a_real_32_bit_image_and_rejects_it_as_pe32_plus() {
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");

        let image32 = PeImage32::parse(exe).expect("real PE32 fixture should parse as PE32");
        assert_eq!(image32.optional_header.magic, PE32_MAGIC);

        // The PE32+-only parser must refuse this image rather than
        // misread its differently-laid-out optional header.
        assert!(matches!(
            PeImage::parse(exe),
            Err(PeError::UnsupportedOptionalHeaderMagic(magic)) if magic == PE32_MAGIC
        ));
    }

    #[test]
    fn rejects_a_real_64_bit_image_as_pe32() {
        let exe = include_bytes!("../../../tests/pe/entry_const.exe");
        assert!(matches!(
            PeImage32::parse(exe),
            Err(PeError::UnsupportedOptionalHeaderMagic(magic)) if magic == PE32_PLUS_MAGIC
        ));
    }

    #[test]
    fn section_table_and_entry_point_agree_with_a_real_32_bit_image() {
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        let image32 = PeImage32::parse(exe).unwrap();

        assert!(!image32.sections.0.is_empty());
        let entry_rva = image32.optional_header.address_of_entry_point;
        assert!(
            image32.sections.rva_to_offset(entry_rva).is_some(),
            "entry point must land inside a real section"
        );
        // BaseOfData only exists in PE32 (the field PE32+ has no
        // equivalent of); this freestanding fixture has no writable .data
        // section at all, so it is legitimately 0 here, not a section RVA.
        assert_eq!(image32.optional_header.base_of_data, 0);
    }

    /// The 32-bit import parser (4-byte thunks) must agree with binutils'
    /// `objdump -p` on a real MinGW-linked PE32 image, same as the PE32+
    /// check above.
    #[test]
    fn imports_agree_with_objdump_on_a_real_32_bit_executable() {
        let exe = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        let oracle = include_str!("../../../tests/pe32/entry_imports32.imports");

        let image32 = PeImage32::parse(exe).unwrap();
        let modules = image32.imports().expect("imports should parse");

        let mut ours = String::new();
        for module in &modules {
            ours.push_str(&format!("{} iat={:#010x}\n", module.name, module.iat_rva));
            for f in &module.functions {
                ours.push_str(&format!(
                    "  {} hint={}\n",
                    f.name.as_deref().expect("all fixture imports are by name"),
                    f.hint.expect("by-name imports have hints")
                ));
            }
        }
        assert_eq!(ours, oracle);

        // Each function's slot follows from its module's IAT, 4 bytes
        // apart (not 8, as PE32+'s thunks are).
        for module in &modules {
            for (i, f) in module.functions.iter().enumerate() {
                assert_eq!(f.iat_rva, module.iat_rva + 4 * i as u32);
            }
        }
    }

    /// Same hardening property `import_parsing_survives_truncation_and_corruption_everywhere`
    /// checks for PE32+: a hostile 32-bit import table must error, never
    /// panic or hang.
    #[test]
    fn import_parsing_survives_truncation_and_corruption_on_a_real_32_bit_image() {
        let data = include_bytes!("../../../tests/pe32/entry_imports32.exe").to_vec();
        for len in 0..data.len() {
            if let Ok(image32) = PeImage32::parse(&data[..len]) {
                let _ = image32.imports();
            }
        }
        for at in 0..data.len() {
            for value in [0x00u8, 0xff, 0x80] {
                let mut corrupted = data.clone();
                corrupted[at] = value;
                if let Ok(image32) = PeImage32::parse(&corrupted) {
                    let _ = image32.imports();
                }
            }
        }
    }

    /// As [`super::build_pe`], but for `IMAGE_OPTIONAL_HEADER32`'s own
    /// layout (96-byte fixed part, 4-byte `ImageBase`, the PE32-only
    /// `BaseOfData` field) — needed because the real `i686-w64-mingw32`
    /// toolchain this crate's other PE32 fixtures come from cannot
    /// actually produce a native TLS directory (confirmed directly: both
    /// `__declspec(thread)` and GNU `__thread` either get silently
    /// dropped or pull in emulated-TLS runtime support this project's
    /// `-nostdlib` fixtures don't have), so [`parses_tls32_directory`]
    /// below needs a hand-built image the same way the PE32+ TLS test
    /// above already does.
    fn build_pe32(sections: &[SectionSpec], data_directories: &HashMap<usize, DataDirectory>) -> Vec<u8> {
        let pe_header_offset: u32 = 0x40;
        let optional_header_size: u32 = 96 + NUM_DIRS * 8;
        let section_table_offset = pe_header_offset + 4 + 20 + optional_header_size;
        let headers_size_raw = section_table_offset + sections.len() as u32 * 40;
        let size_of_headers = align_up(headers_size_raw, FILE_ALIGNMENT);

        let mut section_file_infos = Vec::new();
        let mut file_offset = size_of_headers;
        for s in sections {
            let raw_size = align_up(s.data.len() as u32, FILE_ALIGNMENT);
            section_file_infos.push((file_offset, raw_size));
            file_offset += raw_size;
        }

        let size_of_image = sections
            .iter()
            .map(|s| align_up(s.virtual_address + s.data.len() as u32, SECTION_ALIGNMENT))
            .max()
            .unwrap_or(SECTION_ALIGNMENT);

        let mut w = Writer::new();

        w.bytes(b"MZ");
        while w.pos() < 0x3c {
            w.u8(0);
        }
        w.u32(pe_header_offset);
        while w.pos() < pe_header_offset {
            w.u8(0);
        }

        w.bytes(b"PE\0\0");
        w.u16(0x014c); // IMAGE_FILE_MACHINE_I386
        w.u16(sections.len() as u16);
        w.u32(0); // TimeDateStamp
        w.u32(0); // PointerToSymbolTable
        w.u32(0); // NumberOfSymbols
        w.u16(optional_header_size as u16);
        w.u16(0x0002); // IMAGE_FILE_EXECUTABLE_IMAGE

        let optional_header_start = w.pos();
        w.u16(PE32_MAGIC);
        w.u8(0);
        w.u8(0); // linker version
        w.u32(0); // SizeOfCode
        w.u32(0); // SizeOfInitializedData
        w.u32(0); // SizeOfUninitializedData
        let entry_rva = sections.first().map(|s| s.virtual_address).unwrap_or(0x1000);
        w.u32(entry_rva); // AddressOfEntryPoint
        w.u32(entry_rva); // BaseOfCode
        w.u32(0); // BaseOfData
        w.u32(0x0040_0000); // ImageBase
        w.u32(SECTION_ALIGNMENT);
        w.u32(FILE_ALIGNMENT);
        w.u16(6);
        w.u16(0); // OS version
        w.u16(0);
        w.u16(0); // image version
        w.u16(6);
        w.u16(0); // subsystem version
        w.u32(0); // Win32VersionValue
        w.u32(size_of_image);
        w.u32(size_of_headers);
        w.u32(0); // CheckSum
        w.u16(3); // IMAGE_SUBSYSTEM_WINDOWS_CUI
        w.u16(0); // DllCharacteristics
        w.u32(0x10_0000);
        w.u32(0x1000); // stack reserve/commit
        w.u32(0x10_0000);
        w.u32(0x1000); // heap reserve/commit
        w.u32(0); // LoaderFlags
        w.u32(NUM_DIRS);
        for i in 0..NUM_DIRS {
            let dir = data_directories
                .get(&(i as usize))
                .copied()
                .unwrap_or_default();
            w.u32(dir.virtual_address);
            w.u32(dir.size);
        }
        assert_eq!(w.pos() - optional_header_start, optional_header_size);

        for (i, s) in sections.iter().enumerate() {
            let mut name_bytes = [0u8; 8];
            let raw = s.name.as_bytes();
            let n = raw.len().min(8);
            name_bytes[..n].copy_from_slice(&raw[..n]);
            w.bytes(&name_bytes);
            w.u32(s.data.len() as u32); // VirtualSize
            w.u32(s.virtual_address);
            w.u32(section_file_infos[i].1); // SizeOfRawData
            w.u32(section_file_infos[i].0); // PointerToRawData
            w.u32(0);
            w.u32(0);
            w.u16(0);
            w.u16(0);
            w.u32(s.characteristics);
        }

        while w.pos() < size_of_headers {
            w.u8(0);
        }

        for (i, s) in sections.iter().enumerate() {
            assert_eq!(
                w.pos(),
                section_file_infos[i].0,
                "section {} landed at unexpected file offset",
                s.name
            );
            w.bytes(&s.data);
            while w.pos() < section_file_infos[i].0 + section_file_infos[i].1 {
                w.u8(0);
            }
        }

        w.buf
    }

    /// The 32-bit counterpart of [`super::parses_tls_directory`]:
    /// `IMAGE_TLS_DIRECTORY32` is a genuinely different, 24-byte layout
    /// (all `u32` fields), not [`crate::TlsDirectory`]'s 40-byte one
    /// with narrower values plugged in — this is the regression test
    /// for the real bug where an earlier [`PeImage32::tls_directory`]
    /// called the PE32+ parser directly and read every field at the
    /// wrong offset.
    #[test]
    fn parses_tls32_directory() {
        let tls_rva = 0x4000u32;
        let mut w = Writer::new();
        w.u32(0x0040_2000);
        w.u32(0x0040_2010);
        w.u32(0x0040_3000);
        w.u32(0);
        w.u32(0);
        w.u32(0x30_0000);

        let mut dirs = HashMap::new();
        dirs.insert(
            DataDirectoryIndex::Tls as usize,
            DataDirectory {
                virtual_address: tls_rva,
                size: w.pos(),
            },
        );

        let sections = [SectionSpec {
            name: ".tls",
            virtual_address: tls_rva,
            data: w.buf,
            characteristics: 0xC000_0040,
        }];
        let data = build_pe32(&sections, &dirs);
        let image = PeImage32::parse(&data).expect("fixture should parse");

        let tls = image
            .tls_directory()
            .expect("TLS directory should parse")
            .expect("TLS directory should be present");
        assert_eq!(tls.start_address_of_raw_data, 0x0040_2000);
        assert_eq!(tls.address_of_index, 0x0040_3000);
    }
}
