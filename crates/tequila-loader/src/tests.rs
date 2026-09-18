//! Fixture-based tests for image mapping. Fixtures are hand-assembled PE32+
//! bytes (mirroring the approach in `tequila-pe`'s own tests) rather than
//! real compiled binaries, so each field under test is pinned down
//! explicitly.

use tequila_host_linux::LinuxHostMemory;
use tequila_observe::FlightRecorder;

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

/// Assembles a complete, well-formed PE32+ image from a section list, with
/// every data directory absent.
fn build_pe(sections: &[SectionSpec]) -> Vec<u8> {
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
    w.u64(IMAGE_BASE);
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
    for _ in 0..NUM_DIRS {
        w.u32(0);
        w.u32(0);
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

fn minimal_pe() -> Vec<u8> {
    let text = vec![0xC3u8; 16]; // `ret`
    build_pe(&[SectionSpec {
        name: ".text",
        virtual_address: 0x1000,
        virtual_size: text.len() as u32,
        data: text,
        characteristics: IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ,
    }])
}

#[test]
fn maps_minimal_image() {
    let data = minimal_pe();
    let host = LinuxHostMemory::new();
    let image = map_image(&data, &host, None).expect("minimal image should map");

    assert_eq!(
        image.size(),
        0x1000 + align_up(16, SECTION_ALIGNMENT) as usize
    );
    assert_ne!(image.base(), 0);
    assert_eq!(image.entry_point(), image.rva_to_host(0x1000).unwrap());
    assert_eq!(image.preferred_base(), IMAGE_BASE);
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
    let data = build_pe(&sections);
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
    let data = build_pe(&sections);
    let host = LinuxHostMemory::new();
    assert!(matches!(
        map_image(&data, &host, None),
        Err(LoaderError::Malformed(_))
    ));
}

#[test]
fn records_map_and_section_events() {
    let data = minimal_pe();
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
