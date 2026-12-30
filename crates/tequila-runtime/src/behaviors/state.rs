use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle, Thread as OsThread};
use std::time::{Duration, Instant};

use tequila_abi::ImportEntry;
use tequila_fs::{Namespace, WinCwd};
use tequila_host::{DisplayHost, Host, Stdio};
use tequila_memory::{HeapError, Heaps, VirtualSpace};
use tequila_objects::{
    Dispatcher, File, HandleAttributes, HandleTable, KernelEvent, KernelLog, KernelMutex,
    ObjectManager, ObjectRef, Process, Pseudo, Resolved, Thread, WaitOutcome,
};
use tequila_observe::{EventBuilder, EventId, FlightRecorder};
use tequila_registry::Registry as WindowsRegistry;
use tequila_window::WindowSystem;

use super::paint::{GdiObjects, TopSurface};
use super::place::HostEvents;
use crate::guest_thread::{self, MAIN_THREAD_ID, PROCESS_ID};
use crate::modules::{Loaded, ModuleProvider};
use crate::registry::Telemetry;

/// `PROCESS_ALL_ACCESS` / `THREAD_ALL_ACCESS` (Windows Vista and later):
/// what a pseudo-handle stands for.
const PSEUDO_ACCESS: u32 = 0x1F_FFFF;

/// `FILE_GENERIC_READ | FILE_GENERIC_WRITE`: what the standard streams grant.
const STD_ACCESS: u32 = 0x12_0089 | 0x12_0116;

/// Thread-local storage slots: `TLS_MINIMUM_AVAILABLE` (64) plus the
/// expansion slots Windows 7 and later provide.
pub(crate) const TLS_SLOTS: usize = 1088;

/// The most guest threads at once. A guard against a runaway program
/// exhausting the host, not a Windows limit.
pub(crate) const MAX_THREADS: usize = 1024;

/// Enables the small, direct-to-stderr window/first-frame timing markers
/// used to diagnose visible startup delays without recording every guest call.
pub(crate) fn render_timing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("TEQUILA_RENDER_TIMING").is_some())
}

/// Enables the per-click / per-command input diagnostics (`INPUT-CLICK`,
/// `WINDOW-COMMAND`) used to trace control routing. These fire on every
/// mouse click and every `WM_COMMAND`, so without a gate they flood stderr
/// during ordinary interactive use; off unless `TEQUILA_INPUT_TRACE` is set.
pub(crate) fn input_trace_enabled<H: Host>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_INPUT_TRACE").is_some()
            || state.env_get("TEQUILA_INPUT_TRACE").is_some_and(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "" | "0" | "false" | "off"
                )
            })
    })
}

/// Milliseconds since the first render timing marker in this host process.
pub(crate) fn render_timing_ms() -> u128 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

// ---- the PEB loader list (TQ80) ------------------------------------------
//
// `PEB_LDR_DATA` and `LDR_DATA_TABLE_ENTRY`'s x64 layout is not in
// Microsoft's own headers: MinGW's `winternl.h` names only
// `PEB_LDR_DATA::InMemoryOrderModuleList` and
// `LDR_DATA_TABLE_ENTRY::InMemoryOrderLinks`, leaving the rest as anonymous
// `Reserved` bytes. The fuller layout below (both other module lists, and a
// module's base address, entry point, size and names) is nonetheless one of
// the most widely relied-upon parts of the Windows ABI: it is how programs
// that do not want to call `GetModuleHandle` — manual `kernel32.dll`
// resolution, hand-rolled loaders, and the like — find a module through the
// PEB instead, and has been stable since x64 Windows shipped. It is asserted
// against the well-known public offsets (as documented by, for example,
// ReactOS's `ldrtypes.h` and Geoff Chappell's NTDLL notes), not against a
// Microsoft header or a Windows oracle run; see `tests/pe/dll/app_ldr.c`'s
// own hand-written struct for the fixture's independent check.
const LDR_DATA_SIZE: usize = 0x58;
const LDR_LOAD_ORDER: u64 = 0x10;
const LDR_MEMORY_ORDER: u64 = 0x20;
const LDR_INIT_ORDER: u64 = 0x30;
/// Generous enough to leave `Flags`, `ObsoleteLoadCount` and `TlsIndex`
/// zeroed after the fields Tequila fills in below.
const LDR_ENTRY_SIZE: usize = 0x80;
const LDR_ENTRY_LOAD_LINKS: u64 = 0x00;
const LDR_ENTRY_MEMORY_LINKS: u64 = 0x10;
const LDR_ENTRY_INIT_LINKS: u64 = 0x20;
const LDR_ENTRY_DLL_BASE: u64 = 0x30;
const LDR_ENTRY_ENTRY_POINT: u64 = 0x38;
const LDR_ENTRY_SIZE_OF_IMAGE: u64 = 0x40;
const LDR_ENTRY_FULL_NAME: u64 = 0x48;
const LDR_ENTRY_BASE_NAME: u64 = 0x58;

/// A secondary guest thread: the kernel's own reference to its object (so
/// the object outlives every handle while the thread runs) and the host
/// thread to join at process end.
pub(crate) struct ThreadRecord {
    pub(crate) object: ObjectRef,
    pub(crate) join: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct ExitState {
    /// Set when the process begins to exit; the first code wins.
    code: Option<u32>,
    /// How many threads were abandoned when it ended; set once it has.
    abandoned: Option<usize>,
}

#[derive(Default)]
struct Tls {
    allocated: Vec<bool>,
    values: HashMap<(u32, u32), u64>,
}

/// A dedicated wake mechanism for a thread's window-message-queue wait
/// (`GetMessage`/`PeekMessage`'s shared polling helper, and `SendMessage`'s
/// reply-wait), kept separate from `Dispatcher`'s own lock on purpose.
///
/// Every poster of a window message (`InvalidateRect`, `SetTimer`/
/// `KillTimer`, keyboard/mouse input delivery, `PostMessage`, ...) used to
/// go through `Dispatcher::locked`, because that is what the message pump's
/// wait (`Dispatcher::wait_for_until`) was blocked on -- a single lock and
/// condition variable shared with every *unrelated* kernel-object
/// operation in the process (events, mutexes, semaphores). A live call-site
/// breakdown of a RootsMagic 12 session found this the largest single
/// remaining consumer of the dispatcher's global lock once critical
/// sections, SRW locks and Event had their own fixes: an `InvalidateRect`
/// in one thread and a completely unrelated `Event::set()` in another still
/// serialized against each other, because both funneled through the same
/// lock to reach the same condition variable.
///
/// `signal`/`wait_until` mirror `Dispatcher::locked`/`wait_for_until`'s
/// exact shapes (lock, mutate, drop, notify; and the condition-recheck
/// loop with a deadline and a shutdown check), so every caller on both
/// sides -- every poster, and the two `wait_for_until` call sites in
/// `window.rs` -- can switch to this with no change in behavior beyond
/// which lock they share contention with.
pub(crate) struct MessageSignal {
    lock: Mutex<()>,
    changed: Condvar,
    shutdown: AtomicBool,
    // How many threads are inside `self.changed.wait`/`wait_timeout` right
    // now. A live futex profile found `notify_all` the dominant source of
    // futex calls in the whole process (~13000 calls in one run) despite
    // genuine parks being rare (~850 in the same run) -- `notify_all`
    // issues a real FUTEX_WAKE even with nobody to wake. Incremented only
    // while this signal's own lock is held, immediately before releasing it
    // to park, and decremented only after re-acquiring it on wake: any
    // thread `signal` could possibly need to wake has already incremented
    // this before it could have released the lock for `signal` to acquire,
    // so reading it after `signal` drops its own guard cannot see a stale
    // zero while a real waiter is parked -- just skips the syscall when
    // nobody could have missed it.
    waiters: AtomicUsize,
}

impl MessageSignal {
    fn new() -> Self {
        Self {
            lock: Mutex::new(()),
            changed: Condvar::new(),
            shutdown: AtomicBool::new(false),
            waiters: AtomicUsize::new(0),
        }
    }

    /// Runs `change` under this signal's own lock, then wakes every thread
    /// waiting on it, if any are.
    pub(crate) fn signal<R>(&self, change: impl FnOnce() -> R) -> R {
        let guard = self.lock.lock().expect("message signal mutex");
        let result = change();
        drop(guard);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            self.changed.notify_all();
        }
        result
    }

    /// Blocks until `condition` holds, `deadline` passes, or the process
    /// shuts down. `condition` runs with this signal's lock held, exactly
    /// as `Dispatcher::wait_for_until` documents for its own `condition`.
    pub(crate) fn wait_until(
        &self,
        condition: impl Fn() -> bool,
        deadline: Option<Instant>,
    ) -> WaitOutcome {
        let mut guard = self.lock.lock().expect("message signal mutex");
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return WaitOutcome::Shutdown;
            }
            if condition() {
                return WaitOutcome::Signaled(0);
            }
            guard = match deadline {
                None => {
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    let guard = self.changed.wait(guard).expect("message signal mutex");
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    guard
                }
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return WaitOutcome::Timeout;
                    }
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    let guard = self
                        .changed
                        .wait_timeout(guard, deadline - now)
                        .expect("message signal mutex")
                        .0;
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    guard
                }
            };
        }
    }

    /// Every blocked `wait_until` returns `Shutdown`, now and from here on
    /// -- the counterpart to `Dispatcher::shutdown`, called alongside it.
    fn shutdown(&self) {
        let guard = self.lock.lock().expect("message signal mutex");
        self.shutdown.store(true, Ordering::SeqCst);
        drop(guard);
        self.changed.notify_all();
    }

    /// Undoes [`MessageSignal::shutdown`], the counterpart to
    /// `Dispatcher::restart`, called alongside it.
    fn restart(&self) {
        let _guard = self.lock.lock().expect("message signal mutex");
        self.shutdown.store(false, Ordering::SeqCst);
    }
}

/// The state the built-in behaviors share: one process's address space,
/// heaps, kernel objects, handle table, threads and thread-local storage.
/// Created by [`builtin_registry`](crate::builtin_registry), one per
/// registry, so separate registries are separate processes.
pub(crate) struct ProcessState<'h, H: Host> {
    pub(crate) host: &'h H,
    pub(crate) space: Arc<VirtualSpace<'h, H>>,
    pub(crate) heaps: Heaps<'h, H>,
    pub(crate) objects: Arc<ObjectManager>,
    pub(crate) handles: HandleTable,
    /// Active `FindFirstFile` searches: opaque handle -> sorted entries and
    /// the next entry index (the first entry is returned by FindFirstFile).
    pub(crate) file_searches: Mutex<HashMap<u64, (Vec<(String, bool, u64, bool)>, usize)>>,
    pub(crate) next_file_search: AtomicU64,
    pub(crate) dispatcher: Arc<Dispatcher>,
    pub(crate) message_signal: Arc<MessageSignal>,
    /// The process and its main thread as objects. The process holds these
    /// references itself; a pseudo-handle resolves to them.
    process: ObjectRef,
    main_thread: ObjectRef,
    /// The other threads, by id.
    pub(crate) threads: Mutex<HashMap<u32, ThreadRecord>>,
    pub(crate) next_thread_id: AtomicU32,
    log: KernelLog,
    /// Which host directory each drive letter is.
    pub(crate) namespace: Namespace,
    /// The process's current directory, as a Windows path.
    pub(crate) cwd: Mutex<WinCwd>,
    /// `GetStdHandle`'s answers for input, output and error: the handle
    /// values guest code holds (0 when unset).
    pub(crate) std_handles: Mutex<[u64; 3]>,
    tls: Mutex<Tls>,
    recorder: Mutex<Option<FlightRecorder>>,
    exit: Mutex<ExitState>,
    started: Instant,
    /// The process's command line, exactly as `tequila run` was given it
    /// (the image path, then any arguments after `--`). Windows hands a
    /// process the same text it was invoked with, unparsed; splitting it
    /// into words is the caller's job, not the kernel's.
    pub(crate) command_line: String,
    pub(crate) image_path: String,
    /// The process environment block, once made.
    peb: Mutex<Option<usize>>,
    /// Where `command_line` has been copied for `GetCommandLineA`/`W`, on
    /// the process heap, the first time each is asked for (ANSI, wide).
    /// Windows makes the same promise: one buffer, valid for the life of
    /// the process, returned again on every later call.
    command_line_ptrs: Mutex<(Option<u64>, Option<u64>)>,
    /// The process's registry: begins with nothing in it but the five
    /// predefined roots (`tequila_registry::Registry::new`'s own doc
    /// comment). One per process, like everything else here.
    pub(crate) registry: WindowsRegistry,
    /// The process's environment variables: keyed by lowercase name (they
    /// are case-insensitive, like path names), holding the as-set name and
    /// the value. Begins with whatever `tequila run --env` gave it —
    /// nothing, by default, rather than a synthesized `PATH`/`TEMP`/
    /// `SystemRoot` a real process would inherit from its parent; see
    /// docs/BEHAVIOR_LEDGER.md.
    environment: Mutex<HashMap<String, (String, String)>>,
    /// Window classes, windows and each thread's message queue. Never
    /// locked while guest code runs (a window procedure may call straight
    /// back in); when taken together with the dispatcher's lock, the
    /// dispatcher's is taken first.
    pub(crate) windows: Mutex<WindowSystem>,
    pub(crate) registered_messages: Mutex<(HashMap<String, u32>, u32)>,
    pub(crate) window_properties: Mutex<HashMap<(u64, String), u64>>,
    pub(crate) accelerators: Mutex<super::accelerator::Tables>,
    pub(crate) menus: Mutex<tequila_window::Menus>,
    pub(crate) menu_ui: Mutex<std::collections::HashMap<u64, super::menu_ui::Interaction>>,
    pub(crate) tracked_menus: Mutex<std::collections::HashMap<u64, u64>>,
    pub(crate) tracked_results: Mutex<std::collections::HashMap<u64, Option<u32>>>,
    /// Where top-level windows' pixels are shown.
    pub(crate) display: Arc<dyn DisplayHost>,
    /// Each top-level window's surface and the bitmap it is drawn into, by
    /// window handle.
    pub(crate) surfaces: Mutex<HashMap<u64, TopSurface>>,
    /// Device contexts and brushes.
    pub(crate) gdi: Mutex<GdiObjects>,
    /// What each live dialog box is doing (see `dialog.rs`).
    pub(super) dialogs: Mutex<HashMap<u64, super::dialog::DialogInfo>>,
    /// A window's own scroll bar being used with the mouse: the window and
    /// which bar (see `winbars.rs`).
    pub(super) nc_scroll: Mutex<Option<(u64, usize)>>,
    /// What each standard control remembers (see `controls.rs`).
    pub(super) controls: Mutex<HashMap<u64, super::controls::ControlState>>,
    /// In-memory structured storage objects and their open streams.
    pub(super) storage: Mutex<super::storage::StorageState>,
    /// What the display host has reported and no guest thread has acted on
    /// yet (see behaviors/place.rs).
    pub(crate) host_events: HostEvents,
    /// The process's modules, the executable first: what `GetModuleHandle`
    /// and resource lookups search.
    pub(crate) modules: Mutex<Vec<crate::registry::ModuleInfo>>,
    /// Where an application DLL `LoadLibrary` cannot already find among
    /// `modules` comes from, when it is asked to load one at run time
    /// (TQ68). The static loader (`entry.rs`) has already mapped what the
    /// image imports before any of this runs; this is only consulted for a
    /// name nothing so far has heard of.
    pub(crate) provider: Arc<dyn ModuleProvider + Send + Sync>,
    /// Owning mappings for successful dynamic loads; released after detach.
    pub(crate) dynamic_modules: Mutex<Vec<Loaded<'h, H>>>,
    pub(crate) initialized_modules: Mutex<Vec<u64>>,
    pub(crate) module_lifetimes: Mutex<super::library::Lifetimes>,
    pub(crate) loader_gate: super::library::LoaderGate,
    /// Every critical section a guest has initialized, by the guest address
    /// of its `CRITICAL_SECTION` structure (TQ69): Tequila keeps none of
    /// that structure's own layout, only this table. See `behaviors/critsec.rs`.
    pub(crate) critical_sections: RwLock<std::collections::HashMap<u64, Arc<KernelMutex>>>,
    pub(crate) srw_locks: RwLock<std::collections::HashMap<u64, Arc<KernelMutex>>>,
    pub(crate) fls_callbacks: Mutex<HashMap<u32, u64>>,
    pub(crate) initialized_once: Mutex<std::collections::HashSet<usize>>,
    /// Host wait state for opaque guest CONDITION_VARIABLE structures.
    pub(crate) condition_variables: Mutex<HashMap<u64, Arc<GuestConditionVariable>>>,
    /// Guest address of Tequila's minimal software Direct2D/DirectWrite COM
    /// objects. The backing pages belong to `space` for the process lifetime.
    pub(crate) graphics_objects: Mutex<Option<usize>>,
    /// Guest-side IDirect3D9 object used by RootsMagic's renderer probes.
    pub(crate) d3d9_object: Mutex<Option<usize>>,
    /// Guest-side IDirect3DDevice9 object, by the top-level window (`hwnd`)
    /// it was created for. Real D3D9 apps create one device per window they
    /// render to; sharing a single device (and its render state, see
    /// `d3d9_render`) across windows left a second window's draws using the
    /// first window's leftover bindings — confirmed live as a blank Edit
    /// Person dialog.
    pub(crate) d3d9_devices: Mutex<HashMap<u64, usize>>,
    /// Guest-side ID3D10Device/ID3D10Device1 object: a single shared
    /// instance is enough since, unlike D3D9, nothing here renders through
    /// it yet (see `d3d10_device` in `graphics.rs`).
    pub(crate) d3d10_device: Mutex<Option<usize>>,
    /// Guest ID3D11Device and immediate-context objects, created together by
    /// D3D11CreateDevice. They back RootsMagic's Edit Person renderer.
    pub(crate) d3d11_objects: Mutex<Option<(usize, usize)>>,
    /// Guest D3D11 resources and their directly mapped software backing.
    pub(crate) d3d11_resources: Mutex<HashMap<usize, super::graphics::D3d11Resource>>,
    /// Current immediate-context bindings for the D3D11 software renderer.
    pub(crate) d3d11_render: Mutex<HashMap<usize, super::graphics::D3d11RenderState>>,
    pub(crate) d3d11_views: Mutex<HashMap<usize, super::graphics::D3d11View>>,
    pub(crate) d3d11_children: Mutex<HashMap<usize, super::graphics::D3d11Child>>,
    /// Stable host dispatch entries used by the guest-side graphics COM objects.
    pub(crate) graphics_entries: Mutex<Vec<Box<ImportEntry<'h>>>>,
    pub(crate) graphics_brush_count: AtomicU32,
    /// Interned DirectWrite text formats, keyed by their modeled attributes.
    pub(crate) graphics_text_formats: Mutex<HashMap<(u32, u32, u32, u32), usize>>,
    /// Number of DirectWrite text layout objects allocated in the graphics arena.
    pub(crate) graphics_text_layout_count: AtomicU32,
    /// Interned DirectWrite text layouts, keyed by their modeled content and constraints.
    pub(crate) graphics_text_layouts: Mutex<HashMap<super::graphics::TextLayoutKey, usize>>,
    /// Number of unique interned DirectWrite glyph analysis objects allocated.
    pub(crate) graphics_glyph_analysis_count: AtomicU32,
    /// Arguments retained by IDWriteGlyphRunAnalysis stand-ins.
    pub(crate) graphics_glyph_analyses: Mutex<HashMap<usize, super::graphics::GlyphAnalysis>>,
    /// Stable glyph analysis objects keyed by the complete modeled run input.
    pub(crate) graphics_glyph_analysis_keys:
        Mutex<HashMap<super::graphics::GlyphAnalysisKey, usize>>,
    pub(crate) graphics_bitmaps: Mutex<HashMap<usize, super::graphics::D2dBitmap>>,
    pub(crate) graphics_bitmap_count: AtomicU32,
    /// Object addresses reclaimed from a released, unreferenced bitmap
    /// (see `reclaim_unreferenced_d2d_bitmaps`), ready for `CreateBitmap`
    /// to reuse once `graphics_bitmap_count`'s fixed-size array is full.
    pub(crate) graphics_bitmap_free_slots: Mutex<Vec<usize>>,
    /// Each Direct2D render target's DPI (`SetDpi`), by its guest object
    /// pointer. A target with no entry uses the host's real DPI: real
    /// `CreateHwndRenderTarget` defaults to the system DPI until `SetDpi` is
    /// called, and Tequila's "system" is the host's real DPI everywhere
    /// else, so an untouched target stays consistent with it.
    pub(crate) graphics_target_dpi: Mutex<HashMap<usize, f32>>,
    /// Each Direct2D render target's transform (`SetTransform`), by its
    /// guest object pointer, as the 6 `D2D1_MATRIX_3X2_F` floats
    /// (`m11, m12, m21, m22, dx, dy`). A target with no entry uses the
    /// identity matrix, matching real Direct2D's default. Only `m11` (the
    /// uniform scale) is honored elsewhere; Tequila has no real
    /// rotate/skew/translate transform support.
    pub(crate) graphics_target_transform: Mutex<HashMap<usize, [f32; 6]>>,
    /// Created D3D9 resources' backing memory, by guest object pointer.
    pub(crate) d3d9_resources: Mutex<HashMap<usize, super::graphics::D3d9Resource>>,
    /// Parsed `D3DVERTEXELEMENT9` arrays from `CreateVertexDeclaration`, by
    /// the guest vertex declaration object pointer.
    pub(crate) d3d9_decls: Mutex<HashMap<usize, Vec<super::graphics::D3d9VertexElement>>>,
    /// Each D3D9 device's current drawing state, by its guest object
    /// pointer (see `d3d9_devices`).
    pub(crate) d3d9_render: Mutex<HashMap<usize, super::graphics::D3d9RenderState>>,
    /// Input method contexts associated with top-level windows.
    pub(crate) imm_contexts: Mutex<HashMap<u64, u64>>,
    pub(crate) global_atoms: Mutex<GlobalAtoms>,
    pub(crate) clipboard_formats: Mutex<ClipboardFormats>,
    pub(crate) clipboard: Mutex<Clipboard>,
    pub(crate) file_mappings: Mutex<HashMap<u64, usize>>,
    pub(crate) mapped_views: Mutex<HashMap<usize, (usize, usize)>>,
    /// The stub address of each implemented system symbol, by (DLL, function).
    pub(crate) symbols: Mutex<std::collections::HashMap<(String, String), u64>>,
    /// The shape each window was given with `SetWindowRgn`.
    pub(crate) window_regions: Mutex<std::collections::HashMap<u64, tequila_gdi::Region>>,
    /// Exception handling: the unhandled-exception filter and vectored handlers.
    pub(crate) seh: Mutex<Seh>,
    /// The modules' TLS templates.
    pub(crate) tls_modules: Mutex<Vec<crate::tls::TlsModule>>,
    /// Live TEB addresses and their stable image-TLS arrays. Lock after tls_modules.
    thread_blocks: Mutex<std::collections::HashMap<usize, usize>>,
    /// `SetCursor`'s cursor: the arrow to begin with.
    pub(crate) cursor: Mutex<u64>,
    /// The PEB's loader list (TQ80): `PEB_LDR_DATA`'s address, once the PEB
    /// exists, and each of `modules`' `LDR_DATA_TABLE_ENTRY` addresses, in
    /// the same order. An already-published module keeps its entry's
    /// address for the life of the process; [`Self::sync_ldr`] only adds
    /// entries for modules appended since, then relinks the lists.
    ldr: Mutex<LdrState>,
}

/// A guest `CONDITION_VARIABLE`'s host-side state, matching the shape of
/// real Wine/Windows's own `RTL_CONDITION_VARIABLE` implementation (see
/// `dlls/ntdll/sync.c`'s `RtlWakeConditionVariable`/
/// `RtlSleepConditionVariableCS`: a generation counter bumped on every
/// wake, compared against a snapshot taken before a wait begins, backed by
/// a raw futex-style wait-on-address) instead of a `std::sync::Condvar`
/// (pthread's `pthread_cond_wait`, which needs more syscalls per wake
/// cycle: it has to coordinate releasing and reacquiring its paired mutex
/// around the actual block, on top of the block itself). A live capture of
/// a RootsMagic 12 maximize/relayout burst found condition-variable
/// activity landing on exactly one heap-allocated `Mutex`+`Condvar` pair,
/// dominating the whole process's futex cost -- this is that fix.
pub(crate) struct GuestConditionVariable {
    generation: AtomicU64,
    waiters: Mutex<Vec<OsThread>>,
}

impl GuestConditionVariable {
    pub(crate) fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            waiters: Mutex::new(Vec::new()),
        }
    }

    /// The current generation, to pass to `wait` later. Call this *before*
    /// releasing the critical section/SRW lock `SleepConditionVariableCS`/
    /// `SleepConditionVariableSRW` temporarily gives up -- real usage only
    /// ever signals a condition variable while holding that same lock, so
    /// capturing the generation before releasing it (matching Wine's own
    /// `RtlSleepConditionVariableCS` ordering exactly) guarantees any wake
    /// that could possibly be meant for this wait happens strictly after
    /// the snapshot, not before it.
    pub(crate) fn snapshot(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Blocks until a wake changes the generation past `seen`, or
    /// `timeout` elapses. Returns `true` if woken, `false` if timed out.
    /// Registers in the waiter list *before* its own re-check of the
    /// generation (the same register-before-recheck pattern
    /// `KernelMutex::enter_blocking` uses, for the same reason: a wake
    /// that completes entirely between the snapshot and the registration
    /// is still caught by this re-check, and a wake from the point of
    /// registration onward is guaranteed to find this thread already
    /// listed, so there is no window where a wake can be issued and then
    /// missed).
    pub(crate) fn wait(&self, seen: u64, timeout: Option<Duration>) -> bool {
        let me = thread::current();
        self.waiters.lock().expect("cv waiters").push(me.clone());
        let unsubscribe = || {
            self.waiters
                .lock()
                .expect("cv waiters")
                .retain(|t| t.id() != me.id());
        };
        if self.generation.load(Ordering::Acquire) != seen {
            unsubscribe();
            return true;
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        let woken = loop {
            match deadline {
                None => thread::park(),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break false;
                    }
                    thread::park_timeout(deadline - now);
                }
            }
            if self.generation.load(Ordering::Acquire) != seen {
                break true;
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break false;
            }
        };
        unsubscribe();
        woken
    }

    /// Wakes one waiting thread, if any -- `WakeConditionVariable`.
    /// Which one is unspecified, matching the real API's own contract
    /// (only "at least one" is documented); a thread this doesn't reach
    /// correctly keeps waiting for a future wake, exactly as real Windows
    /// does for the same case.
    pub(crate) fn wake_one(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        if let Some(thread) = self.waiters.lock().expect("cv waiters").pop() {
            thread.unpark();
        }
    }

    /// Wakes every waiting thread -- `WakeAllConditionVariable`.
    pub(crate) fn wake_all(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        for thread in std::mem::take(&mut *self.waiters.lock().expect("cv waiters")) {
            thread.unpark();
        }
    }
}

#[derive(Default)]
pub(crate) struct GlobalAtoms {
    pub(crate) by_name: HashMap<String, u16>,
    pub(crate) by_atom: HashMap<u16, (String, u16)>,
    pub(crate) next: u16,
}

#[derive(Default)]
pub(crate) struct ClipboardFormats {
    pub(crate) by_name: HashMap<String, u16>,
    pub(crate) by_format: HashMap<u16, String>,
    pub(crate) next: u16,
}

#[derive(Default)]
pub(crate) struct Clipboard {
    pub(crate) open_thread: Option<u32>,
    pub(crate) open_count: u32,
    pub(crate) open_window: u64,
    pub(crate) owner: u64,
    pub(crate) data: std::collections::BTreeMap<u32, u64>,
}

#[derive(Default)]
struct LdrState {
    data: Option<u64>,
    entries: Vec<u64>,
}

/// Process-wide exception handling settings.
#[derive(Default)]
pub(crate) struct Seh {
    /// `SetUnhandledExceptionFilter`'s filter, 0 for none.
    pub(crate) filter: u64,
    /// Vectored handlers as (cookie, handler), first to be called first.
    pub(crate) vectored: Vec<(u64, u64)>,
    pub(crate) next_cookie: u64,
}

impl<'h, H: Host> ProcessState<'h, H> {
    pub(crate) fn new(
        host: &'h H,
        namespace: Namespace,
        current_directory: Option<WinCwd>,
        command_line: String,
        image_path: String,
        environment: Vec<(String, String)>,
        display: Arc<dyn DisplayHost>,
        provider: Arc<dyn ModuleProvider + Send + Sync>,
    ) -> Self {
        let space = Arc::new(VirtualSpace::new(host));
        let log = KernelLog::new();
        let objects = ObjectManager::new(log.clone());
        let dispatcher = objects.dispatcher();
        // The display host reports on its own thread: queue what it says,
        // and wake whoever waits on a message queue to act on it.
        let host_events: HostEvents = Arc::default();
        let message_signal = Arc::new(MessageSignal::new());
        let (queue, wake) = (host_events.clone(), message_signal.clone());
        display.set_event_handler(Arc::new(move |surface, event| {
            wake.signal(|| {
                queue
                    .lock()
                    .expect("host events mutex")
                    .push_back((surface, event))
            });
        }));
        let process = objects.create(Arc::new(Process::new(PROCESS_ID, dispatcher.clone())));
        let main_thread = objects.create(Arc::new(Thread::new(MAIN_THREAD_ID, dispatcher.clone())));
        let handles = HandleTable::windows(log.clone());

        // The standard streams are the first handles a process has, and
        // inheritable, as they are for a console program.
        let mut std_handles = [0u64; 3];
        for (slot, (which, name)) in [
            (Stdio::In, "CONIN$"),
            (Stdio::Out, "CONOUT$"),
            (Stdio::Err, "CONOUT$"),
        ]
        .into_iter()
        .enumerate()
        {
            let file = objects.create(Arc::new(File::new(host.stdio(which), false, name)));
            std_handles[slot] = handles.insert(
                file,
                STD_ACCESS,
                HandleAttributes {
                    inherit: true,
                    protect_from_close: false,
                },
            );
        }

        let cwd = current_directory
            .unwrap_or_else(|| WinCwd::root(namespace.first_drive().unwrap_or('C')));
        Self {
            host,
            heaps: Heaps::new(host, space.clone()),
            space,
            objects,
            handles,
            file_searches: Mutex::new(HashMap::new()),
            next_file_search: AtomicU64::new(0x7000_0000_0000_0000),
            dispatcher,
            message_signal,
            process,
            main_thread,
            threads: Mutex::new(HashMap::new()),
            next_thread_id: AtomicU32::new(MAIN_THREAD_ID + 4),
            log,
            namespace,
            cwd: Mutex::new(cwd),
            std_handles: Mutex::new(std_handles),
            tls: Mutex::new(Tls::default()),
            recorder: Mutex::new(None),
            exit: Mutex::new(ExitState::default()),
            started: Instant::now(),
            command_line,
            image_path,
            peb: Mutex::new(None),
            command_line_ptrs: Mutex::new((None, None)),
            registry: WindowsRegistry::new(),
            environment: Mutex::new(
                environment
                    .into_iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), (name, value)))
                    .collect(),
            ),
            windows: Mutex::new({
                let mut ws = WindowSystem::new();
                super::dialog::register_class(&mut ws);
                super::controls::register_classes(&mut ws);
                let (w, h) = display.screen_size();
                ws.set_screen(w, h);
                ws.set_dpi(display.dpi());
                ws
            }),
            host_events,
            registered_messages: Mutex::new((HashMap::new(), 0xC000)),
            window_properties: Mutex::new(HashMap::new()),
            cursor: Mutex::new(super::query::FIRST_CURSOR),
            modules: Mutex::new(Vec::new()),
            provider,
            dynamic_modules: Mutex::new(Vec::new()),
            initialized_modules: Mutex::new(Vec::new()),
            module_lifetimes: Mutex::new(super::library::Lifetimes::default()),
            loader_gate: super::library::LoaderGate::default(),
            critical_sections: RwLock::new(HashMap::new()),
            srw_locks: RwLock::new(HashMap::new()),
            fls_callbacks: Mutex::new(HashMap::new()),
            initialized_once: Mutex::new(std::collections::HashSet::new()),
            condition_variables: Mutex::new(HashMap::new()),
            graphics_objects: Mutex::new(None),
            d3d9_object: Mutex::new(None),
            d3d9_devices: Mutex::new(HashMap::new()),
            d3d10_device: Mutex::new(None),
            d3d11_objects: Mutex::new(None),
            d3d11_resources: Mutex::new(HashMap::new()),
            d3d11_render: Mutex::new(HashMap::new()),
            d3d11_views: Mutex::new(HashMap::new()),
            d3d11_children: Mutex::new(HashMap::new()),
            graphics_entries: Mutex::new(Vec::new()),
            graphics_brush_count: AtomicU32::new(0),
            graphics_text_formats: Mutex::new(HashMap::new()),
            graphics_text_layout_count: AtomicU32::new(0),
            graphics_text_layouts: Mutex::new(HashMap::new()),
            graphics_glyph_analysis_count: AtomicU32::new(0),
            graphics_glyph_analyses: Mutex::new(HashMap::new()),
            graphics_glyph_analysis_keys: Mutex::new(HashMap::new()),
            graphics_bitmaps: Mutex::new(HashMap::new()),
            graphics_bitmap_count: AtomicU32::new(0),
            graphics_bitmap_free_slots: Mutex::new(Vec::new()),
            graphics_target_dpi: Mutex::new(HashMap::new()),
            graphics_target_transform: Mutex::new(HashMap::new()),
            d3d9_resources: Mutex::new(HashMap::new()),
            d3d9_decls: Mutex::new(HashMap::new()),
            d3d9_render: Mutex::new(HashMap::new()),
            imm_contexts: Mutex::new(HashMap::new()),
            global_atoms: Mutex::new(GlobalAtoms {
                by_name: HashMap::new(),
                by_atom: HashMap::new(),
                next: 0xC000,
            }),
            clipboard_formats: Mutex::new(ClipboardFormats {
                by_name: HashMap::new(),
                by_format: HashMap::new(),
                next: 0xC000,
            }),
            clipboard: Mutex::new(Clipboard::default()),
            file_mappings: Mutex::new(HashMap::new()),
            mapped_views: Mutex::new(HashMap::new()),
            symbols: Mutex::new(std::collections::HashMap::new()),
            tls_modules: Mutex::new(Vec::new()),
            thread_blocks: Mutex::new(std::collections::HashMap::new()),
            seh: Mutex::new(Seh::default()),
            window_regions: Mutex::new(std::collections::HashMap::new()),
            accelerators: Mutex::new(super::accelerator::Tables::default()),
            menus: Mutex::new(tequila_window::Menus::default()),
            menu_ui: Mutex::new(std::collections::HashMap::new()),
            tracked_menus: Mutex::new(std::collections::HashMap::new()),
            tracked_results: Mutex::new(std::collections::HashMap::new()),
            display,
            surfaces: Mutex::new(HashMap::new()),
            gdi: Mutex::new(GdiObjects::default()),
            dialogs: Mutex::new(HashMap::new()),
            controls: Mutex::new(HashMap::new()),
            storage: Mutex::new(super::storage::StorageState::default()),
            nc_scroll: Mutex::new(None),
            ldr: Mutex::new(LdrState::default()),
        }
    }

    // ---- per-thread last error --------------------------------------------

    pub(crate) fn set_last_error(&self, code: u32) {
        guest_thread::set_last_error(code);
    }

    pub(crate) fn last_error(&self) -> u32 {
        guest_thread::last_error()
    }

    // ---- the command line ---------------------------------------------------

    /// The guest address of the command line, encoded as `wide` asks for;
    /// allocated on the process heap the first time either encoding is
    /// asked for, and the same address every time after.
    pub(crate) fn command_line_ptr(&self, wide: bool) -> Result<u64, HeapError> {
        let mut ptrs = self.command_line_ptrs.lock().expect("command line mutex");
        let slot = if wide { &mut ptrs.1 } else { &mut ptrs.0 };
        if let Some(ptr) = *slot {
            return Ok(ptr);
        }
        let bytes: Vec<u8> = if wide {
            self.command_line
                .encode_utf16()
                .chain(std::iter::once(0u16))
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            self.command_line
                .chars()
                .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                .chain(std::iter::once(0u8))
                .collect()
        };
        let heap = self.heaps.process_heap()?;
        let ptr = self.heaps.alloc(heap, bytes.len(), false)?;
        self.host
            .write(ptr, &bytes)
            .expect("a block this heap just allocated is guest-writable");
        *slot = Some(ptr as u64);
        Ok(ptr as u64)
    }

    // ---- environment variables ----------------------------------------------

    /// The value of `name` (case-insensitive), if it is set.
    pub(crate) fn env_get(&self, name: &str) -> Option<String> {
        self.environment
            .lock()
            .expect("environment mutex")
            .get(&name.to_ascii_lowercase())
            .map(|(_, value)| value.clone())
    }

    /// Sets `name` to `value`, or, with `None`, removes it (documented:
    /// `SetEnvironmentVariable` with a `NULL` value deletes the variable).
    /// Returns whether it was already set; `SetEnvironmentVariable` reports
    /// success either way (see docs/BEHAVIOR_LEDGER.md).
    pub(crate) fn env_set(&self, name: &str, value: Option<&str>) -> bool {
        let mut env = self.environment.lock().expect("environment mutex");
        let key = name.to_ascii_lowercase();
        match value {
            Some(value) => {
                env.insert(key, (name.to_string(), value.to_string()));
                true
            }
            None => env.remove(&key).is_some(),
        }
    }

    /// Every variable, as `(as-set name, value)`, in a fixed order (sorted
    /// by lowercase name): what `GetEnvironmentStrings` hands back is a
    /// snapshot, and a deterministic one makes it testable.
    pub(crate) fn env_snapshot(&self) -> Vec<(String, String)> {
        let env = self.environment.lock().expect("environment mutex");
        let mut keys: Vec<&String> = env.keys().collect();
        keys.sort();
        keys.into_iter().map(|k| env[k].clone()).collect()
    }

    // ---- objects for pseudo-handles ----------------------------------------

    /// The object for the calling guest thread.
    pub(crate) fn current_thread_ref(&self) -> ObjectRef {
        let id = guest_thread::current_id();
        if id != MAIN_THREAD_ID {
            if let Some(record) = self.threads.lock().expect("threads mutex").get(&id) {
                return record.object.clone();
            }
        }
        self.main_thread.clone()
    }

    /// What a handle value refers to: a pseudo-handle stands for the
    /// process or the *calling thread* itself, anything else is looked up in
    /// the table. `None` if it is neither.
    pub(crate) fn resolve(&self, value: u64) -> Option<Resolved> {
        let object = match self.handles.pseudo(value) {
            Some(Pseudo::CurrentProcess) => self.process.clone(),
            Some(Pseudo::CurrentThread) => self.current_thread_ref(),
            None => return self.handles.get(value).ok(),
        };
        Some(Resolved {
            object,
            access: PSEUDO_ACCESS,
            attributes: Default::default(),
        })
    }

    /// Whether `value` designates this process (its pseudo-handle, or a
    /// real handle to its process object).
    pub(crate) fn is_this_process(&self, value: u64) -> bool {
        self.resolve(value)
            .is_some_and(|r| r.object.same_object(&self.process))
    }

    pub(crate) fn process_ref(&self) -> ObjectRef {
        self.process.clone()
    }

    // ---- telemetry -----------------------------------------------------------

    /// The object-layer events the calling thread caused since its last
    /// call, as telemetry.
    pub(crate) fn drain_telemetry(&self) -> Vec<Telemetry> {
        self.log.drain().iter().map(telemetry_of).collect()
    }

    /// Records an event attributed to the calling guest thread; `None` if
    /// nothing is being recorded.
    pub(crate) fn emit(
        &self,
        behavior: &str,
        parent: Option<EventId>,
        arguments: serde_json::Value,
        result: serde_json::Value,
    ) -> Option<EventId> {
        let recorder = self.recorder.lock().expect("recorder mutex").clone()?;
        let id = recorder.next_event_id();
        let mut event = EventBuilder::new(
            id,
            std::process::id(),
            u64::from(guest_thread::current_id()),
            "tequila-runtime",
            behavior,
        )
        .arguments(arguments)
        .result(result);
        if let Some(parent) = parent {
            event = event.parent(parent);
        }
        recorder.record(event.build());
        Some(id)
    }

    /// A little-endian `u32` at a guest address.
    pub(crate) fn host_u32(&self, address: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.host.read(address as usize, &mut b).ok()?;
        Some(u32::from_le_bytes(b))
    }

    /// The run's flight recorder, if one is attached, for code that needs
    /// its own reference rather than only [`Self::emit`]'s convenience.
    pub(crate) fn recorder(&self) -> Option<FlightRecorder> {
        self.recorder.lock().expect("recorder mutex").clone()
    }

    /// Publishes patched modules before their attach callbacks and updates
    /// the fault ranges and PEB loader lists alongside module lookup.
    pub(crate) fn append_modules(&self, new: Vec<crate::registry::ModuleInfo>) {
        let mut modules = self.modules.lock().expect("modules mutex");
        modules.extend(new);
        if let Some(&entry) = self.symbols.lock().expect("symbols mutex").get(&(
            super::seh::FAULT_DLL.to_string(),
            super::seh::FAULT_FUNCTION.to_string(),
        )) {
            let ranges: Vec<(u64, u64)> = modules
                .iter()
                .map(|m| (m.base, m.base + m.size as u64))
                .collect();
            self.host.deliver_faults(&ranges, entry);
        }
        self.sync_ldr(&modules);
    }

    pub(crate) fn module_initialized(&self, base: u64) {
        let mut order = self
            .initialized_modules
            .lock()
            .expect("initialized modules mutex");
        if !order.contains(&base) {
            order.push(base);
        }
    }

    /// Removes an unloaded or failed batch without disturbing modules published
    /// by nested loads or the loader-entry addresses of surviving modules.
    pub(crate) fn remove_modules(&self, bases: &[u64]) {
        let mut removed_entries = Vec::new();
        {
            let mut modules = self.modules.lock().expect("modules mutex");
            let mut ldr = self.ldr.lock().expect("ldr mutex");
            let mut index = 0;
            ldr.entries.retain(|entry| {
                let keep = !bases.contains(&modules[index].base);
                index += 1;
                if !keep {
                    removed_entries.push(*entry);
                }
                keep
            });
            modules.retain(|m| !bases.contains(&m.base));
        }
        self.initialized_modules
            .lock()
            .expect("initialized modules mutex")
            .retain(|base| !bases.contains(base));
        self.append_modules(Vec::new());
        // Unlink before freeing loader records and their counted strings.
        if let Ok(heap) = self.heaps.process_heap() {
            for entry in removed_entries {
                for field in [LDR_ENTRY_FULL_NAME, LDR_ENTRY_BASE_NAME] {
                    let mut pointer = [0; 8];
                    if self
                        .host
                        .read((entry + field + 8) as usize, &mut pointer)
                        .is_ok()
                    {
                        let _ = self.heaps.free(heap, u64::from_le_bytes(pointer) as usize);
                    }
                }
                let _ = self.heaps.free(heap, entry as usize);
            }
        }
    }

    /// Replaces the process's whole module list: a fresh set right after
    /// the static loader maps everything (the executable first), or the
    /// empty list once the process is over. Keeps the fault-range
    /// extension and the PEB loader list (TQ80) in step with it, the same
    /// way [`Self::append_modules`] does for a run-time load.
    pub(crate) fn set_modules(&self, mut modules: Vec<crate::registry::ModuleInfo>) {
        if let Some(main) = modules.first_mut() {
            main.path = (!self.image_path.is_empty()).then(|| self.image_path.clone());
        }
        if modules.is_empty() {
            self.host.stop_delivering_faults();
        } else if let Some(&entry) = self.symbols.lock().expect("symbols mutex").get(&(
            super::seh::FAULT_DLL.to_string(),
            super::seh::FAULT_FUNCTION.to_string(),
        )) {
            let ranges: Vec<(u64, u64)> = modules
                .iter()
                .map(|m| (m.base, m.base + m.size as u64))
                .collect();
            self.host.deliver_faults(&ranges, entry);
        }
        self.sync_ldr(&modules);
        *self.modules.lock().expect("modules mutex") = modules;
    }

    // ---- the thread environment block ---------------------------------------

    /// The process environment block's address, made the first time it is
    /// asked for: on the process heap, zeroed, with the few fields programs
    /// read filled in (the image base, the process heap, the number of
    /// processors, the Windows version, and the startup parameters).
    fn peb(&self, image_base: u64) -> Option<usize> {
        let mut peb = self.peb.lock().expect("peb mutex");
        if let Some(address) = *peb {
            return Some(address);
        }
        let heap = self.heaps.process_heap().ok()?;
        // Published x64 winternl layout: parameters +0x60 ImagePathName,
        // +0x70 CommandLine. Keep the image buffer in the same allocation
        // as the PEB and parameters; the command line shares GetCommandLineW.
        let (image_length, image_capacity) = unicode_lengths(&self.image_path)?;
        let (command_length, command_capacity) = unicode_lengths(&self.command_line)?;
        let command = self.command_line_ptr(true).ok()?;
        let mut block = vec![0u8; 0x880 + usize::from(image_capacity)];
        let address = self.heaps.alloc(heap, block.len(), true).ok()?;
        let parameters = address + 0x800;
        let image = address + 0x880;
        block[0x20..0x28].copy_from_slice(&(parameters as u64).to_le_bytes());
        for (offset, length, capacity, buffer) in [
            (0x860, image_length, image_capacity, image as u64),
            (0x870, command_length, command_capacity, command),
        ] {
            block[offset..offset + 2].copy_from_slice(&length.to_le_bytes());
            block[offset + 2..offset + 4].copy_from_slice(&capacity.to_le_bytes());
            block[offset + 8..offset + 16].copy_from_slice(&buffer.to_le_bytes());
        }
        for (i, unit) in self.image_path.encode_utf16().enumerate() {
            block[0x880 + i * 2..0x882 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        block[0x10..0x18].copy_from_slice(&image_base.to_le_bytes());
        block[0x30..0x38].copy_from_slice(&(heap as u64).to_le_bytes());
        block[0xB8..0xBC].copy_from_slice(&1u32.to_le_bytes()); // NumberOfProcessors
        block[0x118..0x11C].copy_from_slice(&10u32.to_le_bytes()); // OSMajorVersion
        block[0x120..0x122].copy_from_slice(&19045u16.to_le_bytes()); // OSBuildNumber
        block[0x124..0x128].copy_from_slice(&2u32.to_le_bytes()); // OSPlatformId

        // PEB.Ldr (+0x18, just before ProcessParameters at the checked
        // +0x20): a PEB_LDR_DATA the loader list (TQ80) below fills in.
        let ldr_data = self.heaps.alloc(heap, LDR_DATA_SIZE, true).ok()?;
        block[0x18..0x20].copy_from_slice(&(ldr_data as u64).to_le_bytes());
        self.host.write(address, &block).ok()?;
        // Length and Initialized are the only PEB_LDR_DATA fields any known
        // consumer reads before walking its module lists.
        self.host
            .write(ldr_data, &(LDR_DATA_SIZE as u32).to_le_bytes())
            .ok()?;
        self.host.write(ldr_data + 4, &[1u8]).ok()?;
        self.ldr.lock().expect("ldr mutex").data = Some(ldr_data as u64);
        self.sync_ldr(&self.modules.lock().expect("modules mutex"));
        *peb = Some(address);
        Some(address)
    }

    /// Adds an `LDR_DATA_TABLE_ENTRY` for every module in `modules` beyond
    /// what the loader list already has an entry for, then relinks all
    /// three lists to match `modules`' order. Tequila does not track load
    /// order, memory order and initialization order separately, so all
    /// three lists end up in the same order — a documented simplification;
    /// see `docs/BEHAVIOR_LEDGER.md`'s TQ80 entry. A no-op before the PEB
    /// exists: [`Self::peb`] builds the list fresh, from whatever
    /// `modules` holds by then, the first time it is asked for.
    fn sync_ldr(&self, modules: &[crate::registry::ModuleInfo]) {
        let mut ldr = self.ldr.lock().expect("ldr mutex");
        let Some(data) = ldr.data else { return };
        let Ok(heap) = self.heaps.process_heap() else {
            return;
        };
        ldr.entries.truncate(modules.len());
        let made = ldr.entries.len();
        for module in &modules[made..] {
            match self.build_ldr_entry(heap, module) {
                Some(entry) => ldr.entries.push(entry),
                None => break,
            }
        }
        let entries = ldr.entries.clone();
        drop(ldr);
        for (offset, link_offset) in [
            (LDR_LOAD_ORDER, LDR_ENTRY_LOAD_LINKS),
            (LDR_MEMORY_ORDER, LDR_ENTRY_MEMORY_LINKS),
            (LDR_INIT_ORDER, LDR_ENTRY_INIT_LINKS),
        ] {
            self.link_circular(data + offset, &entries, link_offset);
        }
    }

    /// Allocates and fills in one module's `LDR_DATA_TABLE_ENTRY`. Its link
    /// fields are left zeroed here; [`Self::sync_ldr`]'s relinking pass
    /// sets them once the entry's final position in the lists is known.
    fn build_ldr_entry(&self, heap: usize, module: &crate::registry::ModuleInfo) -> Option<u64> {
        let entry = self.heaps.alloc(heap, LDR_ENTRY_SIZE, true).ok()? as u64;
        self.host
            .write(
                (entry + LDR_ENTRY_DLL_BASE) as usize,
                &module.base.to_le_bytes(),
            )
            .ok()?;
        self.host
            .write(
                (entry + LDR_ENTRY_ENTRY_POINT) as usize,
                &module.entry_point.to_le_bytes(),
            )
            .ok()?;
        self.host
            .write(
                (entry + LDR_ENTRY_SIZE_OF_IMAGE) as usize,
                &(module.size as u32).to_le_bytes(),
            )
            .ok()?;
        // A module without a filesystem identity (an application DLL its
        // provider cannot name, or an embedding with no image path) falls
        // back to the name Tequila does track, rather than an empty string.
        let full_name = module.path.clone().unwrap_or_else(|| module.name.clone());
        let base_name = full_name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full_name)
            .to_string();
        self.write_unicode_field(heap, entry, LDR_ENTRY_FULL_NAME, &full_name)?;
        self.write_unicode_field(heap, entry, LDR_ENTRY_BASE_NAME, &base_name)?;
        Some(entry)
    }

    /// Writes a counted, NUL-terminated UTF-16 string and its
    /// `UNICODE_STRING` header at `entry + field_offset`: the same shape
    /// [`Self::peb`] uses for the startup parameters.
    fn write_unicode_field(
        &self,
        heap: usize,
        entry: u64,
        field_offset: u64,
        text: &str,
    ) -> Option<()> {
        let (length, capacity) = unicode_lengths(text)?;
        let buffer = self.heaps.alloc(heap, usize::from(capacity), true).ok()? as u64;
        let mut units = Vec::with_capacity(usize::from(capacity));
        for unit in text.encode_utf16() {
            units.extend_from_slice(&unit.to_le_bytes());
        }
        units.extend_from_slice(&0u16.to_le_bytes());
        self.host.write(buffer as usize, &units).ok()?;
        let mut header = [0u8; 16];
        header[0..2].copy_from_slice(&length.to_le_bytes());
        header[2..4].copy_from_slice(&capacity.to_le_bytes());
        header[8..16].copy_from_slice(&buffer.to_le_bytes());
        self.host
            .write((entry + field_offset) as usize, &header)
            .ok()
    }

    /// Relinks one circular doubly-linked list (a `LIST_ENTRY` at `head`,
    /// and one embedded in each of `entries` at `link_offset`) so it holds
    /// exactly `entries`, in order. Every entry's link fields are
    /// rewritten, not only a new tail's, since Tequila does not track which
    /// entries changed; the result is identical to what Windows' own
    /// incremental relinking would produce either way. Best-effort: a
    /// write failure leaves the list partially updated, which nothing but
    /// a fault-injection test should ever see.
    fn link_circular(&self, head: u64, entries: &[u64], link_offset: u64) {
        let node = |i: usize| entries[i] + link_offset;
        let flink = |i: usize| {
            if i + 1 < entries.len() {
                node(i + 1)
            } else {
                head
            }
        };
        let blink = |i: usize| if i > 0 { node(i - 1) } else { head };
        let head_flink = if entries.is_empty() { head } else { node(0) };
        let head_blink = if entries.is_empty() {
            head
        } else {
            node(entries.len() - 1)
        };
        let mut buf = [0u8; 16];
        buf[0..8].copy_from_slice(&head_flink.to_le_bytes());
        buf[8..16].copy_from_slice(&head_blink.to_le_bytes());
        if self.host.write(head as usize, &buf).is_err() {
            return;
        }
        for i in 0..entries.len() {
            let mut buf = [0u8; 16];
            buf[0..8].copy_from_slice(&flink(i).to_le_bytes());
            buf[8..16].copy_from_slice(&blink(i).to_le_bytes());
            if self.host.write(node(i) as usize, &buf).is_err() {
                return;
            }
        }
    }

    /// Gives the calling host thread a thread environment block and points
    /// `gs` at it: the stack bounds, its own address at `+0x30`, the process
    /// and thread ids, and the PEB at `+0x60`. Returns the block's address
    /// (to be freed with [`Self::free_thread_block`] when the thread ends),
    /// or `None` if it could not be made.
    pub(crate) fn install_thread_block(
        &self,
        image_base: u64,
        stack_top: u64,
        stack_limit: u64,
        thread_id: u32,
    ) -> Option<usize> {
        self.host.prepare_faulting_thread(stack_limit, stack_top);
        let peb = self.peb(image_base)?;
        let heap = self.heaps.process_heap().ok()?;
        let teb = self.heaps.alloc(heap, 0x1000, true).ok()?;
        let mut block = vec![0u8; 0x1000];
        block[0x00..0x08].copy_from_slice(&u64::MAX.to_le_bytes()); // ExceptionList: end of chain
        block[0x08..0x10].copy_from_slice(&stack_top.to_le_bytes());
        block[0x10..0x18].copy_from_slice(&stack_limit.to_le_bytes());
        block[0x30..0x38].copy_from_slice(&(teb as u64).to_le_bytes());
        block[0x40..0x48].copy_from_slice(&u64::from(guest_thread::PROCESS_ID).to_le_bytes());
        block[0x48..0x50].copy_from_slice(&u64::from(thread_id).to_le_bytes());
        block[0x60..0x68].copy_from_slice(&(peb as u64).to_le_bytes());
        // ThreadLocalStoragePointer (+0x58): an array with a pointer to this
        // thread's copy of each module's TLS, at the module's index.
        let modules = self.tls_modules.lock().expect("tls mutex");
        let array = match self.heaps.alloc(heap, crate::tls::MAX_MODULES * 8, true) {
            Ok(array) => array,
            Err(_) => {
                let _ = self.heaps.free(heap, teb);
                return None;
            }
        };
        let mut copies = Vec::new();
        let made = (|| {
            for module in modules.iter() {
                let copy = self.make_tls_copy(heap, module)?;
                copies.push(copy);
                self.host
                    .write(
                        array + module.index as usize * 8,
                        &(copy as u64).to_le_bytes(),
                    )
                    .ok()?;
            }
            block[0x58..0x60].copy_from_slice(&(array as u64).to_le_bytes());
            self.host.write(teb, &block).ok()?;
            guest_thread::set_gs_base(teb).then_some(())
        })();
        if made.is_none() {
            for copy in copies {
                let _ = self.heaps.free(heap, copy);
            }
            let _ = self.heaps.free(heap, array);
            let _ = self.heaps.free(heap, teb);
            return None;
        }
        self.thread_blocks
            .lock()
            .expect("thread blocks mutex")
            .insert(teb, array);
        Some(teb)
    }

    fn make_tls_copy(&self, heap: usize, module: &crate::tls::TlsModule) -> Option<usize> {
        let mut initial = vec![0u8; module.raw_size];
        self.host
            .read(module.raw_start as usize, &mut initial)
            .ok()?;
        let copy = self
            .heaps
            .alloc(heap, module.block_size().max(1), true)
            .ok()?;
        if self.host.write(copy, &initial).is_err() {
            let _ = self.heaps.free(heap, copy);
            return None;
        }
        Some(copy)
    }

    /// Validates and installs a dynamic batch's TLS on every live thread.
    /// The module lock also serializes this with thread creation and cleanup.
    pub(crate) fn add_dynamic_tls(
        &self,
        images: &[&tequila_loader::MappedImage<'_, H>],
    ) -> Option<Vec<crate::tls::TlsModule>> {
        let mut modules = self.tls_modules.lock().expect("tls mutex");
        let first = modules.iter().map(|m| m.index + 1).max().unwrap_or(0);
        let new = crate::tls::collect_from(images, self.host, first).ok()?;
        if new.is_empty() {
            return Some(new);
        }
        let heap = self.heaps.process_heap().ok()?;
        let blocks = self.thread_blocks.lock().expect("thread blocks mutex");
        let mut copies = Vec::new();
        let installed = (|| {
            for &array in blocks.values() {
                for module in &new {
                    let copy = self.make_tls_copy(heap, module)?;
                    let slot = array + module.index as usize * 8;
                    copies.push((slot, copy));
                    self.host.write(slot, &(copy as u64).to_le_bytes()).ok()?;
                }
            }
            Some(())
        })();
        if installed.is_none() {
            for (slot, copy) in copies {
                let _ = self.host.write(slot, &[0; 8]);
                let _ = self.heaps.free(heap, copy);
            }
            return None;
        }
        modules.extend(new.iter().cloned());
        Some(new)
    }

    /// Drops only a failed batch's TLS; nested successful loads keep theirs.
    pub(crate) fn remove_dynamic_tls(&self, bases: &[u64]) {
        let mut modules = self.tls_modules.lock().expect("tls mutex");
        let blocks = self.thread_blocks.lock().expect("thread blocks mutex");
        if let Ok(heap) = self.heaps.process_heap() {
            for module in modules.iter().filter(|m| bases.contains(&m.base)) {
                for &array in blocks.values() {
                    let slot = array + module.index as usize * 8;
                    let mut word = [0; 8];
                    if self.host.read(slot, &mut word).is_ok() {
                        let _ = self.host.write(slot, &[0; 8]);
                        let _ = self.heaps.free(heap, u64::from_le_bytes(word) as usize);
                    }
                }
            }
        }
        modules.retain(|m| !bases.contains(&m.base));
    }

    /// Frees a block install_thread_block made, serialized with dynamic TLS.
    pub(crate) fn free_thread_block(&self, teb: usize) {
        let modules = self.tls_modules.lock().expect("tls mutex");
        let Some(array) = self
            .thread_blocks
            .lock()
            .expect("thread blocks mutex")
            .remove(&teb)
        else {
            return;
        };
        if let Ok(heap) = self.heaps.process_heap() {
            for module in modules.iter() {
                let mut word = [0; 8];
                if self
                    .host
                    .read(array + module.index as usize * 8, &mut word)
                    .is_ok()
                {
                    let _ = self.heaps.free(heap, u64::from_le_bytes(word) as usize);
                }
            }
            let _ = self.heaps.free(heap, array);
            let _ = self.heaps.free(heap, teb);
        }
    }

    // ---- process life ----------------------------------------------------------

    /// A run is starting: start from a clean slate.
    pub(crate) fn begin_run(&self, recorder: Option<FlightRecorder>) {
        // Previous run's main TEB remains through its final callbacks. Retire
        // it before replacing templates or starting another guest run.
        let old: Vec<usize> = self
            .thread_blocks
            .lock()
            .expect("thread blocks mutex")
            .keys()
            .copied()
            .collect();
        for teb in old {
            self.free_thread_block(teb);
        }
        *self
            .module_lifetimes
            .lock()
            .expect("module lifetimes mutex") = super::library::Lifetimes::default();
        self.initialized_modules
            .lock()
            .expect("initialized modules mutex")
            .clear();
        self.dynamic_modules
            .lock()
            .expect("dynamic modules mutex")
            .clear();
        self.log.set_enabled(recorder.is_some());
        *self.recorder.lock().expect("recorder mutex") = recorder;
        *self.exit.lock().expect("exit mutex") = ExitState::default();
        *self.accelerators.lock().expect("accelerators mutex") =
            super::accelerator::Tables::default();
        self.dispatcher.restart();
        self.message_signal.restart();
        guest_thread::reset_for_process();
    }

    /// The process begins to exit with `code` (the first call's code wins):
    /// every wait and sleep is woken, and every later guest call stops its
    /// thread.
    pub(crate) fn begin_process_exit(&self, code: u32) {
        self.exit
            .lock()
            .expect("exit mutex")
            .code
            .get_or_insert(code);
        self.dispatcher.shutdown();
        self.message_signal.shutdown();
    }

    /// `Some(code)` once the process has begun to exit.
    pub(crate) fn exiting(&self) -> Option<u32> {
        self.exit.lock().expect("exit mutex").code
    }

    /// The process ends with `code`: its other threads are woken and
    /// joined, waiting at most `grace` in total; any still running are
    /// abandoned (detached, and returned in the count). Idempotent.
    pub(crate) fn end_process(&self, code: u32, grace: Duration) -> usize {
        if let Some(done) = self.exit.lock().expect("exit mutex").abandoned {
            return done;
        }
        self.begin_process_exit(code);
        let code = self.exiting().unwrap_or(code);

        let deadline = Instant::now() + grace;
        let joins: Vec<JoinHandle<()>> = {
            let mut threads = self.threads.lock().expect("threads mutex");
            threads.values_mut().filter_map(|t| t.join.take()).collect()
        };
        let mut abandoned = 0;
        for join in joins {
            loop {
                if join.is_finished() {
                    let _ = join.join();
                    break;
                }
                if Instant::now() >= deadline {
                    abandoned += 1; // dropping the handle detaches the thread
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        if let Some(p) = self.process.object().as_any().downcast_ref::<Process>() {
            p.exit(code);
        }
        if let Some(t) = self.main_thread.object().as_any().downcast_ref::<Thread>() {
            t.exit(code);
        }
        self.exit.lock().expect("exit mutex").abandoned = Some(abandoned);
        abandoned
    }

    /// Milliseconds since the process started, plus a fixed offset so the
    /// value is never near zero (INFERRED; see docs/BEHAVIOR_LEDGER.md).
    pub(crate) fn tick_count(&self) -> u64 {
        65_536 + self.started.elapsed().as_millis() as u64
    }

    // ---- thread-local storage ----------------------------------------------------

    /// Allocates the lowest free slot, or `None` if all are in use.
    pub(crate) fn tls_alloc(&self) -> Option<u32> {
        let mut tls = self.tls.lock().expect("tls mutex");
        if tls.allocated.is_empty() {
            tls.allocated = vec![false; TLS_SLOTS];
        }
        let slot = tls.allocated.iter().position(|used| !used)?;
        tls.allocated[slot] = true;
        Some(slot as u32)
    }

    /// Frees a slot, discarding every thread's value in it. False if it was
    /// not allocated.
    pub(crate) fn tls_free(&self, slot: u32) -> bool {
        let mut tls = self.tls.lock().expect("tls mutex");
        match tls.allocated.get_mut(slot as usize) {
            Some(used) if *used => {
                *used = false;
                tls.values.retain(|(_, s), _| *s != slot);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn tls_get(&self, slot: u32) -> Option<u64> {
        let tls = self.tls.lock().expect("tls mutex");
        tls.allocated
            .get(slot as usize)
            .filter(|used| **used)
            .map(|_| {
                tls.values
                    .get(&(guest_thread::current_id(), slot))
                    .copied()
                    .unwrap_or(0)
            })
    }

    pub(crate) fn tls_set(&self, slot: u32, value: u64) -> bool {
        let mut tls = self.tls.lock().expect("tls mutex");
        if !tls.allocated.get(slot as usize).is_some_and(|used| *used) {
            return false;
        }
        tls.values.insert((guest_thread::current_id(), slot), value);
        true
    }

    /// A thread ended: its thread-local values go with it.
    pub(crate) fn tls_thread_exited(&self, thread: u32) {
        self.tls
            .lock()
            .expect("tls mutex")
            .values
            .retain(|(t, _), _| *t != thread);
    }
}

fn telemetry_of(event: &KernelEvent) -> Telemetry {
    use serde_json::json;
    let hex = |v: u64| format!("{v:#x}");
    let (behavior, arguments, result) = match event {
        KernelEvent::ObjectCreated { object, ty, name } => (
            "OBJECT.CREATE",
            json!({ "object": object.0, "type": ty.as_str(), "name": name }),
            json!(null),
        ),
        KernelEvent::ObjectDestroyed { object, ty, name } => (
            "OBJECT.DESTROY",
            json!({ "object": object.0, "type": ty.as_str(), "name": name }),
            json!(null),
        ),
        KernelEvent::HandleInserted {
            handle,
            object,
            ty,
            access,
            attributes,
        } => (
            "HANDLE.TABLE.INSERT",
            json!({
                "handle": hex(*handle), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)),
                "inherit": attributes.inherit, "protect_from_close": attributes.protect_from_close,
            }),
            json!(null),
        ),
        KernelEvent::HandleDuplicated {
            from,
            to,
            object,
            ty,
            access,
            closed_source,
        } => (
            "HANDLE.TABLE.DUPLICATE",
            json!({
                "from": hex(*from), "to": hex(*to), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)), "closed_source": closed_source,
            }),
            json!(null),
        ),
        KernelEvent::HandleClosed {
            handle,
            object,
            ty,
            remaining_references,
        } => (
            "HANDLE.TABLE.CLOSE",
            json!({ "handle": hex(*handle), "object": object.0, "type": ty.as_str() }),
            json!({ "remaining_references": remaining_references }),
        ),
        KernelEvent::HandleUsed {
            handle,
            object,
            ty,
            access,
        } => (
            "HANDLE.TABLE.LOOKUP",
            json!({
                "handle": hex(*handle), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)),
            }),
            json!(null),
        ),
        KernelEvent::HandleInvalid { handle, operation } => (
            "HANDLE.TABLE.INVALID",
            json!({ "handle": hex(*handle), "operation": operation }),
            json!(null),
        ),
    };
    Telemetry {
        behavior: behavior.to_string(),
        arguments,
        result,
    }
}

/// UNICODE_STRING lengths are bytes, with a separate two-byte terminator.
/// Refuse unrepresentable strings instead of wrapping either USHORT field.
fn unicode_lengths(text: &str) -> Option<(u16, u16)> {
    let bytes = text.encode_utf16().count().checked_mul(2)?;
    Some((
        u16::try_from(bytes).ok()?,
        u16::try_from(bytes.checked_add(2)?).ok()?,
    ))
}

#[cfg(test)]
mod process_parameter_tests {
    use super::unicode_lengths;

    #[test]
    fn unicode_string_lengths_count_utf16_bytes_and_reject_overflow() {
        assert_eq!(unicode_lengths(""), Some((0, 2)));
        assert_eq!(unicode_lengths("aé😀"), Some((8, 10)));
        assert_eq!(unicode_lengths(&"x".repeat(32766)), Some((65532, 65534)));
        assert_eq!(unicode_lengths(&"x".repeat(32767)), None);
    }
}

// `GuestConditionVariable` deliberately bypasses `std::sync::Condvar` for a
// raw generation-counter/parking-lot implementation (see its own doc
// comment for why) -- a lock-free concurrency primitive is exactly the kind
// of code where a subtle bug shows up as a rare hang, not a deterministic
// failure, so these are adversarial: a genuinely blocked wait, a timeout
// that must fire on its own, and a real producer/consumer stress test, each
// under a hard timeout so a lost wakeup fails the test instead of hanging
// the whole suite forever.
#[cfg(test)]
mod guest_condition_variable_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use super::GuestConditionVariable;

    fn join_with_timeout<T: Send + 'static>(
        handle: thread::JoinHandle<T>,
        timeout: Duration,
        what: &str,
    ) -> T {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(handle.join().unwrap());
        });
        rx.recv_timeout(timeout)
            .unwrap_or_else(|_| panic!("{what} never finished -- likely a lost wakeup"))
    }

    #[test]
    fn a_wait_with_no_wake_times_out_on_its_own() {
        let cv = GuestConditionVariable::new();
        let seen = cv.snapshot();
        assert!(!cv.wait(seen, Some(Duration::from_millis(50))));
    }

    #[test]
    fn a_wake_before_the_snapshot_is_not_seen_as_a_wake() {
        // Matches real Windows/Wine semantics: a condition variable
        // remembers no "pending" signal for a waiter that starts after a
        // wake already happened -- only wakes from the snapshot onward
        // count.
        let cv = GuestConditionVariable::new();
        cv.wake_one();
        let seen = cv.snapshot();
        assert!(!cv.wait(seen, Some(Duration::from_millis(50))));
    }

    #[test]
    fn a_blocked_wait_wakes_when_signaled() {
        let cv = Arc::new(GuestConditionVariable::new());
        let seen = cv.snapshot();
        let waiter = {
            let cv = cv.clone();
            thread::spawn(move || cv.wait(seen, None))
        };
        thread::sleep(Duration::from_millis(50));
        cv.wake_one();
        assert!(join_with_timeout(
            waiter,
            Duration::from_secs(10),
            "a blocked wait"
        ));
    }

    #[test]
    fn wake_all_wakes_every_waiter() {
        let cv = Arc::new(GuestConditionVariable::new());
        let seen = cv.snapshot();
        let waiters: Vec<_> = (0..8)
            .map(|_| {
                let cv = cv.clone();
                thread::spawn(move || cv.wait(seen, None))
            })
            .collect();
        thread::sleep(Duration::from_millis(50));
        cv.wake_all();
        for waiter in waiters {
            assert!(join_with_timeout(
                waiter,
                Duration::from_secs(10),
                "a wake_all waiter"
            ));
        }
    }

    #[test]
    fn a_real_producer_consumer_workload_loses_nothing_under_heavy_contention() {
        // The shape `SleepConditionVariableCS` actually drives: a shared
        // counter, a condition variable signaling "state changed", many
        // threads racing to both produce and consume. Correctness here is
        // "every produced item is eventually consumed"; liveness is "this
        // finishes at all" (the hard timeout below is what actually checks
        // liveness -- a lost wakeup hangs a `wait(None)` forever).
        let cv = Arc::new(GuestConditionVariable::new());
        let produced = Arc::new(AtomicUsize::new(0));
        let consumed = Arc::new(AtomicUsize::new(0));
        const ITEMS: usize = 4000;
        const CONSUMERS: usize = 8;

        let consumers: Vec<_> = (0..CONSUMERS)
            .map(|_| {
                let (cv, produced, consumed) = (cv.clone(), produced.clone(), consumed.clone());
                thread::spawn(move || loop {
                    let seen = cv.snapshot();
                    let taken = produced
                        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |p| {
                            (p > 0).then(|| p - 1)
                        })
                        .is_ok();
                    if taken {
                        consumed.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    if consumed.load(Ordering::SeqCst) >= ITEMS {
                        return;
                    }
                    cv.wait(seen, Some(Duration::from_millis(20)));
                })
            })
            .collect();
        let producer = {
            let (cv, produced) = (cv.clone(), produced.clone());
            thread::spawn(move || {
                for _ in 0..ITEMS {
                    produced.fetch_add(1, Ordering::SeqCst);
                    cv.wake_one();
                }
            })
        };
        join_with_timeout(producer, Duration::from_secs(20), "the producer");
        for consumer in consumers {
            join_with_timeout(consumer, Duration::from_secs(20), "a consumer");
        }
        assert_eq!(consumed.load(Ordering::SeqCst), ITEMS);
    }
}
