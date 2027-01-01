//! Entry-point execution tests. The executables are MinGW-built fixtures
//! from `tests/pe` (see its README); the refusal cases patch header bytes
//! in copies of them.

use std::sync::{Mutex, MutexGuard};

use tequila_host::{FileDialogRequest, HostClock, HostFaults, HostFiles, HostMemory};
use tequila_host_linux::{LinuxHost, LinuxHostMemory};
use tequila_loader::{map_image, MappedImage};
use tequila_memory::MappedRegion;
use tequila_observe::FlightRecorder;

use crate::{
    builtin_registry, builtin_registry_with, builtin_registry_with_command_line,
    builtin_registry_with_environment, run_entry_point, Evidence, GuestStack, Registry,
    RuntimeError, MAX_STACK_SIZE, MIN_STACK_SIZE,
};

const ENTRY_CONST: &[u8] = include_bytes!("../../../tests/pe/entry_const.exe");
const ENTRY_RELOC: &[u8] = include_bytes!("../../../tests/pe/entry_reloc.exe");
const ENTRY_STACK: &[u8] = include_bytes!("../../../tests/pe/entry_stack.exe");
const ENTRY_IMPORTS: &[u8] = include_bytes!("../../../tests/pe/entry_imports.exe");
const ENTRY_IMPORTS_MULTI: &[u8] = include_bytes!("../../../tests/pe/entry_imports_multi.exe");
const ENTRY_MULTIBYTE_UTF8: &[u8] = include_bytes!("../../../tests/pe/entry_multibyte_utf8.exe");
const ENTRY_MEMORY: &[u8] = include_bytes!("../../../tests/pe/entry_memory.exe");
const ENTRY_HANDLES: &[u8] = include_bytes!("../../../tests/pe/entry_handles.exe");
const ENTRY_FILES: &[u8] = include_bytes!("../../../tests/pe/entry_files.exe");
const ENTRY_THREADS: &[u8] = include_bytes!("../../../tests/pe/entry_threads.exe");
const ENTRY_THREAD_EXIT: &[u8] = include_bytes!("../../../tests/pe/entry_thread_exit.exe");
const ENTRY_THREAD_SLEEPER: &[u8] = include_bytes!("../../../tests/pe/entry_thread_sleeper.exe");
const ENTRY_THREAD_SPINNER: &[u8] = include_bytes!("../../../tests/pe/entry_thread_spinner.exe");
const ENTRY_EXIT: &[u8] = include_bytes!("../../../tests/pe/entry_exit.exe");
const ENTRY_IMPORT_CALLS: &[u8] = include_bytes!("../../../tests/pe/entry_import_calls.exe");
const ENTRY_CAT: &[u8] = include_bytes!("../../../tests/pe/entry_cat.exe");
const ENTRY_REGISTRY: &[u8] = include_bytes!("../../../tests/pe/entry_registry.exe");
const ENTRY_ENVIRONMENT: &[u8] = include_bytes!("../../../tests/pe/entry_environment.exe");
const ENTRY_WINDOW: &[u8] = include_bytes!("../../../tests/pe/entry_window.exe");
const ENTRY_WINDOW_THREADS: &[u8] = include_bytes!("../../../tests/pe/entry_window_threads.exe");
const ENTRY_PAINT: &[u8] = include_bytes!("../../../tests/pe/entry_paint.exe");
const ENTRY_DRAW: &[u8] = include_bytes!("../../../tests/pe/entry_draw.exe");
const ENTRY_WINDOW_PLACE: &[u8] = include_bytes!("../../../tests/pe/entry_window_place.exe");
const ENTRY_WINDOW_PLACEMENT: &[u8] =
    include_bytes!("../../../tests/pe/entry_window_placement.exe");
const ENTRY_GUI_HELLO: &[u8] = include_bytes!("../../../tests/pe/entry_gui_hello.exe");
const ENTRY_INPUT: &[u8] = include_bytes!("../../../tests/pe/entry_input.exe");
const ENTRY_TIMERS: &[u8] = include_bytes!("../../../tests/pe/entry_timers.exe");
const ENTRY_WINDOW_QUERY: &[u8] = include_bytes!("../../../tests/pe/entry_window_query.exe");
const ENTRY_DIALOG: &[u8] = include_bytes!("../../../tests/pe/entry_dialog.exe");
const ENTRY_CONTROLS: &[u8] = include_bytes!("../../../tests/pe/entry_controls.exe");
const ENTRY_WINBARS: &[u8] = include_bytes!("../../../tests/pe/entry_winbars.exe");
const TQDRAW: &[u8] = include_bytes!("../../../lab/corpus/tqdraw/tqdraw.exe");
const ENTRY_DIALOG_KEYS: &[u8] = include_bytes!("../../../tests/pe/entry_dialog_keys.exe");
const ENTRY_MSGBOX: &[u8] = include_bytes!("../../../tests/pe/entry_msgbox.exe");
const ENTRY_COMBOS: &[u8] = include_bytes!("../../../tests/pe/entry_combos.exe");
const ENTRY_LISTS: &[u8] = include_bytes!("../../../tests/pe/entry_lists.exe");
const ENTRY_GUI_FORM: &[u8] = include_bytes!("../../../tests/pe/entry_gui_form.exe");
const ENTRY_FILE_DIALOG_SELECTED: &[u8] =
    include_bytes!("../../../tests/pe/entry_file_dialog_selected.exe");
const ENTRY_FILE_DIALOG_EXTENSIONS: &[u8] =
    include_bytes!("../../../tests/pe/entry_file_dialog_extensions.exe");
const ENTRY_FILE_DIALOG_OVERWRITE: &[u8] =
    include_bytes!("../../../tests/pe/entry_file_dialog_overwrite.exe");
const ENTRY_FILE_DIALOG_EXPLICIT: &[u8] =
    include_bytes!("../../../tests/pe/entry_file_dialog_explicit.exe");
const ENTRY_FILE_DIALOG_CUSTOM: &[u8] =
    include_bytes!("../../../tests/pe/entry_file_dialog_custom.exe");

/// Every fixture shares one preferred ImageBase, and a mapping either gets
/// it or is rebased (or, with no `.reloc`, refused). Tests that map
/// fixtures therefore run one at a time so which case they exercise does
/// not depend on thread scheduling.
static SERIAL: Mutex<()> = Mutex::new(());

pub(crate) fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn map<'h>(data: &[u8], host: &'h LinuxHostMemory) -> MappedImage<'h, LinuxHostMemory> {
    map_image(data, host, None).expect("fixture should map")
}

struct PickerHost {
    inner: LinuxHost,
    selected: String,
    cancel_first: bool,
    validate_filters: bool,
    picks: std::sync::atomic::AtomicUsize,
    overwrite_accept_after: usize,
    confirmations: std::sync::Mutex<Vec<std::path::PathBuf>>,
}

impl HostMemory for PickerHost {
    fn reserve(
        &self,
        len: usize,
        preferred_base: Option<usize>,
    ) -> Result<usize, tequila_host::HostError> {
        self.inner.reserve(len, preferred_base)
    }

    fn protect(
        &self,
        base: usize,
        len: usize,
        protection: tequila_host::Protection,
    ) -> Result<(), tequila_host::HostError> {
        self.inner.protect(base, len, protection)
    }

    fn decommit(&self, base: usize, len: usize) -> Result<(), tequila_host::HostError> {
        self.inner.decommit(base, len)
    }

    fn read(&self, addr: usize, out: &mut [u8]) -> Result<(), tequila_host::HostError> {
        self.inner.read(addr, out)
    }

    fn write(&self, addr: usize, data: &[u8]) -> Result<(), tequila_host::HostError> {
        self.inner.write(addr, data)
    }

    unsafe fn release(&self, base: usize, len: usize) -> Result<(), tequila_host::HostError> {
        self.inner.release(base, len)
    }
}

impl HostFiles for PickerHost {
    fn pick_file(&self, request: &FileDialogRequest) -> Option<tequila_host::FileDialogSelection> {
        let call = self.picks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.cancel_first && call == 0 {
            None
        } else {
            Some(tequila_host::FileDialogSelection {
                path: self.selected.clone().into(),
                filter_index: if request
                    .filters
                    .first()
                    .is_some_and(|filter| filter.name == "Custom files")
                {
                    assert_eq!(
                        request.filters[0].patterns[0],
                        if call % 2 == 0 { "*.cst" } else { "*.*" }
                    );
                    assert_eq!(request.filters[1].name, "Text files");
                    assert_eq!(request.filters[2].patterns, ["*.*"]);
                    assert_eq!(request.filter_index, 1);
                    if call % 2 == 0 {
                        3
                    } else {
                        1
                    }
                } else if !self.validate_filters || request.filters.is_empty() {
                    request.filter_index
                } else {
                    assert_eq!(request.filters[0].name, "Rich text");
                    assert_eq!(request.filters[0].patterns, ["*.rtf", "*.doc"]);
                    assert_eq!(request.filters[1].patterns, ["*.*"]);
                    assert_eq!(request.filter_index, if call == 0 { 2 } else { 1 });
                    if call == 0 {
                        1
                    } else {
                        2
                    }
                },
            })
        }
    }

    fn confirm_overwrite(&self, path: &std::path::Path) -> bool {
        let mut confirmations = self.confirmations.lock().unwrap();
        confirmations.push(path.to_path_buf());
        confirmations.len() > self.overwrite_accept_after
    }

    fn open(
        &self,
        path: &std::path::Path,
        mode: tequila_host::OpenMode,
    ) -> Result<Box<dyn tequila_host::HostFile>, tequila_host::FileError> {
        self.inner.open(path, mode)
    }

    fn stat(
        &self,
        path: &std::path::Path,
    ) -> Result<tequila_host::Metadata, tequila_host::FileError> {
        self.inner.stat(path)
    }

    fn is_symlink(&self, path: &std::path::Path) -> Result<bool, tequila_host::FileError> {
        self.inner.is_symlink(path)
    }

    fn canonicalize(
        &self,
        path: &std::path::Path,
    ) -> Result<std::path::PathBuf, tequila_host::FileError> {
        self.inner.canonicalize(path)
    }

    fn list_dir(&self, path: &std::path::Path) -> Result<Vec<String>, tequila_host::FileError> {
        self.inner.list_dir(path)
    }

    fn remove_file(&self, path: &std::path::Path) -> Result<(), tequila_host::FileError> {
        self.inner.remove_file(path)
    }

    fn create_dir(&self, path: &std::path::Path) -> Result<(), tequila_host::FileError> {
        self.inner.create_dir(path)
    }

    fn remove_dir(&self, path: &std::path::Path) -> Result<(), tequila_host::FileError> {
        self.inner.remove_dir(path)
    }

    fn stdio(&self, which: tequila_host::Stdio) -> Box<dyn tequila_host::HostFile> {
        self.inner.stdio(which)
    }

    fn null(&self) -> Box<dyn tequila_host::HostFile> {
        self.inner.null()
    }
}

impl HostClock for PickerHost {}
impl HostFaults for PickerHost {}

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
    let outcome = run_entry_point(&image, &host, &Registry::new(), None).expect("run");
    assert_eq!(outcome.exit_code, 0xC0DE_C0DE);
}

#[test]
fn repeated_runs_in_fresh_mappings_agree() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    for _ in 0..25 {
        let image = map(ENTRY_CONST, &host);
        let outcome = run_entry_point(&image, &host, &Registry::new(), None).expect("run");
        assert_eq!(outcome.exit_code, 0xC0DE_C0DE);
    }
}

#[test]
fn one_image_can_run_twice() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CONST, &host);
    let first = run_entry_point(&image, &host, &Registry::new(), None).unwrap();
    let second = run_entry_point(&image, &host, &Registry::new(), None).unwrap();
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

    let outcome = run_entry_point(&image, &host, &Registry::new(), None).expect("run");
    assert_eq!(outcome.exit_code, 10 + 20 + 30 + 2);
}

#[test]
fn image_at_its_preferred_base_needs_no_relocation() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_RELOC, &host);
    assert_eq!(image.base(), FIXTURE_PREFERRED_BASE);
    assert!(!image.needs_rebase());
    let outcome = run_entry_point(&image, &host, &Registry::new(), None).expect("run");
    assert_eq!(outcome.exit_code, 10 + 20 + 30 + 2);
}

#[test]
fn guest_runs_on_its_own_stack_of_the_size_the_header_asks_for() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_STACK, &host);
    let outcome = run_entry_point(&image, &host, &Registry::new(), None).expect("run");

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
    run_entry_point(&image, &host, &Registry::new(), Some(&recorder)).unwrap();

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
    let err = run_entry_point(&image, &host, &Registry::new(), Some(&recorder))
        .expect_err("should be refused");
    assert!(
        recorder.snapshot().is_empty(),
        "a refused image must not record a stack or a call"
    );
    err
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
fn a_tls_directory_that_names_memory_outside_the_image_is_refused() {
    let _guard = serial();
    // Data directory 9 (TLS): optional header starts 24 bytes after the
    // PE signature, and the directories 112 bytes into it.
    let tls_dir = pe_offset(ENTRY_CONST) + 24 + 112 + 9 * 8;
    let mut entry = 0x1000u32.to_le_bytes().to_vec();
    entry.extend_from_slice(&0x28u32.to_le_bytes());
    let with_tls = patched(ENTRY_CONST, tls_dir, &entry);
    assert!(matches!(refusal(&with_tls), RuntimeError::MalformedTls));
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

// ---------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------

/// A registry with test behaviors for the two functions
/// `entry_import_calls` imports. `CreateFileA` returns a weighted sum of
/// its seven arguments, so any dropped, swapped or mis-sourced argument
/// (register or stack) changes the exit code.
fn call_test_registry() -> Registry<'static> {
    let mut registry = Registry::new();
    registry.register(
        "TEST.TICK",
        Evidence::Inferred,
        &["kernel32.dll"],
        "GetTickCount",
        0,
        |call| {
            call.set_return_u64(1000);
        },
    );
    registry.register(
        "TEST.OPEN",
        Evidence::Inferred,
        &["kernel32.dll"],
        "CreateFileA",
        7,
        |call| {
            let sum: u64 = (0..7).map(|i| call.u64(i) * (i as u64 + 1)).sum();
            call.set_return_u64(sum);
        },
    );
    registry
}

/// 1*1 + 2*2 + 3*3 + 4*4 + 5*5 + 6*6 + 7*7
const WEIGHTED: u32 = 140;

#[test]
fn guest_calls_registered_behaviors_through_its_iat() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORT_CALLS, &host);
    assert_eq!(image.imports().len(), 1);
    assert_eq!(image.imports()[0].functions.len(), 2);

    let registry = call_test_registry();
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 1000 + WEIGHTED);
    assert!(!outcome.exited);
}

#[test]
fn image_can_run_again_and_rebinds_its_imports() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORT_CALLS, &host);
    let registry = call_test_registry();
    for _ in 0..5 {
        let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
        assert_eq!(outcome.exit_code, 1000 + WEIGHTED);
    }
}

#[test]
fn imports_are_traced_as_children_of_the_entry_call() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORT_CALLS, &host);
    let registry = call_test_registry();
    let recorder = FlightRecorder::new(64);
    run_entry_point(&image, &host, &registry, Some(&recorder)).unwrap();

    let events = recorder.snapshot();
    let behaviors: Vec<&str> = events.iter().map(|e| e.behavior.as_str()).collect();
    assert_eq!(
        behaviors,
        [
            "IMPORT.BIND",
            "STACK.CREATE",
            "ENTRY.CALL",
            "TEST.TICK",
            "TEST.OPEN",
            "ENTRY.RETURN"
        ]
    );

    let bind = &events[0];
    assert_eq!(bind.arguments["imports"], 2);
    assert_eq!(bind.arguments["resolved"], 2);
    assert_eq!(bind.arguments["unresolved"], serde_json::json!([]));

    let call = events.iter().find(|e| e.behavior == "ENTRY.CALL").unwrap();
    let open = events.iter().find(|e| e.behavior == "TEST.OPEN").unwrap();
    assert_eq!(open.parent_event_id, Some(call.event_id));
    assert_eq!(open.arguments["symbol"], "kernel32.dll!CreateFileA");
    assert_eq!(
        open.arguments["arguments"],
        serde_json::json!(["0x1", "0x2", "0x3", "0x4", "0x5", "0x6", "0x7"])
    );
    assert_eq!(open.result["returned"], format!("{WEIGHTED:#x}"));
    // The caller is the guest's own code.
    let caller_rva = open.arguments["caller_rva"].as_str().expect("caller_rva");
    let text = image.sections().iter().find(|s| s.name == ".text").unwrap();
    let rva = u32::from_str_radix(caller_rva.trim_start_matches("0x"), 16).unwrap();
    assert!((text.rva..text.rva + text.size).contains(&rva));
}

#[test]
fn dll_names_match_case_insensitively_and_by_alias() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORT_CALLS, &host);

    // The import table says "KERNEL32.dll"; register under other spellings
    // and an alias that the image never mentions.
    let mut registry = Registry::new();
    registry.register(
        "TEST.TICK",
        Evidence::Inferred,
        &["Kernel32", "KERNELBASE.DLL"],
        "GetTickCount",
        0,
        |call| {
            call.set_return_u64(1000);
        },
    );
    registry.register(
        "TEST.OPEN",
        Evidence::Inferred,
        &["kernel32.DLL"],
        "CreateFileA",
        7,
        |call| {
            let sum: u64 = (0..7).map(|i| call.u64(i) * (i as u64 + 1)).sum();
            call.set_return_u64(sum);
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 1000 + WEIGHTED);
}

#[test]
fn calling_an_unimplemented_import_stops_the_guest_and_names_it() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORT_CALLS, &host);

    // Only GetTickCount is implemented; the guest goes on to call
    // CreateFileA. If it were resumed after that it would return a value.
    let mut registry = Registry::new();
    registry.register(
        "TEST.TICK",
        Evidence::Inferred,
        &["kernel32.dll"],
        "GetTickCount",
        0,
        |call| {
            call.set_return_u64(1000);
        },
    );
    let recorder = FlightRecorder::new(64);
    let err = run_entry_point(&image, &host, &registry, Some(&recorder)).expect_err("stopped");
    match err {
        RuntimeError::UnresolvedImportCalled { dll, function } => {
            assert_eq!(dll, "kernel32.dll");
            assert_eq!(function, "CreateFileA");
        }
        other => panic!("unexpected error: {other}"),
    }

    let events = recorder.snapshot();
    let bind = events.iter().find(|e| e.behavior == "IMPORT.BIND").unwrap();
    assert_eq!(bind.arguments["resolved"], 1);
    assert_eq!(
        bind.arguments["unresolved"],
        serde_json::json!(["kernel32.dll!CreateFileA"])
    );

    let unresolved = events
        .iter()
        .find(|e| e.behavior == "IMPORT.UNRESOLVED")
        .unwrap();
    assert_eq!(unresolved.arguments["symbol"], "kernel32.dll!CreateFileA");
    assert_eq!(unresolved.status.as_deref(), Some("0xc0000139"));

    let ret = events
        .iter()
        .find(|e| e.behavior == "ENTRY.RETURN")
        .unwrap();
    assert_eq!(ret.result["exited"], true);
    assert_eq!(ret.result["exit_code"], 0xC000_0139u32);
}

#[test]
fn imports_bind_lazily_so_only_a_called_unimplemented_one_stops_the_guest() {
    let _guard = serial();
    // entry_imports_multi imports six functions from three DLLs and
    // calls GetUserNameA first. Implement just that one (under a
    // differently-cased DLL name) and nothing else: five imports are
    // unresolved, yet the guest runs until it actually calls one.
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORTS_MULTI, &host);
    let mut registry = Registry::new();
    registry.register(
        "TEST.USERNAME",
        Evidence::Inferred,
        &["Advapi32.DLL"],
        "GetUserNameA",
        2,
        |call| {
            call.set_return_u64(1);
        },
    );
    let recorder = FlightRecorder::new(64);
    let err = run_entry_point(&image, &host, &registry, Some(&recorder)).expect_err("stopped");
    // The C source evaluates GetTickCount() as an argument of MessageBoxA
    // before calling MessageBoxA itself.
    assert!(
        matches!(&err, RuntimeError::UnresolvedImportCalled { dll, function }
            if dll == "kernel32.dll" && function == "GetTickCount"),
        "{err}"
    );

    let bind = recorder
        .snapshot()
        .into_iter()
        .find(|e| e.behavior == "IMPORT.BIND")
        .unwrap();
    assert_eq!(bind.arguments["modules"], 3);
    assert_eq!(bind.arguments["imports"], 6);
    assert_eq!(bind.arguments["resolved"], 1);
}

#[test]
fn an_import_can_stop_the_guest_the_way_exit_process_does() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    // entry_imports calls ExitProcess(3), then would return 0.
    let image = map(ENTRY_IMPORTS, &host);
    let mut registry = Registry::new();
    registry.register(
        "TEST.EXIT",
        Evidence::Inferred,
        &["kernel32.dll"],
        "ExitProcess",
        1,
        |call| {
            let code = call.u64(0) as u32;
            call.request_exit(u64::from(code));
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 3);
    assert!(outcome.exited, "the guest was stopped, not returned");
}

#[test]
fn with_no_behaviors_registered_the_first_import_call_stops_the_guest() {
    let _guard = serial();
    // This is what used to be refused up front; now it runs until the
    // guest needs something that does not exist.
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_IMPORTS, &host);
    let err = run_entry_point(&image, &host, &Registry::new(), None).expect_err("stopped");
    assert!(matches!(
        err,
        RuntimeError::UnresolvedImportCalled { ref dll, ref function }
            if dll == "kernel32.dll" && function == "ExitProcess"
    ));
}

#[test]
#[should_panic(expected = "already bound")]
fn registering_a_symbol_twice_panics() {
    let mut registry = Registry::new();
    registry.register(
        "A.ONE",
        Evidence::Inferred,
        &["kernel32.dll"],
        "Thing",
        0,
        |_| {},
    );
    registry.register(
        "A.TWO",
        Evidence::Inferred,
        &["KERNEL32"],
        "Thing",
        0,
        |_| {},
    );
}

// ---------------------------------------------------------------------
// PROCESS.EXIT, the first built-in behavior
// ---------------------------------------------------------------------

/// The two 64-bit markers `entry_exit` keeps in its `.probe` section.
fn markers(image: &MappedImage<'_, LinuxHostMemory>) -> [u64; 2] {
    let probe = image
        .sections()
        .iter()
        .find(|s| s.name == ".probe")
        .expect(".probe section");
    let bytes = image.region().read_at(probe.rva as usize, 16).unwrap();
    [
        u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    ]
}

#[test]
fn exit_process_ends_the_guest_with_its_argument_and_nothing_after_it_runs() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_EXIT, &host);
    assert_eq!(markers(&image), [0, 0]);

    let registry = builtin_registry(&host);
    let recorder = FlightRecorder::new(64);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");

    assert_eq!(
        outcome.exit_code, 42,
        "ExitProcess's argument, not the entry's return value 7"
    );
    assert!(outcome.exited);
    // The marker before the call is set; the one after it, and the one
    // after the entry's own call to `deep`, never are.
    assert_eq!(markers(&image), [1, 0]);

    // The trace names the behavior, and keeps the Windows symbol as
    // evidence of how it was asked for.
    let events = recorder.snapshot();
    let exit = events
        .iter()
        .find(|e| e.behavior == "PROCESS.EXIT")
        .expect("PROCESS.EXIT event");
    assert_eq!(exit.arguments["symbol"], "kernel32.dll!ExitProcess");
    assert_eq!(exit.result["exit_requested"], 42);
    let ret = events.last().unwrap();
    assert_eq!(ret.behavior, "ENTRY.RETURN");
    assert_eq!(ret.result["exited"], true);
}

#[test]
fn exit_process_is_registered_under_its_kernelbase_alias_too() {
    let host = LinuxHostMemory::new();
    let registry = builtin_registry(&host);
    assert!(registry.len() >= 2);
    // (Lookup is exercised through a real run above; this pins the alias.)
    assert!(registry.contains("kernelbase.dll", "ExitProcess"));
    assert!(registry.contains("KERNEL32", "ExitProcess"));
    assert!(
        !registry.contains("kernel32.dll", "exitprocess"),
        "function names are case-sensitive"
    );
}

#[test]
fn the_builtin_registry_also_serves_a_second_image_that_calls_exit_process() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    // entry_imports calls ExitProcess(3) directly from its entry point,
    // a different image and call shape from entry_exit.
    let image = map(ENTRY_IMPORTS, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(outcome.exit_code, 3);
    assert!(outcome.exited);
}

#[test]
fn multi_byte_to_wide_char_decodes_real_utf8_not_one_byte_per_char() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    // entry_multibyte_utf8 calls the real, bound MultiByteToWideChar with
    // CP_UTF8 on "caf\xC3\xA9" - two genuine UTF-8 bytes that must collapse
    // to one UTF-16 code unit (U+00E9), not the byte-wise Latin-1 decode
    // every other code page here is approximated as.
    let image = map(ENTRY_MULTIBYTE_UTF8, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
}

// ---------------------------------------------------------------------
// Memory, heaps and last-error, through a real MinGW-built guest
// ---------------------------------------------------------------------

#[test]
fn a_guest_using_virtual_memory_heaps_and_last_error_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_MEMORY, &host);
    let registry = builtin_registry(&host);
    let recorder = FlightRecorder::new(512);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");

    // The guest exits with a bitmask of its own failed checks: bit N set
    // means check N (see entry_memory.c) did not hold.
    assert_eq!(
        outcome.exit_code, 0,
        "failed guest checks (bit mask): {:#b}",
        outcome.exit_code
    );
    assert!(outcome.exited);

    // Every behavior it used is in the trace, named for what it does.
    let seen: std::collections::BTreeSet<String> = recorder
        .snapshot()
        .iter()
        .map(|e| e.behavior.clone())
        .collect();
    for behavior in [
        "MEMORY.ALLOCATE",
        "MEMORY.FREE",
        "MEMORY.PROTECT",
        "HEAP.CREATE",
        "HEAP.DESTROY",
        "HEAP.PROCESS",
        "HEAP.ALLOCATE",
        "HEAP.FREE",
        "HEAP.REALLOCATE",
        "HEAP.SIZE",
        "ERROR.GET",
        "ERROR.SET",
        "PROCESS.EXIT",
    ] {
        assert!(seen.contains(behavior), "{behavior} missing from {seen:?}");
    }
    let alloc = recorder
        .snapshot()
        .into_iter()
        .find(|e| e.behavior == "MEMORY.ALLOCATE")
        .unwrap();
    assert_eq!(alloc.arguments["symbol"], "kernel32.dll!VirtualAlloc");
    assert_eq!(alloc.arguments["evidence"], "DOCUMENTED");
}

#[test]
fn two_registries_are_two_processes_with_their_own_memory() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    for _ in 0..3 {
        let image = map(ENTRY_MEMORY, &host);
        let registry = builtin_registry(&host);
        let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
        assert_eq!(outcome.exit_code, 0);
    }
}

// ---------------------------------------------------------------------
// The handle model, through a real MinGW-built guest
// ---------------------------------------------------------------------

#[test]
fn a_guest_using_handles_events_and_duplication_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_HANDLES, &host);
    let recorder = FlightRecorder::new(4096);
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");
    // Bit N set means check N in entry_handles.c did not hold.
    assert_eq!(
        outcome.exit_code, 0,
        "failed guest checks (bit mask): {:#b}",
        outcome.exit_code
    );
}

#[test]
fn what_the_object_layer_does_is_traced_as_children_of_the_call_that_caused_it() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_HANDLES, &host);
    let recorder = FlightRecorder::new(8192);
    let registry = builtin_registry(&host);
    run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");
    let events = recorder.snapshot();
    let by_id: std::collections::HashMap<_, _> = events.iter().map(|e| (e.event_id, e)).collect();
    let parent_behavior = |e: &tequila_observe::Event| {
        e.parent_event_id
            .and_then(|p| by_id.get(&p))
            .map(|p| p.behavior.clone())
    };

    // A handle inserted by CreateEvent has that call as its parent.
    let insert = events
        .iter()
        .find(|e| {
            e.behavior == "HANDLE.TABLE.INSERT"
                && parent_behavior(e).as_deref() == Some("EVENT.CREATE")
        })
        .expect("an insert caused by EVENT.CREATE");
    assert_eq!(insert.arguments["type"], "Event");
    assert_eq!(insert.arguments["access"], "0x1f0003");

    // A duplicate and a close are children of their calls, and a close
    // reports how many references the object has left.
    assert!(events.iter().any(|e| e.behavior == "HANDLE.TABLE.DUPLICATE"
        && parent_behavior(e).as_deref() == Some("HANDLE.DUPLICATE")));
    let closes: Vec<_> = events
        .iter()
        .filter(|e| {
            e.behavior == "HANDLE.TABLE.CLOSE"
                && parent_behavior(e).as_deref() == Some("HANDLE.CLOSE")
        })
        .collect();
    assert!(closes.iter().any(|e| e.result["remaining_references"] == 0));
    assert!(closes
        .iter()
        .any(|e| e.result["remaining_references"].as_u64().unwrap() > 0));

    // Every invalid use in entry_handles.c is recorded, and nothing else
    // is: a stale close, a stale SetEvent, CloseHandle(NULL),
    // CloseHandle(0x7FFF0), a stale SetEvent after the last close, a made-up
    // process handle given to DuplicateHandle, and a close after
    // DUPLICATE_CLOSE_SOURCE.
    let invalid = events
        .iter()
        .filter(|e| e.behavior == "HANDLE.TABLE.INVALID")
        .count();
    assert_eq!(invalid, 7);

    // "tq_evt" is created once (the second CreateEventW and the OpenEventW
    // share it) and destroyed when its last handle closes, with the name in
    // both events. "TQ_EVT" is a different object: names are case sensitive.
    let named = |b: &str, name: &str| {
        events
            .iter()
            .filter(|e| e.behavior == b && e.arguments["name"] == name)
            .count()
    };
    assert_eq!(named("OBJECT.CREATE", "tq_evt"), 1);
    assert_eq!(named("OBJECT.DESTROY", "tq_evt"), 1);
    assert_eq!(named("OBJECT.CREATE", "TQ_EVT"), 1);
    assert_eq!(named("OBJECT.DESTROY", "TQ_EVT"), 1);
}

// ---------------------------------------------------------------------
// Files, through a real MinGW-built guest and a real directory
// ---------------------------------------------------------------------

/// A fresh directory that drive `C:` will be, holding `data/Input.TXT`, and
/// a sibling directory that is *outside* the drive and must stay empty.
fn file_fixture(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let base = std::env::temp_dir().join(format!("tequila-files-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, outside) = (base.join("drive"), base.join("outside"));
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("data/Input.TXT"), b"Hello, Tequila!\n").unwrap();
    (root, outside)
}

#[test]
fn a_guest_using_files_directories_and_devices_passes_its_own_checks() {
    let _guard = serial();
    let (root, outside) = file_fixture("guest");
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_FILES, &host);
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &root);
    let registry = builtin_registry_with(&host, namespace);
    let recorder = FlightRecorder::new(8192);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");
    // 0 if every check held; otherwise 1 + the first that did not (see
    // entry_files.c, which also names each failure on stderr).
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );

    // The host's view, independent of what the guest believes.
    let data = root.join("data");
    assert_eq!(
        std::fs::read(data.join("Input.TXT")).unwrap(),
        b"Hello, Tequila!\n",
        "the input was not modified"
    );
    assert_eq!(
        std::fs::read(data.join("app.txt")).unwrap(),
        b"start+X",
        "appended at the end"
    );
    assert_eq!(
        std::fs::read(data.join("dup.txt")).unwrap(),
        b"1234",
        "duplicated handles shared a position"
    );
    assert_eq!(std::fs::read(data.join("eof.txt")).unwrap(), b"0123");
    assert!(
        !data.join("Out.txt").exists() && !data.join("out.txt").exists(),
        "deleted"
    );
    assert!(!data.join("big.bin").exists() && !data.join("sub").exists());
    // Case: the file the guest created as Out.txt was never duplicated under
    // another spelling, and nothing leaked outside the drive.
    let names: std::collections::BTreeSet<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["Input.TXT", "app.txt", "dup.txt", "eof.txt"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing escaped the drive"
    );

    // The trace names the behaviors and the Windows name each file was
    // opened by.
    let events = recorder.snapshot();
    let creates: Vec<_> = events
        .iter()
        .filter(|e| e.behavior == "FILE.CREATE")
        .collect();
    assert!(creates.len() > 20);
    assert!(events
        .iter()
        .any(|e| e.behavior == "OBJECT.CREATE" && e.arguments["type"] == "File"));
}

#[test]
fn with_no_drive_mapped_no_path_names_anything_but_devices_and_streams_work() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_FILES, &host);
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    // The very first check opens C:\DATA\input.txt, so it fails.
    assert_eq!(outcome.exit_code, 1, "check 0 should be the first to fail");
}

// ---------------------------------------------------------------------
// Threads, waits and the process lifecycle, through real MinGW-built guests
// ---------------------------------------------------------------------

/// Runs one fresh process of `data` and returns its outcome.
fn run_threads(data: &[u8], recorder: Option<&FlightRecorder>) -> crate::EntryOutcome {
    let host = LinuxHostMemory::new();
    let image = map(data, &host);
    let registry = builtin_registry(&host);
    run_entry_point(&image, &host, &registry, recorder).expect("run")
}

#[test]
fn a_guest_using_threads_waits_and_synchronization_passes_its_own_checks() {
    let _guard = serial();
    let outcome = run_threads(ENTRY_THREADS, None);
    // 0 if every check held, else 1 + the first that did not; entry_threads.c
    // also names each failure on stderr.
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
    assert_eq!(outcome.abandoned_threads, 0);
}

/// Threading bugs are probabilistic: a race that shows one run in twenty
/// passes a single run. Every run is a fresh process (its own threads, its
/// own kernel objects) under real contention.
#[test]
fn the_threads_guest_is_stable_across_many_processes() {
    let _guard = serial();
    for run in 0..15 {
        let outcome = run_threads(ENTRY_THREADS, None);
        assert_eq!(
            outcome.exit_code,
            0,
            "run {run}: first failed check {}",
            outcome.exit_code.wrapping_sub(1)
        );
        assert_eq!(outcome.abandoned_threads, 0, "run {run}");
    }
}

#[test]
fn exit_process_from_a_secondary_thread_ends_the_whole_process_promptly() {
    let _guard = serial();
    let started = std::time::Instant::now();
    let outcome = run_threads(ENTRY_THREAD_EXIT, None);
    // The main thread was blocked forever; ExitProcess woke and stopped it.
    assert_eq!(outcome.exit_code, 23);
    assert!(outcome.exited);
    assert_eq!(outcome.abandoned_threads, 0);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_thread_sleeping_when_the_main_thread_returns_is_woken_and_stopped() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_THREAD_SLEEPER, &host);
    let registry = builtin_registry(&host);
    let started = std::time::Instant::now();
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 9, "the main thread's value");
    assert_eq!(outcome.abandoned_threads, 0, "the sleeper stopped");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    let probe = image
        .sections()
        .iter()
        .find(|s| s.name == ".probe")
        .unwrap();
    let bytes = image.region().read_at(probe.rva as usize, 16).unwrap();
    let marker = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    assert_eq!(marker(0), 1, "the sleeper started");
    assert_eq!(marker(1), 0, "and never resumed after its sleep");
}

/// A thread that never calls into Tequila cannot be stopped. The process
/// still ends, the thread is reported, and nothing it is executing is
/// unmapped.
#[test]
fn an_uninterruptible_thread_is_abandoned_not_unmapped_from_under() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_THREAD_SPINNER, &host);
    let mut registry = builtin_registry(&host);
    registry.set_thread_join_grace(std::time::Duration::from_millis(100));
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 5);
    assert_eq!(outcome.abandoned_threads, 1);

    // It is still running in memory the runner leaked, not freed. Read its
    // flag, then tell it to stop (through the image, which this test owns).
    let probe = image
        .sections()
        .iter()
        .find(|s| s.name == ".probe")
        .unwrap();
    let flags = |i: usize| {
        let b = image
            .region()
            .read_at(probe.rva as usize + i * 8, 8)
            .unwrap();
        u64::from_le_bytes(b.try_into().unwrap())
    };
    assert_eq!(flags(0), 1, "the spinner started");
    image
        .region()
        .write_at(probe.rva as usize + 8, &1u64.to_le_bytes())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
}

#[test]
fn thread_events_are_attributed_to_their_threads_and_caused_by_createthread() {
    let _guard = serial();
    let recorder = FlightRecorder::new(65_536);
    let outcome = run_threads(ENTRY_THREADS, Some(&recorder));
    assert_eq!(outcome.exit_code, 0);

    let events = recorder.snapshot();
    let by_id: std::collections::HashMap<_, _> = events.iter().map(|e| (e.event_id, e)).collect();

    // Every THREAD.START is a child of a THREAD.CREATE call, made by a
    // different thread than the one it starts.
    let starts: Vec<_> = events
        .iter()
        .filter(|e| e.behavior == "THREAD.START")
        .collect();
    // 1+1+8+1+1+4+1+1+1+1+1+1+32: what entry_threads.c creates.
    assert_eq!(starts.len(), 54);
    for start in &starts {
        let parent = by_id[&start.parent_event_id.expect("a start has a cause")];
        assert_eq!(parent.behavior, "THREAD.CREATE");
        assert_ne!(parent.thread, start.thread, "the creator is another thread");
    }

    // Calls a thread makes are attributed to it: the events under one
    // THREAD.START all carry that thread's id, and it is not the main one.
    let threads: std::collections::BTreeSet<u64> = starts.iter().map(|e| e.thread).collect();
    assert_eq!(threads.len(), starts.len(), "distinct ids");
    let main_thread = 0x1238u64;
    assert!(!threads.contains(&main_thread));
    let waits_in_threads = events
        .iter()
        .filter(|e| e.behavior == "SYNC.WAIT" && threads.contains(&e.thread))
        .count();
    assert!(
        waits_in_threads > 1000,
        "the workers' mutex waits are attributed to them: {waits_in_threads}"
    );

    // Every thread that started also ended, with its exit code.
    let ends = events.iter().filter(|e| e.behavior == "THREAD.END").count();
    assert_eq!(ends, starts.len());
}

// ---------------------------------------------------------------------
// A useful console application (TQ18): `cat`, reading its own command line
// ---------------------------------------------------------------------

#[test]
fn a_guest_reads_its_own_command_line_and_cats_the_named_file() {
    let _guard = serial();
    let dir = std::env::temp_dir().join(format!("tequila-cat-{}-basic", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("greeting.txt"), b"hi").unwrap();

    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CAT, &host);
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &dir);
    // What `tequila run entry_cat.exe -- greeting.txt` would build: the
    // guest never sees this crate's own argv, only what it is told.
    let registry = builtin_registry_with_command_line(
        &host,
        namespace,
        "C:\\entry_cat.exe greeting.txt".to_string(),
    );
    let recorder = FlightRecorder::new(1024);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");
    assert_eq!(
        outcome.exit_code, 0,
        "the named file exists and could be opened"
    );

    let events = recorder.snapshot();
    let call = events
        .iter()
        .find(|e| e.behavior == "PROCESS.COMMAND_LINE.GET")
        .expect("PROCESS.COMMAND_LINE.GET");
    assert_eq!(call.arguments["symbol"], "kernel32.dll!GetCommandLineA");
}

#[test]
fn a_missing_name_on_the_command_line_is_reported_not_a_crash() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CAT, &host);
    // No drive mapped at all, so even a well-formed name cannot resolve;
    // this is exercising command-line parsing, not the filesystem.
    let registry = builtin_registry_with_command_line(
        &host,
        tequila_fs::Namespace::new(),
        "C:\\entry_cat.exe nope.txt".to_string(),
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(
        outcome.exit_code, 1,
        "one name given, one could not be opened"
    );
}

#[test]
fn with_no_arguments_the_guest_exits_1_without_opening_anything() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_CAT, &host);
    let registry = builtin_registry_with_command_line(
        &host,
        tequila_fs::Namespace::new(),
        "C:\\entry_cat.exe".to_string(),
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 1);
}

// ---------------------------------------------------------------------
// The registry (Phase 9 / TQ19), through a real MinGW-built guest
// ---------------------------------------------------------------------

#[test]
fn a_guest_using_the_registry_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_REGISTRY, &host);
    let recorder = FlightRecorder::new(4096);
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, Some(&recorder)).expect("run");
    // 0 if every check held; otherwise 1 + the first that did not (see
    // entry_registry.c, which also names each failure on stderr).
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

#[test]
fn two_registries_have_two_separate_windows_registries() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    // Two fresh processes writing and reading back under the same key name
    // must not see each other: each ProcessState's registry is its own.
    // (Sequential, not concurrent: one mapping must be dropped before the
    // next occupies the same preferred base, as `map`'s other repeated-run
    // tests do.)
    for _ in 0..2 {
        let image = map(ENTRY_REGISTRY, &host);
        let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
        assert_eq!(outcome.exit_code, 0, "each process passes independently");
    }
}

// ---------------------------------------------------------------------
// Process environment variables (Phase 9 / TQ20), through a real
// MinGW-built guest
// ---------------------------------------------------------------------

#[test]
fn a_guest_using_environment_variables_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_ENVIRONMENT, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// A starting variable is visible to the guest exactly as given, and does
/// not disturb its other checks (`PRESET` sorts after the `A`/`B` it lists).
#[test]
fn a_starting_environment_variable_reaches_the_guest() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_ENVIRONMENT, &host);
    let run = |value: &str| {
        let registry = builtin_registry_with_environment(
            &host,
            tequila_fs::Namespace::new(),
            String::new(),
            vec![("PRESET".to_string(), value.to_string())],
        );
        run_entry_point(&image, &host, &registry, None)
            .expect("run")
            .exit_code
    };
    assert_eq!(run("from env"), 0, "the value as given");
    assert_eq!(run("something else"), 19, "check 18 sees a different value");
}

// ---------------------------------------------------------------------
// Windows and messages (Phase 10 / TQ21), through a real MinGW-built guest
// ---------------------------------------------------------------------

/// `entry_window` ends by calling `ExitProcess` from inside its own window
/// procedure, so a pass also shows a guest exit from a nested callback
/// unwinding cleanly through the handler that made the call.
#[test]
fn a_guest_using_windows_and_messages_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_WINDOW, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert!(outcome.exited, "left through ExitProcess, not by returning");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// Messages between threads (TQ22a): cross-thread `SendMessage`, two
/// threads sending to each other, `ReplyMessage`, timeouts, notifications,
/// `MsgWaitForMultipleObjects`/`WaitMessage`, and a thread's end destroying
/// its windows and releasing a sender blocked on it.
#[test]
fn a_guest_sending_messages_between_threads_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_WINDOW_THREADS, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

// ---------------------------------------------------------------------
// Painting (TQ22b/c), checked pixel by pixel through the headless display
// ---------------------------------------------------------------------

/// Runs `entry_paint` on a headless display of its own and returns the
/// display, and the main window's surface (the first created).
fn run_paint() -> (
    std::sync::Arc<tequila_display_headless::HeadlessDisplay>,
    tequila_display_headless::Surface,
) {
    run_on_headless(ENTRY_PAINT)
}

/// The exit code a guest is given when the harness stops it: what a guest
/// that waited for input that never came ends with.
const HARNESS_ABORT: u32 = 0xDEAD_5107;

/// How long a program gets to finish after its user script has run out of
/// things to do, unless a test says otherwise.
const FINISH_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Runs `image` on a headless display of its own while `user` plays the
/// person at it (typing, clicking, closing windows through the display), and
/// returns how the program ended, what `user` returned, and the display
/// (for what is left on it afterwards).
///
/// A program that shows windows waits for input, so a script that fails, or
/// one that never does what the program is waiting for, must not leave it
/// waiting for ever: if `user` panics the program is stopped at once
/// ([`Registry::abort`]) and the panic is the test's failure; and if `user`
/// finishes but the program has not ended within `grace` it is stopped and
/// the test fails saying so.
fn run_hosted<T: Send>(
    image_bytes: &[u8],
    command_line: &str,
    grace: std::time::Duration,
    user: impl FnOnce(&std::sync::Arc<tequila_display_headless::HeadlessDisplay>) -> T + Send,
) -> (
    crate::EntryOutcome,
    T,
    std::sync::Arc<tequila_display_headless::HeadlessDisplay>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let host = LinuxHostMemory::new();
    let image = map(image_bytes, &host);
    let display = std::sync::Arc::new(tequila_display_headless::HeadlessDisplay::new());
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            command_line: command_line.to_string(),
            display: Some(display.clone()),
            ..Default::default()
        },
    );
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let script = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| user(&display)));
            if script.is_err() {
                registry.abort(HARNESS_ABORT);
            } else {
                let deadline = std::time::Instant::now() + grace;
                while !finished.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                if !finished.load(Ordering::SeqCst) {
                    registry.abort(HARNESS_ABORT);
                }
            }
            script
        });
        let outcome = run_entry_point(&image, &host, &registry, None);
        finished.store(true, Ordering::SeqCst);
        // The user's own failure, if it had one, is the one to report.
        let seen = match watcher.join().expect("the watcher does not panic") {
            Ok(seen) => seen,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        let outcome = outcome.expect("run");
        assert!(
            outcome.exit_code != HARNESS_ABORT,
            "the program did not finish within {grace:?} of its user's last action, so the harness stopped it"
        );
        (outcome, seen, display.clone())
    })
}

/// Runs a fixture that must pass its own checks on a headless display of
/// its own; returns the display and the first surface created.
fn run_on_headless(
    fixture: &[u8],
) -> (
    std::sync::Arc<tequila_display_headless::HeadlessDisplay>,
    tequila_display_headless::Surface,
) {
    let host = LinuxHostMemory::new();
    let image = map(fixture, &host);
    let display = std::sync::Arc::new(tequila_display_headless::HeadlessDisplay::new());
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            display: Some(display.clone()),
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
    let (_, main) = display.surfaces().into_iter().next().expect("a surface");
    (display, main)
}

#[test]
#[ignore = "requires the system Wine 9.0 AMD64 WordPad binary"]
fn wordpad_selected_open_edit_and_save_probe() {
    use tequila_host::{DisplayEvent, Key};

    let _guard = serial();
    let binary = std::fs::read("/usr/lib/x86_64-linux-gnu/wine/x86_64-windows/wordpad.exe")
        .expect("install the Wine AMD64 WordPad executable");
    let dir = std::env::temp_dir().join(format!("tequila-wordpad-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample.rtf");
    std::fs::write(&path, b"{\\rtf1\\ansi\\ansicpg1252\\qc\\li720\\fi-120\\tx900\\b Sample text\\b0 \\'93\\u945?\\'94 \\'80\\par}\n").unwrap();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: path.to_string_lossy().into_owned(),
        cancel_first: true,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(&binary, &host, None).expect("WordPad image");
    let display = std::sync::Arc::new(tequila_display_headless::HeadlessDisplay::new());
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &dir);
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            command_line: "C:\\wordpad.exe".to_string(),
            display: Some(display.clone()),
            ..Default::default()
        },
    );
    let recorder = FlightRecorder::new(4096);
    let result = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let script = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                let surface = loop {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "WordPad never painted"
                    );
                    if let Some((id, s)) = display.surfaces().into_iter().next() {
                        if s.presents > 0 {
                            break id;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                };
                let key = |key, scancode, pressed, text| DisplayEvent::Key {
                    key,
                    scancode,
                    pressed,
                    text,
                };
                let send = |event| assert!(display.inject(surface, event), "surface disappeared");
                send(key(Key::Control, 0x1d, true, None));
                send(key(Key::Letter('O'), 0x18, true, Some('o')));
                send(key(Key::Letter('O'), 0x18, false, None));
                send(key(Key::Control, 0x1d, false, None));
                loop {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "cancelled dialog did not return"
                    );
                    if host.picks.load(std::sync::atomic::Ordering::SeqCst) >= 1 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                assert!(
                    display
                        .surfaces()
                        .iter()
                        .any(|(_, s)| s.title.contains("Document")),
                    "cancelling open must keep the document window"
                );
                send(key(Key::Control, 0x1d, true, None));
                send(key(Key::Letter('O'), 0x18, true, Some('o')));
                send(key(Key::Letter('O'), 0x18, false, None));
                send(key(Key::Control, 0x1d, false, None));
                loop {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "selected open never loaded"
                    );
                    if display
                        .surfaces()
                        .iter()
                        .any(|(_, s)| s.title.contains("sample.rtf"))
                    {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                send(key(Key::Letter('Z'), 0x2c, true, Some('z')));
                send(key(Key::Letter('Z'), 0x2c, false, None));
                send(key(Key::Letter('Q'), 0x10, true, Some('q')));
                send(key(Key::Letter('Q'), 0x10, false, None));
                send(key(Key::Control, 0x1d, true, None));
                send(key(Key::Letter('S'), 0x1f, true, Some('s')));
                send(key(Key::Letter('S'), 0x1f, false, None));
                send(key(Key::Control, 0x1d, false, None));
                let saved = loop {
                    if std::time::Instant::now() >= deadline {
                        break None;
                    }
                    let bytes = std::fs::read(&path).unwrap();
                    if bytes.windows(2).any(|b| b == b"zq") {
                        break Some(bytes);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                };
                let closed = if saved.is_some() {
                    send(DisplayEvent::CloseRequested);
                    loop {
                        if recorder
                            .snapshot()
                            .iter()
                            .any(|e| e.behavior == "MESSAGE.QUIT")
                        {
                            break true;
                        }
                        if std::time::Instant::now() >= deadline {
                            break false;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                } else {
                    false
                };
                (saved, closed)
            }));
            if !script.as_ref().is_ok_and(|(_, closed)| *closed) {
                registry.abort(HARNESS_ABORT);
            }
            script
        });
        let outcome = run_entry_point(&image, &host, &registry, Some(&recorder));
        let (saved, closed) = watcher.join().expect("probe thread").expect("probe script");
        (outcome, saved, closed)
    });
    assert!(result.2, "saved WordPad window did not close");
    assert_eq!(result.0.expect("first run").exit_code, 0);
    let saved = result.1.expect("save did not persist edited text");
    assert!(
        saved.starts_with(b"{\\rtf1"),
        "saved file remains basic RTF"
    );
    let saved_rtf = String::from_utf8_lossy(&saved);
    assert!(
        saved_rtf.contains("\\b "),
        "imported bold lost: {saved_rtf}"
    );
    assert!(
        saved_rtf.contains("\\qc\\li720\\ri0\\fi-120\\tx900"),
        "imported paragraph lost: {saved_rtf}"
    );
    for control in ["\\u8220?", "\\u945?", "\\u8221?", "\\u8364?"] {
        assert!(
            saved_rtf.contains(control),
            "imported text lost {control}: {saved_rtf}"
        );
    }
    assert_eq!(
        host.picks.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "cancelled open followed by selected open"
    );
    let first_events = recorder.snapshot();
    assert_eq!(
        first_events
            .iter()
            .filter(|e| e.behavior == "FILE.DIALOG"
                && e.arguments["symbol"] == "comdlg32.dll!GetOpenFileNameW")
            .count(),
        2
    );
    assert!(first_events.iter().any(|e| e.behavior == "FILE.WRITE"));
    assert!(!first_events.iter().any(|e| matches!(
        e.behavior.as_str(),
        "IMPORT.UNRESOLVED" | "WINDOW.CREATE.FAILURE" | "GUEST.EXCEPTION"
    )));
    drop(registry);
    drop(image);
    drop(host);

    // A second guest process reads the bytes the first process actually wrote.
    let host = LinuxHostMemory::new();
    let image = map(&binary, &host);
    let display = std::sync::Arc::new(tequila_display_headless::HeadlessDisplay::new());
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &dir);
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            command_line: "C:\\wordpad.exe C:\\sample.rtf".to_string(),
            display: Some(display.clone()),
            ..Default::default()
        },
    );
    let recorder = FlightRecorder::new(4096);
    let outcome = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let loaded = loop {
                if std::time::Instant::now() >= deadline {
                    break false;
                }
                if display
                    .surfaces()
                    .iter()
                    .any(|(_, s)| s.title.contains("sample.rtf") && s.presents > 0)
                {
                    break true;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            if loaded {
                let id = display.surfaces()[0].0;
                if let Ok(path) = std::env::var("TEQUILA_WORDPAD_CAPTURE") {
                    let frame = loop {
                        let surface = display.surface(id).expect("reload surface");
                        let streamed = recorder.snapshot().iter().any(|e| {
                            e.behavior == "MESSAGE.SEND" && e.arguments["arguments"][1] == "0x449"
                        });
                        if streamed && surface.presents >= 4 {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                            break display
                                .surface(id)
                                .and_then(|s| s.frame)
                                .expect("reload frame");
                        }
                        assert!(
                            std::time::Instant::now() < deadline,
                            "reload frame not presented: {}",
                            surface.presents
                        );
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    };
                    let (width, height, bgra) = frame;
                    let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
                    for pixel in bgra.chunks_exact(4) {
                        ppm.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
                    }
                    std::fs::write(path, ppm).expect("write reload screenshot");
                }
                display.inject(id, DisplayEvent::CloseRequested);
            }
            let closed = loop {
                if recorder
                    .snapshot()
                    .iter()
                    .any(|e| e.behavior == "MESSAGE.QUIT")
                {
                    break true;
                }
                if std::time::Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            if !closed {
                registry.abort(HARNESS_ABORT);
            }
            (loaded, closed)
        });
        let outcome = run_entry_point(&image, &host, &registry, Some(&recorder));
        let (loaded, closed) = watcher.join().expect("reload watcher");
        (outcome, loaded, closed)
    });
    assert!(outcome.1, "fresh process did not show the saved document");
    assert!(outcome.2, "fresh process did not close");
    assert_eq!(outcome.0.expect("reload run").exit_code, 0);
    let events = recorder.snapshot();
    assert!(events.iter().any(|e| e.behavior == "FILE.READ"));
    assert!(
        events
            .iter()
            .any(|e| e.behavior == "MESSAGE.SEND" && e.arguments["arguments"][1] == "0x449"),
        "reload must stream RTF into the editor"
    );
    assert!(!events.iter().any(|e| e.behavior == "IMPORT.UNRESOLVED"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn window_placement_reports_normal_geometry_and_visibility() {
    let _guard = serial();
    run_on_headless(ENTRY_WINDOW_PLACEMENT);
}

#[test]
fn a_painting_guest_leaves_exactly_the_pixels_it_drew() {
    let _guard = serial();
    let (display, main) = run_paint();
    assert_eq!((main.width, main.height), (200, 100), "the client area");
    assert_eq!(main.title, "Tequila paint");
    assert!(main.visible);
    assert_eq!(main.presents, 3, "parent paint, child paint, GetDC");

    const WHITE: u32 = 0xFFFF_FFFF;
    const RED: u32 = 0xFFFF_0000;
    const GREEN: u32 = 0xFF00_FF00;
    const BLACK: u32 = 0xFF00_0000;
    const HIGHLIGHT: u32 = 0xFF00_78D7; // COLOR_HIGHLIGHT
    let at = |x, y| main.pixel(x, y).expect("inside the frame");
    assert_eq!(at(0, 0), WHITE, "erased with COLOR_WINDOW");
    assert_eq!(
        (at(10, 10), at(49, 29)),
        (RED, RED),
        "the red box, both corners"
    );
    assert_eq!(
        (at(9, 10), at(50, 29), at(49, 30)),
        (WHITE, WHITE, WHITE),
        "and not past it"
    );
    assert_eq!(
        (at(150, 0), at(199, 9)),
        (GREEN, GREEN),
        "drawn through GetDC"
    );
    assert_eq!(at(150, 10), WHITE);
    assert_eq!(
        (at(0, 90), at(9, 99)),
        (BLACK, BLACK),
        "the stock black brush"
    );
    // The child's client area is (101, 41) to (159, 89): its border (not
    // drawn: non-client painting is not implemented) is left as the
    // parent erased it.
    assert_eq!((at(101, 41), at(158, 88)), (HIGHLIGHT, HIGHLIGHT));
    assert_eq!((at(100, 40), at(159, 89)), (WHITE, WHITE));

    // The hidden-then-shown popup got a surface of its own, erased white.
    let surfaces = display.surfaces();
    assert_eq!(surfaces.len(), 2);
    assert_eq!(surfaces[1].1.pixel(5, 5), Some(WHITE));
}

#[test]
fn painting_is_deterministic_run_to_run() {
    let _guard = serial();
    let (_, first) = run_paint();
    let (_, second) = run_paint();
    assert_eq!(first.frame, second.frame);
}

// ---------------------------------------------------------------------
// Drawing (TQ22d): pens, lines, rectangles, pixels and text
// ---------------------------------------------------------------------

#[test]
fn lines_rectangles_pixels_and_text_land_where_windows_puts_them() {
    let _guard = serial();
    let (_, s) = run_on_headless(ENTRY_DRAW);
    assert_eq!(
        (s.width, s.height),
        (120, 80),
        "a pop-up's client area is the window"
    );
    const WHITE: u32 = 0xFFFF_FFFF;
    const RED: u32 = 0xFFFF_0000;
    const GREEN: u32 = 0xFF00_FF00;
    const BLUE: u32 = 0xFF00_00FF;
    const YELLOW: u32 = 0xFFFF_FF00;
    const GRAY: u32 = 0xFF80_8080;
    const NAVY: u32 = 0xFF00_0080;
    let at = |x, y| s.pixel(x, y).expect("inside the frame");

    // LineTo stops short of its end point.
    assert_eq!(
        (at(10, 10), at(49, 10), at(50, 10), at(9, 10)),
        (RED, RED, WHITE, WHITE)
    );
    // A 3-pixel pen: one pixel either side of the line.
    assert_eq!((at(20, 19), at(20, 20), at(20, 21)), (GREEN, GREEN, GREEN));
    assert_eq!((at(20, 18), at(20, 22)), (WHITE, WHITE));
    // Rectangle: outline inside (60, 5)-(100, 25), right and bottom exclusive.
    assert_eq!(
        (at(60, 5), at(99, 24), at(60, 24), at(99, 5)),
        (BLUE, BLUE, BLUE, BLUE)
    );
    assert_eq!(
        (at(61, 6), at(98, 23)),
        (YELLOW, YELLOW),
        "filled with the brush"
    );
    assert_eq!((at(100, 5), at(60, 25)), (WHITE, WHITE));
    // Null pen: the fill alone, one pixel smaller on the right and bottom.
    assert_eq!((at(5, 40), at(13, 48)), (GRAY, GRAY));
    assert_eq!((at(14, 48), at(13, 49)), (WHITE, WHITE));
    assert_eq!(at(110, 5), 0xFF00_8000, "SetPixel");

    // Opaque text: every pixel of its two 8x8 cells is text or background.
    let opaque: Vec<u32> = (60..68)
        .flat_map(|y| (10..26).map(move |x| (x, y)))
        .map(|(x, y)| at(x, y))
        .collect();
    let is_navy_on_yellow = |pixel: u32| {
        let (r, g, b) = ((pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff);
        // TrueType glyph coverage blends navy ink with the yellow opaque
        // background; bitmap fallback glyphs remain the two solid colors.
        let coverage = 255 - r;
        g.abs_diff(r) <= 1 && b.abs_diff((128 * coverage + 127) / 255) <= 1
    };
    assert!(
        opaque.iter().all(|&p| p == WHITE || is_navy_on_yellow(p)),
        "opaque text has only navy/yellow coverage blends (or lies outside its measured extent): {opaque:#x?}"
    );
    assert!(
        opaque.contains(&YELLOW)
            && opaque
                .iter()
                .any(|&p| p == NAVY || (p & 0x00ff_0000) < 0x0010_0000)
    );
    // Transparent text: navy glyphs on the untouched white, no yellow.
    let clear: Vec<u32> = (60..68)
        .flat_map(|y| (40..56).map(move |x| (x, y)))
        .map(|(x, y)| at(x, y))
        .collect();
    let is_navy_on_white = |pixel: u32| {
        let (r, g, b) = ((pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff);
        let coverage = 255 - r;
        g.abs_diff(r) <= 1 && b.abs_diff(255 - (127 * coverage + 127) / 255) <= 1
    };
    assert!(
        clear.iter().all(|&p| p == WHITE || is_navy_on_white(p))
            && clear
                .iter()
                .any(|&p| p == NAVY || (p & 0x00ff_0000) < 0x0040_0000),
        "transparent text has only navy/white coverage blends: {clear:#x?}"
    );
    assert_eq!(
        at(56, 60),
        WHITE,
        "two characters, not three: the count ends it"
    );
    // The wide call draws the very same glyphs.
    let wide: Vec<u32> = (60..68)
        .flat_map(|y| (70..86).map(move |x| (x, y)))
        .map(|(x, y)| at(x, y))
        .collect();
    assert_eq!(wide, clear, "TextOutW and TextOutA agree");
}

// ---------------------------------------------------------------------
// Placement and the display host's events (TQ22e)
// ---------------------------------------------------------------------

/// `entry_window_place` checks placement itself, then waits in its message
/// loop while this test plays the user through the headless display:
/// resize, move, close, each after the repaint that shows the step
/// before arrived.
#[test]
fn a_user_resizing_moving_and_closing_a_window_reaches_the_program() {
    use tequila_host::{DisplayEvent, SurfaceId};

    let _guard = serial();
    let (outcome, resized, display) = run_hosted(ENTRY_WINDOW_PLACE, "", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        // Waits until the window has been presented `n` times.
        let wait_for = |n: u64| -> Option<(SurfaceId, tequila_display_headless::Surface)> {
            while std::time::Instant::now() < deadline {
                if let Some((id, s)) = display.surfaces().into_iter().next() {
                    if s.presents >= n {
                        return Some((id, s));
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            None
        };
        let (id, _) = wait_for(1).expect("the first paint");
        display.inject(
            id,
            DisplayEvent::Resized {
                width: 300,
                height: 150,
            },
        );
        let (_, resized) = wait_for(2).expect("the repaint after the resize");
        display.inject(id, DisplayEvent::Moved { x: 400, y: 300 });
        wait_for(3).expect("the repaint the move asked for");
        display.inject(id, DisplayEvent::CloseRequested);
        resized
    });
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
    // The repaint after the resize filled the new, larger client area.
    let (w, h, _) = resized.frame.as_ref().expect("a frame");
    assert_eq!((*w, *h), (300, 150));
    assert_eq!(
        resized.pixel(299, 149),
        Some(0xFFC0_C0C0),
        "LTGRAY all the way to the corner"
    );
    assert!(
        display.surfaces().is_empty(),
        "closing destroyed the window and its surface"
    );
}

/// The GUI exhibit, run headless: it paints its window, and closing the
/// window (as a user would, through the display) ends it with exit code 0.
#[test]
fn the_gui_exhibit_paints_and_ends_when_its_window_is_closed() {
    use tequila_host::{DisplayEvent, PointerButton};

    let _guard = serial();
    let (outcome, __seen, _) = run_hosted(ENTRY_GUI_HELLO, "", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if let Some((id, s)) = display.surfaces().into_iter().next() {
                if s.presents > 0 {
                    // Wait for the first guest-painted frame, click once to
                    // request a second frame, then close after it is captured.
                    for event in [
                        DisplayEvent::PointerMoved { x: 400, y: 200 },
                        DisplayEvent::PointerButton {
                            button: PointerButton::Left,
                            pressed: true,
                        },
                        DisplayEvent::PointerButton {
                            button: PointerButton::Left,
                            pressed: false,
                        },
                    ] {
                        display.inject(id, event);
                    }
                    while std::time::Instant::now() < deadline {
                        if let Some(painted) = display.surface(id) {
                            if painted.presents >= 2 {
                                display.inject(id, DisplayEvent::CloseRequested);
                                return Some(painted);
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    return None;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        None
    });
    let shown = __seen.expect("it painted");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(shown.title, "Hello from Tequila");
    // 480x260 overall, less an overlapped window's frame and caption.
    assert_eq!((shown.width, shown.height), (464, 221));
    assert_eq!(shown.pixel(2, 2), Some(0xFF00_78D7), "the banner");
    assert_eq!(shown.pixel(2, 100), Some(0xFFFF_FFFF), "the background");
    assert_eq!(shown.pixel(440, 200), Some(0xFF10_7C10), "the corner box");
}

// ---------------------------------------------------------------------
// Keyboard, mouse, focus and activation (TQ22f)
// ---------------------------------------------------------------------

/// `entry_input` checks activation and focus itself, then this test types,
/// moves, clicks, drags, scrolls and presses Alt+F4 through the headless
/// display, all at once after the window first paints. Input is routed as
/// the program takes it, so the program's own SetCapture decides where the
/// drag goes.
#[test]
fn typing_clicking_dragging_and_alt_f4_reach_the_program() {
    use tequila_host::{DisplayEvent, Key, PointerButton};

    let _guard = serial();
    let (outcome, _, display) = run_hosted(ENTRY_INPUT, "", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let id = loop {
            assert!(std::time::Instant::now() < deadline, "never painted");
            if let Some((id, s)) = display.surfaces().into_iter().next() {
                if s.presents > 0 {
                    break id;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        let key = |key, scancode, pressed, text| DisplayEvent::Key {
            key,
            scancode,
            pressed,
            text,
        };
        let button = |pressed| DisplayEvent::PointerButton {
            button: PointerButton::Left,
            pressed,
        };
        for event in [
            key(Key::Shift, 0x2A, true, None),
            key(Key::Letter('H'), 0x23, true, Some('H')),
            key(Key::Letter('H'), 0x23, false, None),
            key(Key::Shift, 0x2A, false, None),
            key(Key::Letter('I'), 0x17, true, Some('i')),
            key(Key::Letter('I'), 0x17, false, None),
            DisplayEvent::PointerMoved { x: 20, y: 30 },
            DisplayEvent::PointerMoved { x: 110, y: 50 },
            button(true),
            DisplayEvent::PointerMoved { x: 5, y: 5 },
            button(false),
            DisplayEvent::Wheel { delta: 120 },
            key(Key::Alt, 0x38, true, None),
            key(Key::Function(4), 0x3E, true, None),
        ] {
            display.inject(id, event);
        }
    });
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
    assert!(display.surfaces().is_empty(), "Alt+F4 destroyed the window");
}

// ---------------------------------------------------------------------
// Timers and the small USER gaps (TQ23)
// ---------------------------------------------------------------------

#[test]
fn a_guest_using_timers_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_TIMERS, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

#[test]
fn a_guest_asking_about_windows_and_classes_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_WINDOW_QUERY, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "first failed guest check: {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

#[test]
fn a_guest_using_dialog_boxes_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_DIALOG, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// The standard controls (TQ46): the guest's own checks, and what it left
/// showing, pixel by pixel through the headless display.
#[test]
fn a_guest_using_the_standard_controls_passes_its_own_checks() {
    let _guard = serial();
    let (_, s) = run_on_headless(ENTRY_CONTROLS);
    let at = |x, y| s.pixel(x, y).expect("inside the window");
    const WHITE: u32 = 0xFFFF_FFFF;
    const FACE: u32 = 0xFFF0_F0F0; // COLOR_BTNFACE
    const SHADOW: u32 = 0xFFA0_A0A0; // COLOR_BTNSHADOW
    const DARK: u32 = 0xFF69_6969; // COLOR_3DDKSHADOW
    const FRAME: u32 = 0xFF64_6464; // COLOR_WINDOWFRAME
    const BLACK: u32 = 0xFF00_0000;

    assert_eq!(at(230, 145), WHITE, "the window's own background");
    // A static control fills itself with the button-face color.
    assert_eq!(at(100, 20), FACE);
    // A push button: raised, its right and bottom edge dark.
    assert_eq!((at(4, 30), at(63, 49), at(10, 47)), (WHITE, DARK, FACE));
    // The default one has a frame around that.
    assert_eq!((at(70, 30), at(129, 49)), (FRAME, FRAME));
    // A group box: its frame, drawn beside its caption.
    assert_eq!(at(200, 32), SHADOW);
    // A three-state box in its mixed state is filled gray; a checked radio
    // button has a dot, and an unchecked one has none.
    assert_eq!(at(76, 60), SHADOW);
    assert_eq!((at(98, 74), at(10, 74), at(10, 68)), (BLACK, WHITE, SHADOW));
    // An edit control with WS_BORDER has a frame outside its client area.
    assert_eq!((at(120, 100), at(150, 105)), (FRAME, WHITE));
}

#[test]
fn a_selected_file_dialog_populates_the_full_path_and_offsets() {
    let _guard = serial();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: "/tmp/tequila-picker/docs/sample.rtf".to_string(),
        cancel_first: false,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(ENTRY_FILE_DIALOG_SELECTED, &host, None).expect("fixture should map");
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', "/tmp/tequila-picker");
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
}

#[test]
fn save_dialog_adds_default_extension_for_ansi_and_wide_paths() {
    let _guard = serial();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: "/tmp/tequila-picker/docs/new".to_string(),
        cancel_first: false,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(ENTRY_FILE_DIALOG_EXTENSIONS, &host, None).expect("fixture should map");
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', "/tmp/tequila-picker");
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
}

#[test]
fn save_dialog_confirms_the_final_extension_added_path_before_overwriting() {
    let _guard = serial();
    let root = std::env::temp_dir().join(format!("tequila-overwrite-{}", std::process::id()));
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let existing = docs.join("new.rtf");
    std::fs::write(&existing, b"original").unwrap();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: docs.join("new").to_string_lossy().into_owned(),
        cancel_first: false,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 1,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(ENTRY_FILE_DIALOG_OVERWRITE, &host, None).expect("fixture should map");
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &root);
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
    assert_eq!(
        *host.confirmations.lock().unwrap(),
        [existing.clone(), existing.clone()]
    );
    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn save_dialog_preserves_explicit_extension_without_reprompting_the_picker() {
    let _guard = serial();
    let root = std::env::temp_dir().join(format!("tequila-explicit-{}", std::process::id()));
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let existing = docs.join("new.txt");
    std::fs::write(&existing, b"original").unwrap();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: existing.to_string_lossy().into_owned(),
        cancel_first: false,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(ENTRY_FILE_DIALOG_EXPLICIT, &host, None).expect("fixture should map");
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', &root);
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run");
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
    assert!(host.confirmations.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
    std::fs::remove_dir_all(root).unwrap();
}

/// TQ47's exhibit: a registration form filled in through the display the
/// way a person would (typing a name, Tab, the space bar, a click on a radio
/// button, Enter for the default button), then the window the program shows
/// with what it read back from the controls, and its close.
#[test]
fn a_form_of_standard_controls_is_filled_in_with_the_keyboard_and_mouse() {
    use tequila_host::{DisplayEvent, Key, PointerButton};

    let _guard = serial();
    let (outcome, (form, result), _) = run_hosted(ENTRY_GUI_FORM, "", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let wait_for = |title: &str| loop {
            assert!(std::time::Instant::now() < deadline, "never showed {title}");
            let found = display
                .surfaces()
                .into_iter()
                .find(|(_, s)| s.title.starts_with(title) && s.presents > 0);
            if let Some(found) = found {
                break found;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        let (form, shown) = wait_for("Registration");
        let key = |key, scancode, pressed, text| DisplayEvent::Key {
            key,
            scancode,
            pressed,
            text,
        };
        let button = |pressed| DisplayEvent::PointerButton {
            button: PointerButton::Left,
            pressed,
        };
        // The name box has the focus; "Bob".
        for event in [
            key(Key::Shift, 0x2A, true, None),
            key(Key::Letter('B'), 0x30, true, Some('B')),
            key(Key::Letter('B'), 0x30, false, None),
            key(Key::Shift, 0x2A, false, None),
            key(Key::Letter('O'), 0x18, true, Some('o')),
            key(Key::Letter('O'), 0x18, false, None),
            key(Key::Letter('B'), 0x30, true, Some('b')),
            key(Key::Letter('B'), 0x30, false, None),
            // A click on "Pro" in the list: the second row, inside its frame.
            DisplayEvent::PointerMoved { x: 100, y: 59 },
            button(true),
            button(false),
            // A click on the billing drop-down's box, which drops its list.
            DisplayEvent::PointerMoved { x: 100, y: 110 },
            button(true),
            button(false),
        ] {
            display.inject(form, event);
        }
        // The list is a window of its own, with a surface of its own,
        // that appears under the box. A click on its second row chooses it.
        let popup = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the list never dropped"
            );
            let found = display
                .surfaces()
                .into_iter()
                .find(|(id, s)| *id != form && s.visible && s.presents > 0);
            if let Some((id, _)) = found {
                break id;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        for event in [
            DisplayEvent::PointerMoved { x: 20, y: 18 },
            button(true),
            button(false),
        ] {
            display.inject(popup, event);
        }
        // Choosing closes it (its surface goes away, hidden).
        while display.surface(popup).is_some_and(|s| s.visible) {
            assert!(
                std::time::Instant::now() < deadline,
                "the list never closed"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        for event in [
            // Tab to the check box; the space bar checks it.
            key(Key::Tab, 0x0F, true, None),
            key(Key::Tab, 0x0F, false, None),
            key(Key::Space, 0x39, true, Some(' ')),
            key(Key::Space, 0x39, false, None),
            // A click on "Large".
            DisplayEvent::PointerMoved { x: 130, y: 192 },
            button(true),
            button(false),
            // Enter presses the default button, OK.
            key(Key::Enter, 0x1C, true, None),
            key(Key::Enter, 0x1C, false, None),
        ] {
            display.inject(form, event);
        }
        let (result, done) = wait_for("Registered");
        display.inject(result, DisplayEvent::CloseRequested);
        (shown, done)
    });
    assert_eq!(outcome.exit_code, 0, "closing the result window exits 0");
    // What the program read back from the controls: the name typed with the
    // keyboard, the box checked with the space bar, the radio button
    // clicked with the mouse.
    assert_eq!(
        result.title,
        "Registered: Bob, subscribed, Large, Pro, Yearly"
    );
    // 120 by 130 dialog units of client area, at 2 pixels to the unit.
    assert_eq!((form.width, form.height), (240, 260));
}

/// Scroll bars and list boxes (TQ48): the guest's own checks, and what it
/// left showing.
#[test]
fn a_guest_using_scroll_bars_and_list_boxes_passes_its_own_checks() {
    let _guard = serial();
    let (_, s) = run_on_headless(ENTRY_LISTS);
    let at = |x, y| s.pixel(x, y).expect("inside the window");
    const WHITE: u32 = 0xFFFF_FFFF;
    const FACE: u32 = 0xFFF0_F0F0; // COLOR_BTNFACE
    const TRACK: u32 = 0xFFC8_C8C8; // COLOR_SCROLLBAR
    const FRAME: u32 = 0xFF64_6464; // COLOR_WINDOWFRAME
    const HIGHLIGHT: u32 = 0xFF00_78D7;
    const BLACK: u32 = 0xFF00_0000;

    // A horizontal scroll bar 120 wide at (4, 4), its position 20 of 0-99 with
    // a page of 10: arrows 16 wide, the thumb (16 wide) starting 16 pixels
    // into the 88-pixel track.
    assert_eq!(at(28, 12), TRACK, "track before the thumb");
    assert_eq!(at(44, 12), FACE, "the thumb");
    assert_eq!(at(12, 12), BLACK, "the arrow's triangle");
    // A list box: a frame, its second item selected, its own scroll bar.
    assert_eq!(at(4, 30), FRAME);
    assert_eq!((at(100, 37), at(100, 45)), (WHITE, HIGHLIGHT));
    assert_eq!(at(115, 68), TRACK, "the list's scroll bar below its thumb");
    // An extended-selection list scrolled by one, with its fourth item chosen.
    assert_eq!(
        (at(110, 100), at(190, 130), at(190, 118)),
        (FRAME, HIGHLIGHT, WHITE)
    );
}

/// The combo box (TQ49): the guest's own checks, and what it left showing.
#[test]
fn a_guest_using_combo_boxes_passes_its_own_checks() {
    let _guard = serial();
    let (_, s) = run_on_headless(ENTRY_COMBOS);
    let at = |x, y| s.pixel(x, y).expect("inside the window");
    const FACE: u32 = 0xFFF0_F0F0; // COLOR_BTNFACE
    const SHADOW: u32 = 0xFFA0_A0A0; // COLOR_BTNSHADOW
    const FRAME: u32 = 0xFF64_6464; // COLOR_WINDOWFRAME
    const HIGHLIGHT: u32 = 0xFF00_78D7;

    // A drop-down list combo box, 120 wide at (4, 4) and only as tall as its
    // box: a sunken border, and a button at the right.
    assert_eq!((at(4, 4), at(109, 9)), (SHADOW, FACE));
    // A combo box with nothing chosen shows its border and nothing else.
    assert_eq!(at(200, 60), SHADOW);
    // The simple one has its list always showing under its edit control,
    // with the chosen item highlighted.
    assert_eq!((at(4, 170), at(100, 189)), (FRAME, HIGHLIGHT));
}

/// `MessageBox` (TQ50): modal boxes examined and pressed from a timer the
/// box's own message loop dispatches.
#[test]
fn a_guest_using_message_boxes_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_MSGBOX, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// Menus on dialogs, and the dialog keyboard (TQ51): the guest's own checks.
#[test]
fn a_guest_using_dialog_menus_and_keys_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_DIALOG_KEYS, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// A menu on a dialog, used the way a person would: with the guest run in
/// its "host" mode, the modal dialog waits for the display, which opens the
/// File menu with a click and chooses Exit from it with another. That is a
/// `WM_COMMAND` from a real menu, on a dialog, that ends `DialogBox`.
#[test]
fn a_dialog_menu_is_chosen_from_with_the_mouse() {
    use tequila_host::{DisplayEvent, PointerButton};

    let _guard = serial();
    let (outcome, _, _) = run_hosted(
        ENTRY_DIALOG_KEYS,
        "entry_dialog_keys.exe host",
        FINISH_GRACE,
        |display| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let (id, surface) = loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the dialog never showed"
                );
                let found = display
                    .surfaces()
                    .into_iter()
                    .find(|(_, s)| s.title == "Menu dialog" && s.visible && s.presents > 0);
                if let Some(found) = found {
                    break found;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            let button = |pressed| DisplayEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            };
            // The bar is the top 19 pixels of the surface, above the 140-pixel client area.
            assert_eq!((surface.width, surface.height), (240, 140 + 19));
            assert_eq!(surface.pixel(200, 5), Some(0xFFF0_F0F0), "the bar");
            let key = |key, scancode, pressed, text| DisplayEvent::Key {
                key,
                scancode,
                pressed,
                text,
            };
            // Alt+G is the Go button's mnemonic; a click on the radio button "One"
            // (in client coordinates 10..74 by 44..64, under the 19-pixel bar); the
            // Down arrow, which chooses the next radio button in its group; and Alt+L,
            // the check box's mnemonic.
            for event in [
                key(tequila_host::Key::Alt, 0x38, true, None),
                key(tequila_host::Key::Letter('G'), 0x22, true, Some('g')),
                key(tequila_host::Key::Letter('G'), 0x22, false, None),
                key(tequila_host::Key::Alt, 0x38, false, None),
                DisplayEvent::PointerMoved { x: 20, y: 19 + 50 },
                button(true),
                button(false),
                key(tequila_host::Key::Down, 0x150, true, None),
                key(tequila_host::Key::Down, 0x150, false, None),
                key(tequila_host::Key::Alt, 0x38, true, None),
                key(tequila_host::Key::Letter('L'), 0x26, true, Some('l')),
                key(tequila_host::Key::Letter('L'), 0x26, false, None),
                key(tequila_host::Key::Alt, 0x38, false, None),
                // Alt+F: the Fast check box's mnemonic and the menu's &File. The
                // dialog's loop sees the key first, so the control wins and the
                // menu does not open.
                key(tequila_host::Key::Alt, 0x38, true, None),
                key(tequila_host::Key::Letter('F'), 0x21, true, Some('f')),
                key(tequila_host::Key::Letter('F'), 0x21, false, None),
                key(tequila_host::Key::Alt, 0x38, false, None),
            ] {
                display.inject(id, event);
            }
            // Alt+H is only the menu's (&Help): it opens the Help menu, whose first
            // item is selected (blue). Then Escape twice closes it and leaves menu mode.
            for event in [
                key(tequila_host::Key::Alt, 0x38, true, None),
                key(tequila_host::Key::Letter('H'), 0x23, true, Some('h')),
                key(tequila_host::Key::Letter('H'), 0x23, false, None),
                key(tequila_host::Key::Alt, 0x38, false, None),
            ] {
                display.inject(id, event);
            }
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the Help menu never opened"
                );
                let opened = display.surface(id).is_some_and(|s| {
                    (52..132).any(|x| (19..41).any(|y| s.pixel(x, y) == Some(0xFF00_78D7)))
                });
                if opened {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for _ in 0..2 {
                display.inject(id, key(tequila_host::Key::Escape, 0x01, true, None));
                display.inject(id, key(tequila_host::Key::Escape, 0x01, false, None));
            }
            // "File" is the first item; its popup's second row, "Exit", is 22 pixels
            // high under the bar.
            for event in [
                DisplayEvent::PointerMoved { x: 10, y: 8 },
                button(true),
                button(false),
            ] {
                display.inject(id, event);
            }
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the File menu never opened"
                );
                if display
                    .surface(id)
                    .is_some_and(|s| s.pixel(2, 25) == Some(0xFFF0_F0F0))
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for event in [
                DisplayEvent::PointerMoved {
                    x: 30,
                    y: 19 + 22 + 8,
                },
                button(true),
                button(false),
            ] {
                display.inject(id, event);
            }
        },
    );
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// The harness must not hang. `entry_dialog_keys` in its "host" mode waits
/// for the display to choose its menu's Exit, so a user who fails, or who
/// does nothing, leaves it waiting for ever unless the harness steps in.
#[test]
#[should_panic(expected = "the user's script failed")]
fn a_user_script_that_fails_stops_the_program_instead_of_hanging() {
    let _guard = serial();
    run_hosted(
        ENTRY_DIALOG_KEYS,
        "entry_dialog_keys.exe host",
        FINISH_GRACE,
        |display| {
            // Wait until the program is waiting, then fail.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while display
                .surfaces()
                .iter()
                .all(|(_, s)| s.title != "Menu dialog" || !s.visible)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the dialog never showed"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            panic!("the user's script failed");
        },
    );
}

#[test]
#[should_panic(expected = "the program did not finish")]
fn a_program_the_user_never_answers_is_stopped_and_reported() {
    let _guard = serial();
    // The user does nothing at all; the program waits for the menu.
    run_hosted(
        ENTRY_DIALOG_KEYS,
        "entry_dialog_keys.exe host",
        std::time::Duration::from_millis(300),
        |_| (),
    );
}

#[test]
fn a_user_who_does_what_the_program_waits_for_lets_it_finish() {
    let _guard = serial();
    let (outcome, (), _) = run_hosted(ENTRY_GUI_HELLO, "", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            assert!(std::time::Instant::now() < deadline, "it never painted");
            if let Some((id, s)) = display.surfaces().into_iter().next() {
                if s.presents > 0 {
                    display.inject(id, tequila_host::DisplayEvent::CloseRequested);
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    assert_eq!(outcome.exit_code, 0);
}

/// The scroll bars of ordinary windows (TQ52): the guest's own checks.
#[test]
fn a_guest_using_window_scroll_bars_passes_its_own_checks() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(ENTRY_WINBARS, &host);
    let outcome = run_entry_point(&image, &host, &builtin_registry(&host), None).expect("run");
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
}

/// A window's scroll bars used with the mouse (TQ52): the program, run in
/// its "host" mode, answers `WM_VSCROLL` and `WM_HSCROLL` as programs do (it
/// moves the position with `SetScrollInfo` and shows it in its title), and
/// the display clicks an arrow, pages the track and drags a thumb. The
/// surface is the client area and both bars (200 by 120: 184 by 104 and two
/// 16-pixel bars).
#[test]
fn a_windows_scroll_bars_are_used_with_the_mouse() {
    use tequila_host::{DisplayEvent, PointerButton};

    let _guard = serial();
    let (outcome, snapshot, _) = run_hosted(
        ENTRY_WINBARS,
        "entry_winbars.exe host",
        FINISH_GRACE,
        |display| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let wait_title = |title: &str| loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the title never became {title:?}"
                );
                let found = display
                    .surfaces()
                    .into_iter()
                    .find(|(_, s)| s.title == title && s.visible && s.presents > 0);
                if let Some(found) = found {
                    break found;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            let button = |pressed| DisplayEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            };
            let click = |id, x, y| {
                for event in [
                    DisplayEvent::PointerMoved { x, y },
                    button(true),
                    button(false),
                ] {
                    display.inject(id, event);
                }
            };
            let (id, first) = wait_title("v=0 h=0");
            assert_eq!(
                (first.width, first.height),
                (200, 120),
                "the client area and both bars"
            );
            // The vertical bar is the right 16 pixels: arrow at the top and
            // bottom, the track between (16 to 88 down), the thumb at the top.
            click(id, 192, 96); // the down arrow: SB_LINEDOWN
            wait_title("v=1 h=0");
            click(id, 192, 60); // the track below the thumb: SB_PAGEDOWN (a page is 10)
            wait_title("v=11 h=0");
            // Drag the thumb (now at 22 to 38) from 30 down to 70: SB_THUMBTRACK.
            for event in [
                DisplayEvent::PointerMoved { x: 192, y: 30 },
                button(true),
                DisplayEvent::PointerMoved { x: 192, y: 70 },
            ] {
                display.inject(id, event);
            }
            let (_, dragging) = wait_title("v=74 h=0");
            // While it is held, the thumb is where the mouse took it.
            assert_eq!(dragging.pixel(192, 70), Some(0xFFF0_F0F0), "the thumb");
            display.inject(id, button(false));
            // The horizontal bar is the bottom 16 pixels: its right arrow, then its track.
            click(id, 176, 112);
            wait_title("v=74 h=1");
            click(id, 100, 112);
            let (_, done) = wait_title("v=74 h=11");
            display.inject(id, DisplayEvent::CloseRequested);
            done
        },
    );
    assert_eq!(
        outcome.exit_code,
        0,
        "the first failed guest check is at line {}",
        outcome.exit_code.wrapping_sub(1)
    );
    let at = |x, y| snapshot.pixel(x, y).expect("inside the window");
    const WHITE: u32 = 0xFFFF_FFFF;
    const FACE: u32 = 0xFFF0_F0F0;
    const TRACK: u32 = 0xFFC8_C8C8;
    // The window's own client area is untouched (white), the vertical bar's
    // track is gray with the thumb on it at 74 of 99, and the corner where
    // the bars meet is button face.
    assert_eq!(at(50, 50), WHITE);
    assert_eq!((at(192, 40), at(192, 70)), (TRACK, FACE));
    assert_eq!(at(192, 112), FACE, "the corner");
    assert_eq!(
        at(100, 112),
        TRACK,
        "the horizontal bar's track, right of its thumb"
    );
}

#[test]
fn mapped_resources_are_found_and_loaded() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(
        include_bytes!("../../../tests/pe/entry_resources.exe"),
        &host,
    );
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run resources");
    assert_eq!(
        outcome.exit_code, 0,
        "resource fixture failed at line {}",
        outcome.exit_code
    );
}

#[test]
fn menu_resources_and_item_lifecycle() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(include_bytes!("../../../tests/pe/entry_menus.exe"), &host);
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run menus");
    assert_eq!(
        outcome.exit_code, 0,
        "menu fixture failed at line {}",
        outcome.exit_code
    );
}

#[test]
fn attached_menu_draws_and_mouse_selection_sends_a_command() {
    use tequila_host::{DisplayEvent, PointerButton};
    let _guard = serial();
    let (outcome, _, display) = run_hosted(
        include_bytes!("../../../tests/pe/entry_menu_ui.exe"),
        "",
        FINISH_GRACE,
        |display| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let (id, surface) = loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "menu was never painted"
                );
                if let Some((id, s)) = display.surfaces().into_iter().next() {
                    if s.visible && s.pixel(200, 50) == Some(0xffffffff) {
                        break (id, s);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            assert_eq!(surface.pixel(200, 5), Some(0xfff0f0f0));
            let button = |pressed| DisplayEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            };
            for event in [
                DisplayEvent::PointerMoved { x: 10, y: 8 },
                button(true),
                button(false),
            ] {
                display.inject(id, event);
            }
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "popup was never painted"
                );
                if display
                    .surface(id)
                    .is_some_and(|s| s.pixel(2, 25) == Some(0xfff0f0f0))
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            display.inject(
                id,
                DisplayEvent::Key {
                    key: tequila_host::Key::Escape,
                    scancode: 1,
                    pressed: true,
                    text: None,
                },
            );
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "popup was not dismissed"
                );
                if display
                    .surface(id)
                    .is_some_and(|s| s.pixel(2, 25) == Some(0xffffffff))
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            // One Escape closes the popup; the second exits menu mode.
            display.inject(
                id,
                DisplayEvent::Key {
                    key: tequila_host::Key::Escape,
                    scancode: 1,
                    pressed: true,
                    text: None,
                },
            );
            // Host coordinates include the bar; guest client coordinates do not.
            for event in [
                DisplayEvent::PointerMoved { x: 200, y: 50 },
                button(true),
                button(false),
                DisplayEvent::PointerMoved { x: 10, y: 8 },
                button(true),
                button(false),
            ] {
                display.inject(id, event);
            }
            // Disabled row must not dispatch; the enabled row closes the window.
            for event in [
                DisplayEvent::PointerMoved { x: 30, y: 50 },
                button(true),
                button(false),
                DisplayEvent::PointerMoved { x: 30, y: 28 },
                button(true),
                button(false),
            ] {
                display.inject(id, event);
            }
        },
    );
    assert_eq!(
        outcome.exit_code, 0,
        "guest failed at {}",
        outcome.exit_code
    );
    assert!(display.surfaces().is_empty());
}

#[test]
fn tracked_popup_fixture_exercises_selection_and_cancellation() {
    use tequila_host::{DisplayEvent, Key, PointerButton};
    let _guard = serial();
    let (outcome, _, _) = run_hosted(
        include_bytes!("../../../tests/pe/entry_menu_track.exe"),
        "",
        FINISH_GRACE,
        |display| {
            let id = loop {
                if let Some((id, s)) = display.surfaces().into_iter().next() {
                    if s.visible {
                        break id;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            let click = |pressed| DisplayEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            };
            display.inject(id, DisplayEvent::PointerMoved { x: 10, y: 50 });
            display.inject(id, click(true));
            display.inject(id, click(false));
            std::thread::sleep(std::time::Duration::from_millis(10));
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Enter,
                    scancode: 28,
                    pressed: true,
                    text: None,
                },
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Escape,
                    scancode: 1,
                    pressed: true,
                    text: None,
                },
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            display.inject(id, DisplayEvent::PointerMoved { x: 250, y: 150 });
            display.inject(id, click(true));
            display.inject(id, click(false));
        },
    );
    assert_eq!(
        outcome.exit_code, 0,
        "tracked popup failed at {}",
        outcome.exit_code
    );
}

#[test]
fn cascading_menus_support_mouse_keyboard_and_mnemonics() {
    use tequila_host::{DisplayEvent, Key, PointerButton};
    let _guard = serial();
    let (outcome, _, _) = run_hosted(
        include_bytes!("../../../tests/pe/entry_menu_navigation.exe"),
        "",
        FINISH_GRACE,
        |display| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let id = loop {
                assert!(std::time::Instant::now() < deadline, "never painted");
                if let Some((id, s)) = display.surfaces().into_iter().next() {
                    if s.visible && s.pixel(250, 100) == Some(0xffffffff) {
                        break id;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            let click = |pressed| DisplayEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            };
            for event in [
                DisplayEvent::PointerMoved { x: 10, y: 8 },
                click(true),
                click(false),
                DisplayEvent::PointerMoved { x: 30, y: 70 },
            ] {
                display.inject(id, event);
            }
            // Both the parent popup and its child must be visible at once.
            let child_x = 8 * tequila_gdi::GLYPH_WIDTH + 44;
            loop {
                assert!(std::time::Instant::now() < deadline, "no cascade");
                if display.surface(id).is_some_and(|s| {
                    s.pixel((child_x + 2) as u32, 65) == Some(0xfff0f0f0)
                        && s.pixel(2, 25) == Some(0xfff0f0f0)
                }) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for event in [
                DisplayEvent::PointerMoved {
                    x: child_x + 30,
                    y: 70,
                },
                click(true),
                click(false),
            ] {
                display.inject(id, event);
            }
            let key = |key, pressed| DisplayEvent::Key {
                key,
                pressed,
                scancode: 0,
                text: None,
            };
            // Arrow navigation skips the disabled row and separator; Left and
            // Escape retreat without dispatch, then Enter chooses Second.
            for k in [
                Key::Function(10),
                Key::Down,
                Key::Right,
                Key::Left,
                Key::Right,
                Key::Escape,
                Key::Right,
                Key::End,
                Key::Home,
                Key::Down,
                Key::Enter,
            ] {
                display.inject(id, key(k, true));
                display.inject(id, key(k, false));
            }
            display.inject(id, key(Key::Alt, true));
            display.inject(id, key(Key::Letter('h'), true));
            display.inject(id, key(Key::Letter('h'), false));
            display.inject(id, key(Key::Alt, false));
        },
    );
    assert_eq!(outcome.exit_code, 0, "guest failure {}", outcome.exit_code);
}

#[test]
fn accelerator_tables_dispatch_synchronously_and_recheck_callback_changes() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(
        include_bytes!("../../../tests/pe/entry_accelerators.exe"),
        &host,
    );
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run accelerators");
    assert_eq!(
        outcome.exit_code, 0,
        "accelerator fixture failed at line {}",
        outcome.exit_code
    );
}

#[test]
fn exiting_from_accelerator_menu_initialization_stops_the_guest() {
    let _guard = serial();
    let host = LinuxHostMemory::new();
    let image = map(
        include_bytes!("../../../tests/pe/entry_accelerator_exit.exe"),
        &host,
    );
    let registry = builtin_registry(&host);
    let outcome = run_entry_point(&image, &host, &registry, None).expect("run accelerator exit");
    assert_eq!(outcome.exit_code, 77);
}

/// The milestone program (lab/corpus/tqdraw), a small drawing program built
/// with MinGW and nothing of Tequila's, driven the way a person drives it:
/// menus by keyboard, shapes by mouse, an About box, Undo, and New behind a
/// confirmation box.
#[test]
fn the_milestone_drawing_program_is_used_like_a_person_would() {
    use tequila_host::{DisplayEvent, Key, PointerButton};

    let _guard = serial();
    let (outcome, _, _) = run_hosted(TQDRAW, "tqdraw.exe", FINISH_GRACE, |display| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let wait = |what: &str, mut ready: Box<dyn FnMut() -> bool + '_>| {
            while !ready() {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        let find = |title: &str| {
            display
                .surfaces()
                .into_iter()
                .find(|(_, s)| s.title == title && s.visible && s.presents > 0)
        };
        wait(
            "the program's window never showed",
            Box::new(|| find("Tequila Draw").is_some()),
        );
        let (id, surface) = find("Tequila Draw").unwrap();
        // 640x400 canvas and a 20-pixel status line under a 19-pixel menu bar.
        assert_eq!((surface.width, surface.height), (640, 400 + 20 + 19));
        let pixel = |x: u32, y: u32| display.surface(id).and_then(|s| s.pixel(x, 19 + y));
        const WHITE: u32 = 0xFFFF_FFFF;
        const RED: u32 = 0xFFC8_1E1E;
        const BLUE: u32 = 0xFF1E_50C8;
        let settle = |what: &str, mut check: Box<dyn FnMut() -> bool + '_>| {
            wait(what, Box::new(move || check()));
        };
        settle(
            "the canvas was never painted",
            Box::new(|| pixel(300, 200) == Some(WHITE)),
        );

        let key = |key, scancode, text: Option<char>| {
            for pressed in [true, false] {
                display.inject(
                    id,
                    DisplayEvent::Key {
                        key,
                        scancode,
                        pressed,
                        text: if pressed { text } else { None },
                    },
                );
            }
        };
        let letter = |c: char| key(Key::Letter(c), 0x10, Some(c.to_ascii_lowercase()));
        let alt = |c: char| {
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Alt,
                    scancode: 0x38,
                    pressed: true,
                    text: None,
                },
            );
            letter(c);
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Alt,
                    scancode: 0x38,
                    pressed: false,
                    text: None,
                },
            );
        };
        let ctrl = |c: char| {
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Control,
                    scancode: 0x1D,
                    pressed: true,
                    text: None,
                },
            );
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Letter(c),
                    scancode: 0x10,
                    pressed: true,
                    text: None,
                },
            );
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Letter(c),
                    scancode: 0x10,
                    pressed: false,
                    text: None,
                },
            );
            display.inject(
                id,
                DisplayEvent::Key {
                    key: Key::Control,
                    scancode: 0x1D,
                    pressed: false,
                    text: None,
                },
            );
        };
        let button = |pressed| DisplayEvent::PointerButton {
            button: PointerButton::Left,
            pressed,
        };
        let drag = |from: (i32, i32), to: (i32, i32)| {
            display.inject(
                id,
                DisplayEvent::PointerMoved {
                    x: from.0,
                    y: 19 + from.1,
                },
            );
            display.inject(id, button(true));
            display.inject(
                id,
                DisplayEvent::PointerMoved {
                    x: (from.0 + to.0) / 2,
                    y: 19 + (from.1 + to.1) / 2,
                },
            );
            display.inject(
                id,
                DisplayEvent::PointerMoved {
                    x: to.0,
                    y: 19 + to.1,
                },
            );
            display.inject(id, button(false));
        };
        // Tool > Rectangle, Color > Red: a rectangle outline from (100,100) to (200,180).
        alt('T');
        letter('R');
        alt('C');
        letter('R');
        drag((100, 100), (200, 180));
        settle(
            "the rectangle never appeared",
            Box::new(|| pixel(100, 100) == Some(RED)),
        );
        assert_eq!(pixel(150, 100), Some(RED), "its top edge");
        assert_eq!(pixel(199, 140), Some(RED), "its right edge");
        assert_eq!(pixel(150, 140), Some(WHITE), "an outline, not a fill");

        // Tool > Ellipse, Color > Blue: an ellipse in a box (300,100)-(400,180).
        alt('T');
        letter('E');
        alt('C');
        letter('L');
        drag((300, 100), (400, 180));
        settle(
            "the ellipse never appeared",
            Box::new(|| pixel(350, 100) == Some(BLUE)),
        );
        assert_eq!(pixel(300, 140), Some(BLUE), "its left extreme");
        assert_eq!(
            pixel(300, 100),
            Some(WHITE),
            "and not the corner of its box"
        );

        // Undo takes the ellipse back and leaves the rectangle.
        ctrl('Z');
        settle(
            "Undo did nothing",
            Box::new(|| pixel(350, 100) == Some(WHITE)),
        );
        assert_eq!(pixel(100, 100), Some(RED), "the rectangle stays");

        // Help > About opens a dialog of its own; Enter closes it.
        alt('H');
        letter('A');
        wait(
            "the About box never showed",
            Box::new(|| find("About Tequila Draw").is_some()),
        );
        let (about, _) = find("About Tequila Draw").unwrap();
        for pressed in [true, false] {
            display.inject(
                about,
                DisplayEvent::Key {
                    key: Key::Enter,
                    scancode: 0x1C,
                    pressed,
                    text: None,
                },
            );
        }
        wait(
            "the About box never closed",
            Box::new(|| find("About Tequila Draw").is_none()),
        );

        // New asks first; Enter takes the default answer, Yes, and the canvas is blank again.
        ctrl('N');
        wait(
            "the confirmation never showed",
            Box::new(|| {
                display
                    .surfaces()
                    .iter()
                    .any(|(sid, s)| *sid != id && s.visible && s.presents > 0)
            }),
        );
        let (ask, _) = display
            .surfaces()
            .into_iter()
            .find(|(sid, s)| *sid != id && s.visible)
            .unwrap();
        for pressed in [true, false] {
            display.inject(
                ask,
                DisplayEvent::Key {
                    key: Key::Enter,
                    scancode: 0x1C,
                    pressed,
                    text: None,
                },
            );
        }
        settle(
            "New did not clear the canvas",
            Box::new(|| pixel(100, 100) == Some(WHITE)),
        );

        // File > Exit ends the program.
        alt('F');
        letter('X');
    });
    assert_eq!(outcome.exit_code, 0);
}

#[test]
fn file_dialog_filters_reach_the_host_and_return_the_selected_index() {
    let _guard = serial();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: "/tmp/tequila-picker/docs/new".to_string(),
        cancel_first: false,
        validate_filters: true,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(
        include_bytes!("../../../tests/pe/entry_file_dialog_filters.exe"),
        &host,
        None,
    )
    .unwrap();
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', "/tmp/tequila-picker");
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).unwrap();
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
}

#[test]
fn custom_file_dialog_filter_uses_zero_index_and_preserves_the_selected_pattern() {
    let _guard = serial();
    let host = PickerHost {
        inner: LinuxHost::new(),
        selected: "/tmp/tequila-picker/docs/custom.txt".to_string(),
        cancel_first: false,
        validate_filters: false,
        picks: std::sync::atomic::AtomicUsize::new(0),
        overwrite_accept_after: 0,
        confirmations: std::sync::Mutex::new(Vec::new()),
    };
    let image = map_image(ENTRY_FILE_DIALOG_CUSTOM, &host, None).unwrap();
    let mut namespace = tequila_fs::Namespace::new();
    namespace.map_drive('C', "/tmp/tequila-picker");
    let registry = crate::builtin_registry_with_options(
        &host,
        crate::ProcessOptions {
            namespace,
            ..Default::default()
        },
    );
    let outcome = run_entry_point(&image, &host, &registry, None).unwrap();
    assert_eq!(outcome.exit_code, 42, "first failed fixture check");
}
