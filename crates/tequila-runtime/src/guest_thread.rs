//! What is per guest thread.
//!
//! A guest thread is a host thread running guest code, so what belongs to a
//! thread (its id, its last-error value, which event its calls are children
//! of) lives in thread-locals here. A host thread runs exactly one process at
//! a time, so these need no key for the process: [`reset_for_process`] gives
//! a thread that starts running one (the main thread) a clean slate.

use std::cell::Cell;

use tequila_observe::EventId;

/// The main thread's id. Windows thread ids are small multiples of four;
/// these are arbitrary but fixed, so runs are repeatable (INFERRED; see
/// docs/BEHAVIOR_LEDGER.md).
pub(crate) const MAIN_THREAD_ID: u32 = 0x1238;
pub(crate) const PROCESS_ID: u32 = 0x1234;

thread_local! {
    static CURRENT_ID: Cell<u32> = const { Cell::new(MAIN_THREAD_ID) };
    static COMMON_DIALOG_ERROR: Cell<u32> = const { Cell::new(0) };
    static LAST_ERROR: Cell<u32> = const { Cell::new(0) };
    /// The event guest calls made by this thread are recorded as children of.
    static PARENT: Cell<Option<EventId>> = const { Cell::new(None) };
    /// The event of the import call this thread is inside right now, so a
    /// behavior that starts something (a thread) can name the call as its
    /// cause.
    static DLL_NOTIFICATIONS: Cell<bool> = const { Cell::new(false) };
    static SHUTDOWN_NOTIFICATIONS: Cell<bool> = const { Cell::new(false) };
    static CALL: Cell<Option<EventId>> = const { Cell::new(None) };
}

/// Makes the calling host thread the main thread of a fresh process.
pub(crate) fn reset_for_process() {
    CURRENT_ID.set(MAIN_THREAD_ID);
    LAST_ERROR.set(0);
    COMMON_DIALOG_ERROR.set(0);
    PARENT.set(None);
    CALL.set(None);
}

/// Makes the calling host thread guest thread `id`.
pub(crate) fn enter_thread(id: u32) {
    CURRENT_ID.set(id);
    LAST_ERROR.set(0);
    COMMON_DIALOG_ERROR.set(0);
    PARENT.set(None);
    CALL.set(None);
}

pub(crate) fn current_id() -> u32 {
    CURRENT_ID.get()
}

pub(crate) fn last_error() -> u32 {
    LAST_ERROR.get()
}

pub(crate) fn set_last_error(code: u32) {
    LAST_ERROR.set(code);
}

pub(crate) fn parent() -> Option<EventId> {
    PARENT.get()
}

pub(crate) fn set_parent(parent: Option<EventId>) {
    PARENT.set(parent);
}

pub(crate) fn call_event() -> Option<EventId> {
    CALL.get()
}

pub(crate) fn set_call_event(call: Option<EventId>) {
    CALL.set(call);
}

/// Points the calling host thread's `gs` segment base at `teb`, so guest
/// code reading `gs:[0x30]` (`NtCurrentTeb`) finds it. Linux's x86-64 user
/// space does not use `gs` itself, so nothing else is disturbed. Returns
/// whether the kernel accepted it.
pub(crate) fn set_gs_base(teb: usize) -> bool {
    const SYS_ARCH_PRCTL: usize = 158;
    const ARCH_SET_GS: usize = 0x1001;
    let result: isize;
    // Safety: `arch_prctl(ARCH_SET_GS, teb)` only changes this thread's gs
    // base; the registers it clobbers (rcx, r11) are declared.
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") SYS_ARCH_PRCTL as isize => result,
            in("rdi") ARCH_SET_GS,
            in("rsi") teb,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result == 0
}

/// Only the shutdown thread may keep making imports during final callbacks.
pub(crate) fn shutdown_notifications() -> bool {
    SHUTDOWN_NOTIFICATIONS.get()
}
pub(crate) struct ShutdownNotifications(bool);
pub(crate) fn allow_shutdown_notifications() -> ShutdownNotifications {
    ShutdownNotifications(SHUTDOWN_NOTIFICATIONS.replace(true))
}
impl Drop for ShutdownNotifications {
    fn drop(&mut self) {
        SHUTDOWN_NOTIFICATIONS.set(self.0);
    }
}

/// Protects a notification snapshot from same-thread recursive unloading.
pub(crate) fn in_dll_notifications() -> bool {
    DLL_NOTIFICATIONS.get()
}
pub(crate) struct DllNotifications(bool);
pub(crate) fn enter_dll_notifications() -> DllNotifications {
    DllNotifications(DLL_NOTIFICATIONS.replace(true))
}
impl Drop for DllNotifications {
    fn drop(&mut self) {
        DLL_NOTIFICATIONS.set(self.0);
    }
}

pub(crate) fn common_dialog_error() -> u32 {
    COMMON_DIALOG_ERROR.get()
}
pub(crate) fn set_common_dialog_error(code: u32) {
    COMMON_DIALOG_ERROR.set(code);
}
