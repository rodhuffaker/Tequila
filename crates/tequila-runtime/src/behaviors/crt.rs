//! The C runtime (`ucrtbase.dll`, and `msvcrt.dll` for programs built
//! against the older name) that programs built with MinGW or MSVC call
//! instead of the system's own functions (TQ57): the startup hooks the
//! runtime's `main` glue calls, `printf`'s engine, the string and memory
//! functions, the heap, `rand`, `time` and the math a program calls.
//!
//! It is Tequila's own implementation, in terms of the same process heap,
//! environment and command line the `kernel32` behaviors use, so a program
//! that allocates with `HeapAlloc` and frees with `free` (as some
//! compilers' runtimes do) sees one heap.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tequila_host::{Host, Stdio};
use tequila_objects::{KernelMutex, WaitOutcome, Waitable};

use super::guest::{read_ansi, read_wide};
use super::state::ProcessState;
use super::strings;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const CRT_STARTUP: &str = "CRT.STARTUP";
pub const CRT_MEMORY: &str = "CRT.MEMORY";
pub const CRT_STRING: &str = "CRT.STRING";
pub const CRT_FORMAT: &str = "CRT.FORMAT";
pub const CRT_STREAM: &str = "CRT.STREAM";
pub const CRT_MISC: &str = "CRT.MISC";
pub const CRT_MATH: &str = "CRT.MATH";

const DLLS: &[&str] = &[
    "ucrtbase.dll",
    "msvcrt.dll",
    "api-ms-win-crt-string-l1-1-0.dll",
];
const NTDLL: &[&str] = &["ntdll.dll"];
const MAX_CHARS: usize = 1 << 20;
/// The most `printf` will write or `memcpy` will move in one call.
const MAX_BYTES: usize = 64 << 20;
/// How many `va_list` slots a format may consume.
const MAX_VA_ARGS: usize = 64;
/// `EOF`, as `fputc`/`fputs`'s own return value, sign-extended the way an
/// `int` return travels through a 64-bit register.
const EOF: u64 = -1i64 as u64;

/// What the C runtime keeps between calls.
#[derive(Default)]
struct Crt {
    /// `int argc`'s cell, `wchar_t **argv`'s and `char **argv`'s cells,
    /// the environment blocks, and the three standard `FILE`s.
    argc: u64,
    argv: [u64; 2],
    argv_cell: [u64; 2],
    envp: [u64; 2],
    iob: u64,
    /// `__iob_func`'s own base, a real `struct _iobuf _iob[3]` (the classic,
    /// non-UCRT `_WIN64` layout: `char *_ptr; int _cnt; char *_base; int
    /// _flag, _file, _charbuf, _bufsiz; char *_tmpfname;`, 48 bytes, 8-byte
    /// aligned). Its caller computes each stream's address itself as
    /// `base + index * sizeof(FILE)`, unlike `__acrt_iob_func`'s own
    /// Tequila-invented 16-byte stride above, so this needs its own real
    /// size, not a shared cell.
    iob_legacy: u64,
    /// `rand`'s state (the MSVC linear congruential generator).
    seed: u32,
    /// Strings handed out by `getenv`, by name, so a pointer stays valid.
    env_strings: HashMap<String, u64>,
    /// `_onexit`'s registered functions, in registration order (called in
    /// reverse: last registered, first run).
    onexit: Vec<u64>,
    /// `signal`'s registered handler for each signal number asked about, so
    /// a later call reports back what an earlier one set. Never actually
    /// invoked: nothing delivers a C signal to guest code (a hardware fault
    /// or `RaiseException` becomes a Windows exception instead; see
    /// `behaviors/seh.rs`), so this is bookkeeping only, matching what a
    /// program that calls `signal` only to install then immediately
    /// query/replace a handler, never expecting it to run, can observe.
    signal_handlers: HashMap<i32, u64>,
    /// `_lock`/`_unlock`'s locks, by the (undocumented, MinGW-internal)
    /// small integer index the CRT itself picks for each purpose (the heap,
    /// the environment, `getenv`'s strings, ...): Tequila does not need to
    /// know what an index means, only that entering and leaving with the
    /// same one synchronizes correctly, so each is an ordinary
    /// `KernelMutex`, created the first time its index is named. Real
    /// `_lock`/`_unlock` use a critical section internally, which is
    /// recursive, so this is too.
    locks: HashMap<i32, Arc<KernelMutex>>,
    /// `_errno`'s cell for each thread that has asked for one, by thread id,
    /// allocated the first time it does. Nothing in this codebase sets
    /// errno itself yet, so every cell starts, and stays, zero.
    errno_cells: HashMap<u32, u64>,
}

/// Runs every function `_onexit` registered, last first, reentrantly on the
/// guest's own stack (`window.rs`'s `call_guest` pattern), and forgets them:
/// both `exit` and `_cexit`/`_c_exit` call this, and a program may reach
/// either or both, but the chain must still run exactly once. `Err`
/// propagates a handler's own request to exit the process outward.
fn run_atexit_chain(crt: &Mutex<Crt>) -> Result<(), u64> {
    let handlers = std::mem::take(&mut crt.lock().expect("crt mutex").onexit);
    for f in handlers.into_iter().rev() {
        super::window::call_guest(f, &[])?;
    }
    Ok(())
}

/// Splits a command line as the C runtime does: white space separates
/// arguments, and double quotes group.
fn split_command_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut started = false;
    for c in line.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

type State<'h, H> = ProcessState<'h, H>;

fn alloc<H: Host>(s: &State<'_, H>, bytes: &[u8]) -> Option<u64> {
    let heap = s.heaps.process_heap().ok()?;
    let ptr = s.heaps.alloc(heap, bytes.len().max(1), true).ok()?;
    s.host.write(ptr, bytes).ok()?;
    Some(ptr as u64)
}

/// A NULL-terminated array of pointers to `strings`, each stored as the
/// encoding asks for.
fn string_array<H: Host>(s: &State<'_, H>, strings: &[String], wide: bool) -> Option<u64> {
    let mut pointers = Vec::new();
    for text in strings {
        let mut bytes = super::window::encode(text, wide);
        bytes.extend(if wide { &[0u8, 0][..] } else { &[0u8][..] });
        pointers.push(alloc(s, &bytes)?);
    }
    pointers.push(0);
    let bytes: Vec<u8> = pointers.iter().flat_map(|p| p.to_le_bytes()).collect();
    alloc(s, &bytes)
}

fn bytes_at<H: Host>(s: &State<'_, H>, ptr: u64, len: usize) -> Option<Vec<u8>> {
    if len > MAX_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; len];
    (len == 0 || s.host.read(ptr as usize, &mut bytes).is_ok()).then_some(bytes)
}

/// The bytes of the C string at `ptr`, without the terminator.
fn c_string<H: Host>(s: &State<'_, H>, ptr: u64) -> Option<Vec<u8>> {
    read_ansi(s.host, ptr as usize, MAX_CHARS)
        .ok()
        .map(|t| t.chars().map(|c| c as u8).collect())
}

fn sign(o: std::cmp::Ordering) -> u64 {
    o as i32 as i64 as u64
}

/// Which of the two standard streams `stream` means, checking both
/// accessors' own addressing schemes (`__acrt_iob_func`'s 16-byte stride,
/// `__iob_func`'s real 48-byte one); `None` for `stdin` or anything else,
/// matching the precedent `fwrite` already established.
fn stdio_of(crt: &Crt, stream: u64) -> Option<Stdio> {
    match stream.checked_sub(crt.iob) {
        Some(16) if crt.iob != 0 => Some(Stdio::Out),
        Some(32) if crt.iob != 0 => Some(Stdio::Err),
        _ => match stream.checked_sub(crt.iob_legacy) {
            Some(48) if crt.iob_legacy != 0 => Some(Stdio::Out),
            Some(96) if crt.iob_legacy != 0 => Some(Stdio::Err),
            _ => None,
        },
    }
}

/// Formats `fmt_ptr`'s string with whatever `next` produces (a `va_list`
/// pointer's slots for `vfprintf`, or direct argument slots for `fprintf`)
/// and writes it to `stream`; `-1` if `stream` is not one of the two
/// standard streams or the format/arguments cannot be read, otherwise the
/// number of bytes written. Formatting completes before any stream write.
fn write_formatted<H: Host>(
    s: &State<'_, H>,
    crt: &Mutex<Crt>,
    stream: u64,
    fmt_ptr: u64,
    next: &mut dyn FnMut() -> Option<u64>,
) -> i64 {
    let Some(which) = stdio_of(&crt.lock().expect("crt mutex"), stream) else {
        return -1;
    };
    let Some(fmt) = c_string(s, fmt_ptr) else {
        return -1;
    };
    let fmt: Vec<char> = fmt.into_iter().map(char::from).collect();
    let mut string_at = |ptr: u64, wide: bool| {
        if wide {
            read_wide(s.host, ptr as usize, MAX_CHARS).unwrap_or_default()
        } else {
            read_ansi(s.host, ptr as usize, MAX_CHARS).unwrap_or_default()
        }
    };
    let mut unreadable = false;
    let mut checked_next = || {
        next().unwrap_or_else(|| {
            unreadable = true;
            0
        })
    };
    let text = strings::format(&fmt, false, true, &mut checked_next, &mut string_at);
    if unreadable {
        return -1;
    }
    let bytes = super::window::encode(&text, false);
    if s.host.stdio(which).write(0, &bytes).is_ok() {
        bytes.len() as i64
    } else {
        -1
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let crt = Arc::new(Mutex::new(Crt {
        seed: 1,
        ..Default::default()
    }));

    // ---- imported data (TQ71) -------------------------------------------------
    // `__initenv`, `_fmode` and `_commode` are plain variables `msvcrt.dll`
    // exports, not functions (confirmed against this project's own MinGW
    // toolchain: `nm` on its import library shows them as `I` — imported
    // data — rather than `T` — code; the modern MinGW headers instead call
    // an accessor function, `__p__fmode()` and kin, for these same
    // variables, but a normally linked program's own CRT startup object
    // still references the raw variables directly). Each gets one cell,
    // allocated once here on the process heap, whose *address* an IAT slot
    // for it is bound to directly (`Registry::register_data`) rather than a
    // generated stub: nothing ever calls these, only reads or writes
    // through them.
    //
    // `mainCRTStartup` overwrites `__initenv` itself before anything reads
    // it, so its starting value does not matter; `_fmode` (the default file
    // translation mode new streams open with) and `_commode` (whether a
    // stream commits to disk on flush) start at Windows' own documented
    // defaults, `_O_TEXT` (`0x4000`) and `0` (do not commit).
    if let (Some(initenv), Some(fmode), Some(commode)) = (
        alloc(state, &0u64.to_le_bytes()),
        alloc(state, &0x4000u32.to_le_bytes()),
        alloc(state, &0u32.to_le_bytes()),
    ) {
        registry.register_data(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            "__initenv",
            initenv,
        );
        registry.register_data(CRT_STARTUP, Evidence::Documented, DLLS, "_fmode", fmode);
        registry.register_data(CRT_STARTUP, Evidence::Documented, DLLS, "_commode", commode);
    }

    // ---- startup -------------------------------------------------------------
    // The hooks a C runtime's startup code calls before `main`. Nothing is
    // needed of most: the program is already running with its command line
    // and environment.
    for function in [
        "_set_app_type",
        "_set_fmode",
        "_set_new_mode",
        "__setusermatherr",
        "_crt_atexit",
        "_initterm",
        "_initterm_e",
        "_controlfp_s",
        "_configthreadlocale",
        "_set_invalid_parameter_handler",
    ] {
        registry.register(
            CRT_STARTUP,
            Evidence::Inferred,
            DLLS,
            function,
            4,
            move |call| {
                call.set_return_u64(0);
            },
        );
    }

    // _onexit_t _onexit(_onexit_t function): always succeeds, registering
    // it to run (in reverse) when `exit`/`_cexit` next run the chain.
    {
        let crt = crt.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            "_onexit",
            1,
            move |call| {
                let function = call.u64(0);
                crt.lock().expect("crt mutex").onexit.push(function);
                call.set_return_u64(function);
            },
        );
    }

    // void _cexit(void); void _c_exit(void): the C runtime's own cleanup
    // (documented: the same tasks as `_exit`, but does not itself terminate
    // the process), which is where a MinGW program's `_onexit` chain is
    // actually run, from `mainCRTStartup` after `main` returns and before it
    // calls `ExitProcess` itself.
    for function in ["_cexit", "_c_exit"] {
        let crt = crt.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                if let Err(exited) = run_atexit_chain(&crt) {
                    return call.request_exit(exited);
                }
                call.set_return_u64(0);
            },
        );
    }
    for function in [
        "_configure_narrow_argv",
        "_configure_wide_argv",
        "_initialize_narrow_environment",
        "_initialize_wide_environment",
    ] {
        registry.register(
            CRT_STARTUP,
            Evidence::Inferred,
            DLLS,
            function,
            1,
            move |call| {
                call.set_return_u64(0);
            },
        );
    }

    // int *__p___argc(void); char ***__p___argv(void); wchar_t ***__p___wargv(void)
    for (function, kind) in [("__p___argc", 2), ("__p___argv", 0), ("__p___wargv", 1)] {
        let (s, crt) = (state.clone(), crt.clone());
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                let mut crt = crt.lock().expect("crt mutex");
                let args = split_command_line(&s.command_line);
                if crt.argc == 0 {
                    crt.argc = alloc(&s, &(args.len() as u64).to_le_bytes()).unwrap_or(0);
                }
                let result = if kind == 2 {
                    crt.argc
                } else {
                    let wide = kind == 1;
                    if crt.argv_cell[kind] == 0 {
                        let array = string_array(&s, &args, wide).unwrap_or(0);
                        crt.argv[kind] = array;
                        crt.argv_cell[kind] = alloc(&s, &array.to_le_bytes()).unwrap_or(0);
                    }
                    crt.argv_cell[kind]
                };
                call.set_return_u64(result);
            },
        );
    }

    // char **_get_initial_narrow_environment(void) and the wide one
    for (function, wide) in [
        ("_get_initial_narrow_environment", false),
        ("_get_initial_wide_environment", true),
    ] {
        let (s, crt) = (state.clone(), crt.clone());
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                let mut crt = crt.lock().expect("crt mutex");
                let slot = usize::from(wide);
                if crt.envp[slot] == 0 {
                    let vars: Vec<String> = s
                        .env_snapshot()
                        .into_iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect();
                    crt.envp[slot] = string_array(&s, &vars, wide).unwrap_or(0);
                }
                call.set_return_u64(crt.envp[slot]);
            },
        );
    }

    // void exit(int): documented to run the `_onexit`/atexit chain (once;
    // `_cexit` may already have) before terminating.
    {
        let (s, crt) = (state.clone(), crt.clone());
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            "exit",
            1,
            move |call| {
                let code = call.u64(0) as u32;
                if let Err(exited) = run_atexit_chain(&crt) {
                    return call.request_exit(exited);
                }
                s.begin_process_exit(code);
                call.request_exit(u64::from(code));
            },
        );
    }
    // void _exit(int); void quick_exit(int): documented to terminate without
    // running the `_onexit`/atexit chain (`quick_exit`'s own separate
    // `at_quick_exit` list is not implemented: nothing has registered one).
    for function in ["_exit", "quick_exit"] {
        let s = state.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let code = call.u64(0) as u32;
                s.begin_process_exit(code);
                call.request_exit(u64::from(code));
            },
        );
    }
    // void abort(void): exit code 3, as the C runtime documents.
    {
        let s = state.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            "abort",
            0,
            move |call| {
                s.begin_process_exit(3);
                call.request_exit(3);
            },
        );
    }

    // void (*signal(int sig, void (*func)(int)))(int): accepted and
    // remembered so a later call reports back what an earlier one set, but
    // never invoked (see `Crt::signal_handlers`'s own doc comment).
    {
        let crt = crt.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Inferred,
            DLLS,
            "signal",
            2,
            move |call| {
                let (sig, handler) = (call.u64(0) as i32, call.u64(1));
                let mut crt = crt.lock().expect("crt mutex");
                let previous = crt.signal_handlers.insert(sig, handler).unwrap_or(0);
                call.set_return_u64(previous);
            },
        );
    }

    // void _lock(int locknum); void _unlock(int locknum): the CRT's own
    // internal locks (see `Crt::locks`'s own doc comment), each an ordinary
    // `KernelMutex`, entered through the same dispatcher every other wait in
    // this codebase shares.
    {
        let (s, crt_lock_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_STARTUP,
            Evidence::Inferred,
            DLLS,
            "_lock",
            1,
            move |call| {
                let locknum = call.u64(0) as i32;
                let lock = crt_lock_state
                    .lock()
                    .expect("crt mutex")
                    .locks
                    .entry(locknum)
                    .or_insert_with(|| Arc::new(KernelMutex::new(s.dispatcher.clone(), None)))
                    .clone();
                let waitable: &dyn Waitable = &*lock;
                let outcome =
                    s.dispatcher
                        .wait(&[waitable], false, None, guest_thread::current_id());
                if outcome == WaitOutcome::Shutdown {
                    call.request_exit(u64::from(s.exiting().unwrap_or(0)));
                }
            },
        );
        let crt = crt.clone();
        registry.register(
            CRT_STARTUP,
            Evidence::Inferred,
            DLLS,
            "_unlock",
            1,
            move |call| {
                let locknum = call.u64(0) as i32;
                let lock = crt.lock().expect("crt mutex").locks.get(&locknum).cloned();
                if let Some(lock) = lock {
                    let _ = lock.release(guest_thread::current_id());
                }
            },
        );
    }

    // int *_errno(void): a per-thread cell (see `Crt::errno_cells`'s own doc
    // comment), allocated the first time each thread asks.
    {
        let (s, crt) = (state.clone(), crt.clone());
        registry.register(
            CRT_STARTUP,
            Evidence::Documented,
            DLLS,
            "_errno",
            0,
            move |call| {
                let id = guest_thread::current_id();
                let mut crt = crt.lock().expect("crt mutex");
                let cell = *crt
                    .errno_cells
                    .entry(id)
                    .or_insert_with(|| alloc(&s, &0i32.to_le_bytes()).unwrap_or(0));
                call.set_return_u64(cell);
            },
        );
    }

    // ---- memory --------------------------------------------------------------
    // void *malloc(size_t), calloc(n, size), realloc(p, size); void free(p)
    {
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "malloc",
            1,
            move |call| {
                let ptr = s
                    .heaps
                    .process_heap()
                    .ok()
                    .and_then(|h| s.heaps.alloc(h, (call.u64(0) as usize).max(1), false).ok());
                call.set_return_u64(ptr.unwrap_or(0) as u64);
            },
        );
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "calloc",
            2,
            move |call| {
                let bytes = (call.u64(0) as usize).checked_mul(call.u64(1) as usize);
                let ptr = bytes.and_then(|n| {
                    s.heaps
                        .process_heap()
                        .ok()
                        .and_then(|h| s.heaps.alloc(h, n.max(1), true).ok())
                });
                call.set_return_u64(ptr.unwrap_or(0) as u64);
            },
        );
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "realloc",
            2,
            move |call| {
                let (ptr, size) = (call.u64(0) as usize, call.u64(1) as usize);
                let Ok(heap) = s.heaps.process_heap() else {
                    return call.set_return_u64(0);
                };
                let result = if ptr == 0 {
                    s.heaps.alloc(heap, size.max(1), false)
                } else {
                    s.heaps.realloc(heap, ptr, size.max(1), false, false)
                };
                call.set_return_u64(result.unwrap_or(0) as u64);
            },
        );
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "free",
            1,
            move |call| {
                if call.u64(0) != 0 {
                    if let Ok(heap) = s.heaps.process_heap() {
                        let _ = s.heaps.free(heap, call.u64(0) as usize);
                    }
                }
            },
        );
    }
    // void *memcpy(dst, src, n); memmove; memset(dst, c, n); int memcmp(a, b, n)
    for function in ["memcpy", "memmove"] {
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (dst, src, n) = (call.u64(0), call.u64(1), call.u64(2) as usize);
                if let Some(bytes) = bytes_at(&s, src, n) {
                    let _ = s.host.write(dst as usize, &bytes);
                }
                call.set_return_u64(dst);
            },
        );
    }
    {
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "memset",
            3,
            move |call| {
                let (dst, byte, n) = (call.u64(0), call.u64(1) as u8, call.u64(2) as usize);
                if n <= MAX_BYTES {
                    let _ = s.host.write(dst as usize, &vec![byte; n]);
                }
                call.set_return_u64(dst);
            },
        );
        let s = state.clone();
        registry.register(
            CRT_MEMORY,
            Evidence::Documented,
            DLLS,
            "memcmp",
            3,
            move |call| {
                let n = call.u64(2) as usize;
                let (Some(a), Some(b)) =
                    (bytes_at(&s, call.u64(0), n), bytes_at(&s, call.u64(1), n))
                else {
                    return call.set_return_u64(0);
                };
                call.set_return_u64(sign(a.cmp(&b)));
            },
        );
    }

    // ---- strings -------------------------------------------------------------
    {
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "strlen",
            1,
            move |call| {
                call.set_return_u64(c_string(&s, call.u64(0)).map_or(0, |t| t.len() as u64));
            },
        );
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "wcslen",
            1,
            move |call| {
                let n = read_wide(s.host, call.u64(0) as usize, MAX_CHARS)
                    .map_or(0, |t| t.encode_utf16().count());
                call.set_return_u64(n as u64);
            },
        );
        for (function, limit) in [("strcmp", false), ("strncmp", true)] {
            let s = state.clone();
            registry.register(
                CRT_STRING,
                Evidence::Documented,
                DLLS,
                function,
                2 + usize::from(limit),
                move |call| {
                    let (Some(mut a), Some(mut b)) =
                        (c_string(&s, call.u64(0)), c_string(&s, call.u64(1)))
                    else {
                        return call.set_return_u64(0);
                    };
                    if limit {
                        let n = call.u64(2) as usize;
                        a.truncate(n);
                        b.truncate(n);
                    }
                    call.set_return_u64(sign(a.cmp(&b)));
                },
            );
        }
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "_stricmp",
            2,
            move |call| {
                let (Some(a), Some(b)) = (c_string(&s, call.u64(0)), c_string(&s, call.u64(1)))
                else {
                    return call.set_return_u64(0);
                };
                call.set_return_u64(sign(a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())));
            },
        );
        // char *strchr(s, c): the terminator counts as part of the string.
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "strchr",
            2,
            move |call| {
                let Some(text) = c_string(&s, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let wanted = call.u64(1) as u8;
                let at = if wanted == 0 {
                    Some(text.len())
                } else {
                    text.iter().position(|&b| b == wanted)
                };
                call.set_return_u64(at.map_or(0, |i| call.u64(0) + i as u64));
            },
        );
        // size_t strcspn(s, reject)
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "strcspn",
            2,
            move |call| {
                let (Some(text), Some(set)) =
                    (c_string(&s, call.u64(0)), c_string(&s, call.u64(1)))
                else {
                    return call.set_return_u64(0);
                };
                let n = text
                    .iter()
                    .position(|b| set.contains(b))
                    .unwrap_or(text.len());
                call.set_return_u64(n as u64);
            },
        );
        // char *strcpy(dst, src); strcat(dst, src); _strdup(src)
        for (function, append) in [("strcpy", false), ("strcat", true)] {
            let s = state.clone();
            registry.register(
                CRT_STRING,
                Evidence::Documented,
                DLLS,
                function,
                2,
                move |call| {
                    let dst = call.u64(0);
                    let Some(mut tail) = c_string(&s, call.u64(1)) else {
                        return call.set_return_u64(0);
                    };
                    tail.push(0);
                    let at = if append {
                        dst + c_string(&s, dst).map_or(0, |t| t.len() as u64)
                    } else {
                        dst
                    };
                    let _ = s.host.write(at as usize, &tail);
                    call.set_return_u64(dst);
                },
            );
        }
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "_strdup",
            1,
            move |call| {
                let Some(mut text) = c_string(&s, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                text.push(0);
                call.set_return_u64(alloc(&s, &text).unwrap_or(0));
            },
        );
        let s = state.clone();
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "_wcsdup",
            1,
            move |call| {
                let Some(text) = super::window::read_text(&s, true, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let mut bytes = super::window::encode(&text, true);
                bytes.extend([0, 0]);
                call.set_return_u64(alloc(&s, &bytes).unwrap_or(0));
            },
        );
        for (function, upper) in [("toupper", true), ("tolower", false)] {
            registry.register(
                CRT_STRING,
                Evidence::Documented,
                DLLS,
                function,
                1,
                move |call| {
                    let c = call.u64(0) as i32;
                    let out = match u8::try_from(c) {
                        Ok(b) if upper => i32::from(b.to_ascii_uppercase()),
                        Ok(b) => i32::from(b.to_ascii_lowercase()),
                        Err(_) => c,
                    };
                    call.set_return_u64(out as i64 as u64);
                },
            );
        }
        registry.register(
            CRT_STRING,
            Evidence::Documented,
            DLLS,
            "isspace",
            1,
            move |call| {
                let c = call.u64(0) as i32;
                let is_space = u8::try_from(c)
                    .ok()
                    .is_some_and(|byte| byte.is_ascii_whitespace());
                call.set_return_u64(u64::from(is_space));
            },
        );
        for (function, predicate) in [
            ("islower", 0u8),
            ("isupper", 1),
            ("isalpha", 2),
            ("isdigit", 3),
            ("isalnum", 4),
            ("isxdigit", 5),
            ("isprint", 6),
            ("isgraph", 7),
            ("iscntrl", 8),
            ("ispunct", 9),
        ] {
            registry.register(
                CRT_STRING,
                Evidence::Documented,
                DLLS,
                function,
                1,
                move |call| {
                    let c = call.u64(0) as i32;
                    let value = u8::try_from(c)
                        .ok()
                        .map(|b| match predicate {
                            0 => b.is_ascii_lowercase(),
                            1 => b.is_ascii_uppercase(),
                            2 => b.is_ascii_alphabetic(),
                            3 => b.is_ascii_digit(),
                            4 => b.is_ascii_alphanumeric(),
                            5 => b.is_ascii_hexdigit(),
                            6 => !b.is_ascii_control(),
                            7 => !b.is_ascii_whitespace() && !b.is_ascii_control(),
                            8 => b.is_ascii_control(),
                            _ => b.is_ascii_punctuation(),
                        })
                        .unwrap_or(false);
                    call.set_return_u64(u64::from(value));
                },
            );
        }
    }

    // ---- formatted output ----------------------------------------------------
    // int __stdio_common_vsprintf(options, buffer, count, format, locale, va_list)
    // int _vsnprintf(buffer, count, format, va_list)   (ntdll's and msvcrt's)
    // A `va_list` on x64 is a pointer to the arguments, one 8-byte slot each.
    // Returns the length the whole output has (not counting the terminator);
    // at most `count - 1` characters and a terminator are stored.
    for (dlls, function, arity) in [
        (DLLS, "__stdio_common_vsprintf", 6),
        (DLLS, "_vsnprintf", 4),
        (NTDLL, "_vsnprintf", 4),
        (DLLS, "vsnprintf", 4),
    ] {
        let s = state.clone();
        registry.register(
            CRT_FORMAT,
            Evidence::Documented,
            dlls,
            function,
            arity,
            move |call| {
                let (buffer, count, fmt_ptr, list) = if arity == 6 {
                    (call.u64(1), call.u64(2) as usize, call.u64(3), call.u64(5))
                } else {
                    (call.u64(0), call.u64(1) as usize, call.u64(2), call.u64(3))
                };
                let Some(fmt) = c_string(&s, fmt_ptr) else {
                    return call.set_return_u64(-1i64 as u64);
                };
                let fmt: Vec<char> = fmt.into_iter().map(char::from).collect();
                let mut slot = 0usize;
                let mut next = || {
                    let mut word = [0u8; 8];
                    let ok = slot < MAX_VA_ARGS
                        && s.host.read((list as usize) + slot * 8, &mut word).is_ok();
                    slot += 1;
                    if ok {
                        u64::from_le_bytes(word)
                    } else {
                        0
                    }
                };
                let mut string_at = |ptr: u64, wide: bool| {
                    if wide {
                        read_wide(s.host, ptr as usize, MAX_CHARS).unwrap_or_default()
                    } else {
                        read_ansi(s.host, ptr as usize, MAX_CHARS).unwrap_or_default()
                    }
                };
                let text = strings::format(&fmt, false, true, &mut next, &mut string_at);
                let bytes = super::window::encode(&text, false);
                if count > 0 && buffer != 0 {
                    let mut stored: Vec<u8> = bytes.iter().copied().take(count - 1).collect();
                    stored.push(0);
                    let _ = s.host.write(buffer as usize, &stored);
                }
                call.set_return_u64(bytes.len() as u64);
            },
        );
    }

    // ---- streams -------------------------------------------------------------
    // FILE *__acrt_iob_func(unsigned index): the three standard streams.
    // Each is an address of its own; `fwrite` knows them by it.
    {
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "__acrt_iob_func",
            1,
            move |call| {
                let mut crt = crt_state.lock().expect("crt mutex");
                if crt.iob == 0 {
                    crt.iob = alloc(&s, &[0u8; 48]).unwrap_or(0);
                }
                let index = call.u64(0) as u32 as u64;
                call.set_return_u64(if index < 3 { crt.iob + index * 16 } else { 0 });
            },
        );
        // FILE *__iob_func(void): the classic, pre-UCRT form. Unlike
        // `__acrt_iob_func` above, the *caller* computes each stream's
        // address itself, as `base + index * sizeof(FILE)`, using the real
        // `struct _iobuf` layout its own compiled code was built against
        // (confirmed against this project's own mingw-w64 headers with
        // `_Static_assert(offsetof(...))`/`sizeof`: 48 bytes, 8-byte
        // aligned, on this non-`_UCRT`, `_WIN64` target) — so this needs
        // its own real-sized cell, not `__acrt_iob_func`'s own
        // Tequila-invented 16-byte stride.
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "__iob_func",
            0,
            move |call| {
                let mut crt = crt_state.lock().expect("crt mutex");
                if crt.iob_legacy == 0 {
                    crt.iob_legacy = alloc(&s, &[0u8; 3 * 48]).unwrap_or(0);
                }
                call.set_return_u64(crt.iob_legacy);
            },
        );
        let (s, crt_state) = (state.clone(), crt.clone());
        // size_t fwrite(buffer, size, count, FILE *): to stdout or stderr
        // only (through either accessor's own stream addresses); another
        // stream writes nothing and returns 0.
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "fwrite",
            4,
            move |call| {
                let (size, count) = (call.u64(1) as usize, call.u64(2) as usize);
                let stream = call.u64(3);
                let Some(which) = stdio_of(&crt_state.lock().expect("crt mutex"), stream) else {
                    return call.set_return_u64(0);
                };
                let Some(bytes) = size
                    .checked_mul(count)
                    .and_then(|n| bytes_at(&s, call.u64(0), n))
                else {
                    return call.set_return_u64(0);
                };
                let written = s.host.stdio(which).write(0, &bytes).is_ok();
                call.set_return_u64(if written { count as u64 } else { 0 });
            },
        );

        // int fputc(int c, FILE *stream): the character written, or EOF.
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "fputc",
            2,
            move |call| {
                let (c, stream) = (call.u64(0) as u8, call.u64(1));
                let Some(which) = stdio_of(&crt_state.lock().expect("crt mutex"), stream) else {
                    return call.set_return_u64(EOF);
                };
                let ok = s.host.stdio(which).write(0, &[c]).is_ok();
                call.set_return_u64(if ok { u64::from(c) } else { EOF });
            },
        );

        // int fputs(const char *s, FILE *stream): the characters, not the
        // terminator; a non-negative value on success (0, since nothing a
        // caller can observe distinguishes a larger one), EOF on failure.
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "fputs",
            2,
            move |call| {
                let stream = call.u64(1);
                let Some(which) = stdio_of(&crt_state.lock().expect("crt mutex"), stream) else {
                    return call.set_return_u64(EOF);
                };
                let Some(bytes) = c_string(&s, call.u64(0)) else {
                    return call.set_return_u64(EOF);
                };
                let ok = s.host.stdio(which).write(0, &bytes).is_ok();
                call.set_return_u64(if ok { 0 } else { EOF });
            },
        );

        // int puts(const char *s): the string and a newline, to stdout.
        let s = state.clone();
        registry.register(
            CRT_STREAM,
            Evidence::Documented,
            DLLS,
            "puts",
            1,
            move |call| {
                let Some(mut bytes) = c_string(&s, call.u64(0)) else {
                    return call.set_return_u64(EOF);
                };
                bytes.push(b'\n');
                let ok = s.host.stdio(Stdio::Out).write(0, &bytes).is_ok();
                call.set_return_u64(if ok { 0 } else { EOF });
            },
        );

        // int vfprintf(FILE *stream, const char *format, va_list arglist)
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_FORMAT,
            Evidence::Documented,
            DLLS,
            "vfprintf",
            3,
            move |call| {
                let (stream, fmt_ptr, list) = (call.u64(0), call.u64(1), call.u64(2));
                let mut slot = 0usize;
                let mut next = || {
                    if slot >= MAX_VA_ARGS {
                        return None;
                    }
                    let address = (list as usize).checked_add(slot.checked_mul(8)?)?;
                    slot += 1;
                    let mut word = [0u8; 8];
                    s.host.read(address, &mut word).ok()?;
                    Some(u64::from_le_bytes(word))
                };
                let result = write_formatted(&s, &crt_state, stream, fmt_ptr, &mut next);
                call.set_return_u64(result as u64);
            },
        );

        // Only fixed arguments belong in the import arity: telemetry must
        // never inspect unused variadic slots.
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_FORMAT,
            Evidence::Documented,
            DLLS,
            "fprintf",
            2,
            move |call| {
                let (stream, fmt_ptr) = (call.u64(0), call.u64(1));
                let mut index = 2;
                let mut next = || {
                    if index >= 2 + MAX_VA_ARGS {
                        return None;
                    }
                    let current = index;
                    index += 1;
                    call.variadic_u64(current, |address| {
                        let mut word = [0u8; 8];
                        s.host.read(address, &mut word).ok()?;
                        Some(u64::from_le_bytes(word))
                    })
                };
                let result = write_formatted(&s, &crt_state, stream, fmt_ptr, &mut next);
                call.set_return_u64(result as u64);
            },
        );
    }

    // void qsort(base, count, width, compare): sort copied elements while
    // invoking the application's comparator with readable guest pointers.
    {
        let s = state.clone();
        registry.register(
            CRT_MISC,
            Evidence::Documented,
            DLLS,
            "qsort",
            4,
            move |call| {
                let (base, count, width, compare) = (
                    call.u64(0),
                    call.u64(1) as usize,
                    call.u64(2) as usize,
                    call.u64(3),
                );
                if count > 65_536
                    || width == 0
                    || width > 65_536
                    || count.checked_mul(width).is_none()
                    || compare == 0
                {
                    return;
                }
                let bytes = count * width;
                let mut data = vec![0u8; bytes];
                if s.host.read(base as usize, &mut data).is_err() {
                    return;
                }
                let Ok(heap) = s.heaps.process_heap() else {
                    return;
                };
                let (Ok(left), Ok(right)) = (
                    s.heaps.alloc(heap, width, true),
                    s.heaps.alloc(heap, width, true),
                ) else {
                    return;
                };
                let mut elements: Vec<Vec<u8>> =
                    data.chunks_exact(width).map(|e| e.to_vec()).collect();
                let mut fault = None;
                elements.sort_unstable_by(|a, b| {
                    if fault.is_some() {
                        return std::cmp::Ordering::Equal;
                    }
                    if s.host.write(left, a).is_err() || s.host.write(right, b).is_err() {
                        fault = Some(0xc0000005);
                        return std::cmp::Ordering::Equal;
                    }
                    match super::window::call_guest(compare, &[left as u64, right as u64]) {
                        Ok(result) => (result as i32).cmp(&0),
                        Err(code) => {
                            fault = Some(code);
                            std::cmp::Ordering::Equal
                        }
                    }
                });
                if let Some(code) = fault {
                    return call.request_exit(code);
                }
                let sorted: Vec<u8> = elements.into_iter().flatten().collect();
                let _ = s.host.write(base as usize, &sorted);
            },
        );
    }

    // ---- time, random numbers, environment -----------------------------------
    // __time64_t _time64(__time64_t *)
    {
        let s = state.clone();
        registry.register(
            CRT_MISC,
            Evidence::Documented,
            DLLS,
            "_time64",
            1,
            move |call| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                if call.u64(0) != 0 {
                    let _ = s.host.write(call.u64(0) as usize, &now.to_le_bytes());
                }
                call.set_return_u64(now);
            },
        );
    }
    // void srand(unsigned); int rand(void): the generator the Microsoft
    // runtime has always had (seed * 214013 + 2531011, bits 16..30), so a
    // program that seeds it gets the sequence it gets on Windows.
    {
        let crt_state = crt.clone();
        registry.register(
            CRT_MISC,
            Evidence::Documented,
            DLLS,
            "srand",
            1,
            move |call| {
                crt_state.lock().expect("crt mutex").seed = call.u64(0) as u32;
            },
        );
        let crt_state = crt.clone();
        registry.register(CRT_MISC, Evidence::Inferred, DLLS, "rand", 0, move |call| {
            let mut crt = crt_state.lock().expect("crt mutex");
            crt.seed = crt.seed.wrapping_mul(214_013).wrapping_add(2_531_011);
            call.set_return_u64(u64::from((crt.seed >> 16) & 0x7fff));
        });
    }
    // char *getenv(const char *)
    {
        let (s, crt_state) = (state.clone(), crt.clone());
        registry.register(
            CRT_MISC,
            Evidence::Documented,
            DLLS,
            "getenv",
            1,
            move |call| {
                let Some(name) = c_string(&s, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let name: String = name.into_iter().map(char::from).collect();
                let Some(value) = s.env_get(&name) else {
                    return call.set_return_u64(0);
                };
                let mut crt = crt_state.lock().expect("crt mutex");
                let ptr = match crt.env_strings.get(&name.to_ascii_lowercase()) {
                    Some(&p) => p,
                    None => {
                        let mut bytes = super::window::encode(&value, false);
                        bytes.push(0);
                        let p = alloc(&s, &bytes).unwrap_or(0);
                        crt.env_strings.insert(name.to_ascii_lowercase(), p);
                        p
                    }
                };
                call.set_return_u64(ptr);
            },
        );
    }
    registry.register(
        CRT_MISC,
        Evidence::Documented,
        DLLS,
        "abs",
        1,
        move |call| {
            call.set_return_u64((call.u64(0) as i32).unsigned_abs().into());
        },
    );

    // ---- math ----------------------------------------------------------------
    for (function, f) in [
        ("sin", f64::sin as fn(f64) -> f64),
        ("cos", f64::cos),
        ("tan", f64::tan),
        ("sqrt", f64::sqrt),
        ("floor", f64::floor),
        ("ceil", f64::ceil),
        ("fabs", f64::abs),
        ("atan", f64::atan),
        ("exp", f64::exp),
        ("log", f64::ln),
    ] {
        registry.register(
            CRT_MATH,
            Evidence::Inferred,
            DLLS,
            function,
            1,
            move |call| {
                call.set_return_f64(f(call.f64(0)));
            },
        );
    }
    for (function, f) in [
        ("sinf", f32::sin as fn(f32) -> f32),
        ("cosf", f32::cos),
        ("sqrtf", f32::sqrt),
        ("floorf", f32::floor),
        ("ceilf", f32::ceil),
        ("fabsf", f32::abs),
    ] {
        registry.register(
            CRT_MATH,
            Evidence::Inferred,
            DLLS,
            function,
            1,
            move |call| {
                call.set_return_f32(f(call.f32(0)));
            },
        );
    }
    for (function, f) in [
        ("pow", f64::powf as fn(f64, f64) -> f64),
        ("atan2", f64::atan2),
        ("fmod", |a, b| a % b),
    ] {
        registry.register(
            CRT_MATH,
            Evidence::Inferred,
            DLLS,
            function,
            2,
            move |call| {
                call.set_return_f64(f(call.f64(0), call.f64(1)));
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::split_command_line;

    #[test]
    fn a_command_line_splits_on_white_space_and_quotes() {
        assert_eq!(split_command_line("prog.exe a  b"), ["prog.exe", "a", "b"]);
        assert_eq!(
            split_command_line(r#""C:\Program Files\x.exe" "a b" c"#),
            [r"C:\Program Files\x.exe", "a b", "c"]
        );
        assert_eq!(
            split_command_line(r#"x "" y"#),
            ["x", "", "y"],
            "an empty quoted argument is one"
        );
        assert!(split_command_line("   ").is_empty());
    }
}
