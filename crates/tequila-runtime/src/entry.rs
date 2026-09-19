use std::time::Instant;

use tequila_abi::{call_on_stack, Arg};
use tequila_host::HostMemory;
use tequila_loader::MappedImage;
use tequila_observe::{EventBuilder, FlightRecorder};
use tequila_pe::Machine;

use crate::error::RuntimeError;
use crate::imports::BoundImports;
use crate::registry::Registry;
use crate::stack::GuestStack;

const MODULE: &str = "tequila-runtime";

/// No thread model exists yet (that is TQ17); events recorded while running
/// an image are attributed to this placeholder thread identifier.
const MAIN_THREAD: u64 = 1;

/// What running an image's entry point produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryOutcome {
    /// The entry point's return value: `EAX`, as a Windows exit code.
    pub exit_code: u32,
    /// True if the guest stopped by calling an import that requested an exit
    /// (`ExitProcess` and its kin) rather than by returning from its entry
    /// point. The exit code means the same either way.
    pub exited: bool,
    /// Where the guest stack lived while the entry point ran. It is
    /// released by the time this is returned; the addresses are for
    /// diagnostics.
    pub stack_limit: usize,
    pub stack_top: usize,
}

/// Runs `image`'s entry point to completion on a fresh guest stack and
/// returns what it returned.
///
/// The entry point is called the way Windows calls a process entry: no
/// meaningful arguments (`RCX`, which holds the PEB address on Windows, is
/// zero because there is no PEB yet) and an integer result taken as the
/// exit code.
///
/// The image's imports are bound against `registry` first: each imported
/// function that has a behavior registered runs it, and one that does not
/// stops the guest if it is ever called, with
/// [`RuntimeError::UnresolvedImportCalled`] naming it. An image that never
/// calls an unimplemented import runs to completion however many it
/// declares.
///
/// Refusals ([`RuntimeError`] other than `Memory`/`Abi`/`Loader`) happen
/// before any guest code runs. Once it does, this function trusts the
/// guest: a runaway or faulting guest takes the process down, and
/// hardening against that is later work. What is recorded first is
/// therefore the `ENTRY.CALL` event, so the flight recorder always names
/// what was executing.
///
/// `host` must be the backend `image` was mapped with.
pub fn run_entry_point<'a, H: HostMemory>(
    image: &MappedImage<'_, H>,
    host: &'a H,
    registry: &'a Registry<'a>,
    recorder: Option<&'a FlightRecorder>,
) -> Result<EntryOutcome, RuntimeError> {
    check_runnable(image)?;
    let imports = BoundImports::bind(image, host, registry, recorder)?;

    let stack = GuestStack::create(host, image.traits().stack_reserve)?;
    let entry = image.entry_point();

    let stack_event = recorder.map(|r| {
        let id = r.next_event_id();
        r.record(
            EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "STACK.CREATE")
                .arguments(serde_json::json!({
                    "requested": image.traits().stack_reserve,
                    "limit": format!("{:#x}", stack.limit()),
                    "top": format!("{:#x}", stack.top()),
                    "size": stack.size(),
                }))
                .host_operation("mmap+mprotect")
                .build(),
        );
        id
    });

    let call_event = recorder.map(|r| {
        let id = r.next_event_id();
        let mut event =
            EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "ENTRY.CALL").arguments(
                serde_json::json!({
                    "entry": format!("{entry:#x}"),
                    "image_base": format!("{:#x}", image.base()),
                    "rebased": image.needs_rebase(),
                    "stack_top": format!("{:#x}", stack.top()),
                }),
            );
        if let Some(parent) = stack_event {
            event = event.parent(parent);
        }
        r.record(event.build());
        id
    });
    imports.set_parent(call_event);

    let started = Instant::now();
    // Safety: `check_runnable` established that `entry` lies in an
    // executable section of an x86-64 executable image with nothing left
    // unresolved; `stack` is a private read-write range with a guard page
    // below it.
    let returned = unsafe { call_on_stack(stack.top(), entry, &[Arg::Int(0)]) }?;
    let exit_code = returned.as_u32();

    if let (Some(r), Some(call)) = (recorder, call_event) {
        let id = r.next_event_id();
        r.record(
            EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "ENTRY.RETURN")
                .parent(call)
                .result(serde_json::json!({
                    "exit_code": exit_code,
                    "exited": returned.exited(),
                }))
                .duration(started.elapsed())
                .build(),
        );
    }

    if let Some(unresolved) = imports.unresolved_call() {
        return Err(RuntimeError::UnresolvedImportCalled {
            dll: unresolved.dll,
            function: unresolved.function,
        });
    }

    Ok(EntryOutcome {
        exit_code,
        exited: returned.exited(),
        stack_limit: stack.limit(),
        stack_top: stack.top(),
    })
}

fn check_runnable<H: HostMemory>(image: &MappedImage<'_, H>) -> Result<(), RuntimeError> {
    let traits = image.traits();
    if traits.machine != Machine::Amd64 {
        return Err(RuntimeError::UnsupportedMachine(traits.machine));
    }
    if traits.is_dll {
        return Err(RuntimeError::NotAnExecutable);
    }
    if traits.has_tls {
        return Err(RuntimeError::UnsupportedTls);
    }

    let rva = image.entry_point_rva();
    let in_executable_section = image
        .sections()
        .iter()
        .any(|s| s.protection.execute && rva >= s.rva && (rva - s.rva) < s.size);
    if !in_executable_section {
        return Err(RuntimeError::EntryPointNotExecutable { rva });
    }
    Ok(())
}
