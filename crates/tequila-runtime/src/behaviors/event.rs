use std::sync::Arc;

use tequila_host::Host;
use tequila_objects::{Event, HandleAttributes, KernelObject, NameError, ObjectType};

use super::guest::{read_ansi, read_wide, StringError};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const EVENT_CREATE: &str = "EVENT.CREATE";
pub const EVENT_OPEN: &str = "EVENT.OPEN";
pub const EVENT_SET: &str = "EVENT.SET";
pub const EVENT_RESET: &str = "EVENT.RESET";

const EVENT_ALL_ACCESS: u32 = 0x1F_0003;
const EVENT_MODIFY_STATE: u32 = 0x0002;
/// Object names are limited to `MAX_PATH` characters (documented).
const MAX_NAME_CHARS: usize = 260;
/// `SECURITY_ATTRIBUTES.bInheritHandle`: offset 16 on x64.
const SECURITY_ATTRIBUTES_INHERIT_OFFSET: usize = 16;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HANDLE CreateEvent{A,W}(LPSECURITY_ATTRIBUTES lpEventAttributes,
    //     BOOL bManualReset, BOOL bInitialState, LPCSTR/LPCWSTR lpName)
    for (function, wide) in [("CreateEventA", false), ("CreateEventW", true)] {
        let s = state.clone();
        registry.register(
            EVENT_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let (attributes, manual, initial, name) = (
                    call.u64(0) as usize,
                    call.u64(1) as u32 != 0,
                    call.u64(2) as u32 != 0,
                    call.u64(3) as usize,
                );
                let inherit = match inherit_of(&s, attributes) {
                    Ok(v) => v,
                    Err(code) => return fail(&s, call, code),
                };
                let name = match read_name(&s, wide, name) {
                    Ok(n) => n,
                    Err(code) => return fail(&s, call, code),
                };
                let dispatcher = s.objects.dispatcher();
                let make =
                    || Arc::new(Event::new(dispatcher, manual, initial)) as Arc<dyn KernelObject>;
                let (object, existed) = match &name {
                    // Documented: an existing event of that name is opened
                    // instead, the other arguments are ignored, and the last
                    // error says so.
                    Some(name) => match s.objects.create_named(name, ObjectType::Event, make) {
                        Ok(found) => found,
                        Err(NameError::TypeMismatch) => {
                            return fail(&s, call, ERROR_INVALID_HANDLE)
                        }
                    },
                    None => (s.objects.create(make()), false),
                };
                if name.is_some() {
                    s.set_last_error(if existed { ERROR_ALREADY_EXISTS } else { 0 });
                }
                let handle = s.handles.insert(
                    object,
                    EVENT_ALL_ACCESS,
                    HandleAttributes {
                        inherit,
                        protect_from_close: false,
                    },
                );
                call.set_return_u64(handle);
            },
        );
    }

    // HANDLE OpenEvent{A,W}(DWORD dwDesiredAccess, BOOL bInheritHandle, LPCSTR/LPCWSTR lpName)
    for (function, wide) in [("OpenEventA", false), ("OpenEventW", true)] {
        let s = state.clone();
        registry.register(
            EVENT_OPEN,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (access, inherit, name) = (
                    call.u64(0) as u32,
                    call.u64(1) as u32 != 0,
                    call.u64(2) as usize,
                );
                let name = match read_name(&s, wide, name) {
                    Ok(Some(name)) => name,
                    Ok(None) => return fail(&s, call, ERROR_INVALID_PARAMETER),
                    Err(code) => return fail(&s, call, code),
                };
                match s.objects.open_named(&name, ObjectType::Event) {
                    Ok(Some(object)) => {
                        let handle = s.handles.insert(
                            object,
                            access,
                            HandleAttributes {
                                inherit,
                                protect_from_close: false,
                            },
                        );
                        call.set_return_u64(handle);
                    }
                    Ok(None) => fail(&s, call, ERROR_FILE_NOT_FOUND),
                    Err(NameError::TypeMismatch) => fail(&s, call, ERROR_INVALID_HANDLE),
                }
            },
        );
    }

    // BOOL SetEvent(HANDLE hEvent), BOOL ResetEvent(HANDLE hEvent)
    for (behavior, function, signal) in [
        (EVENT_SET, "SetEvent", true),
        (EVENT_RESET, "ResetEvent", false),
    ] {
        let s = state.clone();
        registry.register(
            behavior,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let Some(resolved) = s.resolve(call.u64(0)) else {
                    return fail(&s, call, ERROR_INVALID_HANDLE);
                };
                let Some(event) = resolved.object.object().as_any().downcast_ref::<Event>() else {
                    return fail(&s, call, ERROR_INVALID_HANDLE);
                };
                if resolved.access & EVENT_MODIFY_STATE == 0 {
                    return fail(&s, call, ERROR_ACCESS_DENIED);
                }
                if signal {
                    event.set();
                } else {
                    event.reset();
                }
                call.set_return_u64(1);
            },
        );
    }
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut tequila_abi::ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

/// `SECURITY_ATTRIBUTES.bInheritHandle`, or false for a NULL pointer.
pub(super) fn inherit_flag<H: Host>(
    state: &ProcessState<'_, H>,
    attributes: usize,
) -> Result<bool, u32> {
    inherit_of(state, attributes)
}

fn inherit_of<H: Host>(state: &ProcessState<'_, H>, attributes: usize) -> Result<bool, u32> {
    if attributes == 0 {
        return Ok(false);
    }
    let mut field = [0u8; 4];
    state
        .host
        .read(attributes + SECURITY_ATTRIBUTES_INHERIT_OFFSET, &mut field)
        .map_err(|_| ERROR_NOACCESS)?;
    Ok(u32::from_le_bytes(field) != 0)
}

/// An optional object name. NULL and the empty string both mean unnamed
/// (INFERRED for the empty string).
pub(super) fn read_name<H: Host>(
    state: &ProcessState<'_, H>,
    wide: bool,
    ptr: usize,
) -> Result<Option<String>, u32> {
    if ptr == 0 {
        return Ok(None);
    }
    let name = if wide {
        read_wide(state.host, ptr, MAX_NAME_CHARS)
    } else {
        read_ansi(state.host, ptr, MAX_NAME_CHARS)
    };
    match name {
        Ok(name) if name.is_empty() => Ok(None),
        Ok(name) => Ok(Some(name)),
        Err(StringError::Unreadable) => Err(ERROR_NOACCESS),
        Err(StringError::TooLong) => Err(ERROR_FILENAME_EXCED_RANGE),
    }
}
