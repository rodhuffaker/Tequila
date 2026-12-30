//! Loading libraries by name and looking up their functions (TQ59):
//! `LoadLibrary`, `FreeLibrary` and `GetProcAddress`; loading one that
//! nothing imports, at run time (TQ68).
//!
//! The application's own DLLs the main image imports are already loaded (the
//! static loader maps what it and its dependencies import; `entry.rs`), so
//! loading one of those by name finds it. A name that is neither one of
//! those nor a system DLL is asked of the same [`ModuleProvider`] the static
//! loader itself used (`ProcessState::provider`): if it has such a file, it
//! and everything it in turn depends on are mapped, bound and attached right
//! here, exactly as the static loader would have, and the result joins
//! `ProcessState::modules` for every other behavior to find unchanged.
//! Windows' system DLLs are not files: their module handles are made up, one
//! per DLL that some behavior implements, and a function looked up in one is
//! the stub of the behavior that implements it, the very address an import
//! of it would have had. A function nothing implements is not found.
//! Dynamic mappings are retained by direct load references and dependency
//! reachability (TQ84). Startup mappings and system behavior handles are pinned.
//!
//! A run-time import with no resolvable target fails the whole load rather
//! than deferring failure until first call, as the static loader can do.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use tequila_abi::{call as abi_call, call_on_stack, Arg};
use tequila_host::{Host, HostMemory};
use tequila_loader::{map_image, ExportKey, ExportTarget, MappedImage};
use tequila_observe::EventBuilder;

use super::guest::read_ansi;
use super::resource::read_text_pub as read_text;
use super::state::ProcessState;
use super::win32::*;
use super::window::fail;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::modules::{check_loadable, dependencies, Loaded};
use crate::registry::{normalize_dll, Registry};

pub const LIBRARY_LOAD: &str = "LIBRARY.LOAD";
pub const LIBRARY_FREE: &str = "LIBRARY.FREE";
pub const LIBRARY_SYMBOL: &str = "LIBRARY.SYMBOL";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
/// System module handles: far from any image, 64 KiB apart.
const SYSTEM_MODULE_BASE: u64 = 0x7FF0_0000_0000;
const SYSTEM_MODULE_STEP: u64 = 0x1_0000;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_PROC_NOT_FOUND: u32 = 127;

/// A forwarder chain longer than this is a loop or an attack (matches
/// `imports.rs`'s own limit for the static loader).
const MAX_FORWARDER_DEPTH: usize = 32;
const DLL_PROCESS_DETACH: u64 = 0;
const DLL_PROCESS_ATTACH: u64 = 1;
/// `lpvReserved`: NULL for every `DllMain` call this run-time loader makes,
/// attach and detach alike. Windows documents this as the difference between
/// a `LoadLibrary` load and one reached through an import table or process
/// start, which is `entry.rs`'s `STATIC_LOAD_RESERVED` (non-NULL) instead.
const DYNAMIC_RESERVED: u64 = 0;

type State<'h, H> = ProcessState<'h, H>;

/// Serializes load/unload and TLS notifications across host threads while
/// allowing callbacks to reenter on their own thread. No state mutex is held
/// across guest code; this gate tracks ownership rather than holding a guard.
#[derive(Default)]
pub(crate) struct LoaderGate {
    owner: Mutex<(Option<std::thread::ThreadId>, usize)>,
    changed: Condvar,
}
pub(crate) struct LoaderGuard<'a> {
    gate: &'a LoaderGate,
    _local: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl LoaderGate {
    pub(crate) fn enter(&self) -> LoaderGuard<'_> {
        let id = std::thread::current().id();
        let mut owner = self.owner.lock().expect("loader gate mutex");
        while owner.0.is_some_and(|other| other != id) {
            owner = self.changed.wait(owner).expect("loader gate mutex");
        }
        owner.0 = Some(id);
        owner.1 += 1;
        LoaderGuard {
            gate: self,
            _local: std::marker::PhantomData,
        }
    }
}
impl Drop for LoaderGuard<'_> {
    fn drop(&mut self) {
        let mut owner = self.gate.owner.lock().expect("loader gate mutex");
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.gate.changed.notify_all();
        }
    }
}

/// Direct LoadLibrary references are roots; dependency edges keep imported
/// modules alive. Reachability releases dependency cycles when their last
/// external reference goes away. Startup images and system stubs are pinned.
#[derive(Default)]
pub(crate) struct Lifetimes {
    nodes: HashMap<u64, Lifetime>,
    init_order: Vec<u64>,
    // `unreachable()`'s own scratch space, kept across calls instead of
    // freshly allocated each time: `FreeLibrary` (its only caller) runs very
    // frequently for some real applications, and a live futex profile found
    // this pair's per-call `Vec`/`HashSet` allocation contending on malloc's
    // arena lock across guest threads. Once warmed up to the module count,
    // reusing these means a call with nothing actually freed (the common
    // case) allocates nothing at all.
    scratch_todo: Vec<u64>,
    scratch_live: HashSet<u64>,
}
struct Lifetime {
    references: usize,
    dependencies: Vec<u64>,
    initializing: bool,
    unloading: bool,
}
impl Lifetimes {
    fn retain(&mut self, base: u64) -> bool {
        if let Some(node) = self.nodes.get_mut(&base) {
            if node.unloading {
                return false;
            }
            let Some(next) = node.references.checked_add(1) else {
                return false;
            };
            node.references = next;
        }
        true
    }
    fn unreachable(&mut self) -> Vec<u64> {
        self.scratch_live.clear();
        self.scratch_todo.clear();
        self.scratch_todo.extend(
            self.nodes
                .iter()
                .filter(|(_, n)| n.references > 0 || n.initializing || n.unloading)
                .map(|(&base, _)| base),
        );
        while let Some(base) = self.scratch_todo.pop() {
            if self.scratch_live.insert(base) {
                if let Some(node) = self.nodes.get(&base) {
                    self.scratch_todo.extend(node.dependencies.iter().copied());
                }
            }
        }
        let dead: Vec<_> = self
            .init_order
            .iter()
            .rev()
            .copied()
            .filter(|base| {
                !self.scratch_live.contains(base)
                    && self.nodes.get(base).is_some_and(|n| !n.unloading)
            })
            .collect();
        for base in &dead {
            self.nodes.get_mut(base).expect("known module").unloading = true;
        }
        dead
    }
    fn remove(&mut self, bases: &[u64]) {
        self.nodes.retain(|base, _| !bases.contains(base));
        self.init_order.retain(|base| !bases.contains(base));
    }
}

/// The system DLLs some behavior implements, sorted, so a handle is stable
/// for the whole run.
fn system_dlls<H: Host>(s: &State<'_, H>) -> Vec<String> {
    let symbols = s.symbols.lock().expect("symbols mutex");
    let mut dlls: Vec<String> = symbols.keys().map(|(dll, _)| dll.clone()).collect();
    dlls.push("riched20.dll".to_string());
    dlls.sort();
    dlls.dedup();
    dlls
}

/// The handle of the system DLL `name` (lower case, with `.dll`), if any
/// behavior implements something in it.
pub(super) fn system_handle<H: Host>(s: &State<'_, H>, name: &str) -> Option<u64> {
    let index = system_dlls(s).iter().position(|d| d == name)?;
    Some(SYSTEM_MODULE_BASE + index as u64 * SYSTEM_MODULE_STEP)
}

fn system_dll_of<H: Host>(s: &State<'_, H>, handle: u64) -> Option<String> {
    let offset = handle.checked_sub(SYSTEM_MODULE_BASE)?;
    if offset % SYSTEM_MODULE_STEP != 0 {
        return None;
    }
    system_dlls(s)
        .into_iter()
        .nth((offset / SYSTEM_MODULE_STEP) as usize)
}

/// A file name as a module is named: the last path component, lower case,
/// with `.dll` if it has no extension.
fn module_name(path: &str) -> String {
    let file = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    if file.contains('.') {
        file
    } else {
        format!("{file}.dll")
    }
}

// ---- loading an application DLL nothing imports, at run time (TQ68) ------

/// The modules one `LoadLibrary` call mapped, dependency-first for
/// `DllMain(DLL_PROCESS_ATTACH)`'s order, the same shape as the static
/// loader's own `ModuleSet` (`modules.rs`) but built incrementally against
/// `ProcessState` instead of once before the entry point runs.
struct DynBatch<'h, H: HostMemory> {
    order: Vec<Loaded<'h, H>>,
    init_order: Vec<usize>,
    index: HashMap<String, usize>,
}

impl<'h, H: HostMemory> DynBatch<'h, H> {
    fn image(&self, name: &str) -> Option<&MappedImage<'h, H>> {
        self.index.get(name).map(|&i| &self.order[i].image)
    }
}

/// What loading `requested` produced.
enum LoadOutcome {
    /// Loaded (possibly with dependencies); the module's own base address.
    Loaded(u64),
    /// The provider has no file by this name: not a module at all.
    NotFound,
    /// A file was found but is not an image Tequila can run (wrong
    /// architecture, an executable rather than a DLL, or a malformed image).
    NotLoadable,
    /// An import of the new module (or one of its dependencies) could not be
    /// resolved: an application module that does not export what was asked,
    /// or a system symbol with no behavior implementing it.
    Unresolved,
    /// A `DllMain(DLL_PROCESS_ATTACH)` in the batch returned `FALSE`; every
    /// module this call already attached was sent `DLL_PROCESS_DETACH` in
    /// reverse order first.
    InitFailed,
    /// A `DllMain` in the batch asked to exit the process; propagate outward.
    Exited(u64),
}

/// Maps `name` and, first, everything it depends on, into `batch`, exactly as
/// `modules::ModuleSet::load_module` does for the static loader: a name
/// already known (an existing module, or already mapped earlier in this same
/// call — a dependency cycle) is left as it is; a name the provider does not
/// recognize is a system DLL, not an error.
fn map_closure<'h, H: Host + Sync>(
    s: &State<'h, H>,
    name: &str,
    batch: &mut DynBatch<'h, H>,
) -> Result<(), ()> {
    if s.modules
        .lock()
        .expect("modules mutex")
        .iter()
        .any(|m| m.name == name)
    {
        return Ok(());
    }
    if batch.index.contains_key(name) {
        return Ok(());
    }
    let Some(data) = s.provider.find(name) else {
        return Ok(()); // not ours: a system module
    };
    let recorder = s.recorder();
    let image = map_image(&data, s.host, recorder.as_ref()).map_err(|_| ())?;
    check_loadable(name, &image).map_err(|_| ())?;
    if let Some(r) = &recorder {
        let id = r.next_event_id();
        r.record(
            EventBuilder::new(
                id,
                std::process::id(),
                u64::from(guest_thread::current_id()),
                "tequila-runtime",
                "MODULE.LOAD",
            )
            .arguments(serde_json::json!({
                "module": name,
                "base": format!("{:#x}", image.base()),
                "size": image.size(),
                "rebased": image.needs_rebase(),
                "imports": image.imports().iter().map(|m| m.functions.len()).sum::<usize>(),
                "exports": image.exports().len(),
            }))
            .build(),
        );
    }

    let deps = dependencies(&image);
    let position = batch.order.len();
    batch.index.insert(name.to_string(), position);
    batch.order.push(Loaded {
        name: name.to_string(),
        path: s.provider.guest_path(name),
        image,
    });
    for dep in deps {
        map_closure(s, &dep, batch)?;
    }
    batch.init_order.push(position);
    Ok(())
}

/// What one import resolved to: code inside a module this batch (or the
/// process already) knows, or a Windows system symbol (normalized DLL name,
/// and the function's name or `#<ordinal>`), reached through
/// `ProcessState::symbols`'s existing stub table.
enum ResolveOutcome {
    Guest(usize),
    Host(String, String),
}

fn label_of(key: ExportKey<'_>) -> String {
    match key {
        ExportKey::Name(name) => name.to_string(),
        ExportKey::Ordinal(ordinal) => format!("#{ordinal}"),
    }
}

/// Resolves `dll`'s `key`, exactly as `imports.rs::resolve` does for the
/// static loader, except that a known application module may be either one
/// of this batch's own newly-mapped images or one of `ProcessState::modules`'
/// existing entries.
fn resolve_dyn<H: Host + Sync>(
    s: &State<'_, H>,
    batch: &DynBatch<'_, H>,
    dll: &str,
    key: ExportKey<'_>,
    depth: usize,
) -> Result<ResolveOutcome, ()> {
    if depth >= MAX_FORWARDER_DEPTH {
        return Err(());
    }
    if let Some(image) = batch.image(dll) {
        return match image.export(key) {
            Some(ExportTarget::Address(address)) => Ok(ResolveOutcome::Guest(address)),
            Some(ExportTarget::Forwarder(forwarder)) => {
                resolve_forwarder(s, batch, &forwarder, depth)
            }
            None => Err(()),
        };
    }
    let existing = s
        .modules
        .lock()
        .expect("modules mutex")
        .iter()
        .find(|m| m.name == dll)
        .cloned();
    if let Some(info) = existing {
        let found = info.exports.iter().find(|e| match key {
            ExportKey::Name(name) => e.name.as_deref() == Some(name),
            ExportKey::Ordinal(ordinal) => e.ordinal == ordinal,
        });
        return match found {
            Some(export) => match (&export.forwarder, export.rva) {
                (Some(forwarder), _) => resolve_forwarder(s, batch, forwarder, depth),
                (None, Some(rva)) => Ok(ResolveOutcome::Guest(info.base as usize + rva as usize)),
                (None, None) => Err(()),
            },
            None => Err(()),
        };
    }
    Ok(ResolveOutcome::Host(dll.to_string(), label_of(key)))
}

fn resolve_forwarder<H: Host + Sync>(
    s: &State<'_, H>,
    batch: &DynBatch<'_, H>,
    forwarder: &str,
    depth: usize,
) -> Result<ResolveOutcome, ()> {
    let (other_dll, other) = forwarder.split_once('.').ok_or(())?;
    let other_dll = normalize_dll(other_dll);
    let key = match other.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
        Some(ordinal) => ExportKey::Ordinal(ordinal),
        None => ExportKey::Name(other),
    };
    resolve_dyn(s, batch, &other_dll, key, depth + 1)
}

/// Resolves and patches every import of every module in `batch`. An import a
/// system symbol has no stub for, or an application module does not export,
/// fails the whole batch (see the module doc's first simplification) rather
/// than being deferred to first call.
fn bind_batch<H: Host + Sync>(s: &State<'_, H>, batch: &DynBatch<'_, H>) -> Result<(), String> {
    for loaded in &batch.order {
        for module in loaded.image.imports() {
            let dll = normalize_dll(&module.name);
            for function in &module.functions {
                let key = match (&function.name, function.ordinal) {
                    (Some(name), _) => ExportKey::Name(name),
                    (None, Some(ordinal)) => ExportKey::Ordinal(u32::from(ordinal)),
                    (None, None) => continue,
                };
                let address = match resolve_dyn(s, batch, &dll, key, 0)
                    .map_err(|_| format!("{}!{}", dll, label_of(key)))?
                {
                    ResolveOutcome::Guest(address) => address as u64,
                    ResolveOutcome::Host(host_dll, label) => {
                        // Only imports by name can be looked up: an ordinal
                        // system import is never resolvable, matching the
                        // static loader's own rule (`imports.rs`).
                        if label.starts_with('#') {
                            return Err(format!("{}!{}", dll, label));
                        }
                        let key = (host_dll, label);
                        match s.symbols.lock().expect("symbols mutex").get(&key).copied() {
                            Some(address) => address,
                            None => return Err(format!("{}!{}", key.0, key.1)),
                        }
                    }
                };
                loaded
                    .image
                    .write_u64(function.iat_rva, address)
                    .map_err(|_| format!("{}!{} IAT write", dll, label_of(key)))?;
            }
        }
    }
    Ok(())
}

/// Calls one module's `DllMain(base, reason, reserved)` reentrantly, on the
/// calling guest thread's own stack: exactly `window.rs`'s `call_guest`
/// pattern, since this handler is itself already running as a nested import
/// call on that stack. `abi_call`'s zero stack-top "stays put" rather than
/// resetting `rsp`, so `DllMain` nests on top of the `LoadLibrary` call the
/// way Windows itself would run it on the same thread.
///
/// # Safety
/// `entry` must be the entry point of a DLL `check_loadable` has already
/// confirmed lies inside an executable section of a mapped, checked image,
/// and every import this module and its dependencies use must already be
/// bound (`bind_batch` runs first).
///
/// Records `MODULE.INIT`/`MODULE.INIT.RETURN` (attach) or
/// `MODULE.DETACH`/`MODULE.DETACH.RETURN` (detach), the same behavior names
/// `entry.rs`'s own `call_dll_main` uses for the static loader, so a trace
/// reads the same way whichever loader made the call.
fn call_dll_main<H: Host + Sync>(
    s: &State<'_, H>,
    name: &str,
    entry: usize,
    base: u64,
    reason: u64,
    reserved: u64,
) -> Result<u32, u64> {
    call_dll_main_on(s, name, entry, base, reason, reserved, 0)
}

/// stack_top is zero only when nesting inside a live guest import. Otherwise
/// it names the private guest stack, between calls to its start/entry routine.
fn call_dll_main_on<H: Host + Sync>(
    s: &State<'_, H>,
    name: &str,
    entry: usize,
    base: u64,
    reason: u64,
    reserved: u64,
    stack_top: usize,
) -> Result<u32, u64> {
    let (call_name, return_name, reason_name) = match reason {
        1 => ("MODULE.INIT", "MODULE.INIT.RETURN", "DLL_PROCESS_ATTACH"),
        2 => (
            "MODULE.THREAD_ATTACH",
            "MODULE.THREAD_ATTACH.RETURN",
            "DLL_THREAD_ATTACH",
        ),
        3 => (
            "MODULE.THREAD_DETACH",
            "MODULE.THREAD_DETACH.RETURN",
            "DLL_THREAD_DETACH",
        ),
        _ => (
            "MODULE.DETACH",
            "MODULE.DETACH.RETURN",
            "DLL_PROCESS_DETACH",
        ),
    };
    let call_event = s.emit(
        call_name,
        guest_thread::call_event().or(guest_thread::parent()),
        serde_json::json!({ "module": name, "entry": format!("{entry:#x}"), "reason": reason_name, "reserved": reserved }),
        serde_json::json!(null),
    );

    let outer = guest_thread::parent();
    guest_thread::set_parent(call_event.or(outer));
    let args = [Arg::Int(base), Arg::Int(reason), Arg::Int(reserved)];
    // Safety: forwarded from this function's own contract, and `args` holds
    // exactly the three arguments `DllMain` takes.
    let result = unsafe {
        if stack_top == 0 {
            abi_call(entry, &args)
        } else {
            call_on_stack(stack_top, entry, &args)
        }
    };
    guest_thread::set_parent(outer);

    let outcome = match result {
        Ok(r) if r.exited() => Err(r.as_u64()),
        Ok(r) => Ok(r.as_u32()),
        // The ABI itself refused the call (should not happen for a checked
        // entry point); treat it as DllMain returning FALSE rather than
        // panicking a guest call.
        Err(_) => Ok(0),
    };
    s.emit(
        return_name,
        call_event,
        serde_json::json!(null),
        serde_json::json!({
            "returned": outcome.as_ref().map_or_else(|&c| c, |&r| u64::from(r)),
            "exited": outcome.is_err(),
        }),
    );
    outcome
}

/// Sends `DLL_PROCESS_DETACH` to `attached` (indices into `batch.order`) in
/// reverse order, as `entry.rs::run_process` does when unwinding a failed
/// static load. Every return value is ignored, as it is there.
fn detach<H: Host + Sync>(
    s: &State<'_, H>,
    batch: &DynBatch<'_, H>,
    attached: &[usize],
    tls: &[crate::tls::TlsModule],
    initialized_tls: &[u64],
) {
    for &i in attached.iter().rev() {
        let module = &batch.order[i];
        let _ = call_dll_main(
            s,
            &module.name,
            module.image.entry_point(),
            module.image.base() as u64,
            DLL_PROCESS_DETACH,
            DYNAMIC_RESERVED,
        );
    }
    for &base in initialized_tls.iter().rev() {
        if let Some(module) = tls.iter().find(|m| m.base == base) {
            let _ = call_tls(s, module, DLL_PROCESS_DETACH);
        }
    }
}

/// Calls validated TLS callbacks reentrantly and records their outcome.
fn call_tls<H: Host + Sync>(
    s: &State<'_, H>,
    module: &crate::tls::TlsModule,
    reason: u64,
) -> Result<(), u64> {
    let event = s.emit("MODULE.TLS.CALL", guest_thread::call_event(),
        serde_json::json!({ "base": format!("{:#x}", module.base), "reason": reason, "callbacks": module.callbacks.len() }), serde_json::json!(null));
    let outer = guest_thread::parent();
    guest_thread::set_parent(event.or(outer));
    // Safety: collect_from validated the callback addresses; bind_batch has
    // patched imports, and batch mappings live until all callbacks return.
    let outcome = unsafe { crate::tls::call_callbacks_nested(module, reason) };
    guest_thread::set_parent(outer);
    s.emit(
        "MODULE.TLS.RETURN",
        event,
        serde_json::json!(null),
        serde_json::json!({ "exited": outcome.is_err() }),
    );
    outcome
}

/// Maps and binds the entire batch, then publishes it before running any
/// attach callback. Failed initialization detaches initialized modules while
/// they remain visible, then removes only this batch (preserving modules
/// loaded by nested callbacks) before its images are released.
fn load_dynamic<H: Host + Sync>(s: &State<'_, H>, requested: &str) -> LoadOutcome {
    let mut batch = DynBatch {
        order: Vec::new(),
        init_order: Vec::new(),
        index: HashMap::new(),
    };
    if map_closure(s, requested, &mut batch).is_err() {
        s.emit(
            "MODULE.LOAD.FAIL",
            guest_thread::call_event(),
            serde_json::json!({ "module": requested, "stage": "map" }),
            serde_json::json!(null),
        );
        return LoadOutcome::NotLoadable;
    }
    if batch.order.is_empty() {
        return LoadOutcome::NotFound;
    }
    if let Err(import) = bind_batch(s, &batch) {
        s.emit(
            "MODULE.LOAD.FAIL",
            guest_thread::call_event(),
            serde_json::json!({ "module": requested, "stage": "bind", "import": import }),
            serde_json::json!(null),
        );
        return LoadOutcome::Unresolved;
    }

    let requested_base = batch.order[batch.index[requested]].image.base() as u64;
    let infos: Vec<crate::registry::ModuleInfo> = batch
        .order
        .iter()
        .map(|m| crate::registry::ModuleInfo {
            name: m.name.clone(),
            path: m.path.clone(),
            base: m.image.base() as u64,
            size: m.image.size(),
            entry_point: crate::entry::entry_point_of(&m.image),
            resources: m.image.resources().cloned(),
            exports: m.image.exports().to_vec(),
            functions: crate::entry::functions_of(&m.image),
            function_table_rva: m.image.exception_table().1,
            sections: m.image.sections().to_vec(),
        })
        .collect();
    let bases: Vec<u64> = infos.iter().map(|m| m.base).collect();
    s.append_modules(infos);
    // A probe breakpoint may target a DLL this load just mapped (e.g. one
    // brought in via LoadLibrary, like sk4d.dll); re-arm so it attaches now
    // that the pages exist. `arm` only patches addresses not already armed.
    super::probe::arm(s);
    {
        let modules = s.modules.lock().expect("modules mutex");
        let mut lifetimes = s.module_lifetimes.lock().expect("module lifetimes mutex");
        for module in &batch.order {
            let deps = dependencies(&module.image)
                .iter()
                .filter_map(|name| modules.iter().find(|m| &m.name == name).map(|m| m.base))
                .collect();
            lifetimes.nodes.insert(
                module.image.base() as u64,
                Lifetime {
                    references: 0,
                    dependencies: deps,
                    initializing: true,
                    unloading: false,
                },
            );
        }
    }
    let images: Vec<_> = batch.order.iter().map(|m| &m.image).collect();
    let Some(tls) = s.add_dynamic_tls(&images) else {
        s.remove_modules(&bases);
        s.module_lifetimes
            .lock()
            .expect("module lifetimes mutex")
            .remove(&bases);
        return LoadOutcome::NotLoadable;
    };
    let mut initialized_tls = Vec::new();
    let mut attached: Vec<usize> = Vec::new();
    for &i in &batch.init_order {
        let module = &batch.order[i];
        let base = module.image.base() as u64;
        if let Some(tls_module) = tls.iter().find(|m| m.base == base) {
            initialized_tls.push(base);
            if let Err(code) = call_tls(s, tls_module, DLL_PROCESS_ATTACH) {
                detach(s, &batch, &attached, &tls, &initialized_tls);
                s.remove_dynamic_tls(&bases);
                s.remove_modules(&bases);
                s.module_lifetimes
                    .lock()
                    .expect("module lifetimes mutex")
                    .remove(&bases);
                return LoadOutcome::Exited(code);
            }
        }
        if module.image.entry_point_rva() == 0 {
            continue; // TLS callbacks still run for a DLL without DllMain.
        }
        match call_dll_main(
            s,
            &module.name,
            module.image.entry_point(),
            module.image.base() as u64,
            DLL_PROCESS_ATTACH,
            DYNAMIC_RESERVED,
        ) {
            Err(code) => {
                detach(s, &batch, &attached, &tls, &initialized_tls);
                s.remove_dynamic_tls(&bases);
                s.remove_modules(&bases);
                s.module_lifetimes
                    .lock()
                    .expect("module lifetimes mutex")
                    .remove(&bases);
                return LoadOutcome::Exited(code);
            }
            Ok(0) => {
                detach(s, &batch, &attached, &tls, &initialized_tls);
                s.remove_dynamic_tls(&bases);
                s.remove_modules(&bases);
                s.module_lifetimes
                    .lock()
                    .expect("module lifetimes mutex")
                    .remove(&bases);
                return LoadOutcome::InitFailed;
            }
            Ok(_) => attached.push(i),
        }
    }

    // VirtualProtect may have changed a DLL page while its DllMain was
    // running. Bring the MappedImage's section bookkeeping into sync before
    // publishing the images for later writes and unloads.
    let protected_sections: HashMap<u64, Vec<tequila_loader::MappedSection>> = s
        .modules
        .lock()
        .expect("modules mutex")
        .iter()
        .map(|module| (module.base, module.sections.clone()))
        .collect();
    for module in &mut batch.order {
        let base = module.image.base();
        let Some(sections) = protected_sections.get(&(base as u64)) else {
            continue;
        };
        for section in sections {
            let changed = module
                .image
                .sections()
                .iter()
                .find(|mapped| mapped.rva == section.rva)
                .is_some_and(|mapped| mapped.protection != section.protection);
            if changed
                && module
                    .image
                    .protect_pages(
                        base + section.rva as usize,
                        section.size as usize,
                        section.protection,
                    )
                    .is_err()
            {
                detach(s, &batch, &attached, &tls, &initialized_tls);
                s.remove_dynamic_tls(&bases);
                s.remove_modules(&bases);
                s.module_lifetimes
                    .lock()
                    .expect("module lifetimes mutex")
                    .remove(&bases);
                return LoadOutcome::NotLoadable;
            }
        }
    }

    {
        let mut lifetimes = s.module_lifetimes.lock().expect("module lifetimes mutex");
        for &i in &batch.init_order {
            let base = batch.order[i].image.base() as u64;
            lifetimes
                .nodes
                .get_mut(&base)
                .expect("published module")
                .initializing = false;
            lifetimes.init_order.push(base);
            s.module_initialized(base);
        }
        lifetimes.retain(requested_base);
    }
    s.dynamic_modules
        .lock()
        .expect("dynamic modules mutex")
        .extend(batch.order);
    record_reference(s, requested_base, "load");
    LoadOutcome::Loaded(requested_base)
}

/// Thread notifications cover initialized DLLs; final process notifications
/// cover dynamic DLLs (the entry runner owns the static detach pass).
/// All calls run on a private stack between guest routines, under the gate.
pub(crate) fn notify<H: Host + Sync>(
    s: &State<'_, H>,
    stack_top: usize,
    reason: u64,
) -> Result<(), u64> {
    let _loader = s.loader_gate.enter();
    let _notifications = guest_thread::enter_dll_notifications();
    if reason != DLL_PROCESS_DETACH {
        if let Some(code) = s.exiting() {
            return Err(u64::from(code));
        }
    }
    let modules = s.modules.lock().expect("modules mutex").clone();
    let tls = s.tls_modules.lock().expect("tls mutex").clone();
    let mut order = s
        .initialized_modules
        .lock()
        .expect("initialized modules mutex")
        .clone();
    if reason == DLL_PROCESS_DETACH {
        let lifetimes = s.module_lifetimes.lock().expect("module lifetimes mutex");
        order.retain(|base| lifetimes.nodes.contains_key(base));
    }
    if reason != crate::tls::DLL_THREAD_ATTACH {
        order.reverse();
    }
    let reserved = u64::from(reason == DLL_PROCESS_DETACH);
    let call_tls_on = |module: &crate::tls::TlsModule| -> Result<(), u64> {
        let event = s.emit("MODULE.TLS.CALL", guest_thread::call_event().or(guest_thread::parent()),
            serde_json::json!({ "base": format!("{:#x}", module.base), "reason": reason, "reserved": reserved, "callbacks": module.callbacks.len() }), serde_json::json!(null));
        let outer = guest_thread::parent();
        guest_thread::set_parent(event.or(outer));
        // Safety: collect validated callbacks; the gate prevents unloading
        // these mapped, bound modules and stack_top is this thread's private stack.
        let result = unsafe {
            crate::tls::call_callbacks_reserved(
                stack_top,
                std::slice::from_ref(module),
                reason,
                reserved,
            )
        };
        guest_thread::set_parent(outer);
        s.emit(
            "MODULE.TLS.RETURN",
            event,
            serde_json::json!(null),
            serde_json::json!({ "exited": !matches!(result, Ok(false)) }),
        );
        match result {
            Ok(false) => Ok(()),
            _ => Err(s.exiting().map(u64::from).unwrap_or(0)),
        }
    };
    // The executable has callbacks but no DllMain. Preserve executable TLS
    // thread notifications separately from the initialized DLL sequence.
    let executable_tls = modules
        .first()
        .and_then(|exe| tls.iter().find(|m| m.base == exe.base));
    if reason == crate::tls::DLL_THREAD_ATTACH {
        if let Some(module) = executable_tls {
            call_tls_on(module)?;
        }
    }
    for base in order {
        let Some(module) = modules.iter().find(|m| m.base == base) else {
            continue;
        };
        let module_tls = tls.iter().find(|m| m.base == base);
        if reason == crate::tls::DLL_THREAD_ATTACH {
            if let Some(tls) = module_tls {
                call_tls_on(tls)?;
            }
        }
        if module.entry_point != 0 {
            let result = call_dll_main_on(
                s,
                &module.name,
                module.entry_point as usize,
                base,
                reason,
                reserved,
                stack_top,
            );
            if reason != DLL_PROCESS_DETACH {
                result?;
            }
        }
        if reason != crate::tls::DLL_THREAD_ATTACH {
            if let Some(tls) = module_tls {
                let result = call_tls_on(tls);
                if reason != DLL_PROCESS_DETACH {
                    result?;
                }
            }
        }
    }
    if reason == crate::tls::DLL_THREAD_DETACH {
        if let Some(module) = executable_tls {
            call_tls_on(module)?;
        }
    }
    Ok(())
}

fn record_reference<H: Host + Sync>(s: &State<'_, H>, base: u64, operation: &str) {
    let references = s
        .module_lifetimes
        .lock()
        .expect("module lifetimes mutex")
        .nodes
        .get(&base)
        .map(|node| node.references);
    s.emit(
        "MODULE.REFERENCE",
        guest_thread::call_event(),
        serde_json::json!({ "base": format!("{base:#x}"), "operation": operation }),
        serde_json::json!({ "direct_references": references, "pinned": references.is_none() }),
    );
}

/// Detaches a selected set while keeping all its images, metadata and TLS
/// alive until the last callback returns. Then removes records before unmapping.
fn unload<H: Host + Sync>(s: &State<'_, H>, bases: &[u64]) -> Result<(), u64> {
    let modules = s.modules.lock().expect("modules mutex").clone();
    let tls = s.tls_modules.lock().expect("tls mutex").clone();
    let mut exited = None;
    for &base in bases {
        if let Some(module) = modules.iter().find(|m| m.base == base) {
            if module.entry_point != 0 {
                if let Err(code) = call_dll_main(
                    s,
                    &module.name,
                    module.entry_point as usize,
                    base,
                    DLL_PROCESS_DETACH,
                    DYNAMIC_RESERVED,
                ) {
                    exited.get_or_insert(code);
                }
            }
            if let Some(module_tls) = tls.iter().find(|m| m.base == base) {
                if let Err(code) = call_tls(s, module_tls, DLL_PROCESS_DETACH) {
                    exited.get_or_insert(code);
                }
            }
        }
    }
    s.remove_dynamic_tls(bases);
    s.remove_modules(bases);
    s.module_lifetimes
        .lock()
        .expect("module lifetimes mutex")
        .remove(bases);
    let removed = {
        let mut owned = s.dynamic_modules.lock().expect("dynamic modules mutex");
        let mut removed = Vec::new();
        for base in bases {
            if let Some(i) = owned.iter().position(|m| m.image.base() as u64 == *base) {
                removed.push(owned.remove(i));
            }
        }
        removed
    };
    for module in removed {
        s.emit("MODULE.UNLOAD", guest_thread::call_event(),
            serde_json::json!({ "module": module.name, "base": format!("{:#x}", module.image.base()) }), serde_json::json!(null));
        drop(module);
    }
    exited.map_or(Ok(()), Err)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    static UUID_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let s = state.clone();
    registry.register(
        "RPC.UUID.CREATE",
        Evidence::Inferred,
        &["rpcrt4.dll"],
        "UuidCreate",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                return call.set_return_u64(87); // RPC_S_INVALID_ARG
            }
            let sequence = UUID_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let mut uuid = (time ^ (u128::from(std::process::id()) << 64) ^ u128::from(sequence))
                .to_be_bytes();
            uuid[6] = (uuid[6] & 0x0f) | 0x40;
            uuid[8] = (uuid[8] & 0x3f) | 0x80;
            let mut guid = [0u8; 16];
            guid[0..4].copy_from_slice(
                &u32::from_be_bytes(uuid[0..4].try_into().expect("Data1")).to_le_bytes(),
            );
            guid[4..6].copy_from_slice(
                &u16::from_be_bytes(uuid[4..6].try_into().expect("Data2")).to_le_bytes(),
            );
            guid[6..8].copy_from_slice(
                &u16::from_be_bytes(uuid[6..8].try_into().expect("Data3")).to_le_bytes(),
            );
            guid[8..16].copy_from_slice(&uuid[8..16]);
            if s.host.write(output, &guid).is_err() {
                return call.set_return_u64(87);
            }
            call.set_return_u64(0); // RPC_S_OK
        },
    );
    for (function, wide) in [("GetModuleFileNameA", false), ("GetModuleFileNameW", true)] {
        let s = state.clone();
        registry.register(
            "MODULE.FILENAME",
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (handle, buffer, capacity) = (
                    call.u64(0),
                    call.u64(1) as usize,
                    call.u64(2) as u32 as usize,
                );
                let _loader = s.loader_gate.enter();
                let modules = s.modules.lock().expect("modules mutex");
                let module = if handle == 0 {
                    modules.first()
                } else {
                    modules.iter().find(|m| m.base == handle)
                };
                let Some(module) = module else {
                    return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                };
                let Some(path) = module.path.clone() else {
                    return fail(&s, call, 0, ERROR_MOD_NOT_FOUND);
                };
                drop(modules);
                if capacity == 0 {
                    return fail(&s, call, 0, ERROR_INSUFFICIENT_BUFFER);
                }
                let mut bytes = super::window::encode(&path, wide);
                let unit = if wide { 2 } else { 1 };
                let length = bytes.len() / unit;
                let truncated = length >= capacity;
                bytes.truncate(capacity.saturating_sub(1).saturating_mul(unit));
                bytes.resize(bytes.len() + unit, 0);
                if s.host.write(buffer, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                if truncated {
                    s.set_last_error(ERROR_INSUFFICIENT_BUFFER);
                }
                call.set_return_u64(if truncated { capacity } else { length } as u64);
            },
        );
    }

    // HMODULE LoadLibraryA/W(name); LoadLibraryExA/W(name, HANDLE, flags)
    for (function, wide, extended) in [
        ("LoadLibraryA", false, false),
        ("LoadLibraryW", true, false),
        ("LoadLibraryExA", false, true),
        ("LoadLibraryExW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            LIBRARY_LOAD,
            Evidence::Documented,
            DLLS,
            function,
            if extended { 3 } else { 1 },
            move |call| {
                let Some(path) = read_text(&s, wide, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let _loader = s.loader_gate.enter();
                if s.exiting().is_some() {
                    return fail(&s, call, 0, ERROR_MOD_NOT_FOUND);
                }
                let name = module_name(&path);
                let app = s
                    .modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| m.name == name)
                    .map(|m| m.base);
                if let Some(handle) = app.or_else(|| system_handle(&s, &name)) {
                    if !s
                        .module_lifetimes
                        .lock()
                        .expect("module lifetimes mutex")
                        .retain(handle)
                    {
                        return fail(&s, call, 0, ERROR_MOD_NOT_FOUND);
                    }
                    record_reference(&s, handle, "load");
                    return call.set_return_u64(handle);
                }
                match load_dynamic(&s, &name) {
                    LoadOutcome::Loaded(handle) => call.set_return_u64(handle),
                    LoadOutcome::NotFound => fail(&s, call, 0, ERROR_MOD_NOT_FOUND),
                    LoadOutcome::NotLoadable => fail(&s, call, 0, ERROR_BAD_EXE_FORMAT),
                    LoadOutcome::Unresolved => fail(&s, call, 0, ERROR_PROC_NOT_FOUND),
                    LoadOutcome::InitFailed => fail(&s, call, 0, ERROR_DLL_INIT_FAILED),
                    LoadOutcome::Exited(code) => call.request_exit(code),
                }
            },
        );
    }

    // BOOL FreeLibrary(HMODULE): release a direct reference, then collect
    // dynamic modules no longer reachable from a live root.
    let s = state.clone();
    registry.register(
        LIBRARY_FREE,
        Evidence::Inferred,
        DLLS,
        "FreeLibrary",
        1,
        move |call| {
            let _loader = s.loader_gate.enter();
            if s.exiting().is_some() || guest_thread::in_dll_notifications() {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let handle = call.u64(0);
            let known = system_dll_of(&s, handle).is_some()
                || s.modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .any(|m| m.base == handle);
            if !known {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            }
            let dead = {
                let mut lifetimes = s.module_lifetimes.lock().expect("module lifetimes mutex");
                if let Some(node) = lifetimes.nodes.get_mut(&handle) {
                    if node.initializing || node.unloading {
                        return fail(&s, call, 0, ERROR_INVALID_HANDLE);
                    }
                    node.references = node.references.saturating_sub(1);
                } else {
                    // Startup images and system behavior handles are pinned.
                    return call.set_return_u64(1);
                }
                lifetimes.unreachable()
            };
            record_reference(&s, handle, "free");
            match unload(&s, &dead) {
                Ok(()) => call.set_return_u64(1),
                Err(code) => call.request_exit(code),
            }
        },
    );

    // FARPROC GetProcAddress(HMODULE, LPCSTR name-or-ordinal)
    let s = state.clone();
    registry.register(
        LIBRARY_SYMBOL,
        Evidence::Documented,
        DLLS,
        "GetProcAddress",
        2,
        move |call| {
            let _loader = s.loader_gate.enter();
            let (handle, name_ptr) = (call.u64(0), call.u64(1));
            // A value below 64 KiB is an ordinal, not a pointer.
            let wanted: Result<String, u32> = if name_ptr <= 0xFFFF {
                Err(name_ptr as u32)
            } else {
                match read_ansi(s.host, name_ptr as usize, 512) {
                    Ok(n) => Ok(n),
                    Err(_) => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
                }
            };
            // Validate the handle first; resolution by DLL name must never
            // turn an unknown handle into a system-module lookup. Release
            // the module lock before following a chain through other modules.
            let dll = system_dll_of(&s, handle).or_else(|| {
                s.modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| m.base == handle)
                    .map(|m| m.name.clone())
            });
            let address = dll.and_then(|dll| {
                let key = match &wanted {
                    Ok(name) => ExportKey::Name(name),
                    Err(ordinal) => ExportKey::Ordinal(*ordinal),
                };
                // All application forwarder dependencies are already mapped
                // by the loader. An empty batch reuses import resolution
                // against published modules, including its depth bound.
                let batch = DynBatch {
                    order: Vec::new(),
                    init_order: Vec::new(),
                    index: HashMap::new(),
                };
                match resolve_dyn(&s, &batch, &dll, key, 0).ok()? {
                    ResolveOutcome::Guest(address) => Some(address as u64),
                    ResolveOutcome::Host(dll, label) => {
                        // System ordinals do not describe Tequila's stubs.
                        if label.starts_with('#') {
                            return None;
                        }
                        s.symbols
                            .lock()
                            .expect("symbols mutex")
                            .get(&(dll, label))
                            .copied()
                    }
                }
            });
            match address {
                Some(a) => call.set_return_u64(a),
                None => fail(&s, call, 0, ERROR_PROC_NOT_FOUND),
            }
        },
    );
}
