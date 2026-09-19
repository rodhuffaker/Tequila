use std::arch::global_asm;

use crate::arg::{Arg, ReturnValue};
use crate::error::AbiError;

/// Most arguments [`call`] accepts. Real Win64 functions take a few dozen
/// at the very most; the bound keeps the slot buffer on the stack and the
/// frame the trampoline builds small and predictable.
pub const MAX_ARGS: usize = 64;

/// `RAX` and `XMM0` as the trampoline stores them; layout is shared with
/// the assembly below.
#[repr(C)]
struct RawReturn {
    rax: u64,
    xmm0: u64,
}

// The System V -> Win64 bridge.
//
//   extern "C" fn tequila_win64_call(
//       target: usize,          // rdi
//       slots: *const u64,      // rsi: `count` argument slots
//       count: usize,           // rdx: >= 4
//       out: *mut RawReturn,    // rcx
//       stack_top: usize,       // r8: 16-byte aligned, or 0 to stay put
//   )
//
// A non-zero `stack_top` moves RSP there before the frame below is built,
// so the callee runs on a caller-supplied stack. rbp still points into the
// host frame, so the epilogue (and any unwinder following the rbp-based
// CFA) finds its way back.
//
// Frame: a Win64 caller must provide 32 bytes of shadow space directly
// above the return address, then stack arguments from the fifth on, with
// RSP 16-byte aligned at the CALL. Slot `i` (i >= 4) therefore lives at
// `rsp + 8*i` and slots 0..4 are the shadow space itself; allocating
// `count * 8` bytes covers both.
//
// The first four slots are loaded into the integer register *and* the XMM
// register for that position. A callee reads whichever matches its
// prototype, and a variadic callee gets the duplication the convention
// requires for floating-point varargs.
//
// r12 holds `out` and rbx pads the frame to a 16-byte boundary; both are
// callee-saved in both conventions, so they survive the call. rbp anchors
// the frame so rsp can be restored regardless of how large it grew.
global_asm!(
    ".text",
    ".globl tequila_win64_call",
    ".type tequila_win64_call,@function",
    "tequila_win64_call:",
    ".cfi_startproc",
    "push rbp",
    ".cfi_def_cfa_offset 16",
    ".cfi_offset rbp, -16",
    "mov rbp, rsp",
    ".cfi_def_cfa_register rbp",
    "push r12",
    "push rbx",
    ".cfi_offset r12, -24",
    ".cfi_offset rbx, -32",
    "mov r12, rcx",
    "mov rax, rdi",
    "mov r10, rsi",
    "mov r11, rdx",
    "test r8, r8",
    "jz 4f",
    "mov rsp, r8",
    "4:",
    "lea rcx, [r11 * 8]",
    "sub rsp, rcx",
    "and rsp, -16",
    "mov rcx, 4",
    "2:",
    "cmp rcx, r11",
    "jae 3f",
    "mov rdx, [r10 + rcx * 8]",
    "mov [rsp + rcx * 8], rdx",
    "inc rcx",
    "jmp 2b",
    "3:",
    "mov rcx, [r10]",
    "mov rdx, [r10 + 8]",
    "mov r8, [r10 + 16]",
    "mov r9, [r10 + 24]",
    "movq xmm0, rcx",
    "movq xmm1, rdx",
    "movq xmm2, r8",
    "movq xmm3, r9",
    "call rax",
    "mov [r12], rax",
    "movq qword ptr [r12 + 8], xmm0",
    "lea rsp, [rbp - 16]",
    "pop rbx",
    "pop r12",
    "pop rbp",
    ".cfi_def_cfa rsp, 8",
    "ret",
    ".cfi_endproc",
    ".size tequila_win64_call, . - tequila_win64_call",
);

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

    let mut out = RawReturn { rax: 0, xmm0: 0 };
    // Safety: `slots` holds `count` initialized values; `out` is a valid
    // destination; the caller vouches for `target` and any stack.
    unsafe {
        tequila_win64_call(target, slots.as_ptr(), count, &mut out, stack_top);
    }
    Ok(ReturnValue::new(out.rax, out.xmm0))
}
