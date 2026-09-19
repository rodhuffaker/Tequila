use tequila_abi::ImportCall;

use crate::evidence::Evidence;
use crate::registry::Registry;

/// Terminate the process. Behavior identifier as it appears in traces.
pub const PROCESS_EXIT: &str = "PROCESS.EXIT";

/// A process exit code: 32 bits, as Windows defines it (`UINT` for
/// `ExitProcess`, `NTSTATUS` values are also carried in it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCode(pub u32);

/// `PROCESS.EXIT(code)`: ends the process with `code`. It does not return
/// to its caller; nothing the guest would have run afterwards runs.
fn process_exit(call: &mut ImportCall, code: ExitCode) {
    call.request_exit(u64::from(code.0));
}

pub(super) fn register(registry: &mut Registry<'_>) {
    // VOID ExitProcess(UINT uExitCode). kernelbase.dll is where modern
    // Windows implements it; kernel32.dll forwards there.
    registry.register(
        PROCESS_EXIT,
        // Microsoft documents ExitProcess's signature and that its argument
        // becomes the process exit code.
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "ExitProcess",
        1,
        |call| {
            // The argument is a 32-bit UINT; the upper half of RCX is
            // undefined.
            let code = ExitCode(call.u64(0) as u32);
            process_exit(call, code);
        },
    );
}
