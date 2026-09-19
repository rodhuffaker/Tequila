//! Fixture-based tests for image mapping. Fixtures are hand-assembled PE32+
//! bytes (mirroring the approach in `tequila-pe`'s own tests) rather than
//! real compiled binaries, so each field under test is pinned down
//! explicitly.

use tequila_host_linux::LinuxHostMemory;
use tequila_observe::FlightRecorder;
use tequila_pe::DataDirectoryIndex;

use crate::{map_image, LoaderError};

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
}

fn align_up(v: u32, align: u32) -> u32 {
    v.div_ceil(align) * align
}

struct SectionSpec {
    name: &'static str,
    virtual_address: u32,
    virtual_size: u32,
    data: Vec<u8>,
    characteristics: u32,
}

const FILE_ALIGNMENT: u32 = 0x200;
const SECTION_ALIGNMENT: u32 = 0x1000;
const NUM_DIRS: u32 = 16;
const IMAGE_BASE: u64 = 0x1_4000_0000;

/// Assembles a complete, well-formed PE32+ image from a section list.
/// `dirs` is a sparse set of `(DataDirectoryIndex as usize, virtual_address,
/// size)` triples; any index not present is left absent.
fn build_pe(sections: &[SectionSpec], image_base: u64, dirs: &[(usize, u32, u32)]) -> Vec<u8> {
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
        .map(|s| {
            align_up(
                s.virtual_address + s.virtual_size.max(s.data.len() as u32),
                SECTION_ALIGNMENT,
            )
        })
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
    w.u16(0x8664);
    w.u16(sections.len() as u16);
    w.u32(0);
    w.u32(0);
    w.u32(0);
    w.u16(optional_header_size as u16);
    w.u16(0x0002);

    let optional_header_start = w.pos();
    w.u16(tequila_pe::PE32_PLUS_MAGIC);
    w.u8(0);
    w.u8(0);
    w.u32(0);
    w.u32(0);
    w.u32(0);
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
    );
    w.u64(image_base);
    w.u32(SECTION_ALIGNMENT);
    w.u32(FILE_ALIGNMENT);
    w.u16(6);
    w.u16(0);
    w.u16(0);
    w.u16(0);
    w.u16(6);
    w.u16(0);
    w.u32(0);
    w.u32(size_of_image);
    w.u32(size_of_headers);
    w.u32(0);
    w.u16(3);
    w.u16(0);
    w.u64(0x100000);
    w.u64(0x1000);
    w.u64(0x100000);
    w.u64(0x1000);
    w.u32(0);
    w.u32(NUM_DIRS);
    for i in 0..NUM_DIRS as usize {
        let (va, size) = dirs
            .iter()
            .find(|(idx, _, _)| *idx == i)
            .map(|&(_, va, size)| (va, size))
            .unwrap_or((0, 0));
        w.u32(va);
        w.u32(size);
    }
    assert_eq!(w.pos() - optional_header_start, optional_header_size);

    for (i, s) in sections.iter().enumerate() {
        let mut name_bytes = [0u8; 8];
        let raw = s.name.as_bytes();
        let n = raw.len().min(8);
        name_bytes[..n].copy_from_slice(&raw[..n]);
        w.bytes(&name_bytes);
        w.u32(s.virtual_size); // VirtualSize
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
        assert_eq!(w.pos(), section_file_infos[i].0);
        w.bytes(&s.data);
        while w.pos() < section_file_infos[i].0 + section_file_infos[i].1 {
            w.u8(0);
        }
    }

    w.buf
}

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
const IMAGE_SCN_CNT_UNINITIALIZED_DATA: u32 = 0x0000_0080;

/// Builds a single-`.text`-section image at `image_base`. Callers that
/// actually map the result (as opposed to just parsing/rejecting it) must
/// each use a distinct base: `cargo test` runs tests in parallel within one
/// process, and a shared fixed base would race two tests' reservations
/// against each other.
fn minimal_pe(image_base: u64) -> Vec<u8> {
    let text = vec![0xC3u8; 16]; // `ret`
    build_pe(
        &[SectionSpec {
            name: ".text",
            virtual_address: 0x1000,
            virtual_size: text.len() as u32,
            data: text,
            characteristics: IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
        }],
        image_base,
        &[],
    )
}

#[test]
fn maps_minimal_image() {
    const BASE: u64 = 0x1_4000_0000;
    let data = minimal_pe(BASE);
    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).expect("minimal image should map");

    assert_eq!(
        image.size(),
        0x1000 + align_up(16, SECTION_ALIGNMENT) as usize
    );
    assert_ne!(image.base(), 0);
    assert_eq!(image.entry_point(), image.rva_to_host(0x1000).unwrap());
    assert_eq!(image.preferred_base(), BASE);
    assert_eq!(
        image.base() as u64 != image.preferred_base(),
        image.needs_rebase()
    );

    assert_eq!(image.sections().len(), 1);
    let text = &image.sections()[0];
    assert_eq!(text.name, ".text");
    assert!(text.protection.read);
    assert!(text.protection.execute);
    assert!(!text.protection.write);

    // The mapped bytes should match what was on disk.
    let mapped_bytes = image
        .region()
        .read_at(0x1000, 16)
        .expect("read should succeed");
    assert_eq!(mapped_bytes, vec![0xC3u8; 16]);
}

#[test]
fn zero_fills_virtual_size_beyond_raw_data() {
    // A .bss-like section: 0x2000 bytes of virtual size, no raw data at all.
    let sections = [
        SectionSpec {
            name: ".text",
            virtual_address: 0x1000,
            virtual_size: 16,
            data: vec![0xC3u8; 16],
            characteristics: IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
        },
        SectionSpec {
            name: ".bss",
            virtual_address: 0x2000,
            virtual_size: 0x2000,
            data: Vec::new(),
            characteristics: IMAGE_SCN_CNT_UNINITIALIZED_DATA
                | IMAGE_SCN_MEM_READ
                | IMAGE_SCN_MEM_WRITE,
        },
    ];
    let data = build_pe(&sections, 0x1_4100_0000, &[]);
    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).expect("image should map");

    let tail = image
        .region()
        .read_at(0x2000, 0x2000)
        .expect("read should succeed");
    assert!(tail.iter().all(|&b| b == 0));
}

#[test]
fn rejects_overlapping_sections() {
    let sections = [
        SectionSpec {
            name: ".text",
            virtual_address: 0x1000,
            virtual_size: 0x2000,
            data: vec![0xC3u8; 16],
            characteristics: IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
        },
        SectionSpec {
            name: ".data",
            virtual_address: 0x2000, // overlaps .text's [0x1000, 0x3000)
            virtual_size: 0x1000,
            data: vec![0u8; 16],
            characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
        },
    ];
    let data = build_pe(&sections, IMAGE_BASE, &[]);
    let host = LinuxHostMemory::new();
    assert!(matches!(
        map_image(&data, &host, None),
        Err(LoaderError::Malformed(_))
    ));
}

#[test]
fn records_map_and_section_events() {
    let data = minimal_pe(0x1_4200_0000);
    let host = LinuxHostMemory::new();
    let recorder = FlightRecorder::new(16);
    let _image = map_image(&data, &host, Some(&recorder)).expect("image should map");

    let events = recorder.snapshot();
    assert_eq!(
        events.len(),
        2,
        "one IMAGE.MAP event plus one IMAGE.SECTION.MAP event"
    );
    assert_eq!(events[0].behavior, "IMAGE.MAP");
    assert_eq!(events[1].behavior, "IMAGE.SECTION.MAP");
    assert_eq!(events[1].parent_event_id, Some(events[0].event_id));
}

/// A single-block, single-entry base relocation table: one `Dir64` fixup
/// at `page_base + page_offset`.
fn dir64_reloc_block(page_base: u32, page_offset: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(page_base);
    w.u32(10); // SizeOfBlock: 8-byte header + one 16-bit entry
    w.u16((10u16 << 12) | page_offset as u16); // IMAGE_REL_BASED_DIR64
    w.buf
}

#[test]
fn applies_dir64_relocation_when_base_is_unavailable() {
    const ORIGINAL_POINTER: u64 = 0x1_4000_1000;
    let pointer_data = ORIGINAL_POINTER.to_le_bytes().to_vec();

    let reloc_block = dir64_reloc_block(0x2000, 0);

    let sections = [
        SectionSpec {
            name: ".data",
            virtual_address: 0x2000,
            virtual_size: 8,
            data: pointer_data,
            characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
        },
        SectionSpec {
            name: ".reloc",
            virtual_address: 0x3000,
            virtual_size: reloc_block.len() as u32,
            data: reloc_block.clone(),
            characteristics: IMAGE_SCN_MEM_READ,
        },
    ];
    // Address 1 is never a valid page-aligned mmap target, so the image is
    // guaranteed to land away from this "preferred" base.
    let data = build_pe(
        &sections,
        1,
        &[(
            DataDirectoryIndex::BaseReloc as usize,
            0x3000,
            reloc_block.len() as u32,
        )],
    );

    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).expect("relocatable image should map");

    assert!(image.needs_rebase());
    assert_eq!(image.relocations_applied(), 1);

    let delta = image.base() as i64 - image.preferred_base() as i64;
    let patched = u64::from_le_bytes(
        image
            .region()
            .read_at(0x2000, 8)
            .expect("read should succeed")
            .try_into()
            .unwrap(),
    );
    assert_eq!(patched, ORIGINAL_POINTER.wrapping_add(delta as u64));
}

#[test]
fn rejects_unrelocatable_image_when_base_is_unavailable() {
    let data = minimal_pe(1); // misaligned base, always unavailable; no .reloc directory
    let host = LinuxHostMemory::new();
    assert!(matches!(
        map_image(&data, &host, None),
        Err(LoaderError::Malformed(_))
    ));
}

/// The `/proc/self/maps` permission string (e.g. `r--p`) of the page
/// containing `addr`.
fn page_permissions(addr: usize) -> String {
    let maps = std::fs::read_to_string("/proc/self/maps").expect("read maps");
    maps.lines()
        .find_map(|line| {
            let (range, rest) = line.split_once(' ')?;
            let (lo, hi) = range.split_once('-')?;
            let (lo, hi) = (
                usize::from_str_radix(lo, 16).ok()?,
                usize::from_str_radix(hi, 16).ok()?,
            );
            (lo..hi)
                .contains(&addr)
                .then(|| rest.split(' ').next().unwrap().to_string())
        })
        .expect("address should be mapped")
}

/// An image with a read-only `.rdata` (where an IAT can end up) and a
/// writable `.data`.
fn image_with_rdata_and_data(image_base: u64) -> Vec<u8> {
    build_pe(
        &[
            SectionSpec {
                name: ".text",
                virtual_address: 0x1000,
                virtual_size: 16,
                data: vec![0xC3; 16],
                characteristics: IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
            },
            SectionSpec {
                name: ".rdata",
                virtual_address: 0x2000,
                virtual_size: 0x100,
                data: vec![0; 0x100],
                characteristics: IMAGE_SCN_MEM_READ,
            },
            SectionSpec {
                name: ".data",
                virtual_address: 0x3000,
                virtual_size: 0x100,
                data: vec![0; 0x100],
                characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
            },
        ],
        image_base,
        &[],
    )
}

#[test]
fn write_u64_patches_a_read_only_section_and_restores_its_protection() {
    let data = image_with_rdata_and_data(0x1_4300_0000);
    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).unwrap();

    let rdata = image.rva_to_host(0x2000).unwrap();
    assert_eq!(page_permissions(rdata), "r--p");
    image.write_u64(0x2008, 0x1122_3344_5566_7788).unwrap();
    assert_eq!(
        image.region().read_at(0x2008, 8).unwrap(),
        0x1122_3344_5566_7788u64.to_le_bytes()
    );
    assert_eq!(
        page_permissions(rdata),
        "r--p",
        "protection must be restored"
    );

    // A writable section needs no unlocking and stays writable.
    let writable = image.rva_to_host(0x3000).unwrap();
    image.write_u64(0x3000, 7).unwrap();
    assert_eq!(page_permissions(writable), "rw-p");
    // Code stays executable and read-only.
    assert_eq!(page_permissions(image.rva_to_host(0x1000).unwrap()), "r-xp");
}

#[test]
fn write_u64_rejects_writes_that_are_not_wholly_inside_one_section() {
    let data = image_with_rdata_and_data(0x1_4400_0000);
    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).unwrap();

    for rva in [
        0x0,      // the header, not a section
        0x1ffc,   // straddles .text's end into padding
        0x20fc,   // straddles the end of .rdata's 0x100 bytes
        0x1_0000, // beyond the image
        u32::MAX, // overflow territory
    ] {
        assert!(
            matches!(image.write_u64(rva, 1), Err(LoaderError::Malformed(_))),
            "rva {rva:#x} should be rejected"
        );
    }
}
