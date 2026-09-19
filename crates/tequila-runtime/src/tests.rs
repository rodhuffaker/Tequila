//! Entry-point execution tests. The executables are MinGW-built fixtures
//! from `tests/pe` (see its README); the refusal cases patch header bytes
//! in copies of them.

use std::sync::{Mutex, MutexGuard};

use tequila_host_linux::LinuxHostMemory;
use tequila_loader::{map_image, MappedImage};
use tequila_memory::MappedRegion;
use tequila_observe::FlightRecorder;

use crate::{run_entry_point, GuestStack, RuntimeError, MAX_STACK_SIZE, MIN_STACK_SIZE};

const ENTRY_CONST: &[u8] = include_bytes!("../../../tests/pe/entry_const.exe");
const ENTRY_RELOC: &[u8] = include_bytes!("../../../tests/pe/entry_reloc.exe");
const ENTRY_STACK: &[u8] = include_bytes!("../../../tests/pe/entry_stack.exe");
const ENTRY_IMPORTS: &[u8] = include_bytes!("../../../tests/pe/entry_imports.exe");

/// Every fixture shares one preferred ImageBase, and a mapping either gets
/// it or is rebased (or, with no `.reloc`, refused). Tests that map
/// fixtures therefore run one at a time so which case they exercise does
/// not depend on thread scheduling.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn map<'h>(data: &[u8], host: &'h LinuxHostMemory) -> MappedImage<'h, LinuxHostMemory> {
    map_image(data, host, None).expect("fixture should map")
}

fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

/// Offset of the PE signature (`e_lfanew`).
fn pe_offset(data: &[u8]) -> usize {
    u32_at(data, 0x3c) as usize
}

fn patched(data: &[u8], offset: usize, bytes: &[u8]) -> Vec<u8> {
    let mut copy = data.to_vec();
    copy[offset..offset + bytes.len()].copy_from_slice(bytes);
    copy
}

#[test]
fn entry_point_return_value_becomes_the_exit_code() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CONST, &host);
    let outcome = run_entry_point(&image, &host, None).expect("run");
    assert_eq!(outcome.exit_code, 0xC0DE_C0DE);
}

#[test]
fn repeated_runs_in_fresh_mappings_agree() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    for _ in 0..25 {
        let image = map(ENTRY_CONST, &host);
        let outcome = run_entry_point(&image, &host, None).expect("run");
        assert_eq!(outcome.exit_code, 0xC0DE_C0DE);
    }
}

#[test]
fn one_image_can_run_twice() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CONST, &host);
    let first = run_entry_point(&image, &host, None).unwrap();
    let second = run_entry_point(&image, &host, None).unwrap();
    assert_eq!(first.exit_code, second.exit_code);
}

/// `ImageBase` the MinGW-built fixtures all share.
const FIXTURE_PREFERRED_BASE: usize = 0x1_4000_0000;

#[test]
fn relocated_image_computes_the_right_answer() {
    let _guard = serial();
    let host = LinuxHostMemory::new();

    // Occupy the preferred base with an inaccessible reservation, so the
    // image must be rebased and any pointer left unrelocated would point
    // into unreadable memory rather than at a second, identical copy of
    // the image.
    let blocker =
        MappedRegion::reserve(&host, 0x10000, Some(FIXTURE_PREFERRED_BASE)).expect("reserve");
    assert_eq!(
        blocker.base(),
        FIXTURE_PREFERRED_BASE,
        "could not block the preferred base"
    );

    let image = map(ENTRY_RELOC, &host);
    assert!(image.needs_rebase());
    assert!(image.relocations_applied() > 0);

    // Check the stored addresses directly first, so a missed relocation is
    // reported as one instead of as a crash inside the guest: the four
    // absolute addresses in `.data` (three pointers and a function
    // pointer) must all point into the image where it actually is.
    let data = image
        .sections()
        .iter()
        .find(|s| s.name == ".data")
        .expect(".data section");
    let bytes = image
        .region()
        .read_at(data.rva as usize, data.size as usize)
        .unwrap();
    let addresses: Vec<usize> = bytes
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()) as usize)
        .filter(|v| {
            (FIXTURE_PREFERRED_BASE..FIXTURE_PREFERRED_BASE + image.size()).contains(v)
                || (image.base()..image.base() + image.size()).contains(v)
        })
        .collect();
    assert_eq!(
        addresses.len(),
        4,
        "expected 4 stored addresses, found {addresses:x?}"
    );
    for address in addresses {
        assert!(
            (image.base()..image.base() + image.size()).contains(&address),
            "stored address {address:#x} was not relocated to base {:#x}",
            image.base()
        );
    }

    let outcome = run_entry_point(&image, &host, None).expect("run");
    assert_eq!(outcome.exit_code, 10 + 20 + 30 + 2);
}

#[test]
fn image_at_its_preferred_base_needs_no_relocation() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_RELOC, &host);
    assert_eq!(image.base(), FIXTURE_PREFERRED_BASE);
    assert!(!image.needs_rebase());
    let outcome = run_entry_point(&image, &host, None).expect("run");
    assert_eq!(outcome.exit_code, 10 + 20 + 30 + 2);
}

#[test]
fn guest_runs_on_its_own_stack_of_the_size_the_header_asks_for() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_STACK, &host);
    let outcome = run_entry_point(&image, &host, None).expect("run");

    // recurse(200) = 200 + 199 + ... + 1, and both ends of a 32 KiB local
    // array survived; anything else returns 0xFFFFFFFF.
    assert_eq!(outcome.exit_code, 20_100);
    assert_eq!(
        outcome.stack_top - outcome.stack_limit,
        0x40000,
        "SizeOfStackReserve"
    );

    let probe = image
        .sections()
        .iter()
        .find(|s| s.name == ".probe")
        .expect(".probe section");
    let bytes = image.region().read_at(probe.rva as usize, 8).unwrap();
    let frame = u64::from_le_bytes(bytes.try_into().unwrap()) as usize;
    assert!(
        (outcome.stack_limit..outcome.stack_top).contains(&frame),
        "entry frame {frame:#x} is outside the guest stack {:#x}..{:#x}",
        outcome.stack_limit,
        outcome.stack_top
    );
    assert_eq!(frame % 16, 0, "frame pointer alignment at entry");
}

#[test]
fn run_is_recorded_with_the_call_event_before_the_return_event() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CONST, &host);
    let recorder = FlightRecorder::new(64);
    run_entry_point(&image, &host, Some(&recorder)).unwrap();

    let events = recorder.snapshot();
    let behaviors: Vec<&str> = events.iter().map(|e| e.behavior.as_str()).collect();
    assert_eq!(behaviors, ["STACK.CREATE", "ENTRY.CALL", "ENTRY.RETURN"]);

    assert_eq!(events[1].parent_event_id, Some(events[0].event_id));
    assert_eq!(events[2].parent_event_id, Some(events[1].event_id));
    assert_eq!(
        events[1].arguments["entry"],
        format!("{:#x}", image.entry_point())
    );
    assert_eq!(events[2].result["exit_code"], 0xC0DE_C0DEu32);
    assert!(events[2].duration.is_some());
}

fn refusal(data: &[u8]) -> RuntimeError {
    let host = LinuxHostMemory::new();
    let recorder = FlightRecorder::new(16);
    let image = map(data, &host);
    let err = run_entry_point(&image, &host, Some(&recorder)).expect_err("should be refused");
    assert!(
        recorder.snapshot().is_empty(),
        "a refused image must not record a stack or a call"
    );
    err
}

#[test]
fn image_with_imports_is_refused_without_running() {
    let _guard = serial();
    // If this ran, the entry point would call through an unfilled IAT and
    // take the whole test process down.
    assert!(matches!(
        refusal(ENTRY_IMPORTS),
        RuntimeError::UnresolvedImports
    ));
}

#[test]
fn dll_is_refused() {
    let _guard = serial();
    let pe = pe_offset(ENTRY_CONST);
    let characteristics = pe + 4 + 18;
    let flags = u16::from_le_bytes(ENTRY_CONST[characteristics..][..2].try_into().unwrap());
    let dll = patched(
        ENTRY_CONST,
        characteristics,
        &(flags | 0x2000).to_le_bytes(),
    );
    assert!(matches!(refusal(&dll), RuntimeError::NotAnExecutable));
}

#[test]
fn wrong_machine_is_refused() {
    let _guard = serial();
    let arm64 = patched(
        ENTRY_CONST,
        pe_offset(ENTRY_CONST) + 4,
        &0xaa64u16.to_le_bytes(),
    );
    assert!(matches!(
        refusal(&arm64),
        RuntimeError::UnsupportedMachine(_)
    ));
}

#[test]
fn tls_directory_is_refused() {
    let _guard = serial();
    // Data directory 9 (TLS): optional header starts 24 bytes after the
    // PE signature, and the directories 112 bytes into it.
    let tls_dir = pe_offset(ENTRY_CONST) + 24 + 112 + 9 * 8;
    let mut entry = 0x1000u32.to_le_bytes().to_vec();
    entry.extend_from_slice(&0x28u32.to_le_bytes());
    let with_tls = patched(ENTRY_CONST, tls_dir, &entry);
    assert!(matches!(refusal(&with_tls), RuntimeError::UnsupportedTls));
}

#[test]
fn entry_point_outside_an_executable_section_is_refused() {
    let _guard = serial();
    // RVA 0 is the PE header, mapped read-only.
    let entry_field = pe_offset(ENTRY_CONST) + 24 + 16;
    let bad = patched(ENTRY_CONST, entry_field, &0u32.to_le_bytes());
    assert!(matches!(
        refusal(&bad),
        RuntimeError::EntryPointNotExecutable { rva: 0 }
    ));
}

#[test]
fn guest_stack_is_clamped_page_aligned_and_writable_end_to_end() {
    let host = LinuxHostMemory::new();

    let tiny = GuestStack::create(&host, 0).unwrap();
    assert_eq!(tiny.size(), MIN_STACK_SIZE);
    let odd = GuestStack::create(&host, 100_000).unwrap();
    assert_eq!(odd.size(), 100_000usize.next_multiple_of(0x1000));
    let huge = GuestStack::create(&host, u64::MAX).unwrap();
    assert_eq!(huge.size(), MAX_STACK_SIZE);

    for stack in [&tiny, &odd, &huge] {
        assert_eq!(stack.top() % 16, 0);
        assert_eq!(stack.top() - stack.limit(), stack.size());
        // Safety: both addresses are inside the stack's read-write range.
        unsafe {
            ((stack.top() - 8) as *mut u64).write_volatile(0x1111);
            (stack.limit() as *mut u64).write_volatile(0x2222);
            assert_eq!(((stack.top() - 8) as *const u64).read_volatile(), 0x1111);
            assert_eq!((stack.limit() as *const u64).read_volatile(), 0x2222);
        }
    }
}
