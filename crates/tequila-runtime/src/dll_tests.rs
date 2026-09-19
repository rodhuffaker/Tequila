//! Application DLL loading, against the MinGW-built graph in `tests/pe/dll`
//! (see its sources for what each DLL does). DllMain of every fixture DLL
//! reports through `Sleep(marker + reason)`, so a test that binds `Sleep`
//! to a recorder sees the exact order of attach, entry and detach calls.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use tequila_host_linux::LinuxHostMemory;
use tequila_observe::FlightRecorder;

use crate::tests::{map, serial};
use crate::{run_image, DirectoryModules, Evidence, ModuleProvider, Registry, RuntimeError};

fn dll_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/pe/dll")
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(dll_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Serves in-memory modules, so tests can hand the loader patched DLLs.
struct Modules(HashMap<String, Vec<u8>>);

impl Modules {
    /// Every DLL in the fixture directory.
    fn fixtures() -> Self {
        let mut map = HashMap::new();
        for entry in std::fs::read_dir(dll_dir()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "dll") {
                let name = path.file_name().unwrap().to_string_lossy().to_lowercase();
                map.insert(name, std::fs::read(&path).unwrap());
            }
        }
        Self(map)
    }

    fn replace(mut self, name: &str, data: Vec<u8>) -> Self {
        self.0.insert(name.to_string(), data);
        self
    }
}

impl ModuleProvider for Modules {
    fn find(&self, dll: &str) -> Option<Vec<u8>> {
        self.0.get(dll).cloned()
    }
}

/// Binds the two system functions the fixtures import: `Sleep(ms)`
/// records its argument into `log`, and `GetTickCount()` returns 7.
fn registry<'a>(log: &'a Mutex<Vec<u32>>) -> Registry<'a> {
    let mut registry = Registry::new();
    registry.register(
        "TEST.SLEEP",
        Evidence::Inferred,
        &["kernel32.dll"],
        "Sleep",
        1,
        move |call| log.lock().unwrap().push(call.u64(0) as u32),
    );
    registry.register(
        "TEST.TICK",
        Evidence::Inferred,
        &["kernel32.dll"],
        "GetTickCount",
        0,
        |call| call.set_return_u64(7),
    );
    registry
}

fn run(
    exe: &str,
    modules: &dyn ModuleProvider,
    log: &Mutex<Vec<u32>>,
    recorder: Option<&FlightRecorder>,
) -> Result<crate::EntryOutcome, RuntimeError> {
    let host = LinuxHostMemory::new();
    let image = map(&read(exe), &host);
    let registry = registry(log);
    run_image(&image, &host, modules, &registry, recorder)
}

fn log_of(log: &Mutex<Vec<u32>>) -> Vec<u32> {
    log.lock().unwrap().clone()
}

#[test]
fn dependencies_initialize_first_and_detach_in_reverse() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    // libmid's DllMain returns FALSE unless libbase is already attached, so
    // a wrong order would fail the load rather than merely reorder a log.
    let outcome = run("app_chain.exe", &Modules::fixtures(), &log, None).expect("run");

    // mid_compute(5) = 5 + 100, plus base_tick() = the tick behavior's 7,
    // reached through libbase's own IAT.
    assert_eq!(outcome.exit_code, 105 + 7);
    assert_eq!(
        log_of(&log),
        [
            0x101, // libbase attach
            0x201, // libmid attach (depends on libbase)
            0x300, // the executable's own Sleep
            0x200, // libmid detach (reverse order)
            0x100, // libbase detach
        ]
    );
}

#[test]
fn a_dependency_discovered_later_still_initializes_first() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    // The executable imports only libmid; libbase is found as libmid's
    // dependency, after libmid, yet must be initialized before it.
    let outcome = run("app_mid.exe", &Modules::fixtures(), &log, None).expect("run");
    assert_eq!(outcome.exit_code, 101);
    assert_eq!(log_of(&log), [0x101, 0x201, 0x200, 0x100]);
}

#[test]
fn module_events_are_ordered_and_imports_are_children_of_their_dllmain() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let recorder = FlightRecorder::new(256);
    run("app_chain.exe", &Modules::fixtures(), &log, Some(&recorder)).expect("run");

    let events = recorder.snapshot();
    let behaviors: Vec<&str> = events.iter().map(|e| e.behavior.as_str()).collect();
    let position = |b: &str, n: usize| -> usize {
        behaviors
            .iter()
            .enumerate()
            .filter(|(_, x)| **x == b)
            .nth(n)
            .unwrap_or_else(|| panic!("no {b} #{n} in {behaviors:?}"))
            .0
    };

    // Loading, then binding, then stack, then init in order, entry, detach.
    assert!(position("MODULE.LOAD", 1) < position("IMPORT.BIND", 0));
    assert!(position("IMPORT.BIND", 0) < position("STACK.CREATE", 0));
    assert!(position("STACK.CREATE", 0) < position("MODULE.INIT", 0));
    assert!(position("MODULE.INIT", 1) < position("ENTRY.CALL", 0));
    assert!(position("ENTRY.RETURN", 0) < position("MODULE.DETACH", 0));

    let inits: Vec<&str> = events
        .iter()
        .filter(|e| e.behavior == "MODULE.INIT")
        .map(|e| e.arguments["module"].as_str().unwrap())
        .collect();
    assert_eq!(inits, ["libbase.dll", "libmid.dll"]);
    let detaches: Vec<&str> = events
        .iter()
        .filter(|e| e.behavior == "MODULE.DETACH")
        .map(|e| e.arguments["module"].as_str().unwrap())
        .collect();
    assert_eq!(detaches, ["libmid.dll", "libbase.dll"]);

    // The Sleep libbase's DllMain made is a child of libbase's MODULE.INIT,
    // and says the call came from libbase.
    let first_init = events.iter().find(|e| e.behavior == "MODULE.INIT").unwrap();
    let sleep = events
        .iter()
        .find(|e| e.behavior == "TEST.SLEEP" && e.arguments["arguments"][0] == "0x101")
        .unwrap();
    assert_eq!(sleep.parent_event_id, Some(first_init.event_id));
    assert_eq!(sleep.arguments["caller_module"], "libbase.dll");
    assert_eq!(sleep.arguments["evidence"], "INFERRED");

    let bind = events.iter().find(|e| e.behavior == "IMPORT.BIND").unwrap();
    assert!(bind.arguments["linked"].as_u64().unwrap() >= 3, "{bind:?}");
    assert_eq!(bind.arguments["unresolved"], serde_json::json!([]));
}

#[test]
fn forwarded_exports_resolve_through_to_their_targets() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let recorder = FlightRecorder::new(256);
    // fwd_add / fwd_value forward to libbase; fwd_sleep forwards to
    // kernel32!Sleep, a system symbol reached through a shared stub.
    let outcome = run("app_fwd.exe", &Modules::fixtures(), &log, Some(&recorder)).expect("run");
    assert_eq!(outcome.exit_code, 101);
    assert_eq!(log_of(&log), [0x101, 0x700, 0x100]);

    // libbase was never imported by the executable: it was loaded because
    // libfwd forwards to it.
    let loaded: Vec<String> = recorder
        .snapshot()
        .iter()
        .filter(|e| e.behavior == "MODULE.LOAD")
        .map(|e| e.arguments["module"].as_str().unwrap().to_string())
        .collect();
    assert!(loaded.contains(&"libfwd.dll".to_string()));
    assert!(loaded.contains(&"libbase.dll".to_string()), "{loaded:?}");
}

#[test]
fn imports_by_ordinal_resolve() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let outcome = run("app_ordinal.exe", &Modules::fixtures(), &log, None).expect("run");
    assert_eq!(outcome.exit_code, 42, "base_add is libbase's ordinal 2");
}

#[test]
fn a_dependency_cycle_loads_and_initializes_each_module_once() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    // libcyca and libcycb import each other. Each DllMain calls into the
    // other and returns FALSE if that fails, so this only passes if every
    // IAT across the cycle was bound before any DllMain ran.
    let outcome = run("app_cycle.exe", &Modules::fixtures(), &log, None).expect("run");
    assert_eq!(outcome.exit_code, 12);
    // Post-order: libcycb finishes first, so it initializes first.
    assert_eq!(log_of(&log), [0x601, 0x501, 0x500, 0x600]);
}

#[test]
fn a_dllmain_that_returns_false_fails_the_load_and_detaches_the_others() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let err = run("app_bad.exe", &Modules::fixtures(), &log, None).expect_err("load fails");
    assert!(
        matches!(&err, RuntimeError::DllInitFailed { dll } if dll == "libbad.dll"),
        "{err}"
    );
    // libbase attached, libbad tried (and failed), libbase was detached.
    // libbad is not detached: it never finished attaching.
    assert_eq!(log_of(&log), [0x101, 0x401, 0x100]);
}

#[test]
fn a_missing_export_in_an_application_dll_is_an_error_naming_it() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let mut exe = read("app_chain.exe");
    replace_bytes(&mut exe, b"mid_compute", b"mid_compxxx");
    let host = LinuxHostMemory::new();
    let image = map(&exe, &host);
    let reg = registry(&log);
    let err = run_image(&image, &host, &Modules::fixtures(), &reg, None).expect_err("refused");
    match err {
        RuntimeError::ImportNotFound {
            importer,
            dll,
            function,
        } => {
            assert_eq!(importer, "exe");
            assert_eq!(dll, "libmid.dll");
            assert_eq!(function, "mid_compxxx");
        }
        other => panic!("unexpected: {other}"),
    }
    assert!(
        log_of(&log).is_empty(),
        "nothing may run when linking fails"
    );
}

#[test]
fn a_dll_no_provider_has_is_a_system_symbol_that_stops_the_guest_when_called() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let mut exe = read("app_chain.exe");
    replace_bytes(&mut exe, b"libmid.dll", b"libzzz.dll");
    let host = LinuxHostMemory::new();
    let image = map(&exe, &host);
    let reg = registry(&log);
    let err = run_image(&image, &host, &Modules::fixtures(), &reg, None).expect_err("stopped");
    assert!(
        matches!(&err, RuntimeError::UnresolvedImportCalled { dll, function }
            if dll == "libzzz.dll" && function == "mid_compute"),
        "{err}"
    );
    // libbase (still found) was attached before the stop and detached
    // after it.
    assert_eq!(log_of(&log), [0x101, 0x100]);
}

#[test]
fn an_executable_offered_as_a_dll_is_refused() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let mut not_a_dll = read("libbase.dll");
    let pe = u32::from_le_bytes(not_a_dll[0x3c..0x40].try_into().unwrap()) as usize;
    let characteristics = pe + 4 + 18;
    let flags = u16::from_le_bytes(not_a_dll[characteristics..][..2].try_into().unwrap());
    not_a_dll[characteristics..][..2].copy_from_slice(&(flags & !0x2000).to_le_bytes());
    let modules = Modules::fixtures().replace("libbase.dll", not_a_dll);
    let err = run("app_chain.exe", &modules, &log, None).expect_err("refused");
    assert!(
        matches!(&err, RuntimeError::InvalidModule { dll, reason }
            if dll == "libbase.dll" && reason.contains("not a DLL")),
        "{err}"
    );
}

#[test]
fn a_dll_with_tls_is_refused() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let mut with_tls = read("libbase.dll");
    let pe = u32::from_le_bytes(with_tls[0x3c..0x40].try_into().unwrap()) as usize;
    let tls_dir = pe + 24 + 112 + 9 * 8;
    with_tls[tls_dir..tls_dir + 4].copy_from_slice(&0x1000u32.to_le_bytes());
    with_tls[tls_dir + 4..tls_dir + 8].copy_from_slice(&0x28u32.to_le_bytes());
    let modules = Modules::fixtures().replace("libbase.dll", with_tls);
    let err = run("app_chain.exe", &modules, &log, None).expect_err("refused");
    assert!(
        matches!(&err, RuntimeError::InvalidModule { reason, .. } if reason.contains("TLS")),
        "{err}"
    );
}

#[test]
fn directory_modules_match_names_case_insensitively_with_or_without_extension() {
    let dir = std::env::temp_dir().join(format!("tequila-modules-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("LibBase.DLL"), read("libbase.dll")).unwrap();
    std::fs::write(dir.join("readme.txt"), b"not a module").unwrap();

    let modules = DirectoryModules::new(&dir);
    for name in ["libbase.dll", "LIBBASE.DLL", "libbase"] {
        assert!(modules.find(name).is_some(), "{name}");
    }
    assert!(modules.find("libmid.dll").is_none());
    assert!(modules.find("readme").is_none(), "only .dll is implied");
    assert!(DirectoryModules::new(dir.join("missing"))
        .find("libbase.dll")
        .is_none());
}

#[test]
fn directory_modules_run_a_real_process_from_files() {
    let _guard = serial();
    let log = Mutex::new(Vec::new());
    let outcome = run(
        "app_chain.exe",
        &DirectoryModules::new(dll_dir()),
        &log,
        None,
    )
    .expect("run");
    assert_eq!(outcome.exit_code, 112);
}

fn replace_bytes(data: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let at = data
        .windows(from.len())
        .position(|w| w == from)
        .unwrap_or_else(|| panic!("{:?} not found", String::from_utf8_lossy(from)));
    data[at..at + to.len()].copy_from_slice(to);
}
