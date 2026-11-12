use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use tequila_abi::{ImportCall, ImportEntry, STUB_SIZE};
use tequila_host::{HostMemory, Protection};
use tequila_loader::{ExportKey, ExportTarget, MappedImage};
use tequila_memory::MappedRegion;
use tequila_observe::{EventBuilder, EventId, FlightRecorder};

use crate::error::RuntimeError;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::{normalize_dll, BindingKind, ProcessHooks, Registry, TelemetrySource};

const MODULE: &str = "tequila-runtime";
const MAIN_THREAD: u64 = 1;

/// The exit status Windows gives a process that calls an entry point its
/// DLLs do not have (`STATUS_ENTRYPOINT_NOT_FOUND`).
const STATUS_ENTRYPOINT_NOT_FOUND: u64 = 0xC000_0139;

/// A forwarder chain longer than this is a loop or an attack.
const MAX_FORWARDER_DEPTH: usize = 32;

#[derive(Default)]
struct PaintProfile {
    hwnd: u64,
    calls: HashMap<(u64, u64), Vec<PaintProfileCall>>,
}

struct PaintProfileCall {
    behavior: String,
    symbol: String,
    count: u64,
    total_us: u128,
    max_us: u128,
}

fn paint_profile_key(value: &str) -> u64 {
    value.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

thread_local! {
    static PAINT_PROFILE: RefCell<Option<PaintProfile>> = const { RefCell::new(None) };
    static PAINT_PROFILE_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static INPUT_MESSAGE_IMPORTS: Cell<Option<u16>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct ImportDiagnostics {
    render_timing: bool,
    import_trace: bool,
    input_import_trace: bool,
}

static IMPORT_DIAGNOSTICS: OnceLock<ImportDiagnostics> = OnceLock::new();

fn import_diagnostics() -> &'static ImportDiagnostics {
    IMPORT_DIAGNOSTICS.get_or_init(|| ImportDiagnostics {
        render_timing: std::env::var_os("TEQUILA_RENDER_TIMING").is_some(),
        import_trace: std::env::var_os("TEQUILA_IMPORT_TRACE").is_some(),
        input_import_trace: std::env::var_os("TEQUILA_INPUT_IMPORT_TRACE").is_some(),
    })
}

/// Marks one guest mouse message so imports made by its handler are visible
/// in a narrowly scoped diagnostic run.
pub(crate) struct InputMessageImportTrace;

impl InputMessageImportTrace {
    pub(crate) fn start() -> Self {
        INPUT_MESSAGE_IMPORTS.with(|count| count.set(Some(0)));
        Self
    }
}

impl Drop for InputMessageImportTrace {
    fn drop(&mut self) {
        INPUT_MESSAGE_IMPORTS.with(|count| count.set(None));
    }
}

fn trace_input_import(symbol: &str, behavior: &str, call: &ImportCall, arity: usize) {
    let index = INPUT_MESSAGE_IMPORTS.with(|count| {
        let index = count.get()?;
        count.set(Some(index.saturating_add(1)));
        Some(index)
    });
    let Some(index) = index.filter(|index| *index < 128) else {
        return;
    };
    let arguments: Vec<String> = (0..arity).map(|i| format!("{:#x}", call.u64(i))).collect();
    eprintln!("INPUT-IMPORT index={index} behavior={behavior} symbol={symbol} args={arguments:?}");
}

/// Collects import costs only while one guest `WM_PAINT` handler runs.
/// Keeping this thread-local avoids counting unrelated background work.
pub(crate) struct PaintProfileGuard;

impl PaintProfileGuard {
    pub(crate) fn start(hwnd: u64) -> Self {
        PAINT_PROFILE_ACTIVE.with(|active| active.set(true));
        PAINT_PROFILE.with(|profile| {
            *profile.borrow_mut() = Some(PaintProfile {
                hwnd,
                calls: HashMap::new(),
            });
        });
        Self
    }
}

impl Drop for PaintProfileGuard {
    fn drop(&mut self) {
        let profile = PAINT_PROFILE.with(|profile| profile.borrow_mut().take());
        PAINT_PROFILE_ACTIVE.with(|active| active.set(false));
        let Some(profile) = profile else { return };
        let mut calls: Vec<_> = profile.calls.into_values().flatten().collect();
        calls.sort_by_key(|entry| std::cmp::Reverse(entry.total_us));
        eprintln!(
            "RENDER-PROFILE hwnd={:#x} imports={}",
            profile.hwnd,
            calls.iter().map(|entry| entry.count).sum::<u64>()
        );
        for entry in calls.into_iter().take(12) {
            eprintln!(
                "RENDER-PROFILE behavior={} symbol={} calls={} total_us={} max_us={}",
                entry.behavior, entry.symbol, entry.count, entry.total_us, entry.max_us
            );
        }
    }
}

/// The first call the guest made to an import nothing implements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnresolvedCall {
    pub(crate) dll: String,
    pub(crate) function: String,
}

/// One image taking part in a run, for binding.
pub(crate) struct View<'m, 'h, H: HostMemory> {
    pub(crate) name: &'m str,
    pub(crate) image: &'m MappedImage<'h, H>,
}

/// Where each loaded image lives, for saying who made a call.
struct Span {
    name: String,
    base: usize,
    size: usize,
}

/// State the import handlers share with the run that owns them.
struct Shared {
    unresolved: Mutex<Option<UnresolvedCall>>,
    spans: Vec<Span>,
}

impl Shared {
    fn caller_fields(&self, return_address: u64) -> serde_json::Value {
        let ra = return_address as usize;
        let mut fields = serde_json::json!({ "caller": format!("{ra:#x}") });
        if let Some(span) = self
            .spans
            .iter()
            .find(|s| (s.base..s.base + s.size).contains(&ra))
        {
            fields["caller_module"] = span.name.clone().into();
            fields["caller_rva"] = format!("{:#x}", ra - span.base).into();
        }
        fields
    }
}

/// What an import resolves to.
enum Target {
    /// Code inside an application module, called directly.
    Guest(usize),
    /// A Windows system symbol: DLL name (normalized) and function label
    /// (a name, or `#<ordinal>`), reached through a stub.
    Host { dll: String, function: String },
}

/// An import's function as an export key, or its label for messages.
fn key_of(name: &Option<String>, ordinal: Option<u16>) -> Option<(String, Option<u32>)> {
    match (name, ordinal) {
        (Some(name), _) => Some((name.clone(), None)),
        (None, Some(ordinal)) => Some((format!("#{ordinal}"), Some(u32::from(ordinal)))),
        (None, None) => None,
    }
}

/// Every image's imports, bound: each IAT slot points either straight at
/// an application module's export, or at a stub that enters the handler
/// for the Windows symbol's behavior (or for "unimplemented"). The stubs
/// and the entries they point at live as long as this value; the images
/// must not be run after it is dropped.
pub(crate) struct BoundImports<'a, H: HostMemory> {
    // Field order is drop order: stubs first, so nothing can call an entry
    // that is already gone.
    _stubs: Option<MappedRegion<'a, H>>,
    // Boxed on purpose: each stub's machine code embeds its entry's
    // address, so an entry must never move once its stub is written.
    #[allow(clippy::vec_box)]
    _entries: Vec<Box<ImportEntry<'a>>>,
    shared: Arc<Shared>,
    symbols: HashMap<(String, String), u64>,
}

impl<'a, H: HostMemory> BoundImports<'a, H> {
    /// Resolves every import of every view, and patches the IATs.
    ///
    /// An import from one of the application modules in `app_index` (name
    /// -> index into `views`) is linked to that module's export, following
    /// forwarders; a function it does not export is an error, as it is on
    /// Windows, where the loader refuses the process. Everything else is a
    /// Windows system symbol: looked up in `registry`, and where nothing
    /// implements it, given a stub that stops the guest if it is ever
    /// called. Applications import far more than they use, and what they
    /// actually call is the demand that drives what gets implemented.
    ///
    /// Each distinct system symbol gets one stub, shared by every module
    /// that imports it.
    pub(crate) fn bind(
        views: &[View<'_, '_, H>],
        app_index: &HashMap<String, usize>,
        host: &'a H,
        registry: &'a Registry<'a>,
        recorder: Option<&'a FlightRecorder>,
    ) -> Result<Self, RuntimeError> {
        let shared = Arc::new(Shared {
            unresolved: Mutex::new(None),
            spans: views
                .iter()
                .map(|v| Span {
                    name: v.name.to_string(),
                    base: v.image.base(),
                    size: v.image.size(),
                })
                .collect(),
        });

        // Pass 1: decide every slot's target.
        struct Slot {
            view: usize,
            iat_rva: u32,
            target: Target,
        }
        let mut slots: Vec<Slot> = Vec::new();
        for (view_index, view) in views.iter().enumerate() {
            for module in view.image.imports() {
                let dll = normalize_dll(&module.name);
                for function in &module.functions {
                    let Some((label, ordinal)) = key_of(&function.name, function.ordinal) else {
                        continue;
                    };
                    let key = match (&function.name, ordinal) {
                        (Some(name), _) => ExportKey::Name(name),
                        (None, Some(ordinal)) => ExportKey::Ordinal(ordinal),
                        (None, None) => continue,
                    };
                    let target = resolve(views, app_index, &dll, key, &label, view.name, 0)?;
                    slots.push(Slot {
                        view: view_index,
                        iat_rva: function.iat_rva,
                        target,
                    });
                }
            }
        }

        // Pass 2: one entry per distinct system symbol; a data import gets
        // its address directly, never an entry.
        let mut symbol_index: HashMap<(String, String), usize> = HashMap::new();
        let mut data_addresses: HashMap<(String, String), u64> = HashMap::new();
        let mut entries: Vec<Box<ImportEntry<'a>>> = Vec::new();
        let mut unresolved_names: Vec<String> = Vec::new();
        let mut unresolved_symbols: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        let mut linked = 0usize;
        for slot in &slots {
            match &slot.target {
                Target::Guest(_) => linked += 1,
                Target::Host { dll, function } => {
                    let key = (dll.clone(), function.clone());
                    if symbol_index.contains_key(&key) || data_addresses.contains_key(&key) {
                        continue;
                    }
                    let binding = if function.starts_with('#') {
                        None // only imports by name can be looked up so far
                    } else {
                        registry.lookup(dll, function)
                    };
                    match binding {
                        Some(binding) => match &binding.kind {
                            BindingKind::Data { address } => {
                                data_addresses.insert(key, *address);
                            }
                            BindingKind::Function { arity, adapter } => {
                                let entry = resolved_entry(
                                    Resolution {
                                        behavior: binding.behavior,
                                        evidence: binding.evidence,
                                        symbol: format!("{dll}!{function}"),
                                    },
                                    *arity,
                                    adapter.clone(),
                                    recorder,
                                    shared.clone(),
                                    registry.telemetry_source(),
                                    registry.process_hooks(),
                                );
                                symbol_index.insert(key, entries.len());
                                entries.push(Box::new(entry));
                            }
                        },
                        None => {
                            unresolved_names.push(format!("{dll}!{function}"));
                            unresolved_symbols.insert(key.clone());
                            let entry = unresolved_entry(
                                dll.clone(),
                                function.clone(),
                                recorder,
                                shared.clone(),
                                registry.process_hooks(),
                            );
                            symbol_index.insert(key, entries.len());
                            entries.push(Box::new(entry));
                        }
                    }
                }
            }
        }

        // A stub (or a data address) for every other symbol some behavior
        // implements too, so `GetProcAddress` can hand out an address for
        // any of them.
        let mut wanted: Vec<(String, String)> = registry
            .symbols()
            .filter(|key| !symbol_index.contains_key(*key) && !data_addresses.contains_key(*key))
            .cloned()
            .collect();
        wanted.sort();
        for key in wanted {
            let binding = registry
                .lookup(&key.0, &key.1)
                .expect("listed by the registry");
            match &binding.kind {
                BindingKind::Data { address } => {
                    data_addresses.insert(key, *address);
                }
                BindingKind::Function { arity, adapter } => {
                    let entry = resolved_entry(
                        Resolution {
                            behavior: binding.behavior,
                            evidence: binding.evidence,
                            symbol: format!("{}!{}", key.0, key.1),
                        },
                        *arity,
                        adapter.clone(),
                        recorder,
                        shared.clone(),
                        registry.telemetry_source(),
                        registry.process_hooks(),
                    );
                    symbol_index.insert(key, entries.len());
                    entries.push(Box::new(entry));
                }
            }
        }

        // One executable region for every stub.
        let stubs = if entries.is_empty() {
            None
        } else {
            let len = (entries.len() * STUB_SIZE).next_multiple_of(0x1000);
            let region = MappedRegion::reserve(host, len, None)?;
            region.protect(0, len, Protection::READ_WRITE)?;
            for (i, entry) in entries.iter().enumerate() {
                region.write_at(i * STUB_SIZE, &entry.stub())?;
            }
            region.protect(0, len, Protection::READ_EXECUTE)?;
            Some(region)
        };

        // Pass 3: patch the IATs. A data import's slot gets its address
        // directly; everything else gets its stub's.
        for slot in &slots {
            let address = match &slot.target {
                Target::Guest(address) => *address as u64,
                Target::Host { dll, function } => {
                    let key = (dll.clone(), function.clone());
                    if let Some(&address) = data_addresses.get(&key) {
                        address
                    } else {
                        let i = symbol_index[&key];
                        (stubs.as_ref().expect("stubs exist").base() + i * STUB_SIZE) as u64
                    }
                }
            };
            views[slot.view].image.write_u64(slot.iat_rva, address)?;
        }

        // An image with no imports has nothing to report binding.
        if let (Some(recorder), false) = (recorder, slots.is_empty()) {
            let total = slots.len();
            // Per slot, not per distinct symbol: two modules importing the
            // same missing function are two unresolved imports.
            let unresolved_slots = slots
                .iter()
                .filter(|slot| match &slot.target {
                    Target::Host { dll, function } => {
                        unresolved_symbols.contains(&(dll.clone(), function.clone()))
                    }
                    Target::Guest(_) => false,
                })
                .count();
            let id = recorder.next_event_id();
            recorder.record(
                EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "IMPORT.BIND")
                    .arguments(serde_json::json!({
                        "modules": views.iter().map(|v| v.image.imports().len()).sum::<usize>(),
                        "imports": total,
                        "linked": linked,
                        "resolved": total - linked - unresolved_slots,
                        "unresolved": unresolved_names,
                    }))
                    .host_operation("mmap+mprotect")
                    .build(),
            );
        }

        // `GetProcAddress`, and a dynamically-loaded module's own import
        // binding (`behaviors/library.rs`, TQ68), find either kind of
        // symbol through this one table; a data address is never
        // "unresolved" (it exists only when a real binding was found).
        let mut symbols: HashMap<(String, String), u64> = match &stubs {
            Some(region) => symbol_index
                .iter()
                .filter(|(key, _)| !unresolved_symbols.contains(*key))
                .map(|(key, &i)| (key.clone(), (region.base() + i * STUB_SIZE) as u64))
                .collect(),
            None => HashMap::new(),
        };
        symbols.extend(
            data_addresses
                .iter()
                .map(|(key, &address)| (key.clone(), address)),
        );
        Ok(Self {
            _stubs: stubs,
            _entries: entries,
            shared,
            symbols,
        })
    }

    /// Where each implemented system symbol's stub is.
    pub(crate) fn symbol_addresses(&self) -> HashMap<(String, String), u64> {
        self.symbols.clone()
    }

    /// Import events made by the calling thread are recorded as children
    /// of `parent`.
    pub(crate) fn set_parent(&self, parent: Option<EventId>) {
        guest_thread::set_parent(parent);
    }

    /// The unimplemented import the guest called, if it called one.
    pub(crate) fn unresolved_call(&self) -> Option<UnresolvedCall> {
        self.shared.unresolved.lock().expect("mutex").clone()
    }
}

/// Resolves `dll`'s `key` for `importer`: into an application module's
/// export (following forwarders), or to a system symbol.
fn resolve<H: HostMemory>(
    views: &[View<'_, '_, H>],
    app_index: &HashMap<String, usize>,
    dll: &str,
    key: ExportKey<'_>,
    label: &str,
    importer: &str,
    depth: usize,
) -> Result<Target, RuntimeError> {
    let not_found = || RuntimeError::ImportNotFound {
        importer: importer.to_string(),
        dll: dll.to_string(),
        function: label.to_string(),
    };
    let Some(&module) = app_index.get(dll) else {
        return Ok(Target::Host {
            dll: dll.to_string(),
            function: label.to_string(),
        });
    };
    match views[module].image.export(key).ok_or_else(not_found)? {
        ExportTarget::Address(address) => Ok(Target::Guest(address)),
        ExportTarget::Forwarder(forwarder) => {
            if depth >= MAX_FORWARDER_DEPTH {
                return Err(not_found());
            }
            // "OtherDll.Function" or "OtherDll.#ordinal".
            let (other_dll, other) = forwarder.split_once('.').ok_or_else(not_found)?;
            let other_dll = normalize_dll(other_dll);
            let ordinal = other.strip_prefix('#').and_then(|n| n.parse::<u32>().ok());
            let key = match ordinal {
                Some(ordinal) => ExportKey::Ordinal(ordinal),
                None => ExportKey::Name(other),
            };
            resolve(
                views,
                app_index,
                &other_dll,
                key,
                other,
                importer,
                depth + 1,
            )
        }
    }
}

/// What is known about a resolved import: which behavior it is and how well
/// that behavior is known.
struct Resolution {
    behavior: &'static str,
    evidence: Evidence,
    symbol: String,
}

fn resolved_entry<'a>(
    resolution: Resolution,
    arity: usize,
    adapter: Arc<dyn Fn(&mut ImportCall) + Send + Sync + 'a>,
    recorder: Option<&'a FlightRecorder>,
    shared: Arc<Shared>,
    telemetry: Option<TelemetrySource<'a>>,
    hooks: Option<Arc<ProcessHooks<'a>>>,
) -> ImportEntry<'a> {
    let Resolution {
        behavior,
        evidence,
        symbol,
    } = resolution;
    ImportEntry::new(arity, move |call| {
        // Once the process is exiting, stop ordinary guest calls. Only the
        // runner's scoped final notifications may keep making imports.
        // A thread that never calls Tequila still cannot be reached.
        if let Some(code) = hooks
            .as_ref()
            .and_then(|h| (h.exiting)())
            .filter(|_| !guest_thread::shutdown_notifications())
        {
            call.request_exit(u64::from(code));
            return;
        }
        let diagnostics = import_diagnostics();
        let render_timing = diagnostics.render_timing;
        // Paint profiling can only be active when render timing is enabled,
        // so avoid a TLS read on every import in ordinary runs.
        let paint_profile_active = render_timing && PAINT_PROFILE_ACTIVE.with(Cell::get);
        let started =
            (recorder.is_some() || render_timing || paint_profile_active).then(Instant::now);
        if diagnostics.input_import_trace {
            trace_input_import(&symbol, behavior, call, arity);
        }
        // The call's event id is taken before it runs so what happens
        // underneath (handles created, objects destroyed) can name it as
        // its parent; the call event itself is recorded once it is done.
        let call_id = recorder.map(|r| r.next_event_id());
        // The call-event TLS is only consumed by trace recording (to attach
        // work started by this import to its event). Avoid touching it on
        // ordinary runs, where `recorder` is absent and no event can use it.
        let outer_call = recorder.map(|_| {
            let outer = guest_thread::call_event();
            guest_thread::set_call_event(call_id);
            outer
        });
        adapter(call);
        if let Some(outer_call) = outer_call {
            guest_thread::set_call_event(outer_call);
        }
        // General per-import trace for API-divergence diffing (set
        // TEQUILA_IMPORT_TRACE). Logs every call's symbol, args and return so a
        // Tequila stream can be diffed against a Wine +relay stream to find an
        // API whose return value flips an in-guest (FMX) rendering decision.
        if diagnostics.import_trace {
            let args = (0..arity)
                .map(|index| format!("{:#x}", call.u64(index)))
                .collect::<Vec<_>>()
                .join(",");
            eprintln!(
                "IMPORT behavior={behavior} symbol={symbol} args=[{args}] ret={:#x}",
                call.returned_u64()
            );
        }
        let elapsed = started.map(|started| started.elapsed());
        if render_timing {
            // Imports that are *meant* to block or that only wrap nested work
            // are skipped: a long wall-clock time on a wait, the message pump,
            // or a window-proc wrapper is the thread correctly idling or
            // nesting other calls, never slow runtime code. Leaving them in
            // drowns the real signal under hundreds of idle-wait lines. Leaf
            // I/O (network, paint, GDI) is kept — that is where slowness means
            // something.
            let structural = matches!(
                behavior,
                "SYNC.WAIT" | "SYNC.WAIT_MULTIPLE" | "MESSAGE.DISPATCH" | "WINDOW.PROC.CALL"
            );
            if !structural
                && elapsed.is_some_and(|elapsed| elapsed >= std::time::Duration::from_millis(25))
            {
                let arguments = (0..arity)
                    .map(|index| format!("{:#x}", call.u64(index)))
                    .collect::<Vec<_>>();
                eprintln!(
                    "RENDER-SLOW import behavior={} symbol={} elapsed_us={} args={arguments:?}",
                    behavior,
                    symbol,
                    elapsed.unwrap().as_micros()
                );
            }
        }
        if paint_profile_active {
            PAINT_PROFILE.with(|profile| {
                if let Some(profile) = profile.borrow_mut().as_mut() {
                    let entries = profile
                        .calls
                        .entry((paint_profile_key(behavior), paint_profile_key(&symbol)))
                        .or_default();
                    let entry = if let Some(entry) = entries
                        .iter_mut()
                        .find(|entry| entry.behavior == behavior && entry.symbol == symbol)
                    {
                        entry
                    } else {
                        entries.push(PaintProfileCall {
                            behavior: behavior.to_owned(),
                            symbol: symbol.clone(),
                            count: 0,
                            total_us: 0,
                            max_us: 0,
                        });
                        entries
                            .last_mut()
                            .expect("just inserted paint profile entry")
                    };
                    entry.count += 1;
                    let elapsed_us = elapsed.unwrap_or_default().as_micros();
                    entry.total_us += elapsed_us;
                    entry.max_us = entry.max_us.max(elapsed_us);
                }
            });
        }
        // Drained even when nothing is recorded, so the source's buffer
        // cannot grow without bound.
        let underneath = telemetry.as_ref().map(|t| t()).unwrap_or_default();
        let (Some(recorder), Some(call_id)) = (recorder, call_id) else {
            return;
        };
        for record in underneath {
            let id = recorder.next_event_id();
            recorder.record(
                EventBuilder::new(
                    id,
                    std::process::id(),
                    guest_thread::current_id().into(),
                    MODULE,
                    record.behavior,
                )
                .parent(call_id)
                .arguments(record.arguments)
                .result(record.result)
                .build(),
            );
        }

        // Arguments are shown as the integer registers/slots hold them;
        // a floating-point argument appears here as whatever its integer
        // register happened to contain.
        let arguments: Vec<String> = (0..arity).map(|i| format!("{:#x}", call.u64(i))).collect();
        let mut args = shared.caller_fields(call.return_address());
        args["symbol"] = symbol.clone().into();
        args["evidence"] = evidence.as_str().into();
        args["arguments"] = arguments.into();
        let mut event = EventBuilder::new(
            call_id,
            std::process::id(),
            guest_thread::current_id().into(),
            MODULE,
            behavior,
        )
        .arguments(args)
        .result(serde_json::json!({
            "returned": format!("{:#x}", call.returned_u64()),
            "exit_requested": call.exit_requested(),
        }))
        .duration(elapsed.unwrap_or_default());
        if let Some(parent) = guest_thread::parent() {
            event = event.parent(parent);
        }
        recorder.record(event.build());
    })
}

fn unresolved_entry<'a>(
    dll: String,
    function: String,
    recorder: Option<&'a FlightRecorder>,
    shared: Arc<Shared>,
    hooks: Option<Arc<ProcessHooks<'a>>>,
) -> ImportEntry<'a> {
    // Arity is unknown, so no argument is read.
    ImportEntry::new(0, move |call| {
        if let Some(code) = hooks
            .as_ref()
            .and_then(|h| (h.exiting)())
            .filter(|_| !guest_thread::shutdown_notifications())
        {
            call.request_exit(u64::from(code));
            return;
        }
        if let Some(recorder) = recorder {
            let mut args = shared.caller_fields(call.return_address());
            args["symbol"] = format!("{dll}!{function}").into();
            let id = recorder.next_event_id();
            let mut event = EventBuilder::new(
                id,
                std::process::id(),
                guest_thread::current_id().into(),
                MODULE,
                "IMPORT.UNRESOLVED",
            )
            .arguments(args)
            .status(format!("{STATUS_ENTRYPOINT_NOT_FOUND:#x}"));
            if let Some(parent) = guest_thread::parent() {
                event = event.parent(parent);
            }
            recorder.record(event.build());
        }
        shared
            .unresolved
            .lock()
            .expect("mutex")
            .get_or_insert_with(|| UnresolvedCall {
                dll: dll.clone(),
                function: function.clone(),
            });
        call.request_exit(STATUS_ENTRYPOINT_NOT_FOUND);
    })
}
