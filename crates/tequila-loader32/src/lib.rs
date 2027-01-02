//! A minimal PE32 loader for `tequila-abi32`'s compatibility-mode CPU
//! transition: enough to load a real 32-bit image into low (under 4 GiB)
//! memory, apply its base relocations, and run its entry point via
//! [`tequila_abi32::call32`], the third concrete piece of real 32-bit
//! support (after the CPU transition and `tequila-pe`'s PE32 parser).
//!
//! Deliberately NOT built on `tequila-host`/`tequila-memory`: those
//! traits have no way to ask for memory under 4 GiB (every backend's
//! `reserve` takes a `preferred_base` *hint*, never a hard upper bound a
//! 32-bit guest's own addressing can't exceed), and retrofitting that
//! constraint through the whole host abstraction is a separate, larger
//! decision this slice does not make. This crate goes straight to
//! `tequila_abi32`'s own `MAP_32BIT` allocator instead — the same way
//! `tequila-abi32` itself stands alongside `tequila-abi` rather than
//! inside it.
//!
//! Imports are bound through [`tequila_abi32::Gate`] (`load_and_run`
//! itself binds none, same as before; [`load_and_run_with_imports`]
//! takes an [`Imports`] table the caller fills in by hand) — the guest's
//! own `call [iat_slot]` runs a real Rust closure, which decides via
//! [`tequila_abi32::GateOutcome`] whether the guest resumes with a
//! return value (`Imports::bind`, the ordinary case) or is abandoned
//! entirely (`Imports::bind_with_outcome`, for the rare import like
//! `ExitProcess` that really does stop the guest rather than return to
//! its caller) — either way, `load_and_run_with_imports` itself still
//! just returns whatever ends up in `EAX`, exactly as a real process's
//! own exit code and its `main`'s return value are indistinguishable
//! from outside it. An import with no bound handler is a load error,
//! not a silent garbage IAT slot.
//!
//! Every part of a loaded image is locked down to its own real
//! protection (`apply_section_protections`) once every write this
//! loader itself needs to make — section data, relocations, import
//! binding — is done: each section to its own declared
//! characteristics, the header region and any unclaimed trailing
//! padding to read-only, matching real Windows.
//!
//! `Imports` knows a handful of ordinary (resuming) imports so far:
//! `GetCurrentProcessId`/`GetCurrentThreadId`
//! (`Imports::bind_standard_process_info`), bound to the real host
//! process/thread ids, and the first *stateful* pair,
//! `SetLastError`/`GetLastError` (`Imports::bind_standard_last_error`),
//! sharing one real value between two IAT slots instead of each
//! independently returning something fixed, and the first pair that
//! touches guest memory rather than just its stack arguments,
//! `GetStdHandle`/`WriteFile` (`Imports::bind_standard_console_output`),
//! delivering a guest's own message to the real OS stdout/stderr
//! through a real `write(2)`, and the first import whose *correct*
//! value changes on its own with real wall-clock time, `GetTickCount`
//! (`Imports::bind_standard_tick_count`) — alongside the three
//! exiting ones; every other real Win32 function still has to be
//! bound by hand, by whoever builds the `Imports` table.
//!
//! TLS is now wired ([`build_tls_teb`]): an image with a TLS directory
//! gets a real, honest-subset TEB, with `FS` pointing at it for the
//! guest's entire run (via [`tequila_abi32::call32_with_fs32`] instead
//! of plain `call32`), a per-image TLS data block templated from the
//! image's own raw data, and the one-entry "TLS pointer array" real
//! Windows's own indirection uses, proven against a real
//! linker-produced TLS directory (see `tests/pe32/entry_tls32.s`).
//! TLS callbacks are not invoked; what a real loader has that this one
//! deliberately does not, still: exceptions and resources. This loads
//! one image, runs its entry point to completion on the calling
//! thread, and hands back whatever it left in `EAX`.
//!
//! **Running genuinely malformed guest code can crash the host process,
//! not just return an `Err`.** Header-level validation (bad magic,
//! `SizeOfImage`/entry-point sanity, a bad relocation table) is caught
//! and reported as [`LoadError`]; but a file truncated or corrupted
//! *past* its headers can still parse as a structurally valid image
//! whose actual code bytes at the entry point were never copied in
//! (left as the zero fill a fresh mapping starts with), and executing
//! that — real 32-bit instructions, just not the ones the file intended
//! — can dereference garbage addresses and raise a real hardware fault.
//! Real Windows has the identical property for a truncated PE (it would
//! fault too); the difference here is that nothing in this loader turns
//! that fault into a graceful error the way Windows's own SEH, or a
//! future `tequila-host`-level fault handler, would — that is the same
//! "exceptions: not yet" gap named above, not a new one. Only call this
//! with trusted input, or input already sandboxed by some other means.

use std::collections::HashMap;
use std::os::unix::thread::JoinHandleExt;
use std::sync::{Arc, Mutex};

use tequila_abi32::{
    call32_catching_faults, call32_with_fs32_catching_faults, current_frame, fsgsbase_available,
    mmap32bit, mmap32bit_at, mprotect32, munmap32, register_current_thread,
    resume32_with_fs32_catching_faults, request_suspend, Continuation, FaultFrame32, FaultKind32,
    Gate, GateOutcome, GuestContext32, SuspendToken, PROT_EXEC, PROT_READ, PROT_WRITE, USER_CS32,
    USER_DS_FLAT,
};
use tequila_window::{Class, ClassKey, Filter, Next, Placement, WindowSpec, WindowSystem};
use tequila_pe::{
    ExportedFunction, PeError, PeImage32, Relocation, RelocationType, ResourceDirectory,
    ResourceId, ResourceNode, TlsDirectory32,
};

extern "C" {
    /// glibc's own thin wrapper over the `gettid` syscall (glibc 2.30+,
    /// available on every host this loader builds for) — the real OS
    /// thread id, for `Imports::bind_standard_process_info`'s
    /// `GetCurrentThreadId` binding.
    fn gettid() -> i32;
    /// The real `write(2)`, for `Imports::bind_standard_console_output`'s
    /// `WriteFile` binding: this loader's guest shares this process's
    /// address space (see the module doc's own safety note), so a
    /// guest pointer is already a valid host pointer, and "deliver
    /// these bytes to stdout" is a real syscall away, not a stub.
    fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    /// The real `read(2)`, `Imports::bind_standard_file_io`'s
    /// `ReadFile` binding's mirror image of `write` above.
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    /// The real `open(2)`, for `Imports::bind_standard_file_io`'s
    /// `CreateFileA` binding - variadic, matching libc's own
    /// declaration (`mode` only matters when `flags` includes
    /// `O_CREAT`, but is harmless to always pass).
    fn open(path: *const i8, flags: i32, ...) -> i32;
    /// The real `close(2)`, for `Imports::bind_standard_file_io`'s
    /// `CloseHandle` binding.
    fn close(fd: i32) -> i32;
    /// The real `lseek(2)`, for `Imports::bind_standard_file_io`'s
    /// `SetFilePointerEx` binding - this host is always x86_64 Linux
    /// (see `tequila-host-linux`), where `off_t` is already a real
    /// 64-bit `long`, so no `lseek64` distinction is needed.
    fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
    /// The real `mkdir(2)`, for `Imports::bind_standard_file_io`'s
    /// `CreateDirectoryW` binding.
    fn mkdir(path: *const i8, mode: u32) -> i32;
    /// The real `rmdir(2)`, for `Imports::bind_standard_file_io`'s
    /// `RemoveDirectoryW` binding.
    fn rmdir(path: *const i8) -> i32;
    /// The real `unlink(2)`, for `Imports::bind_standard_file_io`'s
    /// `DeleteFileW` binding.
    fn unlink(path: *const i8) -> i32;
    /// The real `ftruncate(2)`, for `Imports::bind_standard_file_io`'s
    /// `SetEndOfFile` binding - `off_t` is `i64` here for the same
    /// reason `lseek`'s own declaration above already is.
    fn ftruncate(fd: i32, length: i64) -> i32;
}

const O_RDONLY: i32 = 0x0000;
const O_WRONLY: i32 = 0x0001;
const O_CREAT: i32 = 0x0040;
const O_EXCL: i32 = 0x0080;
const O_TRUNC: i32 = 0x0200;
const O_RDWR: i32 = 0x0002;

/// One Rust function bound to a module+name pair, callable any number of
/// times, by any number of loaded images sharing this table.
type ImportHandler = Arc<dyn Fn(&[u32]) -> GateOutcome + Send + Sync>;

/// [`Imports::table`] itself, shared by reference rather than cloned -
/// see that field's own doc, and [`bind_imports`]/[`load_library_image`].
type ImportTable = Mutex<HashMap<(String, String), (u32, ImportHandler)>>;

/// This image's own already-parsed `.rsrc` tree, plus what
/// [`Imports::bind_standard_resources`]'s four imports need that the
/// tree alone does not give back: `base`, so a leaf's `data_rva` can
/// become the real guest address `FindResourceA` hands out as its own
/// `HRSRC` (see that method's own doc for why that address doubles as
/// the handle), and `sizes`, a flat lookup from that same real address
/// back to the leaf's own byte count - the one thing `SizeofResource`
/// needs that is no longer reachable once `FindResourceA`'s own walk
/// has already returned past the directory entry that held it.
struct ResourceContext {
    base: u32,
    tree: ResourceDirectory,
    sizes: HashMap<u32, u32>,
}

/// This image's own already-parsed export table, plus the `base` a
/// leaf's `rva` needs to become a real guest address —
/// [`Imports::bind_standard_self_module`]'s own `GetProcAddress`
/// binding has nothing else to resolve a lookup against.
struct ExportContext {
    base: u32,
    exports: Vec<ExportedFunction>,
}

/// One library [`Imports::bind_standard_dynamic_loading`]'s own
/// `LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW` has resolved, keyed
/// by its own real `HMODULE` in [`Imports::libraries`] - see that
/// method's own doc for the real design: either a genuinely mapped
/// and relocated second PE32 image this loader read from a real host
/// file, or a DLL name this loader already natively reimplements as
/// Rust closures (an `Imports::table` entry already exists under
/// this exact module name) with no real file behind it at all.
/// `refcount` is real `LoadLibrary`/`FreeLibrary` reference counting -
/// a second `LoadLibraryA` call for an already-loaded name returns
/// this same record's own handle and increments it rather than
/// loading a fresh copy, and `FreeLibrary` only actually unmaps a
/// `Real` record once it reaches zero.
struct LoadedLibraryRecord {
    kind: LoadedLibraryKind,
    refcount: std::sync::atomic::AtomicU32,
}

enum LoadedLibraryKind {
    Real {
        image_len: usize,
        exports: Vec<ExportedFunction>,
    },
    Native {
        module_name: String,
    },
}

/// Everything [`Imports::bind_standard_threads`]'s own `CreateThread`
/// needs to build a *second* (third, ...) thread's own TEB/TLS block
/// against the *same* already-loaded image every thread shares —
/// [`load_and_run_with_imports`] sets this once, via
/// [`Imports::set_thread_image_context`], right after [`build_teb`]
/// runs for the main thread, the same point [`Imports::set_teb`]
/// already captures the main thread's own TEB address.
///
/// `tls` is the image's already-parsed [`TlsDirectory32`] (`Copy`, so
/// cheap to hand to every `CreateThread` call directly, unlike the
/// [`PeImage32`] it came from, whose own borrowed lifetime ties it to
/// the original file bytes — long out of scope by the time a guest
/// calls `CreateThread`). `base`/`delta` are the same image-relative
/// values [`build_teb`] itself already takes. `mem_ptr`/`mem_len`
/// describe the image's own mapped, relocated memory — shared by
/// every thread this loader ever runs, which is also why this struct
/// is `Copy`: nothing here is thread-specific, only image-specific,
/// and every `CreateThread` call reads the identical value.
#[derive(Clone, Copy)]
struct ThreadImageContext {
    tls: Option<TlsDirectory32>,
    base: usize,
    delta: i64,
    mem_ptr: usize,
    mem_len: usize,
}

/// A created thread's own real exit code, shared between its
/// [`ThreadRecord`] and its [`Waitable::Thread`] counterpart (the same
/// `Arc`, created once by `CreateThread`) - `None` while it is still
/// running, `Some` the instant it really finishes, with `cv` notified
/// at that exact moment so [`Imports::bind_standard_sync_events`]'s own
/// `WaitForSingleObject` can genuinely block a *different* real host
/// thread on it rather than polling - safe to do now that no single
/// lock serializes every guest excursion process-wide any more (see
/// `tequila_abi32`'s own module doc for why that is true), unlike this
/// same method's pre-`CreateThread` reasoning for why it could only
/// ever resume immediately.
struct ExitSignal {
    code: Mutex<Option<u32>>,
    cv: std::sync::Condvar,
}

/// One real `CreateEventW` object's own state - the same `Mutex` +
/// `Condvar` pattern [`ExitSignal`] and [`RealCriticalSection`] already
/// use, for the same reason: `SetEvent`, on a *different* real host
/// thread than the one blocked in `WaitForSingleObject`, must actually
/// wake it, not just flip a bit no one is watching. `cv.notify_all()`
/// on every `SetEvent` is correct even for an auto-reset event (real
/// Windows's own documented "wakes exactly one waiter" contract):
/// every woken waiter re-checks `signaled` itself, exclusively, under
/// the same mutex, so only the first to actually observe it `true`
/// clears it again before any other even gets a look - the rest find
/// `false` once more and simply keep waiting, the same real effect
/// without this needing its own separate single-release mechanism.
struct EventState {
    manual_reset: bool,
    signaled: Mutex<bool>,
    cv: std::sync::Condvar,
}

/// One object [`Imports::bind_standard_sync_events`]'s own
/// `WaitForSingleObject` binding can wait on, keyed by this table's own
/// fake handle in [`Imports::waitables`] - an ordinary event
/// (`CreateEventW`'s own real manual-reset/signaled pair) or a created
/// thread (`Imports::bind_standard_threads`'s own `CreateThread`),
/// sharing one lookup and one handle space exactly the way real
/// Windows's own handle table does, rather than `WaitForSingleObject`
/// needing to guess which of two separate tables a handle came from.
enum Waitable {
    Event(Arc<EventState>),
    /// `exit` is the *same* [`ExitSignal`] `Arc`
    /// [`Imports::bind_standard_threads`] stores in its own
    /// `ThreadRecord` - see that type's own doc. A thread handle that
    /// has ever gone signaled stays signaled forever (real Windows's
    /// own documented behavior - once a thread is gone, waiting on its
    /// handle again still reports `WAIT_OBJECT_0` immediately), the
    /// same as a manual-reset event, which is why this never resets
    /// `exit.code` back to `None` on a wait the way
    /// `WaitForSingleObject` resets an auto-reset event's `signaled`.
    Thread { exit: Arc<ExitSignal> },
}

/// One real, created guest thread - [`Imports::bind_standard_threads`]'s
/// own `CreateThread`/`SuspendThread`/`ResumeThread`/
/// `GetExitCodeThread` all share this, keyed by the same fake handle
/// their `Waitable::Thread` counterpart in [`Imports::waitables`] uses
/// (the two are created together and always refer to the same thread).
///
/// `join` is the real `std::thread::JoinHandle` - `join.as_pthread_t()`
/// is the real, directed target [`tequila_abi32::request_suspend`]
/// delivers to, and no other thread. That, not `SIGSTOP`/`SIGCONT`
/// (an earlier version of this struct's own doc claimed them safe
/// here; a real, reproduced deadlock proved otherwise - Linux's
/// stop/continue signals are always process-wide "group-stop", even
/// when sent to one specific thread via `pthread_kill`, so suspending
/// a worker this way suspended the *entire test process*, this same
/// one included, with nothing left running to ever send the matching
/// `SIGCONT`), is what makes real, preemptive, per-thread suspend
/// actually work - see `tequila_abi32::suspend32`'s own module doc for
/// the real mechanism (an ordinary, catchable signal whose handler
/// blocks the interrupted thread itself on a private semaphore) and
/// why it is safe at any point in a 32-bit excursion, `FS` included.
///
/// `suspend_token` is this thread's own half of that mechanism -
/// `Some` only once the spawned host thread has itself called
/// [`tequila_abi32::register_current_thread`], reported here
/// alongside `tid` (same lock, same moment) so `CreateThread`'s own
/// handler can block on both together before it ever hands the
/// guest a handle to act on. `suspend_count` is this thread's own
/// real Windows-style suspend count (`CREATE_SUSPENDED` starts it at
/// `1`, an ordinary `CreateThread` at `0`) - bookkeeping only, purely
/// for `SuspendThread`/`ResumeThread`'s own return values; the actual
/// blocking comes from the signal mechanism (already running) or,
/// for the one case nothing is running yet to suspend at all -
/// `CREATE_SUSPENDED`'s own pre-start gate - an ordinary, synchronous
/// [`SuspendToken::wait`] the new thread's own body makes on itself
/// before it ever runs a byte of the guest's own entry point, unified
/// with the signal-based case by sharing the identical token and the
/// identical `resume()` call either way.
struct ThreadRecord {
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// This thread's own real `gettid()` value, reported by the
    /// spawned host thread itself the moment it starts - `None` for
    /// the brief window before that, which `CreateThread`'s own
    /// handler blocks on (via `tid_cv`) so it can hand the guest a
    /// real `lpThreadId`, never one this loader made up.
    tid: Mutex<Option<i32>>,
    tid_cv: std::sync::Condvar,
    /// This thread's own [`SuspendToken`], reported at the same
    /// moment as `tid` - see this struct's own doc.
    suspend_token: Mutex<Option<SuspendToken>>,
    suspend_count: Mutex<i32>,
    exit: Arc<ExitSignal>,
    /// This thread's own real `GetThreadPriority`/`SetThreadPriority`
    /// value, defaulting to `THREAD_PRIORITY_NORMAL` (`0`) - see
    /// [`Imports::bind_standard_system_info`]'s own doc for why this
    /// cannot be one single scalar shared by every thread the way an
    /// earlier version (before `CreateThread` existed at all) had it:
    /// the pseudo-handle `GetCurrentThread()` always returns means "my
    /// own thread," and two different real threads calling it must
    /// see two different, independent answers.
    priority: std::sync::atomic::AtomicI32,
}

thread_local! {
    /// This real host thread's own [`ThreadRecord`], if
    /// [`Imports::bind_standard_threads`]'s own `CreateThread` is the
    /// one that spawned it - `None` for the original thread that
    /// called [`load_and_run_with_imports`] itself, which has no
    /// `ThreadRecord` at all. Set once, right when a created thread's
    /// own spawned closure starts - read by `GetThreadPriority`/
    /// `SetThreadPriority`'s own `GetCurrentThread` pseudo-handle
    /// branch, so "my own thread's priority" resolves to the same
    /// storage a *different* thread holding this one's real handle
    /// would also read or write.
    static MY_THREAD_RECORD: std::cell::RefCell<Option<Arc<ThreadRecord>>> =
        const { std::cell::RefCell::new(None) };
}

/// Real, cross-thread process teardown - stops every currently
/// created guest thread other than the one calling this, for good,
/// via [`tequila_abi32::request_terminate`] against each one's own
/// real `pthread_t` (`ThreadRecord::join`'s own `JoinHandle`, once it
/// exists - see that field's own assignment for the narrow window
/// before it does, the same already-accepted race `ThreadRecord`'s
/// own doc names elsewhere). Called by `Imports::bind_standard_exits`'s
/// own `ExitProcess`/`TerminateProcess` (never `ExitThread`, which
/// really does only end its own caller), and by every real unhandled-
/// exception path (`Imports::bind_standard_threads`'s own `CreateThread`
/// closure, and [`load_and_run_with_imports`] itself) once `dispatch_
/// seh` has already failed to resolve it - real Windows's own
/// documented "either one ends the whole process" contract for all
/// three, not just the thread that reached it.
///
/// Excludes the calling real host thread itself (`gettid()`, the same
/// ground truth `GetCurrentThreadId` already uses) purely to avoid a
/// pointless self-signal - asking a thread to terminate itself through
/// this same mechanism while it is already unwinding through its own,
/// unrelated `GateOutcome::Exit`/`LoadError::GuestFault` path would be
/// harmless, never actually wrong, just wasted work.
fn terminate_other_threads(threads: &Mutex<HashMap<u32, Arc<ThreadRecord>>>) {
    // Safety: `gettid()` takes no arguments, returns a plain integer,
    // and cannot fail - the same call `GetCurrentThreadId`'s own
    // binding already makes.
    let my_tid = unsafe { gettid() };
    for record in threads.lock().unwrap_or_else(|p| p.into_inner()).values() {
        if *record.tid.lock().unwrap_or_else(|p| p.into_inner()) == Some(my_tid) {
            continue;
        }
        if let Some(join) = &*record.join.lock().unwrap_or_else(|p| p.into_inner()) {
            tequila_abi32::request_terminate(join.as_pthread_t());
        }
    }
}

/// One real `CRITICAL_SECTION`'s own lock state -
/// [`Imports::bind_standard_critical_section`]'s own real, recursive,
/// blocking mutual exclusion, keyed by the guest's own
/// `lpCriticalSection` address (not the 24 real bytes at that address
/// themselves, which stay exactly as decorative as this method's own
/// doc already says - nothing here reads them back either). `owner`
/// is the real `gettid()` of whichever thread currently holds it -
/// `None` while unheld - and `recursion` its real Windows-style
/// recursion count, the same thread re-entering via `EnterCriticalSection`/
/// `TryEnterCriticalSection` any number of times before a matching
/// number of `LeaveCriticalSection` calls actually releases it to
/// whoever else is waiting.
struct RealCriticalSection {
    state: Mutex<CriticalSectionState>,
    cv: std::sync::Condvar,
}

struct CriticalSectionState {
    owner: Option<i32>,
    recursion: u32,
}

impl RealCriticalSection {
    fn new() -> Self {
        RealCriticalSection {
            state: Mutex::new(CriticalSectionState { owner: None, recursion: 0 }),
            cv: std::sync::Condvar::new(),
        }
    }

    /// A real, blocking `EnterCriticalSection`: returns immediately if
    /// `tid` already owns it (incrementing `recursion`) or nobody
    /// does, otherwise genuinely waits for the real owning thread's
    /// own matching `leave` to notify this section's `cv`.
    fn enter(&self, tid: i32) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            match state.owner {
                Some(owner) if owner == tid => {
                    state.recursion += 1;
                    return;
                }
                None => {
                    state.owner = Some(tid);
                    state.recursion = 1;
                    return;
                }
                Some(_) => {
                    state = self.cv.wait(state).unwrap_or_else(|p| p.into_inner());
                }
            }
        }
    }

    /// As `enter`, but never blocks - `true` on the same two cases
    /// `enter` would have returned from immediately, `false` exactly
    /// when `enter` would have had to wait.
    fn try_enter(&self, tid: i32) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        match state.owner {
            Some(owner) if owner == tid => {
                state.recursion += 1;
                true
            }
            None => {
                state.owner = Some(tid);
                state.recursion = 1;
                true
            }
            Some(_) => false,
        }
    }

    /// A real `LeaveCriticalSection`: decrements `recursion`, and only
    /// once it reaches `0` (the same number of `Leave`s as the
    /// matching `Enter`/`TryEnter` calls that got it there) actually
    /// releases the section and wakes one real waiter, if any - real
    /// Windows's own documented recursive semantics. A `tid` that does
    /// not actually own the section (a guest bug; real Windows's own
    /// behavior here is undefined too) is silently ignored rather than
    /// corrupting another thread's own ownership.
    fn leave(&self, tid: i32) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.owner != Some(tid) {
            return;
        }
        state.recursion -= 1;
        if state.recursion == 0 {
            state.owner = None;
            drop(state);
            self.cv.notify_one();
        }
    }
}

/// A set of real Win32 imports to bind, by (module, function name), each
/// to a Rust closure: what [`load_and_run_with_imports`] resolves a
/// guest's IAT slots against, through [`tequila_abi32::Gate`].
///
/// Matching is by name only, case-insensitively (as Windows module and
/// export names are): an ordinal-only import, or a name this table has
/// no entry for, is [`LoadError::UnresolvedImport`] rather than left
/// pointing at garbage.
#[derive(Default)]
pub struct Imports {
    /// Shared, not a plain field, since
    /// [`Imports::bind_standard_dynamic_loading`]'s own `GetProcAddress`
    /// extension needs to look a native binding up live, from inside a
    /// running `Gate` handler, long after every `self.bind(...)` setup
    /// call is done - the same already-established "every other piece
    /// of real, readable-while-running state on this struct is an
    /// `Arc<Mutex<..>>`" pattern, not a new one introduced for this.
    table: Arc<ImportTable>,
    /// `None` until [`Imports::set_resources`] runs - which
    /// [`load_and_run_with_imports`] only does once this image's real
    /// mapped base is known, since a resource's `data_rva` means
    /// nothing as a guest address before then. Every
    /// [`Imports::bind_standard_resources`] closure shares this same
    /// cell, the same way [`Imports::bind_standard_last_error`]'s
    /// `GetLastError`/`SetLastError` pair already shares one.
    resources: Arc<Mutex<Option<ResourceContext>>>,
    /// As `resources` above, but for [`Imports::set_exports`]/
    /// [`Imports::bind_standard_self_module`] — a separate cell, not a
    /// shared one, since the two are set (and read) independently and
    /// nothing requires them to move together.
    exports: Arc<Mutex<Option<ExportContext>>>,
    /// As `resources`/`exports` above, but for [`Imports::set_teb`]/
    /// [`Imports::bind_standard_rtlunwind`] — `RtlUnwind`'s own `fs:[0]`
    /// chain walk needs the running image's real TEB address, which
    /// [`load_and_run_with_imports`] only learns once [`build_teb`] has
    /// run, well after every `Gate` (`RtlUnwind`'s included) is already
    /// built and bound.
    teb: Arc<Mutex<Option<u32>>>,
    /// Every live `BSTR` allocation's own real mmap length, by its real
    /// base address (`bstr_ptr - 4`, never the `BSTR` pointer a guest
    /// actually holds) — shared, not private to
    /// [`Imports::bind_standard_oleaut_strings`]'s own closures, since
    /// [`Imports::bind_standard_oleaut_safearray`]'s own `FADF_BSTR`/
    /// `FADF_VARIANT` array-element handling needs the identical table
    /// (a `BSTR` a `SafeArray*` call frees must be one this same table
    /// can find, whichever method originally allocated it).
    bstr_sizes: Arc<Mutex<HashMap<u32, usize>>>,
    /// As `bstr_sizes` above, but for every live `LocalAlloc`
    /// allocation's own real mmap length, by its real base address —
    /// shared, not private to
    /// [`Imports::bind_standard_system_info`]'s own `LocalAlloc`/
    /// `LocalFree` closures, since real Windows's own
    /// `ConvertSidToStringSidW` (bound in
    /// [`Imports::bind_standard_token_admin_check`]) allocates its own
    /// result through the real `LocalAlloc`, and a real guest's own
    /// matching `LocalFree` call on it must find the same table.
    local_alloc_sizes: Arc<Mutex<HashMap<u32, usize>>>,
    /// The current thread's real `LCID`, as
    /// [`Imports::bind_standard_locale_identity`]'s own
    /// `GetThreadLocale`/`SetThreadLocale` pair shares it — `None`
    /// until a real `SetThreadLocale` call changes it, meaning "real
    /// Windows's own default `0x0409` (English - United States)", the
    /// one locale this loader's own already-committed `GetACP`
    /// (`1252`, that locale's own real ANSI code page) already
    /// requires.
    thread_locale: Arc<Mutex<Option<u32>>>,
    /// Set once, by [`Imports::set_thread_image_context`] - see that
    /// type's own doc for why every [`Imports::bind_standard_threads`]
    /// `CreateThread` call needs it.
    thread_image_context: Arc<Mutex<Option<ThreadImageContext>>>,
    /// Every object [`Imports::bind_standard_sync_events`]'s own
    /// `WaitForSingleObject` can wait on, by this table's own fake
    /// handle - shared with [`Imports::bind_standard_threads`] so one
    /// `WaitForSingleObject` binding recognizes either kind. See
    /// [`Waitable`]'s own doc.
    waitables: Arc<Mutex<HashMap<u32, Waitable>>>,
    /// The next fake handle [`Imports::waitables`] hands out - shared
    /// across every kind of waitable this table ever creates (events,
    /// threads), so two different kinds never collide on the same
    /// handle value.
    next_waitable_handle: Arc<Mutex<u32>>,
    /// Every real, created guest thread, by the same fake handle its
    /// [`Waitable::Thread`] counterpart in [`Imports::waitables`] uses,
    /// read by [`Imports::bind_standard_threads`]'s own
    /// `SuspendThread`/`ResumeThread`/`GetExitCodeThread`. A separate
    /// table from `waitables`, not a third [`Waitable`] variant,
    /// because only a `CreateThread`-family call ever needs a
    /// [`ThreadRecord`] by handle, while only `WaitForSingleObject`
    /// ever needs a [`Waitable`] by handle — the two tables share
    /// handle *values*, not lookups.
    threads: Arc<Mutex<HashMap<u32, Arc<ThreadRecord>>>>,
    /// Every real `CRITICAL_SECTION`'s own lock state, by its guest
    /// `lpCriticalSection` address - see [`RealCriticalSection`]'s own
    /// doc, and [`Imports::bind_standard_critical_section`] for why
    /// this table exists at all.
    critical_sections: Arc<Mutex<HashMap<u32, Arc<RealCriticalSection>>>>,
    /// Every library [`Imports::bind_standard_dynamic_loading`]'s own
    /// `LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW` has ever
    /// resolved, by its own real `HMODULE` - shared with
    /// `GetModuleHandleA`/`W`/`GetProcAddress`/`FreeLibrary`
    /// ([`Imports::bind_standard_self_module`], which this table's
    /// own doc extends past "only ever this loader's own running
    /// module"). See [`LoadedLibraryRecord`]'s own doc.
    libraries: Arc<Mutex<HashMap<u32, LoadedLibraryRecord>>>,
    /// The same table's own name index, lower-cased exactly the way
    /// `Imports::table`'s own module names already are - real
    /// `LoadLibraryA`/`W`'s own reference-counting rule (a second
    /// call for an already-loaded name returns the exact same handle
    /// rather than loading a fresh copy) needs a lookup by name, not
    /// by handle.
    library_names: Arc<Mutex<HashMap<String, u32>>>,
    /// This process's own real window/message-queue state -
    /// [`Imports::bind_standard_windows`]'s own 32-bit-ABI encoding on
    /// top of `tequila_window`'s pure model, the same model
    /// `tequila-runtime`'s own real (64-bit-ABI) window adapter already
    /// builds on. Shared, not private to that one method, for the same
    /// reason every other piece of real process-wide state here is: a
    /// window or message a later call inspects must be the very one an
    /// earlier call made.
    windows: Arc<Mutex<WindowSystem>>,
}

impl Imports {
    pub fn new() -> Self {
        let imports = Self::default();
        // `WindowSystem::default()` (what `#[derive(Default)]` gives
        // `windows` above) leaves `next_atom`/`next_hwnd`/`screen`/`dpi`
        // all zeroed - real Windows's own first real class atom is
        // never `0`, so `WindowSystem::new()`'s own real starting
        // values are required here, not its `Default` impl's.
        *imports.windows.lock().unwrap_or_else(|p| p.into_inner()) = WindowSystem::new();
        imports
    }

    /// Binds `module`::`function` to `handler`, which will be called with
    /// exactly `arity` stdcall `u32` arguments (see [`Gate::new`]) every
    /// time any image loaded through this table calls it, and whose
    /// return value the guest sees in `EAX` once it resumes — the
    /// ordinary case real Win32 functions overwhelmingly are.
    pub fn bind(
        &mut self,
        module: &str,
        function: &str,
        arity: u32,
        handler: impl Fn(&[u32]) -> u32 + Send + Sync + 'static,
    ) {
        self.bind_with_outcome(module, function, arity, move |args| {
            GateOutcome::Return(handler(args))
        });
    }

    /// As [`Imports::bind`], but for the rare import that does not
    /// simply return — `ExitProcess` and its kin, which stop the guest
    /// entirely rather than hand control back to whoever called them.
    /// `handler` decides per call, via [`GateOutcome`].
    pub fn bind_with_outcome(
        &mut self,
        module: &str,
        function: &str,
        arity: u32,
        handler: impl Fn(&[u32]) -> GateOutcome + Send + Sync + 'static,
    ) {
        self.table.lock().unwrap_or_else(|p| p.into_inner()).insert(
            (module.to_ascii_lowercase(), function.to_ascii_lowercase()),
            (arity, Arc::new(handler)),
        );
    }

    /// Binds `KERNEL32.dll`'s three real, pure-OS process/thread
    /// termination imports to their real `GateOutcome::Exit` semantics:
    /// `ExitProcess(code)`, `TerminateProcess(_, code)` (the exit code
    /// is its *second* argument, not its first — the two are easy to
    /// conflate, since every other termination import here takes the
    /// code as its only or first argument), and `ExitThread(code)`.
    ///
    /// `ExitThread` really does only stop the calling thread, correctly,
    /// even once `Imports::bind_standard_threads`'s own `CreateThread`
    /// exists: `GateOutcome::Exit`'s own contract only ever abandons
    /// the *outermost excursion the gate call itself was reached
    /// from* - for a thread `CreateThread`
    /// spawned, that is that one thread's own `call32_with_fs32_
    /// catching_faults` call, on its own host thread, not the whole
    /// process's - see [`tequila_abi32::GateOutcome::Exit`]'s own doc.
    /// `TerminateProcess`'s unused first argument (a
    /// process handle; always treated as "the current process", since
    /// this loader has no other) is a real simplification, but a
    /// different one.
    ///
    /// `ExitProcess`/`TerminateProcess` — unlike `ExitThread` — also
    /// call [`terminate_other_threads`] first: real Windows's own
    /// documented contract for either is that the whole *process*
    /// ends, every thread it ever created included, not just the one
    /// that asked - the same real contract an unhandled exception's
    /// own default top-level filter has, and which `Imports::
    /// bind_standard_threads`'s own `CreateThread` closure, and
    /// [`load_and_run_with_imports`] itself, also reach this same way
    /// on that path. See [`tequila_abi32::request_terminate`]'s own
    /// module doc for the real mechanism and its one named gap.
    ///
    /// Deliberately not included: CRT-level termination (`exit`,
    /// `_exit`, `abort`, `quick_exit`) — real Windows binds those
    /// through the C runtime, which this loader does not implement at
    /// all (no CRT startup, no `atexit` chain), so claiming to bind
    /// them correctly here would overstate what this loader actually
    /// does.
    pub fn bind_standard_exits(&mut self) {
        let threads = Arc::clone(&self.threads);
        self.bind_with_outcome("KERNEL32.dll", "ExitProcess", 1, move |args| {
            terminate_other_threads(&threads);
            GateOutcome::Exit(args[0])
        });
        let threads = Arc::clone(&self.threads);
        self.bind_with_outcome("KERNEL32.dll", "TerminateProcess", 2, move |args| {
            terminate_other_threads(&threads);
            GateOutcome::Exit(args[1])
        });
        self.bind_with_outcome("KERNEL32.dll", "ExitThread", 1, |args| {
            GateOutcome::Exit(args[0])
        });
    }

    /// Binds `KERNEL32.dll`'s `GetCurrentProcessId` to the real OS
    /// process id (`std::process::id()`) — this loader's first
    /// *ordinary* (resuming, not exiting) real import, proving the
    /// `Return` half of [`GateOutcome`] against a real ground-truth
    /// value rather than an arbitrary test closure's own made-up
    /// result.
    ///
    /// Real Windows gives every process its own distinct id; this
    /// loader runs the guest directly on the host process (no separate
    /// process of its own), so the two ids are simply the same number
    /// — not a simplification specific to this function, the same
    /// identity this loader's whole design already has.
    /// Also binds `GetCurrentThreadId` to the real OS thread id
    /// (`gettid()`, via libc — already linked into any `std` binary,
    /// so no new dependency), the same ground-truth-over-made-up-value
    /// discipline as `GetCurrentProcessId`. Real Windows gives every
    /// thread its own id distinct from its process's; this loader runs
    /// the guest on the same host thread that called it, so the two
    /// functions read as distinct only because they ask the OS for
    /// distinct things, not because this loader tracks them specially.
    ///
    /// Also binds `GetStartupInfoW` — real Windows's own documented
    /// contract (confirmed against Wine's own
    /// `dlls/kernelbase/process.c`) fills every field from the real
    /// launching parent's own `STARTUPINFO`, relayed through the
    /// guest's `RTL_USER_PROCESS_PARAMETERS`; this loader has no real
    /// launching parent at all (there is no `CreateProcess` call
    /// anywhere behind any guest this loader ever runs), so an
    /// all-zero struct is the one genuinely honest answer — not a
    /// fabricated default window position/size/title, which real
    /// Windows itself would also report as all-zero for a process
    /// nobody customized at all. The one field real
    /// `GetStartupInfoW` always overwrites regardless (`cb` =
    /// `sizeof(STARTUPINFOW)`, `68` real bytes, confirmed against
    /// MinGW's own `processthreadsapi.h`) is the one field this
    /// binding sets to anything other than zero.
    ///
    /// Also binds `GetCommandLineA`/`GetCommandLineW` to a fixed,
    /// openly synthetic placeholder (`a.exe`, no arguments) - a real,
    /// named fiction, not a guess dressed up as ground truth: real
    /// `GetCommandLineW` reports the *real* command line a real
    /// parent process actually launched this one with, and this
    /// loader has no such thing to report at all (`load_and_run`/
    /// `load_and_run_with_imports` take raw PE bytes, never a path,
    /// and nothing anywhere in this crate threads real argv through
    /// either — the same real absence `GetStartupInfoW`'s own doc
    /// above already names for `STARTUPINFO`). A guest that only
    /// calls this to seed its own CRT's `argc`/`argv` (`__getmainargs`,
    /// ultimately) still gets a well-formed, parseable one-token
    /// string either way, which is this binding's whole honest job;
    /// one a guest actually displays or logs would show the
    /// placeholder for what it is. Both variants share one real
    /// backing page, allocated once per `Imports` table the first
    /// time either is bound, each returning a pointer into it that
    /// lives for that table's own lifetime — the same real-
    /// process-lifetime contract real Windows documents for both,
    /// not a fresh allocation leaked on every call.
    pub fn bind_standard_process_info(&mut self) {
        const PLACEHOLDER_COMMAND_LINE: &str = "a.exe";
        let command_line_ansi = mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE) as u32;
        // Safety: a fresh, writable page this binding just made,
        // never shared with anything else.
        unsafe {
            std::ptr::copy_nonoverlapping(
                PLACEHOLDER_COMMAND_LINE.as_ptr(),
                command_line_ansi as usize as *mut u8,
                PLACEHOLDER_COMMAND_LINE.len(),
            );
        }
        self.bind("KERNEL32.dll", "GetCommandLineA", 0, move |_args| {
            command_line_ansi
        });

        let command_line_wide = mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE) as u32;
        // Safety: as `command_line_ansi` above.
        unsafe {
            let p = command_line_wide as usize as *mut u16;
            for (i, unit) in PLACEHOLDER_COMMAND_LINE.encode_utf16().enumerate() {
                p.add(i).write(unit);
            }
            p.add(PLACEHOLDER_COMMAND_LINE.len()).write(0);
        }
        self.bind("KERNEL32.dll", "GetCommandLineW", 0, move |_args| {
            command_line_wide
        });

        self.bind("KERNEL32.dll", "GetCurrentProcessId", 0, |_args| {
            std::process::id()
        });
        self.bind("KERNEL32.dll", "GetCurrentThreadId", 0, |_args| {
            // Safety: gettid() takes no arguments, returns a plain
            // integer, and cannot fail.
            unsafe { gettid() as u32 }
        });

        self.bind("KERNEL32.dll", "GetStartupInfoW", 1, |args| {
            const STARTUPINFOW_SIZE: usize = 68;
            let out = args[0];
            if out == 0 {
                return 0;
            }
            // Safety: `out` is the caller's own real guest
            // `LPSTARTUPINFOW`, `STARTUPINFOW_SIZE` bytes — see this
            // method's own doc.
            unsafe {
                std::ptr::write_bytes(out as usize as *mut u8, 0, STARTUPINFOW_SIZE);
                (out as usize as *mut u32).write(STARTUPINFOW_SIZE as u32); // cb.
            }
            0 // Real GetStartupInfoW's own documented void return.
        });
    }

    /// Binds `KERNEL32.dll`'s `SetLastError(code)`/`GetLastError()`
    /// pair to one shared `u32` cell, starting at `0` — real Windows's
    /// own starting value for a thread that has never called
    /// `SetLastError` — so a guest that calls one and then the other
    /// gets its own value back, not two independent, disconnected
    /// bindings that happen to share a name prefix.
    ///
    /// The first bound pair where one import's whole job is to affect
    /// what a *different* import returns later: every import before
    /// this one was stateless between calls (an exit code is only
    /// ever used once; `GetCurrentProcessId` never changes). The cell
    /// is scoped to this `Imports` table, not to any one loaded image
    /// or `load_and_run_with_imports` call — sufficient for a loader
    /// that never runs more than one guest at a time, same as real
    /// Windows's own thread-local storage is sufficient for a thread
    /// that never runs more than one guest at a time, but meaning two
    /// separate images loaded through the *same* table see each
    /// other's last-error value. Call this again on a fresh
    /// [`Imports::new()`] for a clean cell.
    ///
    /// `SetLastError` returns `void` on real Windows; no caller reads
    /// `EAX` after calling it, so this resumes with `0` there — an
    /// arbitrary but harmless choice, not a real return value.
    pub fn bind_standard_last_error(&mut self) {
        let last_error = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let for_get = Arc::clone(&last_error);
        self.bind("KERNEL32.dll", "GetLastError", 0, move |_args| {
            for_get.load(std::sync::atomic::Ordering::Relaxed)
        });
        self.bind("KERNEL32.dll", "SetLastError", 1, move |args| {
            last_error.store(args[0], std::sync::atomic::Ordering::Relaxed);
            0
        });
    }

    /// Binds `KERNEL32.dll`'s `GetStdHandle`/`WriteFile` to real console
    /// output through the real `write(2)` syscall: the first imports
    /// that make a guest's own memory, not just its stack arguments,
    /// visible to the handler — legitimate here because this loader's
    /// guest shares this *same* process's address space (no separate
    /// guest memory to translate into), the same property
    /// `apply_relocation`/`bind_imports` already depend on internally,
    /// now reached from a bound import instead of only this loader's
    /// own code.
    ///
    /// `GetStdHandle(STD_OUTPUT_HANDLE)`/`GetStdHandle(STD_ERROR_HANDLE)`
    /// return this loader's own fixed handle values — `1`/`2`, chosen to
    /// equal the real Unix fd numbers `WriteFile` then writes to, an
    /// honest implementation detail rather than an attempt to mimic a
    /// real Windows kernel handle's actual numeric value (opaque on real
    /// Windows too; nothing but `WriteFile` and friends is meant to
    /// interpret it). Any other value (`STD_INPUT_HANDLE` included, since
    /// nothing here implements `ReadFile`) gets `INVALID_HANDLE_VALUE`.
    ///
    /// `WriteFile` writes `nNumberOfBytesToWrite` bytes starting at
    /// `lpBuffer` to the handle's real fd, stores the real count written
    /// at `lpNumberOfBytesWritten` when that pointer is non-null (real
    /// `WriteFile` makes it optional too), ignores `lpOverlapped`
    /// entirely (no overlapped I/O here), and resumes with `TRUE`/`FALSE`
    /// matching whether the real `write(2)` call itself succeeded.
    pub fn bind_standard_console_output(&mut self) {
        const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
        const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4; // (DWORD)-12
        const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;

        self.bind("KERNEL32.dll", "GetStdHandle", 1, |args| match args[0] {
            STD_OUTPUT_HANDLE => 1,
            STD_ERROR_HANDLE => 2,
            _ => INVALID_HANDLE_VALUE,
        });
        self.bind("KERNEL32.dll", "WriteFile", 5, |args| {
            // Any handle value is accepted, not just the two this
            // method itself hands out: a handle from
            // `bind_standard_file_io`'s `CreateFileA` is, by this
            // loader's own design, already a real fd - the same
            // identity `GetStdHandle`'s fixed `1`/`2` already rely on
            // - so `WriteFile` honoring it needs no separate lookup.
            let fd = args[0] as i32;
            let buffer = args[1] as usize as *const std::ffi::c_void;
            let len = args[2] as usize;
            // Safety: the guest and this loader share one address
            // space; `buffer..buffer+len` is only valid, readable
            // memory if the guest's own argument is, the same trust
            // this whole loader already places in guest-supplied data
            // (see the module doc's own safety note).
            let written = unsafe { write(fd, buffer, len) };
            if args[3] != 0 {
                let out = args[3] as usize as *mut u32;
                // Safety: as above - trusting the guest's own pointer.
                unsafe { out.write(written.max(0) as u32) };
            }
            u32::from(written >= 0)
        });
    }

    /// Binds `KERNEL32.dll`'s `GetTickCount` to real elapsed
    /// milliseconds (`std::time::Instant::now()`, read once here and
    /// again on every call) — this loader's first import whose
    /// *correct* value changes on every call, not just one that
    /// happens to vary (`GetLastError` only changes when a guest
    /// itself calls `SetLastError`; this changes on its own, with
    /// real wall-clock time, whether the guest does anything or not).
    ///
    /// Real Windows counts milliseconds since the system itself
    /// booted; this loader has no "boot" to count from, so it counts
    /// from whenever this method was called instead — the same
    /// honest substitution `bind_standard_process_info` already makes
    /// for `GetCurrentProcessId`/`GetCurrentThreadId` (a real OS value
    /// standing in for a Windows-specific one that doesn't exist
    /// here), not a simplification specific to time. Wraps to `0`
    /// after roughly 49.7 days, matching real `GetTickCount`'s own
    /// well-known `u32` wraparound (the reason real Windows added
    /// `GetTickCount64` - not bound here, since nothing in this
    /// loader's own test fixtures needs it yet).
    pub fn bind_standard_tick_count(&mut self) {
        let epoch = std::time::Instant::now();
        self.bind("KERNEL32.dll", "GetTickCount", 0, move |_args| {
            epoch.elapsed().as_millis() as u32
        });
    }

    /// Binds `COMCTL32.dll`'s `InitCommonControls` - a real `void`
    /// function with no parameters, whose only real-Windows effect is
    /// registering a fixed set of built-in window classes (progress
    /// bars, status bars, and the rest of `comctl32`'s pre-6.0
    /// control set) with the process's own window-class table, so
    /// later `CreateWindowEx` calls naming one of those classes by
    /// name succeed. This loader has no window-class table, nor any
    /// window manager at all - a genuine, honest no-op, not a
    /// simplified version of something this binding could otherwise
    /// do faithfully.
    pub fn bind_standard_common_controls(&mut self) {
        self.bind("COMCTL32.dll", "InitCommonControls", 0, |_args| 0);
    }

    /// Binds `KERNEL32.dll`'s `TlsGetValue`/`TlsSetValue` - dynamic
    /// thread-local storage, addressed by a flat slot index rather
    /// than a real pointer, backed here by one shared table rather
    /// than a real per-thread `TEB`, since this loader only ever runs
    /// one simulated thread at a time (the same reasoning
    /// `bind_standard_last_error`'s own single shared cell already
    /// relies on for `GetLastError`/`SetLastError`).
    ///
    /// Real Windows itself splits TLS storage into two tiers - a
    /// fixed `TEB.TlsSlots[64]` array (`TLS_MINIMUM_AVAILABLE`), plus
    /// a dynamically grown `TEB.TlsExpansionSlots` array covering
    /// `8 * sizeof(PEB.TlsExpansionBitmapBits)` = `8 * 32 * 4` = 1024
    /// more indices (confirmed against Wine's `winnt.h`/
    /// `winternl.h`) - but nothing observable here depends on which
    /// tier an index falls in, so both are modeled as one flat table,
    /// bounded by the same real total (`64 + 1024` = 1088) rather
    /// than an unbounded one: an index at or past that real boundary
    /// genuinely fails on real Windows too (`ERROR_INVALID_PARAMETER`,
    /// not tracked here, matching this loader's existing choice not
    /// to wire every binding into `bind_standard_last_error`'s own
    /// cell).
    ///
    /// Notably, the real installer's own import table names
    /// `TlsGetValue`/`TlsSetValue` but never `TlsAlloc`/`TlsFree` -
    /// consistent with this real two-tier design, where low slot
    /// indices are always valid to read or write even without ever
    /// calling `TlsAlloc` first, since the TEB's own fixed array
    /// already exists and starts zeroed.
    pub fn bind_standard_tls(&mut self) {
        const TLS_TOTAL_SLOTS: u32 = 64 + 1024;
        let slots: Arc<Mutex<HashMap<u32, u32>>> = Arc::new(Mutex::new(HashMap::new()));
        let for_get = Arc::clone(&slots);
        self.bind("KERNEL32.dll", "TlsGetValue", 1, move |args| {
            let index = args[0];
            if index >= TLS_TOTAL_SLOTS {
                return 0;
            }
            for_get
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&index)
                .copied()
                .unwrap_or(0)
        });
        self.bind("KERNEL32.dll", "TlsSetValue", 2, move |args| {
            let index = args[0];
            if index >= TLS_TOTAL_SLOTS {
                return 0;
            }
            slots
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(index, args[1]);
            1
        });
    }

    /// Binds `KERNEL32.dll`'s `VirtualAlloc`/`VirtualFree`/
    /// `VirtualProtect` and `GetProcessHeap`/`HeapAlloc`/`HeapFree` —
    /// the first imports a real guest's own CRT allocator (`malloc`/
    /// `new`, ultimately) depends on, not something a hand-assembled
    /// fixture would ever call directly.
    ///
    /// `VirtualProtect(lpAddress, dwSize, flNewProtect,
    /// lpflOldProtect)` is a real, confirmed thin wrapper in real
    /// Windows too (`VirtualProtectEx` → `NtProtectVirtualMemory`,
    /// confirmed against Wine's `dlls/kernelbase/memory.c`) - here,
    /// a real `mprotect32` on `lpAddress`'s own tracked
    /// `VirtualAlloc` mapping (never `HeapAlloc`'s - nothing this
    /// loader's own fixtures need calls `VirtualProtect` on a heap
    /// block, and real Windows would refuse a sub-region spanning
    /// more than one real allocation anyway, the same constraint this
    /// loader enforces by requiring `dwSize` fit within the one
    /// region `lpAddress` itself names, not attempting a real partial
    /// re-protection within a larger mapping). `lpflOldProtect`
    /// receives the real, previously recorded Win32 protection flags,
    /// genuinely readable and actionable by a guest afterward, not a
    /// placeholder, which is why `sizes` below tracks each mapping's
    /// current protection alongside its length, not length alone.
    ///
    /// `VirtualAlloc(lpAddress, dwSize, flAllocationType, flProtect)`
    /// backs every call with a real [`mmap32bit_at`] — `lpAddress`,
    /// if nonzero, as a placement *hint* only (never forced, the same
    /// honest limit [`mmap32bit_at`]'s own doc already states; this
    /// loader does not separately track `MEM_RESERVE` from
    /// `MEM_COMMIT`, so a `MEM_COMMIT` call on an already-reserved
    /// region at the *same* address happens to work by reusing that
    /// hint, but a reservation this loader could not actually place
    /// there would silently move - a real, documented gap, not
    /// undefined behavior). `flProtect`'s one real-Windows value this
    /// loader cannot honor at all is `PAGE_NOACCESS`, mapped to no
    /// permissions at all (closest real equivalent) rather than
    /// refused. `VirtualFree` with `MEM_RELEASE` frees the exact
    /// mapping `VirtualAlloc` made (tracked by address, in `sizes`
    /// below - real Windows requires `dwSize == 0` for `MEM_RELEASE`
    /// too, for the same reason: only the original allocation's own
    /// size is ever valid to release); `MEM_DECOMMIT` is a no-op
    /// (honest, for the same reserve/commit reason above - this
    /// loader never actually decommits physical pages separately from
    /// releasing the whole mapping).
    ///
    /// `GetProcessHeap` returns one fixed, opaque handle value (`1` -
    /// meaningless to a guest beyond passing it straight back into
    /// `HeapAlloc`/`HeapFree`, the same as a real Windows `HANDLE`).
    /// `HeapAlloc`/`HeapFree` are themselves backed by a fresh
    /// `mmap32bit` per call rather than a real sub-allocating heap
    /// manager - correct (every allocation really is its own
    /// independently freeable mapping) but not space- or
    /// syscall-efficient for many small allocations, an honest
    /// simplification this loader makes rather than implementing a
    /// real allocator; `HEAP_ZERO_MEMORY` needs no extra work, since
    /// a fresh anonymous mapping already reads as zero.
    ///
    /// `HeapCreate` hands out a fresh, unique, opaque handle (never
    /// `1`, `GetProcessHeap`'s own value) with no real per-heap
    /// footprint of its own - a real simplification, since
    /// `HeapAlloc`/`HeapFree` above already ignore *which* heap
    /// handle they are given either way. `HeapDestroy` fails on any
    /// handle not still live in its own tracked set - covering a
    /// genuine double-destroy, a bogus handle, *and* the process
    /// heap's own fixed `1` (never inserted there in the first
    /// place, so it needs no special case to fail the same real way
    /// real Windows's own `RtlDestroyHeap` does); any other handle
    /// succeeds as a no-op, since no allocation is ever actually
    /// grouped under a
    /// particular heap handle here to free along with it.
    ///
    /// `VirtualQuery(lpAddress, lpBuffer, dwLength)`/
    /// `VirtualQueryEx(hProcess, lpAddress, lpBuffer, dwLength)`
    /// report a real `MEMORY_BASIC_INFORMATION` - real
    /// `NtQueryVirtualMemory`'s own `MemoryBasicInformation` class,
    /// confirmed field-by-field against Wine's own
    /// `dlls/ntdll/unix/virtual.c`
    /// (`fill_basic_memory_info`/`get_basic_memory_info`), not
    /// guessed: for an address inside this table's own tracked
    /// `VirtualAlloc`/`HeapAlloc` region, `BaseAddress`/
    /// `AllocationBase` are both that region's own real tracked base
    /// and `Protect`/`AllocationProtect` both its own real tracked
    /// protection (the same single stored value either way, since
    /// this loader's own `VirtualProtect` above only ever re-protects
    /// a tracked region as a whole, never splits it, so a tracked
    /// allocation's creation-time and current protection are always
    /// identical here, not two drifted values to track separately);
    /// for any other real address, `/proc/self/maps` (the real
    /// kernel-ground-truth parse `real_vma_containing` below uses,
    /// the same one this crate's own `perms_at` test helper already
    /// trusts) gives the real region's own base, size, and
    /// protection directly - `State` is always `MEM_COMMIT` and
    /// `Type` always `MEM_PRIVATE`, since every real mapping this
    /// whole loader ever makes already is (confirmed in
    /// `tequila_abi32::trampoline`'s own doc: always
    /// `mmap32bit`/`mmap32bit_at`, anonymous and private, never
    /// reserved-without-committing, never file-backed or shared). An
    /// address inside no real mapping at all resumes `MEM_FREE`,
    /// `PAGE_NOACCESS`, a zero `AllocationBase`/`AllocationProtect`/
    /// `Type` (all four confirmed against that same Wine source's own
    /// free-region case), with `RegionSize` running to the next real
    /// mapped address `next_real_vma_start_after` finds, or to
    /// `lpMaximumApplicationAddress + 1`
    /// (`bind_standard_system_info`'s own real ceiling) when there is
    /// none.
    ///
    /// One real, named gap this cannot close: real Windows's own
    /// `AllocationBase`/`AllocationProtect` for a *sub-range* of a
    /// single larger mapping that real `VirtualProtect` later
    /// re-protected part of (the image's own per-section protection,
    /// set by separate `mprotect32` calls on one single `mmap32bit_at`
    /// mapping - see `load_and_run`'s own image-mapping code) would
    /// still report the *whole original mapping's* own base/
    /// protection, not each section's own; this loader has no record
    /// of that original, larger mapping left by the time
    /// `VirtualQuery` runs, so each section here is reported as if it
    /// were its own separate allocation instead - correct for
    /// `BaseAddress`/`RegionSize`/`Protect`/`State`/`Type` (the
    /// fields a real probe of "is this address accessible" actually
    /// needs), wrong only for `AllocationBase`/`AllocationProtect`
    /// specifically, a field no fixture this loader ships actually
    /// depends on.
    pub fn bind_standard_heap(&mut self) {
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_NOACCESS: u32 = 0x01;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;
        const PAGE_EXECUTE: u32 = 0x10;
        const PAGE_EXECUTE_READ: u32 = 0x20;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;
        const PROCESS_HEAP: u32 = 1;
        const MEM_COMMIT: u32 = 0x1000;
        const MEM_FREE: u32 = 0x1_0000;
        const MEM_PRIVATE: u32 = 0x2_0000;
        // `GetCurrentProcess`'s own pseudo handle (`bind_standard_
        // system_info`'s own constant of the same real value,
        // confirmed there against Wine's `dlls/kernelbase/process.c`)
        // - the one `hProcess` `VirtualQueryEx` can honestly answer.
        const GENERIC_HANDLE_MINUS_1: u32 = 0xFFFF_FFFF;
        // `lpMaximumApplicationAddress` (`bind_standard_system_info`'s
        // own `GetSystemInfo` field) plus one - the real ceiling a
        // `MEM_FREE` region's own ground can never run past, since no
        // real 32-bit guest pointer can ever name anything beyond it
        // either.
        const MAX_APP_ADDRESS_CEILING: u32 = 0x7FFF_0000;
        const MEMORY_BASIC_INFORMATION_SIZE: u32 = 28; // Real 32-bit sizeof.

        fn win_prot_to_native(flags: u32) -> i32 {
            match flags {
                PAGE_READONLY => PROT_READ,
                PAGE_READWRITE => PROT_READ | PROT_WRITE,
                PAGE_EXECUTE => PROT_EXEC,
                PAGE_EXECUTE_READ => PROT_READ | PROT_EXEC,
                PAGE_EXECUTE_READWRITE => PROT_READ | PROT_WRITE | PROT_EXEC,
                _ => 0, // PAGE_NOACCESS, and anything this loader doesn't recognize.
            }
        }

        // The exact reverse of `win_prot_to_native` above - every
        // real mapping this whole loader ever makes was itself
        // protected through that same table, so inverting it is a
        // real, not guessed, answer for `VirtualQuery`/
        // `VirtualQueryEx`'s own `Protect`/`AllocationProtect`
        // fields, confirmed consistent with `VirtualAlloc`'s own doc
        // (`PAGE_NOACCESS` is this loader's one real value with no
        // native bits at all, so no native bits at all means it,
        // unambiguously, in both directions).
        fn native_prot_to_win(prot: i32) -> u32 {
            let (r, w, x) = (
                prot & PROT_READ != 0,
                prot & PROT_WRITE != 0,
                prot & PROT_EXEC != 0,
            );
            match (x, w, r) {
                (true, true, _) => PAGE_EXECUTE_READWRITE,
                (true, false, true) => PAGE_EXECUTE_READ,
                (true, false, false) => PAGE_EXECUTE,
                (false, true, _) => PAGE_READWRITE,
                (false, false, true) => PAGE_READONLY,
                (false, false, false) => PAGE_NOACCESS,
            }
        }

        // The one real VMA (`/proc/self/maps` line) containing
        // `addr`, as `(start, end, native PROT_* bits)` - real,
        // kernel-ground-truth geometry and protection (the same
        // parse this crate's own `perms_at` test helper already
        // trusts), not a guess. Confined to addresses under 4 GiB,
        // since every mapping this whole loader ever makes is an
        // `mmap32bit`/`mmap32bit_at` mapping there (confirmed in
        // `tequila_abi32::trampoline`'s own doc) - a 64-bit host
        // library, heap, or stack mapping at a real address no
        // 32-bit guest pointer could ever name is never mistaken for
        // guest memory. `None` means nothing real is mapped there at
        // all.
        fn real_vma_containing(addr: u32) -> Option<(u32, u32, i32)> {
            let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
            for line in maps.lines() {
                let mut fields = line.split_whitespace();
                let range = fields.next()?;
                let perms = fields.next()?;
                let (start, end) = range.split_once('-')?;
                let start = u64::from_str_radix(start, 16).ok()?;
                let end = u64::from_str_radix(end, 16).ok()?;
                if start >= 0x1_0000_0000 || !(start..end).contains(&u64::from(addr)) {
                    continue;
                }
                let bytes = perms.as_bytes();
                let mut prot = 0;
                if bytes.first() == Some(&b'r') {
                    prot |= PROT_READ;
                }
                if bytes.get(1) == Some(&b'w') {
                    prot |= PROT_WRITE;
                }
                if bytes.get(2) == Some(&b'x') {
                    prot |= PROT_EXEC;
                }
                return Some((start as u32, end as u32, prot));
            }
            None
        }

        // The real start of the nearest mapped VMA above `addr`,
        // under 4 GiB - the real upper bound of a `MEM_FREE` region's
        // own `RegionSize` (confirmed against Wine's own
        // `dlls/ntdll/unix/virtual.c`'s `get_memory_region_size`,
        // which reports exactly this: the next real view's own base,
        // or the address space's own ceiling when there is none).
        // `None` means nothing real is mapped above `addr` at all
        // below 4 GiB, so the caller falls back to that same ceiling
        // itself (`MAX_APP_ADDRESS_CEILING`).
        fn next_real_vma_start_after(addr: u32) -> Option<u32> {
            let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
            let mut best: Option<u64> = None;
            for line in maps.lines() {
                let range = line.split_whitespace().next()?;
                let (start, _) = range.split_once('-')?;
                let start = u64::from_str_radix(start, 16).ok()?;
                if start >= 0x1_0000_0000 || start <= u64::from(addr) {
                    continue;
                }
                best = Some(best.map_or(start, |b| b.min(start)));
            }
            best.map(|b| b as u32)
        }

        // `VirtualQuery`/`VirtualQueryEx`'s own real
        // `MEMORY_BASIC_INFORMATION` - see `bind_standard_heap`'s own
        // doc for the real Wine source this whole shape is confirmed
        // against, and the one named gap (`AllocationBase`/
        // `AllocationProtect`) it could not close. Writes the real
        // 32-bit struct layout (`BaseAddress`, `AllocationBase`,
        // `AllocationProtect`, `RegionSize`, `State`, `Protect`,
        // `Type` - seven `u32` words, 28 bytes total, confirmed
        // against MinGW's own `winnt.h`) at `out`, and returns
        // `MEMORY_BASIC_INFORMATION_SIZE`, real `VirtualQuery`'s own
        // documented success return (the real byte count written,
        // always this struct's own fixed size whenever it succeeds
        // at all).
        fn fill_memory_basic_information(
            sizes: &Mutex<HashMap<u32, (usize, u32)>>,
            addr: u32,
            out: u32,
        ) -> u32 {
            let base = addr & !(PAGE_SIZE as u32 - 1);
            let tracked = sizes
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .find(|(&region_base, &(len, _))| {
                    (region_base..region_base + len as u32).contains(&base)
                })
                .map(|(&region_base, &(len, protect))| (region_base, len as u32, protect));

            let (region_base, region_len, win_protect, state, ty) =
                if let Some((region_base, region_len, protect)) = tracked {
                    (region_base, region_len, protect, MEM_COMMIT, MEM_PRIVATE)
                } else if let Some((start, end, native_prot)) = real_vma_containing(base) {
                    (
                        start,
                        end - start,
                        native_prot_to_win(native_prot),
                        MEM_COMMIT,
                        MEM_PRIVATE,
                    )
                } else {
                    let end = next_real_vma_start_after(base).unwrap_or(MAX_APP_ADDRESS_CEILING);
                    (base, end - base, 0, MEM_FREE, 0)
                };

            let (alloc_base, alloc_protect, protect) = if state == MEM_FREE {
                (0u32, 0u32, PAGE_NOACCESS)
            } else {
                (region_base, win_protect, win_protect)
            };

            // Safety: guest pointer, `MEMORY_BASIC_INFORMATION_SIZE`
            // bytes, this loader's usual trusted-pointer contract;
            // `VirtualQuery`/`VirtualQueryEx` below only ever call
            // this once `dwLength` has already been checked to cover
            // the whole struct.
            unsafe {
                let p = out as usize as *mut u32;
                p.write(region_base);
                p.add(1).write(alloc_base);
                p.add(2).write(alloc_protect);
                p.add(3).write(region_len);
                p.add(4).write(state);
                p.add(5).write(protect);
                p.add(6).write(ty);
            }
            MEMORY_BASIC_INFORMATION_SIZE
        }

        // Every live VirtualAlloc/HeapAlloc mapping's own real length
        // and current real Win32 protection flags, by address - the
        // length is the only way to later give munmap32 the exact
        // `len` it requires, since neither VirtualFree nor HeapFree is
        // ever told it on real Windows either; the protection is
        // `VirtualProtect`'s own real `lpflOldProtect` value, which a
        // guest can genuinely read back and act on (real installers'
        // own runtime support code does, e.g. before a CPU-feature
        // probe that deliberately writes to executable memory).
        let sizes: Arc<Mutex<HashMap<u32, (usize, u32)>>> = Arc::new(Mutex::new(HashMap::new()));

        let for_valloc = Arc::clone(&sizes);
        self.bind("KERNEL32.dll", "VirtualAlloc", 4, move |args| {
            let requested = args[1] as usize;
            if requested == 0 {
                return 0;
            }
            let len = requested.next_multiple_of(PAGE_SIZE);
            let prot = win_prot_to_native(args[3]);
            let base = mmap32bit_at(args[0] as usize, len, prot);
            for_valloc
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(base as u32, (len, args[3]));
            base as u32
        });
        let for_vfree = Arc::clone(&sizes);
        self.bind("KERNEL32.dll", "VirtualFree", 3, move |args| {
            if args[2] & MEM_RELEASE == 0 {
                return 1; // MEM_DECOMMIT: a deliberate no-op, see this method's own doc.
            }
            let Some((len, _)) = for_vfree
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&args[0])
            else {
                return 0; // Not an address this table ever handed out.
            };
            // Safety: `len` is the exact length this same table
            // recorded when `VirtualAlloc` made this mapping; nothing
            // else in this process can still be using it, the same
            // trust real `VirtualFree` places in its caller.
            u32::from(unsafe { munmap32(args[0] as usize, len) })
        });

        let for_vprotect = Arc::clone(&sizes);
        self.bind("KERNEL32.dll", "VirtualProtect", 4, move |args| {
            let addr = args[0];
            let requested_size = args[1] as usize;
            let new_protect = args[2];
            let old_protect_ptr = args[3];
            let mut st = for_vprotect.lock().unwrap_or_else(|p| p.into_inner());
            let Some(&(len, old_protect)) = st.get(&addr) else {
                return 0; // Not a region this table itself ever handed out.
            };
            if requested_size == 0 || requested_size > len {
                return 0;
            }
            // Safety: `addr..addr + len` is this same table's own
            // tracked `VirtualAlloc` mapping, still live.
            if !mprotect32(addr as usize, len, win_prot_to_native(new_protect)) {
                return 0;
            }
            st.insert(addr, (len, new_protect));
            if old_protect_ptr != 0 {
                // Safety: guest pointer, this loader's usual trusted-
                // pointer contract.
                unsafe { (old_protect_ptr as usize as *mut u32).write(old_protect) };
            }
            1
        });

        self.bind("KERNEL32.dll", "GetProcessHeap", 0, move |_args| PROCESS_HEAP);

        let for_vquery = Arc::clone(&sizes);
        let for_vqueryex = Arc::clone(&sizes);
        let for_halloc = Arc::clone(&sizes);
        self.bind("KERNEL32.dll", "HeapAlloc", 3, move |args| {
            let requested = (args[2] as usize).max(1);
            let len = requested.next_multiple_of(PAGE_SIZE);
            let base = mmap32bit(len, PROT_READ | PROT_WRITE);
            for_halloc
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(base as u32, (len, PAGE_READWRITE));
            base as u32
        });
        self.bind("KERNEL32.dll", "HeapFree", 3, move |args| {
            let Some((len, _)) = sizes.lock().unwrap_or_else(|p| p.into_inner()).remove(&args[2])
            else {
                return 0;
            };
            // Safety: as `VirtualFree` above.
            u32::from(unsafe { munmap32(args[2] as usize, len) })
        });

        // Opaque handles `HeapCreate` hands out - real, unique, never
        // confused with `GetProcessHeap`'s own fixed `1` (that value
        // is never inserted here, so `HeapDestroy` on it, or on any
        // handle this table never created, fails with no special
        // case needed - the same real Windows refusal either way,
        // confirmed against Wine's own `RtlDestroyHeap` call), but
        // otherwise pure identifiers: `HeapAlloc`/`HeapFree` above
        // already ignore *which* heap handle they're given (every
        // allocation is its own independently freeable mapping
        // regardless), so a "private heap" here has no real footprint
        // of its own beyond being a handle that is, or is not, still
        // live.
        let heap_handles: Arc<Mutex<std::collections::HashSet<u32>>> =
            Arc::new(Mutex::new(std::collections::HashSet::new()));
        let next_heap_handle = Arc::new(Mutex::new(0x9000_0000u32));
        let for_hcreate = Arc::clone(&heap_handles);
        self.bind("KERNEL32.dll", "HeapCreate", 3, move |_args| {
            let mut n = next_heap_handle.lock().unwrap_or_else(|p| p.into_inner());
            let handle = *n;
            *n += 0x10;
            for_hcreate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(handle);
            handle
        });
        self.bind("KERNEL32.dll", "HeapDestroy", 1, move |args| {
            u32::from(
                heap_handles
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&args[0]),
            )
        });

        self.bind("KERNEL32.dll", "VirtualQuery", 3, move |args| {
            if (args[2] as usize) < MEMORY_BASIC_INFORMATION_SIZE as usize {
                return 0; // dwLength too small - real STATUS_INFO_LENGTH_MISMATCH.
            }
            fill_memory_basic_information(&for_vquery, args[0], args[1])
        });
        self.bind("KERNEL32.dll", "VirtualQueryEx", 4, move |args| {
            if args[0] != GENERIC_HANDLE_MINUS_1
                || (args[3] as usize) < MEMORY_BASIC_INFORMATION_SIZE as usize
            {
                return 0; // Another real process - a genuine gap, see this method's own doc.
            }
            fill_memory_basic_information(&for_vqueryex, args[1], args[2])
        });
    }

    /// Binds `KERNEL32.dll`'s `CreateFileA`/`ReadFile`/`CloseHandle` -
    /// real file I/O, through the real `open(2)`/`read(2)`/`close(2)`
    /// syscalls, completing the open/read/write/close set that
    /// `bind_standard_console_output`'s `WriteFile` started (that
    /// method's own `WriteFile` binding only ever worked against the
    /// two fixed handles `GetStdHandle` hands out *before* this
    /// method exists; binding this alongside it lets the same
    /// `WriteFile` call also write to a handle `CreateFileA` returns,
    /// since a handle value here already *is* a real fd, the same
    /// identity `GetStdHandle`'s own `1`/`2` rely on - no separate
    /// handle table to keep in sync).
    ///
    /// `CreateFileA`'s `lpFileName` is read as a real NUL-terminated
    /// guest string (the same trust in guest-supplied pointers this
    /// whole loader already places elsewhere); `dwDesiredAccess`'s
    /// `GENERIC_READ`/`GENERIC_WRITE` bits map to `O_RDONLY` (neither,
    /// or `GENERIC_READ` alone), `O_WRONLY` (`GENERIC_WRITE` alone),
    /// or `O_RDWR` (both together), and `dwCreationDisposition` to the real
    /// `O_CREAT`/`O_EXCL`/`O_TRUNC` combination matching each of
    /// `CREATE_NEW`/`CREATE_ALWAYS`/`OPEN_EXISTING`/`OPEN_ALWAYS`/
    /// `TRUNCATE_EXISTING`'s own real-Windows semantics; a newly
    /// created file gets real mode `0o644` - an honest default, not
    /// an attempt to model real Windows's own ACL-based permissions,
    /// which this loader does not implement at all. Failure (a
    /// negative real fd) resumes with `INVALID_HANDLE_VALUE`, real
    /// `CreateFileA`'s own failure return. `CreateFileW` is the
    /// identical real `open(2)` behind a real UTF-16LE decode (this
    /// module's own shared [`read_wide_string`]) instead of a direct
    /// guest `CStr` read - the same `open_flags` helper computes both
    /// bindings' own real flags, so the two can never drift apart.
    ///
    /// `ReadFile` is `WriteFile`'s mirror image: a real `read(2)` into
    /// the guest's own buffer, with the real byte count stored at
    /// `lpNumberOfBytesRead` when that pointer is non-null.
    ///
    /// `CloseHandle` is a real `close(2)` - except on fd `1`/`2`,
    /// deliberately never closed here: those numbers are this whole
    /// *host* process's own real stdout/stderr, shared with
    /// everything else running in it (this test binary's own output
    /// included), not a resource `CreateFileA` ever handed this
    /// particular guest - closing them for real would be a
    /// process-wide side effect no guest action should be able to
    /// cause, not a per-guest one; `CloseHandle` tells the guest it
    /// succeeded regardless, since from the guest's own point of view
    /// (real Windows's `CloseHandle` on a real std handle really does
    /// close it) nothing distinguishes this from success.
    ///
    /// `SetFilePointerEx`'s `liDistanceToMove` is a real 8-byte
    /// `LARGE_INTEGER` passed *by value* - on real 32-bit stdcall,
    /// that means two consecutive stack slots (`LowPart` then
    /// `HighPart`, the struct's own real field order), not a pointer -
    /// confirmed against MinGW's own `winnt.h` layout, not assumed.
    /// `dwMoveMethod`'s `FILE_BEGIN`/`FILE_CURRENT`/`FILE_END` map
    /// directly onto a real `lseek(2)`'s own `SEEK_SET`/`SEEK_CUR`/
    /// `SEEK_END` (confirmed against Wine's own
    /// `dlls/kernelbase/file.c`: real `SetFilePointerEx` itself
    /// computes the identical "distance from begin/current/end"
    /// position `lseek` already does, then rejects a negative result -
    /// exactly `lseek`'s own real `EINVAL` behavior, so one real
    /// syscall does the whole job) - any other `dwMoveMethod` resumes
    /// with `FALSE` without calling `lseek` at all, real Windows's own
    /// `ERROR_INVALID_PARAMETER` path (no last-error integration, the
    /// same named gap every other binding here already has). The new
    /// position is stored at `lpNewFilePointer` only on success, and
    /// only when that pointer is non-null - real `SetFilePointerEx`'s
    /// own documented convention.
    ///
    /// `GetFileAttributesW` asks a real `stat(2)` (via the `libc` crate,
    /// this loader's own established way to trust a real struct layout
    /// rather than hand-declare one - see `GetLocalTime`'s own `tm`)
    /// and reports `FILE_ATTRIBUTE_DIRECTORY` or `FILE_ATTRIBUTE_NORMAL`
    /// from the real `S_IFDIR` bit, `FILE_ATTRIBUTE_READONLY` added
    /// when the real owner-write bit is clear - an honest approximation
    /// of real Windows's own separate, ACL-based read-only bit, which
    /// this loader has no other model of at all (the same gap
    /// `CreateFileA`'s own doc already names for file creation). A
    /// failed `stat` (the file genuinely does not exist, most commonly)
    /// resumes with `INVALID_FILE_ATTRIBUTES`, real
    /// `GetFileAttributesW`'s own failure return.
    ///
    /// `CreateDirectoryW`/`RemoveDirectoryW`/`DeleteFileW` are real
    /// `mkdir(2)`/`rmdir(2)`/`unlink(2)` calls against the same decoded
    /// wide path `CreateFileW`/`GetFileAttributesW` already use - a
    /// real `mkdir` already refuses an existing path
    /// (`ERROR_ALREADY_EXISTS`'s own real cause, `EEXIST`), a real
    /// `rmdir` already refuses a non-directory, and a real `unlink`
    /// already refuses a directory (`EISDIR`) - exactly the
    /// restrictions real `CreateDirectoryW`'s own `FILE_CREATE`
    /// disposition and real `RemoveDirectoryW`/`DeleteFileW`'s own
    /// `FILE_DIRECTORY_FILE`/`FILE_NON_DIRECTORY_FILE` flags enforce
    /// (confirmed against Wine's own `dlls/kernelbase/file.c`), so one
    /// real syscall each does the whole job without this loader
    /// separately checking any of it. A new directory gets real mode
    /// `0o755` - the directory counterpart of `CreateFileA`'s own
    /// honest `0o644` default, not an attempt at real Windows ACLs.
    ///
    /// `SetEndOfFile` truncates or extends the file to its handle's
    /// own *current* real file position - not a separate length
    /// argument, since real `SetEndOfFile` has none (confirmed against
    /// Wine's own `dlls/kernelbase/file.c`: it queries
    /// `FilePositionInformation`, i.e. exactly where this loader's own
    /// `SetFilePointerEx`/`CreateFileA`/`CreateFileW` already leave the
    /// real fd's offset, then sets `FileEndOfFileInformation` to that
    /// same value) - a real `lseek(fd, 0, SEEK_CUR)` query followed by
    /// a real `ftruncate(2)` to that position, not a guess.
    ///
    /// `GetFileSizeEx` is a real `fstat(2)` (via the `libc` crate, the
    /// same trusted-struct-layout precedent `GetFileAttributesW`'s
    /// own doc already names), reporting the real `st_size` at
    /// `lpFileSize` - a real file's own actual size, not a guess,
    /// and a real, honest `FALSE` for a bad handle `fstat` itself
    /// rejects.
    ///
    /// `GetCurrentDirectoryW` reports this whole *host* process's own
    /// real current directory (`std::env::current_dir`), not a
    /// fabricated Windows-shaped path - this loader has no drive-
    /// letter/path-translation layer at all (`CreateFileW`'s own doc:
    /// a guest path reaches a real `open(2)` verbatim), so the real
    /// host's own current directory is the one genuinely correct
    /// answer: it is where this same loader's own relative-path
    /// `CreateFileW`/`CreateDirectoryW` calls already actually land,
    /// not a separate, inconsistent fiction. The real buffer-size-
    /// query convention (confirmed against Wine's own
    /// `dlls/ntdll/path.c` `RtlGetCurrentDirectory_U`, which real
    /// `GetCurrentDirectoryW` itself calls through to): a buffer
    /// genuinely too small resumes with the real required length
    /// *including* its NUL, without writing anything; a large enough
    /// one gets the real path plus its NUL, and resumes with the
    /// length *without* it.
    ///
    /// `GetSystemDirectoryW`/`GetSystemWindowsDirectoryW` report real
    /// Windows's own well-known, fixed path strings
    /// (`C:\Windows\System32`/`C:\Windows`) - not independently
    /// guessed (confirmed against Wine's own `dlls/kernelbase/file.c`
    /// `system_dir`/`windows_dir`, lower-cased there only as Wine's
    /// own convention; real Windows Setup itself capitalizes both,
    /// the form used here), through the identical real buffer-size
    /// convention `copy_filename` in that same file already uses -
    /// the same shape `GetCurrentDirectoryW` above already
    /// implements, confirmed to reduce to the identical comparison
    /// and return values in both real functions. These two report
    /// the real, correct string regardless of whether this loader's
    /// own total lack of a path-translation layer could actually
    /// resolve anything under it yet - a separate, already-named gap,
    /// not a reason to report a wrong string here.
    ///
    /// `GetTempPathW` reports this same real host's own temp
    /// directory (`std::env::temp_dir`, which itself honors `TMPDIR`
    /// on a real POSIX host the same way real Windows honors `TMP`/
    /// `TEMP`) with a trailing separator, through the same real
    /// buffer-size convention as `GetCurrentDirectoryW` above
    /// (confirmed against Wine's own `GetTempPathW`, which computes
    /// that exact shape: required length *with* its NUL when too
    /// small, the real length *without* it once copied) - a real
    /// path, not a fabricated Windows-shaped one, for the same
    /// already-named reason `GetCurrentDirectoryW` gives.
    ///
    /// `GetDriveTypeW` always reports `DRIVE_FIXED` - this loader has
    /// no drive-letter concept at all (see `GetCurrentDirectoryW`
    /// above), so every real path always lands on the one real fixed
    /// disk backing the host, regardless of the string it was asked
    /// about.
    ///
    /// `GetDiskFreeSpaceW` reports this same real host filesystem's
    /// own actual free space, via a real `statvfs(2)` on the given
    /// root path (or this loader's own real current directory, the
    /// same one `GetCurrentDirectoryW` reports, when given `NULL` or
    /// an empty string - real Windows's own "current drive" case) -
    /// not fabricated numbers. POSIX has no real "cluster" concept at
    /// all, so `SectorsPerCluster` is honestly fixed at `1`, making
    /// one real filesystem block the same thing as one reported
    /// "cluster" - a named simplification of a concept this loader's
    /// own host genuinely does not have, not a guess at real
    /// Windows's own (meaningless here) cluster size.
    ///
    /// `GetFullPathNameW` is real Windows's own documented *purely
    /// lexical* contract - it never touches the filesystem at all, so
    /// this is a real, confirmed algorithm, not Wine-source-dependent:
    /// an already-absolute path (this loader's own real paths are
    /// POSIX ones starting with `/`, per `GetCurrentDirectoryW`'s own
    /// gap above, not drive-letter ones) is normalized as-is; a
    /// relative one is joined onto this same real current directory
    /// first. Either way, every real `.`/`..` component is then
    /// collapsed lexically (a leading `..` past the real root simply
    /// stays at the root, same as real Windows). `lpFilePart`, when
    /// given, comes back pointing just past the result's own last
    /// real separator - `NULL` only for the degenerate real-root
    /// case, which has none.
    pub fn bind_standard_file_io(&mut self) {
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CREATE_NEW: u32 = 1;
        const CREATE_ALWAYS: u32 = 2;
        const OPEN_ALWAYS: u32 = 4;
        const TRUNCATE_EXISTING: u32 = 5;
        const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;
        const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
        const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
        const FILE_BEGIN: u32 = 0;
        const FILE_CURRENT: u32 = 1;
        const FILE_END: u32 = 2;

        fn open_flags(access: u32, disposition: u32) -> i32 {
            const GENERIC_READ: u32 = 0x8000_0000;
            let mut flags = match (access & GENERIC_READ != 0, access & GENERIC_WRITE != 0) {
                (true, true) => O_RDWR,
                (false, true) => O_WRONLY,
                (_, false) => O_RDONLY,
            };
            flags |= match disposition {
                CREATE_NEW => O_CREAT | O_EXCL,
                CREATE_ALWAYS => O_CREAT | O_TRUNC,
                OPEN_ALWAYS => O_CREAT,
                TRUNCATE_EXISTING => O_TRUNC,
                _ => 0, // OPEN_EXISTING, and anything else this loader doesn't recognize.
            };
            flags
        }

        self.bind("KERNEL32.dll", "CreateFileA", 7, |args| {
            let path_ptr = args[0] as usize as *const i8;
            // Safety: the guest's own NUL-terminated string, the same
            // trust this loader already places in guest pointers.
            let path = unsafe { std::ffi::CStr::from_ptr(path_ptr) };
            let flags = open_flags(args[1], args[4]);

            // Safety: `path`'s pointer is only used for the duration
            // of this real `open(2)` call.
            let fd = unsafe { open(path.as_ptr(), flags, 0o644) };
            if fd < 0 {
                INVALID_HANDLE_VALUE
            } else {
                fd as u32
            }
        });

        self.bind("KERNEL32.dll", "CreateFileW", 7, |args| {
            let path = read_wide_string(args[0]);
            let Ok(cpath) = std::ffi::CString::new(path) else {
                return INVALID_HANDLE_VALUE; // an embedded NUL: no real path can contain one either.
            };
            let flags = open_flags(args[1], args[4]);

            // Safety: `cpath` is a real, NUL-terminated C string, live
            // for this real `open(2)` call's own duration.
            let fd = unsafe { open(cpath.as_ptr(), flags, 0o644) };
            if fd < 0 {
                INVALID_HANDLE_VALUE
            } else {
                fd as u32
            }
        });

        self.bind("KERNEL32.dll", "SetFilePointerEx", 5, |args| {
            let fd = args[0] as i32;
            let distance = (args[1] as u64 | ((args[2] as u64) << 32)) as i64;
            let out_ptr = args[3];
            let whence = match args[4] {
                FILE_BEGIN => libc::SEEK_SET,
                FILE_CURRENT => libc::SEEK_CUR,
                FILE_END => libc::SEEK_END,
                _ => return 0, // real ERROR_INVALID_PARAMETER path - see this method's own doc.
            };
            // Safety: `fd` is a real fd this table's own `CreateFileA`/
            // `CreateFileW` handed out, or garbage - `lseek` on
            // garbage just fails, the ordinary case this loader's
            // return value already distinguishes.
            let new_pos = unsafe { lseek(fd, distance, whence) };
            if new_pos < 0 {
                return 0;
            }
            if out_ptr != 0 {
                // Safety: `out_ptr` is the caller's own
                // `lpNewFilePointer`, a real guest `LARGE_INTEGER`.
                unsafe { (out_ptr as usize as *mut i64).write(new_pos) };
            }
            1
        });

        self.bind("KERNEL32.dll", "GetFileAttributesW", 1, |args| {
            let path = read_wide_string(args[0]);
            let Ok(cpath) = std::ffi::CString::new(path) else {
                return INVALID_FILE_ATTRIBUTES; // as CreateFileW above.
            };
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // Safety: `cpath` is a real, NUL-terminated C string, live
            // for this call's own duration; `st` is a real, writable
            // `libc::stat` this call owns.
            if unsafe { libc::stat(cpath.as_ptr(), std::ptr::addr_of_mut!(st)) } != 0 {
                return INVALID_FILE_ATTRIBUTES;
            }
            let mut attrs = if st.st_mode & libc::S_IFMT == libc::S_IFDIR {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            };
            if st.st_mode & 0o200 == 0 {
                attrs |= FILE_ATTRIBUTE_READONLY;
            }
            attrs
        });

        self.bind("KERNEL32.dll", "CreateDirectoryW", 2, |args| {
            let path = read_wide_string(args[0]);
            let Ok(cpath) = std::ffi::CString::new(path) else {
                return 0; // as CreateFileW above.
            };
            // Safety: `cpath` is a real, NUL-terminated C string, live
            // for this real `mkdir(2)` call's own duration.
            u32::from(unsafe { mkdir(cpath.as_ptr(), 0o755) } == 0)
        });

        self.bind("KERNEL32.dll", "RemoveDirectoryW", 1, |args| {
            let path = read_wide_string(args[0]);
            let Ok(cpath) = std::ffi::CString::new(path) else {
                return 0;
            };
            // Safety: as CreateDirectoryW above, for a real `rmdir(2)`.
            u32::from(unsafe { rmdir(cpath.as_ptr()) } == 0)
        });

        self.bind("KERNEL32.dll", "DeleteFileW", 1, |args| {
            let path = read_wide_string(args[0]);
            let Ok(cpath) = std::ffi::CString::new(path) else {
                return 0;
            };
            // Safety: as CreateDirectoryW above, for a real `unlink(2)`.
            u32::from(unsafe { unlink(cpath.as_ptr()) } == 0)
        });

        self.bind("KERNEL32.dll", "SetEndOfFile", 1, |args| {
            let fd = args[0] as i32;
            // Safety: `fd` is a real fd this table's own `CreateFileA`/
            // `CreateFileW` handed out, or garbage - both calls below
            // just fail on garbage, the ordinary case this loader's
            // return value already distinguishes.
            let pos = unsafe { lseek(fd, 0, libc::SEEK_CUR) };
            if pos < 0 {
                return 0;
            }
            u32::from(unsafe { ftruncate(fd, pos) } == 0)
        });

        self.bind("KERNEL32.dll", "ReadFile", 5, |args| {
            let fd = args[0] as i32;
            let buffer = args[1] as usize as *mut std::ffi::c_void;
            let len = args[2] as usize;
            // Safety: the guest's own buffer, the same trust
            // `WriteFile` already places in its own buffer argument.
            let n = unsafe { read(fd, buffer, len) };
            if args[3] != 0 {
                let out = args[3] as usize as *mut u32;
                // Safety: as above - trusting the guest's own pointer.
                unsafe { out.write(n.max(0) as u32) };
            }
            u32::from(n >= 0)
        });

        self.bind("KERNEL32.dll", "CloseHandle", 1, |args| {
            let fd = args[0] as i32;
            if fd == 1 || fd == 2 {
                return 1; // See this method's own doc: never really closed.
            }
            // Safety: a real fd this same table's `CreateFileA`
            // handed out, or garbage - `close(2)` on garbage just
            // fails (EBADF), the ordinary case this loader's return
            // value already distinguishes.
            u32::from(unsafe { close(fd) } == 0)
        });

        self.bind("KERNEL32.dll", "GetFileSizeEx", 2, |args| {
            let fd = args[0] as i32;
            let out = args[1];
            if out == 0 {
                return 0;
            }
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // Safety: `st` is freshly zeroed, `fstat` fills it in on success.
            if unsafe { libc::fstat(fd, std::ptr::addr_of_mut!(st)) } != 0 {
                return 0;
            }
            // Safety: `out` is the caller's own real guest `PLARGE_INTEGER`, 8 bytes.
            unsafe { (out as usize as *mut i64).write(st.st_size) };
            1
        });

        self.bind("KERNEL32.dll", "GetCurrentDirectoryW", 2, |args| {
            let buflen = args[0];
            let buf = args[1];
            let Ok(cwd) = std::env::current_dir() else {
                return 0;
            };
            let wide: Vec<u16> = cwd.to_string_lossy().encode_utf16().collect();
            let len = wide.len() as u32;
            if buf != 0 && buflen > len {
                // Safety: `buf` is the caller's own real guest buffer,
                // `buflen` real `u16`s long, already confirmed large
                // enough above.
                unsafe {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
                    (buf as usize as *mut u16).add(wide.len()).write(0);
                }
                len
            } else {
                len + 1 // Real "too small" path - see this method's own doc.
            }
        });

        fn copy_fixed_path(name: &str, buf: u32, buflen: u32) -> u32 {
            let wide: Vec<u16> = name.encode_utf16().collect();
            let len = wide.len() as u32;
            if buf != 0 && buflen > len {
                // Safety: as `GetCurrentDirectoryW` above.
                unsafe {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
                    (buf as usize as *mut u16).add(wide.len()).write(0);
                }
                len
            } else {
                len + 1
            }
        }

        self.bind("KERNEL32.dll", "GetSystemDirectoryW", 2, |args| {
            copy_fixed_path("C:\\Windows\\System32", args[0], args[1])
        });
        self.bind("KERNEL32.dll", "GetSystemWindowsDirectoryW", 2, |args| {
            copy_fixed_path("C:\\Windows", args[0], args[1])
        });

        self.bind("KERNEL32.dll", "GetTempPathW", 2, |args| {
            let Ok(dir) = std::env::temp_dir().into_os_string().into_string() else {
                return 0;
            };
            let mut path = dir;
            if !path.ends_with('/') {
                path.push('/');
            }
            // Real `GetTempPathW(nBufferLength, lpBuffer)` takes the
            // length *first*, the reverse of `GetSystemDirectoryW`'s
            // own `(lpBuffer, uSize)` order (confirmed against
            // MinGW's own `fileapi.h`/`sysinfoapi.h`).
            copy_fixed_path(&path, args[1], args[0])
        });

        self.bind("KERNEL32.dll", "GetDriveTypeW", 1, |_args| {
            const DRIVE_FIXED: u32 = 3;
            DRIVE_FIXED
        });

        self.bind("KERNEL32.dll", "GetDiskFreeSpaceW", 5, |args| {
            let decoded = read_wide_string(args[0]);
            let path = if decoded.is_empty() { "." } else { decoded.as_str() };
            let c_path = match std::ffi::CString::new(path) {
                Ok(c) => c,
                Err(_) => return 0,
            };
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            // Safety: `st` is freshly zeroed, `statvfs` fills it in on success.
            if unsafe { libc::statvfs(c_path.as_ptr(), std::ptr::addr_of_mut!(st)) } != 0 {
                return 0;
            }
            // Safety: every output pointer below is the caller's own
            // real guest `LPDWORD`, 4 bytes, or `NULL` (real Windows
            // allows any of these four to be omitted).
            unsafe {
                if args[1] != 0 {
                    (args[1] as usize as *mut u32).write(1);
                }
                if args[2] != 0 {
                    (args[2] as usize as *mut u32).write(st.f_frsize as u32);
                }
                if args[3] != 0 {
                    (args[3] as usize as *mut u32).write(st.f_bavail as u32);
                }
                if args[4] != 0 {
                    (args[4] as usize as *mut u32).write(st.f_blocks as u32);
                }
            }
            1
        });

        // `GetVolumeInformationW` - a real installer import. Reports
        // the volume as unlabeled (an empty name - no real label
        // exists to report), `NTFS` as its filesystem name - the same
        // plausible-Windows-typical answer `GetDriveTypeW`'s own
        // `DRIVE_FIXED` already commits to over this host's real
        // mount's own filesystem, since a guest that branches on
        // filesystem *name* (vs. the real capability queries
        // `GetDiskFreeSpaceW` above already answers honestly) is
        // almost always checking for NTFS-typical behavior, not
        // literally introspecting this host - and the matching real
        // `FILE_CASE_SENSITIVE_SEARCH`/`FILE_CASE_PRESERVED_NAMES`/
        // `FILE_UNICODE_ON_DISK`/`FILE_PERSISTENT_ACLS` flag set NTFS
        // itself reports (confirmed against MinGW's own `winnt.h`),
        // a genuine maximum component length of `255` (also this
        // host's own real `ext4`/most-Linux-filesystem `NAME_MAX`, not
        // only an NTFS fact), and a fixed, openly synthetic volume
        // serial number — the same named-fiction precedent
        // `bind_standard_process_info`'s own `GetCommandLineA`/`W`
        // placeholder already establishes, since no real Windows
        // volume was ever formatted here to have a real one.
        self.bind("KERNEL32.dll", "GetVolumeInformationW", 8, |args| {
            const SYNTHETIC_VOLUME_SERIAL: u32 = 0x1234_5678;
            const MAX_COMPONENT_LENGTH: u32 = 255;
            const FILE_CASE_SENSITIVE_SEARCH: u32 = 0x0000_0001;
            const FILE_CASE_PRESERVED_NAMES: u32 = 0x0000_0002;
            const FILE_UNICODE_ON_DISK: u32 = 0x0000_0004;
            const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;

            let (vol_buf, vol_len, serial, max_component, fs_flags, fs_buf, fs_len) =
                (args[1], args[2], args[3], args[4], args[5], args[6], args[7]);

            if vol_buf != 0 {
                if vol_len == 0 {
                    return 0; // No real room for even a lone NUL.
                }
                // Safety: the caller's own real guest buffer, `vol_len`
                // real `u16`s long - an empty label always fits.
                unsafe { (vol_buf as usize as *mut u16).write(0) };
            }
            // Safety: every output pointer below is the caller's own
            // real guest `LPDWORD`, 4 bytes, or `NULL` (real Windows
            // allows each to be omitted).
            unsafe {
                if serial != 0 {
                    (serial as usize as *mut u32).write(SYNTHETIC_VOLUME_SERIAL);
                }
                if max_component != 0 {
                    (max_component as usize as *mut u32).write(MAX_COMPONENT_LENGTH);
                }
                if fs_flags != 0 {
                    (fs_flags as usize as *mut u32).write(
                        FILE_CASE_SENSITIVE_SEARCH
                            | FILE_CASE_PRESERVED_NAMES
                            | FILE_UNICODE_ON_DISK
                            | FILE_PERSISTENT_ACLS,
                    );
                }
            }
            if fs_buf != 0 {
                let name: Vec<u16> = "NTFS\0".encode_utf16().collect();
                if (fs_len as usize) < name.len() {
                    return 0; // Real "buffer too small" failure path.
                }
                // Safety: the caller's own real guest buffer, `fs_len`
                // real `u16`s long, already confirmed large enough.
                unsafe {
                    std::ptr::copy_nonoverlapping(name.as_ptr(), fs_buf as usize as *mut u16, name.len());
                }
            }
            1
        });

        self.bind("KERNEL32.dll", "GetFullPathNameW", 4, |args| {
            let name_ptr = args[0];
            let buflen = args[1];
            let buf = args[2];
            let file_part = args[3];
            if name_ptr == 0 {
                return 0;
            }
            let input = read_wide_string(name_ptr).replace('\\', "/");

            let absolute = if input.starts_with('/') {
                input
            } else {
                let Ok(cwd) = std::env::current_dir() else {
                    return 0;
                };
                let cwd = cwd.to_string_lossy().replace('\\', "/");
                format!("{cwd}/{input}")
            };

            let mut components: Vec<&str> = Vec::new();
            for part in absolute.split('/') {
                match part {
                    "" | "." => {}
                    ".." => {
                        components.pop();
                    }
                    other => components.push(other),
                }
            }
            let result = format!("/{}", components.join("/"));

            let wide: Vec<u16> = result.encode_utf16().collect();
            let len = wide.len() as u32;
            if buf != 0 && buflen > len {
                // Safety: `buf` is the caller's own real guest buffer,
                // `buflen` real `u16`s long, already confirmed large
                // enough above.
                unsafe {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
                    (buf as usize as *mut u16).add(wide.len()).write(0);
                }
                if file_part != 0 {
                    // Safety: `file_part` is the caller's own real
                    // guest `LPWSTR*`, 4 bytes; the slash search below
                    // works in the same real UTF-16 units `wide`
                    // (and so `buf`) are addressed in, not UTF-8 bytes.
                    let part_offset = match wide.iter().rposition(|&u| u == u16::from(b'/')) {
                        Some(i) if i + 1 < wide.len() => (i + 1) as u32,
                        _ => 0, // The degenerate real-root case has no filename part.
                    };
                    let part_addr = if part_offset == 0 { 0 } else { buf + part_offset * 2 };
                    unsafe { (file_part as usize as *mut u32).write(part_addr) };
                }
                len
            } else {
                len + 1
            }
        });
    }

    /// Binds `KERNEL32.dll`'s `FindFirstFileW`/`FindClose` — deliberately
    /// not `FindNextFileW` (unneeded by this loader's own real ground
    /// truth, the `RootsMagic-12-Setup.exe` installer's own import
    /// table, which imports `FindFirstFileW`/`FindClose` but not
    /// `FindNextFileW` at all), so a real directory-enumeration
    /// continuation is a gap this loader's one real caller genuinely
    /// never exercises — `FindClose` here is a true no-op returning
    /// `TRUE` for any handle, not real per-search state this loader
    /// has no second call to ever resume.
    ///
    /// A pattern with no real DOS wildcard character (`*`/`?`) is
    /// looked up directly via a real `lstat(2)` on the literal path —
    /// real Windows's own documented behavior for a wildcard-free
    /// name. A pattern that has one is matched against every real
    /// entry a real `readdir(2)` of its directory gives, in whatever
    /// order that real call returns them — an honest, named gap
    /// (this is not guaranteed to be the same order real Windows's
    /// own enumeration would give), not a fabricated ordering — using
    /// the standard real DOS wildcard algorithm (`*` any real
    /// sequence, including none; `?` exactly one real character),
    /// case-folded the same real-ASCII-only way `CompareStringOrdinal`
    /// above already is. The first real match, if any, fills the
    /// result; no match is a real, honest `INVALID_HANDLE_VALUE`.
    ///
    /// `WIN32_FIND_DATAW` (confirmed 592 bytes against MinGW's own
    /// `minwinbase.h`: `dwFileAttributes` + 3×`FILETIME` + 2×`DWORD`
    /// file size + 2×`DWORD` reserved + a 260-`WCHAR` `cFileName` +
    /// a 14-`WCHAR` `cAlternateFileName`) is filled from that same
    /// real `lstat`: `dwFileAttributes` the identical real
    /// `S_IFDIR`/writable-bit logic `GetFileAttributesW` above
    /// already uses; `nFileSizeHigh`/`nFileSizeLow` the real `st_size`,
    /// split; `ftLastWriteTime`/`ftLastAccessTime` the real
    /// `st_mtime`/`st_atime`, converted to a real Win32 `FILETIME`
    /// (100ns intervals since 1601-01-01, the documented, confirmed
    /// `11_644_473_600`-second real epoch difference from Unix time).
    /// `ftCreationTime` uses `st_ctime` — an honest, named stand-in:
    /// most real POSIX filesystems track no true creation time at all
    /// without a separate `statx(2)` call this loader does not make,
    /// so the closest real inode-change time is used instead, not a
    /// fabricated value. `cAlternateFileName` (the real legacy 8.3
    /// short name) is left all-zero — this loader builds no real 8.3
    /// name at all, and an empty short name is itself a real,
    /// genuinely Windows-observable value (real NTFS with 8dot3
    /// generation disabled reports exactly this), not a clear
    /// fabrication.
    pub fn bind_standard_find_files(&mut self) {
        const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;
        const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
        const MAX_PATH: usize = 260;
        const FIND_DATA_SIZE: usize = 4 + 8 * 3 + 4 + 4 + 4 + 4 + MAX_PATH * 2 + 14 * 2;
        // The real Win32 epoch (1601-01-01) is this many seconds
        // before the real Unix epoch (1970-01-01) - a documented,
        // confirmed constant, not a guess.
        const UNIX_TO_FILETIME_EPOCH_SECONDS: i64 = 11_644_473_600;

        fn unix_to_filetime(secs: i64) -> u64 {
            ((secs + UNIX_TO_FILETIME_EPOCH_SECONDS) * 10_000_000).max(0) as u64
        }

        fn ascii_lower(b: u8) -> u8 {
            if b.is_ascii_uppercase() { b + (b'a' - b'A') } else { b }
        }

        fn dos_wildcard_match(name: &[u8], pattern: &[u8]) -> bool {
            let (mut ni, mut pi) = (0usize, 0usize);
            let mut backtrack: Option<(usize, usize)> = None;
            while ni < name.len() {
                if pi < pattern.len()
                    && (pattern[pi] == b'?' || ascii_lower(pattern[pi]) == ascii_lower(name[ni]))
                {
                    ni += 1;
                    pi += 1;
                } else if pi < pattern.len() && pattern[pi] == b'*' {
                    backtrack = Some((pi, ni));
                    pi += 1;
                } else if let Some((star_pi, star_ni)) = backtrack {
                    pi = star_pi + 1;
                    ni = star_ni + 1;
                    backtrack = Some((star_pi, ni));
                } else {
                    return false;
                }
            }
            while pi < pattern.len() && pattern[pi] == b'*' {
                pi += 1;
            }
            pi == pattern.len()
        }

        fn fill_find_data(out: u32, name: &str, st: &libc::stat) {
            let mut attrs = if st.st_mode & libc::S_IFMT == libc::S_IFDIR {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            };
            if st.st_mode & 0o200 == 0 {
                attrs |= FILE_ATTRIBUTE_READONLY;
            }
            let mut bytes = vec![0u8; FIND_DATA_SIZE];
            bytes[0..4].copy_from_slice(&attrs.to_le_bytes());
            let creation = unix_to_filetime(st.st_ctime);
            let access = unix_to_filetime(st.st_atime);
            let write = unix_to_filetime(st.st_mtime);
            bytes[4..12].copy_from_slice(&creation.to_le_bytes());
            bytes[12..20].copy_from_slice(&access.to_le_bytes());
            bytes[20..28].copy_from_slice(&write.to_le_bytes());
            let size = st.st_size as u64;
            bytes[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
            bytes[32..36].copy_from_slice(&((size & 0xFFFF_FFFF) as u32).to_le_bytes());
            let wide: Vec<u16> = name.encode_utf16().take(MAX_PATH - 1).collect();
            let name_off = 44;
            for (i, unit) in wide.iter().enumerate() {
                bytes[name_off + i * 2..name_off + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            // Safety: `out` is the caller's own real guest
            // `LPWIN32_FIND_DATAW`, `FIND_DATA_SIZE` bytes, this
            // loader's usual trusted-pointer contract.
            unsafe {
                std::slice::from_raw_parts_mut(out as usize as *mut u8, FIND_DATA_SIZE)
                    .copy_from_slice(&bytes);
            }
        }

        self.bind("KERNEL32.dll", "FindFirstFileW", 2, |args| {
            let path = read_wide_string(args[0]);
            let out = args[1];
            if path.is_empty() || out == 0 {
                return INVALID_HANDLE_VALUE;
            }
            let (dir, pattern) = match path.rfind('/') {
                Some(i) => (&path[..=i], &path[i + 1..]),
                None => ("", path.as_str()),
            };
            let has_wildcard = pattern.contains('*') || pattern.contains('?');

            if !has_wildcard {
                let Ok(cpath) = std::ffi::CString::new(path.as_str()) else {
                    return INVALID_HANDLE_VALUE;
                };
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // Safety: `cpath` is a real, NUL-terminated C string,
                // live for this call's own duration; `st` is a real,
                // writable `libc::stat` this call owns.
                if unsafe { libc::lstat(cpath.as_ptr(), std::ptr::addr_of_mut!(st)) } != 0 {
                    return INVALID_HANDLE_VALUE;
                }
                fill_find_data(out, pattern, &st);
                return 1; // This loader's one fixed, real FindFirstFileW handle - see this method's own doc.
            }

            let dir_for_scan = if dir.is_empty() { "." } else { &dir[..dir.len() - 1] };
            let Ok(entries) = std::fs::read_dir(dir_for_scan) else {
                return INVALID_HANDLE_VALUE;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if !dos_wildcard_match(name.as_bytes(), pattern.as_bytes()) {
                    continue;
                }
                let Ok(cpath) = std::ffi::CString::new(entry.path().to_string_lossy().into_owned())
                else {
                    continue;
                };
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // Safety: `cpath` is a real, NUL-terminated C string,
                // live for this call's own duration; `st` is a real,
                // writable `libc::stat` this call owns.
                if unsafe { libc::lstat(cpath.as_ptr(), std::ptr::addr_of_mut!(st)) } != 0 {
                    continue;
                }
                fill_find_data(out, name, &st);
                return 1;
            }
            INVALID_HANDLE_VALUE
        });

        self.bind("KERNEL32.dll", "FindClose", 1, |_args| 1);
    }

    /// Binds `KERNEL32.dll`'s whole `CRITICAL_SECTION` family -
    /// `InitializeCriticalSection`/`InitializeCriticalSectionAndSpinCount`,
    /// `EnterCriticalSection`/`TryEnterCriticalSection`,
    /// `LeaveCriticalSection`, `DeleteCriticalSection` - to a real,
    /// blocking, recursive mutual exclusion ([`RealCriticalSection`]),
    /// keyed by each section's own guest `lpCriticalSection` address
    /// in [`Imports::critical_sections`].
    ///
    /// This matters well beyond any fixture that calls these
    /// directly: several real C runtimes, MinGW's included, call
    /// `InitializeCriticalSection` during CRT startup to serialize
    /// their own heap allocator - a real guest's `main` never even
    /// running without it bound is a more realistic failure mode
    /// than a guest that calls these by name itself.
    ///
    /// `InitializeCriticalSection`/`InitializeCriticalSectionAndSpinCount`
    /// also zero the real 32-bit `RTL_CRITICAL_SECTION`'s own 24
    /// bytes at `lpCriticalSection` - not load-bearing for this
    /// loader's own real lock (which lives entirely in
    /// `critical_sections`, never read back out of those bytes), but
    /// a deterministic, documented value beats leaving whatever
    /// garbage the guest's own stack or `.bss` already held, on the
    /// chance something else ever inspects it.
    ///
    /// `EnterCriticalSection`/`TryEnterCriticalSection`/
    /// `LeaveCriticalSection` against a `lpCriticalSection` this
    /// table has no entry for (one a guest never actually ran through
    /// `InitializeCriticalSection`, or one already `Delete`d) fall
    /// back to the old no-op behavior rather than panicking or
    /// silently creating one - real Windows's own behavior on a
    /// section that was never properly initialized, or already torn
    /// down, is undefined too, and a graceful no-op is the same
    /// degrade-rather-than-crash choice this file already makes
    /// elsewhere for an unknown handle.
    ///
    /// Not modeled: `SpinCount` (real Windows only ever uses it to
    /// skip a handful of busy-wait spins before actually blocking, an
    /// optimization with no observable effect on correctness this
    /// loader needs to reproduce) and recursive ownership surviving a
    /// guest's own `DeleteCriticalSection`/reuse of the same address
    /// for an unrelated section without ever zeroing the old entry
    /// out of `critical_sections` first - `InitializeCriticalSection`
    /// unconditionally overwrites whatever was there, so a guest that
    /// does this correctly (real Windows requires it) sees a fresh,
    /// unheld section either way.
    pub fn bind_standard_critical_section(&mut self) {
        /// The real size of 32-bit Windows's own `RTL_CRITICAL_SECTION`:
        /// `DebugInfo`/`LockCount`/`RecursionCount`/`OwningThread`/
        /// `LockSemaphore`/`SpinCount`, six 4-byte fields.
        const CRITICAL_SECTION_BYTES: usize = 24;

        fn zero_critical_section(addr: u32) {
            let ptr = addr as usize as *mut u8;
            // Safety: the guest's own `CRITICAL_SECTION`-sized
            // buffer, the same trust this loader already places in
            // every other guest-supplied pointer.
            unsafe { std::ptr::write_bytes(ptr, 0, CRITICAL_SECTION_BYTES) };
        }

        let sections = Arc::clone(&self.critical_sections);
        self.bind("KERNEL32.dll", "InitializeCriticalSection", 1, move |args| {
            zero_critical_section(args[0]);
            sections
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(args[0], Arc::new(RealCriticalSection::new()));
            0
        });
        let sections = Arc::clone(&self.critical_sections);
        self.bind(
            "KERNEL32.dll",
            "InitializeCriticalSectionAndSpinCount",
            2,
            move |args| {
                zero_critical_section(args[0]);
                sections
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(args[0], Arc::new(RealCriticalSection::new()));
                1 // TRUE: this loader never fails to "initialize" one.
            },
        );
        let sections = Arc::clone(&self.critical_sections);
        self.bind("KERNEL32.dll", "EnterCriticalSection", 1, move |args| {
            let section = sections.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]).cloned();
            if let Some(section) = section {
                // Safety: gettid() takes no arguments, returns a
                // plain integer, and cannot fail - the same call
                // `GetCurrentThreadId`'s own binding already makes.
                section.enter(unsafe { gettid() });
            }
            0
        });
        let sections = Arc::clone(&self.critical_sections);
        self.bind("KERNEL32.dll", "TryEnterCriticalSection", 1, move |args| {
            let section = sections.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]).cloned();
            match section {
                // Safety: as in `EnterCriticalSection` above.
                Some(section) => u32::from(section.try_enter(unsafe { gettid() })),
                None => 1, // Unknown section: the old no-op fallback - never contended.
            }
        });
        let sections = Arc::clone(&self.critical_sections);
        self.bind("KERNEL32.dll", "LeaveCriticalSection", 1, move |args| {
            let section = sections.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]).cloned();
            if let Some(section) = section {
                // Safety: as in `EnterCriticalSection` above.
                section.leave(unsafe { gettid() });
            }
            0
        });
        let sections = Arc::clone(&self.critical_sections);
        self.bind("KERNEL32.dll", "DeleteCriticalSection", 1, move |args| {
            sections.lock().unwrap_or_else(|p| p.into_inner()).remove(&args[0]);
            0
        });
    }

    /// Binds `KERNEL32.dll`'s `CreateEventW`/`SetEvent`/`ResetEvent`/
    /// `WaitForSingleObject` — real Win32 event-object semantics
    /// (confirmed against Wine's own `dlls/kernelbase/sync.c`
    /// `CreateEventW`, which itself just folds `manual_reset`/
    /// `initial_state` into real `CREATE_EVENT_MANUAL_RESET`/
    /// `CREATE_EVENT_INITIAL_SET` flags), not invented ones.
    /// `lpEventAttributes` (real Windows documents these as purely
    /// advisory) and `lpName` (a named event only matters for
    /// *sharing* one with another real process, and no second real
    /// process sharing this loader's own address space ever exists)
    /// are both real, honestly ignored gaps, not overlooked arguments
    /// — every `CreateEventW` call always makes a genuinely fresh
    /// object.
    ///
    /// `SetEvent`/`ResetEvent` set this object's own real signaled
    /// state directly (`SetEvent` also real-`notify_all`s
    /// [`EventState::cv`] - see that type's own doc for why that is
    /// correct even for an auto-reset event); a handle neither one
    /// ever created is a real, honest failure (`FALSE`), the
    /// documented real `ERROR_INVALID_HANDLE` shape.
    ///
    /// `WaitForSingleObject` on a *thread* handle
    /// ([`Imports::bind_standard_threads`]'s own `CreateThread`) is a
    /// real, genuine block on that thread's own completion — see
    /// [`ExitSignal`]'s own doc for why that is safe to do now. On an
    /// *event*, it is the same real genuine block, for the same
    /// reason, now that [`EventState`] exists: signaled resumes with
    /// real `WAIT_OBJECT_0` immediately — clearing it first for a real
    /// auto-reset event, real Windows's own documented "a wait on an
    /// auto-reset event resets it" contract, confirmed against the
    /// same source — unsignaled genuinely blocks the calling real host
    /// thread for up to `dwMilliseconds` (or forever, for `INFINITE`),
    /// woken the instant another real thread's own `SetEvent` call
    /// signals it rather than only ever discovering that on the next
    /// poll; an honest `WAIT_TIMEOUT` past that real deadline with
    /// still nothing. An unknown handle resumes with real
    /// `WAIT_FAILED`, the same for either kind.
    pub fn bind_standard_sync_events(&mut self) {
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_TIMEOUT: u32 = 258;
        const WAIT_FAILED: u32 = 0xFFFF_FFFF;
        const INFINITE: u32 = 0xFFFF_FFFF;

        let for_create = Arc::clone(&self.waitables);
        let handle_src = Arc::clone(&self.next_waitable_handle);
        self.bind("KERNEL32.dll", "CreateEventW", 4, move |args| {
            let manual_reset = args[1] != 0;
            let initial_state = args[2] != 0;
            let mut n = handle_src.lock().unwrap_or_else(|p| p.into_inner());
            *n += 0x10;
            let handle = *n;
            for_create.lock().unwrap_or_else(|p| p.into_inner()).insert(
                handle,
                Waitable::Event(Arc::new(EventState {
                    manual_reset,
                    signaled: Mutex::new(initial_state),
                    cv: std::sync::Condvar::new(),
                })),
            );
            handle
        });

        let for_set = Arc::clone(&self.waitables);
        self.bind("KERNEL32.dll", "SetEvent", 1, move |args| {
            match for_set.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]) {
                Some(Waitable::Event(event)) => {
                    *event.signaled.lock().unwrap_or_else(|p| p.into_inner()) = true;
                    event.cv.notify_all();
                    1
                }
                _ => 0,
            }
        });

        let for_reset = Arc::clone(&self.waitables);
        self.bind("KERNEL32.dll", "ResetEvent", 1, move |args| {
            match for_reset.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]) {
                Some(Waitable::Event(event)) => {
                    *event.signaled.lock().unwrap_or_else(|p| p.into_inner()) = false;
                    1
                }
                _ => 0,
            }
        });

        let waitables = Arc::clone(&self.waitables);
        self.bind("KERNEL32.dll", "WaitForSingleObject", 2, move |args| {
            let handle = args[0];
            let timeout_ms = args[1];
            // Either kind's own wait is a real, genuine block on a
            // *different* `Arc` (an `ExitSignal` or an `EventState`) -
            // see their own docs for why that is safe to do now - so
            // it is pulled out from under `waitables`'s own lock
            // before waiting on it, the same way a real Windows wait
            // never holds its handle table locked for the wait's
            // whole duration either.
            enum Target {
                Thread(Arc<ExitSignal>),
                Event(Arc<EventState>),
            }
            let target = match waitables.lock().unwrap_or_else(|p| p.into_inner()).get(&handle) {
                Some(Waitable::Thread { exit }) => Target::Thread(Arc::clone(exit)),
                Some(Waitable::Event(event)) => Target::Event(Arc::clone(event)),
                None => return WAIT_FAILED,
            };
            match target {
                Target::Thread(exit) => {
                    let guard = exit.code.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.is_some() {
                        return WAIT_OBJECT_0;
                    }
                    if timeout_ms == INFINITE {
                        drop(
                            exit.cv
                                .wait_while(guard, |code| code.is_none())
                                .unwrap_or_else(|p| p.into_inner()),
                        );
                        return WAIT_OBJECT_0;
                    }
                    let (guard, _) = exit
                        .cv
                        .wait_timeout_while(
                            guard,
                            std::time::Duration::from_millis(timeout_ms as u64),
                            |code| code.is_none(),
                        )
                        .unwrap_or_else(|p| p.into_inner());
                    if guard.is_some() { WAIT_OBJECT_0 } else { WAIT_TIMEOUT }
                }
                Target::Event(event) => {
                    let mut guard = event.signaled.lock().unwrap_or_else(|p| p.into_inner());
                    if !*guard {
                        if timeout_ms == INFINITE {
                            guard = event
                                .cv
                                .wait_while(guard, |signaled| !*signaled)
                                .unwrap_or_else(|p| p.into_inner());
                        } else {
                            let (new_guard, _) = event
                                .cv
                                .wait_timeout_while(
                                    guard,
                                    std::time::Duration::from_millis(timeout_ms as u64),
                                    |signaled| !*signaled,
                                )
                                .unwrap_or_else(|p| p.into_inner());
                            guard = new_guard;
                        }
                    }
                    if !*guard {
                        return WAIT_TIMEOUT;
                    }
                    if !event.manual_reset {
                        *guard = false;
                    }
                    WAIT_OBJECT_0
                }
            }
        });
    }

    /// Binds `KERNEL32.dll`'s `CreateThread`/`SuspendThread`/
    /// `ResumeThread`/`GetExitCodeThread` to a real second (third, ...)
    /// host thread per guest thread, on top of `tequila_abi32`'s own
    /// genuine concurrency support (see that crate's module doc) -
    /// this loader's own `bind_standard_critical_section`/
    /// `bind_standard_sync_events` docs used to justify several
    /// shortcuts by "this loader runs exactly one guest thread"; this
    /// is the method that makes that no longer true, and
    /// `WaitForSingleObject`'s own thread-handle branch above already
    /// accounts for it.
    ///
    /// `CreateThread` replicates, for the new thread, exactly what
    /// [`load_and_run_with_imports`] already does for the main one: a
    /// fresh guest stack ([`mmap32bit_at`]), a fresh TEB/TLS block
    /// ([`build_teb_with_tls`], against the same already-parsed
    /// [`TlsDirectory32`] [`Imports::set_thread_image_context`]
    /// recorded, since every thread in one process shares one
    /// module's TLS *template* but gets its own, separate copy of the
    /// data - real Windows's own documented meaning of "thread-local"),
    /// and a call into [`call32_with_fs32_catching_faults`] (or, on a
    /// host/image combination with no TEB at all, plain
    /// [`call32_catching_faults`] - the same fallback
    /// `load_and_run_with_imports` already takes). `lpParameter` is
    /// written at `esp32 - ARG_SLACK`, the same proven-safe headroom
    /// [`run_tls_callbacks`] already uses for its own stdcall
    /// arguments, not `esp32` itself - see that constant's own doc for
    /// the real crash that taught why.
    ///
    /// `dwStackSize == 0` means "use this loader's own default" (real
    /// Windows's own documented meaning), matching
    /// [`DEFAULT_STACK_SIZE`\]; any other value is rounded up to a
    /// whole page, the coarsest unit [`mmap32bit_at`] can allocate at
    /// all. `lpThreadAttributes` is ignored - purely advisory on real
    /// Windows too, the same honest gap `CreateEventW`'s own
    /// `lpEventAttributes` already is.
    ///
    /// `CREATE_SUSPENDED` starts the new thread's own `suspend_count`
    /// at `1`: the spawned host thread runs far enough to register
    /// itself for real suspend ([`register_current_thread`]) and
    /// report both that and its own real thread id (for
    /// `lpThreadId`), then makes one ordinary, synchronous
    /// [`SuspendToken::wait`] on itself *before* executing a single
    /// byte of the guest's own entry point - the same token
    /// `SuspendThread`/`ResumeThread` use once the thread is actually
    /// running, unified rather than two separate mechanisms (see
    /// [`ThreadRecord`]'s own doc).
    ///
    /// `lpThreadId`, when non-null, gets this thread's own real
    /// `gettid()` value - the same ground-truth-over-invented-value
    /// discipline `GetCurrentThreadId` itself already follows
    /// (`CreateThread`'s handler blocks briefly on the new thread's
    /// own report of it, and of its suspend registration, before
    /// returning, so neither is ever out of sync with what the guest
    /// is handed). A guest never sees a thread id this loader made up.
    ///
    /// A thread whose entry point reaches `tequila_abi32`'s own exit
    /// trampoline (an ordinary stdcall `ret`) exits with whatever it
    /// left in `EAX`, exactly like the main thread's own entry point.
    /// One a real SEH frame does not resolve, or that has none to try,
    /// exits instead with [`UNHANDLED_THREAD_FAULT_EXIT_CODE`] - and
    /// also calls [`terminate_other_threads`] first, matching real
    /// Windows's own top-level unhandled-exception filter, which ends
    /// the whole *process*, not just this one thread: every other
    /// created thread is stopped too, the same real mechanism
    /// `Imports::bind_standard_exits`'s own `ExitProcess`/
    /// `TerminateProcess` use.
    ///
    /// `SuspendThread` delivers a real, preemptive suspend signal via
    /// [`request_suspend`] against the created thread's own
    /// `JoinHandle` (`as_pthread_t()`), directly to that one thread
    /// and no other; `ResumeThread` wakes it with
    /// [`SuspendToken::resume`] - see `tequila_abi32::suspend32`'s own
    /// module doc for why this, and not `SIGSTOP`/`SIGCONT`, is what
    /// actually works, and [`ThreadRecord`]'s own doc for why it is
    /// safe at any point in a 32-bit excursion, `FS` included. Either
    /// on an unknown handle, or one whose thread has already really
    /// exited, both resume with real Windows's own documented failure
    /// return, `0xFFFFFFFF`, rather than a suspend count that would
    /// never mean anything again.
    ///
    /// `GetExitCodeThread` reports real `STILL_ACTIVE`
    /// (`STATUS_PENDING`, the same real constant
    /// `GetExitCodeProcess` above already uses) while
    /// [`ThreadRecord::exit`]'s own code is still `None`, and the real
    /// value the thread left otherwise - never blocking, unlike
    /// `WaitForSingleObject` on the same handle.
    pub fn bind_standard_threads(&mut self) {
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const STILL_ACTIVE: u32 = 0x0000_0103;
        const THREAD_FAILED: u32 = 0xFFFF_FFFF;

        let ctx_src = Arc::clone(&self.thread_image_context);
        let waitables = Arc::clone(&self.waitables);
        let handle_src = Arc::clone(&self.next_waitable_handle);
        let threads = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "CreateThread", 6, move |args| {
            let requested_stack = args[1];
            let start_address = args[2];
            let parameter = args[3];
            let creation_flags = args[4];
            let thread_id_out = args[5];

            let Some(ctx) = *ctx_src.lock().unwrap_or_else(|p| p.into_inner()) else {
                return 0;
            };

            let stack_size = if requested_stack == 0 {
                DEFAULT_STACK_SIZE
            } else {
                (requested_stack as usize).next_multiple_of(PAGE_SIZE)
            };
            let stack_base = mmap32bit_at(0, stack_size, PROT_READ | PROT_WRITE);
            let stack_mapping = Mapping32::new(stack_base, stack_size);
            let esp32 = (stack_base + stack_size) as u32;

            // Safety: `ctx.mem_ptr`/`ctx.mem_len` describe the image's
            // own mapped, relocated memory, recorded once by
            // `load_and_run_with_imports` and still live - every
            // created thread borrows the same bytes the same way,
            // none of them ever resizing or unmapping it. When
            // `mem_len` is `0` (a bare, image-less test context with
            // no TLS directory to ever read `mem` at all -
            // `build_teb_with_tls` only dereferences it inside its
            // `Some(tls)` branch), a real `mem_ptr` of `0` would
            // still violate `from_raw_parts_mut`'s own non-null
            // requirement even for an empty slice - `NonNull::dangling`
            // is Rust's own well-known-valid placeholder for exactly
            // that case.
            let mem_ptr = if ctx.mem_len == 0 {
                std::ptr::NonNull::<u8>::dangling().as_ptr()
            } else {
                ctx.mem_ptr as *mut u8
            };
            let mem = unsafe { std::slice::from_raw_parts_mut(mem_ptr, ctx.mem_len) };
            let built =
                match build_teb_with_tls(ctx.tls, mem, ctx.base, ctx.delta, stack_base, esp32) {
                    Ok(built) => built,
                    Err(_) => return 0,
                };
            let (teb_mapping, data_mapping, teb_addr) = match built {
                Some((teb_mapping, data_mapping, teb_addr)) => {
                    (Some(teb_mapping), data_mapping, Some(teb_addr))
                }
                None => (None, None, None),
            };

            let create_suspended = creation_flags & CREATE_SUSPENDED != 0;
            let exit = Arc::new(ExitSignal {
                code: Mutex::new(None),
                cv: std::sync::Condvar::new(),
            });
            let record = Arc::new(ThreadRecord {
                join: Mutex::new(None),
                tid: Mutex::new(None),
                tid_cv: std::sync::Condvar::new(),
                suspend_token: Mutex::new(None),
                suspend_count: Mutex::new(if create_suspended { 1 } else { 0 }),
                exit: Arc::clone(&exit),
                priority: std::sync::atomic::AtomicI32::new(THREAD_PRIORITY_NORMAL),
            });

            let mut n = handle_src.lock().unwrap_or_else(|p| p.into_inner());
            *n += 0x10;
            let handle = *n;
            drop(n);

            threads
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(handle, Arc::clone(&record));
            waitables
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(handle, Waitable::Thread { exit });

            let body_record = Arc::clone(&record);
            let threads = Arc::clone(&threads);
            let join = std::thread::Builder::new()
                .spawn(move || {
                    // Safety: gettid() takes no arguments, returns a
                    // plain integer, and cannot fail - the same call
                    // `GetCurrentThreadId`'s own binding already makes.
                    let tid = unsafe { gettid() };
                    MY_THREAD_RECORD.with(|slot| {
                        *slot.borrow_mut() = Some(Arc::clone(&body_record));
                    });
                    let token = register_current_thread();
                    let own_wait = token.clone();
                    body_record
                        .tid
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .replace(tid);
                    *body_record.suspend_token.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(token);
                    body_record.tid_cv.notify_all();

                    // `CREATE_SUSPENDED`'s own pre-start gate: an
                    // ordinary, synchronous wait on this thread's own
                    // token - see `ThreadRecord`'s own doc for why
                    // this, not a separate mechanism, is what models
                    // it, and why it is safe to call before this
                    // thread has touched `FS` or anything
                    // guest-related at all.
                    if create_suspended {
                        own_wait.wait();
                    }

                    let call_esp = esp32 - ARG_SLACK;
                    // Safety: `call_esp` (`esp32 - ARG_SLACK`) is real
                    // headroom below the top of the fresh, writable
                    // guest stack just mapped above - the same margin
                    // `run_tls_callbacks` already relies on for its
                    // own stdcall arguments, for the same reason.
                    unsafe { (call_esp as usize as *mut u32).write(parameter) };

                    // Real Windows's own per-thread notification,
                    // before this thread's entry point ever runs - see
                    // `run_tls_callbacks`'s own doc. `mem` is only ever
                    // read here, never written, the same trust every
                    // other thread sharing it already places in it.
                    const DLL_THREAD_ATTACH: u32 = 2;
                    let callbacks = match teb_addr {
                        Some(teb_addr) => run_tls_callbacks_with_tls(
                            ctx.tls,
                            mem,
                            ctx.base,
                            ctx.delta,
                            teb_addr,
                            esp32,
                            DLL_THREAD_ATTACH,
                        ),
                        None => Ok(()),
                    };

                    // Safety: `start_address` is whatever the guest
                    // itself passed as `lpStartAddress` - trusted
                    // exactly as much as `eip` in `load_and_run_with_imports`
                    // itself is, no more, no less. `call_esp` and the
                    // TEB, when present, are this thread's own, freshly
                    // built above.
                    let code = match callbacks {
                        Ok(()) => {
                            let result = match teb_addr {
                                Some(teb_addr) => unsafe {
                                    call32_with_fs32_catching_faults(
                                        start_address,
                                        call_esp,
                                        teb_addr,
                                    )
                                },
                                None => unsafe { call32_catching_faults(start_address, call_esp) },
                            };
                            match result {
                                Ok(value) => value,
                                // A different thread's own `ExitProcess`/
                                // unhandled exception reached
                                // `terminate_other_threads` and stopped
                                // this one - not a real guest exception
                                // at all, so never worth trying this
                                // thread's own SEH chain over, and
                                // nothing to re-terminate everyone else
                                // for either (whoever got there first
                                // already did).
                                Err(fault) if fault.kind == FaultKind32::Terminated => {
                                    TERMINATED_THREAD_EXIT_CODE
                                }
                                // A real, unhandled exception - real
                                // Windows's own default top-level filter
                                // would end the whole process here, not
                                // just this thread.
                                Err(fault) => match teb_addr {
                                    Some(teb_addr) => match dispatch_seh(teb_addr, &fault) {
                                        Ok(value) => value,
                                        Err(_) => {
                                            terminate_other_threads(&threads);
                                            UNHANDLED_THREAD_FAULT_EXIT_CODE
                                        }
                                    },
                                    None => {
                                        terminate_other_threads(&threads);
                                        UNHANDLED_THREAD_FAULT_EXIT_CODE
                                    }
                                },
                            }
                        }
                        // A thread-attach callback that faulted, or
                        // whose own TLS callback array was malformed -
                        // either way this thread never reaches its own
                        // entry point at all, the same real-exit-code
                        // fallback an entry-point fault with no SEH
                        // frame to try already uses.
                        Err(LoadError::GuestFault(fault)) if fault.kind == FaultKind32::Terminated => {
                            TERMINATED_THREAD_EXIT_CODE
                        }
                        Err(LoadError::GuestFault(fault)) => match teb_addr {
                            Some(teb_addr) => match dispatch_seh(teb_addr, &fault) {
                                Ok(value) => value,
                                _ => {
                                    terminate_other_threads(&threads);
                                    UNHANDLED_THREAD_FAULT_EXIT_CODE
                                }
                            },
                            None => {
                                terminate_other_threads(&threads);
                                UNHANDLED_THREAD_FAULT_EXIT_CODE
                            }
                        },
                        Err(_) => UNHANDLED_THREAD_FAULT_EXIT_CODE,
                    };

                    *body_record.exit.code.lock().unwrap_or_else(|p| p.into_inner()) = Some(code);
                    body_record.exit.cv.notify_all();

                    // Keeping all three alive, by reference, until this
                    // exact point: this thread's own stack/TEB/TLS-data
                    // mappings must outlive every read or write this
                    // closure itself makes into them, and nothing else
                    // owns them - an explicit, deliberate final use,
                    // not a no-op, since an unreferenced local capture
                    // would otherwise be dropped by `spawn`'s own
                    // caller instead, while this thread might still be
                    // running.
                    drop((teb_mapping, data_mapping, stack_mapping));
                })
                .expect("spawning a real host thread for CreateThread");

            *record.join.lock().unwrap_or_else(|p| p.into_inner()) = Some(join);

            let mut tid_guard = record.tid.lock().unwrap_or_else(|p| p.into_inner());
            while tid_guard.is_none() {
                tid_guard = record.tid_cv.wait(tid_guard).unwrap_or_else(|p| p.into_inner());
            }
            let tid = tid_guard.expect("just waited for Some");
            drop(tid_guard);

            if thread_id_out != 0 {
                // Safety: guest pointer, this loader's usual
                // trusted-pointer contract.
                unsafe { (thread_id_out as usize as *mut u32).write(tid as u32) };
            }

            handle
        });

        let threads_for_suspend = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "SuspendThread", 1, move |args| {
            let threads = threads_for_suspend.lock().unwrap_or_else(|p| p.into_inner());
            let Some(record) = threads.get(&args[0]) else {
                return THREAD_FAILED;
            };
            if record.exit.code.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                return THREAD_FAILED; // Real Windows: a dead thread can't be suspended either.
            }
            let mut count = record.suspend_count.lock().unwrap_or_else(|p| p.into_inner());
            let previous = *count;
            *count += 1;
            drop(count);
            if let Some(join) = &*record.join.lock().unwrap_or_else(|p| p.into_inner()) {
                // `join.as_pthread_t()` - this same thread's own,
                // still-live `JoinHandle` - targets exactly this one
                // thread, and no other; see [`ThreadRecord`]'s own
                // doc for why a real, preemptive signal-based suspend,
                // not `SIGSTOP`, is what actually does that safely.
                request_suspend(join.as_pthread_t());
            }
            previous as u32
        });

        let threads_for_resume = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "ResumeThread", 1, move |args| {
            let threads = threads_for_resume.lock().unwrap_or_else(|p| p.into_inner());
            let Some(record) = threads.get(&args[0]) else {
                return THREAD_FAILED;
            };
            if record.exit.code.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                return THREAD_FAILED;
            }
            let mut count = record.suspend_count.lock().unwrap_or_else(|p| p.into_inner());
            let previous = *count;
            // Only an actually-outstanding suspend has a real wait to
            // wake - calling `resume()` when `previous` was already
            // `0` would instead pre-charge the semaphore for a
            // *future* suspend, making it return immediately without
            // ever really blocking.
            if *count > 0 {
                *count -= 1;
                drop(count);
                if let Some(token) = &*record.suspend_token.lock().unwrap_or_else(|p| p.into_inner())
                {
                    // Wakes whichever is currently outstanding - the
                    // `CREATE_SUSPENDED` pre-start wait or one real
                    // signal-delivered suspend - see [`ThreadRecord`]'s
                    // own doc for why one token serves both.
                    token.resume();
                }
            }
            previous as u32
        });

        let threads_for_exit_code = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "GetExitCodeThread", 2, move |args| {
            let threads = threads_for_exit_code.lock().unwrap_or_else(|p| p.into_inner());
            let Some(record) = threads.get(&args[0]) else {
                return 0;
            };
            let code = record
                .exit
                .code
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .unwrap_or(STILL_ACTIVE);
            if args[1] != 0 {
                // Safety: guest pointer, this loader's usual
                // trusted-pointer contract.
                unsafe { (args[1] as usize as *mut u32).write(code) };
            }
            1
        });
    }

    /// Makes this image's own already-parsed `.rsrc` tree available to
    /// every [`Imports::bind_standard_resources`] call this same table
    /// bound - called once, by [`load_and_run_with_imports`], only once
    /// this image's real mapped `base` is actually known (a resource's
    /// `data_rva` means nothing as a guest address before then; nothing
    /// else this loader binds needs its own image's base address to
    /// answer a guest call, which is why no earlier `bind_standard_*`
    /// method needed anything like this).
    ///
    /// `tree` being `None` (an image with no `.rsrc` section at all)
    /// leaves every one of the four resource imports returning its own
    /// real "not found" value for every call - no different, from the
    /// guest's own side, than a real Windows process whose module
    /// genuinely has no matching resource.
    fn set_resources(&self, base: u32, tree: Option<ResourceDirectory>) {
        let Some(tree) = tree else { return };
        let mut sizes = HashMap::new();
        collect_resource_sizes(&tree, base, &mut sizes);
        *self.resources.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(ResourceContext { base, tree, sizes });
    }

    /// Binds `KERNEL32.dll`'s `FindResourceA`/`LoadResource`/
    /// `SizeofResource`/`LockResource` against this image's own
    /// already-parsed `.rsrc` tree - [`Imports::set_resources`], wired
    /// in by [`load_and_run_with_imports`] once this image's real
    /// mapped base is known (see that method's own doc for why the
    /// order matters). Only `hModule == NULL` ("this executable") is
    /// supported - the only module this loader can ever run at all,
    /// with no `LoadLibrary` yet to load a second one; any other value
    /// is treated the same as a lookup miss, not a separate error.
    ///
    /// `lpName`/`lpType` follow real Windows's own `MAKEINTRESOURCE`
    /// convention: a value whose high 16 bits are all zero is an
    /// integer resource ID, compared directly against a
    /// [`ResourceId::Id`]; anything else is a real pointer to a guest
    /// string — ASCII for `FindResourceA`, real UTF-16LE for
    /// `FindResourceW` — compared case-insensitively against a
    /// [`ResourceId::Name`] - real Windows resource name matching is
    /// always case-insensitive, not a simplification made here (Wine's
    /// own `dlls/kernel32/resource.c` `find_entry_by_name` converts an
    /// `A` name to wide and runs both through the very same
    /// case-insensitive `RtlEqualUnicodeString` comparison, confirming
    /// the two calls really do share one matching rule, not two that
    /// merely happen to agree here). A resource directory's own `Name`
    /// entries are always stored as real UTF-16 regardless of which of
    /// the two a caller used to look one up — [`ResourceId::Name`] is
    /// already a decoded `String` for exactly that reason, so
    /// `FindResourceW` needs no different tree-walk, only a
    /// different guest-string read for its own `lpName`/`lpType`
    /// arguments (see [`resource_id_matches_wide`]).
    ///
    /// A real resource directory has a third level (language) this
    /// walk does not pick by locale at all: [`find_resource`] always
    /// takes the first language entry a matching Type/Name pair has -
    /// an honest simplification for a loader with no notion of a
    /// guest's own locale to begin with, not an attempt to implement
    /// `MAKELANGID`-aware matching.
    ///
    /// `FindResourceA`'s own `HRSRC` *is* the resource's real, final
    /// guest address (`base + data_rva`), not a separate opaque handle
    /// table - that address is already exactly what
    /// `LoadResource`/`LockResource` need to hand back, and
    /// `SizeofResource`'s own lookup is keyed by it directly.
    /// `LoadResource` resumes with that same address unchanged - real,
    /// modern Windows does the same thing for the same reason:
    /// resources are not actually copied or moved by either call, which
    /// is also why `LockResource` is bound as a plain identity function
    /// here, matching its own real, documented behavior on every
    /// Windows version since resources stopped being lockable/movable
    /// for real. Any of the four that cannot find a match (or, for
    /// `SizeofResource`/`LoadResource`, is handed an `hResInfo` this
    /// table never gave out) resumes with `0`/`NULL`, real Windows's own
    /// failure return for each.
    pub fn bind_standard_resources(&mut self) {
        let resources = Arc::clone(&self.resources);
        self.bind("KERNEL32.dll", "FindResourceA", 3, move |args| {
            if args[0] != 0 {
                return 0; // hModule: only NULL ("this module") is supported.
            }
            let (kind, name) = (args[2], args[1]);
            match resources.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                // Safety: `kind`/`name` are the guest's own
                // MAKEINTRESOURCE-style arguments, the same trust
                // this loader already places in every other
                // string-taking import's own pointer argument.
                Some(ctx) => {
                    unsafe { find_resource(&ctx.tree, ctx.base, kind, name, resource_id_matches) }
                        .unwrap_or(0)
                }
                None => 0,
            }
        });

        let resources = Arc::clone(&self.resources);
        self.bind("KERNEL32.dll", "FindResourceW", 3, move |args| {
            if args[0] != 0 {
                return 0; // hModule: only NULL ("this module") is supported.
            }
            let (kind, name) = (args[2], args[1]);
            match resources.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                // Safety: as `FindResourceA`'s own call above, except
                // `kind`/`name`, when not an integer id, name a real
                // UTF-16LE guest string rather than an ASCII one —
                // `resource_id_matches_wide`'s own contract.
                Some(ctx) => unsafe {
                    find_resource(&ctx.tree, ctx.base, kind, name, resource_id_matches_wide)
                }
                .unwrap_or(0),
                None => 0,
            }
        });

        let resources = Arc::clone(&self.resources);
        self.bind("KERNEL32.dll", "LoadResource", 2, move |args| {
            let h_res_info = args[1];
            match resources.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                Some(ctx) if ctx.sizes.contains_key(&h_res_info) => h_res_info,
                _ => 0,
            }
        });

        let resources = Arc::clone(&self.resources);
        self.bind("KERNEL32.dll", "SizeofResource", 2, move |args| {
            let h_res_info = args[1];
            resources
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .and_then(|ctx| ctx.sizes.get(&h_res_info).copied())
                .unwrap_or(0)
        });

        self.bind("KERNEL32.dll", "LockResource", 1, |args| args[0]);
    }

    /// Makes this image's own already-parsed export table available to
    /// every [`Imports::bind_standard_self_module`] call this same
    /// table bound — called once, by [`load_and_run_with_imports`],
    /// alongside [`Imports::set_resources`] and for the same reason: an
    /// export's `rva` means nothing as a guest address before this
    /// image's real mapped `base` is known.
    fn set_exports(&self, base: u32, exports: Vec<ExportedFunction>) {
        *self.exports.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(ExportContext { base, exports });
    }

    /// Makes this run's real TEB address available to every
    /// [`Imports::bind_standard_rtlunwind`] call this same table bound —
    /// called once, by [`load_and_run_with_imports`], right after
    /// [`build_teb`] runs, for the same reason `set_resources`/
    /// `set_exports` are: nothing before that point has a real guest
    /// address to give `RtlUnwind`'s own `fs:[0]` chain walk at all.
    fn set_teb(&self, teb_addr: u32) {
        *self.teb.lock().unwrap_or_else(|p| p.into_inner()) = Some(teb_addr);
    }

    /// As [`Imports::set_teb`], but for [`ThreadImageContext`] -
    /// called once, by [`load_and_run_with_imports`], at the same
    /// point, for the same reason: nothing before `build_teb` runs
    /// for the main thread has this image's own parsed TLS directory
    /// and mapped memory address ready to hand a later `CreateThread`
    /// call.
    fn set_thread_image_context(&self, ctx: ThreadImageContext) {
        *self.thread_image_context.lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx);
    }

    /// Binds `KERNEL32.dll`'s `GetModuleHandleA`/`GetModuleHandleW`/
    /// `GetProcAddress` — against *this* loader's own single running
    /// module, and, once [`Imports::bind_standard_dynamic_loading`]
    /// has been bound too, against anything it has loaded as well
    /// (that method's own doc has the real design `LoadedLibraryKind`
    /// adds here).
    ///
    /// `GetModuleHandleA`/`GetModuleHandleW` resume with this image's
    /// real mapped base — a real `HMODULE` *is* its module's load
    /// address, the same fact `load_and_run_with_imports` itself
    /// already relies on when applying base relocations — when
    /// `lpModuleName` is `NULL`; otherwise the real, decoded module
    /// name (case-insensitively, real Windows's own documented
    /// `GetModuleHandle` rule, confirmed against Wine's
    /// `dlls/kernelbase/module.c`) is looked up in
    /// [`Imports::library_names`], the exact same table
    /// `LoadLibraryA`/`W` themselves populate — a name this loader was
    /// never told about (never loaded, and not this module's own)
    /// resumes `NULL` rather than guess.
    ///
    /// `GetProcAddress` honors real Windows's own `hModule == NULL`
    /// rule too — confirmed against Wine's own `kernel32.dll` source
    /// rather than guessed: `get_proc_address`
    /// (`dlls/kernel32/module.c`) defaults a null `hModule` straight to
    /// `NtCurrentTeb()->Peb->ImageBaseAddress` — so a guest never
    /// strictly needs `GetModuleHandleA` first, though a real one
    /// commonly still calls it. Any other `hModule` is first checked
    /// against this loader's own module, then against
    /// [`Imports::libraries`]; a `LoadedLibraryKind::Real` entry is
    /// searched exactly like the self-module's own real export table,
    /// while a `LoadedLibraryKind::Native` entry resolves through
    /// [`Imports::table`] instead — the exact same `(module, function)`
    /// lookup `bind_imports` already does for an ordinary static
    /// import, just building its own fresh [`Gate`] on demand rather
    /// than one already sitting in some image's own IAT slot, since a
    /// native binding has no real memory address of its own to have
    /// handed out in advance. A native lookup is therefore also
    /// case-*insensitive* (this loader's own `Imports::table` keys
    /// are themselves always lower-cased at `bind` time, the identical
    /// limitation `bind_imports`'s own IAT resolution already has, not
    /// a new one introduced here) and never by ordinal (nothing this
    /// loader natively binds is ever registered under one) - both
    /// honest, pre-existing shapes of this loader's own native-binding
    /// table, not guesses.
    ///
    /// `lpProcName` follows the same real `MAKEINTRESOURCE` convention
    /// `FindResourceA` already does — an integer ordinal if its high
    /// 16 bits are zero, a real guest ASCII string otherwise — but for
    /// a *real* export table, the name match itself is case-*sensitive*,
    /// real Windows's own `strcmp`-based export lookup
    /// (`find_named_export`, `dlls/ntdll/loader.c`), not
    /// `FindResourceA`'s own case-*insensitive* resource-name rule: the
    /// two really do differ, not an inconsistency introduced here. A
    /// forwarder export (`ExportedFunction::forwarder: Some(..)`,
    /// "really call `OtherDll.Function` instead") cannot be resolved
    /// without a real way to recognize *that* other module by name
    /// too — a genuine, still-open gap, since nothing here re-enters
    /// this same lookup against a second real module for a
    /// forwarder's own target — and is treated as a lookup miss
    /// rather than guessed at.
    pub fn bind_standard_self_module(&mut self) {
        fn module_handle(
            exports: &Mutex<Option<ExportContext>>,
            library_names: &Mutex<HashMap<String, u32>>,
            module_name: u32,
            read_name: impl Fn(u32) -> String,
        ) -> u32 {
            if module_name == 0 {
                return exports
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map_or(0, |ctx| ctx.base);
            }
            let name = read_name(module_name).to_ascii_lowercase();
            library_names
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&name)
                .copied()
                .unwrap_or(0)
        }

        let exports = Arc::clone(&self.exports);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "GetModuleHandleA", 1, move |args| {
            module_handle(&exports, &library_names, args[0], read_ansi_string)
        });
        let exports = Arc::clone(&self.exports);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "GetModuleHandleW", 1, move |args| {
            module_handle(&exports, &library_names, args[0], read_wide_string)
        });

        let exports = Arc::clone(&self.exports);
        let libraries = Arc::clone(&self.libraries);
        let table = Arc::clone(&self.table);
        self.bind("KERNEL32.dll", "GetProcAddress", 2, move |args| {
            let hmodule = args[0];
            let proc_name = args[1];

            let self_ctx = exports.lock().unwrap_or_else(|p| p.into_inner());
            if hmodule == 0 || self_ctx.as_ref().is_some_and(|ctx| ctx.base == hmodule) {
                let Some(ctx) = self_ctx.as_ref() else {
                    return 0;
                };
                // Safety: `proc_name` is the guest's own
                // MAKEINTRESOURCE-style argument, the same trust this
                // loader already places in every other string-taking
                // import's own pointer argument.
                return unsafe { find_export(&ctx.exports, ctx.base, proc_name) }.unwrap_or(0);
            }
            drop(self_ctx);

            let libs = libraries.lock().unwrap_or_else(|p| p.into_inner());
            let Some(record) = libs.get(&hmodule) else {
                return 0; // No real HMODULE this loader ever handed out.
            };
            match &record.kind {
                LoadedLibraryKind::Real { exports, .. } => {
                    // Safety: as the self-module case above.
                    unsafe { find_export(exports, hmodule, proc_name) }.unwrap_or(0)
                }
                LoadedLibraryKind::Native { module_name } => {
                    if proc_name >> 16 == 0 {
                        return 0; // Ordinal: never how a native binding is registered.
                    }
                    // Safety: as the self-module case above - a real
                    // ASCII name, not an ordinal, confirmed just above.
                    let name = read_ansi_string(proc_name).to_ascii_lowercase();
                    let key = (module_name.clone(), name);
                    let Some((arity, handler)) =
                        table.lock().unwrap_or_else(|p| p.into_inner()).get(&key).cloned()
                    else {
                        return 0;
                    };
                    Gate::new(arity, Box::new(move |args: &[u32]| handler(args))).entry()
                }
            }
        });
    }

    /// Binds `KERNEL32.dll`'s `GetModuleFileNameW` - a real installer
    /// import, gated on the same "no real launch path exists" fact
    /// [`Imports::bind_standard_process_info`]'s own
    /// `GetCommandLineA`/`W` doc already names: `load_and_run`/
    /// `load_and_run_with_imports` take raw PE bytes, never a path, so
    /// there is no real fully-qualified EXE path to report for this
    /// loader's own running module either. Reuses that same entry's
    /// own honest, openly synthetic placeholder convention rather than
    /// inventing a second one - `C:\a.exe`, a real fully-qualified
    /// Windows path shape (matching real `GetModuleFileNameW`'s own
    /// documented contract, unlike `GetCommandLineW`'s bare filename),
    /// for `hModule == NULL` or this loader's own module handle.
    ///
    /// For any other real handle - one [`Imports::bind_standard_
    /// dynamic_loading`]'s own `LoadLibraryA`/`W` handed out - the
    /// real name the guest originally loaded it by is looked up by
    /// reverse scan of [`Imports::library_names`] (small by
    /// construction: one entry per distinct name this loader has ever
    /// actually loaded, never searched on a hot path). A handle this
    /// loader never handed out at all - including a genuinely free-
    /// standing garbage value - resumes `0`, the real documented
    /// `GetModuleFileNameW` failure path, rather than guessing a name.
    ///
    /// Truncation matches real, current (Vista+) Windows, confirmed
    /// against Wine's `dlls/kernelbase/module.c`
    /// (`get_module_file_name`): when the real path does not fit in
    /// `nSize` wide characters including its own NUL, the buffer is
    /// still always NUL-terminated (never simply left unterminated, a
    /// pre-Vista-only behavior this loader does not reproduce), and
    /// the return value is `nSize` itself - not the real needed
    /// length, the different convention
    /// [`Imports::bind_standard_file_io`]'s own `GetCurrentDirectoryW`
    /// uses for the same situation, so this is not a copy-paste of
    /// that helper.
    pub fn bind_standard_module_file_name(&mut self) {
        const PLACEHOLDER_MODULE_PATH: &str = "C:\\a.exe";

        let exports = Arc::clone(&self.exports);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "GetModuleFileNameW", 3, move |args| {
            let hmodule = args[0];
            let buf = args[1];
            let buflen = args[2];

            let is_self = hmodule == 0
                || exports
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .is_some_and(|ctx| ctx.base == hmodule);
            let path = if is_self {
                Some(PLACEHOLDER_MODULE_PATH.to_string())
            } else {
                library_names
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .iter()
                    .find(|&(_, &handle)| handle == hmodule)
                    .map(|(name, _)| name.clone())
            };
            let Some(path) = path else {
                return 0; // Real "unknown HMODULE" failure path.
            };

            let wide: Vec<u16> = path.encode_utf16().collect();
            if buf == 0 || buflen == 0 {
                return 0;
            }
            if (buflen as usize) > wide.len() {
                // Safety: `buf` is the caller's own real guest buffer,
                // `buflen` real `u16`s long, already confirmed large
                // enough (with room for the NUL) above.
                unsafe {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
                    (buf as usize as *mut u16).add(wide.len()).write(0);
                }
                wide.len() as u32
            } else {
                // Real too-small path: truncate to `buflen` wide
                // characters total, NUL-terminated within that count.
                let keep = buflen as usize - 1;
                // Safety: `buf` is the caller's own real guest buffer,
                // `buflen` real `u16`s long; `keep` leaves room for the
                // NUL this writes right after it.
                unsafe {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, keep);
                    (buf as usize as *mut u16).add(keep).write(0);
                }
                buflen
            }
        });
    }

    /// Binds `KERNEL32.dll`'s `LoadLibraryA`/`LoadLibraryW`/
    /// `LoadLibraryExW`/`FreeLibrary` - the first imports able to hand
    /// out a genuinely *second* `HMODULE`,
    /// [`Imports::bind_standard_self_module`]'s own `GetModuleHandleA`/
    /// `W`/`GetProcAddress` extended to recognize alongside this
    /// loader's own running module.
    ///
    /// A requested name resolves one of two real ways, never a guess:
    ///
    /// - If it already names a `KERNEL32.dll`/`ADVAPI32.dll`/... module
    ///   this table has at least one native Rust binding registered
    ///   under (a real, live check against [`Imports::table`] itself,
    ///   not a hard-coded list that could drift from it), there is no
    ///   real file to load at all — this whole project's own design is
    ///   to *reimplement* a real Windows system DLL's API surface
    ///   natively, never to execute Microsoft's own real binary for
    ///   it (which this project does not ship and has no license to).
    ///   A small, real, inert page (`mmap32bit`, `PROT_READ`, never
    ///   written to or executed) is allocated once per such name,
    ///   purely so its own real address makes an honest, unique,
    ///   never-colliding `HMODULE` — not a guessed sentinel that might
    ///   collide with a real one elsewhere. `GetProcAddress` against
    ///   this handle resolves through that same native table instead
    ///   of a real export list — see `bind_standard_self_module`'s own
    ///   doc for exactly how.
    /// - Otherwise, the name is a real path on the real host
    ///   filesystem, read verbatim (`std::fs::read`) — the same
    ///   no-path-translation-layer precedent `CreateFileW`'s own doc
    ///   already established (a guest path reaches a real syscall as-
    ///   is) — parsed as a real PE32 DLL, mapped, relocated, its own
    ///   imports resolved against this same `Imports::table` (so a
    ///   real guest DLL that itself calls back into `KERNEL32.dll`
    ///   works exactly as if it had been statically imported by the
    ///   original EXE), and locked down to its own real section
    ///   protections — reusing [`load_library_image`], the same real
    ///   function this crate's own test of `apply_section_protections`
    ///   already exercises, not a second, divergent copy of that
    ///   logic. The real mapped base becomes the `HMODULE`, the same
    ///   real fact `GetModuleHandleA`'s own doc already relies on.
    ///
    /// Either way, a name already loaded (by either path, looked up in
    /// [`Imports::library_names`] case-insensitively, the exact string
    /// the guest gave - no further normalization of a real path vs. a
    /// bare name is attempted, an honest limit of this loader's own
    /// total lack of a path-translation layer) resumes with that same
    /// real handle again, [`LoadedLibraryRecord::refcount`] incremented
    /// — real `LoadLibrary`'s own documented reference-counting
    /// contract, not a fresh copy loaded every call.
    ///
    /// `LoadLibraryExW`'s own `hFile`/`dwFlags` are not honored at all
    /// (always treated as an ordinary `LoadLibraryW` call) — a real,
    /// named gap, not a guess: `LOAD_LIBRARY_AS_DATAFILE`,
    /// `DONT_RESOLVE_DLL_REFERENCES`, and friends each change real
    /// Windows's own loading behavior in ways this loader does not
    /// model.
    ///
    /// Real `DllMain` is never called for a freshly mapped `Real`
    /// library — see [`load_library_image`]'s own doc for exactly why
    /// (a nested 32-bit excursion on the same real host thread that is
    /// still inside this very `LoadLibraryA`/`W` call, which this
    /// loader's `FS`-excursion state cannot support) and why that is
    /// an accepted, deliberate gap rather than an oversight: a guest
    /// that only calls `GetProcAddress` against the result and invokes
    /// what it finds directly — overwhelmingly the common real-world
    /// shape for a plugin-style DLL — needs no `DllMain` at all.
    ///
    /// `FreeLibrary` decrements the real handle's own refcount,
    /// resuming `0` (real Windows's own documented `FALSE`) for a
    /// handle this table never handed out at all; reaching zero really
    /// unmaps a `Real` library's own memory (`munmap32`, the same
    /// trust `VirtualFree` already places in a tracked mapping's own
    /// recorded length) but does nothing further for a `Native`
    /// one — there is no real memory of its own to free, and real
    /// Windows itself never actually unloads `kernel32.dll` either,
    /// whatever its own refcount says.
    pub fn bind_standard_dynamic_loading(&mut self) {
        fn load_library(
            table: &ImportTable,
            libraries: &Mutex<HashMap<u32, LoadedLibraryRecord>>,
            library_names: &Mutex<HashMap<String, u32>>,
            requested_name: &str,
        ) -> u32 {
            let key = requested_name.to_ascii_lowercase();

            if let Some(&handle) = library_names
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&key)
            {
                if let Some(record) = libraries.lock().unwrap_or_else(|p| p.into_inner()).get(&handle)
                {
                    record
                        .refcount
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                return handle;
            }

            let is_native = table
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .keys()
                .any(|(module, _)| *module == key);
            if is_native {
                let placeholder = mmap32bit(PAGE_SIZE, PROT_READ) as u32;
                libraries.lock().unwrap_or_else(|p| p.into_inner()).insert(
                    placeholder,
                    LoadedLibraryRecord {
                        kind: LoadedLibraryKind::Native {
                            module_name: key.clone(),
                        },
                        refcount: std::sync::atomic::AtomicU32::new(1),
                    },
                );
                library_names
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(key, placeholder);
                return placeholder;
            }

            let Ok(data) = std::fs::read(requested_name) else {
                return 0; // No such real file - real LoadLibrary's own documented failure.
            };
            let Ok((image, base, image_len)) = load_library_image(&data, table) else {
                return 0; // Malformed, or an import this table cannot resolve.
            };
            let Ok(exports) = image.exports() else {
                // Safety: `base`/`image_len` are the mapping
                // `load_library_image` just made, not yet handed to
                // anything else.
                unsafe {
                    munmap32(base, image_len);
                }
                return 0;
            };

            let base = base as u32;
            libraries.lock().unwrap_or_else(|p| p.into_inner()).insert(
                base,
                LoadedLibraryRecord {
                    kind: LoadedLibraryKind::Real { image_len, exports },
                    refcount: std::sync::atomic::AtomicU32::new(1),
                },
            );
            library_names
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(key, base);
            base
        }

        let table = Arc::clone(&self.table);
        let libraries = Arc::clone(&self.libraries);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "LoadLibraryA", 1, move |args| {
            load_library(&table, &libraries, &library_names, &read_ansi_string(args[0]))
        });
        let table = Arc::clone(&self.table);
        let libraries = Arc::clone(&self.libraries);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "LoadLibraryW", 1, move |args| {
            load_library(&table, &libraries, &library_names, &read_wide_string(args[0]))
        });
        let table = Arc::clone(&self.table);
        let libraries = Arc::clone(&self.libraries);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "LoadLibraryExW", 3, move |args| {
            // `args[1]` (hFile) / `args[2]` (dwFlags) - see this
            // method's own doc for why neither is honored.
            load_library(&table, &libraries, &library_names, &read_wide_string(args[0]))
        });

        let libraries = Arc::clone(&self.libraries);
        let library_names = Arc::clone(&self.library_names);
        self.bind("KERNEL32.dll", "FreeLibrary", 1, move |args| {
            let hmodule = args[0];
            let mut libs = libraries.lock().unwrap_or_else(|p| p.into_inner());
            let Some(record) = libs.get(&hmodule) else {
                return 0; // Not a real HMODULE this table ever handed out.
            };
            if record
                .refcount
                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed)
                != 1
            {
                return 1; // Still referenced elsewhere - real Windows keeps it mapped too.
            }
            // Reaching zero retires this handle for good - removed
            // from `library_names` too, not just `libraries`, so a
            // later `LoadLibraryA`/`W` call for the same name does not
            // find a stale name->handle entry pointing at memory this
            // same call is about to unmap.
            library_names
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|_, v| *v != hmodule);
            if let LoadedLibraryRecord {
                kind: LoadedLibraryKind::Real { image_len, .. },
                ..
            } = libs.remove(&hmodule).expect("just looked up above")
            {
                // Safety: `hmodule`/`image_len` are this table's own
                // still-live `Real` mapping, now removed from every
                // table that could still reach it, with this real
                // refcount having just reached zero.
                unsafe {
                    munmap32(hmodule as usize, image_len);
                }
            }
            1
        });
    }

    /// Binds `KERNEL32.dll`'s `RtlUnwind(TargetFrame, TargetIp,
    /// ExceptionRecord, ReturnValue)` to its own real two-pass-unwind
    /// semantics — confirmed against Wine's own
    /// `dlls/ntdll/signal_i386.c` rather than assumed: real `RtlUnwind`
    /// never itself jumps to `TargetIp` (real compiler-generated code
    /// does that, right after `call RtlUnwind` returns there). It
    /// calls each intervening `fs:[0]` frame's own handler in turn,
    /// with `EXCEPTION_UNWINDING` set in a real `EXCEPTION_RECORD`,
    /// unlinking each from the chain once its own handler returns
    /// `ExceptionContinueSearch`, then — once `TargetFrame` is reached —
    /// resumes exactly where it was itself called from, with
    /// `EAX = ReturnValue`.
    ///
    /// Calling each intervening handler this way — without ever truly
    /// returning to a single waiting Rust stack frame in between —
    /// uses [`GateOutcome::Jump`]/[`Continuation`] throughout
    /// ([`UnwindState`]/[`unwind_step`] carry the walk between calls),
    /// never [`call32_with_fs32_catching_faults`] or any other fresh
    /// excursion: this is still the *same* already-active excursion
    /// the guest's own call into `RtlUnwind` started, merely
    /// redirected, so `CALL_LOCK` (held for a fresh excursion's whole
    /// duration) is never touched at all — reusing
    /// `call32_with_fs32_catching_faults` here instead, from *inside*
    /// an already-active excursion, would deadlock on that same,
    /// non-reentrant lock.
    ///
    /// `call_esp` — this whole walk's one reserved patch of stack for
    /// every frame's own handler call — is `ARG_SLACK` below the real
    /// guest `ESP` [`current_frame`] reports at the moment `RtlUnwind`
    /// is itself called: free for exactly the reason [`dispatch_seh`]'s
    /// own `call_esp` already is (anything below the guest's real,
    /// current stack pointer is unused by anything still live).
    ///
    /// Honest, documented gaps: only a `NULL` `ExceptionRecord`
    /// argument is supported (this loader always builds its own
    /// minimal one, with no `CONTEXT` built alongside it at all —
    /// see [`UnwindState::record_addr`]'s own doc — rather than
    /// forwarding a real caller-supplied record; `NULL` is what real
    /// compiler-generated code actually passes for the ordinary case
    /// this exists for, a local unwind out of a `__try` with an
    /// enclosing `__finally`); any handler disposition other than
    /// `ExceptionContinueSearch` ends the walk early rather than
    /// implementing a real nested-exception/collided-unwind second
    /// pass — the same honest limit [`dispatch_seh`]'s own single-pass
    /// dispatch already carries, for the same reason.
    ///
    /// Also binds `UnhandledExceptionFilter` to real Windows's own
    /// documented default (`EXCEPTION_EXECUTE_HANDLER`, `1`): the
    /// genuinely correct answer for exactly this loader's own real
    /// situation — no debugger attached, no `SetUnhandledExceptionFilter`
    /// callback installed (not modeled at all, since nothing this
    /// loader binds ever calls it) — which is the one real case real
    /// Windows itself also falls through to this same default for.
    pub fn bind_standard_rtlunwind(&mut self) {
        let teb = Arc::clone(&self.teb);
        let unwind_state: Arc<Mutex<Option<UnwindState>>> = Arc::new(Mutex::new(None));
        let for_continuation = Arc::clone(&unwind_state);

        let continuation = Continuation::new(move |disposition| {
            let mut guard = for_continuation.lock().unwrap_or_else(|p| p.into_inner());
            let state = guard
                .as_mut()
                .expect("a Continuation only ever fires mid-walk, with state already set");
            if disposition != EXCEPTION_CONTINUE_SEARCH {
                return GateOutcome::Jump {
                    eip: state.finish_eip,
                    esp: state.finish_esp,
                    eax: state.return_value,
                };
            }
            // Safety: `teb_addr` is this run's own real, valid TEB;
            // unlinking this frame now mirrors exactly what a real
            // `__wine_pop_frame` does once a frame's own unwind-pass
            // handler call has returned.
            unsafe { (state.teb_addr as *mut u32).write(state.current_next) };
            unwind_step(state)
        });

        self.bind_with_outcome("KERNEL32.dll", "RtlUnwind", 4, move |args| {
            let target_frame = args[0];
            let return_value = args[3];
            let teb_addr = teb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .expect("RtlUnwind is only ever called once a real TEB exists");

            let (guest_esp, return_addr) = current_frame();
            let finish_eip = return_addr;
            let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4 * 4);
            // Unlike `ARG_SLACK`'s own 16 bytes (just `dispatch_seh`'s 4
            // real cdecl arguments - see `unwind_step`'s own doc for
            // why), this walk's own reserved headroom also needs a
            // slot for a real "return address" each handler's own
            // `ret` will find, since nothing here pushes one
            // automatically the way a genuine `call32` entry does.
            let call_esp = guest_esp - ARG_SLACK - 4;

            let scratch_len = EXCEPTION_RECORD_SIZE.next_multiple_of(PAGE_SIZE);
            let scratch_base = mmap32bit_at(0, scratch_len, PROT_READ | PROT_WRITE);
            // Deliberately leaked, not wrapped in a local `Mapping32`
            // guard: this walk's own scratch must outlive the Rust
            // call that allocates it (by this mechanism's whole
            // design, no Rust frame survives until the walk finishes),
            // the same single-image, single-call process model every
            // other scratch mapping in this loader already relies on
            // to make leaking it harmless (see `dispatch_seh`'s own
            // `_scratch_mapping` for the *can* free it immediately
            // case this one cannot be).
            let record_addr = scratch_base as u32;
            let flags = if target_frame == SEH_END_OF_CHAIN {
                EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND
            } else {
                EXCEPTION_UNWINDING
            };
            // Safety: `scratch_base` is a fresh mapping, `scratch_len`
            // bytes long, just allocated above with read/write
            // permission - `EXCEPTION_RECORD_SIZE` fits well within it.
            unsafe {
                let scratch = std::slice::from_raw_parts_mut(scratch_base as *mut u8, scratch_len);
                scratch[0..4].copy_from_slice(&0u32.to_le_bytes()); // ExceptionCode
                scratch[4..8].copy_from_slice(&flags.to_le_bytes()); // ExceptionFlags
            }

            // Safety: `call_esp` is real headroom below the guest's
            // own current stack pointer, just read via
            // `current_frame()` - the same convention `dispatch_seh`'s
            // own `call_esp` already relies on.
            unsafe { (call_esp as *mut u32).write(continuation.entry()) };

            let mut state = UnwindState {
                target_frame,
                return_value,
                finish_eip,
                finish_esp,
                teb_addr,
                record_addr,
                call_esp,
                current_rec: 0,
                current_next: 0,
                steps: 0,
            };
            let outcome = unwind_step(&mut state);
            *unwind_state.lock().unwrap_or_else(|p| p.into_inner()) = Some(state);
            outcome
        });

        self.bind("KERNEL32.dll", "UnhandledExceptionFilter", 1, |_args| {
            const EXCEPTION_EXECUTE_HANDLER: u32 = 1;
            EXCEPTION_EXECUTE_HANDLER
        });
    }

    /// Binds `KERNEL32.dll`'s `RaiseException` - a real installer
    /// import, and a *software*-raised counterpart to the real
    /// hardware-fault search [`dispatch_seh`] already performs, walking
    /// the very same real `fs:[0]` chain through the very same real
    /// cdecl handler-call protocol, but — unlike `dispatch_seh`, called
    /// only from [`load_and_run_with_imports`]'s own top level, once the
    /// guest's whole excursion has already ended in a Rust-visible
    /// error — entirely through [`GateOutcome::Jump`]/[`Continuation`],
    /// the same idiom `bind_standard_rtlunwind`/
    /// `bind_standard_enum_calendar_info` already use for calling back
    /// into guest code *without* ending the calling excursion: a
    /// `RaiseException` call still has a real guest caller waiting for
    /// it to behave like an ordinary call, should some handler decide
    /// `EXCEPTION_CONTINUE_SEARCH`.
    ///
    /// A handler that instead decides to *handle* the exception never
    /// needs anything special from this binding at all: real compiler-
    /// generated SEH handler code (`_except_handler3`/`4` and
    /// equivalents) that decides to run its own `__except` block does
    /// so by calling `RtlUnwind` itself (already bound) and jumping
    /// there directly - it never returns through the ordinary
    /// `EXCEPTION_DISPOSITION` channel at all for that case, so this
    /// walk only ever actually observes `EXCEPTION_CONTINUE_SEARCH` in
    /// practice, exactly like `dispatch_seh`'s own loop.
    ///
    /// The one real, deliberately named gap is `EXCEPTION_CONTINUE_EXECUTION`
    /// itself: resuming at the exact raise point with a handler-modified
    /// register set is not supported here (treated identically to an
    /// unhandled exception) even though `dispatch_seh`'s own hardware-
    /// fault path *can* honor it. Two real reasons, not one: a
    /// `RaiseException` call site has no real captured `EBX`/`ECX`/
    /// `EDX`/`ESI`/`EDI`/`EBP` to resume *with* in the first place (not
    /// saved anywhere by `tequila_gate_glue` — an ordinary call's
    /// registers are fully volatile, so nothing preserves them for a
    /// purpose like this); and even given real values, `GateOutcome`
    /// itself has no variant that resumes with an arbitrary register
    /// set the way `tequila_abi32::resume32_with_fs32_catching_faults`
    /// can (only `ReturnWide`'s own narrow `EDX` case exists). In
    /// practice this is a narrow gap, not a common one: a software
    /// exception's own filter logic "continuing" would just call
    /// `RaiseException` again with the same code, so real compiled code
    /// essentially never asks for this.
    ///
    /// An end-of-chain/unhandled exception real Windows's own default
    /// top-level filter would terminate the *whole* process for, same
    /// as [`load_and_run_with_imports`]'s own top-level fault handling
    /// already does for a hardware fault: every other thread is stopped
    /// first ([`terminate_other_threads`]), then [`GateOutcome::Exit`]
    /// ends this one, with the real exception code itself as the exit
    /// value — the same real, observable convention an actual crashed
    /// Windows process's own exit code often carries.
    pub fn bind_standard_raise_exception(&mut self) {
        let teb = Arc::clone(&self.teb);
        let threads = Arc::clone(&self.threads);
        let state: Arc<Mutex<Option<RaiseState>>> = Arc::new(Mutex::new(None));
        let for_continuation = Arc::clone(&state);

        let continuation = Continuation::new(move |disposition| {
            let mut guard = for_continuation.lock().unwrap_or_else(|p| p.into_inner());
            let raise_state = guard
                .as_mut()
                .expect("a Continuation only ever fires mid-walk, with state already set");
            if disposition == EXCEPTION_CONTINUE_SEARCH {
                return raise_step(raise_state);
            }
            // Any other disposition, EXCEPTION_CONTINUE_EXECUTION
            // included, is a named, deliberate gap - see this method's
            // own doc.
            terminate_other_threads(&raise_state.threads);
            GateOutcome::Exit(raise_state.exception_code)
        });

        self.bind_with_outcome("KERNEL32.dll", "RaiseException", 4, move |args| {
            let (code, flags, num_args, args_ptr) = (args[0], args[1], args[2], args[3]);
            let teb_addr = match *teb.lock().unwrap_or_else(|p| p.into_inner()) {
                Some(addr) => addr,
                // No real FS/TEB exists at all for this run - nothing
                // to search, the real "completely unhandled" outcome.
                None => {
                    terminate_other_threads(&threads);
                    return GateOutcome::Exit(code);
                }
            };

            let (guest_esp, return_addr) = current_frame();
            let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4 * 4);

            let scratch_len = EXCEPTION_RECORD_SIZE.next_multiple_of(PAGE_SIZE);
            let scratch_base = mmap32bit_at(0, scratch_len, PROT_READ | PROT_WRITE);
            // Deliberately leaked - the same single-image, single-call
            // process model `bind_standard_rtlunwind`'s own scratch
            // already relies on (see that method's own doc on
            // `UnwindState::record_addr`).
            let record_addr = scratch_base as u32;
            let context_addr = record_addr + EXCEPTION_RECORD_SIZE as u32;
            let num_params = num_args.min(15);
            // Safety: `scratch_base` is a fresh mapping, `scratch_len`
            // bytes long, just allocated above with read/write
            // permission - `EXCEPTION_RECORD_SIZE` plus the CONTEXT
            // right after it fit well within it.
            unsafe {
                let scratch = std::slice::from_raw_parts_mut(scratch_base as *mut u8, scratch_len);
                scratch[0..4].copy_from_slice(&code.to_le_bytes());
                scratch[4..8].copy_from_slice(&flags.to_le_bytes());
                scratch[8..12].copy_from_slice(&0u32.to_le_bytes()); // ExceptionRecord: not chained.
                scratch[12..16].copy_from_slice(&return_addr.to_le_bytes()); // ExceptionAddress.
                scratch[16..20].copy_from_slice(&num_params.to_le_bytes());
                if args_ptr != 0 {
                    for i in 0..num_params as usize {
                        let value = ((args_ptr as usize + i * 4) as *const u32).read();
                        let off = 20 + i * 4;
                        scratch[off..off + 4].copy_from_slice(&value.to_le_bytes());
                    }
                }
                // CONTEXT, i386 subset: CONTEXT_CONTROL | CONTEXT_INTEGER
                // | CONTEXT_SEGMENTS, the same flags `dispatch_seh` itself
                // claims - but every general register stays genuinely
                // `0` here, a named gap (see this method's own doc) -
                // only `Eip`/`Esp`/`SegCs`/`SegDs`/`SegEs` (the real
                // values this call site genuinely has) are filled in.
                let ctx = EXCEPTION_RECORD_SIZE;
                scratch[ctx..ctx + 4].copy_from_slice(&0x0001_0007u32.to_le_bytes());
                scratch[ctx + 148..ctx + 152].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes());
                scratch[ctx + 152..ctx + 156].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes());
                scratch[ctx + 184..ctx + 188].copy_from_slice(&return_addr.to_le_bytes()); // Eip.
                scratch[ctx + 188..ctx + 192].copy_from_slice(&u32::from(USER_CS32).to_le_bytes());
                scratch[ctx + 196..ctx + 200].copy_from_slice(&finish_esp.to_le_bytes()); // Esp.
                scratch[ctx + 200..ctx + 204].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes());
            }

            let call_esp = guest_esp - ARG_SLACK - 4;
            // Safety: `call_esp` is real headroom below the guest's own
            // current stack pointer, just read via `current_frame()` -
            // the same convention `dispatch_seh`'s and
            // `bind_standard_rtlunwind`'s own `call_esp` already rely
            // on. `[call_esp]` is this call's fake return address (a
            // handler's own `ret` lands on the shared `Continuation`
            // below); the four words above it are its real cdecl
            // arguments, `(ExceptionRecord, EstablisherFrame,
            // ContextRecord, DispatcherContext)` - `EstablisherFrame`
            // filled in per call by `raise_step`, `DispatcherContext`
            // always `0` - this loader never nests exceptions, the
            // same honest gap `dispatch_seh`'s own dispatch already
            // carries.
            unsafe {
                (call_esp as *mut u32).write(continuation.entry());
                ((call_esp + 4) as *mut u32).write(record_addr);
                ((call_esp + 12) as *mut u32).write(context_addr);
                ((call_esp + 16) as *mut u32).write(0);
            }

            // Safety: `teb_addr` is a real, valid TEB; `ExceptionList`
            // is `fs:[0]`, offset 0.
            let rec = unsafe { (teb_addr as *const u32).read() };
            let mut raise_state = RaiseState {
                call_esp,
                exception_code: code,
                next_rec: rec,
                threads: Arc::clone(&threads),
            };
            let outcome = raise_step(&mut raise_state);
            *state.lock().unwrap_or_else(|p| p.into_inner()) = Some(raise_state);
            outcome
        });
    }

    /// Binds `USER32.dll`'s window/message surface a real installer's
    /// own import table needs (`CreateWindowExW`, `TranslateMessage`,
    /// `CallWindowProcW`, `PeekMessageW`, `GetSystemMetrics`,
    /// `SetWindowLongW`, `MessageBoxW`/`MessageBoxA`, `DestroyWindow`,
    /// `MsgWaitForMultipleObjects`, `LoadStringW`, `ExitWindowsEx`,
    /// `DispatchMessageW`), plus `RegisterClassExW`/`PostQuitMessage` -
    /// not themselves in that table, but the natural, necessary
    /// companions any real caller of `CreateWindowExW` with a custom
    /// window procedure needs, and the only way a fixture here can
    /// exercise this binding's own real guest-callback dispatch at
    /// all.
    ///
    /// Built entirely on [`WindowSystem`], the pure,
    /// host/display-independent window/message-queue model
    /// `tequila-runtime`'s own real (64-bit-ABI) window adapter
    /// (`behaviors/window.rs`, already proven against a real app)
    /// already builds on - this is this crate's own 32-bit-ABI
    /// encoding of the very same model (real `WNDCLASSEXW`/`MSG`/
    /// `CREATESTRUCT` byte layouts, `Gate`'s own
    /// `GateOutcome::Jump`/[`Continuation`] idiom in place of that
    /// adapter's own nested-call mechanism for calling a window
    /// procedure), not a second implementation of the model itself.
    ///
    /// `CreateWindowExW` sends real `WM_NCCREATE` then `WM_CREATE` to
    /// the new window's own procedure before returning, exactly as
    /// real Windows does (confirmed against `tequila-runtime`'s own
    /// adapter) - a two-step `GateOutcome::Jump`/[`Continuation`]
    /// walk, the same structure [`raise_step`]/[`unwind_step`] already
    /// establish, but kept on a real stack
    /// ([`CreateWindowState`]'s own doc says why) rather than a single
    /// shared slot. `DestroyWindow` sends only `WM_DESTROY`, not also
    /// the real `WM_NCDESTROY` - a narrower, named gap than
    /// `CreateWindowExW`'s own two-message sequence, since far fewer
    /// real window procedures depend on it.
    ///
    /// Honest, named gaps, not fabricated behavior:
    ///
    /// - No class is ever pre-registered: a real system class (the
    ///   dialog class, `"BUTTON"`, ...) a guest never itself
    ///   registers through `RegisterClassExW` is simply not found
    ///   (`ClassNotFound`) - the same real outcome actual Windows
    ///   gives an unregistered name, not a degraded stand-in for one.
    /// - `TranslateMessage` always returns `FALSE`: there is no real
    ///   keyboard input source behind this loader to ever translate.
    /// - `WM_PAINT`/`WindowSystem`'s own `Next::Paint` is never
    ///   delivered - no real display exists yet, the same gap
    ///   `tequila_window`'s own crate doc already names.
    /// - `GetSystemMetrics` only answers `SM_CXSCREEN`/`SM_CYSCREEN`
    ///   (from `WindowSystem::screen()`); everything else is `0`.
    /// - `LoadStringW` always fails: no real `RT_STRING`
    ///   resource-block parser exists yet.
    /// - `MsgWaitForMultipleObjects` never genuinely blocks on a
    ///   handle, only ever checks this thread's own message queue
    ///   once (`WAIT_TIMEOUT` otherwise, regardless of
    ///   `dwMilliseconds`) - a guest that relies on it to truly sleep
    ///   busy-polls instead, still correctly, just busier.
    /// - `ExitWindowsEx` answers `TRUE` without really logging off or
    ///   restarting anything, the same honest-gap convention
    ///   `UnhandledExceptionFilter`'s own binding already uses.
    pub fn bind_standard_windows(&mut self) {
        const WM_DESTROY: u32 = 0x0002;
        const WM_QUIT: u32 = 0x0012;

        let epoch = std::time::Instant::now();
        let now_ms = move || epoch.elapsed().as_millis() as u32;

        // ---- RegisterClassExW ----------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "RegisterClassExW", 1, move |args| {
                let ptr = args[0];
                if ptr == 0 {
                    return 0;
                }
                // Safety: a real guest pointer to a real WNDCLASSEXW,
                // 48 real bytes, the same trust every other struct
                // this file reads from guest memory already places in
                // its caller.
                let read_u32_at = |off: u32| unsafe { ((ptr + off) as *const u32).read() };
                let class_name_ptr = read_u32_at(40);
                if class_name_ptr == 0 {
                    return 0;
                }
                let class = Class {
                    name: read_wide_string(class_name_ptr),
                    atom: 0,
                    style: read_u32_at(4),
                    wndproc: read_u32_at(8) as u64,
                    class_extra: read_u32_at(12),
                    window_extra: read_u32_at(16),
                    instance: read_u32_at(20) as u64,
                    icon: read_u32_at(24) as u64,
                    cursor: read_u32_at(28) as u64,
                    background: read_u32_at(32) as u64,
                    menu_name: read_u32_at(36) as u64,
                    small_icon: read_u32_at(44) as u64,
                    extra_bytes: Vec::new(),
                    unicode: true,
                };
                let mut ws = windows.lock().unwrap_or_else(|p| p.into_inner());
                match ws.register_class(class) {
                    Ok(atom) => atom as u32,
                    Err(_) => 0,
                }
            });
        }

        // ---- CreateWindowExW -------------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            let stack: Arc<Mutex<Vec<CreateWindowState>>> = Arc::new(Mutex::new(Vec::new()));
            let for_continuation = Arc::clone(&stack);
            let continuation =
                Continuation::new(move |reply| create_window_continue(&for_continuation, reply));

            self.bind_with_outcome("USER32.dll", "CreateWindowExW", 12, move |args| {
                let (ex_style, class_ptr, name_ptr, style) = (args[0], args[1], args[2], args[3]);
                let (x, y, width, height) =
                    (args[4] as i32, args[5] as i32, args[6] as i32, args[7] as i32);
                let (parent, menu, instance, param) = (args[8], args[9], args[10], args[11]);

                let class_key_name;
                let class_key = if (class_ptr >> 16) == 0 {
                    // MAKEINTATOM: a registered class's own atom, in
                    // the low word, exactly as real CreateWindowExW
                    // accepts.
                    ClassKey::Atom(class_ptr as u16)
                } else {
                    class_key_name = read_wide_string(class_ptr);
                    ClassKey::Name(&class_key_name)
                };

                let thread = unsafe { gettid() as u32 };
                let spec = WindowSpec {
                    class: class_key,
                    style,
                    ex_style,
                    placement: Placement {
                        x,
                        y,
                        width,
                        height,
                    },
                    parent: parent as u64,
                    id: menu as u64,
                    instance: instance as u64,
                };

                let (hwnd, proc, rect) = {
                    let mut ws = windows.lock().unwrap_or_else(|p| p.into_inner());
                    let hwnd = match ws.create_window(spec, thread) {
                        Ok(hwnd) => hwnd,
                        Err(_) => return GateOutcome::Return(0),
                    };
                    let window = ws.window(hwnd).expect("just created");
                    (hwnd, window.wndproc as u32, window.rect)
                };

                // A fresh CREATESTRUCT, deliberately leaked - the same
                // single-image, single-call process model this file's
                // other scratch allocations already rely on (see
                // `UnwindState::record_addr`'s own doc).
                let cs_len = 48usize.next_multiple_of(PAGE_SIZE);
                let cs_base = mmap32bit_at(0, cs_len, PROT_READ | PROT_WRITE);
                let cs_addr = cs_base as u32;
                // Safety: `cs_base` is a fresh mapping, `cs_len` bytes
                // long, just allocated above with read/write
                // permission - the real 48-byte CREATESTRUCT fits well
                // within it.
                unsafe {
                    let scratch = std::slice::from_raw_parts_mut(cs_base as *mut u8, cs_len);
                    scratch[0..4].copy_from_slice(&param.to_le_bytes());
                    scratch[4..8].copy_from_slice(&instance.to_le_bytes());
                    scratch[8..12].copy_from_slice(&menu.to_le_bytes());
                    scratch[12..16].copy_from_slice(&parent.to_le_bytes());
                    scratch[16..20].copy_from_slice(&rect.height().to_le_bytes());
                    scratch[20..24].copy_from_slice(&rect.width().to_le_bytes());
                    scratch[24..28].copy_from_slice(&rect.top.to_le_bytes());
                    scratch[28..32].copy_from_slice(&rect.left.to_le_bytes());
                    scratch[32..36].copy_from_slice(&style.to_le_bytes());
                    scratch[36..40].copy_from_slice(&name_ptr.to_le_bytes());
                    scratch[40..44].copy_from_slice(&class_ptr.to_le_bytes());
                    scratch[44..48].copy_from_slice(&ex_style.to_le_bytes());
                }

                let (guest_esp, return_addr) = current_frame();
                let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4 * 12);
                let call_esp = guest_esp - ARG_SLACK - 4;
                // Safety: `call_esp` is real headroom below the
                // guest's own current stack pointer, the same
                // convention every other nested-call binding in this
                // file already relies on.
                unsafe {
                    write_wndproc_call(
                        call_esp,
                        continuation.entry(),
                        hwnd as u32,
                        WM_NCCREATE,
                        0,
                        cs_addr,
                    );
                }
                stack.lock().unwrap_or_else(|p| p.into_inner()).push(CreateWindowState {
                    hwnd,
                    cs_addr,
                    call_esp,
                    continuation_entry: continuation.entry(),
                    finish_eip: return_addr,
                    finish_esp,
                    stage: CreateWindowStage::NcCreate,
                    windows: Arc::clone(&windows),
                });

                GateOutcome::Jump {
                    eip: proc,
                    esp: call_esp,
                    eax: 0,
                }
            });
        }

        // ---- DestroyWindow ----------------------------------------------
        // Named gap: sends real WM_DESTROY, not also WM_NCDESTROY - see
        // this method's own doc.
        {
            let windows = Arc::clone(&self.windows);
            let stack: Arc<Mutex<Vec<DestroyState>>> = Arc::new(Mutex::new(Vec::new()));
            let for_continuation = Arc::clone(&stack);
            let continuation = Continuation::new(move |reply| destroy_continue(&for_continuation, reply));

            self.bind_with_outcome("USER32.dll", "DestroyWindow", 1, move |args| {
                let hwnd = args[0] as u64;
                let proc = {
                    let ws = windows.lock().unwrap_or_else(|p| p.into_inner());
                    match ws.window(hwnd) {
                        Some(w) => w.wndproc as u32,
                        None => return GateOutcome::Return(0),
                    }
                };
                let (guest_esp, return_addr) = current_frame();
                let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4);
                let call_esp = guest_esp - ARG_SLACK - 4;
                stack.lock().unwrap_or_else(|p| p.into_inner()).push(DestroyState {
                    hwnd,
                    finish_eip: return_addr,
                    finish_esp,
                    windows: Arc::clone(&windows),
                });
                // Safety: as `CreateWindowExW`'s own call above.
                unsafe {
                    write_wndproc_call(call_esp, continuation.entry(), hwnd as u32, WM_DESTROY, 0, 0);
                }
                GateOutcome::Jump {
                    eip: proc,
                    esp: call_esp,
                    eax: 0,
                }
            });
        }

        // ---- TranslateMessage --------------------------------------------
        // Named gap: always FALSE - no real keyboard input source
        // exists to ever translate a WM_KEYDOWN into a WM_CHAR.
        self.bind("USER32.dll", "TranslateMessage", 1, |_args| 0);

        // ---- PeekMessageW -------------------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "PeekMessageW", 5, move |args| {
                let (msg_ptr, hwnd_filter, min, max, remove_flags) =
                    (args[0], args[1], args[2], args[3], args[4]);
                if msg_ptr == 0 {
                    return 0;
                }
                let window = if hwnd_filter == 0 {
                    tequila_window::WindowFilter::Any
                } else {
                    tequila_window::WindowFilter::Window(hwnd_filter as u64)
                };
                let filter = Filter { window, min, max };
                let thread = unsafe { gettid() as u32 };
                let remove = remove_flags & 1 != 0;
                let next = windows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .next(thread, &filter, remove, u64::from(now_ms()));
                match next {
                    Some(Next::Message(m)) => {
                        // Safety: `msg_ptr` is the guest's own real
                        // MSG*, at least 28 bytes, the same trust
                        // every other struct-out-parameter binding in
                        // this file already places in its caller.
                        unsafe {
                            write_msg32(
                                msg_ptr,
                                m.hwnd as u32,
                                m.message,
                                m.wparam as u32,
                                m.lparam as u32,
                                m.time,
                            );
                        }
                        1
                    }
                    Some(Next::Quit(code)) => {
                        // Safety: as above.
                        unsafe {
                            write_msg32(msg_ptr, 0, WM_QUIT, code as u32, 0, now_ms());
                        }
                        1
                    }
                    Some(Next::Paint(_)) | None => 0,
                }
            });
        }

        // ---- DispatchMessageW / CallWindowProcW ---------------------------
        {
            let windows = Arc::clone(&self.windows);
            let stack: Arc<Mutex<Vec<RelayState>>> = Arc::new(Mutex::new(Vec::new()));
            let for_continuation = Arc::clone(&stack);
            let continuation = Continuation::new(move |reply| relay_continue(&for_continuation, reply));

            {
                let windows = Arc::clone(&windows);
                let stack = Arc::clone(&stack);
                let continuation_entry = continuation.entry();
                self.bind_with_outcome("USER32.dll", "DispatchMessageW", 1, move |args| {
                    let msg_ptr = args[0];
                    if msg_ptr == 0 {
                        return GateOutcome::Return(0);
                    }
                    // Safety: as `PeekMessageW`'s own read above.
                    let read_u32_at = |off: u32| unsafe { ((msg_ptr + off) as *const u32).read() };
                    let hwnd = read_u32_at(0) as u64;
                    if hwnd == 0 {
                        return GateOutcome::Return(0);
                    }
                    let (message, wparam, lparam) = (read_u32_at(4), read_u32_at(8), read_u32_at(12));
                    let proc = {
                        let ws = windows.lock().unwrap_or_else(|p| p.into_inner());
                        match ws.window(hwnd) {
                            Some(w) if w.wndproc != 0 => w.wndproc as u32,
                            _ => return GateOutcome::Return(0),
                        }
                    };
                    let (guest_esp, return_addr) = current_frame();
                    let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4);
                    let call_esp = guest_esp - ARG_SLACK - 4;
                    stack.lock().unwrap_or_else(|p| p.into_inner()).push(RelayState {
                        finish_eip: return_addr,
                        finish_esp,
                    });
                    // Safety: as `CreateWindowExW`'s own call above.
                    unsafe {
                        write_wndproc_call(call_esp, continuation_entry, hwnd as u32, message, wparam, lparam);
                    }
                    GateOutcome::Jump {
                        eip: proc,
                        esp: call_esp,
                        eax: 0,
                    }
                });
            }

            {
                let continuation_entry = continuation.entry();
                self.bind_with_outcome("USER32.dll", "CallWindowProcW", 5, move |args| {
                    let (proc, hwnd, message, wparam, lparam) =
                        (args[0], args[1], args[2], args[3], args[4]);
                    if proc == 0 {
                        return GateOutcome::Return(0);
                    }
                    let (guest_esp, return_addr) = current_frame();
                    let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4 * 5);
                    let call_esp = guest_esp - ARG_SLACK - 4;
                    stack.lock().unwrap_or_else(|p| p.into_inner()).push(RelayState {
                        finish_eip: return_addr,
                        finish_esp,
                    });
                    // Safety: as `CreateWindowExW`'s own call above.
                    unsafe {
                        write_wndproc_call(call_esp, continuation_entry, hwnd, message, wparam, lparam);
                    }
                    GateOutcome::Jump {
                        eip: proc,
                        esp: call_esp,
                        eax: 0,
                    }
                });
            }
        }

        // ---- GetSystemMetrics ----------------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "GetSystemMetrics", 1, move |args| {
                const SM_CXSCREEN: u32 = 0;
                const SM_CYSCREEN: u32 = 1;
                let (w, h) = windows.lock().unwrap_or_else(|p| p.into_inner()).screen();
                match args[0] {
                    SM_CXSCREEN => w,
                    SM_CYSCREEN => h,
                    _ => 0,
                }
            });
        }

        // ---- SetWindowLongW -------------------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "SetWindowLongW", 3, move |args| {
                const GWL_WNDPROC: u32 = 0xFFFF_FFFC; // -4
                const GWL_STYLE: u32 = 0xFFFF_FFF0; // -16
                const GWL_EXSTYLE: u32 = 0xFFFF_FFEC; // -20
                const GWL_USERDATA: u32 = 0xFFFF_FFEB; // -21
                let (hwnd, index, new_value) = (args[0] as u64, args[1], args[2]);
                let mut ws = windows.lock().unwrap_or_else(|p| p.into_inner());
                let Some(w) = ws.window_mut(hwnd) else {
                    return 0;
                };
                match index {
                    GWL_WNDPROC => std::mem::replace(&mut w.wndproc, new_value as u64) as u32,
                    GWL_STYLE => std::mem::replace(&mut w.style, new_value),
                    GWL_EXSTYLE => std::mem::replace(&mut w.ex_style, new_value),
                    GWL_USERDATA => std::mem::replace(&mut w.user_data, new_value as u64) as u32,
                    _ => 0,
                }
            });
        }

        // ---- MessageBoxW / MessageBoxA -------------------------------------
        // Headless: answers the real default button id for the real
        // button-set `uType` names, without ever really showing
        // anything - the same "no display yet" stance `tequila_window`
        // itself already takes.
        fn default_button_id(ty: u32) -> u32 {
            const IDOK: u32 = 1;
            const IDABORT: u32 = 3;
            const IDRETRY: u32 = 4;
            const IDYES: u32 = 6;
            match ty & 0xF {
                2 => IDABORT,           // MB_ABORTRETRYIGNORE
                3 | 4 => IDYES,         // MB_YESNOCANCEL / MB_YESNO
                5 => IDRETRY,           // MB_RETRYCANCEL
                _ => IDOK,              // MB_OK / MB_OKCANCEL
            }
        }
        self.bind("USER32.dll", "MessageBoxW", 4, |args| default_button_id(args[3]));
        self.bind("USER32.dll", "MessageBoxA", 4, |args| default_button_id(args[3]));

        // ---- MsgWaitForMultipleObjects --------------------------------------
        // Named gap: never genuinely blocks on a handle - see this
        // method's own doc.
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "MsgWaitForMultipleObjects", 5, move |args| {
                const WAIT_TIMEOUT: u32 = 0x102;
                let count = args[0];
                let thread = unsafe { gettid() as u32 };
                let has_message = windows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .next(thread, &Filter::ALL, false, 0)
                    .is_some();
                if has_message {
                    count
                } else {
                    WAIT_TIMEOUT
                }
            });
        }

        // ---- LoadStringW ------------------------------------------------------
        // Named gap: always fails - no real RT_STRING resource-block
        // parser exists yet.
        self.bind("USER32.dll", "LoadStringW", 4, |_args| 0);

        // ---- ExitWindowsEx ------------------------------------------------------
        self.bind("USER32.dll", "ExitWindowsEx", 2, |_args| 1);

        // ---- PostQuitMessage --------------------------------------------------
        {
            let windows = Arc::clone(&self.windows);
            self.bind("USER32.dll", "PostQuitMessage", 1, move |args| {
                let thread = unsafe { gettid() as u32 };
                windows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .post_quit(thread, args[0] as i32);
                0
            });
        }
    }

    /// Binds `KERNEL32.dll`'s `MultiByteToWideChar`/`WideCharToMultiByte`
    /// — confirmed, via a fresh `objdump -p` of the real
    /// `RootsMagic-12-Setup.exe` installer's own import table, to be
    /// the single most load-bearing pair among everything this loader
    /// had not yet bound: almost every other wide-string-consuming
    /// import that real installer calls needs a guest's own narrow
    /// strings converted to call at all.
    ///
    /// Both accept only a real, honest subset of code pages a guest
    /// could name — `CP_ACP` (`0`), `437`/`1252` (`437` only for
    /// `MultiByteToWideChar`; real Windows's own `WideCharToMultiByte`
    /// never accepted `437` as a valid *target* either, not an
    /// asymmetry invented here), and `CP_UTF8` (`65001`) — the same
    /// handful `tequila-runtime`'s own already-field-tested
    /// `TEXT.ANSI_TO_WIDE`/`TEXT.WIDE_TO_ANSI` bindings
    /// (`crates/tequila-runtime/src/behaviors/version.rs`) accept,
    /// this loader's first pair whose accepted-codepage *list* is
    /// deliberately ported from there rather than independently
    /// re-derived, for the same reason this whole project avoids
    /// guessing real behavior twice. Any other `CodePage` value, a
    /// NULL source pointer, or a zero count resumes with `0` and sets
    /// no last-error value — the same "correctness over completeness"
    /// choice `FindResourceA`/`FindResourceW` already make for an
    /// unresolvable lookup rather than a real Win32 error code.
    ///
    /// `CP_UTF8` is decoded/encoded as real UTF-8 both ways — genuine
    /// `str::from_utf8_lossy`/`String::as_bytes`, not a byte-for-byte
    /// approximation — deliberately *more* correct here than
    /// `tequila-runtime`'s own `MultiByteToWideChar` binding, which
    /// treats every code page's source bytes identically
    /// (`char::from(byte)`, a real one-byte-per-character mapping) even
    /// under `CP_UTF8`, silently mis-decoding any real multi-byte UTF-8
    /// sequence rather than genuinely decoding it — harmless there only
    /// because nothing yet calls it with non-ASCII UTF-8 content; worth
    /// back-porting, not repeated here. The other three code pages —
    /// `0`/`437`/`1252` — are still only a real one-byte-per-character
    /// Latin-1-shaped approximation in both directions (`char::from(byte)`
    /// one way, `ch as u32 <= 0xff` the other) with no genuine per-code-page
    /// table behind any of them — the same honest simplification
    /// `tequila-runtime`'s own binding already made, not improved on
    /// here since no real fixture needs more.
    ///
    /// `WideCharToMultiByte` substitutes `'?'` for any character a
    /// non-`UTF8` target code page can't represent (above `0xFF`),
    /// reporting that through `lpUsedDefaultChar` when given — real
    /// Windows's own documented fallback, not invented here — and
    /// refuses `lpDefaultChar`/`lpUsedDefaultChar` outright under
    /// `CP_UTF8`, also real Windows's own documented restriction.
    ///
    /// `cbMultiByte`/`cchWideChar == -1` is the real Win32 convention
    /// for "the source is NUL-terminated; measure it", and, for
    /// `MultiByteToWideChar`, means the resumed count includes a
    /// trailing NUL too — real Windows's own documented behavior; an
    /// explicit positive count converts exactly that many units, NUL
    /// or not. A `0`-or-NULL destination buffer on either asks only
    /// for the required size, also real Windows's own documented
    /// convention for both. A real, too-small destination buffer
    /// resumes with `0` without writing anything — real Windows would
    /// also set `ERROR_INSUFFICIENT_BUFFER`; this loader does not, the
    /// same no-last-error-integration gap already named above.
    ///
    /// Also binds `CompareStringOrdinal`, porting real Windows's own
    /// `RtlCompareUnicodeStrings` algorithm directly (confirmed
    /// against Wine's own `dlls/ntdll/locale.c`): compare
    /// `min(len1, len2)` real UTF-16 code units in raw ordinal order,
    /// with ties on a common prefix broken by the real lengths
    /// (the shorter string sorts first). A negative length is the
    /// real Win32 "the source is NUL-terminated; measure it"
    /// convention, same as above. `bIgnoreCase` folds only real ASCII
    /// `a`-`z` to `A`-`Z` before comparing — not an invented
    /// shortcut: it is real `RtlCompareUnicodeStrings`'s own
    /// documented *other* real code path, `casemap_ascii`, the exact
    /// fallback real Windows itself already takes "when the locale
    /// isn't set up yet" (confirmed against the same source,
    /// `dlls/ntdll/locale_private.h`) — genuinely correct for this
    /// loader's own situation of having no real per-codepoint
    /// Unicode case-folding table at all, not a simplification of a
    /// table this loader chose not to build.
    ///
    /// Also binds `USER32.dll`'s `CharNextW`/`CharUpperW`/
    /// `CharUpperBuffW`/`CharLowerBuffW` and `KERNEL32.dll`'s
    /// `LCMapStringW` — none of these five need a real window or
    /// message queue at all, unlike the rest of `USER32.dll`'s own
    /// still-unbound surface, so they are bound here rather than
    /// waiting on that later, separate phase.
    ///
    /// `CharNextW` is real Windows's own actual implementation
    /// (confirmed against Wine's `dlls/kernelbase/string.c`): just
    /// `if (*x) x++; return x;` — no real surrogate-pair handling at
    /// all, so this is a faithful port, not a simplification of one.
    /// `CharUpperW`/`CharUpperBuffW` real Windows's own
    /// `CharUpperBuffW` is documented as a thin wrapper over
    /// `LCMapStringW(LOCALE_USER_DEFAULT, LCMAP_UPPERCASE, ...)`
    /// (confirmed against the same source) — the same real function
    /// this binds separately below, so `CharUpperW`'s own real
    /// dual-mode contract (`IS_INTRESOURCE` — confirmed against
    /// MinGW's own `winuser.h`: a "pointer" whose high 16 bits are
    /// zero is really a single `WCHAR` passed by value, not a real
    /// pointer at all, a real Win32 convention also used for
    /// resource ids) is this binding's own real job, not a
    /// fabrication. `CharLowerBuffW` is `CharUpperBuffW`'s own real
    /// mirror. Every one of these, like `CompareStringOrdinal`
    /// above, folds only real ASCII `a`-`z`/`A`-`Z` — the same
    /// named, honest limit, not a full Unicode case table.
    ///
    /// `LCMapStringW` itself is bound only for `LCMAP_LOWERCASE`/
    /// `LCMAP_UPPERCASE` exactly (no other flag, alone or combined) —
    /// every other real flag (`LCMAP_SORTKEY`, `LCMAP_HIRAGANA`, …)
    /// needs real locale/Unicode tables this loader has none of, so
    /// it genuinely fails for them rather than guess — an honest,
    /// named gap, the same shape `GetTokenInformation`'s own
    /// single-supported-class limit already has. A negative
    /// `cchSrc` is the real Win32 "NUL-terminated; measure it"
    /// convention, here *including* the terminator in the resumed
    /// count — confirmed against Wine's own `LCMapStringEx`
    /// (`srclen = lstrlenW(src) + 1`), the same convention
    /// `MultiByteToWideChar` above already follows; a `0`-or-NULL
    /// destination asks only for the required size, also already
    /// established above.
    pub fn bind_standard_text_conversion(&mut self) {
        self.bind("KERNEL32.dll", "MultiByteToWideChar", 6, |args| {
            let code_page = args[0];
            let source = args[2];
            let count = args[3] as i32;
            let dest = args[4];
            let capacity = args[5] as i32;
            if !matches!(code_page, 0 | 437 | 1252 | 65001) || source == 0 || count == 0 {
                return 0;
            }
            // Safety: `source` is the guest's own pointer, the same
            // trust this loader already places in every other
            // string-taking import's own pointer argument; a real
            // NUL-terminated multibyte string has a real 0 byte
            // somewhere at or after it.
            let raw: Vec<u8> = if count == -1 {
                unsafe { std::ffi::CStr::from_ptr(source as usize as *const i8) }
                    .to_bytes()
                    .to_vec()
            } else if count > 0 {
                unsafe { std::slice::from_raw_parts(source as usize as *const u8, count as usize) }
                    .to_vec()
            } else {
                return 0;
            };
            let text = if code_page == 65001 {
                String::from_utf8_lossy(&raw).into_owned()
            } else {
                raw.iter().map(|&b| char::from(b)).collect::<String>()
            };
            let mut units: Vec<u16> = text.encode_utf16().collect();
            if count == -1 {
                units.push(0);
            }
            let needed = units.len() as u32;
            if dest == 0 || capacity == 0 {
                return needed;
            }
            if (capacity as u32) < needed {
                return 0;
            }
            // Safety: `dest..dest + needed * 2` is this loader's own
            // trusted guest-memory contract, the same trust already
            // placed in every other pointer argument.
            unsafe {
                let out = std::slice::from_raw_parts_mut(dest as usize as *mut u16, needed as usize);
                out.copy_from_slice(&units);
            }
            needed
        });

        self.bind("KERNEL32.dll", "WideCharToMultiByte", 8, |args| {
            let code_page = args[0];
            let source = args[2];
            let count = args[3] as i32;
            let dest = args[4];
            let capacity = args[5];
            let default_char = args[6];
            let used_default = args[7];
            if source == 0 || !matches!(code_page, 0 | 1252 | 65001) {
                return 0;
            }
            if code_page == 65001 && (default_char != 0 || used_default != 0) {
                return 0;
            }
            let wide: Vec<u16> = if count == -1 {
                let mut units = Vec::new();
                let mut p = source as usize as *const u16;
                loop {
                    // Safety: a real NUL-terminated UTF-16LE guest
                    // string has a real `u16` 0 somewhere at or after
                    // `source`, the same contract
                    // `resource_id_matches_wide` already relies on.
                    let unit = unsafe { p.read_unaligned() };
                    if unit == 0 {
                        break;
                    }
                    units.push(unit);
                    p = p.wrapping_add(1);
                }
                units
            } else if count > 0 {
                // Safety: as above - `source..source + count * 2` is
                // this loader's own trusted guest-memory contract.
                unsafe { std::slice::from_raw_parts(source as usize as *const u16, count as usize) }
                    .to_vec()
            } else {
                return 0;
            };
            let text = String::from_utf16_lossy(&wide);
            let includes_nul = count == -1;
            let (mut bytes, used_substitution) = if code_page == 65001 {
                (text.as_bytes().to_vec(), false)
            } else {
                let mut substituted = false;
                let bytes = text
                    .chars()
                    .map(|ch| {
                        if ch as u32 <= 0xff {
                            ch as u8
                        } else {
                            substituted = true;
                            b'?'
                        }
                    })
                    .collect();
                (bytes, substituted)
            };
            if includes_nul {
                bytes.push(0);
            }
            if used_default != 0 {
                // Safety: guest pointer, the same trust already placed
                // in every other pointer argument.
                unsafe {
                    (used_default as usize as *mut u32).write(u32::from(used_substitution));
                }
            }
            if dest == 0 || capacity == 0 {
                return bytes.len() as u32;
            }
            if capacity < bytes.len() as u32 {
                return 0;
            }
            // Safety: guest pointer, the same trust already placed in
            // every other pointer argument.
            unsafe {
                let out = std::slice::from_raw_parts_mut(dest as usize as *mut u8, bytes.len());
                out.copy_from_slice(&bytes);
            }
            bytes.len() as u32
        });

        // Shared by `CompareStringOrdinal` and `CompareStringW` below -
        // see `CompareStringW`'s own doc for why both reduce to the
        // same ASCII-only comparison.
        fn read_units(ptr: u32, len: i32) -> Vec<u16> {
            if len < 0 {
                let mut v = Vec::new();
                let mut p = ptr as usize as *const u16;
                loop {
                    // Safety: a real NUL-terminated guest string,
                    // the same contract `read_wide_string` relies on.
                    let u = unsafe { p.read_unaligned() };
                    if u == 0 {
                        break;
                    }
                    v.push(u);
                    p = p.wrapping_add(1);
                }
                v
            } else {
                // Safety: a real guest buffer, `len` real `u16` code units long.
                unsafe { std::slice::from_raw_parts(ptr as usize as *const u16, len as usize).to_vec() }
            }
        }
        fn casemap_ascii(ch: u16) -> u16 {
            if (u16::from(b'a')..=u16::from(b'z')).contains(&ch) {
                ch - (u16::from(b'a') - u16::from(b'A'))
            } else {
                ch
            }
        }

        self.bind("KERNEL32.dll", "CompareStringOrdinal", 5, |args| {
            const CSTR_LESS_THAN: u32 = 1;
            const CSTR_EQUAL: u32 = 2;
            const CSTR_GREATER_THAN: u32 = 3;

            let (str1, len1, str2, len2, ignore_case) =
                (args[0], args[1] as i32, args[2], args[3] as i32, args[4] != 0);
            if str1 == 0 || str2 == 0 {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }

            let s1 = read_units(str1, len1);
            let s2 = read_units(str2, len2);
            let n = s1.len().min(s2.len());
            let mut cmp = 0i32;
            for i in 0..n {
                let (a, b) = if ignore_case {
                    (casemap_ascii(s1[i]), casemap_ascii(s2[i]))
                } else {
                    (s1[i], s2[i])
                };
                cmp = i32::from(a) - i32::from(b);
                if cmp != 0 {
                    break;
                }
            }
            if cmp == 0 {
                cmp = s1.len() as i32 - s2.len() as i32;
            }

            if cmp < 0 {
                CSTR_LESS_THAN
            } else if cmp > 0 {
                CSTR_GREATER_THAN
            } else {
                CSTR_EQUAL
            }
        });

        // `CompareStringW` - a real installer import, reusing
        // `CompareStringOrdinal`'s own `read_units`/`casemap_ascii`
        // helpers just above rather than a second copy: this loader
        // only ever reports one real locale (`LCID_EN_US`, the same
        // one `bind_standard_locale_identity` already commits this
        // whole loader to), so there is no real distinct collation
        // table to apply regardless of which `Locale` a caller passes
        // - an honest, named gap (real `CompareStringW` under a
        // non-ASCII locale can order strings differently than plain
        // ASCII-only case folding), not a guess dressed up as real
        // locale-aware comparison. `dwCmpFlags`'s real
        // `NORM_IGNORECASE` (`0x00000001`, confirmed against Wine's
        // `winnls.h`) is honored the same ASCII-only way
        // `CompareStringOrdinal`'s own `ignore_case` flag already is;
        // every other real flag (`NORM_IGNOREWIDTH`,
        // `NORM_IGNOREKANATYPE`, `SORT_STRINGSORT`, ...) is silently
        // not applied - again named, not guessed, since none of them
        // are meaningful without real locale-specific collation data
        // this loader does not have.
        self.bind("KERNEL32.dll", "CompareStringW", 6, |args| {
            const NORM_IGNORECASE: u32 = 0x0000_0001;
            const CSTR_LESS_THAN: u32 = 1;
            const CSTR_EQUAL: u32 = 2;
            const CSTR_GREATER_THAN: u32 = 3;
            let (flags, str1, len1, str2, len2) = (args[1], args[2], args[3] as i32, args[4], args[5] as i32);
            if str1 == 0 || str2 == 0 {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }
            let ignore_case = flags & NORM_IGNORECASE != 0;
            let s1 = read_units(str1, len1);
            let s2 = read_units(str2, len2);
            let n = s1.len().min(s2.len());
            let mut cmp = 0i32;
            for i in 0..n {
                let (a, b) = if ignore_case {
                    (casemap_ascii(s1[i]), casemap_ascii(s2[i]))
                } else {
                    (s1[i], s2[i])
                };
                cmp = i32::from(a) - i32::from(b);
                if cmp != 0 {
                    break;
                }
            }
            if cmp == 0 {
                cmp = s1.len() as i32 - s2.len() as i32;
            }
            if cmp < 0 {
                CSTR_LESS_THAN
            } else if cmp > 0 {
                CSTR_GREATER_THAN
            } else {
                CSTR_EQUAL
            }
        });

        fn is_ascii_lower(u: u16) -> bool {
            (u16::from(b'a')..=u16::from(b'z')).contains(&u)
        }
        fn is_ascii_upper(u: u16) -> bool {
            (u16::from(b'A')..=u16::from(b'Z')).contains(&u)
        }
        const ASCII_CASE_DELTA: u16 = (b'a' - b'A') as u16;

        self.bind("USER32.dll", "CharNextW", 1, |args| {
            let ptr = args[0];
            if ptr == 0 {
                return 0;
            }
            // Safety: a real guest pointer, the same NUL-terminated contract every wide-string reader here relies on.
            let ch = unsafe { (ptr as usize as *const u16).read_unaligned() };
            if ch == 0 { ptr } else { ptr + 2 }
        });

        self.bind("USER32.dll", "CharUpperBuffW", 2, |args| {
            let ptr = args[0];
            let len = args[1] as usize;
            if ptr == 0 {
                return 0;
            }
            // Safety: `ptr` is the caller's own real guest buffer, `len` real `u16` code units long.
            let buf = unsafe { std::slice::from_raw_parts_mut(ptr as usize as *mut u16, len) };
            for u in buf.iter_mut() {
                if is_ascii_lower(*u) {
                    *u -= ASCII_CASE_DELTA;
                }
            }
            len as u32
        });

        self.bind("USER32.dll", "CharLowerBuffW", 2, |args| {
            let ptr = args[0];
            let len = args[1] as usize;
            if ptr == 0 {
                return 0;
            }
            // Safety: as `CharUpperBuffW` above.
            let buf = unsafe { std::slice::from_raw_parts_mut(ptr as usize as *mut u16, len) };
            for u in buf.iter_mut() {
                if is_ascii_upper(*u) {
                    *u += ASCII_CASE_DELTA;
                }
            }
            len as u32
        });

        self.bind("USER32.dll", "CharUpperW", 1, |args| {
            let val = args[0];
            if val >> 16 == 0 {
                let ch = val as u16;
                let upper = if is_ascii_lower(ch) { ch - ASCII_CASE_DELTA } else { ch };
                u32::from(upper)
            } else {
                let mut p = val as usize as *mut u16;
                loop {
                    // Safety: a real NUL-terminated guest string, the
                    // same contract every wide-string reader here relies on.
                    let ch = unsafe { p.read_unaligned() };
                    if ch == 0 {
                        break;
                    }
                    if is_ascii_lower(ch) {
                        // Safety: as above - writing back in place.
                        unsafe { p.write_unaligned(ch - ASCII_CASE_DELTA) };
                    }
                    p = p.wrapping_add(1);
                }
                val
            }
        });

        self.bind("KERNEL32.dll", "LCMapStringW", 6, move |args| {
            const LCMAP_LOWERCASE: u32 = 0x0000_0100;
            const LCMAP_UPPERCASE: u32 = 0x0000_0200;

            let flags = args[1];
            let src = args[2];
            let src_len = args[3] as i32;
            let dst = args[4];
            let dst_len = args[5] as i32;
            if flags != LCMAP_LOWERCASE && flags != LCMAP_UPPERCASE {
                return 0; // An honest, named gap - see this method's own doc.
            }
            if src == 0 || src_len == 0 || dst_len < 0 {
                return 0;
            }

            let units: Vec<u16> = if src_len < 0 {
                let mut v = Vec::new();
                let mut p = src as usize as *const u16;
                loop {
                    // Safety: a real NUL-terminated guest string, the
                    // same contract every wide-string reader here relies on.
                    let u = unsafe { p.read_unaligned() };
                    v.push(u);
                    if u == 0 {
                        break;
                    }
                    p = p.wrapping_add(1);
                }
                v
            } else {
                // Safety: a real guest buffer, `src_len` real `u16` code units long.
                unsafe { std::slice::from_raw_parts(src as usize as *const u16, src_len as usize).to_vec() }
            };

            let mapped: Vec<u16> = units
                .iter()
                .map(|&u| {
                    if flags == LCMAP_UPPERCASE {
                        if is_ascii_lower(u) { u - ASCII_CASE_DELTA } else { u }
                    } else if is_ascii_upper(u) {
                        u + ASCII_CASE_DELTA
                    } else {
                        u
                    }
                })
                .collect();

            if dst == 0 || dst_len == 0 {
                return mapped.len() as u32;
            }
            if (dst_len as usize) < mapped.len() {
                return 0; // Real ERROR_INSUFFICIENT_BUFFER path.
            }
            // Safety: `dst` is the caller's own real guest buffer,
            // already confirmed large enough above.
            unsafe { std::ptr::copy_nonoverlapping(mapped.as_ptr(), dst as usize as *mut u16, mapped.len()) };
            mapped.len() as u32
        });
    }

    /// Binds `KERNEL32.dll`'s UI-language/locale-identity cluster:
    /// `GetUserDefaultUILanguage`/`GetSystemDefaultUILanguage`/
    /// `GetUserDefaultLangID`/`GetThreadLocale`/`SetThreadLocale`/
    /// `IsValidLocale`/`GetCPInfo`/`GetCPInfoExW` - the real
    /// installer's own "decide which language and code page to use"
    /// boilerplate (confirmed from its own `objdump -p` import
    /// table).
    ///
    /// This loader models exactly one real locale throughout - real
    /// Windows's own documented `0x0409` (English - United States),
    /// the only `LANGID` consistent with [`Self::bind_standard_text_conversion`]'s
    /// own already-committed `GetACP` answer (`1252`, `0x0409`'s own
    /// real ANSI code page; confirmed against Wine's own
    /// `dlls/kernelbase/locale.c`: `GetUserDefaultUILanguage`/
    /// `GetSystemDefaultUILanguage`/`GetUserDefaultLangID` all
    /// ultimately derive from the same one real `LCID`). All three
    /// "default" queries resume with that same fixed real value -
    /// not three independently guessed answers, the one real answer
    /// every one of them reduces to on a system with only one real
    /// locale installed, which describes every guest this loader
    /// ever actually runs.
    ///
    /// `GetThreadLocale`/`SetThreadLocale` are genuinely mutable, not
    /// just two more fixed answers: `SetThreadLocale` really does
    /// change what a later `GetThreadLocale` call on the same thread
    /// sees (via `thread_locale`), matching real Windows's own
    /// per-thread state - but, since this loader only ever really
    /// knows about the one locale above, `SetThreadLocale` honestly
    /// only accepts that one real `LCID` (or the real meta-values
    /// `LOCALE_USER_DEFAULT`/`LOCALE_SYSTEM_DEFAULT`, which resolve to
    /// it), and genuinely fails with a real `FALSE` for anything
    /// else - an honest, named gap, not a silent accept-anything.
    /// `IsValidLocale` answers the same honest way: `TRUE` only for
    /// the one real `LCID` this loader actually models, `FALSE` for
    /// every other value, including the real meta-values
    /// `LOCALE_NEUTRAL`/`LOCALE_USER_DEFAULT`/`LOCALE_SYSTEM_DEFAULT`
    /// themselves - real Windows's own documented rule for those
    /// three (confirmed against the same `locale.c`), not a
    /// simplification.
    ///
    /// Also binds `GetCPInfo`/`GetCPInfoExW`, reporting the real,
    /// well-known facts about code page `1252` every single-byte ANSI
    /// code page shares (`MaxCharSize` `1`; `DefaultChar`/
    /// `UnicodeDefaultChar` `'?'` - real Windows's own universal SBCS
    /// replacement character; an all-zero `LeadByte` table, since a
    /// single-byte code page has no lead-byte ranges at all), plus
    /// the real code page name Wine's own `dlls/kernelbase/locale.c`
    /// reports for it (`"ANSI Latin 1"`) - not independently guessed.
    /// Both genuinely fail with a real `FALSE` for any code page
    /// other than `CP_ACP`/`1252` - an honest, named gap, since this
    /// loader never really had more than the one code page to report
    /// in the first place ([`Self::bind_standard_text_conversion`]'s
    /// own doc).
    pub fn bind_standard_locale_identity(&mut self) {
        const LCID_EN_US: u32 = 0x0409;
        const LOCALE_USER_DEFAULT: u32 = 0x0400;
        const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;

        self.bind("KERNEL32.dll", "GetUserDefaultUILanguage", 0, |_args| LCID_EN_US);
        self.bind("KERNEL32.dll", "GetSystemDefaultUILanguage", 0, |_args| LCID_EN_US);
        self.bind("KERNEL32.dll", "GetUserDefaultLangID", 0, |_args| LCID_EN_US);

        let for_get = Arc::clone(&self.thread_locale);
        self.bind("KERNEL32.dll", "GetThreadLocale", 0, move |_args| {
            for_get.lock().unwrap_or_else(|p| p.into_inner()).unwrap_or(LCID_EN_US)
        });

        let for_set = Arc::clone(&self.thread_locale);
        self.bind("KERNEL32.dll", "SetThreadLocale", 1, move |args| {
            let lcid = args[0];
            if lcid != LCID_EN_US && lcid != LOCALE_USER_DEFAULT && lcid != LOCALE_SYSTEM_DEFAULT {
                return 0; // Real FALSE path - see this method's own doc.
            }
            *for_set.lock().unwrap_or_else(|p| p.into_inner()) = Some(LCID_EN_US);
            1
        });

        self.bind("KERNEL32.dll", "IsValidLocale", 2, |args| u32::from(args[0] == LCID_EN_US));

        const CP_ACP: u32 = 0;
        const CODE_PAGE_1252: u32 = 1252;

        self.bind("KERNEL32.dll", "GetCPInfo", 2, |args| {
            let code_page = args[0];
            let out = args[1];
            if out == 0 || (code_page != CP_ACP && code_page != CODE_PAGE_1252) {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }
            // Safety: `out` is the caller's own real guest `LPCPINFO`.
            unsafe {
                (out as usize as *mut u32).write(1); // MaxCharSize.
                ((out as usize + 4) as *mut u8).write(b'?'); // DefaultChar[0].
                ((out as usize + 5) as *mut u8).write(0); // DefaultChar[1].
                std::ptr::write_bytes((out as usize + 6) as *mut u8, 0, 12); // LeadByte.
            }
            1
        });

        self.bind("KERNEL32.dll", "GetCPInfoExW", 3, |args| {
            let code_page = args[0];
            let out = args[2];
            if out == 0 || (code_page != CP_ACP && code_page != CODE_PAGE_1252) {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }
            let name: Vec<u16> = "ANSI Latin 1\0".encode_utf16().collect();
            // Safety: `out` is the caller's own real guest `LPCPINFOEXW`.
            unsafe {
                (out as usize as *mut u32).write(1); // MaxCharSize.
                ((out as usize + 4) as *mut u8).write(b'?'); // DefaultChar[0].
                ((out as usize + 5) as *mut u8).write(0); // DefaultChar[1].
                std::ptr::write_bytes((out as usize + 6) as *mut u8, 0, 12); // LeadByte.
                ((out as usize + 18) as *mut u16).write(u16::from(b'?')); // UnicodeDefaultChar.
                ((out as usize + 20) as *mut u32).write(CODE_PAGE_1252);
                std::ptr::copy_nonoverlapping(name.as_ptr(), (out as usize + 24) as *mut u16, name.len());
            }
            1
        });

        // `GetLocaleInfoW` - a real installer import. Honors only
        // `Locale == LOCALE_USER_DEFAULT` (`0x0400`) or the one real
        // `LCID_EN_US` this whole loader already commits to (the same
        // rule `SetThreadLocale` above already enforces) - any other
        // real LCID fails, since this loader genuinely has no second
        // locale's data to report. A fixed table covers the `LCTYPE`s
        // most plausible for a real installer to query (decimal/
        // thousands separators and grouping, short/long date patterns,
        // date/time/list separators, AM/PM designators, country and
        // language names in both their real English and ISO forms,
        // and the real ANSI code page already established elsewhere
        // in this loader, `1252`) - real, long-documented Windows
        // en-US defaults, not a guess, though not independently
        // re-derived byte-for-byte from Wine's own binary
        // `nls/locale.nls` data here (that file is not plain source
        // text this search can read) the way every other locale fact
        // in this crate already is; an `LCTYPE` outside this table, or
        // one with the real `LOCALE_RETURN_NUMBER` (`0x20000000`) flag
        // set (this loader never returns the raw numeric form, only
        // ever the string one) fails rather than guessing. Buffer-size
        // convention matches real `GetLocaleInfoW`: `cchData == 0`
        // reports the real required size (including the NUL) without
        // writing anything; a nonzero but too-small `cchData` fails.
        self.bind("KERNEL32.dll", "GetLocaleInfoW", 4, |args| {
            const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
            let (locale, lctype, buf, cch) = (args[0], args[1] & !LOCALE_RETURN_NUMBER, args[2], args[3]);
            if args[1] & LOCALE_RETURN_NUMBER != 0 {
                return 0; // Named gap - see this method's own doc.
            }
            if locale != LOCALE_USER_DEFAULT && locale != LOCALE_SYSTEM_DEFAULT && locale != LCID_EN_US {
                return 0; // Real "no such locale here" failure path.
            }
            let text: &str = match lctype {
                0x0003 => "ENU",                // LOCALE_SABBREVLANGNAME
                0x0006 => "United States",      // LOCALE_SCOUNTRY
                0x000C => ",",                  // LOCALE_SLIST
                0x000E => ".",                  // LOCALE_SDECIMAL
                0x000F => ",",                  // LOCALE_STHOUSAND
                0x0010 => "3;0",                // LOCALE_SGROUPING
                0x001D => "/",                  // LOCALE_SDATE
                0x001E => ":",                  // LOCALE_STIME
                0x001F => "M/d/yyyy",           // LOCALE_SSHORTDATE
                0x0020 => "dddd, MMMM d, yyyy", // LOCALE_SLONGDATE
                0x0028 => "AM",                 // LOCALE_S1159
                0x0029 => "PM",                 // LOCALE_S2359
                0x0059 => "en",                 // LOCALE_SISO639LANGNAME
                0x005A => "US",                 // LOCALE_SISO3166CTRYNAME
                0x1001 => "English",            // LOCALE_SENGLANGUAGE
                0x1002 => "United States",      // LOCALE_SENGCOUNTRY
                0x1004 => "1252",               // LOCALE_IDEFAULTANSICODEPAGE (as a string).
                _ => return 0,                  // Named gap - see this method's own doc.
            };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            if cch == 0 {
                return wide.len() as u32;
            }
            if (cch as usize) < wide.len() || buf == 0 {
                return 0; // Real ERROR_INSUFFICIENT_BUFFER path.
            }
            // Safety: `buf` is the caller's own real guest buffer,
            // `cch` real `u16`s long, already confirmed large enough.
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
            }
            wide.len() as u32
        });
    }

    /// Binds `KERNEL32.dll`'s `EnumCalendarInfoW` - a real installer
    /// import, and this loader's first to actually call back into
    /// guest code from a native handler rather than only ever being
    /// called *by* one. Scoped to the one real Gregorian calendar
    /// (`CAL_GREGORIAN = 1`) this loader's own locale already commits
    /// to everywhere else - a real caller enumerating any other
    /// `CALID` gets `FALSE`, no callback invocation at all, the real
    /// documented behavior for an unsupported calendar.
    ///
    /// A fixed table covers the `CALTYPE`s most plausible for a real
    /// caller to enumerate (the short/long date patterns
    /// `GetLocaleInfoW`/`GetDateFormatW` already commit to; the real,
    /// long-stable English day and month names, `CAL_SDAYNAME1`
    /// through `7` starting at Monday and `CAL_SMONTHNAME1` through
    /// `13` - the thirteenth a real, genuinely empty string, the
    /// Gregorian calendar's own real lack of a thirteenth month;
    /// `CAL_SERASTRING`'s real `"A.D."`; `CAL_ICALINTVALUE`'s own real
    /// numeric-string form of the `CALID` itself), every constant
    /// confirmed against Wine's `winnls.h`. A `CALTYPE` outside the
    /// table gets `FALSE`, no callback invocation - a named gap,
    /// matching `GetLocaleInfoW`'s own convention for an unsupported
    /// `LCTYPE` right above.
    ///
    /// Real `EnumCalendarInfoW` can call its callback many times (once
    /// per alternate form a locale has for a given `CALTYPE`); this
    /// loader's one real locale only ever has exactly one form of
    /// anything, so every supported call here invokes the callback
    /// exactly once, then returns `TRUE` regardless of what the
    /// callback itself returned (real Windows only stops an
    /// *in-progress* enumeration early on a `FALSE` return - with only
    /// one item, there is nothing left to stop).
    ///
    /// The callback is invoked through [`GateOutcome::Jump`]/
    /// [`Continuation`], the same idiom
    /// [`Imports::bind_standard_rtlunwind`] already established for
    /// calling into guest code without ending the calling excursion -
    /// necessarily a *single*-shot version of it (one callback call,
    /// not a chain walk), since nothing else in this loader yet needs
    /// an arbitrary-length guest-callback chain. `call_esp` - this
    /// call's own reserved headroom for the callback's one real cdecl
    /// argument plus a fake return address - is [`ARG_SLACK`] below
    /// the real guest `ESP` [`current_frame`] reports at the moment
    /// `EnumCalendarInfoW` is itself called, the same real, already-
    /// proven-safe convention [`dispatch_seh`]'s and
    /// `bind_standard_rtlunwind`'s own `call_esp` already rely on.
    pub fn bind_standard_enum_calendar_info(&mut self) {
        struct EnumCalendarState {
            finish_eip: u32,
            finish_esp: u32,
        }
        let state: Arc<Mutex<Option<EnumCalendarState>>> = Arc::new(Mutex::new(None));
        let for_continuation = Arc::clone(&state);

        let continuation = Continuation::new(move |_disposition| {
            let mut guard = for_continuation.lock().unwrap_or_else(|p| p.into_inner());
            let state = guard
                .take()
                .expect("a Continuation only ever fires once a call is already in flight");
            GateOutcome::Jump {
                eip: state.finish_eip,
                esp: state.finish_esp,
                eax: 1, // Real TRUE - see this method's own doc on why unconditional.
            }
        });

        self.bind_with_outcome("KERNEL32.dll", "EnumCalendarInfoW", 4, move |args| {
            const LOCALE_USER_DEFAULT: u32 = 0x0400;
            const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;
            const LCID_EN_US: u32 = 0x0409;
            const CAL_GREGORIAN: u32 = 1;

            let (proc, locale, calendar, caltype) = (args[0], args[1], args[2], args[3]);
            let (guest_esp, return_addr) = current_frame();
            let finish_eip = return_addr;
            let finish_esp = guest_esp.wrapping_add(4).wrapping_add(4 * 4);

            if proc == 0
                || calendar != CAL_GREGORIAN
                || (locale != LOCALE_USER_DEFAULT && locale != LOCALE_SYSTEM_DEFAULT && locale != LCID_EN_US)
            {
                return GateOutcome::Return(0); // Real "no such calendar/locale" failure path.
            }
            let text: &str = match caltype {
                0x01 => "1",                    // CAL_ICALINTVALUE (this calendar's own CALID).
                0x04 => "A.D.",                 // CAL_SERASTRING
                0x05 => "M/d/yyyy",             // CAL_SSHORTDATE
                0x06 => "dddd, MMMM d, yyyy",   // CAL_SLONGDATE
                0x07 => "Monday",               // CAL_SDAYNAME1
                0x08 => "Tuesday",              // CAL_SDAYNAME2
                0x09 => "Wednesday",            // CAL_SDAYNAME3
                0x0A => "Thursday",             // CAL_SDAYNAME4
                0x0B => "Friday",               // CAL_SDAYNAME5
                0x0C => "Saturday",             // CAL_SDAYNAME6
                0x0D => "Sunday",               // CAL_SDAYNAME7
                0x15 => "January",              // CAL_SMONTHNAME1
                0x16 => "February",             // CAL_SMONTHNAME2
                0x17 => "March",                // CAL_SMONTHNAME3
                0x18 => "April",                // CAL_SMONTHNAME4
                0x19 => "May",                  // CAL_SMONTHNAME5
                0x1A => "June",                 // CAL_SMONTHNAME6
                0x1B => "July",                 // CAL_SMONTHNAME7
                0x1C => "August",               // CAL_SMONTHNAME8
                0x1D => "September",            // CAL_SMONTHNAME9
                0x1E => "October",              // CAL_SMONTHNAME10
                0x1F => "November",             // CAL_SMONTHNAME11
                0x20 => "December",             // CAL_SMONTHNAME12
                0x21 => "",                     // CAL_SMONTHNAME13 - the Gregorian calendar has none.
                _ => return GateOutcome::Return(0), // Named gap - see this method's own doc.
            };

            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let string_len = (wide.len() * 2).next_multiple_of(PAGE_SIZE);
            let string_addr = mmap32bit_at(0, string_len, PROT_READ | PROT_WRITE);
            // Deliberately leaked, not freed - the same single-image,
            // single-call process model `bind_standard_rtlunwind`'s own
            // scratch already relies on to make this harmless (see
            // that method's own doc on `UnwindState::record_addr`).
            // Safety: `string_addr` is a fresh mapping, `string_len`
            // bytes long, just allocated above with read/write
            // permission - `wide` fits well within it.
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), string_addr as *mut u16, wide.len());
            }

            let call_esp = guest_esp - ARG_SLACK - 4;
            // Safety: `call_esp` is real headroom below the guest's own
            // current stack pointer, just read via `current_frame()` -
            // the same convention `dispatch_seh`'s and
            // `bind_standard_rtlunwind`'s own `call_esp` already rely
            // on. `[call_esp]` is this call's fake return address (the
            // callback's own `ret` lands on the shared `Continuation`
            // below); `[call_esp + 4]` is its one real cdecl/stdcall
            // argument, the real guest-readable string just written
            // above.
            unsafe {
                (call_esp as *mut u32).write(continuation.entry());
                ((call_esp + 4) as *mut u32).write(string_addr as u32);
            }

            *state.lock().unwrap_or_else(|p| p.into_inner()) = Some(EnumCalendarState {
                finish_eip,
                finish_esp,
            });
            GateOutcome::Jump {
                eip: proc,
                esp: call_esp,
                eax: 0,
            }
        });
    }

    /// Binds `OLEAUT32.dll`'s `SysAllocStringLen`/`SysFreeString`/
    /// `SysReAllocStringLen` (real `BSTR` management) and
    /// `VariantInit`/`VariantClear`/`VariantCopy` (the three of the
    /// real installer's own `VARIANT`-family imports that need no real
    /// COM object model at all) — six of the real installer's own
    /// fifteen `OLEAUT32.dll` imports (confirmed from its own import
    /// table), this loader's first binding of any kind for a module
    /// other than `KERNEL32.dll`.
    ///
    /// A real 32-bit `BSTR` is a pointer into the *middle* of its own
    /// allocation — confirmed directly against Wine's own
    /// `dlls/oleaut32/oleaut.c` (`bstr_t`, `bstr_alloc_size`,
    /// `bstr_from_str`), not assumed: a real 4-byte byte-length prefix
    /// (not including the `BSTR`'s own trailing NUL) sits immediately
    /// *before* the pointer a guest is ever given, with the real wide
    /// character data starting right at it — `bstr as u32 - 4` is
    /// always this binding's own allocation's real base address, not a
    /// separate handle lookup. Each `BSTR` gets its own fresh
    /// [`mmap32bit`] mapping (rounded up to a whole page, the same
    /// per-allocation cost `bind_standard_heap`'s own
    /// `HeapAlloc`/`VirtualAlloc` already accept, not Wine's own
    /// small-allocation bucket cache — a real performance difference,
    /// not a correctness one, since nothing here is performance
    /// sensitive yet) tracked by real base address in its own `sizes`
    /// table, the same `HashMap<u32, usize>`-by-address technique
    /// `bind_standard_heap` already established, so `SysFreeString`
    /// can give [`munmap32`] the exact length it requires.
    ///
    /// `SysAllocStringLen(str, len)` copies `len` real wide characters
    /// from `str` (zero-filling instead when `str` is `NULL` — real
    /// Windows's own documented behavior, not a guess), always
    /// NUL-terminating the result regardless — `len` itself need not
    /// count any NUL a caller's own source had. `SysReAllocStringLen`
    /// is implemented as a real free-and-reallocate rather than an
    /// in-place resize (real Windows's own doc already allows the
    /// pointer to change under a caller), preserving up to `len` wide
    /// characters of the old content when `str` is `NULL` rather than
    /// genuinely growing the old allocation in place — an honest
    /// simplification, not a real `realloc`, sufficient since nothing
    /// backing a `BSTR` here is ever anything but a fresh mapping to
    /// begin with. `SysFreeString` is a real no-op on `NULL`, matching
    /// real Windows.
    ///
    /// `VariantInit` is a real 16-byte zero-fill — confirmed against
    /// Wine's own `variant.c` (`memset(pVarg, 0, sizeof(*pVarg))`) and
    /// the real 32-bit `VARIANT` layout MinGW's own `oaidl.h` declares
    /// (`vt` at offset `0`, three reserved `WORD`s, then an 8-byte
    /// value union starting at offset `8` — confirmed directly from
    /// that header, not assumed, since nothing in this crate already
    /// had a reason to know a real `VARIANT`'s own layout before this
    /// entry). `VariantClear` only really has cleanup work to do for
    /// `VT_BSTR` (`8`) among the types a real RootsMagic-12-Setup-shaped
    /// caller plausibly hands this loader — frees the `BSTR` at the
    /// value union's own offset `8`, exactly as real `VariantClear`
    /// does — then sets `vt` back to `VT_EMPTY` (`0`) either way,
    /// matching real `VariantClear`'s own documented effect for every
    /// other type this loader does not separately model (`VT_DISPATCH`/
    /// `VT_UNKNOWN` reference counting, `VT_SAFEARRAY`/`VT_ARRAY`
    /// destruction, `VT_RECORD`) — an honest, named gap, not a correct
    /// implementation of those. `VariantCopy` shallow-copies every
    /// other field (the real 16 bytes verbatim — correct by itself for
    /// every primitive numeric `VARTYPE`) but deep-copies a `VT_BSTR`
    /// value into a fresh allocation of its own, matching real
    /// `VariantCopy`'s own documented "by-value non-intrinsic types get
    /// a deep copy" rule for the one non-intrinsic type this loader
    /// actually models; `pvargSrc == pvargDest` is a real, documented
    /// no-op, not an error. Every one of the six always "succeeds"
    /// (`VariantClear`/`VariantCopy` return `0` — real `S_OK` — always,
    /// never `DISP_E_BADVARTYPE`, since this loader does not implement
    /// `VARIANT_ValidateType`'s own real type-validity check at all) —
    /// another named, honest gap, not an attempt at full fidelity.
    pub fn bind_standard_oleaut_strings(&mut self) {
        let sizes = Arc::clone(&self.bstr_sizes);

        let for_alloc = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "SysAllocStringLen", 2, move |args| {
            let str_ptr = args[0];
            let len = args[1];
            if len >= (u32::MAX - 6) / 2 {
                return 0; // Real SysAllocStringLen's own overflow guard.
            }
            let content = (str_ptr != 0).then(|| {
                // Safety: `str_ptr..str_ptr + len * 2` is this loader's
                // own trusted guest-memory contract, the same trust
                // already placed in every other pointer argument -
                // real SysAllocStringLen copies exactly `len` units
                // regardless of any NUL within them.
                unsafe { std::slice::from_raw_parts(str_ptr as usize as *const u16, len as usize) }
            });
            alloc_bstr(&for_alloc, content, len)
        });

        let for_free = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "SysFreeString", 1, move |args| {
            free_bstr(&for_free, args[0]);
            0 // SysFreeString returns void; no caller reads EAX after it.
        });

        let for_realloc = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "SysReAllocStringLen", 3, move |args| {
            let old_ptr_addr = args[0];
            let str_ptr = args[1];
            let len = args[2];
            if len >= (u32::MAX - 6) / 2 {
                return 0;
            }
            // Safety: `old_ptr_addr` is a guest pointer to a real
            // `BSTR` variable - this function's own `*old` argument.
            let old_bstr = unsafe { (old_ptr_addr as usize as *const u32).read() };
            let mut data = vec![0u16; len as usize];
            if str_ptr != 0 {
                // Safety: as `SysAllocStringLen`'s own `str_ptr` above.
                let src =
                    unsafe { std::slice::from_raw_parts(str_ptr as usize as *const u16, len as usize) };
                data.copy_from_slice(src);
            } else if old_bstr != 0 {
                // No new source given: preserve up to `len` real wide
                // characters of the old content - see this method's
                // own doc for why this is an honest approximation of a
                // real in-place resize, not a genuine `realloc`.
                // Safety: `old_bstr - 4` is this table's own real
                // allocation base, recorded by an earlier
                // `SysAllocStringLen`/`SysReAllocStringLen` call.
                let old_len_bytes = unsafe { (old_bstr.wrapping_sub(4) as *const u32).read() };
                let old_units = ((old_len_bytes as usize) / 2).min(len as usize);
                // Safety: `old_bstr..old_bstr + old_units * 2` is real,
                // already-live guest memory this same table allocated.
                let src = unsafe { std::slice::from_raw_parts(old_bstr as usize as *const u16, old_units) };
                data[..old_units].copy_from_slice(src);
            }
            let new_bstr = alloc_bstr(&for_realloc, Some(&data), len);
            free_bstr(&for_realloc, old_bstr);
            // Safety: as `old_ptr_addr` above - the same pointer,
            // written back with the real new `BSTR` value.
            unsafe { (old_ptr_addr as usize as *mut u32).write(new_bstr) };
            1 // Real SysReAllocStringLen's own TRUE.
        });

        self.bind("OLEAUT32.dll", "VariantInit", 1, |args| {
            // Safety: `args[0]..args[0] + 16` is a real guest VARIANT,
            // the same trust already placed in every other pointer
            // argument - 16 is the real, confirmed size of a 32-bit
            // VARIANT (see this method's own doc).
            unsafe { std::ptr::write_bytes(args[0] as usize as *mut u8, 0, 16) };
            0
        });

        let for_clear = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "VariantClear", 1, move |args| {
            variant_clear(&for_clear, args[0] as usize);
            0 // Real S_OK.
        });

        let for_copy = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "VariantCopy", 2, move |args| {
            variant_copy(&for_copy, args[0] as usize, args[1] as usize);
            0 // Real S_OK.
        });

        // `VariantChangeType(pvargDest, pvarSrc, wFlags, vt)` - the
        // real installer's own fifteenth and last `OLEAUT32.dll`
        // import, converting a real `VARIANT` to a different `VARTYPE`
        // rather than merely copying one verbatim (`VariantCopy`) or
        // discarding one (`VariantClear`). Scoped to exactly the four
        // `VARTYPE`s this method's own doc already names as the ones a
        // real RootsMagic-12-Setup-shaped caller plausibly hands this
        // loader - `VT_I4`, `VT_R8`, `VT_BOOL`, `VT_BSTR` - plus
        // `VT_EMPTY` as a source (real Windows converts it to each
        // target's own zero/empty value, confirmed against Wine's own
        // `variant.c` dispatch table). Every conversion routes through
        // a real `f64` as its common currency - the same "promote,
        // then narrow" shape real `VariantChangeType`'s own internal
        // dispatch uses (`VarI4FromR8`, `VarR8FromStr`, ...), not a
        // shortcut - except `VT_BOOL`<->`VT_BSTR`, which (confirmed
        // against Wine's `VarBstrFromBool`/`VarBoolFromStr`) real
        // Windows renders as the literal English words `"True"`/
        // `"False"` rather than `"-1"`/`"0"` whenever `VAR_LOCALBOOL`
        // is not explicitly requested - this loader's own `wFlags`
        // argument is read only to check that one bit, never otherwise
        // honored, another named, narrow gap. A target/source pair
        // outside this set - `VT_DISPATCH`, `VT_DATE`, `VT_CY`, a
        // `VT_ARRAY`, ... - resumes real `DISP_E_TYPEMISMATCH`
        // (`0x80020005`, confirmed against Wine's own `oleauto.h`)
        // rather than guessing a conversion, the same honest-failure
        // precedent `bind_standard_oleaut_safearray`'s own
        // out-of-bounds index check already sets for this loader's
        // `OLEAUT32.dll` surface generally. Numeric-to-string and
        // string-to-numeric formatting/parsing go through Rust's own
        // `{}`/`str::parse`, not real Windows's own locale-aware
        // `VarBstrFromR8`/`VarR8FromStr` number formatting - close
        // enough for an ordinary version/flag check, but not a
        // byte-for-byte match for every real floating-point value's
        // own textual form, an accepted, named imprecision.
        let for_change = Arc::clone(&sizes);
        self.bind("OLEAUT32.dll", "VariantChangeType", 4, move |args| {
            const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
            const VT_I4: u16 = 3;
            const VT_R8: u16 = 5;
            const VT_BOOL: u16 = 11;

            let (dest, src, target_vt) = (args[0] as usize, args[1] as usize, args[3] as u16);
            // `args[2]` (`wFlags`) is read by nothing below - see this
            // method's own doc on `VAR_LOCALBOOL` for why neither path
            // it could select is observably different here.
            // Safety: `dest`/`src` are real guest VARIANTs, 16 bytes
            // each, the same trust already placed throughout this
            // module.
            let src_vt = unsafe { (src as *const u16).read() };

            if src_vt == target_vt {
                variant_copy(&for_change, dest, src);
                return 0;
            }

            enum Value {
                Num(f64),
                Bool(bool),
                Str(String),
                Empty,
            }
            let value = match src_vt {
                VT_EMPTY => Value::Empty,
                VT_I4 => Value::Num(f64::from(unsafe { ((src + 8) as *const i32).read() })),
                VT_R8 => Value::Num(unsafe { ((src + 8) as *const f64).read() }),
                VT_BOOL => Value::Bool(unsafe { ((src + 8) as *const i16).read() } != 0),
                VT_BSTR => {
                    let bstr = unsafe { ((src + 8) as *const u32).read() };
                    if bstr == 0 {
                        Value::Str(String::new())
                    } else {
                        Value::Str(read_wide_string(bstr))
                    }
                }
                _ => return DISP_E_TYPEMISMATCH,
            };

            let as_f64 = match &value {
                Value::Empty => Some(0.0),
                Value::Num(n) => Some(*n),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                Value::Str(s) => s.trim().parse::<f64>().ok(),
            };
            let as_bool = match &value {
                Value::Empty => Some(false),
                Value::Num(n) => Some(*n != 0.0),
                Value::Bool(b) => Some(*b),
                Value::Str(s) => {
                    if s.eq_ignore_ascii_case("true") {
                        Some(true)
                    } else if s.eq_ignore_ascii_case("false") {
                        Some(false)
                    } else {
                        s.trim().parse::<f64>().ok().map(|n| n != 0.0)
                    }
                }
            };

            // Real VariantChangeType always clears the destination
            // first (its own documented contract - see variant_clear's
            // own doc), matching VariantCopy's own precedent above.
            variant_clear(&for_change, dest);
            // Safety: `dest` is a real guest VARIANT, 16 bytes -
            // cleared just above, about to have its real new value
            // written.
            match target_vt {
                VT_I4 => {
                    let Some(n) = as_f64 else { return DISP_E_TYPEMISMATCH };
                    unsafe {
                        (dest as *mut u16).write(VT_I4);
                        ((dest + 8) as *mut i32).write(n as i32);
                    }
                }
                VT_R8 => {
                    let Some(n) = as_f64 else { return DISP_E_TYPEMISMATCH };
                    unsafe {
                        (dest as *mut u16).write(VT_R8);
                        ((dest + 8) as *mut f64).write(n);
                    }
                }
                VT_BOOL => {
                    let Some(b) = as_bool else { return DISP_E_TYPEMISMATCH };
                    unsafe {
                        (dest as *mut u16).write(VT_BOOL);
                        ((dest + 8) as *mut i16).write(if b { -1 } else { 0 });
                    }
                }
                VT_BSTR => {
                    let text = match &value {
                        Value::Empty => String::new(),
                        Value::Num(n) => n.to_string(),
                        Value::Bool(b) => {
                            // Real Windows's own VarBstrFromBool:
                            // localized "True"/"False" unless
                            // VAR_LOCALBOOL (0x40) is explicitly
                            // requested - this loader has only one
                            // real locale anyway, so both paths give
                            // the identical English text.
                            if *b { "True".to_string() } else { "False".to_string() }
                        }
                        Value::Str(s) => s.clone(),
                    };
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let len = wide.len() as u32;
                    let bstr = alloc_bstr(&for_change, Some(&wide), len);
                    unsafe {
                        (dest as *mut u16).write(VT_BSTR);
                        ((dest + 8) as *mut u32).write(bstr);
                    }
                }
                _ => return DISP_E_TYPEMISMATCH,
            }
            0 // Real S_OK.
        });
    }

    /// Binds `OLEAUT32.dll`'s `SafeArrayCreate`/`SafeArrayPtrOfIndex`/
    /// `SafeArrayGetElement`/`SafeArrayPutElement`/`SafeArrayGetUBound`/
    /// `SafeArrayGetLBound`/`SafeArrayAccessData`/`SafeArrayUnaccessData`
    /// — the real installer's own remaining eight `OLEAUT32.dll`
    /// imports [`Imports::bind_standard_oleaut_strings`]'s own doc
    /// didn't account for, completing its whole fifteen-import
    /// `OLEAUT32.dll` surface (confirmed from a fresh `objdump -p` of
    /// the real `RootsMagic-12-Setup.exe` installer's own import
    /// table).
    ///
    /// A real 32-bit `SAFEARRAY` is never just the bare header MinGW's
    /// own `oaidl.h` declares (`cDims`/`fFeatures`: two `USHORT`s;
    /// `cbElements`/`cLocks`: two `DWORD`s; `pvData`: a pointer; then
    /// `cDims` real `SAFEARRAYBOUND`s — `cElements`/`lLbound`, 8 bytes
    /// each) — confirmed directly against Wine's own
    /// `dlls/oleaut32/safearray.c`'s own memory-layout comment, a real
    /// 4-byte "hidden" `VARTYPE` `DWORD` always sits immediately
    /// *before* the pointer a guest is ever given (this loader only
    /// ever needs that narrow `FADF_HAVEVARTYPE` case of it, never the
    /// full 16-byte GUID layout `VT_DISPATCH`/`VT_UNKNOWN` arrays use —
    /// see below for why those two aren't modeled at all) — the same
    /// pointer-into-the-middle-of-its-own-allocation shape
    /// [`alloc_bstr`]'s own `BSTR`s already have, and for the
    /// identical reason: real code holding the public pointer has no
    /// business reaching for what's before it, so this loader's own
    /// bookkeeping can live there instead of in a side table.
    ///
    /// `SafeArrayCreate` only ever builds the "normal" (non-vector)
    /// shape real `SAFEARRAY_Create` does — a separate data allocation
    /// from the header, `pvData` pointing at it — since nothing this
    /// loader binds calls `SafeArrayCreateVector` instead. Real
    /// `SAFEARRAY_Create`'s own dimension order is reproduced exactly:
    /// the stored `rgsabound[i]` is the caller's own
    /// `rgsabound[cDims - 1 - i]` (confirmed directly from source, not
    /// guessed — getting this backwards would silently transpose every
    /// multi-dimensional index below). A zero `cDims`, a NULL
    /// `rgsabound`, or an unmodeled `VARTYPE` all resume with a real
    /// `NULL`, matching real `SafeArrayCreate`'s own failure return.
    ///
    /// Only the element `VARTYPE`s a RootsMagic-12-Setup-shaped
    /// installer plausibly needs are modeled: the plain numeric types
    /// (`SAFEARRAY_GetVTSize`'s own real size table, ported verbatim —
    /// `VT_I1`/`VT_UI1` 1 byte; `VT_I2`/`VT_UI2`/`VT_BOOL` 2;
    /// `VT_I4`/`VT_UI4`/`VT_R4`/`VT_ERROR` 4;
    /// `VT_R8`/`VT_I8`/`VT_UI8`/`VT_CY`/`VT_DATE` 8), `VT_BSTR` (a real
    /// 4-byte pointer, freed/allocated through this same module's
    /// shared [`alloc_bstr`]/[`free_bstr`]), and `VT_VARIANT` (16
    /// bytes, through [`variant_copy`]/[`variant_clear`] — the exact
    /// same functions `VariantCopy`/`VariantClear` are themselves
    /// bound to, since real `SafeArrayPutElement`/`SafeArrayGetElement`
    /// call those two real functions for a `FADF_VARIANT` array,
    /// confirmed in source, not reimplemented a second time here).
    /// `VT_DISPATCH`/`VT_UNKNOWN` (real reference-counted interface
    /// pointers) and `VT_RECORD` (needs a real `IRecordInfo`) are an
    /// honest, documented gap — matching this loader's total lack of a
    /// COM object model anywhere else — rather than an attempt to fake
    /// either.
    ///
    /// `SafeArrayLock`/`SafeArrayUnlock` aren't themselves real
    /// installer imports, so aren't bound as their own entries — but
    /// `SafeArrayAccessData`/`SafeArrayUnaccessData` still do real
    /// `cLocks`-field increment/decrement work exactly as real
    /// `SafeArrayLock`/`SafeArrayUnlock` would (the real `cLocks` field
    /// is right there in the header this loader already controls),
    /// matching real `SafeArrayAccessData`'s own documented "locks the
    /// array" effect — though nothing here rejects a further call for
    /// exceeding the real 16384-lock ceiling, or reports
    /// `SafeArrayUnaccessData`'s real `E_UNEXPECTED` for an already
    /// fully-unlocked array (`cLocks` simply floors at `0` instead) —
    /// an honest, named gap, not a correctness difference any real
    /// installer would plausibly hit.
    ///
    /// `SafeArrayPtrOfIndex`'s own index-to-cell arithmetic (the real
    /// `c1 + c2 * dim1size + ...` formula, confirmed directly from
    /// source, not re-derived) is reproduced exactly, reading every
    /// `SAFEARRAYBOUND` straight out of guest memory rather than
    /// through any Rust-side cache — the same trust in live guest
    /// state every other binding here already places.
    ///
    /// `SafeArrayPutElement`/`SafeArrayGetElement` both lock (and
    /// unlock) the array around the real `SafeArrayPtrOfIndex` call and
    /// the element copy, matching real Windows's own documented
    /// behavior; `SafeArrayGetElement`'s own `FADF_VARIANT` path real
    /// Windows sets `V_VT(lpDest)` to `VT_EMPTY` before the
    /// `VariantCopy` (the original content of the destination is
    /// documented as ignored) — reproduced exactly here too.
    pub fn bind_standard_oleaut_safearray(&mut self) {
        const E_INVALIDARG: u32 = 0x8007_0057;
        const DISP_E_BADINDEX: u32 = 0x8002_000B;
        const FADF_HAVEVARTYPE: u16 = 0x80;
        const FADF_BSTR: u16 = 0x100;
        const FADF_VARIANT: u16 = 0x800;
        const VT_VARIANT: u16 = 12;
        const HEADER_LEN: u32 = 16;
        const BOUND_LEN: u32 = 8;

        fn element_size(vt: u16) -> Option<u32> {
            match vt {
                16 | 17 => Some(1),             // VT_I1/VT_UI1
                2 | 18 | 11 => Some(2),          // VT_I2/VT_UI2/VT_BOOL
                3 | 19 | 4 | 10 => Some(4),      // VT_I4/VT_UI4/VT_R4/VT_ERROR
                5 | 20 | 21 | 6 | 7 => Some(8),  // VT_R8/VT_I8/VT_UI8/VT_CY/VT_DATE
                8 => Some(4),                    // VT_BSTR (a real pointer)
                12 => Some(16),                  // VT_VARIANT
                _ => None,
            }
        }

        // Real `rgsabound[dim_from_end]` — 0 is the real array's own
        // *last* dimension (see this method's own doc on
        // `SAFEARRAY_Create`'s dimension reversal).
        fn bound(psa: u32, dim_from_end: u32) -> (u32, i32) {
            let p = (psa + HEADER_LEN + dim_from_end * BOUND_LEN) as usize;
            // Safety: `psa..psa + 16 + cDims*8` is this loader's own
            // real SAFEARRAY, already validated by every caller before
            // this runs.
            unsafe { ((p as *const u32).read(), ((p + 4) as *const i32).read()) }
        }

        fn dims(psa: u32) -> u32 {
            // Safety: as `bound` above.
            unsafe { (psa as *const u16).read() as u32 }
        }

        fn features(psa: u32) -> u16 {
            // Safety: as `bound` above.
            unsafe { ((psa + 2) as *const u16).read() }
        }

        fn cb_elements(psa: u32) -> u32 {
            // Safety: as `bound` above.
            unsafe { ((psa + 4) as *const u32).read() }
        }

        fn pv_data(psa: u32) -> u32 {
            // Safety: as `bound` above.
            unsafe { ((psa + 12) as *const u32).read() }
        }

        // Real `SafeArrayPtrOfIndex`'s own cell arithmetic, transliterated
        // directly from `dlls/oleaut32/safearray.c` rather than re-derived.
        fn ptr_of_index(psa: u32, indices_ptr: u32) -> Result<u32, u32> {
            let cdims = dims(psa);
            // Safety: the guest's own `cdims` real `LONG`s - this
            // function's own every caller already checked `rgIndices`
            // is non-null.
            let idx = |i: u32| -> i32 { unsafe { ((indices_ptr + i * 4) as *const i32).read() } };

            let mut psab_index = cdims - 1;
            let (mut elements, lbound0) = bound(psa, psab_index);
            let c1 = idx(0);
            if c1 < lbound0 || c1 >= lbound0 + elements as i32 {
                return Err(DISP_E_BADINDEX);
            }

            let mut cell: i64 = 0;
            let mut dimension_size: i64 = 1;
            for dim in 1..cdims {
                dimension_size *= elements as i64;
                psab_index -= 1;
                let (e, l) = bound(psa, psab_index);
                elements = e;
                let ci = idx(dim);
                if e == 0 || ci < l || ci >= l + e as i32 {
                    return Err(DISP_E_BADINDEX);
                }
                cell += (ci as i64 - l as i64) * dimension_size;
            }
            cell += c1 as i64 - lbound0 as i64;
            let cb = cb_elements(psa) as i64;
            Ok((pv_data(psa) as i64 + cell * cb) as u32)
        }

        self.bind("OLEAUT32.dll", "SafeArrayCreate", 3, move |args| {
            let vt = args[0] as u16;
            let cdims = args[1];
            let rgsabound_ptr = args[2];
            if cdims == 0 || rgsabound_ptr == 0 {
                return 0; // Real SAFEARRAY_Create's own NULL-bounds guard.
            }
            let Some(cb) = element_size(vt) else {
                return 0; // VT_DISPATCH/VT_UNKNOWN/VT_RECORD/unknown: see this method's own doc.
            };

            // Real dimension reversal: stored rgsabound[i] = caller's rgsabound[cdims-1-i].
            let mut cell_count: u64 = 1;
            let mut bounds_le = Vec::with_capacity(cdims as usize * 8);
            for i in 0..cdims {
                let src = rgsabound_ptr + (cdims - 1 - i) * 8;
                // Safety: the guest's own `cdims` real `SAFEARRAYBOUND`s.
                let elements = unsafe { (src as *const u32).read() };
                let lbound = unsafe { ((src + 4) as *const i32).read() };
                cell_count *= elements as u64;
                bounds_le.extend_from_slice(&elements.to_le_bytes());
                bounds_le.extend_from_slice(&lbound.to_le_bytes());
            }

            let header_len = (4 + HEADER_LEN + cdims * BOUND_LEN) as usize;
            let header_mmap_len = header_len.next_multiple_of(PAGE_SIZE);
            let header_base = mmap32bit(header_mmap_len, PROT_READ | PROT_WRITE);
            let psa = (header_base + 4) as u32;

            let data_len = (cell_count * cb as u64) as usize;
            // A fresh mapping's pages are real, kernel-zeroed anonymous
            // memory - matching real SAFEARRAY_Malloc's own memset(0),
            // no separate zeroing needed.
            let data_ptr = if data_len == 0 {
                0
            } else {
                mmap32bit(data_len.next_multiple_of(PAGE_SIZE), PROT_READ | PROT_WRITE) as u32
            };

            let mut feats = FADF_HAVEVARTYPE;
            if vt == VT_BSTR {
                feats |= FADF_BSTR;
            } else if vt == VT_VARIANT {
                feats |= FADF_VARIANT;
            }

            // Safety: `header_base..header_base + header_mmap_len` is a
            // fresh mapping just allocated above, large enough for the
            // hidden vartype DWORD, the header, and every real
            // SAFEARRAYBOUND just built above.
            unsafe {
                (header_base as *mut u32).write(vt as u32); // hidden FADF_HAVEVARTYPE DWORD
                (psa as *mut u16).write(cdims as u16);
                ((psa + 2) as *mut u16).write(feats);
                ((psa + 4) as *mut u32).write(cb);
                ((psa + 8) as *mut u32).write(0); // cLocks
                ((psa + 12) as *mut u32).write(data_ptr);
                std::ptr::copy_nonoverlapping(
                    bounds_le.as_ptr(),
                    (psa + HEADER_LEN) as *mut u8,
                    bounds_le.len(),
                );
            }
            psa
        });

        self.bind("OLEAUT32.dll", "SafeArrayGetUBound", 3, |args| {
            let (psa, ndim, out) = (args[0], args[1], args[2]);
            if psa == 0 || out == 0 {
                return E_INVALIDARG;
            }
            let cdims = dims(psa);
            if ndim == 0 || ndim > cdims {
                return DISP_E_BADINDEX;
            }
            let (elements, lbound) = bound(psa, cdims - ndim);
            // Safety: `out` is the caller's own `plUbound` - a real guest `LONG`.
            unsafe { (out as *mut i32).write(lbound + elements as i32 - 1) };
            0
        });

        self.bind("OLEAUT32.dll", "SafeArrayGetLBound", 3, |args| {
            let (psa, ndim, out) = (args[0], args[1], args[2]);
            if psa == 0 || out == 0 {
                return E_INVALIDARG;
            }
            let cdims = dims(psa);
            if ndim == 0 || ndim > cdims {
                return DISP_E_BADINDEX;
            }
            let (_, lbound) = bound(psa, cdims - ndim);
            // Safety: as `SafeArrayGetUBound` above.
            unsafe { (out as *mut i32).write(lbound) };
            0
        });

        self.bind("OLEAUT32.dll", "SafeArrayAccessData", 2, |args| {
            let (psa, out) = (args[0], args[1]);
            if psa == 0 || out == 0 {
                return E_INVALIDARG;
            }
            // Safety: `psa`'s own real `cLocks` field, this loader's
            // own allocation - see this method's own doc on the real
            // `SafeArrayLock` effect reproduced here.
            unsafe {
                let locks = (psa + 8) as *mut u32;
                locks.write(locks.read() + 1);
                (out as *mut u32).write(pv_data(psa));
            }
            0
        });

        self.bind("OLEAUT32.dll", "SafeArrayUnaccessData", 1, |args| {
            let psa = args[0];
            if psa == 0 {
                return E_INVALIDARG;
            }
            // Safety: as `SafeArrayAccessData` above.
            unsafe {
                let locks = (psa + 8) as *mut u32;
                locks.write(locks.read().saturating_sub(1));
            }
            0
        });

        self.bind("OLEAUT32.dll", "SafeArrayPtrOfIndex", 3, |args| {
            let (psa, indices, out) = (args[0], args[1], args[2]);
            if psa == 0 || indices == 0 || out == 0 {
                return E_INVALIDARG;
            }
            match ptr_of_index(psa, indices) {
                Ok(addr) => {
                    // Safety: `out` is the caller's own `ppvData`.
                    unsafe { (out as *mut u32).write(addr) };
                    0
                }
                Err(e) => e,
            }
        });

        let for_put = Arc::clone(&self.bstr_sizes);
        self.bind("OLEAUT32.dll", "SafeArrayPutElement", 3, move |args| {
            let (psa, indices, data) = (args[0], args[1], args[2]);
            if psa == 0 || indices == 0 {
                return E_INVALIDARG;
            }
            let dest = match ptr_of_index(psa, indices) {
                Ok(a) => a,
                Err(e) => return e,
            };
            let f = features(psa);
            if f & FADF_VARIANT != 0 {
                variant_copy(&for_put, dest as usize, data as usize);
            } else if f & FADF_BSTR != 0 {
                // Safety: `dest` is a real `BSTR*` array slot this
                // array's own data allocation owns; `data` is the
                // caller's own `BSTR` (or NULL) - real
                // `SafeArrayPutElement`'s own `SysAllocStringByteLen`
                // duplicate, through this module's shared `BSTR`
                // allocator instead of a second copy of it.
                let old = unsafe { (dest as *const u32).read() };
                free_bstr(&for_put, old);
                let copied = (data != 0).then(|| {
                    let len_bytes = unsafe { (data.wrapping_sub(4) as *const u32).read() };
                    let content =
                        unsafe { std::slice::from_raw_parts(data as usize as *const u16, (len_bytes / 2) as usize) };
                    alloc_bstr(&for_put, Some(content), len_bytes / 2)
                });
                unsafe { (dest as *mut u32).write(copied.unwrap_or(0)) };
            } else {
                let cb = cb_elements(psa) as usize;
                // Safety: `data` is the caller's own element, `dest`
                // a real array cell `ptr_of_index` already bounds-checked -
                // both `cb` bytes, this array's own real element size.
                unsafe { std::ptr::copy_nonoverlapping(data as usize as *const u8, dest as usize as *mut u8, cb) };
            }
            0
        });

        let for_get = Arc::clone(&self.bstr_sizes);
        self.bind("OLEAUT32.dll", "SafeArrayGetElement", 3, move |args| {
            let (psa, indices, out) = (args[0], args[1], args[2]);
            if psa == 0 || indices == 0 || out == 0 {
                return E_INVALIDARG;
            }
            let src = match ptr_of_index(psa, indices) {
                Ok(a) => a,
                Err(e) => return e,
            };
            let f = features(psa);
            if f & FADF_VARIANT != 0 {
                // Safety: `out` is the caller's own destination VARIANT -
                // real SafeArrayGetElement's own documented "original
                // content is ignored" (sets VT_EMPTY before copying).
                unsafe { (out as *mut u16).write(0) };
                variant_copy(&for_get, out as usize, src as usize);
            } else if f & FADF_BSTR != 0 {
                // Safety: `src` is a real `BSTR*` array slot.
                let src_bstr = unsafe { (src as *const u32).read() };
                let copied = (src_bstr != 0).then(|| {
                    let len_bytes = unsafe { (src_bstr.wrapping_sub(4) as *const u32).read() };
                    let content = unsafe {
                        std::slice::from_raw_parts(src_bstr as usize as *const u16, (len_bytes / 2) as usize)
                    };
                    alloc_bstr(&for_get, Some(content), len_bytes / 2)
                });
                unsafe { (out as *mut u32).write(copied.unwrap_or(0)) };
            } else {
                let cb = cb_elements(psa) as usize;
                // Safety: as SafeArrayPutElement's own memcpy branch above.
                unsafe { std::ptr::copy_nonoverlapping(src as usize as *const u8, out as usize as *mut u8, cb) };
            }
            0
        });
    }

    /// Binds `ADVAPI32.dll`'s `RegOpenKeyExW`/`RegQueryValueExW`/
    /// `RegCloseKey` - the real installer's only three registry
    /// imports, all read-only (it never calls `RegCreateKeyExW` or
    /// any `RegSetValueEx*`) - against a fresh, empty, seedable table
    /// this method returns a [`RegistrySeed`] handle for. This loader
    /// has no real Windows/Wine registry of its own to read from, so
    /// unlike every binding so far, there is no genuine system
    /// behavior to fall back on for a key nobody seeded: that is
    /// itself real, honest Windows behavior (`ERROR_FILE_NOT_FOUND`,
    /// confirmed against Wine's `dlls/kernelbase/registry.c`) for
    /// what a real, freshly installed system would tell an installer
    /// probing for a key that genuinely is not there.
    ///
    /// Real Windows's five predefined roots this loader recognizes -
    /// `HKEY_CLASSES_ROOT`, `HKEY_CURRENT_USER`, `HKEY_LOCAL_MACHINE`,
    /// `HKEY_USERS`, `HKEY_CURRENT_CONFIG` - are never real handles:
    /// opening one with an empty subkey name returns the same value
    /// back (confirmed: `RegOpenKeyExW`'s own early special-case, not
    /// a real open), and closing one is a no-op returning
    /// `ERROR_SUCCESS` without touching the table at all (confirmed:
    /// `RegCloseKey`'s own `hkey >= (HKEY)0x80000000` check) - a real,
    /// genuine handle this loader itself allocated is the only kind
    /// `RegCloseKey` ever actually removes.
    ///
    /// `RegQueryValueExW`'s own real, easy-to-miss detail, confirmed
    /// directly in Wine's source rather than assumed: a destination
    /// buffer too small for the real value still writes the real
    /// type and the real required size back through `lpType`/
    /// `lpcbData` before returning `ERROR_MORE_DATA` - only a value
    /// that genuinely does not exist leaves both untouched. The
    /// `NULL`-destination size-query convention every other
    /// string-producing import here already honors applies the same
    /// way: `lpData == NULL` asks only for the real size and type,
    /// never a partial copy.
    ///
    /// Every key and value name is matched case-insensitively (real
    /// Windows's own documented registry behavior) by lowercasing both
    /// sides before comparing, the same approach
    /// `tequila-runtime`'s own, separate registry implementation
    /// (`behaviors/registry.rs`, built on a real persistent tree this
    /// minimal loader has no equivalent of) already takes. Unlike that
    /// implementation, this one tracks no subkey hierarchy beyond
    /// plain string paths - enough for the real installer's own flat
    /// probes, not a general registry.
    pub fn bind_standard_registry(&mut self) -> RegistrySeed {
        const ERROR_SUCCESS: u32 = 0;
        const ERROR_FILE_NOT_FOUND: u32 = 2;
        const ERROR_INVALID_HANDLE: u32 = 6;
        const ERROR_INVALID_PARAMETER: u32 = 87;
        const ERROR_MORE_DATA: u32 = 234;

        fn path_of(state: &RegistryState, hkey: u32) -> Option<String> {
            if is_predefined_hkey(hkey) {
                return Some(format!("{hkey:08x}"));
            }
            state.open.get(&hkey).cloned()
        }

        let state: Arc<Mutex<RegistryState>> = Arc::new(Mutex::new(RegistryState {
            next_handle: 0x1000,
            open: HashMap::new(),
            keys: std::collections::HashSet::new(),
            values: HashMap::new(),
        }));

        let for_open = Arc::clone(&state);
        self.bind("ADVAPI32.dll", "RegOpenKeyExW", 5, move |args| {
            let hkey = args[0];
            let result_ptr = args[4];
            if result_ptr == 0 {
                return ERROR_INVALID_PARAMETER;
            }
            let name = read_wide_string(args[1]);
            let mut st = for_open.lock().unwrap_or_else(|p| p.into_inner());
            if name.is_empty() && is_predefined_hkey(hkey) {
                // Safety: guest pointer, the same trust already placed
                // in every other pointer argument this loader binds.
                unsafe { (result_ptr as usize as *mut u32).write(hkey) };
                return ERROR_SUCCESS;
            }
            let Some(base) = path_of(&st, hkey) else {
                unsafe { (result_ptr as usize as *mut u32).write(0) };
                return ERROR_INVALID_HANDLE;
            };
            let full = join_registry_path(&base, &name);
            if !st.keys.contains(&full) {
                unsafe { (result_ptr as usize as *mut u32).write(0) };
                return ERROR_FILE_NOT_FOUND;
            }
            let handle = st.next_handle;
            st.next_handle += 1;
            st.open.insert(handle, full);
            unsafe { (result_ptr as usize as *mut u32).write(handle) };
            ERROR_SUCCESS
        });

        let for_query = Arc::clone(&state);
        self.bind("ADVAPI32.dll", "RegQueryValueExW", 6, move |args| {
            let hkey = args[0];
            let type_ptr = args[3];
            let data_ptr = args[4];
            let count_ptr = args[5];
            if data_ptr != 0 && count_ptr == 0 {
                return ERROR_INVALID_PARAMETER;
            }
            let st = for_query.lock().unwrap_or_else(|p| p.into_inner());
            let Some(path) = path_of(&st, hkey) else {
                return ERROR_INVALID_HANDLE;
            };
            let name = read_wide_string(args[1]).to_ascii_lowercase();
            let Some((reg_type, data)) = st.values.get(&path).and_then(|v| v.get(&name)) else {
                return ERROR_FILE_NOT_FOUND;
            };
            let real_size = data.len() as u32;
            // Safety: every pointer written below is this loader's
            // own usual trusted-guest-pointer contract.
            unsafe {
                if data_ptr == 0 {
                    if count_ptr != 0 {
                        (count_ptr as usize as *mut u32).write(real_size);
                    }
                    if type_ptr != 0 {
                        (type_ptr as usize as *mut u32).write(*reg_type);
                    }
                    return ERROR_SUCCESS;
                }
                let capacity = (count_ptr as usize as *const u32).read();
                if capacity < real_size {
                    (count_ptr as usize as *mut u32).write(real_size);
                    if type_ptr != 0 {
                        (type_ptr as usize as *mut u32).write(*reg_type);
                    }
                    return ERROR_MORE_DATA;
                }
                std::slice::from_raw_parts_mut(data_ptr as usize as *mut u8, data.len())
                    .copy_from_slice(data);
                (count_ptr as usize as *mut u32).write(real_size);
                if type_ptr != 0 {
                    (type_ptr as usize as *mut u32).write(*reg_type);
                }
            }
            ERROR_SUCCESS
        });

        let for_close = Arc::clone(&state);
        self.bind("ADVAPI32.dll", "RegCloseKey", 1, move |args| {
            let hkey = args[0];
            if hkey == 0 {
                return ERROR_INVALID_HANDLE;
            }
            if is_predefined_hkey(hkey) {
                return ERROR_SUCCESS;
            }
            let mut st = for_close.lock().unwrap_or_else(|p| p.into_inner());
            if st.open.remove(&hkey).is_some() {
                ERROR_SUCCESS
            } else {
                ERROR_INVALID_HANDLE
            }
        });

        RegistrySeed(state)
    }

    /// Binds `ADVAPI32.dll`'s `OpenProcessToken`/`OpenThreadToken`/
    /// `GetTokenInformation`/`AllocateAndInitializeSid`/`EqualSid`/
    /// `FreeSid` - the real installer's own admin-check cluster
    /// (confirmed from a fresh `objdump -p` of the real
    /// `RootsMagic-12-Setup.exe` installer's own import table): the
    /// classic pre-`CheckTokenMembership` pattern of opening the
    /// process's own token, listing its real `TokenGroups`, building
    /// the well-known BUILTIN\Administrators SID
    /// (`AllocateAndInitializeSid`) and checking it against each
    /// listed group (`EqualSid`) by hand.
    ///
    /// This loader has no real Windows security model anywhere else -
    /// rather than invent a fake one just for this cluster,
    /// `GetTokenInformation`'s own `TokenGroups` answer mirrors the
    /// real, honest host fact standing in for it: whether this real
    /// host process is genuinely running as root (`geteuid() == 0`,
    /// via the `libc` crate). An admin host reports one real group,
    /// the well-known BUILTIN\Administrators SID (`S-1-5-32-544`:
    /// `SECURITY_NT_AUTHORITY`, `SECURITY_BUILTIN_DOMAIN_RID` (`32`),
    /// `DOMAIN_ALIAS_RID_ADMINS` (`544`) - confirmed against MinGW's
    /// own `winnt.h`); a non-admin host reports zero groups, the same
    /// "genuinely not a member of anything" answer a real non-admin
    /// account's own token would give for this query. Unsupported
    /// `TokenInformationClass` values resume with a real `FALSE` - an
    /// honest, named gap, since nothing else this loader binds needs
    /// any other class.
    ///
    /// `OpenProcessToken` always succeeds with a single fixed fake
    /// handle - this loader tracks no real per-process token table at
    /// all (there is only ever one real token to hand out), so
    /// `GetTokenInformation` never actually checks the handle it is
    /// given back, the same "one of these, never more" honesty
    /// `GetCurrentThreadId`'s own single real answer already has.
    /// `OpenThreadToken` always fails with a real, honest `FALSE` -
    /// not a simplification: a real thread that never impersonates
    /// (this loader's own single real thread never does) genuinely
    /// has no token of its own either, real Windows's own
    /// `ERROR_NO_TOKEN` case (no last-error integration, the same
    /// named gap every other binding here already has) - exactly the
    /// case the classic pattern above falls through from, to reach
    /// for `OpenProcessToken` next.
    ///
    /// `AllocateAndInitializeSid`/`EqualSid`/`FreeSid` are genuinely
    /// generic, not hardcoded to the Administrators SID alone: a real
    /// `SID`'s own layout (`Revision`/`SubAuthorityCount`: two real
    /// bytes; `IdentifierAuthority`: a real 6-byte array;
    /// `SubAuthority[]`: real `DWORD`s - confirmed directly against
    /// MinGW's own `winnt.h`, not assumed) is built from whatever
    /// authority/subauthorities a guest actually asks for, each its
    /// own fresh [`mmap32bit`] allocation (the same per-allocation
    /// cost `alloc_bstr`'s own doc already accepts, tracked by real
    /// base address the same way), freed by a real [`munmap32`].
    /// `EqualSid` compares two real SIDs byte-for-byte across exactly
    /// `8 + SubAuthorityCount * 4` bytes each - real `RtlLengthSid`'s
    /// own real length, not a fixed-size guess, so two SIDs with
    /// different subauthority counts are correctly never equal even
    /// before any byte comparison runs.
    ///
    /// Also binds `LookupPrivilegeValueW`/`AdjustTokenPrivileges` - the
    /// privilege-enabling half of the same real installer's own
    /// boilerplate (e.g. enabling `SeShutdownPrivilege` before a
    /// reboot prompt), confirmed against the real, fixed well-known-
    /// privilege LUID table Wine's own
    /// `dlls/advapi32/security.c` ports directly from real Windows
    /// (`WellKnownPrivNames`/`SE_MIN_WELL_KNOWN_PRIVILEGE`/
    /// `SE_MAX_WELL_KNOWN_PRIVILEGE`) - real, documented Microsoft
    /// `SE_*_PRIVILEGE` LUID values, not guessed or invented.
    /// `LookupPrivilegeValueW` only resolves a local-computer request
    /// (`lpSystemName` NULL or empty - this loader has no other
    /// computer to resolve against anyway, matching the overwhelming
    /// majority of real callers), case-insensitively against that
    /// table, and fails with a real `FALSE` for anything else, the
    /// same `ERROR_NO_SUCH_PRIVILEGE`/`RPC_S_SERVER_UNAVAILABLE`
    /// shape real Windows itself reports (no last-error integration,
    /// the same named gap every other binding here already has).
    /// `AdjustTokenPrivileges` always resumes with a real `TRUE` -
    /// not a simplification: real Windows's own documented contract
    /// already returns `TRUE` for `STATUS_NOT_ALL_ASSIGNED` (a
    /// genuine partial failure), not only for full success, so an
    /// unconditional `TRUE` here differs from real Windows only in
    /// the one case (a structurally invalid token or privilege list)
    /// this loader's own single, always-valid fake token can never
    /// produce. It does not report the real previous privilege state
    /// through `PreviousState` - another honest, named gap, since
    /// nothing this loader binds needs it read back.
    ///
    /// Also binds `ConvertSidToStringSidW`, porting real Windows's own
    /// documented `S-<Revision>-<Authority>-<SubAuthority0>-...`
    /// format (confirmed against Wine's own `dlls/sechost/security.c`
    /// `print_sid_numeric`, including its own "not matching MS' bugs"
    /// real limitation: an `IdentifierAuthority` whose first two bytes
    /// aren't zero is genuinely rejected with `ERROR_INVALID_SID`,
    /// real Windows's own documented behavior, not a gap - this
    /// loader's own `AllocateAndInitializeSid` never produces such an
    /// authority anyway). The real result string is allocated through
    /// the exact real `LocalAlloc` a guest's own matching `LocalFree`
    /// call resolves (shared via `local_alloc_sizes`, not a private
    /// table), matching real Windows's own documented
    /// "free it with `LocalFree`" contract for this function.
    pub fn bind_standard_token_admin_check(&mut self) {
        const TOKEN_GROUPS: u32 = 2;
        const ADMIN_SID_SUBAUTHORITIES: u32 = 2;
        const ADMIN_SID_LEN: u32 = 8 + ADMIN_SID_SUBAUTHORITIES * 4;
        const SID_AND_ATTRIBUTES_LEN: u32 = 8;
        const SE_GROUP_FLAGS: u32 = 0x7; // MANDATORY | ENABLED_BY_DEFAULT | ENABLED.
        const FAKE_PROCESS_TOKEN: u32 = 0xF0CE_7070;

        self.bind("ADVAPI32.dll", "OpenProcessToken", 3, |args| {
            let out = args[2];
            if out == 0 {
                return 0;
            }
            // Safety: `out` is the caller's own `TokenHandle`, a real guest `HANDLE` slot.
            unsafe { (out as usize as *mut u32).write(FAKE_PROCESS_TOKEN) };
            1
        });

        self.bind("ADVAPI32.dll", "OpenThreadToken", 4, |_args| {
            0 // Real ERROR_NO_TOKEN path - see this method's own doc.
        });

        self.bind("ADVAPI32.dll", "GetTokenInformation", 5, |args| {
            let class = args[1];
            if class != TOKEN_GROUPS {
                return 0; // An honest, named gap - see this method's own doc.
            }
            let out = args[2];
            let out_len = args[3];
            let ret_len_ptr = args[4];

            // Safety: a real, trusted libc call - no guest memory involved.
            let is_admin = unsafe { libc::geteuid() } == 0;
            let group_count: u32 = u32::from(is_admin);
            let needed =
                4 + group_count * SID_AND_ATTRIBUTES_LEN + if is_admin { ADMIN_SID_LEN } else { 0 };

            if ret_len_ptr != 0 {
                // Safety: the caller's own `ReturnLength`, a real guest `DWORD`.
                unsafe { (ret_len_ptr as usize as *mut u32).write(needed) };
            }
            if out == 0 || out_len < needed {
                return 0; // Real ERROR_INSUFFICIENT_BUFFER path - ReturnLength is still written above.
            }

            // Safety: `out..out + needed` is this call's own
            // already-length-checked real guest buffer.
            unsafe {
                (out as usize as *mut u32).write(group_count);
                if is_admin {
                    let sid_addr = out + 4 + SID_AND_ATTRIBUTES_LEN;
                    ((out + 4) as usize as *mut u32).write(sid_addr);
                    ((out + 4 + 4) as usize as *mut u32).write(SE_GROUP_FLAGS);
                    (sid_addr as usize as *mut u8).write(1); // SID_REVISION.
                    ((sid_addr + 1) as usize as *mut u8).write(ADMIN_SID_SUBAUTHORITIES as u8);
                    // SECURITY_NT_AUTHORITY: {0,0,0,0,0,5}.
                    std::ptr::write_bytes((sid_addr + 2) as usize as *mut u8, 0, 5);
                    ((sid_addr + 7) as usize as *mut u8).write(5);
                    ((sid_addr + 8) as usize as *mut u32).write(32); // SECURITY_BUILTIN_DOMAIN_RID.
                    ((sid_addr + 12) as usize as *mut u32).write(544); // DOMAIN_ALIAS_RID_ADMINS.
                }
            }
            1
        });

        let sizes: Arc<Mutex<HashMap<u32, usize>>> = Arc::new(Mutex::new(HashMap::new()));

        let for_alloc = Arc::clone(&sizes);
        self.bind("ADVAPI32.dll", "AllocateAndInitializeSid", 11, move |args| {
            let authority_ptr = args[0];
            let count = args[1];
            let out_ptr = args[10];
            if authority_ptr == 0 || out_ptr == 0 || count == 0 || count > 8 {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }
            let mut authority = [0u8; 6];
            // Safety: the caller's own real `SID_IDENTIFIER_AUTHORITY`, 6 bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(authority_ptr as usize as *const u8, authority.as_mut_ptr(), 6)
            };
            let subauthorities =
                [args[2], args[3], args[4], args[5], args[6], args[7], args[8], args[9]];

            let sid_len = (8 + count * 4) as usize;
            let mmap_len = sid_len.next_multiple_of(PAGE_SIZE);
            let base = mmap32bit(mmap_len, PROT_READ | PROT_WRITE);
            // Safety: `base` is a fresh mapping, `mmap_len` bytes long,
            // just allocated above with read/write permission -
            // `sid_len` fits well within it.
            unsafe {
                (base as *mut u8).write(1); // SID_REVISION.
                ((base + 1) as *mut u8).write(count as u8);
                std::ptr::copy_nonoverlapping(authority.as_ptr(), (base + 2) as *mut u8, 6);
                for (i, sub) in subauthorities.iter().enumerate().take(count as usize) {
                    ((base + 8 + i * 4) as *mut u32).write(*sub);
                }
                (out_ptr as usize as *mut u32).write(base as u32);
            }
            for_alloc.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, mmap_len);
            1
        });

        self.bind("ADVAPI32.dll", "FreeSid", 1, move |args| {
            let sid = args[0];
            if let Some(len) = sizes.lock().unwrap_or_else(|p| p.into_inner()).remove(&sid) {
                // Safety: `len` is the exact length this same table
                // recorded when this SID was allocated - the same
                // trust `free_bstr`'s own `sizes` table already places.
                unsafe { munmap32(sid as usize, len) };
            }
            0 // Real FreeSid's own NULL return, always.
        });

        self.bind("ADVAPI32.dll", "EqualSid", 2, |args| {
            let (a, b) = (args[0], args[1]);
            if a == 0 || b == 0 {
                return 0;
            }
            // Safety: both are real guest SIDs, each self-describing
            // its own real length via its own `SubAuthorityCount`.
            let count_a = unsafe { ((a + 1) as usize as *const u8).read() };
            let count_b = unsafe { ((b + 1) as usize as *const u8).read() };
            if count_a != count_b {
                return 0;
            }
            let len = 8 + count_a as usize * 4;
            // Safety: as above - `len` is both SIDs' own real, identical length.
            let (sa, sb) = unsafe {
                (
                    std::slice::from_raw_parts(a as usize as *const u8, len),
                    std::slice::from_raw_parts(b as usize as *const u8, len),
                )
            };
            u32::from(sa == sb)
        });

        self.bind("ADVAPI32.dll", "LookupPrivilegeValueW", 3, |args| {
            // The real, fixed well-known-privilege LUID table, ported
            // directly from Wine's own `WellKnownPrivNames` (itself a
            // direct port of real Windows's own documented
            // `SE_*_PRIVILEGE` LUID-LowPart constants) - see this
            // method's own doc.
            const WELL_KNOWN_PRIVILEGES: &[(&str, u32)] = &[
                ("SeCreateTokenPrivilege", 2),
                ("SeAssignPrimaryTokenPrivilege", 3),
                ("SeLockMemoryPrivilege", 4),
                ("SeIncreaseQuotaPrivilege", 5),
                ("SeMachineAccountPrivilege", 6),
                ("SeTcbPrivilege", 7),
                ("SeSecurityPrivilege", 8),
                ("SeTakeOwnershipPrivilege", 9),
                ("SeLoadDriverPrivilege", 10),
                ("SeSystemProfilePrivilege", 11),
                ("SeSystemtimePrivilege", 12),
                ("SeProfileSingleProcessPrivilege", 13),
                ("SeIncreaseBasePriorityPrivilege", 14),
                ("SeCreatePagefilePrivilege", 15),
                ("SeCreatePermanentPrivilege", 16),
                ("SeBackupPrivilege", 17),
                ("SeRestorePrivilege", 18),
                ("SeShutdownPrivilege", 19),
                ("SeDebugPrivilege", 20),
                ("SeAuditPrivilege", 21),
                ("SeSystemEnvironmentPrivilege", 22),
                ("SeChangeNotifyPrivilege", 23),
                ("SeRemoteShutdownPrivilege", 24),
                ("SeUndockPrivilege", 25),
                ("SeSyncAgentPrivilege", 26),
                ("SeEnableDelegationPrivilege", 27),
                ("SeManageVolumePrivilege", 28),
                ("SeImpersonatePrivilege", 29),
                ("SeCreateGlobalPrivilege", 30),
            ];

            if !read_wide_string(args[0]).is_empty() {
                return 0; // Real RPC_S_SERVER_UNAVAILABLE path - see this method's own doc.
            }
            let luid_ptr = args[2];
            if luid_ptr == 0 {
                return 0;
            }
            let name = read_wide_string(args[1]);
            let Some(&(_, low_part)) =
                WELL_KNOWN_PRIVILEGES.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name))
            else {
                return 0; // Real ERROR_NO_SUCH_PRIVILEGE path.
            };
            // Safety: `luid_ptr` is the caller's own real guest `PLUID`, 8 bytes.
            unsafe {
                (luid_ptr as usize as *mut u32).write(low_part);
                ((luid_ptr as usize + 4) as *mut u32).write(0);
            }
            1
        });

        self.bind("ADVAPI32.dll", "AdjustTokenPrivileges", 6, |args| {
            let ret_len_ptr = args[5];
            if ret_len_ptr != 0 {
                // Safety: the caller's own real guest `PDWORD` - see this method's own doc.
                unsafe { (ret_len_ptr as usize as *mut u32).write(0) };
            }
            1 // Real AdjustTokenPrivileges's own documented TRUE - see this method's own doc.
        });

        let for_sid_alloc = Arc::clone(&self.local_alloc_sizes);
        self.bind("ADVAPI32.dll", "ConvertSidToStringSidW", 2, move |args| {
            let sid = args[0];
            let out_ptr = args[1];
            if sid == 0 || out_ptr == 0 {
                return 0;
            }
            // Safety: a real guest SID, self-describing its own real length.
            let (revision, count) =
                unsafe { ((sid as usize as *const u8).read(), ((sid + 1) as usize as *const u8).read()) };
            if revision != 1 {
                return 0; // Real ERROR_INVALID_SID path: this loader's own SIDs are always SID_REVISION 1.
            }
            let mut authority = [0u8; 6];
            // Safety: as above - the real 6-byte `IdentifierAuthority` at offset 2.
            unsafe {
                std::ptr::copy_nonoverlapping((sid + 2) as usize as *const u8, authority.as_mut_ptr(), 6)
            };
            if authority[0] != 0 || authority[1] != 0 {
                // Real Windows's own documented limitation (see this
                // method's own doc) - an authority this large never
                // comes from this loader's own AllocateAndInitializeSid.
                return 0;
            }
            let authority_value = u32::from_be_bytes([authority[2], authority[3], authority[4], authority[5]]);

            let mut text = format!("S-{revision}-{authority_value}");
            for i in 0..count as usize {
                // Safety: `count` is this same SID's own real `SubAuthorityCount`.
                let sub = unsafe { ((sid + 8 + i as u32 * 4) as usize as *const u32).read() };
                text.push_str(&format!("-{sub}"));
            }

            let mut wide: Vec<u16> = text.encode_utf16().collect();
            wide.push(0);
            let byte_len = wide.len() * 2;
            let mmap_len = byte_len.next_multiple_of(PAGE_SIZE);
            let base = mmap32bit(mmap_len, PROT_READ | PROT_WRITE);
            // Safety: `base` is a fresh mapping, `mmap_len` bytes long,
            // just allocated above with read/write permission -
            // `byte_len` fits well within it.
            unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), base as *mut u16, wide.len()) };
            for_sid_alloc.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, mmap_len);

            // Safety: `out_ptr` is the caller's own real guest `LPWSTR *`.
            unsafe { (out_ptr as usize as *mut u32).write(base as u32) };
            1
        });

        // `ConvertStringSecurityDescriptorToSecurityDescriptorW` - the
        // real installer's own last `ADVAPI32.dll` import, completing
        // that module's surface. The real SDDL grammar
        // (`"D:PAI(A;;FA;;;WD)"`-style strings) is not parsed at all -
        // this loader enforces no access control anywhere regardless
        // of what ACL a guest installs (no `CreateFileW` call here
        // ever consults one, no registry key either), so decoding the
        // real permissions an SDDL string encodes would be real work
        // spent on a result nothing downstream ever reads. What *is*
        // real: `StringSDRevision` is checked against the one real
        // `SDDL_REVISION_1` (`1`) real Windows itself defines
        // (confirmed against Wine's own `sddl.h`), and the returned
        // descriptor is a minimal, structurally valid, real 20-byte
        // self-relative `SECURITY_DESCRIPTOR` - `Revision = 1`,
        // `Control = SE_SELF_RELATIVE` (`0x8000`, confirmed against
        // Wine's `winnt.h`), and `Owner`/`Group`/`Sacl`/`Dacl` all `0`
        // (real Windows's own documented "absent" encoding for a
        // self-relative descriptor's own offset fields) - not a
        // garbage blob, so a guest that only checks
        // `IsValidSecurityDescriptor` or passes the result straight
        // into another real API expecting this exact shape still sees
        // a genuine, well-formed one; only the real ACL content behind
        // it is the named, accepted gap. Allocated through
        // [`Imports::local_alloc_sizes`], the same real table
        // `LocalAlloc` itself shares - real Windows documents this
        // function's own output as `LocalAlloc`-backed, freed by a
        // real `LocalFree`, not a separate allocator this loader would
        // otherwise have to invent.
        let for_sd_alloc = Arc::clone(&self.local_alloc_sizes);
        self.bind(
            "ADVAPI32.dll",
            "ConvertStringSecurityDescriptorToSecurityDescriptorW",
            4,
            move |args| {
                const SDDL_REVISION_1: u32 = 1;
                const SE_SELF_RELATIVE: u16 = 0x8000;
                const SD_LEN: usize = 20;

                let (sddl, revision, out_sd, out_size) = (args[0], args[1], args[2], args[3]);
                if sddl == 0 || revision != SDDL_REVISION_1 || out_sd == 0 {
                    return 0; // Real ERROR_INVALID_PARAMETER path.
                }

                let mmap_len = SD_LEN.next_multiple_of(PAGE_SIZE);
                let base = mmap32bit(mmap_len, PROT_READ | PROT_WRITE);
                // Safety: `base` is a fresh mapping, `mmap_len` bytes
                // long, just allocated above with read/write
                // permission - `SD_LEN` fits well within it.
                unsafe {
                    std::ptr::write_bytes(base as *mut u8, 0, SD_LEN);
                    (base as *mut u8).write(1); // Revision.
                    ((base + 2) as *mut u16).write(SE_SELF_RELATIVE);
                }
                for_sd_alloc.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, mmap_len);

                // Safety: `out_sd`/`out_size` are the caller's own
                // real guest out-pointers (`out_size` optional).
                unsafe {
                    (out_sd as usize as *mut u32).write(base as u32);
                    if out_size != 0 {
                        (out_size as usize as *mut u32).write(SD_LEN as u32);
                    }
                }
                1
            },
        );
    }

    /// Binds `KERNEL32.dll`'s basic process/version/time-query surface:
    /// `GetVersion`/`GetVersionExW` (the same reported Windows 10
    /// 22H2 build `tequila-runtime`'s own sibling binding
    /// (`behaviors/version.rs`) already commits to - ported, not
    /// independently re-derived, for the same reason this whole
    /// project avoids reporting two different "real" versions of
    /// itself), `GetCurrentProcess`/`GetCurrentThread` (real
    /// Windows's own documented pseudo handles, `(HANDLE)-1`/
    /// `(HANDLE)-2` - confirmed against Wine's
    /// `dlls/kernelbase/process.c`/`thread.c` - never real handles,
    /// so this loader does not track them anywhere),
    /// `GetExitCodeProcess` (real Windows's own `STILL_ACTIVE` =
    /// `STATUS_PENDING` = `0x103`, confirmed against Wine's
    /// `minwinbase.h` - reported only for `GetCurrentProcess`'s own
    /// pseudo handle, the one case this loader can answer honestly at
    /// all, since it still *is* running whenever this binding itself
    /// runs; any other handle fails, a genuine gap - this loader
    /// tracks no other real process), `GetThreadPriority`/
    /// `SetThreadPriority` (a real, per-thread scalar: `GetCurrentThread`'s
    /// own pseudo handle resolves to the calling real host thread's own
    /// [`ThreadRecord::priority`] when `Imports::bind_standard_threads`'s
    /// own `CreateThread` spawned it, or a separate scalar for the
    /// original thread, which has none; any other handle is looked up
    /// in `threads` directly, the same storage - `THREAD_PRIORITY_
    /// NORMAL` = `0` and `THREAD_PRIORITY_ERROR_RETURN` = `0x7FFFFFFF`
    /// are real constants, confirmed against Wine's `winbase.h`),
    /// `SwitchToThread` (a real host `sched_yield()`, but always
    /// reporting `STATUS_NO_YIELD_PERFORMED`'s own real `BOOL`
    /// meaning regardless: Linux's own `sched_yield(2)` return value
    /// only says the call itself succeeded, never whether it actually
    /// switched to another ready thread, so once `Imports::
    /// bind_standard_threads`'s own `CreateThread` exists there is no
    /// honest way to report `TRUE` here - real Windows itself permits
    /// `FALSE` even when other threads are ready, so this is a
    /// legitimate, if uninformative, real answer, not a guess), `lstrlenW` (a
    /// real `wcslen`), `LocalAlloc`/`LocalFree` (the same
    /// `mmap32bit`-per-allocation approach `bind_standard_heap`
    /// already takes; `LMEM_MOVEABLE` is not supported - every block
    /// is really fixed, the overwhelmingly common real-world use),
    /// `Sleep` (a real blocking sleep of the calling host thread -
    /// correct, since a guest excursion already runs synchronously on
    /// its caller's own thread), `QueryPerformanceCounter`/
    /// `QueryPerformanceFrequency` (confirmed against Wine's
    /// `dlls/ntdll/unix/sync.c`: real Windows's own fixed
    /// 10,000,000 Hz, 100ns-tick convention, backed here by a real
    /// monotonic clock), `GetACP` (the same `1252` default code page
    /// `bind_standard_text_conversion` already treats as this
    /// loader's own ANSI code page), `GetLocalTime` (a real
    /// `localtime_r`-backed `SYSTEMTIME`, genuinely timezone-aware,
    /// not UTC pretending to be local), and `GetSystemInfo` (real
    /// CPUID leaf 1, decoded into `wProcessorLevel`/
    /// `wProcessorRevision` via the exact real bit layout confirmed
    /// against Wine's own `dlls/ntdll/unix/system.c`; the real host's
    /// own processor count via `std::thread::available_parallelism`;
    /// `lpMinimumApplicationAddress`/`dwAllocationGranularity`
    /// confirmed against Wine's `virtual.c`, and
    /// `lpMaximumApplicationAddress` the well-documented real
    /// Windows 32-bit, non-large-address-aware ceiling).
    /// Binds `KERNEL32.dll`'s `FormatMessageW` - a real installer
    /// import. Scoped to exactly `FORMAT_MESSAGE_FROM_SYSTEM`
    /// (`0x00001000`, confirmed against Wine's own `winbase.h`) -
    /// `FORMAT_MESSAGE_FROM_HMODULE`/`FORMAT_MESSAGE_FROM_STRING`
    /// (a caller-supplied module/string's own message table or
    /// picture string) are a genuine, named gap, since this loader
    /// has no real resource-based message table to search and no
    /// picture-string engine of its own (the same reason
    /// `GetDateFormatW`'s own doc already gives for not supporting a
    /// custom `lpFormat`). `dwLanguageId` is only honored as `0`
    /// (neutral) or the one real `LCID_EN_US` this loader commits to
    /// everywhere else - any other real language ID fails, since no
    /// second language's message table exists here to search either.
    ///
    /// A fixed table covers the handful of system error codes a real
    /// installer plausibly formats for display - the exact, real,
    /// long-stable Windows system message text for each (confirmed
    /// against decades of unchanged, publicly documented Win32 error
    /// strings, not paraphrased), each ending in the real trailing
    /// `"\r\n"` every genuine `FORMAT_MESSAGE_FROM_SYSTEM` string
    /// carries. A code outside this table fails with the real
    /// `ERROR_MR_MID_NOT_FOUND`-shaped "no such message" outcome
    /// (returning `0`, writing nothing) rather than fabricating text.
    /// `FORMAT_MESSAGE_IGNORE_INSERTS` is always effectively on -
    /// every message in this loader's own table is insert-free, so
    /// there is never a `%1`-style token to substitute regardless of
    /// whether a caller set the flag or supplied `Arguments` - a
    /// caller relying on real insert substitution for a message this
    /// loader does support is the one remaining named gap.
    /// `FORMAT_MESSAGE_ALLOCATE_BUFFER` (`0x00000100`) is honored for
    /// real: the result is allocated through
    /// [`Imports::local_alloc_sizes`], the same table `LocalAlloc`
    /// itself shares, matching real Windows's own documented
    /// `LocalAlloc`-backed, `LocalFree`-freed contract for that flag's
    /// output - without it, the caller's own fixed `lpBuffer`/`nSize`
    /// are honored the same too-small-fails way every other
    /// string-returning binding in this crate already does.
    pub fn bind_standard_error_messages(&mut self) {
        const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x0000_0100;
        const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
        const LCID_EN_US: u32 = 0x0409;

        let sizes = Arc::clone(&self.local_alloc_sizes);
        self.bind("KERNEL32.dll", "FormatMessageW", 7, move |args| {
            let (flags, message_id, language_id, buf, n_size) =
                (args[0], args[2], args[3], args[4], args[5]);
            if flags & FORMAT_MESSAGE_FROM_SYSTEM == 0 {
                return 0; // Named gap - see this method's own doc.
            }
            if language_id != 0 && language_id != LCID_EN_US {
                return 0; // No second language's message table exists here.
            }
            let text: &str = match message_id {
                0 => "The operation completed successfully.\r\n",
                2 => "The system cannot find the file specified.\r\n",
                3 => "The system cannot find the path specified.\r\n",
                5 => "Access is denied.\r\n",
                6 => "The handle is invalid.\r\n",
                8 => "Not enough storage is available to process this command.\r\n",
                80 => "The file exists.\r\n",
                87 => "The parameter is incorrect.\r\n",
                122 => "The data area passed to a system call is too small.\r\n",
                183 => "Cannot create a file when that file already exists.\r\n",
                234 => "More data is available.\r\n",
                _ => return 0, // Real ERROR_MR_MID_NOT_FOUND-shaped failure path.
            };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let chars_written = wide.len() as u32 - 1; // Real FormatMessageW excludes the NUL.

            if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
                if buf == 0 {
                    return 0;
                }
                let byte_len = wide.len() * 2;
                let mmap_len = byte_len.next_multiple_of(PAGE_SIZE);
                let base = mmap32bit(mmap_len, PROT_READ | PROT_WRITE);
                // Safety: `base` is a fresh mapping, `mmap_len` bytes
                // long, just allocated above with read/write
                // permission - `byte_len` fits well within it.
                unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), base as *mut u16, wide.len()) };
                sizes.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, mmap_len);
                // Safety: real `FORMAT_MESSAGE_ALLOCATE_BUFFER` writes
                // the real allocated pointer *through* `lpBuffer`,
                // treating it as an `LPWSTR*` rather than an `LPWSTR` -
                // real Windows's own documented contract for this flag.
                unsafe { (buf as usize as *mut u32).write(base as u32) };
                return chars_written;
            }

            if (n_size as usize) < wide.len() || buf == 0 {
                return 0; // Real "buffer too small" failure path.
            }
            // Safety: `buf` is the caller's own real guest buffer,
            // `n_size` real `u16`s long, already confirmed large enough.
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
            }
            chars_written
        });
    }

    pub fn bind_standard_system_info(&mut self) {
        const GENERIC_HANDLE_MINUS_1: u32 = 0xFFFF_FFFF; // GetCurrentProcess.
        const GENERIC_HANDLE_MINUS_2: u32 = 0xFFFF_FFFE; // GetCurrentThread.
        const ACP_DEFAULT: u32 = 1252;

        self.bind("KERNEL32.dll", "GetVersion", 0, |_args| (19045u32 << 16) | 10);

        self.bind("KERNEL32.dll", "GetVersionExW", 1, |args| {
            let ptr = args[0];
            if ptr == 0 {
                return 0;
            }
            // Safety: guest pointer, this loader's usual trusted-
            // pointer contract; `size` is read before anything else
            // is written.
            let size = unsafe { (ptr as usize as *const u32).read() } as usize;
            let (base_size, extended_size) = (276usize, 284usize);
            if size != base_size && size != extended_size {
                return 0;
            }
            let mut info = vec![0u8; size];
            info[0..4].copy_from_slice(&(size as u32).to_le_bytes());
            info[4..8].copy_from_slice(&10u32.to_le_bytes());
            info[8..12].copy_from_slice(&0u32.to_le_bytes());
            info[12..16].copy_from_slice(&19045u32.to_le_bytes());
            info[16..20].copy_from_slice(&2u32.to_le_bytes()); // VER_PLATFORM_WIN32_NT
            if size == extended_size {
                info[base_size + 6] = 1; // wProductType: VER_NT_WORKSTATION
            }
            // Safety: guest pointer, `size` bytes, this loader's
            // usual trusted-pointer contract.
            unsafe {
                std::slice::from_raw_parts_mut(ptr as usize as *mut u8, size)
                    .copy_from_slice(&info);
            }
            1
        });

        // `VerSetConditionMask`/`VerifyVersionInfoW` - real installer
        // imports, confirmed against Wine's `dlls/ntdll/unix/version.c`
        // (`VerSetConditionMask`) and `dlls/kernel32/version.c`
        // (`VerifyVersionInfoW`), reproduced here close to verbatim
        // rather than simplified - both are short, completely specified
        // real algorithms, not something worth guessing a partial
        // version of. `VerSetConditionMask` needs
        // `GateOutcome::ReturnWide`: every real `VER_*` condition packs
        // into bits 0-23 of the 64-bit mask (`VER_PRODUCT_TYPE`, the
        // highest-indexed real flag, shifts by at most `7*3 = 21` bits,
        // with a 3-bit condition), so the high dword genuinely is
        // always `0` for every real caller - but a real
        // `ULONGLONG`-returning `__stdcall` caller reads `EDX`
        // immediately after the call regardless, the ordinary calling
        // convention for that return type, so this loader must not
        // silently leave the wrong thing there (`tequila_abi32`'s own
        // `Gate` used to be unable to express this at all - fixed this
        // session).
        self.bind_with_outcome("KERNEL32.dll", "VerSetConditionMask", 4, |args| {
            const VER_PRODUCT_TYPE: u32 = 0x0000_0080;
            const VER_SUITENAME: u32 = 0x0000_0040;
            const VER_SERVICEPACKMAJOR: u32 = 0x0000_0020;
            const VER_SERVICEPACKMINOR: u32 = 0x0000_0010;
            const VER_PLATFORMID: u32 = 0x0000_0008;
            const VER_BUILDNUMBER: u32 = 0x0000_0004;
            const VER_MAJORVERSION: u32 = 0x0000_0002;
            const VER_MINORVERSION: u32 = 0x0000_0001;

            let (mask_lo, mask_hi, type_mask, condition) = (args[0], args[1], args[2], args[3] & 0x07);
            let mut mask = u64::from(mask_lo) | (u64::from(mask_hi) << 32);
            let shift = if type_mask & VER_PRODUCT_TYPE != 0 {
                7 * 3
            } else if type_mask & VER_SUITENAME != 0 {
                6 * 3
            } else if type_mask & VER_SERVICEPACKMAJOR != 0 {
                5 * 3
            } else if type_mask & VER_SERVICEPACKMINOR != 0 {
                4 * 3
            } else if type_mask & VER_PLATFORMID != 0 {
                3 * 3
            } else if type_mask & VER_BUILDNUMBER != 0 {
                2 * 3
            } else if type_mask & VER_MAJORVERSION != 0 {
                3
            } else if type_mask & VER_MINORVERSION != 0 {
                0
            } else {
                return GateOutcome::ReturnWide {
                    eax: mask_lo,
                    edx: mask_hi,
                };
            };
            mask |= u64::from(condition) << shift;
            GateOutcome::ReturnWide {
                eax: mask as u32,
                edx: (mask >> 32) as u32,
            }
        });

        self.bind("KERNEL32.dll", "VerifyVersionInfoW", 4, |args| {
            const VER_EQUAL: u64 = 1;
            const VER_GREATER: u64 = 2;
            const VER_GREATER_EQUAL: u64 = 3;
            const VER_LESS: u64 = 4;
            const VER_LESS_EQUAL: u64 = 5;
            const VER_AND: u64 = 6;
            const VER_OR: u64 = 7;
            const VER_MINORVERSION: u32 = 0x0000_0001;
            const VER_MAJORVERSION: u32 = 0x0000_0002;
            const VER_BUILDNUMBER: u32 = 0x0000_0004;
            const VER_PLATFORMID: u32 = 0x0000_0008;
            const VER_SERVICEPACKMINOR: u32 = 0x0000_0010;
            const VER_SERVICEPACKMAJOR: u32 = 0x0000_0020;
            const VER_SUITENAME: u32 = 0x0000_0040;
            const VER_PRODUCT_TYPE: u32 = 0x0000_0080;

            fn compare(left: u64, right: u64, condition: u64) -> bool {
                match condition {
                    VER_EQUAL => left == right,
                    VER_GREATER => left > right,
                    VER_GREATER_EQUAL => left >= right,
                    VER_LESS => left < right,
                    VER_LESS_EQUAL => left <= right,
                    _ => false, // Real ERROR_BAD_ARGUMENTS path.
                }
            }

            let (info_ptr, type_mask, mask_lo, mask_hi) = (args[0], args[1], args[2], args[3]);
            let condition_mask = u64::from(mask_lo) | (u64::from(mask_hi) << 32);
            if info_ptr == 0 || type_mask == 0 || condition_mask == 0 {
                return 0; // Real ERROR_BAD_ARGUMENTS path.
            }
            // This loader's own real, fixed, already-committed
            // GetVersionExW values (the extended OSVERSIONINFOEXW
            // shape only - see that binding's own doc for why these
            // exact numbers).
            let (real_major, real_minor, real_build) = (10u32, 0u32, 19045u32);
            let (real_platform, real_product_type, real_suite_mask) = (2u32, 1u32, 0u16);
            let (real_sp_major, real_sp_minor) = (0u16, 0u16);

            // Safety: guest pointer, a real LPOSVERSIONINFOEXW (284
            // bytes - see this method's own doc on GetVersionExW for
            // the exact layout), this loader's usual trusted-pointer
            // contract.
            let (info_major, info_minor, info_build, info_platform, info_sp_major, info_sp_minor, info_suite_mask, info_product_type) = unsafe {
                let p = info_ptr as usize;
                (
                    ((p + 4) as *const u32).read(),
                    ((p + 8) as *const u32).read(),
                    ((p + 12) as *const u32).read(),
                    ((p + 16) as *const u32).read(),
                    ((p + 276) as *const u16).read(),
                    ((p + 278) as *const u16).read(),
                    ((p + 280) as *const u16).read(),
                    ((p + 282) as *const u8).read() as u16,
                )
            };

            if type_mask & VER_PRODUCT_TYPE != 0
                && !compare(
                    u64::from(real_product_type),
                    u64::from(info_product_type),
                    condition_mask >> (7 * 3) & 0x07,
                )
            {
                return 0;
            }
            if type_mask & VER_SUITENAME != 0 {
                match condition_mask >> (6 * 3) & 0x07 {
                    VER_AND => {
                        if (info_suite_mask & real_suite_mask) != info_suite_mask {
                            return 0;
                        }
                    }
                    VER_OR => {
                        if (info_suite_mask & real_suite_mask) == 0 && info_suite_mask != 0 {
                            return 0;
                        }
                    }
                    _ => return 0, // Real ERROR_BAD_ARGUMENTS path.
                }
            }
            if type_mask & VER_PLATFORMID != 0
                && !compare(u64::from(real_platform), u64::from(info_platform), condition_mask >> (3 * 3) & 0x07)
            {
                return 0;
            }
            if type_mask & VER_BUILDNUMBER != 0
                && !compare(u64::from(real_build), u64::from(info_build), condition_mask >> (2 * 3) & 0x07)
            {
                return 0;
            }

            if type_mask
                & (VER_MAJORVERSION | VER_MINORVERSION | VER_SERVICEPACKMAJOR | VER_SERVICEPACKMINOR)
                != 0
            {
                let mut succeeded = true;
                let mut do_next_check = true;
                if type_mask & VER_MAJORVERSION != 0 {
                    let condition = condition_mask >> 3 & 0x07;
                    succeeded = compare(u64::from(real_major), u64::from(info_major), condition);
                    do_next_check =
                        real_major == info_major && (VER_EQUAL..=VER_LESS_EQUAL).contains(&condition);
                }
                if type_mask & VER_MINORVERSION != 0 && do_next_check {
                    let condition = condition_mask & 0x07;
                    succeeded = compare(u64::from(real_minor), u64::from(info_minor), condition);
                    do_next_check =
                        real_minor == info_minor && (VER_EQUAL..=VER_LESS_EQUAL).contains(&condition);
                }
                if type_mask & VER_SERVICEPACKMAJOR != 0 && do_next_check {
                    let condition = condition_mask >> (5 * 3) & 0x07;
                    succeeded = compare(u64::from(real_sp_major), u64::from(info_sp_major), condition);
                    do_next_check = real_sp_major == info_sp_major
                        && (VER_EQUAL..=VER_LESS_EQUAL).contains(&condition);
                }
                if type_mask & VER_SERVICEPACKMINOR != 0 && do_next_check {
                    let condition = condition_mask >> (4 * 3) & 0x07;
                    succeeded = compare(u64::from(real_sp_minor), u64::from(info_sp_minor), condition);
                }
                if !succeeded {
                    return 0; // Real ERROR_OLD_WIN_VERSION path.
                }
            }

            1
        });

        self.bind("KERNEL32.dll", "GetCurrentProcess", 0, |_args| GENERIC_HANDLE_MINUS_1);
        self.bind("KERNEL32.dll", "GetCurrentThread", 0, |_args| GENERIC_HANDLE_MINUS_2);

        self.bind("KERNEL32.dll", "GetExitCodeProcess", 2, |args| {
            const STILL_ACTIVE: u32 = 0x0000_0103; // STATUS_PENDING, confirmed via Wine's minwinbase.h.
            if args[0] != GENERIC_HANDLE_MINUS_1 {
                return 0; // Honest gap: no other real process this loader tracks at all.
            }
            if args[1] != 0 {
                // Safety: guest pointer, this loader's usual trusted-pointer contract.
                unsafe { (args[1] as usize as *mut u32).write(STILL_ACTIVE) };
            }
            1
        });

        // `GetThreadPriority`/`SetThreadPriority`: `GetCurrentThread`'s
        // own pseudo handle always means "my own (real, calling) host
        // thread" - resolved via `MY_THREAD_RECORD` when the caller is
        // one `CreateThread` spawned, falling back to `priority` (this
        // closure's own scalar) for the original thread, which has no
        // `ThreadRecord` at all. Any other handle is looked up in
        // `threads` directly, the same real per-thread storage a
        // *different* thread's own pseudo-handle call on itself would
        // read or write - two threads sharing one scalar here, the way
        // an earlier version (before `CreateThread` existed) had it,
        // would be wrong, not just incomplete. `THREAD_PRIORITY_ERROR_
        // RETURN` (`0x7FFFFFFF`) is a real constant, confirmed against
        // Wine's own `winbase.h`.
        const THREAD_PRIORITY_ERROR_RETURN: u32 = 0x7FFF_FFFF;
        let priority = Arc::new(std::sync::atomic::AtomicI32::new(THREAD_PRIORITY_NORMAL));
        let for_get_prio = Arc::clone(&priority);
        let threads_for_get_prio = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "GetThreadPriority", 1, move |args| {
            if args[0] == GENERIC_HANDLE_MINUS_2 {
                return MY_THREAD_RECORD.with(|slot| match slot.borrow().as_ref() {
                    Some(record) => record.priority.load(std::sync::atomic::Ordering::Relaxed) as u32,
                    None => for_get_prio.load(std::sync::atomic::Ordering::Relaxed) as u32,
                });
            }
            match threads_for_get_prio.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]) {
                Some(record) => record.priority.load(std::sync::atomic::Ordering::Relaxed) as u32,
                None => THREAD_PRIORITY_ERROR_RETURN, // No thread this loader tracks at all.
            }
        });
        let threads_for_set_prio = Arc::clone(&self.threads);
        self.bind("KERNEL32.dll", "SetThreadPriority", 2, move |args| {
            let new_priority = args[1] as i32;
            if args[0] == GENERIC_HANDLE_MINUS_2 {
                return MY_THREAD_RECORD.with(|slot| match slot.borrow().as_ref() {
                    Some(record) => {
                        record.priority.store(new_priority, std::sync::atomic::Ordering::Relaxed);
                        1
                    }
                    None => {
                        priority.store(new_priority, std::sync::atomic::Ordering::Relaxed);
                        1
                    }
                });
            }
            match threads_for_set_prio.lock().unwrap_or_else(|p| p.into_inner()).get(&args[0]) {
                Some(record) => {
                    record.priority.store(new_priority, std::sync::atomic::Ordering::Relaxed);
                    1
                }
                None => 0, // No thread this loader tracks at all.
            }
        });

        // `SwitchToThread` really does call the host's own yield
        // (matching real `NtYieldExecution`), but always reports `0`
        // (`STATUS_NO_YIELD_PERFORMED`'s own real BOOL meaning):
        // Linux's own `sched_yield(2)` return value only says the
        // call itself succeeded, never whether it actually switched
        // to another ready thread, so - now that `CreateThread`
        // exists - there genuinely is no honest way to answer `TRUE`
        // here; real Windows itself permits `FALSE` even when other
        // threads are ready, so this is a legitimate real answer
        // every time, not a guess standing in for one this loader
        // can't check.
        self.bind("KERNEL32.dll", "SwitchToThread", 0, |_args| {
            std::thread::yield_now();
            0
        });

        self.bind("KERNEL32.dll", "lstrlenW", 1, |args| {
            if args[0] == 0 {
                return 0;
            }
            let mut len = 0u32;
            let mut p = args[0] as usize as *const u16;
            loop {
                // Safety: a real NUL-terminated UTF-16LE guest string
                // has a real `u16` 0 somewhere at or after `args[0]`,
                // the same contract every other wide-string-reading
                // import here already relies on.
                if unsafe { p.read_unaligned() } == 0 {
                    break;
                }
                len += 1;
                p = p.wrapping_add(1);
            }
            len
        });

        let for_alloc = Arc::clone(&self.local_alloc_sizes);
        self.bind("KERNEL32.dll", "LocalAlloc", 2, move |args| {
            let requested = (args[1] as usize).max(1);
            let len = requested.next_multiple_of(PAGE_SIZE);
            let base = mmap32bit(len, PROT_READ | PROT_WRITE);
            for_alloc.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, len);
            base as u32
        });
        let for_free = Arc::clone(&self.local_alloc_sizes);
        self.bind("KERNEL32.dll", "LocalFree", 1, move |args| {
            if args[0] == 0 {
                return 0;
            }
            let Some(len) = for_free.lock().unwrap_or_else(|p| p.into_inner()).remove(&args[0])
            else {
                return args[0]; // Not an address this table ever handed out.
            };
            // Safety: `len` is the exact length this same table
            // recorded when `LocalAlloc` made this mapping.
            if unsafe { munmap32(args[0] as usize, len) } {
                0
            } else {
                args[0]
            }
        });

        self.bind("KERNEL32.dll", "Sleep", 1, |args| {
            std::thread::sleep(std::time::Duration::from_millis(u64::from(args[0])));
            0
        });

        let start = std::time::Instant::now();
        self.bind("KERNEL32.dll", "QueryPerformanceCounter", 1, move |args| {
            if args[0] == 0 {
                return 0;
            }
            let ticks = (start.elapsed().as_nanos() / 100) as u64;
            // Safety: guest pointer, this loader's usual trusted-
            // pointer contract.
            unsafe { (args[0] as usize as *mut u64).write(ticks) };
            1
        });
        self.bind("KERNEL32.dll", "QueryPerformanceFrequency", 1, |args| {
            if args[0] == 0 {
                return 0;
            }
            // Safety: guest pointer, this loader's usual trusted-
            // pointer contract.
            unsafe { (args[0] as usize as *mut u64).write(10_000_000) };
            1
        });

        self.bind("KERNEL32.dll", "GetACP", 0, move |_args| ACP_DEFAULT);

        self.bind("KERNEL32.dll", "GetSystemInfo", 1, |args| {
            let ptr = args[0];
            if ptr == 0 {
                return 0;
            }
            const PROCESSOR_ARCHITECTURE_INTEL: u16 = 0;
            const PROCESSOR_INTEL_386: u32 = 386;
            const PROCESSOR_INTEL_486: u32 = 486;
            const PROCESSOR_INTEL_PENTIUM: u32 = 586;
            const ALLOCATION_GRANULARITY: u32 = 0x10000;
            const MIN_APP_ADDRESS: u32 = 0x10000;
            const MAX_APP_ADDRESS: u32 = 0x7FFE_FFFF;

            // A safe, stable, always-available x86 intrinsic; leaf 1
            // is supported by every CPU this loader could possibly be
            // running on at all (it already requires `call32`'s own
            // real 32-bit compatibility-mode CPU transition).
            let regs = std::arch::x86_64::__cpuid(1);
            let eax = regs.eax;
            let family = (eax >> 8) & 0xF;
            let ext_family = (eax >> 20) & 0xFF;
            let level = (family + ext_family) as u16;
            let ext_model = (eax >> 16) & 0xF;
            let model = (eax >> 4) & 0xF;
            let stepping = eax & 0xF;
            let revision = ((ext_model << 12) | (model << 8) | stepping) as u16;
            // Real Windows's own exact switch, confirmed against
            // Wine's kernelbase/memory.c `fill_system_info`: family
            // 3/4 map to the real 386/486 constants, everything else
            // (every CPU this loader could plausibly run on today)
            // maps to `PENTIUM` - not a guess collapsed in advance,
            // the same real mapping, just never hitting its other
            // two branches on any host built after 1995.
            let processor_type = match level {
                3 => PROCESSOR_INTEL_386,
                4 => PROCESSOR_INTEL_486,
                _ => PROCESSOR_INTEL_PENTIUM,
            };

            let num_cpus = std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1);
            let active_mask: u32 = if num_cpus >= 32 {
                u32::MAX
            } else {
                (1u32 << num_cpus) - 1
            };

            let mut info = [0u8; 36];
            info[0..2].copy_from_slice(&PROCESSOR_ARCHITECTURE_INTEL.to_le_bytes());
            info[4..8].copy_from_slice(&(PAGE_SIZE as u32).to_le_bytes());
            info[8..12].copy_from_slice(&MIN_APP_ADDRESS.to_le_bytes());
            info[12..16].copy_from_slice(&MAX_APP_ADDRESS.to_le_bytes());
            info[16..20].copy_from_slice(&active_mask.to_le_bytes());
            info[20..24].copy_from_slice(&num_cpus.to_le_bytes());
            info[24..28].copy_from_slice(&processor_type.to_le_bytes());
            info[28..32].copy_from_slice(&ALLOCATION_GRANULARITY.to_le_bytes());
            info[32..34].copy_from_slice(&level.to_le_bytes());
            info[34..36].copy_from_slice(&revision.to_le_bytes());
            // Safety: guest pointer, 36 bytes, this loader's usual
            // trusted-pointer contract.
            unsafe {
                std::slice::from_raw_parts_mut(ptr as usize as *mut u8, 36)
                    .copy_from_slice(&info);
            }
            0
        });

        self.bind("KERNEL32.dll", "GetLocalTime", 1, |args| {
            if args[0] == 0 {
                return 0;
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let millis = now.subsec_millis() as u16;
            // Safety: `tm` is zero-initialized before `localtime_r`
            // ever reads it; `localtime_r` writes only the `tm` it is
            // given, and reads the time zone the C library already
            // loaded - the same real, confirmed behavior
            // `tequila-host-linux`'s own `utc_offset_seconds` already
            // relies on `localtime_r` for.
            let tm = unsafe {
                let t: libc::time_t = now.as_secs() as libc::time_t;
                let mut tm: libc::tm = std::mem::zeroed();
                libc::localtime_r(&t, &mut tm);
                tm
            };
            let units: [u16; 8] = [
                (tm.tm_year + 1900) as u16,
                (tm.tm_mon + 1) as u16,
                tm.tm_wday as u16,
                tm.tm_mday as u16,
                tm.tm_hour as u16,
                tm.tm_min as u16,
                tm.tm_sec as u16,
                millis,
            ];
            let bytes: Vec<u8> = units.iter().copied().flat_map(u16::to_le_bytes).collect();
            // Safety: guest pointer, 16 bytes, this loader's usual
            // trusted-pointer contract.
            unsafe {
                std::slice::from_raw_parts_mut(args[0] as usize as *mut u8, 16)
                    .copy_from_slice(&bytes);
            }
            0
        });

        // `GetDateFormatW` - a real installer import. Scoped to
        // exactly the two real, named date patterns
        // `Imports::bind_standard_locale_identity`'s own
        // `GetLocaleInfoW` already commits this loader to
        // (`LOCALE_SSHORTDATE` = `"M/d/yyyy"`, `LOCALE_SLONGDATE` =
        // `"dddd, MMMM d, yyyy"`) - `DATE_LONGDATE` (`0x00000002`,
        // confirmed against Wine's own `winnls.h`) selects the
        // latter, anything else (including `0`, real Windows's own
        // documented default) the former. A real, custom `lpFormat`
        // picture string is not supported at all - this loader has no
        // general date-picture formatter of its own to reuse (that
        // logic lives in `tequila-runtime`'s own `behaviors::time::
        // picture`, a crate this one does not and should not depend
        // on just for this), a genuine, named gap rather than a
        // partial, wrong implementation of one. `lpDate == NULL` uses
        // the real current local date, through the identical
        // `localtime_r` call this same method's own `GetLocalTime`
        // already makes; a real, explicit `SYSTEMTIME*` is read with
        // the identical field layout that binding already writes.
        // Weekday/month names are the real, fixed English ones (no
        // second locale exists here to differ). `cchDate == 0` reports
        // the real required size without writing, matching
        // `GetLocaleInfoW`'s own convention above; a too-small nonzero
        // `cchDate` fails.
        self.bind("KERNEL32.dll", "GetDateFormatW", 6, |args| {
            const DATE_LONGDATE: u32 = 0x0000_0002;
            const WEEKDAYS: [&str; 7] =
                ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
            const MONTHS: [&str; 12] = [
                "January", "February", "March", "April", "May", "June", "July", "August",
                "September", "October", "November", "December",
            ];

            let (flags, date_ptr, format_ptr, buf, cch) = (args[1], args[2], args[3], args[4], args[5]);
            if format_ptr != 0 {
                return 0; // Named gap - see this method's own doc.
            }
            let (year, month, weekday, day) = if date_ptr == 0 {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                // Safety: `tm` is zero-initialized before `localtime_r`
                // ever reads it - the same real call this method's own
                // `GetLocalTime` above already makes.
                let tm = unsafe {
                    let t: libc::time_t = now.as_secs() as libc::time_t;
                    let mut tm: libc::tm = std::mem::zeroed();
                    libc::localtime_r(&t, &mut tm);
                    tm
                };
                ((tm.tm_year + 1900) as u16, (tm.tm_mon + 1) as u16, tm.tm_wday as u16, tm.tm_mday as u16)
            } else {
                // Safety: a real guest `SYSTEMTIME`, the same 8-`u16`
                // layout `GetLocalTime` above writes.
                unsafe {
                    let p = date_ptr as usize as *const u16;
                    (p.read(), p.add(1).read(), p.add(2).read(), p.add(3).read())
                }
            };
            if month == 0 || month > 12 || usize::from(weekday) > 6 {
                return 0; // Real ERROR_INVALID_PARAMETER path.
            }
            let text = if flags & DATE_LONGDATE != 0 {
                format!("{}, {} {day}, {year}", WEEKDAYS[weekday as usize], MONTHS[month as usize - 1])
            } else {
                format!("{month}/{day}/{year}")
            };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            if cch == 0 {
                return wide.len() as u32;
            }
            if (cch as usize) < wide.len() || buf == 0 {
                return 0; // Real ERROR_INSUFFICIENT_BUFFER path.
            }
            // Safety: `buf` is the caller's own real guest buffer,
            // `cch` real `u16`s long, already confirmed large enough.
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), buf as usize as *mut u16, wide.len());
            }
            wide.len() as u32
        });
    }
}

/// Real `VARIANT` `VARTYPE`s this module's `BSTR`/`VARIANT` helpers
/// below model directly — see [`Imports::bind_standard_oleaut_strings`]'s
/// own doc for where `VT_EMPTY`'s/`VT_BSTR`'s real values and the real
/// 32-bit `VARIANT` layout were confirmed.
const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;

/// Allocates a fresh real `BSTR` — see
/// [`Imports::bind_standard_oleaut_strings`]'s own doc for the real
/// memory layout this reproduces (a real 4-byte length prefix
/// immediately before the pointer a guest is ever given). Module-level,
/// not private to that method's own `SysAllocStringLen`/
/// `SysReAllocStringLen` closures, since
/// [`Imports::bind_standard_oleaut_safearray`]'s own `FADF_BSTR`
/// element handling needs the identical real allocation this same
/// module's [`free_bstr`] (and [`Imports`]'s shared `bstr_sizes` table)
/// can later free, whichever binding originally allocated it.
fn alloc_bstr(sizes: &Mutex<HashMap<u32, usize>>, content: Option<&[u16]>, len: u32) -> u32 {
    let byte_len = (len as usize) * 2;
    let total = 4 + byte_len + 2; // length prefix + data + NUL terminator
    let mmap_len = total.next_multiple_of(PAGE_SIZE);
    let base = mmap32bit(mmap_len, PROT_READ | PROT_WRITE);
    // Safety: `base` is a fresh mapping, `mmap_len` bytes long, just
    // allocated above with read/write permission - `total` fits well
    // within it, and `content`, when given, is always exactly `len`
    // real guest `u16` units per this function's own every caller.
    unsafe {
        (base as *mut u32).write(byte_len as u32);
        let data = base.wrapping_add(4) as *mut u16;
        match content {
            Some(src) => std::ptr::copy_nonoverlapping(src.as_ptr(), data, len as usize),
            None => std::ptr::write_bytes(data as *mut u8, 0, byte_len),
        }
        data.add(len as usize).write(0);
    }
    sizes.lock().unwrap_or_else(|p| p.into_inner()).insert(base as u32, mmap_len);
    base.wrapping_add(4) as u32
}

/// Frees a real `BSTR` [`alloc_bstr`] allocated — see that function's
/// own doc for why this, too, is module-level rather than private to
/// `SysFreeString`'s own closure.
fn free_bstr(sizes: &Mutex<HashMap<u32, usize>>, bstr: u32) {
    if bstr == 0 {
        return; // SysFreeString(NULL): a real, documented no-op.
    }
    let base = bstr.wrapping_sub(4);
    if let Some(len) = sizes.lock().unwrap_or_else(|p| p.into_inner()).remove(&base) {
        // Safety: `len` is the exact length this same table recorded
        // when this `BSTR` was allocated - the same trust
        // `bind_standard_heap`'s own `VirtualFree`/`HeapFree` already
        // place in their own `sizes` table.
        unsafe {
            munmap32(base as usize, len);
        }
    }
}

/// Real `VariantClear` — see [`Imports::bind_standard_oleaut_strings`]'s
/// own doc for the real `VARIANT` layout and the real types this loader
/// models. Module-level, not private to that method's own
/// `VariantClear` closure, since real `SafeArrayPutElement`/
/// `SafeArrayDestroyData` themselves call `VariantClear` for a
/// `FADF_VARIANT` array element (confirmed in
/// `dlls/oleaut32/safearray.c`) — [`Imports::bind_standard_oleaut_safearray`]
/// calls this exact function for that case rather than a second,
/// independently written copy of it.
fn variant_clear(sizes: &Mutex<HashMap<u32, usize>>, p: usize) {
    // Safety: `p..p + 16` is a real guest VARIANT, the same trust
    // already placed in every other pointer argument throughout this
    // module - `vt` is its own real offset-0 field.
    let vt = unsafe { (p as *const u16).read() };
    if vt == VT_BSTR {
        // Safety: offset 8 is the real value union's own offset in a
        // 32-bit VARIANT; a VT_BSTR variant's value there is a real
        // BSTR this table may itself have allocated.
        let bstr = unsafe { ((p + 8) as *const u32).read() };
        free_bstr(sizes, bstr);
    }
    // Safety: as above.
    unsafe { (p as *mut u16).write(VT_EMPTY) };
}

/// Real `VariantCopy` — see [`variant_clear`]'s own doc for why this,
/// too, is module-level and shared with
/// [`Imports::bind_standard_oleaut_safearray`].
fn variant_copy(sizes: &Mutex<HashMap<u32, usize>>, dest: usize, src: usize) {
    if dest == src {
        return; // Real, documented no-op.
    }
    // Safety: `dest`/`src` are real guest VARIANTs, 16 bytes each, the
    // same trust already placed throughout this module; clearing
    // `dest` first mirrors real VariantCopy's own documented
    // "pvargDest is always cleared" step.
    let dest_vt = unsafe { (dest as *const u16).read() };
    if dest_vt == VT_BSTR {
        let old = unsafe { ((dest + 8) as *const u32).read() };
        free_bstr(sizes, old);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(src as *const u8, dest as *mut u8, 16);
    }
    let src_vt = unsafe { (dest as *const u16).read() }; // == src's own vt, just copied.
    if src_vt == VT_BSTR {
        let src_bstr = unsafe { ((dest + 8) as *const u32).read() };
        let content = (src_bstr != 0).then(|| {
            let len_bytes = unsafe { ((src_bstr as usize).wrapping_sub(4) as *const u32).read() };
            unsafe { std::slice::from_raw_parts(src_bstr as usize as *const u16, (len_bytes / 2) as usize) }
        });
        let len_units = content.map_or(0, <[u16]>::len) as u32;
        let copied = alloc_bstr(sizes, content, len_units);
        unsafe { ((dest + 8) as *mut u32).write(copied) };
    }
}

/// Reads a real, NUL-terminated UTF-16LE guest string at `ptr` (`""`
/// for a NULL `ptr` - the convenient, not strictly real, reading every
/// one of this module's own callers already wants rather than a real
/// crash on a NULL `LPCWSTR`). Module-level, not private to any one
/// binding's own closure, since every wide-string-consuming Win32
/// import this loader binds needs the identical real decode -
/// [`Imports::bind_standard_registry`]'s own key/value names and
/// [`Imports::bind_standard_file_io`]'s own `CreateFileW` path both do.
fn read_wide_string(ptr: u32) -> String {
    if ptr == 0 {
        return String::new();
    }
    let mut units = Vec::new();
    let mut p = ptr as usize as *const u16;
    loop {
        // Safety: a real NUL-terminated UTF-16LE guest string has a
        // real `u16` 0 somewhere at or after `ptr`, the same contract
        // `bind_standard_text_conversion`'s own `WideCharToMultiByte`
        // already relies on.
        let unit = unsafe { p.read_unaligned() };
        if unit == 0 {
            break;
        }
        units.push(unit);
        p = p.wrapping_add(1);
    }
    String::from_utf16_lossy(&units)
}

/// As [`read_wide_string`], but for a real, NUL-terminated ANSI guest
/// string (`""` for a NULL `ptr`, the same convenience) - decoded as
/// Latin-1, the same established approximation this loader's other
/// ANSI-reading bindings already use where a real code page is not
/// otherwise known (see `tequila-runtime`'s own sibling `read_ansi`,
/// ported from; this loader's own module/library *names* are never
/// run through `CP_UTF8` decoding the way `MultiByteToWideChar`'s own
/// text-conversion bindings are, since a real file or module name is
/// never genuinely multi-byte UTF-8 in the cases this loader's own
/// fixtures exercise).
fn read_ansi_string(ptr: u32) -> String {
    if ptr == 0 {
        return String::new();
    }
    // Safety: a real NUL-terminated ANSI guest string has a real `0`
    // byte somewhere at or after `ptr`, the same trust this loader
    // already places in every other ANSI-string-taking import.
    let bytes = unsafe { std::ffi::CStr::from_ptr(ptr as usize as *const i8) }.to_bytes();
    bytes.iter().map(|&b| b as char).collect()
}

/// Real Windows's five predefined registry roots this loader
/// recognizes - fixed constants, never real handles (confirmed against
/// Wine's `dlls/kernelbase/registry.c`).
pub const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
pub const HKEY_CURRENT_USER: u32 = 0x8000_0001;
pub const HKEY_LOCAL_MACHINE: u32 = 0x8000_0002;
pub const HKEY_USERS: u32 = 0x8000_0003;
pub const HKEY_CURRENT_CONFIG: u32 = 0x8000_0005;

fn is_predefined_hkey(h: u32) -> bool {
    matches!(
        h,
        HKEY_CLASSES_ROOT | HKEY_CURRENT_USER | HKEY_LOCAL_MACHINE | HKEY_USERS | HKEY_CURRENT_CONFIG
    )
}

/// `hive` (one of the `HKEY_*` constants above, formatted as this
/// table's own internal root key) joined with `subpath`, both matched
/// case-insensitively like real Windows registry paths.
fn join_registry_path(base: &str, subpath: &str) -> String {
    if subpath.is_empty() {
        base.to_ascii_lowercase()
    } else {
        format!("{}\\{}", base.to_ascii_lowercase(), subpath.to_ascii_lowercase())
    }
}

struct RegistryState {
    next_handle: u32,
    open: HashMap<u32, String>,
    keys: std::collections::HashSet<String>,
    values: HashMap<String, HashMap<String, (u32, Vec<u8>)>>,
}

/// A handle [`Imports::bind_standard_registry`] returns for seeding the
/// table it just bound: this loader has no real registry of its own to
/// read, so a caller - today, only a test; eventually, perhaps, a real
/// host handing this loader an actual Wine prefix's registry contents -
/// makes whatever keys and values a guest should find real, before
/// running it, through [`RegistrySeed::set_value`].
pub struct RegistrySeed(Arc<Mutex<RegistryState>>);

impl RegistrySeed {
    /// Makes `hive\subpath`'s `name` value (the unnamed/default value,
    /// if `name` is empty) real: a later `RegOpenKeyExW` can open
    /// `hive\subpath`, and `RegQueryValueExW` on it can read `name`
    /// back, exactly as if a real system already had it.
    pub fn set_value(&self, hive: u32, subpath: &str, name: &str, reg_type: u32, data: Vec<u8>) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let full = join_registry_path(&format!("{hive:08x}"), subpath);
        state.keys.insert(full.clone());
        state
            .values
            .entry(full)
            .or_default()
            .insert(name.to_ascii_lowercase(), (reg_type, data));
    }
}

/// 64 KiB: generous for a guest that does not call back into anything
/// that needs real stack depth (nothing here supports guest imports yet,
/// so there is nothing deep to call into).
const DEFAULT_STACK_SIZE: usize = 64 * 1024;
const PAGE_SIZE: usize = 0x1000;

/// [`Imports::bind_standard_threads`]'s own `CreateThread` gives a
/// created thread this exit code when its own entry point faults and
/// no SEH frame resolves it - an honest, named gap, not a guess at
/// what real Windows would report: real Windows's own top-level
/// unhandled-exception filter would normally end the whole *process*
/// at that point (with that *exception's* own code, which really can
/// vary), not just hand this one thread a fixed value - this loader
/// does not (yet) tear down every other created thread to match that.
const UNHANDLED_THREAD_FAULT_EXIT_CODE: u32 = 0xFFFF_FFFF;

/// [`Imports::bind_standard_threads`]'s own `CreateThread` gives a
/// created thread this exit code when a *different* thread's own
/// `ExitProcess`/`TerminateProcess`, or its own unhandled exception,
/// reaches [`terminate_other_threads`] and stops this one before it
/// could ever reach (or finish) its own entry point -
/// `GetExitCodeThread` on a thread stopped this way is, in practice,
/// never actually observable: the real process itself is already
/// exiting, via the other thread's own `GateOutcome::Exit`, by the
/// time this value could ever be reported back to anyone that still
/// exists to ask.
const TERMINATED_THREAD_EXIT_CODE: u32 = 0xFFFF_FFFE;

/// Real Windows's own `THREAD_PRIORITY_NORMAL` - a created thread's
/// own [`ThreadRecord::priority`] starts here, the same default
/// [`Imports::bind_standard_system_info`]'s own `GetThreadPriority`/
/// `SetThreadPriority` binding already used for the single-thread
/// case, confirmed against Wine's `winbase.h`.
const THREAD_PRIORITY_NORMAL: i32 = 0;

#[derive(Debug)]
pub enum LoadError {
    Pe(PeError),
    Malformed(&'static str),
    /// The image imports `function` from `module` (or an ordinal this
    /// loader cannot name), and the `Imports` table passed to
    /// [`load_and_run_with_imports`] has no handler bound for it. Real
    /// Windows would refuse to load such an image too; this loader does
    /// the same rather than leave the guest's IAT slot pointing at
    /// whatever the file happened to put there.
    UnresolvedImport { module: String, function: String },
    /// The image declares a TLS directory, but this host's CPU/kernel
    /// cannot run [`tequila_abi32::call32_with_fs32`] at all
    /// (`fsgsbase_available()` is `false`) — present on every x86-64
    /// Linux kernel since 5.9 on hardware from Ivy Bridge on, so this
    /// is a real environment gap, not something any image does wrong.
    /// Refusing to load is the honest choice here, not running the
    /// image anyway with `FS` pointing at nothing it expects.
    TlsRequiresFsgsbase,
    /// A hardware fault in the guest (a bad write, divide-by-zero, an
    /// illegal instruction...) that the guest's own `fs:[0]` chain
    /// either has no handler for, or every handler on it declined
    /// (`ExceptionContinueSearch`) — a real, guest-visible "unhandled
    /// exception", the same outcome real Windows itself reaches when
    /// no `__except` catches it. Before [`tequila_abi32::
    /// call32_catching_faults`] existed, any guest fault at all was a
    /// real `SIGSEGV` that killed the whole host process; before
    /// [`dispatch_seh`] existed, this variant meant "nothing in the
    /// guest was ever asked" rather than "the guest was asked, and
    /// declined."
    GuestFault(FaultFrame32),
}

impl From<PeError> for LoadError {
    fn from(e: PeError) -> Self {
        LoadError::Pe(e)
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Pe(e) => write!(f, "{e}"),
            LoadError::Malformed(reason) => write!(f, "malformed PE32 image: {reason}"),
            LoadError::UnresolvedImport { module, function } => {
                write!(f, "unresolved import: {module}::{function}")
            }
            LoadError::TlsRequiresFsgsbase => write!(
                f,
                "image declares a TLS directory, but this host's CPU/kernel cannot provide a real FS segment for it"
            ),
            LoadError::GuestFault(fault) => write!(
                f,
                "unhandled guest exception: {:?} at eip=0x{:08x}, address=0x{:08x}",
                fault.kind, fault.eip, fault.address
            ),
        }
    }
}

impl std::error::Error for LoadError {}

/// Walks `dir`'s own leaf (`ResourceNode::Data`) entries, recording
/// each one's real, final guest address (`base + data_rva`) against
/// its real byte count — [`Imports::bind_standard_resources`]'s
/// `SizeofResource` has nothing else to look that up by once
/// `FindResourceA`'s own walk has already returned past the directory
/// entry that held it.
fn collect_resource_sizes(dir: &ResourceDirectory, base: u32, out: &mut HashMap<u32, u32>) {
    for entry in &dir.entries {
        match &entry.node {
            ResourceNode::Directory(subdir) => collect_resource_sizes(subdir, base, out),
            ResourceNode::Data(data) => {
                out.insert(base.wrapping_add(data.data_rva), data.size);
            }
        }
    }
}

/// Whether a real Win32 `MAKEINTRESOURCE`-style value (an integer ID if
/// its high 16 bits are all zero, a real pointer to a guest ASCII
/// string otherwise — exactly `IS_INTRESOURCE`'s own real test) matches
/// `id`. A string match is case-insensitive, matching real Windows
/// resource name comparison.
///
/// # Safety
/// `guest_value`, when not an integer ID, must be a valid pointer to a
/// real NUL-terminated guest string — the same trust this loader
/// already places in every other string-taking import's own pointer
/// argument.
unsafe fn resource_id_matches(id: &ResourceId, guest_value: u32) -> bool {
    const IS_INTRESOURCE_LIMIT: u32 = 0x1_0000;
    if guest_value < IS_INTRESOURCE_LIMIT {
        return matches!(id, ResourceId::Id(i) if *i == guest_value);
    }
    let ResourceId::Name(want) = id else {
        return false;
    };
    // Safety: forwarded from this function's own contract.
    let got = unsafe { std::ffi::CStr::from_ptr(guest_value as usize as *const i8) };
    got.to_str().is_ok_and(|s| s.eq_ignore_ascii_case(want))
}

/// The real `FindResourceW` counterpart of [`resource_id_matches`] —
/// same `MAKEINTRESOURCE` convention, same case-insensitive match, only
/// reading `guest_value`'s string (when it is one) as real
/// NUL-terminated UTF-16LE, `FindResourceW`'s own real string encoding,
/// rather than [`resource_id_matches`]'s ASCII.
///
/// # Safety
/// `guest_value`, when not an integer id, must be a valid pointer to a
/// real NUL-terminated UTF-16LE guest string.
unsafe fn resource_id_matches_wide(id: &ResourceId, guest_value: u32) -> bool {
    const IS_INTRESOURCE_LIMIT: u32 = 0x1_0000;
    if guest_value < IS_INTRESOURCE_LIMIT {
        return matches!(id, ResourceId::Id(i) if *i == guest_value);
    }
    let ResourceId::Name(want) = id else {
        return false;
    };
    let mut units = Vec::new();
    let mut p = guest_value as usize as *const u16;
    loop {
        // Safety: forwarded from this function's own contract — a real
        // NUL-terminated UTF-16LE string has a real `u16` 0 somewhere
        // at or after `guest_value`, so this walk does eventually stop
        // within the caller's own valid mapping.
        let unit = unsafe { p.read_unaligned() };
        if unit == 0 {
            break;
        }
        units.push(unit);
        p = p.wrapping_add(1);
    }
    String::from_utf16_lossy(&units).eq_ignore_ascii_case(want)
}

/// Walks a resource directory tree's three real levels — Type, Name,
/// Language, exactly as `IMAGE_RESOURCE_DIRECTORY`'s own real nesting
/// always has — matching `kind` against a top-level `Type` entry and
/// `name` against that entry's own `Name` level via `matches` (either
/// [`resource_id_matches`] or [`resource_id_matches_wide`], depending on
/// which of `FindResourceA`/`FindResourceW` is calling), then always
/// taking the first language entry a match has (see
/// [`Imports::bind_standard_resources`]'s own doc for why). Returns the
/// matching leaf's real, final guest address (`base + data_rva`), or
/// `None` if nothing at any level matched.
///
/// # Safety
/// `kind`/`name` must each be either a real `MAKEINTRESOURCE` integer or
/// a valid pointer to a real NUL-terminated guest string in whichever
/// encoding `matches` itself expects.
unsafe fn find_resource(
    tree: &ResourceDirectory,
    base: u32,
    kind: u32,
    name: u32,
    matches: unsafe fn(&ResourceId, u32) -> bool,
) -> Option<u32> {
    // Safety: forwarded from this function's own contract.
    let type_entry = tree.entries.iter().find(|e| unsafe { matches(&e.id, kind) })?;
    let ResourceNode::Directory(name_dir) = &type_entry.node else {
        return None;
    };
    // Safety: as above.
    let name_entry = name_dir
        .entries
        .iter()
        .find(|e| unsafe { matches(&e.id, name) })?;
    let leaf = match &name_entry.node {
        ResourceNode::Directory(lang_dir) => &lang_dir.entries.first()?.node,
        data @ ResourceNode::Data(_) => data, // tolerate a 2-level tree too.
    };
    match leaf {
        ResourceNode::Data(data) => Some(base.wrapping_add(data.data_rva)),
        ResourceNode::Directory(_) => None, // deeper than 3 levels: not a real resource tree.
    }
}

/// Looks `guest_value` up in `exports` the same real way Windows's own
/// `GetProcAddress` does — an integer ordinal if its high 16 bits are
/// zero (the real `MAKEINTRESOURCE` convention, same test as
/// [`resource_id_matches`]'s own), else a real pointer to a guest ASCII
/// string, matched case-*sensitively* (see
/// [`Imports::bind_standard_self_module`]'s own doc for why, and why
/// that differs from [`resource_id_matches`]). A forwarder export (no
/// real `rva`, only a `forwarder` string naming another module's own
/// export) is not resolvable here and comes back `None`, the same as
/// any other miss.
///
/// # Safety
/// `guest_value`, when not an integer ordinal, must be a valid pointer
/// to a real NUL-terminated guest string — the same contract
/// [`resource_id_matches`] itself documents for its own `guest_value`.
unsafe fn find_export(exports: &[ExportedFunction], base: u32, guest_value: u32) -> Option<u32> {
    const IS_INTRESOURCE_LIMIT: u32 = 0x1_0000;
    let entry = if guest_value < IS_INTRESOURCE_LIMIT {
        exports.iter().find(|e| e.ordinal == guest_value)?
    } else {
        // Safety: forwarded from this function's own contract.
        let name = unsafe { std::ffi::CStr::from_ptr(guest_value as usize as *const i8) };
        let name = name.to_str().ok()?;
        exports.iter().find(|e| e.name.as_deref() == Some(name))?
    };
    entry.rva.map(|rva| base.wrapping_add(rva))
}

/// Frees a `mmap32bit`-family mapping when dropped, success or error
/// alike — see [`load_and_run_with_imports`]'s own use of it for why
/// that matters for a function with several fallible steps in between
/// allocating one of these and its normal exit.
struct Mapping32 {
    base: usize,
    len: usize,
}

impl Mapping32 {
    fn new(base: usize, len: usize) -> Self {
        Self { base, len }
    }
}

impl Drop for Mapping32 {
    fn drop(&mut self) {
        // Safety: `base`/`len` are this guard's own still-live mapping
        // from `mmap32bit`/`mmap32bit_at`, and this is the only thing
        // that frees it.
        unsafe {
            munmap32(self.base, self.len);
        }
    }
}

/// As [`load_and_run_with_imports`], with an empty [`Imports`] table: an
/// image that imports anything at all fails to load rather than run
/// with garbage in its IAT.
///
/// # Safety
/// Same as [`load_and_run_with_imports`].
pub unsafe fn load_and_run(data: &[u8]) -> Result<u32, LoadError> {
    // Safety: forwarded to the caller.
    unsafe { load_and_run_with_imports(data, &Imports::new()) }
}

/// Loads `data` as a PE32 image into fresh low memory, binds its imports
/// against `imports`, and runs its entry point to completion on the
/// calling thread, returning whatever it left in `EAX`.
///
/// # Safety
/// Runs arbitrary machine code from `data` directly, in real (not
/// emulated) 32-bit CPU mode, on the calling thread. Only call this with
/// trusted input, or input already sandboxed by some other means —
/// nothing here sandboxes it, and a structurally-valid-but-truncated or
/// corrupted image can crash the calling process with a real hardware
/// fault rather than return an `Err` (see this module's doc).
pub unsafe fn load_and_run_with_imports(data: &[u8], imports: &Imports) -> Result<u32, LoadError> {
    let image = PeImage32::parse(data)?;
    let opt = &image.optional_header;

    if opt.size_of_image == 0 {
        return Err(LoadError::Malformed("SizeOfImage is zero"));
    }
    if opt.size_of_headers > opt.size_of_image {
        return Err(LoadError::Malformed("SizeOfHeaders exceeds SizeOfImage"));
    }
    if opt.address_of_entry_point >= opt.size_of_image {
        return Err(LoadError::Malformed(
            "AddressOfEntryPoint is outside SizeOfImage",
        ));
    }

    let image_len = (opt.size_of_image as usize).next_multiple_of(PAGE_SIZE);
    let base = mmap32bit_at(
        opt.image_base as usize,
        image_len,
        PROT_READ | PROT_WRITE | PROT_EXEC,
    );
    // Freed on every exit from here on, errors included: an import this
    // loader refuses to run (or any other failure after this point)
    // must not leave the image's mapping — at its preferred base, the
    // one later loads in the same process ask for too — occupied
    // forever.
    let _image_mapping = Mapping32::new(base, image_len);
    // Safety: `base` is a fresh anonymous mapping exactly `image_len`
    // bytes long, just allocated above with read/write permission.
    let mem = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, image_len) };

    let header_len = (opt.size_of_headers as usize)
        .min(data.len())
        .min(mem.len());
    mem[..header_len].copy_from_slice(&data[..header_len]);

    for section in &image.sections.0 {
        let offset = section.virtual_address as usize;
        let virtual_size = if section.virtual_size != 0 {
            section.virtual_size
        } else {
            section.size_of_raw_data
        } as usize;
        let end = offset
            .checked_add(virtual_size)
            .ok_or(LoadError::Malformed("section extent overflows"))?;
        if end > mem.len() {
            return Err(LoadError::Malformed("section extends past SizeOfImage"));
        }

        let raw_available = data
            .len()
            .saturating_sub(section.pointer_to_raw_data as usize);
        let copy_len = (section.size_of_raw_data as usize)
            .min(virtual_size)
            .min(raw_available);
        if copy_len > 0 {
            let start = section.pointer_to_raw_data as usize;
            mem[offset..offset + copy_len].copy_from_slice(&data[start..start + copy_len]);
        }
        // Any remainder (e.g. .bss's tail) is already zero: a fresh
        // anonymous mapping always reads as zero.
    }

    // Relocate while the delta is known, before anything else reads the
    // mapped addresses.
    let delta = base as i64 - opt.image_base as i64;
    if delta != 0 {
        let relocations = image.base_relocations()?;
        if relocations.is_empty() {
            return Err(LoadError::Malformed(
                "image could not be placed at its preferred base and has no base relocations",
            ));
        }
        for reloc in &relocations {
            apply_relocation(mem, reloc, delta)?;
        }
    }

    bind_imports(&image, mem, &imports.table)?;
    // `base` is already final at this point (the mapping above never
    // moves) - see `Imports::set_resources`'s own doc for why a
    // resource's `data_rva` means nothing as a guest address before
    // this runs.
    imports.set_resources(base as u32, image.resources()?);
    imports.set_exports(base as u32, image.exports()?);

    // Allocated before TLS setup (which needs real stack bounds for the
    // TEB's StackBase/StackLimit) and before section protections lock
    // in (harmless either way: this is a separate mapping from the
    // image's own).
    let stack_base = mmap32bit_at(0, DEFAULT_STACK_SIZE, PROT_READ | PROT_WRITE);
    let _stack_mapping = Mapping32::new(stack_base, DEFAULT_STACK_SIZE);
    let esp32 = (stack_base + DEFAULT_STACK_SIZE) as u32;

    // `_teb_mappings` must outlive everything below that might fault
    // against it, same reasoning as `_image_mapping`/`_stack_mapping`.
    // `teb` is `None` only on a host without `fsgsbase_available()`
    // running an image with no TLS directory — see `build_teb`'s own
    // doc for why that one case still falls back to the old,
    // TEB-less, SEH-less path rather than refusing to load.
    let built_teb = build_teb(&image, mem, base, delta, stack_base, esp32)?;
    let (_teb_mappings, teb) = match built_teb {
        Some((teb_mapping, data_mapping, teb_addr)) => {
            (Some((teb_mapping, data_mapping)), Some(teb_addr))
        }
        None => (None, None),
    };
    // Same reasoning as `set_resources`/`set_exports` above: nothing
    // bound through `Imports::bind_standard_rtlunwind` has a real TEB
    // address to give `RtlUnwind`'s own `fs:[0]` chain walk before now.
    if let Some(teb_addr) = teb {
        imports.set_teb(teb_addr);
    }

    // As `set_teb` above, but for `Imports::bind_standard_threads`'s
    // own `CreateThread` - see `ThreadImageContext`'s own doc for why
    // it needs this and not the full `image`/`mem` themselves.
    imports.set_thread_image_context(ThreadImageContext {
        tls: image.tls_directory()?,
        base,
        delta,
        mem_ptr: mem.as_mut_ptr() as usize,
        mem_len: mem.len(),
    });

    if let Some(teb_addr) = teb {
        run_tls_callbacks(&image, mem, base, delta, teb_addr, esp32)?;
    }

    // Lock each section down to its own real declared protection only
    // now: the section-data copy, import binding, and TLS setup above
    // all need every section writable (and, for .text, executable too,
    // since this loader has no separate write-then-finalize step)
    // regardless of what it will really need once the guest actually
    // runs.
    apply_section_protections(&image, base, mem.len(), opt.size_of_headers as usize)?;

    let eip = base as u32 + opt.address_of_entry_point;

    // Safety: `eip` is inside the image just mapped above, with execute
    // permission; every address from `esp32 - 20` through `esp32`
    // (exclusive) is inside the freshly mapped, writable guest stack.
    // When `teb` is `Some`, it is a fresh, valid mapping `build_tls_teb`
    // just built, and `fsgsbase_available()` was already confirmed
    // there before using it.
    //
    // A hardware fault, TLS-using image or not, is caught rather than
    // killing the host process — see `tequila_abi32::fault32`'s own
    // module doc for how the FS-based case is made safe for its
    // signal handler's own compiled Rust to run. On `teb` hosts (the
    // overwhelming common case), a caught fault still gets one real
    // chance at the guest's own `fs:[0]` SEH chain before this
    // surfaces it as `LoadError::GuestFault`.
    let result = match teb {
        Some(teb_addr) => unsafe { call32_with_fs32_catching_faults(eip, esp32, teb_addr) },
        None => unsafe { call32_catching_faults(eip, esp32) },
    };
    let outcome = match result {
        Ok(value) => Ok(value),
        // A different thread's own `ExitProcess`/unhandled exception
        // reached `terminate_other_threads` and stopped the main
        // thread too - not a real guest exception, so never worth
        // trying this thread's own SEH chain over. In practice this
        // main-thread path should never actually see one: nothing
        // currently calls `request_terminate` against the main
        // thread itself, only against every *other* one - but the
        // type still demands an answer regardless.
        Err(fault) if fault.kind == FaultKind32::Terminated => Err(LoadError::GuestFault(fault)),
        // A real, unhandled exception on the main thread - real
        // Windows's own default top-level filter would end the whole
        // process here, not just this thread, so every other created
        // thread is stopped too before this surfaces to this
        // function's own caller.
        Err(fault) => {
            let outcome = match teb {
                Some(teb_addr) => dispatch_seh(teb_addr, &fault),
                None => Err(LoadError::GuestFault(fault)),
            };
            if outcome.is_err() {
                terminate_other_threads(&imports.threads);
            }
            outcome
        }
    };

    // This loader frees every mapping here — `_image_mapping`/
    // `_stack_mapping`/`_tls_mappings` dropping at the end of this
    // function — rather than leaking it, so that a caller loading more
    // than one image in the same process (as every test in this crate
    // does) does not exhaust low, under-4-GiB address space, or
    // collide with the next image's own preferred-base hint, after
    // only a few loads. That is only safe, though, when nothing this
    // run started can still reference that memory once this function
    // returns — true for `_stack_mapping`/`_teb_mappings` regardless
    // (every thread `Imports::bind_standard_threads`'s own
    // `CreateThread` creates already gets its own, separate stack and
    // TEB, never the main thread's), but not for `_image_mapping`: a
    // created thread runs the *same* mapped image, possibly for a
    // long time after the main thread's own entry point has already
    // returned. On *every* exit path below (not just the success
    // one — an early `return` here would drop `_image_mapping` exactly
    // as eagerly), if this run ever created a thread at all, this
    // leaks the image mapping instead of freeing it: a real, bounded
    // cost (the OS reclaims it at process exit regardless), not a
    // genuine unbounded leak, and the only choice that does not risk a
    // real use-after-free for whatever that thread is still doing.
    if !imports
        .threads
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_empty()
    {
        std::mem::forget(_image_mapping);
    }

    outcome
}

/// Generous but finite, same discipline as [`MAX_TLS_CALLBACKS`]: a
/// real `fs:[0]` chain is at most a handful of frames deep, so this
/// many without reaching `SEH_END_OF_CHAIN` means a corrupt or cyclic
/// chain, not a real one.
const MAX_SEH_CHAIN_LENGTH: usize = 64;

/// Real Windows's own sentinel for "no more `EXCEPTION_REGISTRATION_
/// RECORD`s" — the head of the chain (`fs:[0]`) and every record's own
/// `Next` field hold this when there is nothing further to try.
const SEH_END_OF_CHAIN: u32 = 0xFFFF_FFFF;

/// How many times a resumed guest is allowed to fault again and get
/// re-dispatched here before this loader gives up — much smaller than
/// [`MAX_SEH_CHAIN_LENGTH`] on purpose: each resume attempt that
/// re-faults runs the signal handler again on top of the *same* OS
/// thread stack (no `sigaltstack` of its own), so a bound sized like
/// the chain-length one risks a real stack overflow rather than a
/// clean [`LoadError::GuestFault`] — found the hard way, in release
/// mode specifically (optimized frames apparently left just enough
/// headroom for debug builds not to show it).
const MAX_RESUME_ATTEMPTS: usize = 8;

/// `EXCEPTION_DISPOSITION` values a real cdecl SEH handler returns in
/// `EAX`. `ExceptionContinueSearch` walks on to the next record;
/// `ExceptionContinueExecution` resumes the guest via
/// [`tequila_abi32::resume32_with_fs32_catching_faults`], with
/// whatever the handler left in its real `CONTEXT*` (Eip included —
/// a handler that doesn't move it past the faulting instruction just
/// gets the same fault again, bounded by
/// [`MAX_RESUME_ATTEMPTS`]-many resume attempts before this gives up
/// as an ordinary [`LoadError::GuestFault`]). Any other value is not a
/// real `EXCEPTION_DISPOSITION` this loader's single-pass dispatch
/// (no nested-exception/collided-unwind second pass) can mean
/// anything by, so it is treated the same as an unhandled fault.
const EXCEPTION_CONTINUE_EXECUTION: u32 = 0;
const EXCEPTION_CONTINUE_SEARCH: u32 = 1;

/// Real Windows x86 `EXCEPTION_RECORD` size: `ExceptionCode`,
/// `ExceptionFlags`, `ExceptionRecord` (chained record pointer, always
/// null here — this loader never nests exceptions),
/// `ExceptionAddress`, `NumberParameters`, and
/// `ExceptionInformation[15]` — `4 + 4 + 4 + 4 + 4 + 15 * 4`.
const EXCEPTION_RECORD_SIZE: usize = 80;

/// Real Windows x86 NTSTATUS exception codes — the same values a real
/// `GetExceptionCode()` or filter expression compares against, not
/// placeholders this loader invented.
fn exception_code_for(kind: FaultKind32) -> u32 {
    match kind {
        FaultKind32::AccessViolation => 0xC000_0005,
        FaultKind32::DataMisaligned => 0xC000_0006,
        FaultKind32::IntegerDivideByZero => 0xC000_0094,
        FaultKind32::IntegerOverflow => 0xC000_0095,
        FaultKind32::IllegalInstruction => 0xC000_001D,
        FaultKind32::FloatException => 0xC000_008E,
        FaultKind32::Breakpoint => 0x8000_0003,
        FaultKind32::SingleStep => 0x8000_0004,
        // Every real call site above checks for this kind and skips
        // `dispatch_seh` (hence this function) entirely before it
        // ever reaches here - a different thread's own termination
        // request is not a real guest exception code to report at
        // all. `STATUS_UNSUCCESSFUL`, the closest real NTSTATUS has
        // to "not applicable," stands in only for this match's own
        // exhaustiveness.
        FaultKind32::Terminated => 0xC000_0001,
    }
}

/// Bounds [`Imports::bind_standard_rtlunwind`]'s own chain walk —
/// structurally the same reasoning as [`MAX_SEH_CHAIN_LENGTH`]'s own
/// doc, a separate constant since the two loops, while similar, are
/// not the same call and have no reason to share one.
const MAX_UNWIND_CHAIN_LENGTH: usize = 64;

/// Real Windows's own `EXCEPTION_RECORD.ExceptionFlags` bits
/// [`Imports::bind_standard_rtlunwind`] sets, not placeholders:
/// `EXCEPTION_UNWINDING` on every call a frame's handler gets during
/// the unwind pass, with `EXCEPTION_EXIT_UNWIND` also set only when
/// `TargetFrame` is [`SEH_END_OF_CHAIN`] (a real `NULL` "unwind to the
/// very end" call, not just a particular frame).
const EXCEPTION_UNWINDING: u32 = 0x2;
const EXCEPTION_EXIT_UNWIND: u32 = 0x4;

/// What [`Imports::bind_standard_rtlunwind`]'s own chain walk carries
/// from one frame handler's call to the next. There is no single,
/// waiting Rust stack frame to hold this in the way an ordinary
/// function's local variables would: each handler call happens through
/// a [`GateOutcome::Jump`]/[`Continuation`] detour that never truly
/// returns to Rust until the whole walk is finished, so this lives in
/// a `Mutex` shared between `RtlUnwind`'s own gate handler (which
/// builds one and makes the walk's first call) and the single shared
/// [`Continuation`] every later call in the same walk lands back
/// through.
struct UnwindState {
    /// Real Windows's own `TargetFrame` — the frame to stop *at*, never
    /// called itself; the walk finishes the moment this is reached,
    /// exactly as real `RtlUnwind` reaching `pEndFrame` does.
    target_frame: u32,
    /// Real Windows's own `ReturnValue` — becomes `EAX` once the walk
    /// finishes.
    return_value: u32,
    /// Where, and with what real guest `ESP`, to resume once the walk
    /// finishes — real `RtlUnwind`'s own call site, captured via
    /// [`tequila_abi32::current_frame`] the moment this walk began
    /// (nothing later can recover it: by the time any of this runs
    /// again, the handler call that could have read it has already
    /// returned).
    finish_eip: u32,
    finish_esp: u32,
    teb_addr: u32,
    /// This whole walk's one shared scratch `EXCEPTION_RECORD` (a
    /// `CONTEXT` is deliberately not built alongside it here, unlike
    /// [`dispatch_seh`]'s own scratch layout — an honest gap: nothing
    /// about a normal local unwind needs a frame's handler to inspect
    /// real register state, and every fixture this loader has for
    /// `RtlUnwind` confirms that, rather than assuming it) — built
    /// once, reused for every frame's own handler call.
    record_addr: u32,
    /// This walk's one reserved patch of free guest stack, below the
    /// real `ESP` `RtlUnwind` was itself called with — see
    /// [`Imports::bind_standard_rtlunwind`]'s own doc for why that
    /// space is free, and [`ARG_SLACK`] for how much of it this uses.
    /// Fixed for the whole walk: each frame's handler call reuses it
    /// in turn, never overlapping (handler calls are always strictly
    /// sequential here), the same discipline `dispatch_seh`'s own
    /// `call_esp` already relies on across its own chain's calls.
    call_esp: u32,
    /// The `EXCEPTION_REGISTRATION_RECORD` whose handler call is
    /// currently in flight, and that handler's own `Next` — needed
    /// only once that handler returns, to unlink `current_rec` from
    /// `fs:[0]` and move on to `current_next`.
    current_rec: u32,
    current_next: u32,
    /// How many frames this walk has visited so far — bounded by
    /// [`MAX_UNWIND_CHAIN_LENGTH`], the same real-world bug this
    /// guards against as [`MAX_SEH_CHAIN_LENGTH`] does.
    steps: usize,
}

/// Calls `state`'s own current chain head's handler, or finishes the
/// walk (with [`GateOutcome::Jump`], to `state.finish_eip`/
/// `finish_esp`, with `state.return_value` in `EAX`) if `state.target_frame`
/// has already been reached, the chain has run out
/// ([`SEH_END_OF_CHAIN`] — an honest gap: `target_frame` was never
/// actually found, so this finishes anyway rather than loop forever or
/// leave `fs:[0]` corrupted), or this walk has visited implausibly many
/// frames already ([`MAX_UNWIND_CHAIN_LENGTH`]). Shared by
/// [`Imports::bind_standard_rtlunwind`]'s own gate handler (the walk's
/// first call) and the [`Continuation`] every later call in the same
/// walk lands back through.
fn unwind_step(state: &mut UnwindState) -> GateOutcome {
    state.steps += 1;
    // Safety: `teb_addr` is this run's own real, valid TEB — the same
    // trust `dispatch_seh` already places in reading `fs:[0]` from it.
    let rec = unsafe { (state.teb_addr as *const u32).read() };
    if rec == state.target_frame || rec == SEH_END_OF_CHAIN || state.steps > MAX_UNWIND_CHAIN_LENGTH {
        return GateOutcome::Jump {
            eip: state.finish_eip,
            esp: state.finish_esp,
            eax: state.return_value,
        };
    }

    // Safety: `rec` is a real record from the guest's own chain, the
    // same trust `dispatch_seh` already places in it.
    let next = unsafe { (rec as *const u32).read() };
    let handler = unsafe { ((rec + 4) as *const u32).read() };
    state.current_rec = rec;
    state.current_next = next;

    // Safety: `call_esp`/`+ 16` is this walk's own reserved headroom,
    // computed once (see `bind_standard_rtlunwind`'s own doc) from the
    // real guest stack `RtlUnwind` was itself called with. Unlike
    // `dispatch_seh`'s own call through `call32_with_fs32_catching_
    // faults` (which pushes its own fake return address onto the
    // guest stack automatically, the same way any `call32` entry
    // does), a `GateOutcome::Jump` does no such thing — `call_esp`
    // itself already holds this walk's shared `Continuation`'s own
    // entry, planted once in `bind_standard_rtlunwind` and never
    // touched again, so this handler's own cdecl "return address"
    // slot is already correct by the time it runs. These are its 4
    // real cdecl arguments, written just above that, `DispatcherContext`
    // always `0` (this loader never nests exceptions, the same honest
    // gap `dispatch_seh`'s own dispatch already carries).
    unsafe {
        ((state.call_esp + 4) as *mut u32).write(state.record_addr);
        ((state.call_esp + 8) as *mut u32).write(rec);
        ((state.call_esp + 12) as *mut u32).write(0);
        ((state.call_esp + 16) as *mut u32).write(0);
    }

    GateOutcome::Jump {
        eip: handler,
        esp: state.call_esp,
        eax: 0,
    }
}

/// What [`Imports::bind_standard_raise_exception`]'s own walk carries
/// from one handler call to the next - the same reason [`UnwindState`]
/// exists, for a search pass with no `target_frame`/chain-unlinking of
/// its own (see [`raise_step`]'s own doc).
struct RaiseState {
    /// This call's own reserved patch of free guest stack - fixed for
    /// the whole walk, see [`Imports::bind_standard_raise_exception`]'s
    /// own doc for why it is safe to reuse across every handler call in
    /// turn.
    call_esp: u32,
    /// Real Windows's own `ExceptionCode` - becomes this excursion's
    /// own [`GateOutcome::Exit`] value if the chain ends unhandled.
    exception_code: u32,
    /// The next `EXCEPTION_REGISTRATION_RECORD` to call, or
    /// [`SEH_END_OF_CHAIN`] once the walk is finished.
    next_rec: u32,
    threads: Arc<Mutex<HashMap<u32, Arc<ThreadRecord>>>>,
}

/// Calls whichever record `state.next_rec` currently names, or finishes
/// the walk (end of chain) exactly as an unhandled exception really
/// would — every other thread stopped first, then [`GateOutcome::Exit`]
/// with the real exception code. Shared by
/// [`Imports::bind_standard_raise_exception`]'s own gate handler (the
/// walk's first call) and the [`Continuation`] every later call in the
/// same walk lands back through — the same structure
/// [`unwind_step`]/[`Imports::bind_standard_rtlunwind`] already
/// establish, but for a search pass with no `target_frame` and no
/// chain-unlinking of its own (a real search pass never modifies
/// `fs:[0]` — see this binding's own doc for why only
/// `EXCEPTION_CONTINUE_SEARCH` is ever actually observed here).
fn raise_step(state: &mut RaiseState) -> GateOutcome {
    if state.next_rec == SEH_END_OF_CHAIN {
        terminate_other_threads(&state.threads);
        return GateOutcome::Exit(state.exception_code);
    }
    let rec = state.next_rec;
    // Safety: `rec` is a real record from the guest's own chain, the
    // same trust `dispatch_seh`'s own loop already places in it.
    let next = unsafe { (rec as *const u32).read() };
    let handler = unsafe { ((rec + 4) as *const u32).read() };
    state.next_rec = next;

    // Safety: `call_esp + 8` is this walk's own reserved headroom,
    // written once per call with this record's own `EstablisherFrame`
    // - the real cdecl argument a handler call needs, the same
    // convention `dispatch_seh`'s own call already relies on.
    unsafe { ((state.call_esp + 8) as *mut u32).write(rec) };

    GateOutcome::Jump {
        eip: handler,
        esp: state.call_esp,
        eax: 0,
    }
}

/// Writes a real stdcall window-procedure call frame at `call_esp`
/// (`ARG_SLACK` below the guest's own current stack pointer, the same
/// convention every other nested-call binding in this file already
/// uses): `[call_esp]` is the real "return address" (a shared
/// [`Continuation`]'s own entry), then the four real arguments every
/// window procedure takes, `(hwnd, msg, wparam, lparam)`.
///
/// Safety: `call_esp` must be real headroom, at least 20 bytes, below
/// the guest's own current stack pointer.
unsafe fn write_wndproc_call(
    call_esp: u32,
    continuation_entry: u32,
    hwnd: u32,
    msg: u32,
    wparam: u32,
    lparam: u32,
) {
    (call_esp as *mut u32).write(continuation_entry);
    ((call_esp + 4) as *mut u32).write(hwnd);
    ((call_esp + 8) as *mut u32).write(msg);
    ((call_esp + 12) as *mut u32).write(wparam);
    ((call_esp + 16) as *mut u32).write(lparam);
}

/// Writes a real 32-bit `MSG` at `ptr` — `hwnd`, `message`, `wParam`,
/// `lParam`, `time`, `pt.x`, `pt.y`, 28 bytes total. Every field is
/// already 4 bytes wide in the 32-bit ABI (unlike 64-bit `MSG`, whose
/// 8-byte `wParam`/`lParam` need padding after `message` to stay
/// aligned), so this is a plain, gap-free struct.
///
/// Safety: `ptr` must be a real, writable guest address, at least 28
/// bytes long.
unsafe fn write_msg32(ptr: u32, hwnd: u32, message: u32, wparam: u32, lparam: u32, time: u32) {
    (ptr as *mut u32).write(hwnd);
    ((ptr + 4) as *mut u32).write(message);
    ((ptr + 8) as *mut u32).write(wparam);
    ((ptr + 12) as *mut u32).write(lparam);
    ((ptr + 16) as *mut u32).write(time);
    ((ptr + 20) as *mut u32).write(0); // pt.x: always (0, 0), no real cursor yet.
    ((ptr + 24) as *mut u32).write(0); // pt.y
}

const WM_NCCREATE: u32 = 0x0081;
const WM_CREATE: u32 = 0x0001;

/// Which real message [`Imports::bind_standard_windows`]'s own
/// `CreateWindowExW` has sent so far — `WM_NCCREATE` first, then
/// `WM_CREATE`, exactly as real Windows does, each a separate real
/// call into the new window's own procedure.
enum CreateWindowStage {
    NcCreate,
    Create,
}

/// One in-flight `CreateWindowExW` call's own state, kept on a real
/// stack (`Vec`, pushed before every `GateOutcome::Jump` into the new
/// window's procedure, popped only once that call's own sequence
/// terminates) rather than a single shared slot, unlike
/// [`RaiseState`]/[`UnwindState`]: a window procedure calling
/// `CreateWindowExW` again itself (a child window, say) is a realistic,
/// expected case for real Win32 code in a way recursing into
/// `RaiseException`/`RtlUnwind`/`EnumCalendarInfoW`'s own callback is
/// not, so this walk is deliberately reentrancy-safe where those
/// narrower, established precedents are not.
struct CreateWindowState {
    hwnd: u64,
    cs_addr: u32,
    call_esp: u32,
    continuation_entry: u32,
    finish_eip: u32,
    finish_esp: u32,
    stage: CreateWindowStage,
    windows: Arc<Mutex<WindowSystem>>,
}

/// Advances whichever `CreateWindowExW` call is innermost (the real
/// stack's own top) once its current stage's own real call returns -
/// see [`CreateWindowState`]'s own doc for why this is a stack, not a
/// single slot.
fn create_window_continue(stack: &Arc<Mutex<Vec<CreateWindowState>>>, reply: u32) -> GateOutcome {
    let mut stack = stack.lock().unwrap_or_else(|p| p.into_inner());
    let top = stack
        .last_mut()
        .expect("a Continuation only ever fires mid-walk, with its own state already pushed");
    match top.stage {
        CreateWindowStage::NcCreate => {
            if reply == 0 {
                // WM_NCCREATE refused this window: real Windows never
                // sends it WM_CREATE at all.
                let finished = stack.pop().expect("just matched on it above");
                finished
                    .windows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove_window(finished.hwnd);
                return GateOutcome::Jump {
                    eip: finished.finish_eip,
                    esp: finished.finish_esp,
                    eax: 0,
                };
            }
            top.stage = CreateWindowStage::Create;
            // WM_NCCREATE's own procedure may have replaced the
            // window's procedure (a real, if unusual, `SetWindowLongW`
            // use) - re-read it rather than reuse the one this call
            // started with.
            let proc = top
                .windows
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .window(top.hwnd)
                .map(|w| w.wndproc as u32)
                .unwrap_or(0);
            // Safety: `call_esp` is this call's own reserved headroom,
            // unchanged since `bind_standard_windows`'s own first Jump
            // into `WM_NCCREATE`.
            unsafe {
                write_wndproc_call(top.call_esp, top.continuation_entry, top.hwnd as u32, WM_CREATE, 0, top.cs_addr);
            }
            GateOutcome::Jump {
                eip: proc,
                esp: top.call_esp,
                eax: 0,
            }
        }
        CreateWindowStage::Create => {
            let finished = stack.pop().expect("just matched on it above");
            if reply as i32 == -1 {
                finished
                    .windows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove_window(finished.hwnd);
                return GateOutcome::Jump {
                    eip: finished.finish_eip,
                    esp: finished.finish_esp,
                    eax: 0,
                };
            }
            GateOutcome::Jump {
                eip: finished.finish_eip,
                esp: finished.finish_esp,
                eax: finished.hwnd as u32,
            }
        }
    }
}

/// One in-flight `DispatchMessageW`/`CallWindowProcW` call's own
/// "resume the real caller with whatever the window procedure
/// returned" state — a real stack, shared by both (their own
/// continuation behavior is identical: pop, then resume whoever is
/// now on top), for the same reentrancy reason [`CreateWindowState`]'s
/// own doc gives: a window procedure calling either of these itself
/// (`DefWindowProc`/subclassing chains are the ordinary way real
/// Win32 code does this) is the expected case, not a rare one, and an
/// arbitrary interleaving between the two is still resolved correctly
/// as long as whichever call is innermost is always the one this
/// stack's own top names.
struct RelayState {
    finish_eip: u32,
    finish_esp: u32,
}

fn relay_continue(stack: &Arc<Mutex<Vec<RelayState>>>, reply: u32) -> GateOutcome {
    let mut stack = stack.lock().unwrap_or_else(|p| p.into_inner());
    let finished = stack
        .pop()
        .expect("a Continuation only ever fires mid-walk, with its own state already pushed");
    GateOutcome::Jump {
        eip: finished.finish_eip,
        esp: finished.finish_esp,
        eax: reply,
    }
}

/// One in-flight `DestroyWindow` call's own state - a real stack, for
/// the same reentrancy reason [`CreateWindowState`]'s own doc gives (a
/// window procedure destroying another window, even its own child
/// windows, from inside its own `WM_DESTROY` handling is ordinary real
/// Win32 code).
struct DestroyState {
    hwnd: u64,
    finish_eip: u32,
    finish_esp: u32,
    windows: Arc<Mutex<WindowSystem>>,
}

/// `WM_DESTROY`'s own return value is ignored, as real Windows does;
/// once it comes back, the window is really removed and
/// `DestroyWindow`'s own real caller resumes with `TRUE`.
fn destroy_continue(stack: &Arc<Mutex<Vec<DestroyState>>>, _reply: u32) -> GateOutcome {
    let mut stack = stack.lock().unwrap_or_else(|p| p.into_inner());
    let finished = stack
        .pop()
        .expect("a Continuation only ever fires mid-walk, with its own state already pushed");
    finished
        .windows
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove_window(finished.hwnd);
    GateOutcome::Jump {
        eip: finished.finish_eip,
        esp: finished.finish_esp,
        eax: 1,
    }
}

/// Walks `teb_addr`'s own `fs:[0]` SEH chain — the guest's own
/// singly-linked `EXCEPTION_REGISTRATION_RECORD` list, `{ Next: u32,
/// Handler: u32 }` pairs, `Next == `[`SEH_END_OF_CHAIN`]` ending it,
/// exactly as a real `push handler; push fs:[0]; mov fs:[0], esp`
/// installs one — calling each handler in turn with a real
/// `EXCEPTION_RECORD`/`CONTEXT` built from `fault`, via the same cdecl
/// convention real Windows itself uses:
/// `handler(ExceptionRecord*, EstablisherFrame, ContextRecord*,
/// DispatcherContext)`, returning `EXCEPTION_DISPOSITION` in `EAX`.
///
/// A handler returning [`EXCEPTION_CONTINUE_SEARCH`] means "not mine" —
/// this walks on to the next record. The chain ending
/// ([`SEH_END_OF_CHAIN`]), or being implausibly long
/// ([`MAX_SEH_CHAIN_LENGTH`]), means no guest handler claimed the
/// fault at all: a real, guest-visible unhandled exception
/// ([`LoadError::GuestFault`]), not "nothing was ever asked" (what
/// every guest fault meant before this function existed).
/// [`EXCEPTION_CONTINUE_EXECUTION`] resumes the guest with the real,
/// possibly handler-modified `CONTEXT` read back from this same
/// scratch page — recursing back into this function if that resumed
/// run faults again, bounded the same way the chain walk itself is.
///
/// Real Windows runs this in two passes (a first to find a handler
/// that wants the exception, a second to unwind intervening frames'
/// own `__finally` blocks) through compiler-generated
/// `_except_handler3`/`4` runtime support interpreting a scope table;
/// this calls each handler directly, once, with no unwind pass at
/// all — correct for a single, unnested handler built by hand (as
/// every test fixture so far is), not yet a full implementation of
/// real SEH's own two-pass semantics.
fn dispatch_seh(teb_addr: u32, fault: &FaultFrame32) -> Result<u32, LoadError> {
    dispatch_seh_at_depth(teb_addr, fault, 0)
}

/// `depth` bounds how many times a resumed guest is allowed to fault
/// and get re-dispatched here (a handler that returns
/// `ExceptionContinueExecution` without actually fixing anything just
/// gets the same fault again) — a much smaller budget than the
/// chain walk itself, see [`MAX_RESUME_ATTEMPTS`]'s own doc for why.
fn dispatch_seh_at_depth(
    teb_addr: u32,
    fault: &FaultFrame32,
    depth: usize,
) -> Result<u32, LoadError> {
    if depth >= MAX_RESUME_ATTEMPTS {
        return Err(LoadError::GuestFault(*fault));
    }
    let scratch_len = EXCEPTION_RECORD_SIZE.next_multiple_of(PAGE_SIZE);
    let scratch_base = mmap32bit_at(0, scratch_len, PROT_READ | PROT_WRITE);
    let _scratch_mapping = Mapping32::new(scratch_base, scratch_len);
    // Safety: `scratch_base` is a fresh mapping at least `scratch_len`
    // bytes long, just allocated above with read/write permission,
    // and `EXCEPTION_RECORD_SIZE` fits within one page alongside the
    // `CONTEXT` written right after it.
    let scratch = unsafe { std::slice::from_raw_parts_mut(scratch_base as *mut u8, scratch_len) };

    let record_addr = scratch_base as u32;
    let context_addr = record_addr + EXCEPTION_RECORD_SIZE as u32;

    // EXCEPTION_RECORD.
    let is_access_violation = matches!(
        fault.kind,
        FaultKind32::AccessViolation | FaultKind32::DataMisaligned
    );
    scratch[0..4].copy_from_slice(&exception_code_for(fault.kind).to_le_bytes());
    scratch[4..8].copy_from_slice(&0u32.to_le_bytes()); // ExceptionFlags: continuable
    scratch[8..12].copy_from_slice(&0u32.to_le_bytes()); // ExceptionRecord: not chained
    scratch[12..16].copy_from_slice(&fault.eip.to_le_bytes()); // ExceptionAddress
    scratch[16..20].copy_from_slice(&(if is_access_violation { 2u32 } else { 0 }).to_le_bytes());
    // ExceptionInformation[0] (access type — this loader does not yet
    // distinguish read from write, a real, honest gap — always `0`)
    // and [1] (the faulting address), only meaningful for an access
    // violation; the rest of the 15-entry array stays zero either way.
    if is_access_violation {
        scratch[20..24].copy_from_slice(&0u32.to_le_bytes());
        scratch[24..28].copy_from_slice(&fault.address.to_le_bytes());
    }

    // CONTEXT, i386 subset: CONTEXT_CONTROL | CONTEXT_INTEGER |
    // CONTEXT_SEGMENTS (`0x10000 | 0x1 | 0x2 | 0x4`) — the
    // floating-point and debug-register portions this loader does not
    // track stay zero, with `ContextFlags` not claiming them, the same
    // honest-gap discipline as the TEB itself.
    let ctx = EXCEPTION_RECORD_SIZE;
    scratch[ctx..ctx + 4].copy_from_slice(&0x0001_0007u32.to_le_bytes());
    // SegGs/SegFs: left zero — this loader does not track a guest's
    // own GS, and the real selector `fs` held during the fault isn't
    // captured in `FaultFrame32`, the same kind of honest gap as the
    // segment registers `tequila_abi32::fault32` itself doesn't read.
    scratch[ctx + 148..ctx + 152].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes()); // SegEs
    scratch[ctx + 152..ctx + 156].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes()); // SegDs
    scratch[ctx + 156..ctx + 160].copy_from_slice(&fault.edi.to_le_bytes());
    scratch[ctx + 160..ctx + 164].copy_from_slice(&fault.esi.to_le_bytes());
    scratch[ctx + 164..ctx + 168].copy_from_slice(&fault.ebx.to_le_bytes());
    scratch[ctx + 168..ctx + 172].copy_from_slice(&fault.edx.to_le_bytes());
    scratch[ctx + 172..ctx + 176].copy_from_slice(&fault.ecx.to_le_bytes());
    scratch[ctx + 176..ctx + 180].copy_from_slice(&fault.eax.to_le_bytes());
    scratch[ctx + 180..ctx + 184].copy_from_slice(&fault.ebp.to_le_bytes());
    scratch[ctx + 184..ctx + 188].copy_from_slice(&fault.eip.to_le_bytes());
    scratch[ctx + 188..ctx + 192].copy_from_slice(&u32::from(USER_CS32).to_le_bytes());
    scratch[ctx + 192..ctx + 196].copy_from_slice(&fault.eflags.to_le_bytes());
    scratch[ctx + 196..ctx + 200].copy_from_slice(&fault.esp.to_le_bytes());
    scratch[ctx + 200..ctx + 204].copy_from_slice(&u32::from(USER_DS_FLAT).to_le_bytes()); // SegSs

    // Real hardware exception delivery, and `run_tls_callbacks`'s own
    // argument writes, both use space on the *current* stack rather
    // than a separately allocated one — but `run_tls_callbacks` runs
    // before the guest's own code does anything with the stack at
    // all, so `stack_top - ARG_SLACK` is free there. Here the guest's
    // own `fs:[0]` chain already lives just below `stack_top` (every
    // record was `push`ed onto the guest's real stack by the guest
    // itself, exactly as real SEH-frame installation always does) —
    // sitting this call's own arguments `ARG_SLACK` below `stack_top`
    // instead would silently overwrite that chain the moment it is
    // shallow (a real bug this loader's own test for `dispatch_seh`
    // caught: a corrupted `Next`/`Handler` pair, read back as handler
    // addresses that were never real code). `fault.esp` — the guest's
    // real stack pointer at the moment it faulted — is always at or
    // below everything it has pushed so far, so space below *that* is
    // always free, the same real convention hardware interrupt
    // delivery itself relies on.
    let call_esp = fault.esp - ARG_SLACK;

    // Safety: `teb_addr` is a fresh, valid TEB this function's own
    // caller already confirmed; `ExceptionList` is `fs:[0]`, offset 0.
    let mut rec = unsafe { (teb_addr as *const u32).read() };

    for _ in 0..MAX_SEH_CHAIN_LENGTH {
        if rec == SEH_END_OF_CHAIN {
            return Err(LoadError::GuestFault(*fault));
        }
        // Safety: `rec` is either the TEB's own `ExceptionList` (just
        // read above) or the previous record's own `Next` field (read
        // below) — a real guest's own chain, inside memory mapped for
        // this process; a corrupt chain is only as bad as the guest's
        // own bug, not a soundness issue for this loader.
        let next = unsafe { (rec as *const u32).read() };
        let handler = unsafe { ((rec + 4) as *const u32).read() };

        // Safety: `call_esp`/`call_esp + 12` is real headroom below
        // `fault.esp`, as computed and explained just above; these
        // are this handler's 4 real cdecl arguments, written directly
        // above it.
        unsafe {
            (call_esp as *mut u32).write(record_addr);
            ((call_esp + 4) as *mut u32).write(rec);
            ((call_esp + 8) as *mut u32).write(context_addr);
            ((call_esp + 12) as *mut u32).write(0);
        }
        // Safety: `handler` is a real address from the guest's own
        // chain; `teb_addr` is the same, already-valid TEB; `call_esp`
        // just had this handler's own arguments written above it, the
        // same shape as a real `call` to it.
        let disposition =
            unsafe { call32_with_fs32_catching_faults(handler, call_esp, teb_addr) }
                .map_err(LoadError::GuestFault)?;

        if disposition == EXCEPTION_CONTINUE_SEARCH {
            rec = next;
            continue;
        }
        if disposition == EXCEPTION_CONTINUE_EXECUTION {
            // Read the CONTEXT back out of guest memory rather than
            // reusing `fault`'s own fields: the handler just ran with
            // a real pointer to this exact structure, and is free to
            // have changed any of it (Eip most of all — that's the
            // entire point of asking to resume at all).
            let field = |offset: usize| -> u32 {
                u32::from_le_bytes(scratch[ctx + offset..ctx + offset + 4].try_into().unwrap())
            };
            let context = GuestContext32 {
                eax: field(176),
                ebx: field(164),
                ecx: field(172),
                edx: field(168),
                esi: field(160),
                edi: field(156),
                ebp: field(180),
                eip: field(184),
                esp: field(196),
                eflags: field(192),
            };
            return match unsafe { resume32_with_fs32_catching_faults(&context, teb_addr) } {
                Ok(value) => Ok(value),
                Err(new_fault) => dispatch_seh_at_depth(teb_addr, &new_fault, depth + 1),
            };
        }
        return Err(LoadError::GuestFault(*fault));
    }

    Err(LoadError::GuestFault(*fault))
}

/// Builds this loader's own honest-subset TEB for *every* image — real
/// Windows gives every thread one unconditionally, and real guest SEH
/// (walking `fs:[0]`, see [`dispatch_seh`]) only means anything when
/// `fs:[0]` always points somewhere real — and, only if `image`
/// declares a TLS directory, the per-image TLS data block and the
/// one-entry "TLS pointer array" real Windows's own
/// `fs:[0x2C]`-based indirection uses, via `fs:[0x2C]` ->
/// one-entry array -> `array[_tls_index]` (`_tls_index` is always `0`
/// here: this loader only ever runs one module) -> the module's own
/// TLS data block. Proven against a real linker-produced TLS
/// directory, not a synthetic one — see `tests/pe32/entry_tls32.s`'s
/// own comment for why that fixture is hand-assembled rather than
/// compiled.
///
/// Returns `None` only when `image` has *no* TLS directory and this
/// host cannot provide a real `FS` segment at all
/// (`!fsgsbase_available()`) — [`load_and_run_with_imports`] falls
/// back to plain, TEB-less, SEH-less [`tequila_abi32::call32`] in that
/// one case rather than refusing to load, since nothing an image with
/// no TLS directory does *requires* `FS` to be anything in particular.
/// Returns [`LoadError::TlsRequiresFsgsbase`] instead, rather than
/// silently falling back, for an image that *does* declare a TLS
/// directory on such a host: that image's own code really does need a
/// real `FS`, and running it without one would be silently wrong, not
/// merely limited.
///
/// What this builds is a genuinely honest *subset* of a real TEB, not
/// a full one: `ExceptionList` (the head of the guest's own SEH chain
/// — `0xFFFFFFFF` until the guest installs a frame of its own, same
/// real sentinel real Windows uses for "no handler"),
/// `StackBase`/`StackLimit` (the real bounds of the guest stack
/// `load_and_run_with_imports` itself allocated), `Self`, and (only
/// when `image` has a TLS directory) `ThreadLocalStoragePointer` are
/// filled in because they are cheap and correct to fill in; most other
/// real TEB fields (the PEB pointer, `LastErrorValue` — note this is a
/// *different* storage from `Imports::bind_standard_last_error`'s
/// `GetLastError`/`SetLastError`, so compiled code that reads
/// `fs:[0x34]` directly rather than calling the API would not see the
/// same value — fiber data, and more) are simply left zero, the same
/// honest-gap discipline as everywhere else in this loader.
fn build_teb(
    image: &PeImage32,
    mem: &mut [u8],
    base: usize,
    delta: i64,
    stack_base: usize,
    stack_top: u32,
) -> Result<Option<(Mapping32, Option<Mapping32>, u32)>, LoadError> {
    build_teb_with_tls(image.tls_directory()?, mem, base, delta, stack_base, stack_top)
}

/// [`build_teb`]'s own body, minus the `image.tls_directory()` call -
/// split out so [`Imports::bind_standard_threads`]'s own `CreateThread`
/// can build a second (third, ...) thread's TEB/TLS block against the
/// *same* already-parsed [`TlsDirectory32`] without needing the whole
/// [`PeImage32`] (whose own borrowed lifetime ties it to the original
/// file bytes, long gone by the time a guest calls `CreateThread`) —
/// only the already-extracted, `Copy` [`TlsDirectory32`] plus the
/// still-live mapped image memory every thread shares.
fn build_teb_with_tls(
    tls: Option<TlsDirectory32>,
    mem: &mut [u8],
    base: usize,
    delta: i64,
    stack_base: usize,
    stack_top: u32,
) -> Result<Option<(Mapping32, Option<Mapping32>, u32)>, LoadError> {
    const TEB_EXCEPTION_LIST_OFFSET: usize = 0x00;
    const TEB_STACK_BASE_OFFSET: usize = 0x04;
    const TEB_STACK_LIMIT_OFFSET: usize = 0x08;
    const TEB_SELF_OFFSET: usize = 0x18;
    const TEB_TLS_POINTER_OFFSET: usize = 0x2C;
    // One page is ample for the TEB (only touched up to 0x2C above) and
    // the one-entry TLS pointer array, which this puts well clear of
    // every TEB field this loader fills in.
    const TEB_PAGE_SIZE: usize = PAGE_SIZE;
    const TLS_ARRAY_OFFSET: usize = 0x100;

    if !fsgsbase_available() {
        return match tls {
            Some(_) => Err(LoadError::TlsRequiresFsgsbase),
            None => Ok(None),
        };
    }

    // `tls`'s own fields are virtual addresses relative to the image's
    // *preferred* base (they come straight from the original file
    // bytes, not from the relocated `mem`), exactly like
    // `opt.address_of_entry_point` elsewhere in this loader — `+ delta`
    // is the same adjustment `eip`'s own computation makes.
    let effective = |va: u32| -> u32 { (va as i64 + delta) as u32 };

    let teb_base = mmap32bit_at(0, TEB_PAGE_SIZE, PROT_READ | PROT_WRITE);
    let teb_mapping = Mapping32::new(teb_base, TEB_PAGE_SIZE);
    // Safety: `teb_base` is a fresh mapping at least `TEB_PAGE_SIZE`
    // bytes long, just allocated above with read/write permission.
    let teb_mem = unsafe { std::slice::from_raw_parts_mut(teb_base as *mut u8, TEB_PAGE_SIZE) };

    let data_mapping = if let Some(tls) = tls {
        let start = effective(tls.start_address_of_raw_data);
        let end = effective(tls.end_address_of_raw_data);
        if end < start {
            return Err(LoadError::Malformed(
                "TLS EndAddressOfRawData precedes StartAddressOfRawData",
            ));
        }
        let raw_len = (end - start) as usize;
        let total_len = raw_len
            .checked_add(tls.size_of_zero_fill as usize)
            .ok_or(LoadError::Malformed("TLS data size overflows"))?;

        let start_rva = (start as usize)
            .checked_sub(base)
            .ok_or(LoadError::Malformed("TLS raw data starts outside the image"))?;
        let template = mem
            .get(start_rva..start_rva + raw_len)
            .ok_or(LoadError::Malformed("TLS raw data range outside the image"))?
            .to_vec();

        let data_len = total_len.max(1).next_multiple_of(PAGE_SIZE);
        let data_base = mmap32bit_at(0, data_len, PROT_READ | PROT_WRITE);
        let data_mapping = Mapping32::new(data_base, data_len);
        // Safety: `data_base` is a fresh mapping at least `data_len`
        // bytes long, just allocated above with read/write permission.
        let data_mem = unsafe { std::slice::from_raw_parts_mut(data_base as *mut u8, data_len) };
        data_mem[..raw_len].copy_from_slice(&template);
        // The zero-fill tail (`total_len - raw_len` bytes) is already
        // zero: a fresh anonymous mapping always reads as zero.

        // Writes this module's own (always `0`) TLS index into the
        // image's own `_tls_index` memory, exactly where compiled
        // guest code reads it from.
        let index_addr = effective(tls.address_of_index);
        let index_rva = (index_addr as usize)
            .checked_sub(base)
            .ok_or(LoadError::Malformed("TLS AddressOfIndex outside the image"))?;
        mem.get_mut(index_rva..index_rva + 4)
            .ok_or(LoadError::Malformed("TLS AddressOfIndex outside the image"))?
            .copy_from_slice(&0u32.to_le_bytes());

        let array_addr = teb_base as u32 + TLS_ARRAY_OFFSET as u32;
        teb_mem[TLS_ARRAY_OFFSET..TLS_ARRAY_OFFSET + 4]
            .copy_from_slice(&(data_base as u32).to_le_bytes());
        teb_mem[TEB_TLS_POINTER_OFFSET..TEB_TLS_POINTER_OFFSET + 4]
            .copy_from_slice(&array_addr.to_le_bytes());

        Some(data_mapping)
    } else {
        None
    };

    teb_mem[TEB_EXCEPTION_LIST_OFFSET..TEB_EXCEPTION_LIST_OFFSET + 4]
        .copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    teb_mem[TEB_STACK_BASE_OFFSET..TEB_STACK_BASE_OFFSET + 4].copy_from_slice(&stack_top.to_le_bytes());
    teb_mem[TEB_STACK_LIMIT_OFFSET..TEB_STACK_LIMIT_OFFSET + 4]
        .copy_from_slice(&(stack_base as u32).to_le_bytes());
    teb_mem[TEB_SELF_OFFSET..TEB_SELF_OFFSET + 4].copy_from_slice(&(teb_base as u32).to_le_bytes());

    Ok(Some((teb_mapping, data_mapping, teb_base as u32)))
}

/// Generous but finite: a real image has at most a handful of TLS
/// callbacks, so this many unterminated entries means a corrupt or
/// hostile `AddressOfCallBacks` array, not a real one — the same
/// "a bogus count can't force unbounded work" discipline
/// `tequila-pe`'s own data-directory parsing already applies.
const MAX_TLS_CALLBACKS: usize = 64;

/// Invokes every callback in `image`'s TLS callback array (read from
/// `mem`, i.e. *after* relocation — unlike [`build_teb`]'s own
/// `tls.start_address_of_raw_data`-style fields, which come from the
/// original, unrelocated file bytes, the array's own entries are
/// ordinary absolute pointers the real linker already emitted base
/// relocations for, the same as any other absolute address reference,
/// so by the time they are read here they already hold the correct,
/// relocated addresses — no further adjustment needed), in file order,
/// each with the real stdcall calling convention real Windows uses for
/// them: `callback(DllHandle, Reason, Reserved)`, `DllHandle` the
/// image's own base, `Reason` always `DLL_PROCESS_ATTACH` (`1`) —
/// called only once, for the main thread, right here — and `Reserved`
/// always `0`. Does nothing at all if `AddressOfCallBacks` is `0`, the
/// overwhelmingly common case (no callbacks declared).
///
/// [`Imports::bind_standard_threads`]'s own `CreateThread` calls
/// [`run_tls_callbacks_with_tls`] (this function's own thin wrapper,
/// mirroring [`build_teb`]/[`build_teb_with_tls`]'s split for the
/// same reason — a created thread has only a [`TlsDirectory32`], not
/// the [`PeImage32`] it came from) with `Reason = DLL_THREAD_ATTACH`
/// (`2`) for every thread it creates, matching real Windows's own
/// documented per-thread notification.
///
/// Called with `teb_addr` already built and `stack_top` already
/// allocated: a callback gets the *same* `FS`/TEB and the *same* guest
/// stack region `entry()` itself will use right after — reusing it is
/// exactly as correct as a real call stack reusing the same memory for
/// sequential, non-overlapping calls, and avoids a second guest-stack
/// allocation for something that only ever runs before `entry()`,
/// never concurrently with it.
///
/// `stack_top` itself (`entry()`'s own `esp32`) is the stack mapping's
/// exclusive upper bound, one byte past its last real, mapped byte —
/// fine for `entry()`, which takes no stack arguments and never reads
/// or writes at or above it, but a stdcall callback's three arguments
/// belong *above* its own return-address slot, i.e. at `esp32` and
/// up — addresses that, for `entry()`'s own `esp32`, are not mapped at
/// all. So the callback call below runs at `stack_top - ARG_SLACK`
/// instead, real headroom (`DEFAULT_STACK_SIZE` is 64 KiB; 16 bytes is
/// nothing next to that) below the true top, confirmed the hard way:
/// an earlier version called straight at `stack_top` and wrote the
/// first argument one byte past the mapping's own end, a real SIGSEGV
/// caught by actually running this, not spotted by inspection.
const ARG_SLACK: u32 = 16;

fn run_tls_callbacks(
    image: &PeImage32,
    mem: &[u8],
    base: usize,
    delta: i64,
    teb_addr: u32,
    stack_top: u32,
) -> Result<(), LoadError> {
    const DLL_PROCESS_ATTACH: u32 = 1;
    // `build_teb` now builds a TEB for every image, TLS directory or
    // not — nothing to do here for one that has none.
    run_tls_callbacks_with_tls(image.tls_directory()?, mem, base, delta, teb_addr, stack_top, DLL_PROCESS_ATTACH)
}

/// As [`run_tls_callbacks`], but against an already-parsed
/// [`TlsDirectory32`] rather than a [`PeImage32`] — see
/// [`ThreadImageContext`]'s own doc for why `Imports::
/// bind_standard_threads`'s own `CreateThread` has only the former.
/// `reason` is the real stdcall `Reason` argument every callback
/// receives — `DLL_PROCESS_ATTACH` (`1`) for the main thread
/// ([`run_tls_callbacks`]'s own caller), `DLL_THREAD_ATTACH` (`2`) for
/// every thread `CreateThread` spawns.
fn run_tls_callbacks_with_tls(
    tls: Option<TlsDirectory32>,
    mem: &[u8],
    base: usize,
    delta: i64,
    teb_addr: u32,
    stack_top: u32,
    reason: u32,
) -> Result<(), LoadError> {
    let call_esp = stack_top - ARG_SLACK;

    let Some(tls) = tls else {
        return Ok(());
    };
    if tls.address_of_callbacks == 0 {
        return Ok(());
    }

    let effective = |va: u32| -> u32 { (va as i64 + delta) as u32 };
    let array_rva = (effective(tls.address_of_callbacks) as usize)
        .checked_sub(base)
        .ok_or(LoadError::Malformed(
            "TLS AddressOfCallBacks outside the image",
        ))?;

    for i in 0..MAX_TLS_CALLBACKS {
        let at = array_rva + i * 4;
        let bytes: [u8; 4] = mem
            .get(at..at + 4)
            .ok_or(LoadError::Malformed("TLS callback array outside the image"))?
            .try_into()
            .unwrap();
        let callback = u32::from_le_bytes(bytes);
        if callback == 0 {
            return Ok(());
        }

        // Safety: `call_esp` (`stack_top - ARG_SLACK`) is real
        // headroom below the top of a fresh, writable guest stack
        // `load_and_run_with_imports` allocated (`DEFAULT_STACK_SIZE`
        // is 64 KiB, `ARG_SLACK` just 16), the same stack `entry()`
        // itself will use right after.
        unsafe {
            (call_esp as usize as *mut u32).write(base as u32);
            ((call_esp as usize + 4) as *mut u32).write(reason);
            ((call_esp as usize + 8) as *mut u32).write(0);
        }
        // Safety: `callback` is a real address from the image's own
        // TLS callback array, inside the executable image just
        // mapped; `teb_addr` is a fresh, valid TEB, built only after
        // `fsgsbase_available()` was already confirmed; the 3 stdcall
        // arguments this callback expects were just written directly
        // above `call_esp`.
        unsafe {
            call32_with_fs32_catching_faults(callback, call_esp, teb_addr)
        }
        .map_err(LoadError::GuestFault)?;
    }
    Err(LoadError::Malformed(
        "TLS callback array has no null terminator within a reasonable bound",
    ))
}

/// PE32's legacy, absolute-address relocation kinds, applied directly
/// against the mapped image bytes (`mem`) rather than through
/// `tequila-loader`'s `HostMemory`-generic `apply_relocations`, since
/// this loader has no `MappedRegion` to hand it — a raw slice is enough
/// for what a relocation site actually needs.
/// Resolves every import `image` declares against `table`
/// ([`Imports::table`] itself - taken directly, not the whole
/// [`Imports`], so [`load_library_image`] can call this for a second,
/// dynamically loaded image with nothing more than the one piece it
/// actually needs), writing each one's real entry point — a fresh
/// [`Gate`] per function — into its IAT slot in `mem`. An import
/// `table` has no handler for, named or (since this loader does not
/// yet support binding by ordinal) ordinal-only, is
/// [`LoadError::UnresolvedImport`].
///
/// The `Gate`s created here are never dropped by this loader (their
/// stub page and dispatch closure, like any `Gate`'s, live for the rest
/// of the process — see its own doc on why): once its guest-visible
/// entry address is written into the IAT slot the image's own code will
/// call through, there is nothing further for this function to hold on
/// to.
fn bind_imports(
    image: &PeImage32,
    mem: &mut [u8],
    table: &ImportTable,
) -> Result<(), LoadError> {
    for module in image.imports()? {
        for function in &module.functions {
            let name = function.name.as_deref().ok_or_else(|| LoadError::UnresolvedImport {
                module: module.name.clone(),
                function: match function.ordinal {
                    Some(ord) => format!("#{ord}"),
                    None => "<unnamed>".to_string(),
                },
            })?;
            let key = (module.name.to_ascii_lowercase(), name.to_ascii_lowercase());
            let (arity, handler) = table
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&key)
                .cloned()
                .ok_or_else(|| LoadError::UnresolvedImport {
                    module: module.name.clone(),
                    function: name.to_string(),
                })?;

            let gate = Gate::new(arity, Box::new(move |args: &[u32]| handler(args)));
            let entry = gate.entry();

            let rva = function.iat_rva as usize;
            let slot = mem
                .get_mut(rva..rva + 4)
                .ok_or(LoadError::Malformed("import address table slot out of range"))?;
            slot.copy_from_slice(&entry.to_le_bytes());
        }
    }
    Ok(())
}

/// `IMAGE_SCN_MEM_EXECUTE`/`_READ`/`_WRITE`: the three section
/// characteristics bits that matter for memory protection (the many
/// others — alignment, `CODE`/`INITIALIZED_DATA` and so on — describe
/// the section's *content*, not what the loader should let the CPU do
/// to its mapped bytes).
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

/// The real protection a section's `characteristics` declares, as
/// `tequila_abi32`'s `PROT_*` bits. A section declaring none of
/// `READ`/`WRITE`/`EXECUTE` at all (malformed, or just unusual) falls
/// back to read-only rather than mapping something the guest's own
/// code could never legitimately reach at all.
fn protection_for(characteristics: u32) -> i32 {
    let mut prot = 0;
    if characteristics & IMAGE_SCN_MEM_READ != 0 {
        prot |= PROT_READ;
    }
    if characteristics & IMAGE_SCN_MEM_WRITE != 0 {
        prot |= PROT_WRITE;
    }
    if characteristics & IMAGE_SCN_MEM_EXECUTE != 0 {
        prot |= PROT_EXEC;
    }
    if prot == 0 {
        PROT_READ
    } else {
        prot
    }
}

/// Locks every part of a loaded image down to its own real protection,
/// rounded out to whole pages (`mprotect` grants no finer control):
/// `size_of_headers` bytes at the start as read-only, matching real
/// Windows (the header is data a loader or debugger might read, never
/// code the guest should run or data it should modify); each of
/// `image`'s sections to its own declared `characteristics`; and any
/// gap between the furthest a section reaches and `mem_len` — padding
/// `SizeOfImage` declares but no section actually claims — as
/// read-only too, since guest code has no legitimate reason to run
/// from or write into space nothing describes.
///
/// Order matters for correctness here, not just tidiness: the header
/// is locked down *first*, so a section whose own first page happens
/// to overlap the header's last one (unusual, but not disallowed by
/// the format) still ends up with its own correct protection, applied
/// after and so taking precedence; the trailing gap is computed from
/// every section's own rounded-up extent, so its own range can never
/// claim a page any section's own protection call already covered.
///
/// Within the sections themselves: correct as long as
/// `SectionAlignment` is at least a page, true of every real-world PE
/// this loader has seen and required by the format's own spec in
/// practice, if not quite in the letter of it. Two sections sharing a
/// page because `SectionAlignment` is *not* page-sized (format-legal,
/// just unusual) would get whichever one happened to be protected
/// last for that shared page — a known, accepted imprecision, not
/// silently wrong in the way running with no protection at all would
/// be.
fn apply_section_protections(
    image: &PeImage32,
    base: usize,
    mem_len: usize,
    size_of_headers: usize,
) -> Result<(), LoadError> {
    let header_end = size_of_headers.min(mem_len).next_multiple_of(PAGE_SIZE);
    if header_end > 0 && !mprotect32(base, header_end, PROT_READ) {
        return Err(LoadError::Malformed(
            "failed to set the header region's memory protection",
        ));
    }

    let mut claimed_end = 0usize;
    for section in &image.sections.0 {
        let offset = section.virtual_address as usize;
        let virtual_size = if section.virtual_size != 0 {
            section.virtual_size
        } else {
            section.size_of_raw_data
        } as usize;
        let end = offset
            .checked_add(virtual_size)
            .ok_or(LoadError::Malformed("section extent overflows"))?;
        if end > mem_len {
            return Err(LoadError::Malformed("section extends past SizeOfImage"));
        }
        if virtual_size == 0 {
            continue; // nothing to protect; mprotect of a zero-length range is pointless.
        }

        let page_start = (base + offset) & !(PAGE_SIZE - 1);
        let page_end = (base + end).next_multiple_of(PAGE_SIZE);
        let prot = protection_for(section.characteristics);
        if !mprotect32(page_start, page_end - page_start, prot) {
            return Err(LoadError::Malformed("failed to set a section's memory protection"));
        }
        claimed_end = claimed_end.max(end.next_multiple_of(PAGE_SIZE));
    }

    if mem_len > claimed_end && !mprotect32(base + claimed_end, mem_len - claimed_end, PROT_READ) {
        return Err(LoadError::Malformed(
            "failed to set the trailing gap's memory protection",
        ));
    }
    Ok(())
}

fn apply_relocation(mem: &mut [u8], reloc: &Relocation, delta: i64) -> Result<(), LoadError> {
    let rva = reloc.rva as usize;
    let bad_rva = || LoadError::Malformed("relocation RVA outside the mapped image");
    match reloc.kind {
        RelocationType::HighLow => {
            let at: [u8; 4] = mem.get(rva..rva + 4).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u32::from_le_bytes(at);
            mem[rva..rva + 4]
                .copy_from_slice(&value.wrapping_add(delta as i32 as u32).to_le_bytes());
        }
        RelocationType::High => {
            let at: [u8; 2] = mem.get(rva..rva + 2).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u16::from_le_bytes(at);
            let high = ((delta as i32 as u32) >> 16) as u16;
            mem[rva..rva + 2].copy_from_slice(&value.wrapping_add(high).to_le_bytes());
        }
        RelocationType::Low => {
            let at: [u8; 2] = mem.get(rva..rva + 2).ok_or_else(bad_rva)?.try_into().unwrap();
            let value = u16::from_le_bytes(at);
            let low = (delta as i32 as u32 & 0xffff) as u16;
            mem[rva..rva + 2].copy_from_slice(&value.wrapping_add(low).to_le_bytes());
        }
        RelocationType::Dir64 => {
            return Err(LoadError::Malformed(
                "PE32 image carries a PE32+-only Dir64 relocation",
            ));
        }
        RelocationType::Absolute => {}
        RelocationType::Unknown(_) => {
            return Err(LoadError::Malformed("unsupported base relocation type"));
        }
    }
    Ok(())
}

/// As [`load_and_run_with_imports`], but stopping right after sections
/// are locked down to their real protections, instead of running the
/// entry point and freeing the mapping, and handing the parsed
/// [`PeImage32`] back too (its own exports, in particular - neither
/// the main EXE path nor this function's own original, test-only
/// purpose ever needed that, but
/// [`Imports::bind_standard_dynamic_loading`]'s own `LoadLibraryA`/`W`
/// do). Shared by that real production path and by this module's own
/// `sections_and_the_header_are_locked_down_to_their_real_protection`
/// test, which mirrors `load_and_run_with_imports`'s own steps up to
/// this same point rather than sharing code with *that* function, so
/// it can never accidentally pass because the main EXE path happens
/// to skip the very thing it is testing.
///
/// Deliberately does not run a real `DllMain` - doing so from inside
/// this same call's own, already-active `LoadLibraryA`/`W` excursion
/// would mean a *second*, nested `call32_with_fs32_catching_faults` on
/// the very same real host thread, which `tequila_abi32::fault32`'s
/// own `FsExcursionState` cannot support (one single slot per thread,
/// not a stack - a nested excursion's own teardown would mark the
/// *outer* one inactive too, the same hazard `Imports::
/// bind_standard_rtlunwind`'s own `RtlUnwind` binding already avoids,
/// by using `GateOutcome::Jump`/`Continuation` instead of a fresh
/// excursion call). A real `DllMain` invocation would need that same
/// `Jump`/`Continuation` machinery; this is a real, named, deliberate
/// gap, not an oversight - most loaded libraries this loader can ever
/// usefully run are looked up via `GetProcAddress` and called
/// directly, which needs no `DllMain` at all.
fn load_library_image<'a>(
    data: &'a [u8],
    table: &ImportTable,
) -> Result<(PeImage32<'a>, usize, usize), LoadError> {
    let image = PeImage32::parse(data)?;
    let opt = &image.optional_header;

    if opt.size_of_image == 0 {
        return Err(LoadError::Malformed("SizeOfImage is zero"));
    }
    if opt.size_of_headers > opt.size_of_image {
        return Err(LoadError::Malformed("SizeOfHeaders exceeds SizeOfImage"));
    }

    let image_len = (opt.size_of_image as usize).next_multiple_of(PAGE_SIZE);
    let base = mmap32bit_at(
        opt.image_base as usize,
        image_len,
        PROT_READ | PROT_WRITE | PROT_EXEC,
    );
    // Safety: `base` is a fresh anonymous mapping exactly `image_len`
    // bytes long, just allocated above with read/write permission.
    let mem = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, image_len) };

    let header_len = (opt.size_of_headers as usize)
        .min(data.len())
        .min(mem.len());
    mem[..header_len].copy_from_slice(&data[..header_len]);

    for section in &image.sections.0 {
        let offset = section.virtual_address as usize;
        let virtual_size = if section.virtual_size != 0 {
            section.virtual_size
        } else {
            section.size_of_raw_data
        } as usize;
        let end = offset
            .checked_add(virtual_size)
            .ok_or(LoadError::Malformed("section extent overflows"))?;
        if end > mem.len() {
            return Err(LoadError::Malformed("section extends past SizeOfImage"));
        }
        let raw_available = data
            .len()
            .saturating_sub(section.pointer_to_raw_data as usize);
        let copy_len = (section.size_of_raw_data as usize)
            .min(virtual_size)
            .min(raw_available);
        if copy_len > 0 {
            let start = section.pointer_to_raw_data as usize;
            mem[offset..offset + copy_len].copy_from_slice(&data[start..start + copy_len]);
        }
    }

    let delta = base as i64 - opt.image_base as i64;
    if delta != 0 {
        let relocations = image.base_relocations()?;
        if relocations.is_empty() {
            return Err(LoadError::Malformed(
                "image could not be placed at its preferred base and has no base relocations",
            ));
        }
        for reloc in &relocations {
            apply_relocation(mem, reloc, delta)?;
        }
    }

    bind_imports(&image, mem, table)?;
    apply_section_protections(&image, base, mem.len(), opt.size_of_headers as usize)?;

    Ok((image, base, image_len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// `load_and_run` asks for its preferred base as an `mmap` *hint*
    /// (see `mmap32bit_at`), honored only if that range happens to be
    /// free. `entry_const32.exe` carries no relocations at all, so it
    /// can only ever run at that exact address; two of these tests
    /// racing for the same hint at once would make whichever loses
    /// legitimately fail (no relocations to fall back on) — a hazard of
    /// several tests in one process contending for one shared low-memory
    /// resource, not of real Tequila use (one process loads one image).
    /// Serializing the tests that call `load_and_run` is the honest fix.
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    /// The real, kernel-enforced permissions (`/proc/self/maps`'s
    /// `rwxp`-style field) of whatever mapping contains `addr` — ground
    /// truth for a protection test, not just "this crate's own
    /// `mprotect` call happened to return success".
    fn perms_at(addr: usize) -> String {
        let maps = std::fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps");
        for line in maps.lines() {
            let mut fields = line.split_whitespace();
            let range = fields.next().expect("maps line has a range field");
            let perms = fields.next().expect("maps line has a perms field");
            let (start, end) = range.split_once('-').expect("range is start-end");
            let start = usize::from_str_radix(start, 16).expect("hex start");
            let end = usize::from_str_radix(end, 16).expect("hex end");
            if (start..end).contains(&addr) {
                return perms.to_string();
            }
        }
        panic!("no /proc/self/maps entry contains {addr:#x}");
    }

    #[test]
    fn sections_and_the_header_are_locked_down_to_their_real_protection() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_imports32.exe's real sections, per `objdump -h`: .text
        // is CODE (read+execute, no write); .rdata/.idata/.reloc are
        // all plain DATA marked READONLY (read-only, no write, no
        // execute) - looked up by name from the same parse this loader
        // itself does, not hard-coded RVAs, so this stays correct if
        // the fixture is ever rebuilt with a different section layout.
        let exe = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        let image = PeImage32::parse(exe).expect("fixture should parse");
        let text_rva = image
            .sections
            .0
            .iter()
            .find(|s| s.name() == ".text")
            .expect("fixture has a .text section")
            .virtual_address as usize;
        let idata_rva = image
            .sections
            .0
            .iter()
            .find(|s| s.name() == ".idata")
            .expect("fixture has an .idata section")
            .virtual_address as usize;

        let mut imports = Imports::new();
        imports.bind_standard_exits();
        let (_image, base, image_len) =
            load_library_image(exe, &imports.table).expect("fixture should load");

        let text_perms = perms_at(base + text_rva);
        let idata_perms = perms_at(base + idata_rva);
        // The header region (SizeOfHeaders = 0x400, rounded up to one
        // page) ends exactly where .text's own page starts (RVA
        // 0x1000) in this fixture, so address `base + 0` is cleanly
        // inside the header's own page, not accidentally .text's.
        let header_perms = perms_at(base);

        // Safety: `base`/`image_len` is exactly the mapping just made,
        // and the permission checks above are the last thing that
        // needed it alive.
        unsafe {
            munmap32(base, image_len);
        }

        assert!(
            text_perms.starts_with("r-x"),
            ".text should be read+execute, not writable (this loader's old blanket RWX \
             would show rwx here instead): {text_perms}"
        );
        assert!(
            !idata_perms.contains('w') && !idata_perms.contains('x'),
            ".idata is plain DATA, READONLY: should be neither writable nor executable: {idata_perms}"
        );
        assert!(
            !header_perms.contains('w') && !header_perms.contains('x'),
            "the header region should be read-only, like real Windows: {header_perms}"
        );
    }

    #[test]
    fn binds_a_real_import_to_a_rust_closure_and_resumes_correctly() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_imports32.exe's `entry()` is `ExitProcess(3); return 0;`
        // — a real IAT slot, really called with a real argument. Bound
        // here with the ordinary `bind` (always `Return`s), deliberately
        // *not* real `ExitProcess` semantics, to exercise that the call
        // and resume themselves are real, in contrast with the next
        // test, which binds the same import with its real semantics.
        let exe = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        let seen_code = Arc::new(Mutex::new(None));
        let seen_code_clone = seen_code.clone();
        let mut imports = Imports::new();
        imports.bind("KERNEL32.dll", "ExitProcess", 1, move |args: &[u32]| {
            *seen_code_clone.lock().unwrap() = Some(args[0]);
            0
        });

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, 0, "entry() should reach its own `return 0`");
        assert_eq!(*seen_code.lock().unwrap(), Some(3));
    }

    #[test]
    fn exitprocess_bound_with_its_real_outcome_actually_stops_the_guest() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // Same fixture, same import, same real argument (3) - but bound
        // with `bind_with_outcome` and `GateOutcome::Exit`, real
        // ExitProcess semantics: `entry()`'s own `return 0;` must never
        // run at all, and the result the host sees is the exit code,
        // not 0.
        let exe = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        let mut imports = Imports::new();
        imports.bind_with_outcome("KERNEL32.dll", "ExitProcess", 1, |args: &[u32]| {
            GateOutcome::Exit(args[0])
        });

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 3,
            "ExitProcess's real code should reach the host directly, not entry()'s own `return 0`"
        );
    }

    #[test]
    fn bind_standard_exits_covers_exitprocess_terminateprocess_and_exitthread() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut imports = Imports::new();
        imports.bind_standard_exits();

        let exitprocess = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exitprocess, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, 3, "ExitProcess(3)");

        let exitthread = include_bytes!("../../../tests/pe32/entry_exitthread32.exe");
        // Safety: as above.
        let result = unsafe { load_and_run_with_imports(exitthread, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, 5, "ExitThread(5)");

        let terminateprocess = include_bytes!("../../../tests/pe32/entry_terminateprocess32.exe");
        // Safety: as above.
        let result = unsafe { load_and_run_with_imports(terminateprocess, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 7,
            "TerminateProcess's code is its *second* argument, not its first"
        );
    }

    #[test]
    fn exit_process_really_stops_every_other_created_thread_too() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        let mut imports = Imports::new();
        imports.bind_standard_threads();
        imports.bind_standard_exits();
        imports.set_thread_image_context(bare_thread_image_context());

        // A worker that never exits on its own: mov eax, [esp+4] ;
        // loop: inc dword ptr [eax] ; jmp loop - only a real
        // ExitProcess-driven termination ever stops it.
        let code = thread_proc_code(&[
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0xFF, 0x00, // inc dword ptr [eax]
            0xEB, 0xFC, // jmp loop
        ]);
        let counter = guest_u32_slot();
        let handle =
            call_import(&imports, "KERNEL32.dll", "CreateThread", &[0, 0, code, counter, 0, 0]);
        assert_ne!(handle, 0);
        // Real headroom for the worker to actually be looping.
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(read_guest_u32(counter) > 0, "the worker thread must really be running");

        // The real ExitProcess closure itself, not `call_import` -
        // that helper panics on `GateOutcome::Exit` by design, since
        // none of the imports it was built for ever return one.
        let key = ("kernel32.dll".to_string(), "exitprocess".to_string());
        let (_, handler) = imports
            .table
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            .expect("ExitProcess must be bound");
        match handler(&[77]) {
            GateOutcome::Exit(code) => assert_eq!(code, 77),
            _ => panic!("ExitProcess must return GateOutcome::Exit"),
        }

        // The worker thread must really have stopped - not still
        // climbing its own counter forever in the background.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let after = read_guest_u32(counter);
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(
            after,
            read_guest_u32(counter),
            "ExitProcess must really stop every other created thread too, not just the caller"
        );

        // And it actually finished (a real exit code, not a hang) -
        // GetExitCodeThread must eventually stop reporting STILL_ACTIVE.
        const STILL_ACTIVE: u32 = 0x0000_0103;
        let exit_code_slot = guest_u32_slot();
        let mut exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[handle, exit_code_slot]);
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_ne!(exit_code, STILL_ACTIVE, "the worker thread must actually finish, not hang");
    }

    #[test]
    fn an_unhandled_exception_on_one_created_thread_stops_a_different_one_too() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        let mut imports = Imports::new();
        imports.bind_standard_threads();
        imports.set_thread_image_context(bare_thread_image_context());

        // A worker that never exits on its own - the same loop as
        // above.
        let looping_code = thread_proc_code(&[
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0xFF, 0x00, // inc dword ptr [eax]
            0xEB, 0xFC, // jmp loop
        ]);
        let counter = guest_u32_slot();
        let looping_handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, looping_code, counter, 0, 0],
        );
        assert_ne!(looping_handle, 0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(read_guest_u32(counter) > 0, "the looping thread must really be running");

        // A second thread whose own entry point faults immediately -
        // a real null-pointer write: mov dword ptr [0], 0xDEADDEAD.
        let faulting_code =
            thread_proc_code(&[0xC7, 0x05, 0x00, 0x00, 0x00, 0x00, 0xAD, 0xDE, 0xAD, 0xDE]);
        let faulting_handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, faulting_code, 0, 0, 0],
        );
        assert_ne!(faulting_handle, 0);

        const STILL_ACTIVE: u32 = 0x0000_0103;
        let exit_code_slot = guest_u32_slot();
        let mut faulting_exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[
                faulting_handle,
                exit_code_slot
            ]);
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                faulting_exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            faulting_exit_code, UNHANDLED_THREAD_FAULT_EXIT_CODE,
            "the faulting thread's own unhandled exception must surface as such"
        );

        // The looping thread must really have stopped too - the same
        // real cross-thread teardown `ExitProcess` itself uses.
        let before = read_guest_u32(counter);
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(
            before,
            read_guest_u32(counter),
            "an unhandled exception on one thread must stop every other created thread too"
        );

        let mut looping_exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[
                looping_handle,
                exit_code_slot
            ]);
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                looping_exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            looping_exit_code, TERMINATED_THREAD_EXIT_CODE,
            "the stopped-from-outside thread's own exit code must say so, not look like its own fault"
        );
    }

    #[test]
    fn bind_standard_process_info_resumes_with_the_real_process_id() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_getcurrentprocessid32.exe's `entry()` is `return
        // GetCurrentProcessId();` - a real, zero-argument import whose
        // result the guest must resume with (not exit), checked
        // against the real OS process id, not a value this test made
        // up itself.
        let exe = include_bytes!("../../../tests/pe32/entry_getcurrentprocessid32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_process_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, std::process::id());
    }

    #[test]
    fn bind_standard_process_info_resumes_with_the_real_thread_id() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_getcurrentthreadid32.exe's `entry()` is `return
        // GetCurrentThreadId();` - a different IAT slot and a
        // different real OS value than GetCurrentProcessId, checked
        // against gettid() read from this same test thread (the one
        // that runs the guest, since load_and_run_with_imports is
        // synchronous).
        let exe = include_bytes!("../../../tests/pe32/entry_getcurrentthreadid32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_process_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        // Safety: as in the binding itself - gettid() cannot fail.
        assert_eq!(result, unsafe { gettid() as u32 });
    }

    #[test]
    fn bind_standard_process_info_getstartupinfow_and_rtlunwind_unhandledexceptionfilter() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_startupexc32.exe exercises GetStartupInfoW (the real
        // struct's own `cb` field set to the real `STARTUPINFOW` size,
        // every other field genuinely zero - this loader has no real
        // launching parent process to report anything else from) and
        // UnhandledExceptionFilter (the real
        // EXCEPTION_EXECUTE_HANDLER default, this loader's own honest
        // "no debugger, no installed filter" case).
        let exe = include_bytes!("../../../tests/pe32/entry_startupexc32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_process_info();
        imports.bind_standard_rtlunwind();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_process_info_getcommandline_reports_a_fixed_placeholder() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_getcommandline32.exe checks GetCommandLineA/
        // GetCommandLineW both report the same fixed, openly
        // synthetic placeholder ("a.exe", no arguments - this loader
        // has no real launching parent or argv to report at all),
        // NUL-terminated, and that both return the same pointer on a
        // second call (one real backing page per Imports table, not
        // a fresh allocation leaked every call).
        let exe = include_bytes!("../../../tests/pe32/entry_getcommandline32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_process_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_tick_count_resumes_with_real_elapsed_time() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_gettickcount32.exe's `entry()` is `return
        // GetTickCount();`. The exact value is inherently
        // unpredictable (it is real elapsed time), so this checks a
        // real sandwich bound instead of an exact value: the
        // binding's own epoch starts no earlier than `before`, and
        // the guest's call happens no later than `after`, so the
        // result must land in `[0, (after - before).as_millis()]`.
        let exe = include_bytes!("../../../tests/pe32/entry_gettickcount32.exe");
        let before = std::time::Instant::now();
        let mut imports = Imports::new();
        imports.bind_standard_tick_count();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        let after = std::time::Instant::now();

        let max_elapsed = after.duration_since(before).as_millis();
        assert!(
            u128::from(result) <= max_elapsed,
            "GetTickCount's result ({result}ms) should never exceed the \
             real wall-clock time this whole call took ({max_elapsed}ms)"
        );
    }

    #[test]
    fn bind_standard_heap_backs_virtualalloc_and_heapalloc_with_real_usable_memory() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_heap32.exe's own entry() writes to the first *and*
        // last byte of a full VirtualAlloc'd page (proving the whole
        // requested size is really usable, not a token few bytes),
        // frees it, then round-trips a value through HeapAlloc/
        // HeapFree too - returning one of several distinct sentinels
        // so a failure here points at exactly which real import
        // misbehaved, not just "something went wrong somewhere."
        let exe = include_bytes!("../../../tests/pe32/entry_heap32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_heap();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_heap_virtualprotect_changes_real_protection_and_reports_the_old_value() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_virtualprotect32.exe's own entry() protects a real
        // VirtualAlloc'd page to PAGE_READONLY, checks the real
        // previous protection (PAGE_READWRITE) came back through
        // lpflOldProtect and the page's own data survived unchanged,
        // protects it back to PAGE_READWRITE (reporting PAGE_READONLY
        // as the old value this time) so VirtualFree can run safely,
        // then checks two failure paths: a request bigger than the
        // tracked region's own real size, and an address this loader
        // never handed out.
        let exe = include_bytes!("../../../tests/pe32/entry_virtualprotect32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_heap();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_heap_create_and_destroy_and_get_exit_code_process_match_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_heapcreate32.exe's own entry() checks a fresh
        // HeapCreate handle differs from GetProcessHeap's own fixed
        // value, destroying it succeeds, destroying it again fails
        // (a genuine double-destroy), destroying the process heap
        // itself fails too (real, documented Windows behavior), our
        // own still-running process reports STILL_ACTIVE through
        // GetExitCodeProcess, and any other handle honestly fails.
        let exe = include_bytes!("../../../tests/pe32/entry_heapcreate32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_heap();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_heap_virtualquery_reports_real_memory_basic_information() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_virtualquery32.exe's own entry() checks VirtualQuery
        // on a real VirtualAlloc'd region's own base and middle (both
        // report the same region base/size), after a real
        // VirtualProtect to PAGE_READONLY, on a genuinely unmapped
        // address (MEM_FREE/PAGE_NOACCESS), through VirtualQueryEx on
        // GetCurrentProcess's own pseudo handle and on any other
        // handle (fails), and with a dwLength too small for the real
        // struct (fails too).
        let exe = include_bytes!("../../../tests/pe32/entry_virtualquery32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_heap();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_common_controls_lets_initcommoncontrols_resolve_and_run() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_comctl32.exe's own entry() calls InitCommonControls -
        // a real void function with nothing else to observe beyond
        // the import resolving and control returning to the guest.
        let exe = include_bytes!("../../../tests/pe32/entry_comctl32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_common_controls();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, 0x600D_F00D);
    }

    #[test]
    fn bind_standard_tls_round_trips_flat_slots_and_refuses_the_real_boundary() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_tlsapi32.exe's own entry() checks an unset low slot
        // reads back NULL, setting and getting a slot round-trips,
        // two distinct slots don't collide, and an index at the real
        // 1088-slot boundary (TLS_MINIMUM_AVAILABLE plus the real
        // expansion-bitmap capacity) fails both get and set.
        let exe = include_bytes!("../../../tests/pe32/entry_tlsapi32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_tls();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_thread_priority_and_switchtothread_match_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_threadprio32.exe's own entry() checks the default
        // priority is THREAD_PRIORITY_NORMAL, setting and getting a
        // new priority round-trips, any other handle fails
        // (GetThreadPriority's own real THREAD_PRIORITY_ERROR_RETURN
        // sentinel), and SwitchToThread always honestly reports it
        // yielded to nothing.
        let exe = include_bytes!("../../../tests/pe32/entry_threadprio32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_getsysteminfo_reports_real_constants() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_getsysteminfo32.exe's own entry() checks the real,
        // well-documented Windows 32-bit constants this binding
        // commits to (processor architecture, page size, min/max
        // application address, allocation granularity, processor
        // type), plus sanity bounds on the real host-derived fields
        // (processor count, active-processor mask, CPUID-derived
        // processor level).
        let exe = include_bytes!("../../../tests/pe32/entry_getsysteminfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_round_trips_a_real_file_through_createfilea_and_readfile() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_fileio32.exe's own entry() writes a known message to
        // a real path, closes it, reopens it for reading, and checks
        // every byte came back exactly as written - returning one of
        // several distinct sentinels so a failure here points at
        // exactly which real import misbehaved. Also exercises
        // WriteFile's generalization to an arbitrary real handle
        // (bind_standard_console_output's own binding, bound here
        // too, is what the fixture's first CreateFileA'd write
        // actually calls - not a second, separate WriteFile).
        let exe = include_bytes!("../../../tests/pe32/entry_fileio32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_console_output();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_createfilew_setfilepointerex_and_getfileattributesw_match_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_fileio_w32.exe's own entry() writes a known message
        // through a real wide path, then re-reads slices of it after
        // SetFilePointerEx(FILE_BEGIN)/(FILE_CURRENT)/(FILE_END) (the
        // last with a negative offset, the file's own real tail), and
        // rejects an unrecognized dwMoveMethod without ever calling
        // lseek at all. Then checks GetFileAttributesW on that same
        // file (FILE_ATTRIBUTE_NORMAL), on "/tmp" itself
        // (FILE_ATTRIBUTE_DIRECTORY), and on a path that genuinely
        // does not exist (INVALID_FILE_ATTRIBUTES) - returning one of
        // several distinct sentinels naming exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_fileio_w32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_console_output();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_resources_finds_and_reads_back_a_real_rsrc_section() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_resources32.exe's own .rsrc section (entry_resources32.rc,
        // embedded by windres) holds two real RT_RCDATA resources, one
        // named by a numeric id, one by a real string - entry() looks
        // up both through FindResourceA/LoadResource/SizeofResource/
        // LockResource and checks every byte came back exactly as
        // written, returning one of several distinct sentinels so a
        // failure here points at exactly which import misbehaved.
        let exe = include_bytes!("../../../tests/pe32/entry_resources32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_resources();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_resources_finds_and_reads_back_a_real_rsrc_section_via_find_resource_w() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_resources_w32.exe's own .rsrc section (entry_resources_w32.rc,
        // embedded by windres, identical in content to entry_resources32.rc -
        // a resource directory's own Name entries are always real UTF-16
        // regardless of which of FindResourceA/FindResourceW looks one up
        // later) holds the same two real RT_RCDATA resources, looked up
        // through FindResourceW with real wide (UTF-16LE) name/type
        // arguments instead of ASCII ones, proving this loader's
        // `resource_id_matches_wide` - not just `resource_id_matches` -
        // really is exercised, and that the match is case-insensitive
        // there too.
        let exe = include_bytes!("../../../tests/pe32/entry_resources_w32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_resources();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_text_conversion_round_trips_real_utf8_and_substitutes_above_0xff() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_textconv32.exe exercises MultiByteToWideChar/
        // WideCharToMultiByte against a real multi-byte UTF-8 sequence
        // (e-acute), a required-size query, an explicit byte count
        // under CP_ACP, a full UTF-8 round trip, a too-small
        // destination buffer, a code point above 0xFF that must
        // substitute '?' under a non-UTF8 target code page, CP_UTF8's
        // own refusal of lpDefaultChar/lpUsedDefaultChar, and an
        // unsupported code page. Returns one of several distinct
        // sentinels naming exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_textconv32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_text_conversion();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_text_conversion_comparestringordinal_matches_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_comparestring32.exe exercises CompareStringOrdinal:
        // equal strings, ordinal (not locale-aware) ordering,
        // shorter-prefix-sorts-first, real-ASCII-only case folding
        // that still lets a genuine non-letter difference survive,
        // and an explicit length correctly ignoring what follows it
        // (vs. a negative length measuring the real NUL terminator).
        let exe = include_bytes!("../../../tests/pe32/entry_comparestring32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_text_conversion();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_text_conversion_comparestringw_matches_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_comparestringw32.exe exercises CompareStringW: the
        // same real checks entry_comparestring32.exe's own
        // CompareStringOrdinal test already does, but through
        // CompareStringW's own signature (a leading LCID/flags pair,
        // NORM_IGNORECASE instead of a trailing bool).
        let exe = include_bytes!("../../../tests/pe32/entry_comparestringw32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_text_conversion();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_module_file_name_reports_the_placeholder_path_and_truncates() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_modulefilename32.exe exercises GetModuleFileNameW:
        // hModule == NULL resumes the real, documented placeholder
        // path ("C:\a.exe"), NUL-terminated, with the real string
        // length returned; a too-small buffer truncates to exactly
        // nSize wide characters (still NUL-terminated within them)
        // and returns nSize itself, the real Vista+ contract; an
        // unknown handle resumes 0.
        let exe = include_bytes!("../../../tests/pe32/entry_modulefilename32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_module_file_name();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_locale_identity_reports_and_mutates_the_one_real_locale() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_localeidentity32.exe exercises
        // GetUserDefaultUILanguage/GetSystemDefaultUILanguage/
        // GetUserDefaultLangID all reporting the same fixed real LCID
        // (0x0409, English - United States); GetThreadLocale starting
        // out at that same default; SetThreadLocale genuinely
        // rejecting a made-up LCID while leaving the real state
        // untouched, then accepting the real LOCALE_USER_DEFAULT
        // meta-value and a later GetThreadLocale call seeing the
        // change; IsValidLocale being TRUE only for the one real LCID
        // this loader models, FALSE for the real meta-values and a
        // made-up value alike; and GetCPInfo/GetCPInfoExW reporting
        // the real facts about code page 1252 (including its real
        // "ANSI Latin 1" name), failing for a made-up code page.
        let exe = include_bytes!("../../../tests/pe32/entry_localeidentity32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_locale_identity();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_enum_calendar_info_really_calls_back_into_guest_code() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_enumcalendarinfo32.exe exercises EnumCalendarInfoW -
        // this loader's first real guest callback invocation (native
        // Rust code calling back into 32-bit guest code mid-excursion,
        // via GateOutcome::Jump/Continuation, never ending the calling
        // excursion): the callback is really invoked, with a real,
        // readable wide string matching the requested CALTYPE
        // (CAL_SSHORTDATE/CAL_SDAYNAME1/CAL_SMONTHNAME1); the overall
        // call returns TRUE regardless of what the callback itself
        // returned; an unsupported CALTYPE or CALID fails without
        // ever invoking the callback; and ordinary guest code after
        // the call still runs correctly, proving the detour really
        // returns to the real caller rather than ending the guest run.
        let exe = include_bytes!("../../../tests/pe32/entry_enumcalendarinfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_enum_calendar_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_locale_identity_getlocaleinfow_matches_real_en_us() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_localeinfo32.exe exercises GetLocaleInfoW: a handful
        // of real, well-known en-US LCTYPE values
        // (LOCALE_SDECIMAL/LOCALE_SSHORTDATE/
        // LOCALE_SISO3166CTRYNAME); the real cchData == 0
        // "report the required size" convention; a too-small nonzero
        // cchData failing; an LCTYPE outside this binding's own fixed
        // table failing; LOCALE_RETURN_NUMBER failing (a named,
        // accepted gap); and a locale other than the one real LCID
        // this loader ever reports failing too.
        let exe = include_bytes!("../../../tests/pe32/entry_localeinfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_locale_identity();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_text_conversion_char_util_cluster_matches_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_charutil32.exe exercises CharNextW (advances one real
        // code unit, never past a real NUL), CharUpperBuffW/
        // CharLowerBuffW (real ASCII-only folding over an exact
        // length), CharUpperW's real dual-mode contract (a real
        // string pointer is folded in place and returned, a value
        // whose high 16 bits are zero is a single WCHAR whose
        // uppercase *value* comes back, not a pointer), and
        // LCMapStringW's LCMAP_UPPERCASE/LCMAP_LOWERCASE real
        // buffer-size-query convention, including a negative
        // length's own real NUL-inclusive count and a genuine
        // failure for an unsupported flag.
        let exe = include_bytes!("../../../tests/pe32/entry_charutil32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_text_conversion();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_find_files_findfirstfilew_and_findclose_match_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_findfile32.exe exercises a literal (wildcard-free)
        // FindFirstFileW lookup against a real file this fixture just
        // wrote (real attributes, real size, a real non-zero
        // FILETIME, the real file name), a real DOS wildcard
        // ("*.mrkr") match in the same real directory, a genuine
        // INVALID_HANDLE_VALUE for a pattern matching nothing, and
        // FindClose always succeeding.
        let exe = include_bytes!("../../../tests/pe32/entry_findfile32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_console_output();
        imports.bind_standard_file_io();
        imports.bind_standard_find_files();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_oleaut_strings_manages_real_bstrs_and_variants() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_oleaut32.exe exercises SysAllocStringLen/SysFreeString/
        // SysReAllocStringLen (a real BSTR's own 4-byte length prefix,
        // a NULL-source zero-fill, growing and shrinking a BSTR in
        // place) and VariantInit/VariantClear/VariantCopy (a real
        // 16-byte zero-fill, freeing a BSTR and resetting to
        // VT_EMPTY, deep-copying a BSTR into a distinct allocation,
        // shallow-copying a plain numeric VARTYPE, and a real,
        // documented no-op when source and destination are the same
        // VARIANT). Returns one of several distinct sentinels naming
        // exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_oleaut32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_oleaut_strings();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_createdirectoryw_removedirectoryw_deletefilew_and_setendoffile_match_real_windows(
    ) {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_filesys_w32.exe's own entry() creates a real
        // directory (then confirms a second CreateDirectoryW on the
        // same path is rejected), writes a file inside it, and
        // exercises SetEndOfFile's own real "truncate/extend to the
        // handle's current position" semantics both ways (shrinking
        // after seeking back into already-written content, then
        // growing past it - real Windows and real ftruncate(2) both
        // zero-fill the gap). Then confirms RemoveDirectoryW rejects
        // a plain file and DeleteFileW rejects a directory, before
        // genuinely removing both and confirming GetFileAttributesW
        // sees neither afterward. Returns one of several distinct
        // sentinels naming exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_filesys_w32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_console_output();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_pathinfo_cluster_matches_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_pathinfo_w32.exe exercises GetFileSizeEx (a real
        // file's own real size after a real write, and a genuine
        // failure on a bad handle), GetCurrentDirectoryW's real
        // buffer-size-query convention against this whole host
        // process's own real current directory (not a fabricated
        // Windows-shaped path), and GetSystemDirectoryW/
        // GetSystemWindowsDirectoryW's real, fixed
        // "C:\Windows\System32"/"C:\Windows" strings through the
        // same convention, including each one's own too-small-buffer
        // case. Returns one of several distinct sentinels naming
        // exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_pathinfo_w32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_console_output();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_diskpath_cluster_matches_real_windows() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_diskpath32.exe exercises GetTempPathW's real
        // buffer-size convention and slash-terminated real temp
        // path, GetDriveTypeW's fixed DRIVE_FIXED answer,
        // GetDiskFreeSpaceW's real, non-zero free/total cluster
        // counts for the real current directory, and
        // GetFullPathNameW collapsing an already-absolute path's
        // own real `.`/`..` components, joining a relative one onto
        // the real current directory, and pointing lpFilePart just
        // past the result's own last real separator.
        let exe = include_bytes!("../../../tests/pe32/entry_diskpath32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_file_io_getvolumeinformationw_matches_real_ntfs() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_volumeinfo32.exe exercises GetVolumeInformationW: an
        // empty, NUL-terminated volume label; "NTFS" as the reported
        // filesystem name; the real NTFS maximum component length
        // (255); the real NTFS-typical filesystem flag set
        // (FILE_CASE_SENSITIVE_SEARCH/FILE_CASE_PRESERVED_NAMES/
        // FILE_UNICODE_ON_DISK/FILE_PERSISTENT_ACLS); a nonzero
        // synthetic volume serial; every output pointer genuinely
        // optional; and a too-small filesystem-name buffer failing.
        let exe = include_bytes!("../../../tests/pe32/entry_volumeinfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_file_io();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_oleaut_strings_varianttype_converts_among_the_four_real_vartypes() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_varianttype32.exe exercises VariantChangeType: real
        // numeric conversions (I4<->R8), numeric<->BSTR formatting/
        // parsing, BOOL<->BSTR using the real English "True"/"False"
        // words (not "-1"/"0"), a plain numeric BSTR parsing to BOOL,
        // VT_EMPTY converting to each target's own zero/empty value, a
        // same-VARTYPE "conversion" behaving as a real copy, and an
        // unsupported target VARTYPE failing with
        // DISP_E_TYPEMISMATCH rather than guessing.
        let exe = include_bytes!("../../../tests/pe32/entry_varianttype32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_oleaut_strings();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_oleaut_safearray_creates_and_indexes_real_safearrays() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_safearray32.exe exercises SafeArrayCreate/
        // SafeArrayGetUBound/SafeArrayGetLBound/SafeArrayPutElement/
        // SafeArrayGetElement/SafeArrayPtrOfIndex/SafeArrayAccessData/
        // SafeArrayUnaccessData: a 1-D VT_I4 vector's real bounds and
        // element read/write, a 2-D VT_I4 array's real index-to-cell
        // arithmetic with non-zero lower bounds on both axes, an
        // out-of-bounds index's real DISP_E_BADINDEX rejection,
        // AccessData's real data pointer at the real cbElements-sized
        // stride, and a VT_BSTR array's own element ownership
        // (SafeArrayGetElement hands back a distinct allocation,
        // SafeArrayPutElement duplicates rather than adopts, and frees
        // whatever BSTR a slot held before). Returns one of several
        // distinct sentinels naming exactly which step failed.
        let exe = include_bytes!("../../../tests/pe32/entry_safearray32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_oleaut_strings();
        imports.bind_standard_oleaut_safearray();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_registry_resolves_real_keys_and_values_through_a_seeded_table() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_registry32.exe exercises RegOpenKeyExW/RegQueryValueExW/
        // RegCloseKey: opening HKEY_CURRENT_USER itself with an empty
        // subkey name; a key nobody seeded failing with
        // ERROR_FILE_NOT_FOUND; the seeded key opening successfully; a
        // NULL-destination query reporting the real type and size; a
        // too-small buffer failing with ERROR_MORE_DATA while still
        // reporting the real type and size; a correctly sized buffer
        // reading the real bytes back; a missing value name failing
        // with ERROR_FILE_NOT_FOUND; a handle closed twice failing the
        // second time with ERROR_INVALID_HANDLE; closing
        // HKEY_CURRENT_USER itself being a no-op success; and closing
        // a NULL handle failing with ERROR_INVALID_HANDLE.
        let exe = include_bytes!("../../../tests/pe32/entry_registry32.exe");
        let mut imports = Imports::new();
        let registry = imports.bind_standard_registry();
        registry.set_value(
            HKEY_CURRENT_USER,
            "Software\\Tequila",
            "Version",
            1, // REG_SZ
            "1.0\0".encode_utf16().flat_map(u16::to_le_bytes).collect(),
        );

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_token_admin_check_matches_the_real_hosts_own_privilege_level() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_tokenadmin32.exe exercises the classic
        // pre-CheckTokenMembership admin-check pattern:
        // OpenProcessToken succeeding, OpenThreadToken genuinely
        // failing (this loader's one real thread never impersonates),
        // GetTokenInformation's real buffer-size-query convention,
        // AllocateAndInitializeSid/EqualSid building and comparing two
        // real, distinct SIDs (confirming both reflexive equality and
        // correct inequality), LookupPrivilegeValueW/
        // AdjustTokenPrivileges enabling a real well-known privilege,
        // and ConvertSidToStringSidW formatting both real SIDs into
        // their real "S-1-5-..." text (freed via the real LocalFree,
        // from `bind_standard_system_info`), and finally checking the
        // real TokenGroups list this loader reports for the
        // Administrators SID. It returns 0x600DAD01 if found, or
        // 0x600DAD00 if not - this loader's own GetTokenInformation
        // binding mirrors the real host's actual privilege level
        // (`geteuid() == 0`), so this test checks the same real fact
        // rather than assuming either answer.
        let exe = include_bytes!("../../../tests/pe32/entry_tokenadmin32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_token_admin_check();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        // Safety: a real, trusted libc call - no guest memory involved.
        let is_admin = unsafe { libc::geteuid() } == 0;
        let expected = if is_admin { 0x600D_AD01 } else { 0x600D_AD00 };
        assert_eq!(
            result, expected,
            "expected the fixture's own admin-consistent-with-the-real-host sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_token_admin_check_convertstringsecuritydescriptor_gives_a_real_minimal_sd() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_stringsd32.exe exercises
        // ConvertStringSecurityDescriptorToSecurityDescriptorW: a real
        // call succeeds and returns a real 20-byte self-relative
        // SECURITY_DESCRIPTOR (Revision 1, SE_SELF_RELATIVE set,
        // Owner/Group/Sacl/Dacl all absent - the real SDDL grammar
        // itself is not decoded, a named gap, since this loader
        // enforces no access control regardless); the size
        // out-parameter is optional; an unsupported StringSDRevision
        // and a NULL SDDL string both fail; the real result frees
        // cleanly through LocalFree (the real documented
        // LocalAlloc-backed contract).
        let exe = include_bytes!("../../../tests/pe32/entry_stringsd32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_token_admin_check();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_error_messages_formatmessagew_matches_real_system_text() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_formatmessage32.exe exercises FormatMessageW: a real
        // system error code's exact real message text into a
        // caller-supplied fixed buffer, with the real return value
        // excluding the trailing NUL; FORMAT_MESSAGE_ALLOCATE_BUFFER
        // allocating a real buffer through lpBuffer treated as an
        // LPWSTR*, freed by the real LocalFree (from
        // bind_standard_system_info); a code outside this binding's
        // own table failing; a too-small nonzero buffer failing; a
        // non-neutral/non-en-US language ID failing; and a flags
        // value without FORMAT_MESSAGE_FROM_SYSTEM failing (a named,
        // accepted gap).
        let exe = include_bytes!("../../../tests/pe32/entry_formatmessage32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_error_messages();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_reports_real_version_time_and_memory() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_sysinfo32.exe exercises GetVersion/GetVersionExW (the
        // same reported Windows 10 22H2 build tequila-runtime's own
        // sibling binding commits to); GetCurrentProcess/
        // GetCurrentThread's real pseudo handles; lstrlenW; LocalAlloc/
        // LocalFree giving back real, distinct, writable memory and a
        // double free failing rather than crashing; Sleep plus
        // QueryPerformanceCounter advancing monotonically across it,
        // and QueryPerformanceFrequency's own fixed 10,000,000 Hz;
        // GetACP's 1252; and GetLocalTime filling a real, plausible
        // current wall-clock SYSTEMTIME.
        let exe = include_bytes!("../../../tests/pe32/entry_sysinfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_versetconditionmask_packs_real_bit_positions() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_verconditionmask32.exe exercises VerSetConditionMask:
        // each of the eight real VER_* type masks packs its condition
        // at the real, documented bit position (confirmed against
        // Wine's ntdll/version.c); chaining two calls ORs both into
        // the same real mask without disturbing the other's bits; an
        // unrecognized type mask leaves the mask unchanged. Also the
        // first real exercise of tequila_abi32::GateOutcome::ReturnWide
        // through a full PE32 fixture, not just tequila-abi32's own
        // unit tests.
        let exe = include_bytes!("../../../tests/pe32/entry_verconditionmask32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_verifyversioninfow_matches_real_semantics() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_verifyversioninfo32.exe exercises VerifyVersionInfoW
        // against this loader's own real, fixed GetVersionExW values:
        // per-field BUILDNUMBER/PLATFORMID/PRODUCT_TYPE comparisons
        // each passing and failing; the chained MAJORVERSION ->
        // MINORVERSION cascade (confirmed against Wine's
        // dlls/kernel32/version.c, including its own real
        // short-circuit rule); SUITENAME's VER_AND/VER_OR semantics;
        // and the real ERROR_BAD_ARGUMENTS paths (a zero type mask, a
        // zero condition mask, an unrecognized suite condition).
        let exe = include_bytes!("../../../tests/pe32/entry_verifyversioninfo32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_system_info_getdateformatw_matches_real_en_us_patterns() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_dateformat32.exe exercises GetDateFormatW:
        // DATE_SHORTDATE (and the real flags == 0 default) against an
        // explicit SYSTEMTIME giving "M/d/yyyy"; DATE_LONGDATE giving
        // "dddd, MMMM d, yyyy" with the real English weekday/month
        // names; lpDate == NULL (the real current local date)
        // succeeding; the real cchDate == 0 "report the required
        // size" convention; a too-small nonzero cchDate failing; and
        // a non-NULL lpFormat failing (a named, accepted gap - no
        // custom picture string is supported).
        let exe = include_bytes!("../../../tests/pe32/entry_dateformat32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_dynamic_loading_loads_a_real_second_file_from_disk() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // There is no guest-providable path to a second fixture: a
        // guest compiled ahead of time cannot know this host's real
        // checkout location, and this loader has no argv/file-origin
        // concept a fixture could discover at run time either (see
        // bind_standard_process_info's own GetCommandLineA/W doc).
        // So this drives LoadLibraryA/GetProcAddress/FreeLibrary
        // directly from Rust, the same call_import pattern used
        // elsewhere in this file for imports that do not need a whole
        // guest image around them to prove real - with a real,
        // host-absolute path (env!("CARGO_MANIFEST_DIR"), not a
        // guessed one) to entry_getprocaddress32.exe, an ordinary
        // fixture this loader has never needed to treat as a DLL
        // before: load_library_image never checks the IMAGE_FILE_DLL
        // characteristic bit, and an EXE-shaped image with real
        // exports (see the test above) maps/relocates/protects no
        // differently than a DLL-shaped one would.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pe32/entry_getprocaddress32.exe");
        let real_bytes = std::fs::read(path).expect("fixture file must exist on disk");

        let mut imports = Imports::new();
        imports.bind_standard_self_module();
        imports.bind_standard_dynamic_loading();

        let path_ptr = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        // Safety: a fresh 4096-byte guest page, `path` is far shorter.
        unsafe {
            std::ptr::copy_nonoverlapping(
                path.as_bytes().as_ptr(),
                path_ptr as usize as *mut u8,
                path.len(),
            );
            (path_ptr as usize as *mut u8).add(path.len()).write(0);
        }

        let h1 = call_import(&imports, "KERNEL32.dll", "LoadLibraryA", &[path_ptr]);
        assert_ne!(h1, 0, "a real file on disk should really map");

        let h2 = call_import(&imports, "KERNEL32.dll", "LoadLibraryA", &[path_ptr]);
        assert_eq!(h1, h2, "the same path loaded twice must reuse the same mapping");

        let h3 = call_import(&imports, "KERNEL32.dll", "GetModuleHandleA", &[path_ptr]);
        assert_eq!(h1, h3, "GetModuleHandleA must find the same real mapping by name");

        // Independently re-derive the two real exports' own addresses
        // (not trusting GetProcAddress's own arithmetic to check
        // itself) by re-parsing the same bytes and reusing
        // find_export, exactly as a correct GetProcAddress must.
        let image = PeImage32::parse(&real_bytes).expect("a known-good fixture must parse");
        let real_exports = image.exports().expect("the fixture really exports two functions");

        let write_name = |name: &[u8]| -> u32 {
            let ptr = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
            // Safety: a fresh 4096-byte guest page, `name` is far shorter.
            unsafe {
                std::ptr::copy_nonoverlapping(name.as_ptr(), ptr as usize as *mut u8, name.len());
                (ptr as usize as *mut u8).add(name.len()).write(0);
            }
            ptr
        };

        let exported_fn_name = write_name(b"ExportedFunction@0");
        let expected_exported_fn =
            unsafe { find_export(&real_exports, h1, exported_fn_name) }.expect("real export");
        let got_exported_fn =
            call_import(&imports, "KERNEL32.dll", "GetProcAddress", &[h1, exported_fn_name]);
        assert_eq!(got_exported_fn, expected_exported_fn);

        let another_export_name = write_name(b"AnotherExport@4");
        let expected_another_export =
            unsafe { find_export(&real_exports, h1, another_export_name) }.expect("real export");
        let got_another_export =
            call_import(&imports, "KERNEL32.dll", "GetProcAddress", &[h1, another_export_name]);
        assert_eq!(got_another_export, expected_another_export);

        let unknown_name = write_name(b"ThisFunctionDoesNotExist");
        assert_eq!(
            call_import(&imports, "KERNEL32.dll", "GetProcAddress", &[h1, unknown_name]),
            0
        );

        let r1 = call_import(&imports, "KERNEL32.dll", "FreeLibrary", &[h1]);
        assert_eq!(r1, 1, "2 -> 1: still referenced by h2's own LoadLibraryA call");
        let r2 = call_import(&imports, "KERNEL32.dll", "FreeLibrary", &[h1]);
        assert_eq!(r2, 1, "1 -> 0: really retired, and really unmapped, now");
        let r3 = call_import(&imports, "KERNEL32.dll", "FreeLibrary", &[h1]);
        assert_eq!(r3, 0, "already gone; nothing real left to free");
    }

    #[test]
    fn bind_standard_self_module_finds_and_actually_calls_a_real_own_export() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_getprocaddress32.exe exports two real functions of its
        // own; entry() looks each up through GetModuleHandleA/
        // GetProcAddress (by name, by ordinal, and via hModule == NULL's
        // own "defaults to this module" rule) and actually *calls*
        // each resulting pointer, not just checks it for non-NULL -
        // plus three lookups that must come back NULL. Returns one of
        // several distinct sentinels so a failure here points at
        // exactly which step misbehaved.
        let exe = include_bytes!("../../../tests/pe32/entry_getprocaddress32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_self_module();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_dynamic_loading_resolves_a_native_module_by_name() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_loadlibrary_native32.exe's own entry() LoadLibraryA's
        // "KERNEL32.dll" itself - a name this table already natively
        // reimplements, with no real file behind it at all - twice
        // (case-insensitively, checking the exact same real handle
        // both times), confirms GetModuleHandleA finds that same
        // handle with no refcount of its own, resolves
        // GetCurrentProcessId through GetProcAddress and actually
        // *calls* it, matching a real, direct call to the same
        // import, checks two real misses (an unknown name, and an
        // ordinal - never how a native binding is registered), and
        // unwinds FreeLibrary's own real refcount exactly as many
        // times as this handle was really retained.
        let exe = include_bytes!("../../../tests/pe32/entry_loadlibrary_native32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_self_module();
        imports.bind_standard_dynamic_loading();
        imports.bind_standard_process_info();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn bind_standard_rtlunwind_unwinds_exactly_one_real_frame_and_resumes_at_its_own_call_site() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_rtlunwind32.exe installs two real EXCEPTION_REGISTRATION_
        // RECORDs, then calls RtlUnwind with TargetFrame = the second
        // (lower) one - asking to unwind exactly the first (head)
        // frame's handler, and no further. It checks, itself: that
        // frame's handler actually ran with a real EXCEPTION_UNWINDING
        // flag set (not a zeroed record), that the second frame's own
        // handler never ran at all (real RtlUnwind never calls
        // TargetFrame's own handler), that RtlUnwind's own ReturnValue
        // came back in EAX, and that fs:[0] ends up pointing at exactly
        // the second frame once the first is unlinked - then confirms
        // all of that by actually resuming normally afterward (real
        // RtlUnwind resumes at its own call site, never jumping
        // anywhere else itself) and returning its own all-steps-
        // succeeded sentinel.
        let exe = include_bytes!("../../../tests/pe32/entry_rtlunwind32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_rtlunwind();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which check failed"
        );
    }

    #[test]
    fn bind_standard_raise_exception_walks_the_real_chain_and_ends_unhandled() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_raiseexception32.exe installs two real EXCEPTION_
        // REGISTRATION_RECORDs, then calls RaiseException with a made-up
        // code and two real ExceptionInformation arguments. handler1
        // unconditionally declines (ExceptionContinueSearch); handler2
        // inspects its own real ExceptionRecord* and deliberately
        // faults if the code/flags/NumberParameters/ExceptionInformation
        // don't match exactly what was passed - a wrong or missing
        // EXCEPTION_RECORD surfaces as Err(GuestFault(..)) here, a
        // visibly different result from the expected outcome. With
        // correct data it also declines, reaching the real end of
        // chain - which this binding treats as a real unhandled
        // exception: the whole excursion ends right there
        // (GateOutcome::Exit), so the real exception code itself comes
        // back as this call's own overall result, never entry()'s own
        // "return 0x600DF00D" (which textually follows the call, but is
        // never actually reached).
        let exe = include_bytes!("../../../tests/pe32/entry_raiseexception32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_raise_exception();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run, with its own real EXCEPTION_RECORD data intact");
        assert_eq!(
            result, 0x2000_0042,
            "RaiseException's own real code should reach the host directly, \
             once both handlers decline and the real chain ends unhandled"
        );
    }

    #[test]
    fn bind_standard_windows_really_creates_and_calls_back_into_a_guest_window() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_windows32.exe registers a real window class (a real
        // guest window procedure), creates a real window from it, and
        // exercises every real guest-callback path this binding adds:
        // CreateWindowExW's real WM_NCCREATE/WM_CREATE sequence (with
        // the real CREATESTRUCT's own lpCreateParams checked),
        // CallWindowProcW and DispatchMessageW (each checked for both
        // the real return-value relay and the real wParam relay),
        // SetWindowLongW's own real "previous value" contract, and
        // DestroyWindow's real WM_DESTROY followed by real removal
        // (confirmed by a second SetWindowLongW on the same now-gone
        // hwnd failing). Also checks GetSystemMetrics, MessageBoxW's
        // real default-button answer, PostQuitMessage/PeekMessageW's
        // real synthesized WM_QUIT, and ExitWindowsEx.
        let exe = include_bytes!("../../../tests/pe32/entry_windows32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_windows();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which step failed"
        );
    }

    #[test]
    fn bind_standard_critical_section_survives_the_whole_real_call_sequence() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_criticalsection32.exe's own entry() first fills its
        // static CRITICAL_SECTION with 0xFF (so the zero-check below
        // is a real proof InitializeCriticalSection actually wrote
        // something, not a tautology a fresh zeroed .bss variable
        // would pass regardless), then exercises every bound
        // function in the family - returning one of several distinct
        // sentinels so a failure here points at exactly which import
        // misbehaved.
        let exe = include_bytes!("../../../tests/pe32/entry_criticalsection32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_critical_section();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    /// Invokes `module`::`name`'s own bound closure directly, the same
    /// way [`load_and_run_with_imports`]'s own `Gate`-dispatch path
    /// eventually would, but without needing a real PE32 fixture or a
    /// calling guest at all - [`Imports::bind_standard_threads`]'s own
    /// `CreateThread`/`SuspendThread`/`ResumeThread`/
    /// `GetExitCodeThread` do not need an image loaded around them to
    /// prove real, exactly as [`tequila_abi32`]'s own tests drive raw
    /// guest machine code directly rather than through a full loader.
    /// Panics on [`GateOutcome::Exit`]/[`GateOutcome::Jump`] - none of
    /// the four imports this exercises ever produce either.
    fn call_import(imports: &Imports, module: &str, name: &str, args: &[u32]) -> u32 {
        let key = (module.to_ascii_lowercase(), name.to_ascii_lowercase());
        let (_, handler) = imports
            .table
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            .expect("import must be bound");
        match handler(args) {
            GateOutcome::Return(value) => value,
            GateOutcome::Exit(_) => panic!("{module}::{name} returned Exit, expected Return"),
            GateOutcome::Jump { .. } => {
                panic!("{module}::{name} returned Jump, expected Return")
            }
            GateOutcome::ReturnWide { .. } => {
                panic!("{module}::{name} returned ReturnWide, expected Return")
            }
        }
    }

    /// A minimal [`ThreadImageContext`] for tests that drive
    /// [`Imports::bind_standard_threads`] directly: no TLS directory
    /// at all, so `base`/`delta`/`mem_ptr`/`mem_len` are never read by
    /// [`build_teb_with_tls`] - see that function's own body, which
    /// only ever touches them inside its `Some(tls)` branch.
    fn bare_thread_image_context() -> ThreadImageContext {
        ThreadImageContext {
            tls: None,
            base: 0,
            delta: 0,
            mem_ptr: 0,
            mem_len: 0,
        }
    }

    /// Writes `code` into a fresh, executable, low (`mmap32bit`) page
    /// and returns its real guest address - the same "raw 32-bit
    /// machine code, no PE32 image needed" fixture style
    /// [`tequila_abi32`]'s own tests already use, for exactly the same
    /// reason: a `CreateThread`-family test needs *some* real guest
    /// code to run, not a real Windows image to load it from.
    fn thread_proc_code(code: &[u8]) -> u32 {
        let base = mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE | PROT_EXEC);
        // Safety: `base` is a fresh mapping at least `PAGE_SIZE` bytes
        // long, just allocated above with write permission, and
        // `code` is always far smaller than one page in this module's
        // own tests.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), base as *mut u8, code.len()) };
        base as u32
    }

    /// A fresh, real guest (`mmap32bit`) address to receive an
    /// out-parameter - `GetExitCodeThread`'s `lpExitCode` and
    /// `CreateThread`'s `lpThreadId` are guest pointers, the same
    /// trusted-pointer contract every other bound import already
    /// relies on, never a raw host Rust stack address: the host's own
    /// addresses do not fit in 32 bits at all, so passing one through
    /// directly would silently truncate to an unrelated, wrong guest
    /// address instead of the real one - found the hard way, by a
    /// real `SIGSEGV` the first version of these tests produced by
    /// doing exactly that.
    fn guest_u32_slot() -> u32 {
        mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE) as u32
    }

    fn read_guest_u32(addr: u32) -> u32 {
        // Safety: every caller here only ever reads back a slot
        // [`guest_u32_slot`] itself just allocated.
        unsafe { (addr as usize as *const u32).read() }
    }

    #[test]
    fn create_thread_runs_a_real_second_host_thread_and_reports_its_real_exit_code() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // A real stdcall ThreadProc: EAX = *(ESP+4) (its own
        // lpParameter) + 1, returned via `ret 4` (popping both its own
        // return address and that one argument, the real stdcall
        // callee-cleans-up convention) - exactly the shape
        // `CreateThread`'s own doc says its `lpParameter` write
        // matches.
        let code = thread_proc_code(&[
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0x40, // inc eax
            0xC2, 0x04, 0x00, // ret 4
        ]);

        let mut imports = Imports::new();
        imports.set_thread_image_context(bare_thread_image_context());
        imports.bind_standard_threads();

        let thread_id_slot = guest_u32_slot();
        let handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, code, 41, 0, thread_id_slot],
        );
        assert_ne!(handle, 0, "CreateThread should hand back a real, non-NULL handle");
        assert_ne!(
            read_guest_u32(thread_id_slot),
            0,
            "a real gettid() value, never this loader's own invented one"
        );

        const STILL_ACTIVE: u32 = 0x0000_0103;
        let exit_code_slot = guest_u32_slot();
        let mut exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            let ok = call_import(
                &imports,
                "KERNEL32.dll",
                "GetExitCodeThread",
                &[handle, exit_code_slot],
            );
            assert_eq!(ok, 1, "a known handle must always succeed");
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(exit_code, 42, "41 + 1, computed on a real second host thread");
    }

    #[test]
    fn create_thread_runs_dll_thread_attach_callbacks_before_its_own_entry_point() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }

        // One page serves as this synthetic image's entire "mapped,
        // relocated memory" (`ThreadImageContext::mem_ptr`/`mem_len`):
        // the TLS callback's own code at offset 0, its pointer array
        // at offset 64, and a harmless `_tls_index` write target at
        // offset 200 - far enough apart that `build_teb_with_tls`'s
        // own `_tls_index` write, and the zero-length TLS data
        // template this test deliberately gives it (`start ==
        // end_address_of_raw_data`, both the image's own base - never
        // actually read), can't collide with the callback code or its
        // array.
        let mem_base = mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE | PROT_EXEC);
        let base = mem_base as usize;
        let observed_reason = guest_u32_slot();

        // The TLS callback: writes its own second stdcall argument
        // (`Reason`) to `observed_reason`, so this test can observe
        // exactly what `CreateThread` handed it.
        // mov eax, [esp+8] ; mov [observed_reason], eax ; ret 12
        let mut callback_code = vec![0x8B, 0x44, 0x24, 0x08, 0xA3];
        callback_code.extend_from_slice(&observed_reason.to_le_bytes());
        callback_code.extend_from_slice(&[0xC2, 0x0C, 0x00]);
        // Safety: `mem_base` is a fresh, executable mapping at least
        // `PAGE_SIZE` bytes long, just allocated above.
        unsafe {
            std::ptr::copy_nonoverlapping(
                callback_code.as_ptr(),
                mem_base as *mut u8,
                callback_code.len(),
            );
        }
        // The callback pointer array: one real entry, then a null
        // terminator - `run_tls_callbacks_with_tls`'s own doc explains
        // why the entry itself is this image's real, already-relocated
        // runtime address, not an RVA.
        let array_addr = base + 64;
        // Safety: as above - offset 64 is well past the 12-byte
        // callback and well short of `address_of_index`'s own offset
        // 200 below.
        unsafe {
            (array_addr as *mut u32).write(base as u32);
            ((array_addr + 4) as *mut u32).write(0);
        }

        let tls = TlsDirectory32 {
            start_address_of_raw_data: base as u32,
            end_address_of_raw_data: base as u32, // equal: a real, valid zero-length template
            address_of_index: (base + 200) as u32,
            address_of_callbacks: array_addr as u32,
            size_of_zero_fill: 0,
            characteristics: 0,
        };

        let entry_code = thread_proc_code(&[
            0xB8, 0x2A, 0x00, 0x00, 0x00, // mov eax, 42
            0xC2, 0x04, 0x00, // ret 4
        ]);

        let mut imports = Imports::new();
        imports.set_thread_image_context(ThreadImageContext {
            tls: Some(tls),
            base,
            delta: 0,
            mem_ptr: mem_base as usize,
            mem_len: PAGE_SIZE,
        });
        imports.bind_standard_threads();

        let handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, entry_code, 0, 0, 0],
        );
        assert_ne!(handle, 0);

        const STILL_ACTIVE: u32 = 0x0000_0103;
        let exit_code_slot = guest_u32_slot();
        let mut exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[handle, exit_code_slot]);
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(exit_code, 42, "the thread must still reach its own entry point after the callback");

        const DLL_THREAD_ATTACH: u32 = 2;
        assert_eq!(
            read_guest_u32(observed_reason),
            DLL_THREAD_ATTACH,
            "CreateThread must run the image's TLS callbacks with Reason = DLL_THREAD_ATTACH (2)"
        );
    }

    #[test]
    fn get_and_set_thread_priority_are_real_and_independent_per_thread() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut imports = Imports::new();
        imports.bind_standard_system_info();

        const GENERIC_HANDLE_MINUS_2: u32 = 0xFFFF_FFFE;

        // The main (test) thread's own "-2": its own fallback scalar,
        // since this thread has no ThreadRecord at all.
        assert_eq!(
            call_import(&imports, "KERNEL32.dll", "GetThreadPriority", &[GENERIC_HANDLE_MINUS_2]),
            THREAD_PRIORITY_NORMAL as u32,
        );
        assert_eq!(
            call_import(&imports, "KERNEL32.dll", "SetThreadPriority", &[GENERIC_HANDLE_MINUS_2, 7]),
            1,
        );

        // A real second host thread's own ThreadRecord, built directly
        // - the same record CreateThread itself builds, just without
        // its own spawning machinery, since this test only needs a
        // real, distinct per-thread record to resolve against, not a
        // whole running guest thread.
        let record = Arc::new(ThreadRecord {
            join: Mutex::new(None),
            tid: Mutex::new(None),
            tid_cv: std::sync::Condvar::new(),
            suspend_token: Mutex::new(None),
            suspend_count: Mutex::new(0),
            exit: Arc::new(ExitSignal { code: Mutex::new(None), cv: std::sync::Condvar::new() }),
            priority: std::sync::atomic::AtomicI32::new(THREAD_PRIORITY_NORMAL),
        });
        const OTHER_HANDLE: u32 = 0xABCD_0000;
        imports
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(OTHER_HANDLE, Arc::clone(&record));

        std::thread::scope(|scope| {
            scope.spawn(|| {
                MY_THREAD_RECORD.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&record)));
                // This real second thread's own "-2" still starts at
                // the real default, untouched by the main thread's
                // own `7` above - proof the two don't share one
                // scalar.
                assert_eq!(
                    call_import(&imports, "KERNEL32.dll", "GetThreadPriority", &[
                        GENERIC_HANDLE_MINUS_2
                    ]),
                    THREAD_PRIORITY_NORMAL as u32,
                );
                assert_eq!(
                    call_import(&imports, "KERNEL32.dll", "SetThreadPriority", &[
                        GENERIC_HANDLE_MINUS_2,
                        9
                    ]),
                    1,
                );
            });
        });

        // The main thread's own "-2" is still `7`, untouched by the
        // other real thread's own call above.
        assert_eq!(
            call_import(&imports, "KERNEL32.dll", "GetThreadPriority", &[GENERIC_HANDLE_MINUS_2]),
            7,
        );
        // The other thread's real handle shows the same `9` it set on
        // its own "-2" - the same storage, reached two different ways.
        assert_eq!(
            call_import(&imports, "KERNEL32.dll", "GetThreadPriority", &[OTHER_HANDLE]),
            9,
        );
    }

    #[test]
    fn create_suspended_thread_does_not_run_until_resumed() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let code = thread_proc_code(&[
            0xB8, 0x2A, 0x00, 0x00, 0x00, // mov eax, 42
            0xC2, 0x04, 0x00, // ret 4
        ]);

        let mut imports = Imports::new();
        imports.set_thread_image_context(bare_thread_image_context());
        imports.bind_standard_threads();

        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const STILL_ACTIVE: u32 = 0x0000_0103;
        let handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, code, 0, CREATE_SUSPENDED, 0],
        );
        assert_ne!(handle, 0);

        // Real headroom: even a thread that *is* allowed to run would
        // need real wall-clock time to reach its own `ret` - this is
        // long enough to catch a `CREATE_SUSPENDED` that did not
        // actually hold the gate closed, not a guess at "probably
        // long enough".
        std::thread::sleep(std::time::Duration::from_millis(50));
        let exit_code_slot = guest_u32_slot();
        call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[handle, exit_code_slot]);
        assert_eq!(
            read_guest_u32(exit_code_slot),
            STILL_ACTIVE,
            "CREATE_SUSPENDED must keep the guest entry point from running at all"
        );

        let previous = call_import(&imports, "KERNEL32.dll", "ResumeThread", &[handle]);
        assert_eq!(previous, 1, "ResumeThread reports the suspend count *before* this call");

        let mut exit_code = STILL_ACTIVE;
        for _ in 0..200 {
            call_import(&imports, "KERNEL32.dll", "GetExitCodeThread", &[handle, exit_code_slot]);
            let reported = read_guest_u32(exit_code_slot);
            if reported != STILL_ACTIVE {
                exit_code = reported;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(exit_code, 42, "ResumeThread must let the guest entry point actually run");
    }

    #[test]
    fn suspend_thread_and_resume_thread_really_pause_and_continue_a_running_thread() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // A real stdcall ThreadProc that never stops on its own: EAX =
        // *(ESP+4) (a counter address), then `inc dword ptr [eax]` in
        // a tight, unconditional loop - this test's own `SuspendThread`
        // call is what must actually stop it, not the guest code
        // itself.
        let code = thread_proc_code(&[
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0xFF, 0x00, // loop: inc dword ptr [eax]
            0xEB, 0xFC, // jmp loop
        ]);

        let counter_page = mmap32bit(PAGE_SIZE, PROT_READ | PROT_WRITE);
        let counter_addr = counter_page as u32;
        // Safety: `counter_page` is a fresh, writable mapping at least
        // 4 bytes long, just allocated above.
        let read_counter = || unsafe { (counter_addr as usize as *const u32).read() };

        let mut imports = Imports::new();
        imports.set_thread_image_context(bare_thread_image_context());
        imports.bind_standard_threads();

        let handle = call_import(
            &imports,
            "KERNEL32.dll",
            "CreateThread",
            &[0, 0, code, counter_addr, 0, 0],
        );
        assert_ne!(handle, 0);

        // Real headroom for the real second host thread to actually
        // start running before this suspends it - see
        // `create_suspended_thread_does_not_run_until_resumed`'s own
        // comment for the same reasoning in reverse.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let previous = call_import(&imports, "KERNEL32.dll", "SuspendThread", &[handle]);
        assert_eq!(previous, 0, "SuspendThread reports the suspend count *before* this call");

        // A brief window for a `SIGSTOP` already in flight to actually
        // land, then two snapshots with real wall-clock time between
        // them: a genuinely stopped thread cannot move the counter at
        // all in that gap, unlike a merely slow one.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let first = read_counter();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = read_counter();
        assert_eq!(first, second, "a suspended thread must not advance its own guest code at all");

        let resumed_previous = call_import(&imports, "KERNEL32.dll", "ResumeThread", &[handle]);
        assert_eq!(resumed_previous, 1);

        std::thread::sleep(std::time::Duration::from_millis(50));
        let third = read_counter();
        assert!(
            third > second,
            "ResumeThread must let a real, already-running thread continue - counter was \
             {second}, now {third}"
        );
    }

    #[test]
    fn critical_section_allows_the_same_thread_to_recursively_re_enter() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut imports = Imports::new();
        imports.bind_standard_critical_section();
        let cs = guest_u32_slot();

        call_import(&imports, "KERNEL32.dll", "InitializeCriticalSection", &[cs]);
        call_import(&imports, "KERNEL32.dll", "EnterCriticalSection", &[cs]);
        call_import(&imports, "KERNEL32.dll", "EnterCriticalSection", &[cs]);
        let try_result = call_import(&imports, "KERNEL32.dll", "TryEnterCriticalSection", &[cs]);
        assert_eq!(try_result, 1, "the same thread re-entering its own section must succeed");

        // Three `Enter`-family calls deep - two `Leave`s must still
        // leave it held (real Windows's own recursion contract), only
        // the third actually releases it.
        call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
        call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
        let still_held = call_import(&imports, "KERNEL32.dll", "TryEnterCriticalSection", &[cs]);
        assert_eq!(still_held, 1, "TryEnter from the same owning thread always succeeds too");
        call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
        call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
    }

    #[test]
    fn critical_section_really_blocks_a_different_thread_until_the_owner_leaves() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut imports = Imports::new();
        imports.bind_standard_critical_section();
        let cs = guest_u32_slot();
        call_import(&imports, "KERNEL32.dll", "InitializeCriticalSection", &[cs]);
        call_import(&imports, "KERNEL32.dll", "EnterCriticalSection", &[cs]);

        let progress = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                let try_result =
                    call_import(&imports, "KERNEL32.dll", "TryEnterCriticalSection", &[cs]);
                assert_eq!(try_result, 0, "a different thread must not see it as free");
                // A real, blocking `EnterCriticalSection` - proves
                // this genuinely waits rather than busy-polling
                // forever on its own.
                call_import(&imports, "KERNEL32.dll", "EnterCriticalSection", &[cs]);
                progress.store(1, std::sync::atomic::Ordering::SeqCst);
                call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
            });

            // Real headroom for the other thread to actually reach
            // its own blocking `Enter` before this thread leaves -
            // otherwise a `Leave` this fast could race ahead of it
            // and this test would not really prove blocking occurred.
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert_eq!(
                progress.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "the other thread must still be blocked while this thread holds the section"
            );
            call_import(&imports, "KERNEL32.dll", "LeaveCriticalSection", &[cs]);
            other.join().unwrap();
        });
        assert_eq!(progress.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn wait_for_single_object_on_an_event_is_really_woken_by_a_different_real_thread() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut imports = Imports::new();
        imports.bind_standard_sync_events();

        const INFINITE: u32 = 0xFFFF_FFFF;
        let handle = call_import(&imports, "KERNEL32.dll", "CreateEventW", &[0, 0, 0, 0]);
        assert_ne!(handle, 0);

        let progress = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                // A real, blocking `WaitForSingleObject` - proves this
                // genuinely waits rather than either busy-polling or
                // returning the immediate, ignores-the-event
                // `WAIT_TIMEOUT` an earlier version of this loader
                // gave regardless of whether anything could ever
                // signal it.
                let result =
                    call_import(&imports, "KERNEL32.dll", "WaitForSingleObject", &[
                        handle, INFINITE
                    ]);
                progress.store(1, std::sync::atomic::Ordering::SeqCst);
                result
            });

            // Real headroom for the waiting thread to actually reach
            // its own blocking wait before this thread signals it -
            // otherwise a `SetEvent` this fast could race ahead of it
            // and this test would not really prove blocking occurred.
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert_eq!(
                progress.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "the other thread must still be blocked with nothing having signaled the event yet"
            );
            let set_ok = call_import(&imports, "KERNEL32.dll", "SetEvent", &[handle]);
            assert_eq!(set_ok, 1);
            let result = waiter.join().unwrap();
            assert_eq!(result, 0 /* WAIT_OBJECT_0 */, "the other real thread's own SetEvent must wake it");
        });
        assert_eq!(progress.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn bind_standard_sync_events_matches_real_windows_single_guest_thread_semantics() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_syncevents32.exe exercises a manual-reset event
        // created already-signaled (stays signaled across a wait,
        // then genuinely clears via ResetEvent), an auto-reset event
        // created unsignaled (a real, bounded block for the real
        // 50ms given before an honest WAIT_TIMEOUT, since nothing on
        // this single guest thread ever signals it, then a successful
        // wait that itself clears the event again), and an unknown
        // handle failing both SetEvent and WaitForSingleObject. Real
        // cross-thread wake - a *different* real host thread's own
        // SetEvent genuinely waking an INFINITE wait - needs two real
        // threads, so it is proved separately, at the Rust test level
        // (see `wait_for_single_object_on_an_event_is_really_woken_by_a_different_real_thread`).
        let exe = include_bytes!("../../../tests/pe32/entry_syncevents32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_sync_events();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(
            result, 0x600D_F00D,
            "expected the fixture's own all-steps-succeeded sentinel, \
             not a 0xDEAD000N failure code naming which import misbehaved"
        );
    }

    #[test]
    fn tls_directory_gets_a_real_teb_and_fs_wired_through() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // entry_tls32.exe's `entry()` is the real compiled access
        // pattern for `return ++tls_counter;` under a real
        // `__declspec(thread)` variable: fs:[0x2C] -> this loader's
        // one-entry TLS pointer array -> _tls_index (poisoned to
        // 0xFFFFFFFF in the fixture itself, so a loader that forgot to
        // write it would be caught immediately) -> the module's own
        // TLS data block, templated from the real linker-produced TLS
        // directory at 0x1000, incremented, and written back.
        let exe = include_bytes!("../../../tests/pe32/entry_tls32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect("fixture should load and run");
        assert_eq!(result, 0x1001, "template value 0x1000, incremented once");
    }

    #[test]
    fn tls_data_is_fresh_on_every_run_not_shared_across_them() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // If the TLS data block were somehow reused or persisted
        // across loads instead of freshly built from the template each
        // time, the second run would see 0x1002 (the first run's
        // write), not 0x1001 again.
        let exe = include_bytes!("../../../tests/pe32/entry_tls32.exe");
        for _ in 0..3 {
            // Safety: as above.
            let result = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
                .expect("fixture should load and run");
            assert_eq!(result, 0x1001);
        }
    }

    #[test]
    fn tls_callback_runs_before_entry_with_the_real_stdcall_arguments() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // entry_tlscallback32.exe's tls_callback writes (Reason << 8 |
        // Reserved) into the module's own TLS block before entry()
        // ever runs; entry() just reads it back. DLL_PROCESS_ATTACH
        // (1) and a 0 Reserved give exactly 0x100 - any other value
        // means either the callback never ran, ran with the wrong
        // arguments, or ran after (not before) entry() read the
        // template's own untouched 0xDEADBEEF value instead.
        let exe = include_bytes!("../../../tests/pe32/entry_tlscallback32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect("fixture should load and run");
        assert_eq!(result, 0x100, "DLL_PROCESS_ATTACH (1) << 8 | Reserved (0)");
    }

    #[test]
    fn a_guest_fault_comes_back_as_a_clean_error_not_a_process_crash() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_fault32.exe's entry() is `*(int*)0 = 0xDEADBEEF;` - a
        // real SIGSEGV. Before tequila_abi32::call32_catching_faults
        // existed, reaching this would have taken the whole test
        // process down with it; running this test at all (rather than
        // the harness reporting a crashed process) is most of the
        // proof here.
        let exe = include_bytes!("../../../tests/pe32/entry_fault32.exe");
        // Safety: a known, trusted fixture built by this repo's own
        // tools; it does fault, by design, but exactly the fault this
        // loader now promises to survive.
        let err = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect_err("a null-pointer write should surface as an Err, not succeed");
        match err {
            LoadError::GuestFault(fault) => {
                assert_eq!(fault.kind, tequila_abi32::FaultKind32::AccessViolation);
                assert_eq!(fault.address, 0);
            }
            other => panic!("expected LoadError::GuestFault, got {other:?}"),
        }
    }

    #[test]
    fn a_guest_fault_during_a_tls_excursion_also_comes_back_as_a_clean_error() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // entry_tlsfault32.exe: a real TLS directory (so entry() runs
        // through call32_with_fs32_catching_faults, not the plain
        // call32_catching_faults the test above exercises), whose
        // entry() still does the same deliberate null-pointer write.
        let exe = include_bytes!("../../../tests/pe32/entry_tlsfault32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let err = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect_err("a null-pointer write should surface as an Err, not succeed");
        match err {
            LoadError::GuestFault(fault) => {
                assert_eq!(fault.kind, tequila_abi32::FaultKind32::AccessViolation);
                assert_eq!(fault.address, 0);
            }
            other => panic!("expected LoadError::GuestFault, got {other:?}"),
        }
    }

    #[test]
    fn a_guest_fault_reaches_the_guests_own_seh_handlers_in_order_with_real_data() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // entry_seh32.exe: no TLS directory at all, but `build_teb`
        // now gives every image a real TEB/`fs:[0]` regardless, so
        // entry()'s own `push handler; push fs:[0]; mov fs:[0], esp`
        // frames are real, not inert. handler1 (the chain's head)
        // unconditionally declines; handler2 (next, and the chain's
        // last frame) only accepts if its own real EXCEPTION_RECORD*
        // argument really does say STATUS_ACCESS_VIOLATION at address
        // 0 - see the fixture's own comment. handler2 asks to resume
        // (`ExceptionContinueExecution`) without ever moving Eip past
        // the faulting instruction, so the resumed guest immediately
        // faults again, at the exact same address, and walks the
        // exact same chain again - this loader's own bounded give-up
        // (`MAX_RESUME_ATTEMPTS`-many resume attempts), not a hang,
        // is what this test actually checks; a real round-trip resume
        // that completes is `a_handler_that_fixes_eip_lets_the_guest_
        // genuinely_resume` below, with a fixture that does move Eip.
        let exe = include_bytes!("../../../tests/pe32/entry_seh32.exe");
        // Safety: a known, trusted fixture built by this repo's own
        // tools; it does fault, by design, into its own real SEH
        // chain.
        let err = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect_err("a handler that never fixes anything should still end in an Err");
        match err {
            LoadError::GuestFault(fault) => {
                assert_eq!(fault.kind, tequila_abi32::FaultKind32::AccessViolation);
                assert_eq!(fault.address, 0);
            }
            other => panic!("expected LoadError::GuestFault, got {other:?}"),
        }
    }

    #[test]
    fn a_handler_that_fixes_eip_lets_the_guest_genuinely_resume() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        // entry_sehresume32.exe's handler patches its real CONTEXT*'s
        // Eip past the faulting instruction and returns
        // ExceptionContinueExecution (0); entry() then adds its own
        // ecx/edx (set before the fault, so only present if those
        // registers really did survive the resume, not merely
        // whatever a fresh call32 excursion would start with) and
        // returns a sentinel only reachable by genuinely continuing.
        let exe = include_bytes!("../../../tests/pe32/entry_sehresume32.exe");
        // Safety: a known, trusted fixture built by this repo's own
        // tools; it does fault, by design, then resumes into its own
        // real code.
        let result = unsafe { load_and_run_with_imports(exe, &Imports::new()) }
            .expect("a handler-fixed resume should let the guest finish normally");
        assert_eq!(result, 0x1234_5678);
    }

    #[test]
    fn set_last_error_and_get_last_error_share_real_state() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_lasterror32.exe's `entry()` is `SetLastError(42);
        // return GetLastError();` - the two IAT slots must share one
        // real value, not just each independently return something
        // fixed, or this would come back as anything but 42.
        let exe = include_bytes!("../../../tests/pe32/entry_lasterror32.exe");
        let mut imports = Imports::new();
        imports.bind_standard_last_error();

        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run_with_imports(exe, &imports) }
            .expect("fixture should load and run");
        assert_eq!(result, 42);
    }

    #[test]
    fn write_file_to_the_real_stdout_handle_delivers_real_bytes() {
        extern "C" {
            fn pipe(fds: *mut i32) -> i32;
            fn dup(fd: i32) -> i32;
            fn dup2(oldfd: i32, newfd: i32) -> i32;
            fn close(fd: i32) -> i32;
            fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
        }

        /// Redirects this process's real fd 1 to `fd` for its
        /// lifetime, restoring the original on drop - including on a
        /// panic unwind, so a failure partway through the guarded
        /// call can never leave this process's real stdout pointed at
        /// a pipe nobody is reading from again.
        struct RedirectedStdout {
            saved: i32,
        }
        impl RedirectedStdout {
            fn onto(fd: i32) -> Self {
                // Safety: fd 1 is this process's own real stdout; dup
                // just clones it so it can be restored afterward.
                let saved = unsafe { dup(1) };
                assert!(saved >= 0, "dup(1) should succeed");
                // Safety: both are real, valid fds.
                assert_eq!(unsafe { dup2(fd, 1) }, 1, "dup2 onto stdout should succeed");
                Self { saved }
            }
        }
        impl Drop for RedirectedStdout {
            fn drop(&mut self) {
                // Safety: `self.saved` is the real fd 1 duplicated in
                // `onto`, still open and still valid.
                unsafe {
                    dup2(self.saved, 1);
                    close(self.saved);
                }
            }
        }

        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // entry_writefile32.exe's `entry()` is
        // `WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), "Hello from
        // PE32\n", 16, &written, 0); return written;` - real ground
        // truth here means real bytes landing on the real OS stdout
        // fd, so this redirects fd 1 to a pipe for the call's
        // duration (safe to do process-wide: every other test in this
        // file also holds TEST_SERIAL, so none can be running, or
        // writing to stdout, concurrently) and reads them back.
        let mut fds = [0i32; 2];
        // Safety: a plain two-element out-array for a real pipe(2) call.
        assert_eq!(unsafe { pipe(fds.as_mut_ptr()) }, 0, "pipe(2) should succeed");
        let [read_fd, write_fd] = fds;

        let result = {
            let _redirect = RedirectedStdout::onto(write_fd);
            // Safety: write_fd's job (standing in for fd 1) is done
            // once `onto` above gave fd 1 its own reference to the
            // same pipe.
            unsafe { close(write_fd) };

            let exe = include_bytes!("../../../tests/pe32/entry_writefile32.exe");
            let mut imports = Imports::new();
            imports.bind_standard_console_output();
            // Safety: a known, trusted fixture built by this repo's own tools.
            unsafe { load_and_run_with_imports(exe, &imports) }
            // _redirect drops here, restoring the real stdout before
            // anything below (including a panic from `expect`) runs.
        }
        .expect("fixture should load and run");

        // Drained in a loop to EOF, not one bounded read: by now
        // nothing in this process still holds the pipe's write end
        // open (this test closed `write_fd` right after the dup2, and
        // `_redirect` has already restored fd 1), so this always
        // terminates - but a parallel run's own harness status lines
        // ("test ... ok") can land in the pipe *before* our guest's
        // own write does, outside any lock this test can take, and a
        // single bounded read could come back with only those. One
        // real write(2) call is atomic up to the pipe's own buffer
        // size, so draining everything and checking the whole thing
        // contains our message is reliable either way.
        let mut captured = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            // Safety: a real fd this test just created, a real buffer
            // of the length passed.
            let n = unsafe { read(read_fd, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n <= 0 {
                break;
            }
            captured.extend_from_slice(&chunk[..n as usize]);
        }
        unsafe { close(read_fd) };
        let got = String::from_utf8_lossy(&captured);

        assert!(
            got.contains("Hello from PE32\n"),
            "expected the guest's message in captured output: {got:?}"
        );
        assert_eq!(result, "Hello from PE32\n".len() as u32);
    }

    #[test]
    fn an_unbound_import_is_a_load_error_not_garbage_execution() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe32/entry_imports32.exe");
        // Safety: never reaches call32 - bind_imports rejects it first.
        let result = unsafe { load_and_run(exe) };
        assert!(matches!(
            result,
            Err(LoadError::UnresolvedImport { .. })
        ));
    }

    #[test]
    fn runs_a_real_32_bit_image_and_returns_its_constant() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        // Safety: a known, trusted fixture built by this repo's own tools.
        let result = unsafe { load_and_run(exe) }.expect("fixture should load and run");
        assert_eq!(result, 0xC0DE_C0DE);
    }

    #[test]
    fn runs_the_same_image_several_times_in_a_row() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // Each call allocates a fresh mapping; nothing about running the
        // same image twice should corrupt the one from before.
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        for _ in 0..5 {
            // Safety: as above.
            let result = unsafe { load_and_run(exe) }.expect("fixture should load and run");
            assert_eq!(result, 0xC0DE_C0DE);
        }
    }

    #[test]
    fn rejects_a_real_64_bit_image() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe/entry_const.exe");
        // Safety: never reaches call32 - PeImage32::parse rejects it first.
        let result = unsafe { load_and_run(exe) };
        assert!(matches!(result, Err(LoadError::Pe(_))));
    }

    /// Truncation short enough that header/section-table parsing itself
    /// fails is caught cleanly, before anything is ever mapped or run.
    /// Truncation long enough to leave valid-looking headers but missing
    /// code bytes at the entry point is a different, *not* yet handled
    /// case — see the crash-safety note on this module and on
    /// [`load_and_run`] — and deliberately not exercised here, since the
    /// documented, accepted outcome for that case is a real host-process
    /// fault, not a catchable error this test could assert on.
    #[test]
    fn truncation_before_the_section_table_is_rejected_cleanly() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = include_bytes!("../../../tests/pe32/entry_const32.exe");
        for len in [0, 1, 64] {
            // Safety: short enough that PeImage32::parse itself fails,
            // well before anything would be mapped or run.
            let result = unsafe { load_and_run(&exe[..len]) };
            assert!(matches!(result, Err(LoadError::Pe(_))));
        }
    }
}
