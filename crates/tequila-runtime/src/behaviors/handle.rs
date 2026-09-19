use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::Host;
use tequila_objects::{HandleError, Pseudo};

use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread::{self, PROCESS_ID};
use crate::registry::Registry;

pub const HANDLE_CLOSE: &str = "HANDLE.CLOSE";
pub const HANDLE_DUPLICATE: &str = "HANDLE.DUPLICATE";
pub const HANDLE_ATTRIBUTES_GET: &str = "HANDLE.ATTRIBUTES.GET";
pub const HANDLE_ATTRIBUTES_SET: &str = "HANDLE.ATTRIBUTES.SET";
pub const PROCESS_CURRENT: &str = "PROCESS.CURRENT";
pub const THREAD_CURRENT: &str = "THREAD.CURRENT";
pub const PROCESS_ID_GET: &str = "PROCESS.ID";
pub const THREAD_ID_GET: &str = "THREAD.ID";

const DUPLICATE_CLOSE_SOURCE: u32 = 0x1;
const DUPLICATE_SAME_ACCESS: u32 = 0x2;
const HANDLE_FLAG_INHERIT: u32 = 0x1;
const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 0x2;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // BOOL CloseHandle(HANDLE hObject)
    let s = state.clone();
    registry.register(
        HANDLE_CLOSE,
        Evidence::Documented,
        DLLS,
        "CloseHandle",
        1,
        move |call| {
            let value = call.u64(0);
            // Documented: closing a pseudo-handle has no effect. The value it
            // returns is not documented (INFERRED: TRUE).
            if s.handles.pseudo(value).is_some() {
                return call.set_return_u64(1);
            }
            match s.handles.close(value) {
                Ok(()) => call.set_return_u64(1),
                // A protected handle's failure code is INFERRED.
                Err(HandleError::Invalid | HandleError::ProtectedFromClose) => {
                    s.set_last_error(ERROR_INVALID_HANDLE);
                    call.set_return_u64(0);
                }
            }
        },
    );

    // BOOL DuplicateHandle(HANDLE hSourceProcessHandle, HANDLE hSourceHandle,
    //     HANDLE hTargetProcessHandle, LPHANDLE lpTargetHandle,
    //     DWORD dwDesiredAccess, BOOL bInheritHandle, DWORD dwOptions)
    let s = state.clone();
    registry.register(
        HANDLE_DUPLICATE,
        Evidence::Documented,
        DLLS,
        "DuplicateHandle",
        7,
        move |call| duplicate_handle(&s, call),
    );

    // BOOL GetHandleInformation(HANDLE hObject, LPDWORD lpdwFlags)
    let s = state.clone();
    registry.register(
        HANDLE_ATTRIBUTES_GET,
        Evidence::Documented,
        DLLS,
        "GetHandleInformation",
        2,
        move |call| {
            let (value, out) = (call.u64(0), call.u64(1) as usize);
            let attributes = match s.handles.attributes(value) {
                Ok(a) => a,
                Err(_) => return fail(&s, call, ERROR_INVALID_HANDLE),
            };
            let mut flags = 0;
            if attributes.inherit {
                flags |= HANDLE_FLAG_INHERIT;
            }
            if attributes.protect_from_close {
                flags |= HANDLE_FLAG_PROTECT_FROM_CLOSE;
            }
            if s.host.write(out, &flags.to_le_bytes()).is_err() {
                return fail(&s, call, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );

    // BOOL SetHandleInformation(HANDLE hObject, DWORD dwMask, DWORD dwFlags)
    let s = state.clone();
    registry.register(
        HANDLE_ATTRIBUTES_SET,
        Evidence::Documented,
        DLLS,
        "SetHandleInformation",
        3,
        move |call| {
            let (value, mask, flags) = (call.u64(0), call.u64(1) as u32, call.u64(2) as u32);
            let pick = |bit: u32| (mask & bit != 0).then_some(flags & bit != 0);
            match s.handles.set_attributes(
                value,
                pick(HANDLE_FLAG_INHERIT),
                pick(HANDLE_FLAG_PROTECT_FROM_CLOSE),
            ) {
                Ok(()) => call.set_return_u64(1),
                Err(_) => fail(&s, call, ERROR_INVALID_HANDLE),
            }
        },
    );

    // HANDLE GetCurrentProcess(void), HANDLE GetCurrentThread(void)
    let s = state.clone();
    registry.register(
        PROCESS_CURRENT,
        Evidence::Documented,
        DLLS,
        "GetCurrentProcess",
        0,
        move |call| {
            call.set_return_u64(s.handles.pseudo_value(Pseudo::CurrentProcess));
        },
    );
    let s = state.clone();
    registry.register(
        THREAD_CURRENT,
        Evidence::Documented,
        DLLS,
        "GetCurrentThread",
        0,
        move |call| {
            call.set_return_u64(s.handles.pseudo_value(Pseudo::CurrentThread));
        },
    );

    // DWORD GetCurrentProcessId(void), DWORD GetCurrentThreadId(void)
    registry.register(
        PROCESS_ID_GET,
        Evidence::Documented,
        DLLS,
        "GetCurrentProcessId",
        0,
        |call| {
            call.set_return_u64(u64::from(PROCESS_ID));
        },
    );
    registry.register(
        THREAD_ID_GET,
        Evidence::Documented,
        DLLS,
        "GetCurrentThreadId",
        0,
        |call| {
            call.set_return_u64(u64::from(guest_thread::current_id()));
        },
    );
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

fn duplicate_handle<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (source_process, source, target_process) = (call.u64(0), call.u64(1), call.u64(2));
    let out = call.u64(3) as usize;
    let (desired, inherit, options) = (
        call.u64(4) as u32,
        call.u64(5) as u32 != 0,
        call.u64(6) as u32,
    );

    // Only this process can be a source or target so far: there are no
    // other processes. (Real handles to other processes arrive with them.)
    if !state.is_this_process(source_process) || !state.is_this_process(target_process) {
        return fail(state, call, ERROR_INVALID_HANDLE);
    }
    let close_source = options & DUPLICATE_CLOSE_SOURCE != 0;
    // Documented: the target pointer may be NULL only with CLOSE_SOURCE.
    if out == 0 && !close_source {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    }
    // A bad output pointer must fail before anything changes.
    if out != 0 {
        let mut probe = [0u8; 8];
        if state.host.read(out, &mut probe).is_err() || state.host.write(out, &probe).is_err() {
            return fail(state, call, ERROR_NOACCESS);
        }
    }

    let access = (options & DUPLICATE_SAME_ACCESS == 0).then_some(desired);
    let new = if let Some(pseudo) = state.handles.pseudo(source) {
        // A pseudo-handle duplicates into a real handle to the process or
        // thread itself; there is no source entry to close.
        let (object, granted) = match pseudo {
            Pseudo::CurrentProcess => (state.process_ref(), 0x1F_FFFF),
            Pseudo::CurrentThread => (state.current_thread_ref(), 0x1F_FFFF),
        };
        let attributes = tequila_objects::HandleAttributes {
            inherit,
            protect_from_close: false,
        };
        Ok(state
            .handles
            .insert(object, access.unwrap_or(granted), attributes))
    } else {
        state
            .handles
            .duplicate(source, &state.handles, access, inherit, close_source)
    };

    match new {
        Ok(handle) => {
            if out != 0 {
                let _ = state.host.write(out, &handle.to_le_bytes()); // probed above
            } else {
                // CLOSE_SOURCE with no target: the duplicate is not wanted.
                let _ = state.handles.close(handle);
            }
            call.set_return_u64(1);
        }
        Err(_) => fail(state, call, ERROR_INVALID_HANDLE),
    }
}
