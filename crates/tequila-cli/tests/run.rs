//! End-to-end qualification of `tequila run`: the real binary, run as a
//! separate process against executables built by MinGW-w64 (`tests/pe`).
//!
//! Each run is a fresh process, so every run maps into a clean address
//! space, as a user's would, and a guest that crashes the process shows up
//! as a signal here rather than taking the test harness down with it.

use std::path::PathBuf;
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/pe")
        .join(name)
}

fn tequila(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tequila"))
        .args(args)
        .output()
        .expect("spawn tequila")
}

fn run_path(path: &std::path::Path, extra: &[&str]) -> Output {
    let mut args: Vec<&str> = vec!["run"];
    args.extend_from_slice(extra);
    args.push(path.to_str().unwrap());
    tequila(&args)
}

/// `tequila run <path> -- <guest_args>...`: everything after `--` is the
/// guest's own command line, not a flag of `tequila run` itself.
fn run_with_args(path: &std::path::Path, guest_args: &[&str]) -> Output {
    let mut args: Vec<&str> = vec!["run", path.to_str().unwrap(), "--"];
    args.extend_from_slice(guest_args);
    tequila(&args)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The exit code, failing the test if the process died from a signal (a
/// crash) instead of exiting.
fn exit_code(output: &Output) -> i32 {
    output.status.code().unwrap_or_else(|| {
        panic!(
            "tequila was killed by a signal: {:?}\n{}",
            output.status,
            stderr(output)
        )
    })
}

/// `(fixture, expected exit code)`: the guest's result, truncated to 8 bits
/// as Linux does.
const QUALIFICATION_SET: &[(&str, i32)] = &[
    ("entry_const.exe", 0xC0DE_C0DEu32 as i32 & 0xff), // returns 0xC0DEC0DE
    ("entry_reloc.exe", 10 + 20 + 30 + 2),             // depends on absolute addresses
    ("entry_stack.exe", 20_100 & 0xff),                // recursion + 32 KiB of stack
    ("entry_imports.exe", 3),                          // ExitProcess(3), then would return 0
    ("entry_exit.exe", 42),                            // ExitProcess(42) from deep frames
    ("entry_thread_exit.exe", 23), // ExitProcess from a secondary thread; main blocked forever
    ("entry_thread_sleeper.exe", 9), // a ten-minute sleeper is stopped when main returns
];

#[test]
fn each_fixture_exits_with_its_expected_code_and_says_nothing() {
    for &(name, expected) in QUALIFICATION_SET {
        let output = run_path(&fixture(name), &[]);
        assert_eq!(exit_code(&output), expected, "{name}\n{}", stderr(&output));
        assert!(output.stdout.is_empty(), "{name} wrote to stdout");
        assert!(
            output.stderr.is_empty(),
            "{name} wrote to stderr: {}",
            stderr(&output)
        );
    }
}

/// Campaign 1 asks for repeatable results across a clean-run set: the same
/// answer every time, from fresh processes.
#[test]
fn results_are_identical_across_many_clean_runs() {
    for &(name, expected) in QUALIFICATION_SET {
        for run in 0..25 {
            let output = run_path(&fixture(name), &[]);
            assert_eq!(exit_code(&output), expected, "{name}, run {run}");
        }
    }
}

#[test]
fn trace_is_valid_json_lines_naming_the_call_before_the_return() {
    let output = run_path(&fixture("entry_exit.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 42);

    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("bad JSON line {line:?}: {e}"))
        })
        .collect();
    let behaviors: Vec<&str> = events
        .iter()
        .map(|e| e["behavior"].as_str().unwrap())
        .collect();

    let position = |name: &str| {
        behaviors
            .iter()
            .position(|b| *b == name)
            .unwrap_or_else(|| panic!("no {name} in {behaviors:?}"))
    };
    assert!(position("IMAGE.MAP") < position("IMPORT.BIND"));
    assert!(position("IMPORT.BIND") < position("ENTRY.CALL"));
    assert!(position("ENTRY.CALL") < position("PROCESS.EXIT"));
    assert!(position("PROCESS.EXIT") < position("ENTRY.RETURN"));
    let exit = &events[position("PROCESS.EXIT")];
    assert_eq!(exit["arguments"]["symbol"], "kernel32.dll!ExitProcess");
}

// ---------------------------------------------------------------------
// Failing safely and diagnostically
// ---------------------------------------------------------------------

#[test]
fn a_missing_file_is_reported_not_run() {
    let output = tequila(&["run", "/nonexistent/definitely-not-here.exe"]);
    assert_eq!(exit_code(&output), 127);
    assert!(
        stderr(&output).contains("cannot read"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_unimplemented_import_stops_the_guest_and_names_it() {
    let output = run_path(&fixture("entry_unimplemented.exe"), &[]);
    assert_eq!(exit_code(&output), 126);
    assert!(
        stderr(&output).contains("user32.dll!FlashWindow"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn usage_errors_print_usage() {
    for args in [
        &["run"][..],
        &["run", "--bogus", "x"],
        &["run", "a", "b"],
        &["frobnicate"],
    ] {
        let output = tequila(args);
        assert_ne!(exit_code(&output), 0, "{args:?}");
        assert!(
            stderr(&output).contains("usage"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

fn scratch(name: &str, contents: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tequila-cli-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn files_that_are_not_pe_images_are_refused_with_a_diagnostic() {
    let cases: &[(&str, Vec<u8>)] = &[
        ("empty.exe", vec![]),
        ("text.exe", b"#!/bin/sh\necho hello\n".to_vec()),
        ("mz-only.exe", b"MZ".to_vec()),
        ("zeros.exe", vec![0u8; 4096]),
        (
            "noise.exe",
            (0..4096u32)
                .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
                .collect(),
        ),
    ];
    for (name, contents) in cases {
        let output = run_path(&scratch(name, contents), &[]);
        assert_eq!(exit_code(&output), 126, "{name}");
        assert!(
            stderr(&output).contains("failed to map"),
            "{name}: {}",
            stderr(&output)
        );
    }
}

/// An executable cut off at any point must either be refused with a
/// diagnostic or, if enough of it survives to be complete (a fixture's code
/// is a few dozen bytes, so cutting off only its tail loses nothing that
/// runs), give its correct result. It must never crash: running
/// zero-filled pages where the code should be would be a crash, not a
/// diagnostic.
#[test]
fn truncated_executables_are_refused_or_still_correct_never_a_crash() {
    for (name, complete_result) in [
        ("entry_const.exe", 0xC0DE_C0DEu32 as i32 & 0xff),
        ("entry_stack.exe", 20_100 & 0xff),
        ("entry_exit.exe", 42),
        ("entry_unimplemented.exe", 126), // stopped at an unimplemented import
    ] {
        let full = std::fs::read(fixture(name)).unwrap();
        let (mut refused, mut ran) = (0, 0);
        for len in (0..full.len()).step_by(16) {
            let output = run_path(&scratch(&format!("trunc-{len}-{name}"), &full[..len]), &[]);
            let code = exit_code(&output); // fails the test on a signal
            if code == 126 && stderr(&output).contains("failed to map") {
                refused += 1;
            } else {
                assert_eq!(
                    code,
                    complete_result,
                    "{name} truncated to {len} bytes: {}",
                    stderr(&output)
                );
                ran += 1;
            }
        }
        assert!(refused > 0, "{name}: no truncation was refused");
        assert!(ran > 0, "{name}: no truncation was complete enough to run");
    }
}

// ---------------------------------------------------------------------
// Application DLLs beside the executable
// ---------------------------------------------------------------------

fn dll_fixture(name: &str) -> PathBuf {
    fixture("dll").join(name)
}

/// A fresh directory holding copies of the named `tests/pe/dll` files
/// (each optionally renamed on the way in).
fn install(files: &[(&str, &str)]) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tequila-install-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for (from, to) in files {
        std::fs::copy(dll_fixture(from), dir.join(to)).unwrap();
    }
    dir
}

#[test]
fn an_executable_uses_the_dlls_installed_beside_it() {
    // app_pure exits with pure_add(40, 2), computed by libpure.dll.
    for _ in 0..10 {
        let output = run_path(&dll_fixture("app_pure.exe"), &[]);
        assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
        assert!(output.stderr.is_empty(), "{}", stderr(&output));
    }
}

#[test]
fn dll_file_names_match_case_insensitively() {
    let dir = install(&[
        ("app_pure.exe", "app_pure.exe"),
        ("libpure.dll", "LIBPURE.DLL"),
    ]);
    let output = run_path(&dir.join("app_pure.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn a_missing_dll_stops_the_guest_at_its_first_call_and_names_it() {
    // No libpure.dll beside the executable: it is treated as a system
    // symbol nothing implements.
    let dir = install(&[("app_pure.exe", "app_pure.exe")]);
    let output = run_path(&dir.join("app_pure.exe"), &[]);
    assert_eq!(exit_code(&output), 126);
    assert!(
        stderr(&output).contains("libpure.dll!pure_add"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_damaged_dll_is_refused_with_a_diagnostic_not_a_crash() {
    let dir = install(&[("app_pure.exe", "app_pure.exe")]);
    let dll = std::fs::read(dll_fixture("libpure.dll")).unwrap();
    // Cut the DLL off at every 32-byte boundary: each is refused or, if
    // the truncation only lost padding, still runs correctly.
    for len in (0..dll.len()).step_by(32) {
        std::fs::write(dir.join("libpure.dll"), &dll[..len]).unwrap();
        let output = run_path(&dir.join("app_pure.exe"), &[]);
        let code = exit_code(&output); // fails on a signal
        assert!(
            code == 42 || (code == 126 && !stderr(&output).is_empty()),
            "libpure.dll cut to {len} bytes: exit {code}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn trace_shows_module_load_and_init_before_the_entry_call() {
    let output = run_path(&dll_fixture("app_pure.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 42);
    let text = stderr(&output);
    let behaviors: Vec<String> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["behavior"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let at = |name: &str| behaviors.iter().position(|b| b == name).unwrap();
    assert!(at("MODULE.LOAD") < at("MODULE.INIT"));
    assert!(at("MODULE.INIT") < at("ENTRY.CALL"));
    assert!(at("PROCESS.EXIT") < at("MODULE.DETACH"));
}

// ---------------------------------------------------------------------
// LoadLibrary of an application DLL nothing imports, at run time (TQ68)
// ---------------------------------------------------------------------

/// `app_dynamic`'s import table names no DLL of its own: `libplug.dll` is
/// found, mapped, bound and attached entirely through its own
/// `LoadLibraryA`/`GetProcAddress` calls.
#[test]
fn an_executable_loads_a_dll_nothing_imports_at_run_time() {
    let output = run_path(&dll_fixture("app_dynamic.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    assert!(output.stderr.is_empty(), "{}", stderr(&output));
}

#[test]
fn a_dynamically_loaded_dll_is_missing_from_the_install_directory() {
    let dir = install(&[("app_dynamic.exe", "app_dynamic.exe")]);
    let output = run_path(&dir.join("app_dynamic.exe"), &[]);
    // libplug.dll is not there: LoadLibraryA fails and the guest exits 1.
    assert_eq!(exit_code(&output), 1, "{}", stderr(&output));
}

#[test]
fn the_dynamically_loaded_dll_attaches_with_a_null_reserved_before_the_entry_call() {
    let output = run_path(&dll_fixture("app_dynamic.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let at = |name: &str| events.iter().position(|e| e["behavior"] == name).unwrap();
    // Unlike a statically-loaded DLL (attached before the entry point ever
    // runs), this one is mapped and attached from inside the entry point's
    // own LoadLibraryA call, so it comes after ENTRY.CALL, not before it.
    assert!(at("ENTRY.CALL") < at("MODULE.LOAD"));
    assert!(at("MODULE.LOAD") < at("MODULE.INIT"));
    let module_load = events
        .iter()
        .find(|e| e["behavior"] == "MODULE.LOAD")
        .unwrap();
    assert_eq!(module_load["arguments"]["module"], "libplug.dll");
}

/// `entry_memory` exits with a bitmask of failed self-checks. The shell
/// exit status keeps only 8 bits, so a failure in a high bit would look
/// like success there; the untruncated value is the argument the trace
/// records for `ExitProcess`.
#[test]
fn a_guest_exercising_memory_and_heaps_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_memory.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let exit_event = stderr(&output)
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|e| e["behavior"] == "PROCESS.EXIT")
        .expect("a PROCESS.EXIT event");
    assert_eq!(
        exit_event["arguments"]["arguments"][0], "0x0",
        "{exit_event}"
    );
}

/// Like `entry_memory`, `entry_handles` exits with a bitmask of failed
/// self-checks with bits well above 8, so the untruncated value is read
/// from the trace.
#[test]
fn a_guest_exercising_the_handle_model_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_handles.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let exit = events
        .iter()
        .find(|e| e["behavior"] == "PROCESS.EXIT")
        .expect("PROCESS.EXIT");
    assert_eq!(exit["arguments"]["arguments"][0], "0x0", "{exit}");
    // The handle layer's own events are in the trace.
    for behavior in [
        "HANDLE.TABLE.INSERT",
        "HANDLE.TABLE.CLOSE",
        "OBJECT.CREATE",
        "OBJECT.DESTROY",
    ] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior}"
        );
    }
}

// ---------------------------------------------------------------------
// Files and the standard streams
// ---------------------------------------------------------------------

/// A drive directory holding `data/Input.TXT` and a copy of `entry_files.exe`.
fn files_install(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tequila-cli-files-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/Input.TXT"), b"Hello, Tequila!\n").unwrap();
    std::fs::copy(fixture("entry_files.exe"), dir.join("entry_files.exe")).unwrap();
    dir
}

#[test]
fn a_guest_writes_to_the_real_stdout_and_files_under_a_mapped_drive() {
    let dir = files_install("drive");
    let output = tequila(&[
        "run",
        "--drive",
        &format!("c={}", dir.display()),
        dir.join("entry_files.exe").to_str().unwrap(),
    ]);
    assert_eq!(exit_code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "hello from the guest\n"
    );
    assert!(
        output.stderr.is_empty(),
        "the guest reported failed checks: {}",
        stderr(&output)
    );
    assert_eq!(std::fs::read(dir.join("data/app.txt")).unwrap(), b"start+X");
}

#[test]
fn without_a_drive_option_c_is_the_executables_own_directory() {
    let dir = files_install("default");
    let output = run_path(&dir.join("entry_files.exe"), &[]);
    assert_eq!(exit_code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(std::fs::read(dir.join("data/dup.txt")).unwrap(), b"1234");
}

#[test]
fn with_another_drive_mapped_c_does_not_exist() {
    // Naming only D: leaves C: unmapped, so the guest's first open fails and
    // it reports check 0 (exit 1) rather than finding the data.
    let dir = files_install("nodrive");
    let output = tequila(&[
        "run",
        "--drive",
        &format!("D={}", dir.display()),
        dir.join("entry_files.exe").to_str().unwrap(),
    ]);
    assert_eq!(exit_code(&output), 1);
    assert!(
        stderr(&output).contains("check 00 failed"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_bad_drive_option_is_a_usage_error() {
    for spec in ["", "C", "C=", "=/tmp", "CD=/tmp", "1=/tmp"] {
        let output = tequila(&["run", "--drive", spec, "x.exe"]);
        assert_eq!(exit_code(&output), 2, "{spec:?}");
        assert!(
            stderr(&output).contains("--drive"),
            "{spec:?}: {}",
            stderr(&output)
        );
    }
}

/// The observation probes (lab/probes) are built on demand, not committed.
/// When they have been built they must run to completion under Tequila and
/// print well-formed `key=0xvalue` lines.
#[test]
fn observation_probes_run_to_completion_when_built() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lab/probes/bin");
    let mut ran = 0;
    for probe in ["observe_handles.exe", "observe_memory.exe"] {
        let path = dir.join(probe);
        if !path.exists() {
            eprintln!("skipping {probe}: run tools/build-lab-probes.sh to build it");
            continue;
        }
        let output = run_path(&path, &[]);
        assert_eq!(exit_code(&output), 0, "{probe}: {}", stderr(&output));
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.len() > 30,
            "{probe} printed only {} lines",
            lines.len()
        );
        for line in &lines {
            let (key, value) = line
                .split_once("=0x")
                .unwrap_or_else(|| panic!("{probe}: bad line {line:?}"));
            assert!(
                !key.is_empty() && value.chars().all(|c| c.is_ascii_hexdigit()),
                "{probe}: {line:?}"
            );
        }
        ran += 1;
    }
    let _ = ran;
}

// ---------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------

/// The big threads guest, several times over: each run is a fresh process
/// with its own threads under real contention, so a race that shows one run
/// in a dozen still shows here.
#[test]
fn the_threads_guest_passes_in_repeated_fresh_processes() {
    for run in 0..6 {
        let output = run_path(&fixture("entry_threads.exe"), &[]);
        assert_eq!(exit_code(&output), 0, "run {run}: {}", stderr(&output));
        assert!(output.stderr.is_empty(), "run {run}: {}", stderr(&output));
    }
}

/// Critical sections (TQ69): recursive ownership, another thread seeing one
/// held or free, and a genuinely contended `EnterCriticalSection` blocking
/// until the owner leaves. Repeated for the same reason as the threads guest
/// above: real contention across fresh processes catches an intermittent race.
#[test]
fn a_guest_using_critical_sections_reports_no_failed_checks() {
    for run in 0..6 {
        let output = run_path(&fixture("entry_critsec.exe"), &[]);
        assert_eq!(exit_code(&output), 0, "run {run}: {}", stderr(&output));
        assert!(output.stderr.is_empty(), "run {run}: {}", stderr(&output));
    }
}

/// `_onexit`, `_cexit` and `signal` (found while bringing up a normally
/// linked C++ program's CRT startup): the `_onexit` chain runs in reverse of
/// registration when `_cexit` runs it, exactly once, and `signal` is
/// accepted and remembered without ever being invoked.
#[test]
fn a_guest_using_onexit_cexit_and_signal_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_crt_exit.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

/// `__initenv`, `_fmode` and `_commode` (TQ71): `msvcrt.dll` exports these as
/// plain variables, not functions, so an import of one is bound to a data
/// address directly, never a stub; a program reading and writing through one
/// sees a real, working memory cell rather than crashing on a stub's own
/// machine code.
#[test]
fn a_guest_using_imported_data_symbols_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_crt_data.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

/// `__iob_func`, the classic pre-UCRT accessor for the standard streams
/// (found the same way as `_onexit` and kin): the caller computes each
/// stream's address itself from the base this returns, using the real
/// `struct _iobuf` layout, and `fwrite` through it reaches the real host
/// stdout and stderr.
#[test]
fn a_guest_using_the_classic_iob_func_writes_to_real_stdout_and_stderr() {
    let output = run_path(&fixture("entry_crt_iob.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "out\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
}

/// `fputc`, `fputs`, `vfprintf`, `_lock`/`_unlock` and `_errno` (TQ73):
/// found in that order continuing to bring up the same normally linked
/// MinGW C++ program.
#[test]
fn a_guest_using_more_crt_stream_and_lock_functions_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_crt_stream.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "abc\n7-x\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "e9\n");
}

/// A C++ `throw` in a normally linked MinGW program reaches its `catch`,
/// running the destructor of the object in between (TQ74): `RtlUnwindEx`
/// must resume the target frame from the context the personality routine
/// left, which is where GCC puts the landing pad's selector.
#[test]
fn a_cpp_exception_is_caught_after_running_destructors() {
    let output = run_path(&fixture("cxx_throw.exe"), &[]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "dtor\ncaught 42\ndone\n"
    );
}

/// A thread that never calls into Tequila cannot be stopped. The process
/// must still end with the main thread's value, without a crash from
/// unmapping what that thread is executing.
#[test]
fn an_uninterruptible_thread_does_not_crash_the_process_at_exit() {
    let output = run_path(&fixture("entry_thread_spinner.exe"), &[]);
    assert_eq!(exit_code(&output), 5, "{}", stderr(&output));
}

#[test]
fn a_thread_trace_names_each_thread_and_what_created_it() {
    let output = run_path(&fixture("entry_thread_exit.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 23);
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let create = events
        .iter()
        .find(|e| e["behavior"] == "THREAD.CREATE")
        .expect("THREAD.CREATE");
    let start = events
        .iter()
        .find(|e| e["behavior"] == "THREAD.START")
        .expect("THREAD.START");
    assert_eq!(
        start["parent_event_id"], create["event_id"],
        "the start is caused by the create"
    );
    assert_ne!(start["thread"], create["thread"], "on another thread");
    let exit = events
        .iter()
        .find(|e| e["behavior"] == "PROCESS.EXIT")
        .unwrap();
    assert_eq!(
        exit["thread"], start["thread"],
        "ExitProcess was called on the secondary thread"
    );
}

// ---------------------------------------------------------------------
// A useful console application (TQ18): `cat`, taking its own argv
// ---------------------------------------------------------------------

/// A drive directory (the default `C:`, since it holds `entry_cat.exe`
/// itself) with a couple of text files beside it.
fn cat_install(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tequila-cli-cat-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(fixture("entry_cat.exe"), dir.join("entry_cat.exe")).unwrap();
    std::fs::write(dir.join("a.txt"), b"hello ").unwrap();
    std::fs::write(dir.join("b.txt"), b"world\n").unwrap();
    dir
}

#[test]
fn cat_concatenates_named_files_to_real_stdout() {
    let dir = cat_install("basic");
    let output = run_with_args(&dir.join("entry_cat.exe"), &["a.txt", "b.txt"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello world\n");
    assert!(output.stderr.is_empty(), "{}", stderr(&output));
}

#[test]
fn cat_reports_a_missing_file_by_name_and_keeps_going() {
    let dir = cat_install("missing");
    let output = run_with_args(&dir.join("entry_cat.exe"), &["a.txt", "nope.txt", "b.txt"]);
    assert_eq!(
        exit_code(&output),
        1,
        "one of three names could not be opened"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "hello world\n",
        "the other two were still concatenated"
    );
    assert!(
        stderr(&output).contains("cannot open nope.txt"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn cat_with_no_arguments_prints_usage_and_exits_1() {
    let dir = cat_install("noargs");
    let output = run_path(&dir.join("entry_cat.exe"), &[]);
    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty());
    assert!(stderr(&output).contains("usage"), "{}", stderr(&output));
}

/// The command line `tequila run` builds is quoted so a name containing a
/// space survives the guest's own (simplified) tokenizing; see
/// `build_command_line` in `src/run.rs` and `entry_cat.c`.
#[test]
fn cat_handles_an_argument_containing_a_space() {
    let dir = cat_install("quoted");
    std::fs::write(dir.join("name with space.txt"), b"spaced").unwrap();
    let output = run_with_args(&dir.join("entry_cat.exe"), &["name with space.txt"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "spaced");
}

#[test]
fn the_guests_command_line_is_traced_as_a_documented_kernel32_call() {
    let dir = cat_install("trace");
    let output = tequila(&[
        "run",
        "--trace",
        dir.join("entry_cat.exe").to_str().unwrap(),
        "--",
        "a.txt",
    ]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let call = events
        .iter()
        .find(|e| e["behavior"] == "PROCESS.COMMAND_LINE.GET")
        .expect("PROCESS.COMMAND_LINE.GET");
    assert_eq!(call["arguments"]["symbol"], "kernel32.dll!GetCommandLineA");
    assert_eq!(call["arguments"]["evidence"], "DOCUMENTED");
}

// ---------------------------------------------------------------------
// The registry (Phase 9 / TQ19)
// ---------------------------------------------------------------------

/// Like `entry_memory`/`entry_handles`, `entry_registry` exits with 0 if
/// every check held, else 1 + the first that did not, and names it on
/// stderr.
#[test]
fn a_guest_exercising_the_registry_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_registry.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for behavior in [
        "REGISTRY.KEY.OPEN",
        "REGISTRY.KEY.CREATE",
        "REGISTRY.KEY.CLOSE",
        "REGISTRY.KEY.DELETE",
        "REGISTRY.VALUE.GET",
        "REGISTRY.VALUE.SET",
        "REGISTRY.VALUE.DELETE",
    ] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }
    let create = events
        .iter()
        .find(|e| e["behavior"] == "REGISTRY.KEY.CREATE")
        .expect("REGISTRY.KEY.CREATE");
    assert_eq!(
        create["arguments"]["symbol"],
        "advapi32.dll!RegCreateKeyExA"
    );
}

// ---------------------------------------------------------------------
// Environment variables (Phase 9 / TQ20)
// ---------------------------------------------------------------------

/// `entry_environment` self-checks like `entry_registry`; its last check
/// passes only if `PRESET`, when set, is exactly "from env", so a wrong
/// value proves `--env` really reached the guest.
#[test]
fn env_options_become_the_guests_starting_environment() {
    let path = fixture("entry_environment.exe");
    let output = run_path(&path, &["--trace", "--env", "PRESET=from env"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for behavior in [
        "ENVIRONMENT.GET",
        "ENVIRONMENT.SET",
        "ENVIRONMENT.STRINGS.GET",
        "ENVIRONMENT.STRINGS.FREE",
        "ENVIRONMENT.EXPAND",
    ] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }

    let output = run_path(&path, &["--env", "PRESET=wrong"]);
    assert_eq!(exit_code(&output), 19, "{}", stderr(&output));
}

#[test]
fn a_bad_env_option_is_a_usage_error() {
    for spec in ["NOEQUALS", "=value"] {
        let output = tequila(&["run", "--env", spec, "x.exe"]);
        assert_ne!(exit_code(&output), 0, "{spec}");
        assert!(
            stderr(&output).contains("--env"),
            "{spec}: {}",
            stderr(&output)
        );
    }
}

// ---------------------------------------------------------------------
// Windows and messages (Phase 10 / TQ21)
// ---------------------------------------------------------------------

/// `entry_window` self-checks like `entry_registry`. Its window procedure
/// calls back into user32 (`DefWindowProcA`, `SetWindowLongPtrA`), and those
/// calls must be traced as children of the call that sent the message.
#[test]
fn a_guest_using_windows_and_messages_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_window.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for behavior in [
        "WINDOW.CLASS.REGISTER",
        "WINDOW.CREATE",
        "WINDOW.DESTROY",
        "WINDOW.PROC.DEFAULT",
        "MESSAGE.SEND",
        "MESSAGE.POST",
        "MESSAGE.GET",
        "MESSAGE.DISPATCH",
        "MESSAGE.QUIT",
    ] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }
    let create = events
        .iter()
        .find(|e| e["behavior"] == "WINDOW.CREATE")
        .expect("WINDOW.CREATE");
    assert_eq!(create["arguments"]["symbol"], "user32.dll!CreateWindowExA");
    let nested = events
        .iter()
        .find(|e| e["behavior"] == "WINDOW.PROC.DEFAULT")
        .expect("WINDOW.PROC.DEFAULT");
    assert_eq!(
        nested["parent_event_id"], create["event_id"],
        "DefWindowProcA, called from the window procedure during creation, is a child of CreateWindowExA"
    );
    assert!(events
        .iter()
        .any(|event| event["behavior"] == "WINDOW.CREATE.FAILURE"
            && event["arguments"]["class"] == "TqMain"
            && event["result"]["reason"] == "window procedure refused creation"));
}

/// Messages between threads (TQ22a). A message sent across threads is run
/// on the receiving thread, and the trace records that as a
/// `MESSAGE.RECEIVE` naming the sender.
#[test]
fn a_guest_sending_messages_between_threads_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_window_threads.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let receive = events
        .iter()
        .find(|e| e["behavior"] == "MESSAGE.RECEIVE")
        .expect("MESSAGE.RECEIVE");
    assert_ne!(
        receive["arguments"]["from_thread"], receive["thread"],
        "run on a different thread from the one that sent it"
    );
    for behavior in ["MESSAGE.WAIT", "MESSAGE.REPLY", "WINDOW.THREAD_CLEANUP"] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }
}

// ---------------------------------------------------------------------
// Painting (TQ22b/c), on the default headless display
// ---------------------------------------------------------------------

/// `entry_paint` self-checks, and the trace records every frame presented
/// with its hash. The last frame's hash is pinned: it is exactly what the
/// window shows (see the pixel-by-pixel test in tequila-runtime), so any
/// change to it is a change in rendering.
#[test]
fn a_painting_guest_presents_the_same_frame_every_time() {
    let output = run_path(&fixture("entry_paint.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let presents: Vec<&serde_json::Value> = events
        .iter()
        .filter(|e| e["behavior"] == "DISPLAY.PRESENT" && e["arguments"]["width"] == 200)
        .collect();
    assert_eq!(presents.len(), 3, "parent paint, child paint, GetDC");
    assert_eq!(presents[2]["result"]["hash"], "ea5231ca5a5dac24");
    for behavior in [
        "PAINT.BEGIN",
        "PAINT.END",
        "GDI.FILL",
        "DC.GET",
        "DISPLAY.SURFACE.CREATE",
    ] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }
}

// ---------------------------------------------------------------------
// Choosing a display (TQ22e)
// ---------------------------------------------------------------------

#[test]
fn a_bad_display_option_is_a_usage_error() {
    for args in [
        &["run", "--display", "x.exe"][..],
        &["run", "--display", "vga", "x.exe"],
    ] {
        let output = tequila(args);
        assert_ne!(exit_code(&output), 0, "{args:?}");
        assert!(
            stderr(&output).contains("--display"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

// ---------------------------------------------------------------------
// Timers (TQ23)
// ---------------------------------------------------------------------

/// A thread timer's TIMERPROC is called back from DispatchMessage; the
/// trace shows it as a TIMER.SET and the calls the callback led to.
#[test]
fn a_guest_using_timers_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_timers.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for behavior in ["TIMER.SET", "TIMER.KILL", "MESSAGE.DISPATCH"] {
        assert!(
            events.iter().any(|e| e["behavior"] == behavior),
            "no {behavior} in the trace"
        );
    }
}

// ---------------------------------------------------------------------
// The thread environment block (TQ57)
// ---------------------------------------------------------------------

/// Guest code reads its TEB and PEB through `gs`: the stack bounds, the
/// process and thread ids, the image base and process heap in the PEB, and a
/// second thread's block of its own.
#[test]
fn a_guest_reading_its_thread_environment_block_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_teb.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// LoadLibrary and GetProcAddress (TQ59)
// ---------------------------------------------------------------------

/// System DLLs have handles, and a function looked up in one is callable and
/// is the address an import of it has; what nothing implements is not found.
#[test]
fn a_guest_looking_up_functions_by_name_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_procaddr.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Thread-local storage (TQ60)
// ---------------------------------------------------------------------

/// An image with a TLS directory: every thread gets its own copy of the
/// template (through `gs:[0x58]`), the zero-filled tail is zero, and the TLS
/// callbacks are called for the process and for each thread.
#[test]
fn a_guest_with_thread_local_storage_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_tls.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Stack unwinding (TQ61)
// ---------------------------------------------------------------------

/// A guest captures its context, walks back through its callers with the
/// unwind information its own compiler wrote, and jumps back to the capture
/// with RtlRestoreContext.
#[test]
fn a_guest_unwinding_its_own_stack_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_unwind.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Structured exception handling (TQ61)
// ---------------------------------------------------------------------

/// RaiseException, C's language handler with hand-written scope tables,
/// filters that handle, decline and continue, an exception passing through
/// a frame that declines, and a vectored handler.
#[test]
fn a_guest_raising_and_handling_exceptions_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_seh.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

/// An exception nothing handles ends the process with the exception's code.
#[test]
fn an_unhandled_exception_ends_the_process_with_its_code() {
    let output = run_path(&fixture("entry_seh_crash.exe"), &[]);
    assert_eq!(exit_code(&output), 0x42, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("unhandled exception 0xe0000042"),
        "{}",
        stderr(&output)
    );
}

/// Hardware faults become exceptions: an access violation says what was
/// attempted and where, an integer divide by zero is caught, an int3 is
/// continued after.
#[test]
fn a_guest_taking_hardware_faults_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_seh_faults.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

/// A fault nothing handles ends the process as Windows' does.
#[test]
fn an_unhandled_access_violation_ends_the_process_and_says_why() {
    let output = run_path(&fixture("entry_seh_segv.exe"), &[]);
    assert_eq!(exit_code(&output), 0x05, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("unhandled exception 0xc0000005"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("write to 0x10"),
        "{}",
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// setjmp and longjmp (TQ62)
// ---------------------------------------------------------------------

/// `_setjmp` returns again with `longjmp`'s value (1 for 0), from any depth.
#[test]
fn a_guest_using_setjmp_and_longjmp_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_setjmp.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Regions and clipping (TQ64)
// ---------------------------------------------------------------------

/// Region constructors, CombineRgn and the tests on a region, clip regions
/// that keep drawing inside them, and SaveDC/RestoreDC.
#[test]
fn a_guest_using_regions_and_clipping_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_regions.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Fonts and text (TQ65)
// ---------------------------------------------------------------------

/// CreateFont and what the metrics, extents and GetObject say of it, TextOut
/// with alignment, DrawText's layout, GetDeviceCaps and MulDiv.
#[test]
fn a_guest_using_fonts_and_text_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_text.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// More GDI (TQ66)
// ---------------------------------------------------------------------

/// RECT arithmetic, a DC's modes, polygons, rounded rectangles and arcs,
/// InvertRect/FrameRect/DrawEdge, and bitmaps to and from memory.
#[test]
fn a_guest_using_more_gdi_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_figures.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

// ---------------------------------------------------------------------
// Brush patterns and pen styles (TQ67)
// ---------------------------------------------------------------------

/// Hatch and pattern brushes tiled from the brush origin, under FillRect,
/// Rectangle, Ellipse and PatBlt, and dashed and dotted pens.
#[test]
fn a_guest_using_brush_patterns_and_pen_styles_reports_no_failed_checks() {
    let output = run_path(&fixture("entry_brushes.exe"), &[]);
    assert_eq!(
        exit_code(&output),
        0,
        "the first failed check is at line {}: {}",
        exit_code(&output) - 1,
        stderr(&output)
    );
}

#[test]
fn variadic_formatting_reads_only_requested_arguments() {
    for args in [&[][..], &["--trace"][..]] {
        let output = run_path(&fixture("entry_format.exe"), args);
        assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "1 two 3 4\nguarded%\n"
        );
        let errors = stderr(&output);
        assert!(
            errors.starts_with("err:0007\n") || errors.contains("\nerr:0007\n"),
            "{errors}"
        );
    }
}

#[test]
fn peb_parameters_preserve_unicode_paths_and_quoted_arguments() {
    let dir = std::env::temp_dir().join(format!("tequila-parameters-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("image é😀 with spaces.exe");
    std::fs::copy(fixture("entry_parameters.exe"), &path).unwrap();
    let name = path.to_str().unwrap();
    for trace in [false, true] {
        let mut args = vec!["run"];
        if trace {
            args.push("--trace");
        }
        args.extend([name, "--", "hello world", "é😀", ""]);
        let output = tequila(&args);
        assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
        let command = format!("\"{name}\" \"hello world\" é😀 \"\"");
        let expected: Vec<u8> = "C:\\image é😀 with spaces.exe"
            .encode_utf16()
            .chain([0])
            .chain(command.encode_utf16())
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(output.stdout, expected);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn peb_image_paths_follow_drive_mappings_without_inventing_a_drive() {
    let dir = std::env::temp_dir().join(format!("tequila-image-paths-{}", std::process::id()));
    let apps = dir.join("apps");
    let sibling = dir.join("apps-other");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    let image = apps.join("params.exe");
    let outside = sibling.join("params.exe");
    let unusual = apps.join("params.exe.");
    let device_name = apps.join("NUL.exe");
    for path in [&image, &outside, &unusual, &device_name] {
        std::fs::copy(fixture("entry_parameters.exe"), path).unwrap();
    }
    let root_c = format!("C={}", dir.display());
    let apps_d = format!("D={}", apps.display());
    let apps_b = format!("B={}", apps.display());
    let missing_a = format!("A={}/missing", dir.display());
    let file_root = format!("D={}", image.display());
    let dotted = apps.join("../apps/params.exe");
    for (path, mappings, expected_path) in [
        (&image, vec![&root_c], "C:\\apps\\params.exe"),
        (&image, vec![&root_c, &apps_d], "D:\\params.exe"),
        (&image, vec![&apps_d, &apps_b], "B:\\params.exe"),
        (&dotted, vec![&missing_a, &apps_d], "D:\\params.exe"),
        (&outside, vec![&apps_d], ""),
        (&unusual, vec![&apps_d], ""),
        (&device_name, vec![&apps_d], ""),
        (&image, vec![&file_root], ""),
    ] {
        let mut args = vec!["run"];
        for mapping in mappings {
            args.extend(["--drive", mapping.as_str()]);
        }
        let name = path.to_str().unwrap();
        args.push(name);
        let output = tequila(&args);
        assert_eq!(exit_code(&output), 0, "{args:?}: {}", stderr(&output));
        let expected: Vec<u8> = expected_path
            .encode_utf16()
            .chain([0])
            .chain(name.encode_utf16())
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(output.stdout, expected, "{args:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn module_filenames_include_static_and_dynamic_dlls() {
    let dir = std::env::temp_dir().join(format!("tequila-module-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (src, dst) in [
        ("app_module_names.exe", "app.exe"),
        ("libbase.dll", "libbase.dll"),
        ("libplug.dll", "LiBpLuG.dll"),
    ] {
        std::fs::copy(fixture(&format!("dll/{src}")), dir.join(dst)).unwrap();
    }
    for flags in [&[][..], &["--trace"][..]] {
        let output = run_path(&dir.join("app.exe"), flags);
        assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// TQ80: the PEB's loader list (`PEB_LDR_DATA` and its three module lists)
/// names the executable, a statically-imported DLL and one loaded at run
/// time with `LoadLibraryA`, and stays a well-formed circular list. Most of
/// the actual checking (the layout, the walk, the per-module fields) is in
/// `app_ldr.c` itself; this only confirms the whole run succeeds under both
/// the traced and untraced paths, as the other module fixtures do.
#[test]
fn peb_loader_list_names_static_and_dynamic_modules() {
    let dir = std::env::temp_dir().join(format!("tequila-ldr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (src, dst) in [
        ("app_ldr.exe", "app.exe"),
        ("libbase.dll", "libbase.dll"),
        ("libplug.dll", "LiBpLuG.dll"),
    ] {
        std::fs::copy(fixture(&format!("dll/{src}")), dir.join(dst)).unwrap();
    }
    for flags in [&[][..], &["--trace"][..]] {
        let output = run_path(&dir.join("app.exe"), flags);
        assert_eq!(exit_code(&output), 0, "{}", stderr(&output));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn dynamic_attach_sees_modules_and_failed_batches_are_removed() {
    let dir = install(&[
        ("app_visible.exe", "app_visible.exe"),
        ("libvisible.dll", "libvisible.dll"),
        ("librefuse.dll", "librefuse.dll"),
        ("libplug.dll", "libplug.dll"),
        ("libpure.dll", "libpure.dll"),
    ]);
    let output = run_path(&dir.join("app_visible.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    assert!(output.stderr.is_empty(), "{}", stderr(&output));
}

#[test]
fn get_proc_address_follows_forwarders_and_rejects_broken_chains() {
    let dir = install(&[
        ("app_lookup.exe", "app_lookup.exe"),
        ("liblookup.dll", "liblookup.dll"),
        ("libbase.dll", "libbase.dll"),
        ("libfwd.dll", "libfwd.dll"),
    ]);
    let output = run_path(&dir.join("app_lookup.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    assert!(output.stderr.is_empty(), "{}", stderr(&output));
}

#[test]
fn dynamically_loaded_tls_is_installed_on_existing_and_future_threads() {
    for no_dll_main in [false, true] {
        let dir = install(&[
            ("app_dyntls.exe", "app_dyntls.exe"),
            ("libdyntls.dll", "libdyntls.dll"),
            ("libtlsrefuse.dll", "libtlsrefuse.dll"),
            ("libtlsinvalid.dll", "libtlsinvalid.dll"),
        ]);
        if no_dll_main {
            let path = dir.join("libdyntls.dll");
            let mut bytes = std::fs::read(&path).unwrap();
            let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
            // IMAGE_OPTIONAL_HEADER64.AddressOfEntryPoint: zero is legal for
            // a TLS-callback-only DLL, and must not suppress its callbacks.
            bytes[pe + 24 + 16..pe + 24 + 20].fill(0);
            std::fs::write(path, bytes).unwrap();
        }
        let output = run_path(&dir.join("app_dyntls.exe"), &["--trace"]);
        assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
        let events: Vec<serde_json::Value> = stderr(&output)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let returned = events
            .iter()
            .position(|e| e["behavior"] == "ENTRY.RETURN")
            .unwrap();
        // Only the successful DLL's process-detach callback remains after the
        // entry point returns; failed loads must leave no stale callback code.
        let sleeps = events[returned + 1..]
            .iter()
            .filter(|e| e["arguments"]["symbol"] == "kernel32.dll!Sleep")
            .count();
        assert_eq!(sleeps, 1, "{}", stderr(&output));
    }
}

#[test]
fn free_library_releases_references_dependencies_cycles_and_tls() {
    let dir = install(&[
        ("app_lifetime.exe", "app_lifetime.exe"),
        ("liblife_a.dll", "liblife_a.dll"),
        ("liblife_b.dll", "liblife_b.dll"),
        ("liblife_dep.dll", "liblife_dep.dll"),
        ("libpure.dll", "libpure.dll"),
        ("libcyca.dll", "libcyca.dll"),
        ("libcycb.dll", "libcycb.dll"),
        ("libplug.dll", "libplug.dll"),
        ("liblookup.dll", "liblookup.dll"),
        ("libfwd.dll", "libfwd.dll"),
        ("libbase.dll", "libbase.dll"),
    ]);
    let output = run_path(&dir.join("app_lifetime.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let unloaded: Vec<_> = events
        .iter()
        .filter(|e| e["behavior"] == "MODULE.UNLOAD")
        .map(|e| e["arguments"]["module"].as_str().unwrap())
        .collect();
    let detached: Vec<_> = events
        .iter()
        .filter(|e| e["behavior"] == "MODULE.DETACH" && e["arguments"]["module"] != "libpure.dll")
        .map(|e| e["arguments"]["module"].as_str().unwrap())
        .collect();
    assert_eq!(detached, unloaded);
    assert_eq!(
        unloaded,
        [
            "liblife_a.dll",
            "liblife_b.dll",
            "liblife_dep.dll",
            "liblife_a.dll",
            "liblife_dep.dll",
            "libcyca.dll",
            "libcycb.dll",
            "liblookup.dll",
            "libfwd.dll",
            "libbase.dll",
            "libplug.dll"
        ]
    );
}

#[test]
fn dll_notifications_cover_thread_exit_and_process_shutdown() {
    let dir = install(&[
        ("app_notify.exe", "app_notify.exe"),
        ("libnotify_dep.dll", "libnotify_dep.dll"),
        ("libnotify_static.dll", "libnotify_static.dll"),
        ("libnotify_dyn.dll", "libnotify_dyn.dll"),
        ("libnotify_temp.dll", "libnotify_temp.dll"),
    ]);
    for mode in ["return", "exit", "shutdown"] {
        let path = dir.join("app_notify.exe");
        let output = tequila(&["run", "--trace", path.to_str().unwrap(), "--", mode]);
        assert_eq!(exit_code(&output), 42, "{mode}: {}", stderr(&output));
        let events: Vec<serde_json::Value> = stderr(&output)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let returned = events
            .iter()
            .position(|e| e["behavior"] == "ENTRY.RETURN")
            .unwrap();
        let final_detach: Vec<_> = events[returned + 1..]
            .iter()
            .filter(|e| e["behavior"] == "MODULE.DETACH")
            .map(|e| {
                assert_eq!(e["arguments"]["reserved"], 1);
                e["arguments"]["module"].as_str().unwrap()
            })
            .collect();
        assert_eq!(
            final_detach,
            [
                "libnotify_dyn.dll",
                "libnotify_static.dll",
                "libnotify_dep.dll"
            ]
        );
        // An imported call after Sleep in every DllMain and TLS final
        // callback proves shutdown does not cut execution off at an import.
        let markers: Vec<_> = events[returned + 1..]
            .iter()
            .filter(|e| e["arguments"]["symbol"] == "kernel32.dll!SetLastError")
            .map(|e| e["arguments"]["arguments"][0].as_str().unwrap())
            .collect();
        assert_eq!(
            markers,
            [
                "0x1773", "0x1b5b", "0x1f43", "0x232b", "0x1772", "0x1b5a", "0x1f42", "0x232a",
                "0x1771", "0x1b59", "0x1f41", "0x2329"
            ]
        );
        let attach: Vec<_> = events
            .iter()
            .filter(|e| e["behavior"] == "MODULE.THREAD_ATTACH")
            .map(|e| e["arguments"]["module"].as_str().unwrap())
            .collect();
        let mut expected_attach = vec![
            "libnotify_dep.dll",
            "libnotify_static.dll",
            "libnotify_dep.dll",
            "libnotify_static.dll",
            "libnotify_dyn.dll",
        ];
        if mode == "shutdown" {
            expected_attach.extend([
                "libnotify_dep.dll",
                "libnotify_static.dll",
                "libnotify_dyn.dll",
            ]);
        }
        assert_eq!(attach, expected_attach);
        let detach: Vec<_> = events
            .iter()
            .filter(|e| e["behavior"] == "MODULE.THREAD_DETACH")
            .map(|e| e["arguments"]["module"].as_str().unwrap())
            .collect();
        assert_eq!(
            detach,
            [
                "libnotify_dyn.dll",
                "libnotify_static.dll",
                "libnotify_dep.dll",
                "libnotify_dyn.dll",
                "libnotify_static.dll",
                "libnotify_dep.dll"
            ]
        );
        let last_thread_end = events
            .iter()
            .rposition(|e| e["behavior"] == "THREAD.END")
            .unwrap();
        let first_final_detach = events
            .iter()
            .enumerate()
            .skip(returned + 1)
            .find(|(_, e)| e["behavior"] == "MODULE.DETACH")
            .unwrap()
            .0;
        assert!(last_thread_end < first_final_detach);
    }
}

#[test]
fn printing_reports_empty_backend_and_thread_local_dialog_errors() {
    let output = run_path(&fixture("entry_printing.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn execution_timeout_keeps_the_flight_recorder_for_blocked_and_spinning_guests() {
    for name in ["entry_timeout.exe", "entry_timeout_spin.exe"] {
        let output = run_path(&fixture(name), &["--trace", "--timeout-ms", "500"]);
        assert_eq!(exit_code(&output), 124, "{}", stderr(&output));
        let diagnostic = stderr(&output);
        assert!(diagnostic.contains("execution timed out after 500 ms"));
        let events: Vec<serde_json::Value> = diagnostic
            .lines()
            .filter(|line| line.starts_with('{'))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(events.iter().any(|event| event["behavior"] == "ERROR.SET"
            && event["arguments"]["arguments"][0] == "0x7b"));
    }
    let output = run_path(&fixture("entry_exit.exe"), &["--timeout-ms", "5000"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    assert!(!stderr(&output).contains("timed out"));
    let output = run_path(&fixture("entry_timeout.exe"), &["--timeout-ms", "100"]);
    assert_eq!(exit_code(&output), 124);
    assert!(!stderr(&output).lines().any(|line| line.starts_with('{')));
}

#[test]
fn execution_timeout_requires_a_positive_integer() {
    for value in ["0", "-1", "abc", "18446744073709551616"] {
        let output = run_path(&fixture("entry_exit.exe"), &["--timeout-ms", value]);
        assert_eq!(exit_code(&output), 2, "{}", stderr(&output));
        assert!(stderr(&output).contains("positive integer"));
    }
    let output = tequila(&["run", "--timeout-ms"]);
    assert_eq!(exit_code(&output), 2);
}

#[test]
fn status_bars_support_helpers_parts_text_layout_and_painting() {
    let output = run_path(&fixture("entry_statusbar.exe"), &["--trace"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    let events: Vec<serde_json::Value> = stderr(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let failure = events
        .iter()
        .find(|event| event["behavior"] == "WINDOW.CREATE.FAILURE")
        .unwrap();
    assert_eq!(failure["arguments"]["class"], "MissingStatusClass");
    assert_eq!(failure["result"]["error"], 1407);
    let call = events
        .iter()
        .find(|event| event["event_id"] == failure["parent_event_id"])
        .unwrap();
    assert_eq!(call["arguments"]["symbol"], "user32.dll!CreateWindowExW");
}

#[test]
fn rebars_manage_bands_children_layout_painting_and_reentrant_notifications() {
    let output = run_path(&fixture("entry_rebar.exe"), &["--timeout-ms", "5000"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn toolbars_support_image_free_buttons_state_layout_and_commands() {
    let output = run_path(&fixture("entry_toolbar.exe"), &["--timeout-ms", "5000"]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn structured_storage_streams_create_open_read_write_and_seek() {
    let output = run_path(&fixture("entry_storage.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn richedit_streams_import_and_export_basic_rtf() {
    let output = run_path(&fixture("entry_richedit_stream.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn richedit_preserves_unedited_rtf_and_reserializes_after_editing() {
    let output = run_path(&fixture("entry_richedit_roundtrip.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn richedit_applies_character_formatting_to_rtf_runs() {
    let output = run_path(&fixture("entry_richedit_format.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn richedit_applies_font_faces_to_an_rtf_font_table() {
    let output = run_path(&fixture("entry_richedit_font.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn common_file_dialog_cancel_keeps_the_guest_running() {
    let output = run_path(&fixture("entry_file_dialog_cancel.exe"), &[]);
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
}

#[test]
fn richedit_paragraph_selection_edits_and_rtf() {
    let output = run_path(&fixture("entry_richedit_paragraph.exe"), &[]);
    assert_eq!(output.status.code(), Some(42), "{output:?}");
}
