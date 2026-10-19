use std::cell::Cell;

use crate::arg::{Arg, ReturnValue};
use crate::error::AbiError;

/// Most arguments [`call`] accepts. Real Win64 functions take a few dozen
/// at the very most; the bound keeps the slot buffer on the stack and the
/// frame the trampoline builds small and predictable.
pub const MAX_ARGS: usize = 64;

/// What the trampoline hands back, laid out for `asm.rs`: `RAX`, `XMM0`,
/// the trampoline's own frame pointer (written on entry, and where a guest
/// exit unwinds to), and whether the guest left by an exit request.
#[repr(C)]
pub(crate) struct RawReturn {
    pub(crate) rax: u64,
    pub(crate) xmm0: u64,
    pub(crate) frame: u64,
    pub(crate) exited: u64,
    /// The call this one is nested in, if any (not touched by the assembly).
    pub(crate) outer: *mut RawReturn,
    /// `call_on_stack` keeps its trampoline frame on the host stack while
    /// the guest runs on a separate allocation. Its frame cannot be
    /// compared with a guest RSP during longjmp recovery.
    pub(crate) separate_stack: u64,
}

thread_local! {
    /// The innermost `tequila_win64_call` in progress on this thread, so an
    /// import handler that requests a guest exit knows which frame to
    /// unwind to. Calls nest when a handler calls back into the guest.
    pub(crate) static ACTIVE: Cell<*mut RawReturn> = const { Cell::new(std::ptr::null_mut()) };
}

extern "C" {
    fn tequila_win64_call(
        target: usize,
        slots: *const u64,
        count: usize,
        out: *mut RawReturn,
        stack_top: usize,
    );
}

/// Calls the Win64 function at `target` with `args` and returns its result.
///
/// The callee runs on the current thread's stack. Everything the Win64
/// convention lets a callee change (`RAX`, `RCX`, `RDX`, `R8`-`R11`,
/// `XMM0`-`XMM5`) is treated as clobbered; the callee preserves the rest.
///
/// # Safety
/// `target` must be the address of executable code that follows the Win64
/// calling convention, takes no more than `args.len()` arguments' worth of
/// stack, and returns normally. It must not unwind across this frame, and
/// anything it reads through pointer arguments must be valid. Code that
/// expects a Windows TEB (`gs:[0x30]`) will fault unless one has been set
/// up.
pub unsafe fn call(target: usize, args: &[Arg]) -> Result<ReturnValue, AbiError> {
    // Safety: forwarded to the caller; a zero stack top means "stay put".
    unsafe { invoke(0, target, args) }
}

/// Like [`call`], but the callee runs on the stack whose (exclusive) top
/// is `stack_top`, growing down from there. The host stack is restored
/// before returning.
///
/// # Safety
/// As for [`call`], and additionally the memory below `stack_top` must be
/// readable and writable for as much stack as the callee will use, and
/// must not be used by anything else while the call is in progress.
/// Nothing stops the callee running off the bottom of the stack: a guard
/// page turns that into a fault rather than corruption.
pub unsafe fn call_on_stack(
    stack_top: usize,
    target: usize,
    args: &[Arg],
) -> Result<ReturnValue, AbiError> {
    if stack_top == 0 || !stack_top.is_multiple_of(16) {
        return Err(AbiError::BadStackTop(stack_top));
    }
    // Safety: forwarded to the caller; `stack_top` is checked above.
    unsafe { invoke(stack_top, target, args) }
}

unsafe fn invoke(stack_top: usize, target: usize, args: &[Arg]) -> Result<ReturnValue, AbiError> {
    if target == 0 {
        return Err(AbiError::NullTarget);
    }
    if args.len() > MAX_ARGS {
        return Err(AbiError::TooManyArguments {
            count: args.len(),
            max: MAX_ARGS,
        });
    }

    // Always at least four slots so the register loads have something to
    // read; the zero padding is invisible to callees that take fewer.
    let mut slots = [0u64; MAX_ARGS];
    for (slot, arg) in slots.iter_mut().zip(args) {
        *slot = arg.bits();
    }
    let count = args.len().max(4);

    let mut out = RawReturn {
        rax: 0,
        xmm0: 0,
        frame: 0,
        exited: 0,
        outer: std::ptr::null_mut(),
        separate_stack: u64::from(stack_top != 0),
    };
    let outer = ACTIVE.replace(&mut out);
    out.outer = outer;
    // Safety: `slots` holds `count` initialized values; `out` is a valid
    // destination that outlives the call; the caller vouches for `target`
    // and any stack.
    unsafe {
        tequila_win64_call(target, slots.as_ptr(), count, &mut out, stack_top);
    }
    ACTIVE.set(outer);
    Ok(ReturnValue::new(out.rax, out.xmm0, out.exited != 0))
}

/// The guest is about to continue at `stack_pointer` by a route that
/// abandons the frames below it (an exception's unwind, `longjmp`): every
/// [`call`] whose trampoline frame lies below that address, on this
/// thread's stack, is over, so it is dropped from the chain of calls in
/// progress. Without it the next guest exit would unwind to a frame that is
/// no longer there.
pub(crate) fn abandon_calls_below(stack_pointer: u64) {
    let mut active = ACTIVE.get();
    // Safety: each `RawReturn` in the chain belongs to a `call` still on
    // this thread's stack (a call that is abandoned is removed here, before
    // it can be read again).
    unsafe {
        let mut previous: *mut RawReturn = std::ptr::null_mut();
        let mut current = active;
        while !current.is_null() {
            let outer = (*current).outer;
            if (*current).separate_stack == 0
                && (*current).frame != 0
                && (*current).frame < stack_pointer
            {
                if previous.is_null() {
                    active = outer;
                } else {
                    (*previous).outer = outer;
                }
            } else {
                previous = current;
            }
            current = outer;
        }
    }
    ACTIVE.set(active);
}
