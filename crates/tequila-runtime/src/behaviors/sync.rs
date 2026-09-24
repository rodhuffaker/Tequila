//! Waiting, mutexes and semaphores.

use std::sync::Arc;
use std::time::Duration;

use tequila_abi::ImportCall;
use tequila_host::Host;
use tequila_objects::{
    HandleAttributes, KernelMutex, KernelObject, NameError, ObjectType, Resolved, Semaphore,
    WaitOutcome, Waitable,
};

use super::event::{inherit_flag, read_name};
use super::state::ProcessState;
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const SYNC_WAIT: &str = "SYNC.WAIT";
pub const SYNC_WAIT_MULTIPLE: &str = "SYNC.WAIT_MULTIPLE";
pub const MUTEX_CREATE: &str = "MUTEX.CREATE";
pub const MUTEX_OPEN: &str = "MUTEX.OPEN";
pub const MUTEX_RELEASE: &str = "MUTEX.RELEASE";
pub const SEMAPHORE_CREATE: &str = "SEMAPHORE.CREATE";
pub const SEMAPHORE_OPEN: &str = "SEMAPHORE.OPEN";
pub const SEMAPHORE_RELEASE: &str = "SEMAPHORE.RELEASE";

const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_ABANDONED_0: u64 = 0x80;
const WAIT_TIMEOUT: u64 = 0x102;
const WAIT_FAILED: u64 = 0xFFFF_FFFF;
const MAXIMUM_WAIT_OBJECTS: usize = 64;
const SYNCHRONIZE: u32 = 0x10_0000;
const MUTEX_ALL_ACCESS: u32 = 0x1F_0001;
const MUTEX_MODIFY_STATE: u32 = 0x1;
const SEMAPHORE_ALL_ACCESS: u32 = 0x1F_0003;
const SEMAPHORE_MODIFY_STATE: u32 = 0x2;
const MAX_NAME_CHARS: usize = 260;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // DWORD WaitForSingleObject(HANDLE, DWORD dwMilliseconds), and the Ex
    // form with bAlertable (alertable waits, and the APCs they exist for,
    // are not implemented, so it is the same wait).
    for (function, arity) in [("WaitForSingleObject", 2), ("WaitForSingleObjectEx", 3)] {
        let s = state.clone();
        registry.register(
            SYNC_WAIT,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let (handle, ms) = (call.u64(0), call.u64(1) as u32);
                wait(&s, call, &[handle], false, ms);
            },
        );
    }

    // DWORD WaitForMultipleObjects(DWORD nCount, const HANDLE *lpHandles,
    //     BOOL bWaitAll, DWORD dwMilliseconds), and the Ex form.
    for (function, arity) in [
        ("WaitForMultipleObjects", 4),
        ("WaitForMultipleObjectsEx", 5),
    ] {
        let s = state.clone();
        registry.register(
            SYNC_WAIT_MULTIPLE,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let count = call.u64(0) as u32 as usize;
                let (array, all, ms) = (
                    call.u64(1) as usize,
                    call.u64(2) as u32 != 0,
                    call.u64(3) as u32,
                );
                if count == 0 || count > MAXIMUM_WAIT_OBJECTS {
                    return fail(&s, call, WAIT_FAILED, ERROR_INVALID_PARAMETER);
                }
                let mut raw = vec![0u8; count * 8];
                if s.host.read(array, &mut raw).is_err() {
                    return fail(&s, call, WAIT_FAILED, ERROR_NOACCESS);
                }
                let handles: Vec<u64> = raw
                    .chunks_exact(8)
                    .map(|c| u64::from_le_bytes(c.try_into().expect("8 bytes")))
                    .collect();
                wait(&s, call, &handles, all, ms);
            },
        );
    }

    // HANDLE CreateMutex{A,W}(LPSECURITY_ATTRIBUTES, BOOL bInitialOwner, LPCSTR/LPCWSTR lpName)
    for (function, wide) in [("CreateMutexA", false), ("CreateMutexW", true)] {
        let s = state.clone();
        registry.register(
            MUTEX_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (attributes, owner, name) = (
                    call.u64(0) as usize,
                    call.u64(1) as u32 != 0,
                    call.u64(2) as usize,
                );
                let dispatcher = s.objects.dispatcher();
                let creator = guest_thread::current_id();
                create_named(
                    &s,
                    call,
                    wide,
                    attributes,
                    name,
                    ObjectType::Mutex,
                    MUTEX_ALL_ACCESS,
                    move || {
                        Arc::new(KernelMutex::new(dispatcher, owner.then_some(creator)))
                            as Arc<dyn KernelObject>
                    },
                );
            },
        );
    }
    // HANDLE OpenMutex{A,W}(DWORD dwDesiredAccess, BOOL bInheritHandle, LPCSTR/LPCWSTR lpName)
    for (function, wide) in [("OpenMutexA", false), ("OpenMutexW", true)] {
        let s = state.clone();
        registry.register(
            MUTEX_OPEN,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| open_named(&s, call, wide, ObjectType::Mutex),
        );
    }
    // BOOL ReleaseMutex(HANDLE hMutex)
    let s = state.clone();
    registry.register(
        MUTEX_RELEASE,
        Evidence::Documented,
        DLLS,
        "ReleaseMutex",
        1,
        move |call| {
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(mutex) = resolved
                .object
                .object()
                .as_any()
                .downcast_ref::<KernelMutex>()
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if resolved.access & MUTEX_MODIFY_STATE == 0 {
                return fail(&s, call, 0, ERROR_ACCESS_DENIED);
            }
            match mutex.release(guest_thread::current_id()) {
                Ok(()) => call.set_return_u64(1),
                Err(_) => fail(&s, call, 0, ERROR_NOT_OWNER),
            }
        },
    );

    // HANDLE CreateSemaphore{A,W}(LPSECURITY_ATTRIBUTES, LONG lInitialCount,
    //     LONG lMaximumCount, LPCSTR/LPCWSTR lpName)
    for (function, wide) in [("CreateSemaphoreA", false), ("CreateSemaphoreW", true)] {
        let s = state.clone();
        registry.register(
            SEMAPHORE_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let attributes = call.u64(0) as usize;
                let (initial, maximum) = (call.u64(1) as u32 as i32, call.u64(2) as u32 as i32);
                let name = call.u64(3) as usize;
                // Documented: the maximum must be positive and the initial
                // count within 0..=maximum.
                if maximum <= 0 || initial < 0 || initial > maximum {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                }
                let dispatcher = s.objects.dispatcher();
                create_named(
                    &s,
                    call,
                    wide,
                    attributes,
                    name,
                    ObjectType::Semaphore,
                    SEMAPHORE_ALL_ACCESS,
                    move || {
                        Arc::new(
                            Semaphore::new(dispatcher, initial as u32, maximum as u32)
                                .expect("validated above"),
                        ) as Arc<dyn KernelObject>
                    },
                );
            },
        );
    }
    for (function, wide) in [("OpenSemaphoreA", false), ("OpenSemaphoreW", true)] {
        let s = state.clone();
        registry.register(
            SEMAPHORE_OPEN,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| open_named(&s, call, wide, ObjectType::Semaphore),
        );
    }
    // BOOL ReleaseSemaphore(HANDLE, LONG lReleaseCount, LPLONG lpPreviousCount)
    let s = state.clone();
    registry.register(
        SEMAPHORE_RELEASE,
        Evidence::Documented,
        DLLS,
        "ReleaseSemaphore",
        3,
        move |call| {
            let (release, previous_out) = (call.u64(1) as u32 as i32, call.u64(2) as usize);
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(semaphore) = resolved
                .object
                .object()
                .as_any()
                .downcast_ref::<Semaphore>()
            else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if resolved.access & SEMAPHORE_MODIFY_STATE == 0 {
                return fail(&s, call, 0, ERROR_ACCESS_DENIED);
            }
            if release <= 0 {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            if previous_out != 0 {
                let mut probe = [0u8; 4];
                if s.host.read(previous_out, &mut probe).is_err()
                    || s.host.write(previous_out, &probe).is_err()
                {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
            }
            match semaphore.release(release as u32) {
                Ok(before) => {
                    if previous_out != 0 {
                        let _ = s.host.write(previous_out, &(before as u32).to_le_bytes());
                    }
                    call.set_return_u64(1);
                }
                Err(_) => fail(&s, call, 0, ERROR_TOO_MANY_POSTS),
            }
        },
    );
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

/// The wait itself: `handles` are resolved (a pseudo-handle stands for the
/// caller's own process or thread), must be waitable and grant
/// `SYNCHRONIZE`, and are then waited on together.
fn wait<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    handles: &[u64],
    all: bool,
    milliseconds: u32,
) {
    let resolved = match resolve_waitables(state, handles, all) {
        Ok(r) => r,
        Err(code) => return fail(state, call, WAIT_FAILED, code),
    };

    let objects: Vec<&dyn Waitable> = resolved
        .iter()
        .map(|r| r.object.object().as_waitable().expect("checked above"))
        .collect();
    let timeout =
        (milliseconds != INFINITE).then(|| Duration::from_millis(u64::from(milliseconds)));
    let outcome = state
        .dispatcher
        .wait(&objects, all, timeout, guest_thread::current_id());
    match outcome {
        WaitOutcome::Signaled(i) => call.set_return_u64(i as u64),
        WaitOutcome::Abandoned(i) => call.set_return_u64(WAIT_ABANDONED_0 + i as u64),
        WaitOutcome::Timeout => call.set_return_u64(WAIT_TIMEOUT),
        WaitOutcome::Shutdown => {
            // The process is ending: this thread stops here.
            call.request_exit(u64::from(state.exiting().unwrap_or(0)));
        }
    }
}

/// The objects `handles` name, checked as every wait checks them; the
/// error is the Windows code the wait fails with. Shared with
/// `MsgWaitForMultipleObjects` (behaviors/window.rs).
pub(super) fn resolve_waitables<H: Host>(
    state: &ProcessState<'_, H>,
    handles: &[u64],
    all: bool,
) -> Result<Vec<Resolved>, u32> {
    let mut resolved: Vec<Resolved> = Vec::with_capacity(handles.len());
    for &handle in handles {
        let r = state.resolve(handle).ok_or(ERROR_INVALID_HANDLE)?;
        if r.object.object().as_waitable().is_none() {
            return Err(ERROR_INVALID_HANDLE);
        }
        // Documented: a handle needs SYNCHRONIZE access to be waited on.
        if r.access & SYNCHRONIZE == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        resolved.push(r);
    }
    // Documented: waiting for all of an array that names one object twice
    // fails.
    if all
        && resolved.iter().enumerate().any(|(i, a)| {
            resolved[..i]
                .iter()
                .any(|b| a.object.same_object(&b.object))
        })
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(resolved)
}

/// Create-or-open a possibly named object and give the caller a handle.
#[allow(clippy::too_many_arguments)]
fn create_named<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    wide: bool,
    attributes: usize,
    name: usize,
    ty: ObjectType,
    access: u32,
    make: impl FnOnce() -> Arc<dyn KernelObject>,
) {
    let inherit = match inherit_flag(state, attributes) {
        Ok(v) => v,
        Err(code) => return fail(state, call, 0, code),
    };
    let name = match read_name(state, wide, name) {
        Ok(n) => n,
        Err(code) => return fail(state, call, 0, code),
    };
    let (object, existed) = match &name {
        // Documented: an existing object of that name is opened instead and
        // the last error says so.
        Some(name) => match state.objects.create_named(name, ty, make) {
            Ok(found) => found,
            Err(NameError::TypeMismatch) => return fail(state, call, 0, ERROR_INVALID_HANDLE),
        },
        None => (state.objects.create(make()), false),
    };
    if name.is_some() {
        state.set_last_error(if existed { ERROR_ALREADY_EXISTS } else { 0 });
    }
    let handle = state.handles.insert(
        object,
        access,
        HandleAttributes {
            inherit,
            protect_from_close: false,
        },
    );
    call.set_return_u64(handle);
}

fn open_named<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    wide: bool,
    ty: ObjectType,
) {
    let (access, inherit, name) = (
        call.u64(0) as u32,
        call.u64(1) as u32 != 0,
        call.u64(2) as usize,
    );
    let name = match read_name(state, wide, name) {
        Ok(Some(name)) => name,
        Ok(None) => return fail(state, call, 0, ERROR_INVALID_PARAMETER),
        Err(code) => return fail(state, call, 0, code),
    };
    let _ = MAX_NAME_CHARS;
    match state.objects.open_named(&name, ty) {
        Ok(Some(object)) => {
            let handle = state.handles.insert(
                object,
                access,
                HandleAttributes {
                    inherit,
                    protect_from_close: false,
                },
            );
            call.set_return_u64(handle);
        }
        Ok(None) => fail(state, call, 0, ERROR_FILE_NOT_FOUND),
        Err(NameError::TypeMismatch) => fail(state, call, 0, ERROR_INVALID_HANDLE),
    }
}
