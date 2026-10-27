//! Threads, sleeping, time, and thread-local storage.
//!
//! A guest thread is a host thread running guest code on a guest stack of
//! its own. It stops the way the main thread does: by returning, or by an
//! import requesting an exit (`ExitThread`), which unwinds the guest's frames
//! back to the call that started it.

use std::io;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tequila_abi::{call_on_stack, Arg, ImportCall};
use tequila_host::Host;
use tequila_objects::{HandleAttributes, Thread, STILL_ACTIVE};

use super::state::{ProcessState, ThreadRecord, MAX_THREADS};
use super::win32::*;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;
use crate::stack::GuestStack;

pub const THREAD_CREATE: &str = "THREAD.CREATE";
pub const THREAD_EXIT: &str = "THREAD.EXIT";
pub const THREAD_RESUME: &str = "THREAD.RESUME";
pub const THREAD_EXIT_CODE: &str = "THREAD.EXIT_CODE";
pub const THREAD_SLEEP: &str = "THREAD.SLEEP";
pub const THREAD_YIELD: &str = "THREAD.YIELD";
pub const TIME_TICKS: &str = "TIME.TICKS";
pub const TLS_ALLOC: &str = "TLS.ALLOC";
pub const TLS_FREE: &str = "TLS.FREE";
pub const TLS_GET: &str = "TLS.GET";
pub const TLS_SET: &str = "TLS.SET";

const CREATE_SUSPENDED: u32 = 0x4;
const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x1_0000;
const THREAD_ALL_ACCESS: u32 = 0x1F_FFFF;
const THREAD_SUSPEND_RESUME: u32 = 0x2;
const THREAD_SET_INFORMATION: u32 = 0x20;
const THREAD_QUERY_INFORMATION: u32 = 0x40;
const THREAD_PRIORITY_ERROR_RETURN: u64 = 0x7FFF_FFFF;
/// The stack a thread gets when its creator does not say: 1 MiB, the default
/// a linker records in an executable (INFERRED; see the ledger).
const DEFAULT_THREAD_STACK: u64 = 1 << 20;
const INFINITE: u32 = 0xFFFF_FFFF;
const TLS_OUT_OF_INDEXES: u64 = 0xFFFF_FFFF;
const ROOTSMAGIC_ACTCTX_HANDLE: u64 = 0x7FFF_0000_0000_0001;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // BOOL DisableThreadLibraryCalls(HMODULE hModule). Tequila does not send
    // DLL_THREAD_ATTACH/DETACH notifications, so a loaded module has nothing
    // to disable here; still report success for a non-null module handle.
    let actctx_state = state.clone();
    registry.register(
        "THREAD.DISABLE_LIBRARY_CALLS",
        Evidence::Documented,
        DLLS,
        "DisableThreadLibraryCalls",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );

    // RootsMagic creates and activates an application context during startup.
    // Tequila does not currently apply side-by-side manifest redirections, so
    // provide an opaque context token and accept its activation lifecycle.
    // This preserves the caller's startup path without claiming to resolve
    // assemblies differently.
    registry.register(
        "RESOURCE.ACTCTX.CREATE",
        Evidence::Inferred,
        DLLS,
        "CreateActCtxW",
        1,
        |call| {
            call.set_return_u64(if call.u64(0) != 0 {
                ROOTSMAGIC_ACTCTX_HANDLE
            } else {
                u64::MAX
            });
        },
    );
    registry.register(
        "RESOURCE.ACTCTX.ACTIVATE",
        Evidence::Inferred,
        DLLS,
        "ActivateActCtx",
        2,
        move |call| {
            let cookie = call.u64(0);
            let output = call.u64(1) as usize;
            if cookie == ROOTSMAGIC_ACTCTX_HANDLE && output != 0 {
                if actctx_state
                    .host
                    .write(output, &cookie.to_le_bytes())
                    .is_ok()
                {
                    call.set_return_u64(1);
                    return;
                }
            }
            call.set_return_u64(0);
        },
    );
    registry.register(
        "RESOURCE.ACTCTX.DEACTIVATE",
        Evidence::Inferred,
        DLLS,
        "DeactivateActCtx",
        2,
        |call| call.set_return_u64(u64::from(call.u64(1) == ROOTSMAGIC_ACTCTX_HANDLE)),
    );
    registry.register(
        "RESOURCE.ACTCTX.RELEASE",
        Evidence::Inferred,
        DLLS,
        "ReleaseActCtx",
        1,
        |_| {},
    );

    // HANDLE CreateThread(LPSECURITY_ATTRIBUTES, SIZE_T dwStackSize,
    //     LPTHREAD_START_ROUTINE, LPVOID lpParameter, DWORD dwCreationFlags,
    //     LPDWORD lpThreadId)
    let s = state.clone();
    registry.register(
        THREAD_CREATE,
        Evidence::Documented,
        DLLS,
        "CreateThread",
        6,
        move |call| create_thread(&s, call),
    );

    // VOID ExitThread(DWORD dwExitCode)
    registry.register(
        THREAD_EXIT,
        Evidence::Documented,
        DLLS,
        "ExitThread",
        1,
        |call| {
            call.request_exit(u64::from(call.u64(0) as u32));
        },
    );

    // DWORD ResumeThread(HANDLE hThread)
    let s = state.clone();
    registry.register(
        THREAD_RESUME,
        Evidence::Documented,
        DLLS,
        "ResumeThread",
        1,
        move |call| {
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, u64::from(u32::MAX), ERROR_INVALID_HANDLE);
            };
            let Some(thread) = resolved.object.object().as_any().downcast_ref::<Thread>() else {
                return fail(&s, call, u64::from(u32::MAX), ERROR_INVALID_HANDLE);
            };
            if resolved.access & THREAD_SUSPEND_RESUME == 0 {
                return fail(&s, call, u64::from(u32::MAX), ERROR_ACCESS_DENIED);
            }
            call.set_return_u64(u64::from(thread.resume()));
        },
    );

    // BOOL SetThreadPriority(HANDLE hThread, int nPriority). Scheduling
    // priority does not affect Tequila's cooperative guest scheduler, but
    // the guest-visible value is retained on the thread object.
    let s = state.clone();
    registry.register(
        "THREAD.PRIORITY.SET",
        Evidence::Documented,
        DLLS,
        "SetThreadPriority",
        2,
        move |call| {
            let requested_priority = call.u64(1) as i32;
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(thread) = resolved.object.object().as_any().downcast_ref::<Thread>() else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if resolved.access & THREAD_SET_INFORMATION == 0 {
                return fail(&s, call, 0, ERROR_ACCESS_DENIED);
            }
            if !matches!(requested_priority, -15 | -2..=2 | 15) {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
            thread.set_priority(requested_priority);
            call.set_return_u64(1);
        },
    );

    // int GetThreadPriority(HANDLE hThread)
    let s = state.clone();
    registry.register(
        "THREAD.PRIORITY.GET",
        Evidence::Documented,
        DLLS,
        "GetThreadPriority",
        1,
        move |call| {
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, THREAD_PRIORITY_ERROR_RETURN, ERROR_INVALID_HANDLE);
            };
            let Some(thread) = resolved.object.object().as_any().downcast_ref::<Thread>() else {
                return fail(&s, call, THREAD_PRIORITY_ERROR_RETURN, ERROR_INVALID_HANDLE);
            };
            if resolved.access & THREAD_QUERY_INFORMATION == 0 {
                return fail(&s, call, THREAD_PRIORITY_ERROR_RETURN, ERROR_ACCESS_DENIED);
            }
            call.set_return_u64(thread.priority() as u32 as u64);
        },
    );

    // BOOL GetExitCodeThread(HANDLE hThread, LPDWORD lpExitCode)
    let s = state.clone();
    registry.register(
        THREAD_EXIT_CODE,
        Evidence::Documented,
        DLLS,
        "GetExitCodeThread",
        2,
        move |call| {
            let out = call.u64(1) as usize;
            let Some(resolved) = s.resolve(call.u64(0)) else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            let Some(thread) = resolved.object.object().as_any().downcast_ref::<Thread>() else {
                return fail(&s, call, 0, ERROR_INVALID_HANDLE);
            };
            if s.host
                .write(out, &thread.exit_code().to_le_bytes())
                .is_err()
            {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(1);
        },
    );

    // VOID Sleep(DWORD dwMilliseconds), DWORD SleepEx(DWORD, BOOL bAlertable)
    // Alertable waits and APCs are not implemented, so SleepEx is a Sleep.
    for (function, arity) in [("Sleep", 1), ("SleepEx", 2)] {
        let s = state.clone();
        registry.register(
            THREAD_SLEEP,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let ms = call.u64(0) as u32;
                if ms == 0 {
                    // Documented: zero gives up the rest of the time slice.
                    std::thread::yield_now();
                } else if ms == INFINITE {
                    s.dispatcher.wait_for(|| false); // until the process ends
                } else if s.dispatcher.sleep(Duration::from_millis(u64::from(ms))) {
                    return; // SleepEx returns 0 (not interrupted); Sleep has no result
                }
                if let Some(code) = s
                    .exiting()
                    .filter(|_| !guest_thread::shutdown_notifications())
                {
                    call.request_exit(u64::from(code));
                }
            },
        );
    }

    // BOOL SwitchToThread(void)
    registry.register(
        THREAD_YIELD,
        Evidence::Documented,
        DLLS,
        "SwitchToThread",
        0,
        |call| {
            std::thread::yield_now();
            call.set_return_u64(1);
        },
    );

    // DWORD GetTickCount(void), ULONGLONG GetTickCount64(void)
    for (function, wide) in [("GetTickCount", false), ("GetTickCount64", true)] {
        let s = state.clone();
        registry.register(
            TIME_TICKS,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                let ticks = s.tick_count();
                call.set_return_u64(if wide { ticks } else { ticks & 0xFFFF_FFFF });
            },
        );
    }

    // DWORD TlsAlloc(void)
    let s = state.clone();
    registry.register(
        TLS_ALLOC,
        Evidence::Documented,
        DLLS,
        "TlsAlloc",
        0,
        move |call| match s.tls_alloc() {
            Some(slot) => call.set_return_u64(u64::from(slot)),
            None => fail(&s, call, TLS_OUT_OF_INDEXES, ERROR_NOT_ENOUGH_MEMORY),
        },
    );
    // BOOL TlsFree(DWORD dwTlsIndex)
    let s = state.clone();
    registry.register(
        TLS_FREE,
        Evidence::Documented,
        DLLS,
        "TlsFree",
        1,
        move |call| {
            if s.tls_free(call.u64(0) as u32) {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
        },
    );
    // LPVOID TlsGetValue(DWORD dwTlsIndex)
    let s = state.clone();
    registry.register(
        TLS_GET,
        Evidence::Documented,
        DLLS,
        "TlsGetValue",
        1,
        move |call| {
            match s.tls_get(call.u64(0) as u32) {
                Some(value) => {
                    // Documented: success sets last-error to zero, so a
                    // stored zero can be told from failure.
                    s.set_last_error(0);
                    call.set_return_u64(value);
                }
                None => fail(&s, call, 0, ERROR_INVALID_PARAMETER),
            }
        },
    );
    // BOOL TlsSetValue(DWORD dwTlsIndex, LPVOID lpTlsValue)
    let s = state.clone();
    registry.register(
        TLS_SET,
        Evidence::Documented,
        DLLS,
        "TlsSetValue",
        2,
        move |call| {
            if s.tls_set(call.u64(0) as u32, call.u64(1)) {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
        },
    );

    let s = state.clone();
    registry.register(
        "TLS.FLS.ALLOC",
        Evidence::Documented,
        DLLS,
        "FlsAlloc",
        1,
        move |call| match s.tls_alloc() {
            Some(slot) => {
                s.fls_callbacks
                    .lock()
                    .expect("FLS callbacks mutex")
                    .insert(slot, call.u64(0));
                call.set_return_u64(u64::from(slot));
            }
            None => fail(&s, call, TLS_OUT_OF_INDEXES, ERROR_NOT_ENOUGH_MEMORY),
        },
    );
    let s = state.clone();
    registry.register(
        "TLS.FLS.FREE",
        Evidence::Documented,
        DLLS,
        "FlsFree",
        1,
        move |call| {
            let slot = call.u64(0) as u32;
            s.fls_callbacks
                .lock()
                .expect("FLS callbacks mutex")
                .remove(&slot);
            if s.tls_free(slot) {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "TLS.FLS.GET",
        Evidence::Documented,
        DLLS,
        "FlsGetValue",
        1,
        move |call| match s.tls_get(call.u64(0) as u32) {
            Some(value) => {
                s.set_last_error(0);
                call.set_return_u64(value);
            }
            None => fail(&s, call, 0, ERROR_INVALID_PARAMETER),
        },
    );
    let s = state.clone();
    registry.register(
        "TLS.FLS.SET",
        Evidence::Documented,
        DLLS,
        "FlsSetValue",
        2,
        move |call| {
            if s.tls_set(call.u64(0) as u32, call.u64(1)) {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            }
        },
    );
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, result: u64, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(result);
}

fn create_thread<'h, H: Host + Sync>(state: &Arc<ProcessState<'h, H>>, call: &mut ImportCall) {
    if state.exiting().is_some() {
        return fail(state, call, 0, ERROR_ACCESS_DENIED);
    }
    let (attributes, stack_size) = (call.u64(0) as usize, call.u64(1));
    let (start, parameter) = (call.u64(2), call.u64(3));
    let (flags, id_out) = (call.u64(4) as u32, call.u64(5) as usize);

    if flags & !(CREATE_SUSPENDED | STACK_SIZE_PARAM_IS_A_RESERVATION) != 0 || start == 0 {
        return fail(state, call, 0, ERROR_INVALID_PARAMETER);
    }
    let inherit = match super::event::inherit_flag(state, attributes) {
        Ok(v) => v,
        Err(code) => return fail(state, call, 0, code),
    };
    if id_out != 0 {
        let mut probe = [0u8; 4];
        if state.host.read(id_out, &mut probe).is_err() || state.host.write(id_out, &probe).is_err()
        {
            return fail(state, call, 0, ERROR_NOACCESS);
        }
    }
    if state.threads.lock().expect("threads mutex").len() >= MAX_THREADS {
        return fail(state, call, 0, ERROR_NOT_ENOUGH_MEMORY);
    }
    let stack = match GuestStack::create(
        state.host,
        if stack_size == 0 {
            DEFAULT_THREAD_STACK
        } else {
            stack_size
        },
    ) {
        Ok(stack) => stack,
        Err(_) => return fail(state, call, 0, ERROR_NOT_ENOUGH_MEMORY),
    };

    let id = state.next_thread_id.fetch_add(4, Ordering::SeqCst);
    let suspended = u32::from(flags & CREATE_SUSPENDED != 0);
    let thread = Arc::new(Thread::with_suspend_count(
        id,
        state.dispatcher.clone(),
        suspended,
    ));
    let object = state.objects.create(thread.clone());
    // The kernel's own reference, held while the thread runs, so the object
    // outlives every handle to it.
    state.threads.lock().expect("threads mutex").insert(
        id,
        ThreadRecord {
            object: object.clone(),
            join: None,
        },
    );
    let handle = state.handles.insert(
        object,
        THREAD_ALL_ACCESS,
        HandleAttributes {
            inherit,
            protect_from_close: false,
        },
    );

    let creating_call = guest_thread::call_event();
    let task: Box<dyn FnOnce() + Send + 'h> = {
        let state = state.clone();
        Box::new(move || {
            run_guest_thread(state, stack, thread, id, start, parameter, creating_call)
        })
    };
    // Safety: see `spawn_erased`.
    match unsafe { spawn_erased(task, id) } {
        Ok(join) => {
            // The thread may already have finished and removed its record.
            let mut threads = state.threads.lock().expect("threads mutex");
            match threads.get_mut(&id) {
                Some(record) => record.join = Some(join),
                None => {
                    drop(threads);
                    let _ = join.join();
                }
            }
        }
        Err(_) => {
            state.threads.lock().expect("threads mutex").remove(&id);
            let _ = state.handles.close(handle);
            return fail(state, call, 0, ERROR_NOT_ENOUGH_MEMORY);
        }
    }
    if id_out != 0 {
        let _ = state.host.write(id_out, &id.to_le_bytes()); // probed above
    }
    call.set_return_u64(handle);
}

/// Starts a host thread for a task that borrows what the process borrows.
///
/// # Safety
/// `task` may borrow for `'h` (the host, and through the process state
/// anything the registry was built over). The host thread outlives this
/// call, so the borrow is extended to `'static`. That is sound only if the
/// thread is finished before those borrows end. [`ProcessState::end_process`]
/// joins every guest thread when the process ends; a thread that will not
/// stop within the grace period is abandoned and keeps running, which is
/// sound only while the host it borrows lives (the process's, in every
/// current use). The runner reports abandoned threads so its caller can end
/// the whole process instead of tearing down what they use.
unsafe fn spawn_erased<'h>(
    task: Box<dyn FnOnce() + Send + 'h>,
    id: u32,
) -> io::Result<JoinHandle<()>> {
    // Safety: as documented above.
    let task: Box<dyn FnOnce() + Send + 'static> = unsafe { std::mem::transmute(task) };
    std::thread::Builder::new()
        .name(format!("guest-{id:#x}"))
        .spawn(task)
}

/// The body of a guest thread's host thread.
fn run_guest_thread<H: Host + Sync>(
    state: Arc<ProcessState<'_, H>>,
    stack: GuestStack<'_, H>,
    thread: Arc<Thread>,
    id: u32,
    start: u64,
    parameter: u64,
    creating_call: Option<tequila_observe::EventId>,
) {
    guest_thread::enter_thread(id);
    // Its thread environment block (gs:[0x30]), for as long as it runs.
    let teb = state.install_thread_block(0, stack.top() as u64, stack.limit() as u64, id);
    let start_event = state.emit(
        "THREAD.START",
        creating_call,
        serde_json::json!({
            "thread": id,
            "start": format!("{start:#x}"),
            "parameter": format!("{parameter:#x}"),
        }),
        serde_json::json!(null),
    );
    guest_thread::set_parent(start_event);

    // A thread created suspended waits here; one that finds the process
    // already ending never starts.
    let code = if teb.is_some() && thread.wait_until_running() && state.exiting().is_none() {
        let ended =
            super::library::notify(&state, stack.top(), crate::tls::DLL_THREAD_ATTACH).is_err();
        if ended {
            0
        } else {
            // Safety: `start` is a Win64 thread routine the guest supplied,
            // as `CreateThread` documents; the stack is this thread's own,
            // with a guard page below it.
            let code =
                match unsafe { call_on_stack(stack.top(), start as usize, &[Arg::Int(parameter)]) }
                {
                    Ok(returned) => returned.as_u32(),
                    Err(_) => 0,
                };
            // Process shutdown suppresses thread detach, as on Windows.
            if state.exiting().is_none() {
                let _ = super::library::notify(&state, stack.top(), crate::tls::DLL_THREAD_DETACH);
            }
            code
        }
    } else {
        0
    };

    // Mutexes it still owns become abandoned before anything can observe
    // that it has ended.
    state.dispatcher.thread_exited(id);
    state.tls_thread_exited(id);
    // Its queue and windows go with it; anyone waiting on a message sent
    // to it is answered (under the message signal lock, so they wake).
    let destroyed = state.message_signal.signal(|| {
        state
            .windows
            .lock()
            .expect("windows mutex")
            .thread_exited(id)
    });
    for &hwnd in &destroyed {
        super::paint::destroy_surface(&state, hwnd);
    }
    if !destroyed.is_empty() {
        let windows: Vec<String> = destroyed.iter().map(|h| format!("{h:#x}")).collect();
        state.emit(
            "WINDOW.THREAD_CLEANUP",
            start_event,
            serde_json::json!({ "thread": id }),
            serde_json::json!({ "destroyed": windows }),
        );
    }
    if let Some(teb) = teb {
        state.free_thread_block(teb);
    }
    thread.exit(code);
    state.emit(
        "THREAD.END",
        start_event,
        serde_json::json!({ "thread": id }),
        serde_json::json!({ "exit_code": code, "still_active": code == STILL_ACTIVE }),
    );
    // Dropping the record releases the kernel's reference to the object.
    let record = state.threads.lock().expect("threads mutex").remove(&id);
    drop(record);
}
