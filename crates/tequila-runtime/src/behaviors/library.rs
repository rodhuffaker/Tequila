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
//!
//! Two simplifications, both recorded in `docs/BEHAVIOR_LEDGER.md`: an
//! import a run-time load cannot resolve — an application module that does
//! not export what is asked of it, or a system symbol with no stub at all —
//! fails the whole `LoadLibrary` call, rather than deferring to the first
//! call through it as the static loader does (there is no per-call stub
//! machinery to generate one for on demand here); and a run-time-loaded
//! module's TLS directory, if it has one, is not attached (no thread gets a
//! copy of it), matching the ledger's existing, still-open TLS gap.

use std::collections::HashMap;
use std::sync::Arc;

use tequila_abi::{call as abi_call, Arg};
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

/// The system DLLs some behavior implements, sorted, so a handle is stable
/// for the whole run.
fn system_dlls<H: Host>(s: &State<'_, H>) -> Vec<String> {
    let symbols = s.symbols.lock().expect("symbols mutex");
    let mut dlls: Vec<String> = symbols.keys().map(|(dll, _)| dll.clone()).collect();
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
fn bind_batch<H: Host + Sync>(s: &State<'_, H>, batch: &DynBatch<'_, H>) -> Result<(), ()> {
    for loaded in &batch.order {
        for module in loaded.image.imports() {
            let dll = normalize_dll(&module.name);
            for function in &module.functions {
                let key = match (&function.name, function.ordinal) {
                    (Some(name), _) => ExportKey::Name(name),
                    (None, Some(ordinal)) => ExportKey::Ordinal(u32::from(ordinal)),
                    (None, None) => continue,
                };
                let address = match resolve_dyn(s, batch, &dll, key, 0)? {
                    ResolveOutcome::Guest(address) => address as u64,
                    ResolveOutcome::Host(host_dll, label) => {
                        // Only imports by name can be looked up: an ordinal
                        // system import is never resolvable, matching the
                        // static loader's own rule (`imports.rs`).
                        if label.starts_with('#') {
                            return Err(());
                        }
                        *s.symbols
                            .lock()
                            .expect("symbols mutex")
                            .get(&(host_dll, label))
                            .ok_or(())?
                    }
                };
                loaded
                    .image
                    .write_u64(function.iat_rva, address)
                    .map_err(|_| ())?;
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
    let (call_name, return_name, reason_name) = if reason == DLL_PROCESS_ATTACH {
        ("MODULE.INIT", "MODULE.INIT.RETURN", "DLL_PROCESS_ATTACH")
    } else {
        (
            "MODULE.DETACH",
            "MODULE.DETACH.RETURN",
            "DLL_PROCESS_DETACH",
        )
    };
    let call_event = s.emit(
        call_name,
        guest_thread::call_event(),
        serde_json::json!({ "module": name, "entry": format!("{entry:#x}"), "reason": reason_name }),
        serde_json::json!(null),
    );

    let outer = guest_thread::parent();
    guest_thread::set_parent(call_event.or(outer));
    let args = [Arg::Int(base), Arg::Int(reason), Arg::Int(reserved)];
    // Safety: forwarded from this function's own contract, and `args` holds
    // exactly the three arguments `DllMain` takes.
    let result = unsafe { abi_call(entry, &args) };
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
fn detach<H: Host + Sync>(s: &State<'_, H>, batch: &DynBatch<'_, H>, attached: &[usize]) {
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
}

/// Loads `requested` at run time: maps it and its dependencies, binds every
/// new import, attaches each new module in dependency order, and, on
/// success, publishes them to `ProcessState::modules` so every other
/// behavior (`GetProcAddress`, `GetModuleHandle`, resources, `FreeLibrary`)
/// finds them exactly as it would a statically-loaded module. On any
/// failure nothing is published: a `LoadLibrary` that fails leaves the
/// process exactly as it was, apart from whatever it already mapped and
/// unwound (matching Windows, which does the same host-visible mapping and
/// unmapping around a refused load).
fn load_dynamic<H: Host + Sync>(s: &State<'_, H>, requested: &str) -> LoadOutcome {
    let mut batch = DynBatch {
        order: Vec::new(),
        init_order: Vec::new(),
        index: HashMap::new(),
    };
    if map_closure(s, requested, &mut batch).is_err() {
        return LoadOutcome::NotLoadable;
    }
    if batch.order.is_empty() {
        return LoadOutcome::NotFound;
    }
    if bind_batch(s, &batch).is_err() {
        return LoadOutcome::Unresolved;
    }

    let mut attached: Vec<usize> = Vec::new();
    for &i in &batch.init_order {
        let module = &batch.order[i];
        if module.image.entry_point_rva() == 0 {
            continue; // no DllMain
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
                detach(s, &batch, &attached);
                return LoadOutcome::Exited(code);
            }
            Ok(0) => {
                detach(s, &batch, &attached);
                return LoadOutcome::InitFailed;
            }
            Ok(_) => attached.push(i),
        }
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
        })
        .collect();
    s.append_modules(infos);
    s.dynamic_modules
        .lock()
        .expect("dynamic modules mutex")
        .extend(batch.order);
    LoadOutcome::Loaded(requested_base)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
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
                let name = module_name(&path);
                let app = s
                    .modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| m.name == name)
                    .map(|m| m.base);
                if let Some(handle) = app.or_else(|| system_handle(&s, &name)) {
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

    // BOOL FreeLibrary(HMODULE): every module stays loaded for the life of
    // the process; freeing one is accepted.
    let s = state.clone();
    registry.register(
        LIBRARY_FREE,
        Evidence::Inferred,
        DLLS,
        "FreeLibrary",
        1,
        move |call| {
            let handle = call.u64(0);
            let known = system_dll_of(&s, handle).is_some()
                || s.modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .any(|m| m.base == handle);
            if known {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_HANDLE);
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
            let address = if let Some(dll) = system_dll_of(&s, handle) {
                // Only by name: the system's ordinals are not the ones a real
                // Windows has.
                wanted.ok().and_then(|name| {
                    s.symbols
                        .lock()
                        .expect("symbols mutex")
                        .get(&(dll, name))
                        .copied()
                })
            } else {
                let modules = s.modules.lock().expect("modules mutex");
                modules.iter().find(|m| m.base == handle).and_then(|m| {
                    let export = m.exports.iter().find(|e| match &wanted {
                        Ok(name) => e.name.as_deref() == Some(name.as_str()),
                        Err(ordinal) => e.ordinal == *ordinal,
                    })?;
                    // A forwarded export is not followed here.
                    export
                        .rva
                        .filter(|_| export.forwarder.is_none())
                        .map(|rva| m.base + u64::from(rva))
                })
            };
            match address {
                Some(a) => call.set_return_u64(a),
                None => fail(&s, call, 0, ERROR_PROC_NOT_FOUND),
            }
        },
    );
}
