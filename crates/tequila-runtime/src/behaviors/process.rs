use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use super::win32::error_of_heap;
use crate::evidence::Evidence;
use crate::registry::Registry;

/// Terminate the process. Behavior identifier as it appears in traces.
pub const PROCESS_EXIT: &str = "PROCESS.EXIT";
/// The process's command line, as `tequila run` was given it. Behavior
/// identifier as it appears in traces.
pub const COMMAND_LINE_GET: &str = "PROCESS.COMMAND_LINE.GET";

/// A process exit code: 32 bits, as Windows defines it (`UINT` for
/// `ExitProcess`, `NTSTATUS` values are also carried in it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCode(pub u32);

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // VOID ExitProcess(UINT uExitCode). kernelbase.dll is where modern
    // Windows implements it; kernel32.dll forwards there.
    let s = state.clone();
    registry.register(
        PROCESS_EXIT,
        // Microsoft documents ExitProcess's signature and that its argument
        // becomes the process exit code.
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "ExitProcess",
        1,
        move |call| {
            // The argument is a 32-bit UINT; the upper half of RCX is
            // undefined.
            let code = ExitCode(call.u64(0) as u32);
            // The whole process ends, not just the calling thread: every
            // other thread is woken and stopped, and this one is unwound
            // with the code.
            s.begin_process_exit(code.0);
            call.request_exit(u64::from(code.0));
        },
    );

    // LPSTR GetCommandLineA(void); LPWSTR GetCommandLineW(void). Documented
    // to return the process's command line as a single string, valid for
    // its whole life, in whichever encoding the caller asked for by name.
    for (function, wide) in [("GetCommandLineA", false), ("GetCommandLineW", true)] {
        let s = state.clone();
        registry.register(
            COMMAND_LINE_GET,
            Evidence::Documented,
            &["kernel32.dll", "kernelbase.dll"],
            function,
            0,
            move |call| match s.command_line_ptr(wide) {
                Ok(ptr) => call.set_return_u64(ptr),
                Err(e) => {
                    s.set_last_error(error_of_heap(&e));
                    call.set_return_u64(0);
                }
            },
        );
    }

    // void GetStartupInfoA/W(STARTUPINFO *): a process started with nothing
    // asked of it: every field zero but `cb`, and the window shown as
    // SW_SHOWDEFAULT would ask (`wShowWindow` is 0, flags 0, so the program
    // does not use it).
    for (function, wide) in [("GetStartupInfoA", false), ("GetStartupInfoW", true)] {
        let s = state.clone();
        registry.register(
            COMMAND_LINE_GET,
            Evidence::Documented,
            &["kernel32.dll", "kernelbase.dll"],
            function,
            1,
            move |call| {
                let _ = wide;
                let mut info = vec![0u8; 104];
                info[..4].copy_from_slice(&104u32.to_le_bytes());
                if s.host.write(call.u64(0) as usize, &info).is_err() {
                    s.set_last_error(998);
                }
            },
        );
    }

    // FARPROC GetProcAddress(HMODULE, LPCSTR): no module exports anything a
    // program can look up yet, so it fails as it does for a name a module
    // does not have (ERROR_PROC_NOT_FOUND). Programs that look up optional
    // functions handle that; ones that do not stop at the NULL.
    {
        let s = state.clone();
        registry.register(
            COMMAND_LINE_GET,
            Evidence::Inferred,
            &["kernel32.dll", "kernelbase.dll"],
            "GetProcAddress",
            2,
            move |call| {
                s.set_last_error(127);
                call.set_return_u64(0);
            },
        );
    }

    // void InitCommonControls(void); BOOL InitCommonControlsEx(const INITCOMMONCONTROLSEX *)
    // The common controls are not classes Tequila has, so registering them
    // does nothing (and succeeds).
    registry.register(
        COMMAND_LINE_GET,
        Evidence::Inferred,
        &["comctl32.dll"],
        "InitCommonControls",
        0,
        move |call| call.set_return_u64(0),
    );
    registry.register(
        COMMAND_LINE_GET,
        Evidence::Inferred,
        &["comctl32.dll"],
        "InitCommonControlsEx",
        1,
        move |call| call.set_return_u64(1),
    );
}
