use std::time::Instant;

use tequila_abi::{call_on_stack, Arg, ReturnValue};
use tequila_host::HostMemory;
use tequila_loader::MappedImage;
use tequila_observe::{EventBuilder, EventId, FlightRecorder};
use tequila_pe::Machine;

use crate::error::RuntimeError;
use crate::imports::{BoundImports, View};
use crate::modules::{Loaded, ModuleProvider, ModuleSet, NoModules};
use crate::registry::Registry;
use crate::stack::GuestStack;
use std::mem::ManuallyDrop;

const MODULE: &str = "tequila-runtime";

/// No thread model exists yet (that is TQ17); events recorded while running
/// an image are attributed to this placeholder thread identifier.
const MAIN_THREAD: u64 = 1;

/// What running an image produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryOutcome {
    /// The process exit code: the entry point's return value (`EAX`), or
    /// what a call like `ExitProcess` asked for.
    pub exit_code: u32,
    /// True if the guest stopped by calling an import that requested an exit
    /// (`ExitProcess` and its kin) rather than by returning from its entry
    /// point. The exit code means the same either way.
    pub exited: bool,
    /// How many guest threads were still running when the process ended and
    /// could not be stopped: threads that never call into Tequila, which
    /// nothing can interrupt. Their stacks and every image, DLL and stub
    /// they might use are *leaked* rather than unmapped underneath them, so
    /// the caller should end the host process (as `tequila run` does) rather
    /// than carry on.
    pub abandoned_threads: usize,
    /// Where the guest stack lived while the guest ran. It is
    /// released by the time this is returned; the addresses are for
    /// diagnostics.
    pub stack_limit: usize,
    pub stack_top: usize,
}

const DLL_PROCESS_DETACH: u64 = 0;
const DLL_PROCESS_ATTACH: u64 = 1;
const STATIC_LOAD_RESERVED: u64 = 1;

/// Runs `image`'s entry point to completion on a fresh guest stack and
/// returns what it returned. Equivalent to [`run_image`] for an image with
/// no application DLLs.
pub fn run_entry_point<'a, H: HostMemory>(
    image: &MappedImage<'_, H>,
    host: &'a H,
    registry: &'a Registry<'a>,
    recorder: Option<&'a FlightRecorder>,
) -> Result<EntryOutcome, RuntimeError> {
    run_image(image, host, &NoModules, registry, recorder)
}

/// Runs a process: loads the application DLLs `image` depends on (asking
/// `modules` for each by name), binds every module's imports, runs each
/// DLL's `DllMain(DLL_PROCESS_ATTACH)` in dependency order, calls the
/// image's entry point, and finally sends `DLL_PROCESS_DETACH` to the
/// DLLs in reverse order.
///
/// The entry point is called the way Windows calls a process entry: no
/// meaningful arguments (`RCX`, which holds the PEB address on Windows, is
/// zero because there is no PEB yet) and an integer result taken as the
/// exit code.
///
/// Imports from an application DLL are linked straight to its exports,
/// following forwarders; a function it does not export is an error, as on
/// Windows. Every other import is a Windows system symbol, bound against
/// `registry`: one with a behavior runs it, and one without stops the guest
/// if it is ever called, with [`RuntimeError::UnresolvedImportCalled`]
/// naming it. An image that never calls an unimplemented import runs to
/// completion however many it declares.
///
/// A `DllMain` that returns FALSE for attach fails the process with
/// [`RuntimeError::DllInitFailed`], after the DLLs already initialized are
/// detached. (INFERRED: that unwinding is what Windows does; see
/// docs/BEHAVIOR_LEDGER.md.)
///
/// Refusals happen before any guest code runs. Once it does, this function
/// trusts the guest: a runaway or faulting guest takes the process down,
/// and hardening against that is later work. What is recorded first is
/// therefore each guest call's event, so the flight recorder always names
/// what was executing.
///
/// `host` must be the backend `image` was mapped with.
pub fn run_image<'a, H: HostMemory>(
    image: &MappedImage<'_, H>,
    host: &'a H,
    modules: &dyn ModuleProvider,
    registry: &'a Registry<'a>,
    recorder: Option<&'a FlightRecorder>,
) -> Result<EntryOutcome, RuntimeError> {
    check_runnable(image)?;
    registry.loaded_modules(Vec::new());
    registry.begin_run(recorder);
    let set = ModuleSet::load(image, host, modules, recorder)?;
    let mut infos = vec![crate::registry::ModuleInfo {
        name: String::new(),
        path: None,
        base: image.base() as u64,
        size: image.size(),
        entry_point: entry_point_of(image),
        resources: image.resources().cloned(),
        exports: image.exports().to_vec(),
        functions: functions_of(image),
        function_table_rva: image.exception_table().1,
        sections: image.sections().to_vec(),
    }];
    infos.extend(set.modules.iter().map(|m| crate::registry::ModuleInfo {
        name: m.name.clone(),
        path: m.path.clone(),
        base: m.image.base() as u64,
        size: m.image.size(),
        entry_point: entry_point_of(&m.image),
        resources: m.image.resources().cloned(),
        exports: m.image.exports().to_vec(),
        functions: functions_of(&m.image),
        function_table_rva: m.image.exception_table().1,
        sections: m.image.sections().to_vec(),
    }));

    let mut views = vec![View { name: "exe", image }];
    views.extend(set.modules.iter().map(|m| View {
        name: &m.name,
        image: &m.image,
    }));
    let app_index: std::collections::HashMap<String, usize> = set
        .index()
        .iter()
        .map(|(name, &i)| (name.clone(), i + 1))
        .collect();
    let imports = BoundImports::bind(&views, &app_index, host, registry, recorder)?;
    drop(views);
    let tls_images: Vec<&MappedImage<'_, H>> = std::iter::once(image)
        .chain(set.modules.iter().map(|m| &m.image))
        .collect();
    let tls_modules = crate::tls::collect(&tls_images, host)?;
    if let Some(hooks) = registry.process_hooks() {
        (hooks.symbols)(imports.symbol_addresses());
        (hooks.tls)(tls_modules.clone());
    }
    let stack = GuestStack::create(host, image.traits().stack_reserve)?;

    registry.loaded_modules(infos);

    // What guest threads might still be running when this returns is
    // decided below; until then nothing here may be dropped early, and if
    // any thread cannot be stopped none of it is dropped at all.
    let set = ManuallyDrop::new(set);
    let imports = ManuallyDrop::new(imports);
    let stack = ManuallyDrop::new(stack);

    let outcome = run_process(
        image,
        &set,
        &imports,
        &stack,
        registry,
        recorder,
        &tls_modules,
    );

    // The process is over on every path, including errors: stop its
    // threads (a no-op if the run already did).
    let abandoned = registry.end_process(outcome.as_ref().map_or(0, |o| o.exit_code));
    if abandoned == 0 {
        registry.loaded_modules(Vec::new());
        let (mut set, mut imports, mut stack) = (set, imports, stack);
        // Safety: no guest thread is running, so nothing uses these, and
        // each is dropped once.
        unsafe {
            ManuallyDrop::drop(&mut stack);
            ManuallyDrop::drop(&mut imports);
            ManuallyDrop::drop(&mut set);
        }
    }
    outcome.map(|mut o| {
        o.abandoned_threads = abandoned;
        o
    })
}

/// Everything between "the modules are mapped and bound" and "the process is
/// over": attach the DLLs, run the entry point, end the process's threads,
/// detach.
fn run_process<'a, H: HostMemory>(
    image: &MappedImage<'_, H>,
    set: &ModuleSet<'_, H>,
    imports: &BoundImports<'_, H>,
    stack: &GuestStack<'_, H>,
    registry: &'a Registry<'a>,
    recorder: Option<&'a FlightRecorder>,
    tls: &[crate::tls::TlsModule],
) -> Result<EntryOutcome, RuntimeError> {
    // The TLS callbacks of one module, or all, with `reason`; `true` if one
    // ended the process.
    let callbacks = |only: Option<u64>, reason: u64| -> Result<bool, RuntimeError> {
        let current = registry
            .process_hooks()
            .map(|h| (h.tls_snapshot)())
            .unwrap_or_else(|| tls.to_vec());
        let chosen: Vec<crate::tls::TlsModule> = current
            .iter()
            .filter(|m| only.is_none_or(|b| m.base == b))
            .cloned()
            .collect();
        // Safety: the modules are mapped and bound, and `stack` is a private
        // stack with a guard page below.
        unsafe {
            crate::tls::call_callbacks_reserved(
                stack.top(),
                &chosen,
                reason,
                u64::from(reason == crate::tls::DLL_PROCESS_DETACH),
            )
        }
    };
    let stack_event = record(
        recorder,
        "STACK.CREATE",
        None,
        serde_json::json!({
            "requested": image.traits().stack_reserve,
            "limit": format!("{:#x}", stack.limit()),
            "top": format!("{:#x}", stack.top()),
            "size": stack.size(),
        }),
    );

    // The thread environment block, before any guest code runs: real
    // programs read `gs:[0x30]` and `gs:[0x60]` from their first
    // instructions.
    if let Some(hooks) = registry.process_hooks() {
        (hooks.main_thread_block)(
            image.base() as u64,
            stack.top() as u64,
            stack.limit() as u64,
        );
    }

    // DLL_PROCESS_ATTACH, dependencies first. A DllMain that stops the
    // guest (ExitProcess, or an unimplemented import) ends the run there.
    let mut attached: Vec<&Loaded<'_, H>> = Vec::new();
    let mut ended: Option<u32> = None;
    let mut failed: Option<&str> = None;
    for &i in &set.init_order {
        let module = &set.modules[i];
        if callbacks(
            Some(module.image.base() as u64),
            crate::tls::DLL_PROCESS_ATTACH,
        )? {
            ended = Some(registry_exit_code(registry, 0));
            break;
        }
        if module.image.entry_point_rva() == 0 {
            if let Some(hooks) = registry.process_hooks() {
                (hooks.module_initialized)(module.image.base() as u64);
            }
            attached.push(module);
            continue;
        }
        // `lpvReserved` for attach is non-NULL for a DLL loaded through an
        // import table (documented), which every module here is. Windows
        // passes a pointer to context; nothing here has one to give, so
        // it is a non-null placeholder that must not be dereferenced.
        let returned = call_dll_main(
            stack,
            module,
            DLL_PROCESS_ATTACH,
            STATIC_LOAD_RESERVED,
            recorder,
            imports,
        )?;
        if returned.exited() {
            ended = Some(returned.as_u32());
            break;
        }
        if returned.as_u32() == 0 {
            failed = Some(&module.name);
            break;
        }
        attached.push(module);
        if let Some(hooks) = registry.process_hooks() {
            (hooks.module_initialized)(module.image.base() as u64);
        }
    }

    let mut result = ended.map(|code| (code, true));
    if result.is_none() && failed.is_none() {
        if callbacks(Some(image.base() as u64), crate::tls::DLL_PROCESS_ATTACH)? {
            result = Some((registry_exit_code(registry, 0), true));
        } else {
            result = Some(call_entry(image, stack, stack_event, recorder, imports)?);
        }
    }

    // The main thread is done, so the process is ending: every other thread
    // is woken and joined (or abandoned) before the DLLs are told, as
    // Windows terminates the other threads first.
    let abandoned = registry.end_process(result.map_or(0, |(code, _)| code));
    // A code passed to ExitProcess by another thread wins over the main
    // thread's own return value.
    let result = result.map(|(code, exited)| (registry_exit_code(registry, code), exited));

    // Final notifications run only after every other thread has stopped.
    // An abandoned thread may hold the loader gate or still execute guest
    // code, so retain mappings and skip notifications on that path.
    if abandoned == 0 {
        let _shutdown = crate::guest_thread::allow_shutdown_notifications();
        if let Some(hooks) = registry.process_hooks() {
            let _ = (hooks.dll_notifications)(stack.top(), crate::tls::DLL_PROCESS_DETACH);
        }
        // Dynamic DLLs initialized later detach before the startup DLLs.
        for module in attached.iter().rev() {
            if module.image.entry_point_rva() != 0 {
                call_dll_main(stack, module, DLL_PROCESS_DETACH, 1, recorder, imports)?;
            }
            let _ = callbacks(
                Some(module.image.base() as u64),
                crate::tls::DLL_PROCESS_DETACH,
            )?;
        }
        let _ = callbacks(Some(image.base() as u64), crate::tls::DLL_PROCESS_DETACH)?;
    }

    if let Some(dll) = failed {
        return Err(RuntimeError::DllInitFailed {
            dll: dll.to_string(),
        });
    }
    if let Some(unresolved) = imports.unresolved_call() {
        return Err(RuntimeError::UnresolvedImportCalled {
            dll: unresolved.dll,
            function: unresolved.function,
        });
    }

    let (exit_code, exited) = result.expect("a run that did not fail has a result");
    Ok(EntryOutcome {
        exit_code,
        exited,
        abandoned_threads: abandoned,
        stack_limit: stack.limit(),
        stack_top: stack.top(),
    })
}

/// The process's exit code if something already began it exiting with one
/// (`ExitProcess` from any thread), else `fallback`.
fn registry_exit_code(registry: &Registry<'_>, fallback: u32) -> u32 {
    registry
        .process_hooks()
        .and_then(|h| (h.exiting)())
        .unwrap_or(fallback)
}

/// Calls the main image's entry point; returns `(exit code, exited)`.
fn call_entry<H: HostMemory>(
    image: &MappedImage<'_, H>,
    stack: &GuestStack<'_, H>,
    stack_event: Option<EventId>,
    recorder: Option<&FlightRecorder>,
    imports: &BoundImports<'_, H>,
) -> Result<(u32, bool), RuntimeError> {
    let entry = image.entry_point();
    let call_event = record(
        recorder,
        "ENTRY.CALL",
        stack_event,
        serde_json::json!({
            "entry": format!("{entry:#x}"),
            "image_base": format!("{:#x}", image.base()),
            "rebased": image.needs_rebase(),
            "stack_top": format!("{:#x}", stack.top()),
        }),
    );
    imports.set_parent(call_event);

    let started = Instant::now();
    // Safety: `check_runnable` established that `entry` lies in an
    // executable section of an x86-64 executable image; its imports are
    // bound; `stack` is a private read-write range with a guard page below.
    let returned = unsafe { call_on_stack(stack.top(), entry, &[Arg::Int(0)]) }?;
    record_return(
        recorder,
        "ENTRY.RETURN",
        call_event,
        serde_json::json!({
            "exit_code": returned.as_u32(),
            "exited": returned.exited(),
        }),
        started,
    );
    imports.set_parent(None);
    Ok((returned.as_u32(), returned.exited()))
}

/// Calls a DLL's `DllMain(base, reason, reserved)` on the guest stack,
/// recording the call before it runs and its result after.
fn call_dll_main<H: HostMemory>(
    stack: &GuestStack<'_, H>,
    module: &Loaded<'_, H>,
    reason: u64,
    reserved: u64,
    recorder: Option<&FlightRecorder>,
    imports: &BoundImports<'_, H>,
) -> Result<ReturnValue, RuntimeError> {
    let (call_name, return_name, reason_name) = if reason == DLL_PROCESS_ATTACH {
        ("MODULE.INIT", "MODULE.INIT.RETURN", "DLL_PROCESS_ATTACH")
    } else {
        (
            "MODULE.DETACH",
            "MODULE.DETACH.RETURN",
            "DLL_PROCESS_DETACH",
        )
    };
    let entry = module.image.entry_point();
    let call_event = record(
        recorder,
        call_name,
        None,
        serde_json::json!({
            "module": module.name,
            "entry": format!("{entry:#x}"),
            "reason": reason_name,
            "reserved": reserved,
        }),
    );
    imports.set_parent(call_event);

    let started = Instant::now();
    let args = [
        Arg::Int(module.image.base() as u64),
        Arg::Int(reason),
        Arg::Int(reserved),
    ];
    // Safety: `check_loadable` established that the DLL's entry point lies
    // in an executable section of an x86-64 DLL; its imports are bound;
    // `stack` is a private read-write range with a guard page below.
    let returned = unsafe { call_on_stack(stack.top(), entry, &args) }?;
    record_return(
        recorder,
        return_name,
        call_event,
        serde_json::json!({
            "returned": returned.as_u32(),
            "exited": returned.exited(),
        }),
        started,
    );
    imports.set_parent(None);
    Ok(returned)
}

fn record(
    recorder: Option<&FlightRecorder>,
    behavior: &str,
    parent: Option<EventId>,
    arguments: serde_json::Value,
) -> Option<EventId> {
    let r = recorder?;
    let id = r.next_event_id();
    let mut event = EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, behavior)
        .arguments(arguments);
    if let Some(parent) = parent {
        event = event.parent(parent);
    }
    r.record(event.build());
    Some(id)
}

fn record_return(
    recorder: Option<&FlightRecorder>,
    behavior: &str,
    call: Option<EventId>,
    result: serde_json::Value,
    started: Instant,
) {
    let (Some(r), Some(call)) = (recorder, call) else {
        return;
    };
    let id = r.next_event_id();
    r.record(
        EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, behavior)
            .parent(call)
            .result(result)
            .duration(started.elapsed())
            .build(),
    );
}

/// Whether `image`'s entry point lies inside an executable section.
pub(crate) fn entry_is_executable<H: HostMemory>(image: &MappedImage<'_, H>) -> bool {
    let rva = image.entry_point_rva();
    image
        .sections()
        .iter()
        .any(|s| s.protection.execute && rva >= s.rva && (rva - s.rva) < s.size)
}

fn check_runnable<H: HostMemory>(image: &MappedImage<'_, H>) -> Result<(), RuntimeError> {
    let traits = image.traits();
    if traits.machine != Machine::Amd64 {
        return Err(RuntimeError::UnsupportedMachine(traits.machine));
    }
    if traits.is_dll {
        return Err(RuntimeError::NotAnExecutable);
    }
    if !entry_is_executable(image) {
        return Err(RuntimeError::EntryPointNotExecutable {
            rva: image.entry_point_rva(),
        });
    }
    Ok(())
}

/// An image's entry point as an absolute address, or 0 for one with none
/// (a resource-only DLL). For `ModuleInfo::entry_point`.
pub(crate) fn entry_point_of<H: HostMemory>(image: &MappedImage<'_, H>) -> u64 {
    if image.entry_point_rva() == 0 {
        0
    } else {
        image.entry_point() as u64
    }
}

/// An image's `.pdata` as the unwinder's own type.
pub(crate) fn functions_of<H: HostMemory>(
    image: &MappedImage<'_, H>,
) -> Vec<tequila_unwind::RuntimeFunction> {
    image
        .exception_table()
        .0
        .iter()
        .map(|f| tequila_unwind::RuntimeFunction {
            begin: f.begin_address,
            end: f.end_address,
            unwind_info: f.unwind_info_address,
        })
        .collect()
}
