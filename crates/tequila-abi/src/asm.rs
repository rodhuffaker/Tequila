//! The two assembly routines of the Win64 boundary, kept together because
//! the second leaves through a label of the first.
//!
//! * `tequila_win64_call` — host (System V) -> guest (Win64): see
//!   [`crate::call`].
//! * `tequila_import_dispatch` — guest (Win64) -> host: every import stub
//!   jumps here with `r10` = the [`crate::ImportEntry`] and the guest's
//!   `call` frame intact. It captures the register arguments into a
//!   [`crate::import::RawImportCall`], calls safe Rust, and returns the
//!   result to the guest.
//!
//! Register discipline is the whole point of this file. Win64 makes RBX,
//! RBP, RDI, RSI, R12-R15 and XMM6-XMM15 callee-saved; System V (which
//! compiled Rust follows) preserves only RBX, RBP and R12-R15. So:
//!
//! * calling *into* the guest, the guest preserves everything Rust needs;
//! * calling *out to* Rust, the dispatcher must itself save and restore
//!   RSI, RDI and XMM6-XMM15, or Rust would silently corrupt guest state;
//! * leaving the guest by a non-local exit abandons frames that had saved
//!   R13-R15 and RBX, so `tequila_win64_call` saves all six System V
//!   callee-saved registers itself and restores them on every exit path.

use std::arch::global_asm;

// `tequila_win64_call(target, slots, count, out, stack_top)`, System V:
//   rdi = target, rsi = slots (`count` u64 argument slots, count >= 4),
//   rdx = count, rcx = out (`RawReturn`), r8 = guest stack top or 0.
//
// Frame (rbp-relative), so the epilogue works wherever rsp ended up:
//   [rbp-8] r12  [rbp-16] rbx  [rbp-24] r13  [rbp-32] r14  [rbp-40] r15
//   [rbp-48] `out`
// The six pushes after rbp keep rsp 16-byte aligned.
//
// A Win64 callee needs 32 bytes of shadow space at rsp, then stack
// arguments from the fifth on, with rsp 16-aligned at the CALL. Slot `i`
// (i >= 4) is therefore at `rsp + 8*i`, and slots 0..4 are the shadow
// space itself. The first four slots are loaded into the integer register
// *and* the XMM register for that position, so a callee reads whichever
// matches its prototype (and a variadic callee gets the duplication the
// convention requires).
//
// `tequila_win64_call_return` is the common exit: rax and xmm0 hold the
// result, rbp the frame. The dispatcher's guest-exit path jumps to it.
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
    "push r13",
    "push r14",
    "push r15",
    "push rcx",
    ".cfi_offset r12, -24",
    ".cfi_offset rbx, -32",
    ".cfi_offset r13, -40",
    ".cfi_offset r14, -48",
    ".cfi_offset r15, -56",
    "mov [rcx + 16], rbp",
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
    "tequila_win64_call_return:",
    "mov r12, [rbp - 48]",
    "mov [r12], rax",
    "movq qword ptr [r12 + 8], xmm0",
    "lea rsp, [rbp - 40]",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop rbx",
    "pop r12",
    "pop rbp",
    ".cfi_def_cfa rsp, 8",
    "ret",
    ".cfi_endproc",
    ".size tequila_win64_call, . - tequila_win64_call",
);

// `tequila_import_dispatch`: entered by `jmp` from an import stub, so the
// stack is exactly as at the guest's `call`: [rsp] return address, 32
// bytes of shadow space, stack arguments from rsp+40. r10 = ImportEntry.
//
// Local frame (rsp-relative, 368 bytes, rsp 16-aligned):
//    0 rcx   8 rdx  16 r8  24 r9          register arguments
//   32 xmm0..56 xmm3 (low 64 bits)        floating-point arguments
//   64 stack args pointer                 80 entry
//   72 return address                     88 result rax   96 result xmm0
//  104 exit rbp (0 = plain return)       112 exit code
//  128..288 saved xmm6-xmm15
//  288 rbx  296 rbp  304 rsi  312 rdi  320 r12  328 r13  336 r14  344 r15
//                                        (the guest's, as it called)
//  352 resume: 0, or the address of a Windows x64 CONTEXT to continue from
//      instead of returning (see the `6:` path)
// `RawImportCall` in import.rs mirrors offsets 0..360.
global_asm!(
    ".text",
    ".globl tequila_import_dispatch",
    ".type tequila_import_dispatch,@function",
    "tequila_import_dispatch:",
    "push rbp",
    "mov rbp, rsp",
    "push rsi",
    "push rdi",
    "sub rsp, 368",
    "movaps xmmword ptr [rsp + 128], xmm6",
    "movaps xmmword ptr [rsp + 144], xmm7",
    "movaps xmmword ptr [rsp + 160], xmm8",
    "movaps xmmword ptr [rsp + 176], xmm9",
    "movaps xmmword ptr [rsp + 192], xmm10",
    "movaps xmmword ptr [rsp + 208], xmm11",
    "movaps xmmword ptr [rsp + 224], xmm12",
    "movaps xmmword ptr [rsp + 240], xmm13",
    "movaps xmmword ptr [rsp + 256], xmm14",
    "movaps xmmword ptr [rsp + 272], xmm15",
    "mov [rsp + 288], rbx",
    "mov rax, [rbp]",
    "mov [rsp + 296], rax",
    "mov [rsp + 304], rsi",
    "mov [rsp + 312], rdi",
    "mov [rsp + 320], r12",
    "mov [rsp + 328], r13",
    "mov [rsp + 336], r14",
    "mov [rsp + 344], r15",
    "xor eax, eax",
    "mov [rsp + 352], rax",
    "mov [rsp], rcx",
    "mov [rsp + 8], rdx",
    "mov [rsp + 16], r8",
    "mov [rsp + 24], r9",
    "movq qword ptr [rsp + 32], xmm0",
    "movq qword ptr [rsp + 40], xmm1",
    "movq qword ptr [rsp + 48], xmm2",
    "movq qword ptr [rsp + 56], xmm3",
    "lea rax, [rbp + 48]",
    "mov [rsp + 64], rax",
    "mov rax, [rbp + 8]",
    "mov [rsp + 72], rax",
    "mov [rsp + 80], r10",
    "xor eax, eax",
    "mov [rsp + 88], rax",
    "mov [rsp + 96], rax",
    "mov [rsp + 104], rax",
    "mov [rsp + 112], rax",
    "mov rdi, rsp",
    "call {dispatch}",
    "mov rax, [rsp + 352]",
    "test rax, rax",
    "jnz 6f",
    "mov rax, [rsp + 104]",
    "test rax, rax",
    "jnz 5f",
    "mov rax, [rsp + 88]",
    "movq xmm0, qword ptr [rsp + 96]",
    "movaps xmm6, xmmword ptr [rsp + 128]",
    "movaps xmm7, xmmword ptr [rsp + 144]",
    "movaps xmm8, xmmword ptr [rsp + 160]",
    "movaps xmm9, xmmword ptr [rsp + 176]",
    "movaps xmm10, xmmword ptr [rsp + 192]",
    "movaps xmm11, xmmword ptr [rsp + 208]",
    "movaps xmm12, xmmword ptr [rsp + 224]",
    "movaps xmm13, xmmword ptr [rsp + 240]",
    "movaps xmm14, xmmword ptr [rsp + 256]",
    "movaps xmm15, xmmword ptr [rsp + 272]",
    "lea rsp, [rbp - 16]",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "ret",
    // Guest exit: abandon the guest's frames and return from the
    // `tequila_win64_call` whose frame pointer the handler recorded.
    "5:",
    "mov rbp, rax",
    "mov rax, [rsp + 112]",
    "xorps xmm0, xmm0",
    "jmp tequila_win64_call_return",
    // Resume: continue the guest from a Windows x64 CONTEXT (rax): every
    // general register and XMM6-XMM15, then rsp and rip. The instruction
    // pointer is pushed on the new stack and `ret` takes it, so no register
    // is needed to hold it. The CONTEXT is never on the stack it resumes.
    "6:",
    "movaps xmm6, xmmword ptr [rax + 0x200]",
    "movaps xmm7, xmmword ptr [rax + 0x210]",
    "movaps xmm8, xmmword ptr [rax + 0x220]",
    "movaps xmm9, xmmword ptr [rax + 0x230]",
    "movaps xmm10, xmmword ptr [rax + 0x240]",
    "movaps xmm11, xmmword ptr [rax + 0x250]",
    "movaps xmm12, xmmword ptr [rax + 0x260]",
    "movaps xmm13, xmmword ptr [rax + 0x270]",
    "movaps xmm14, xmmword ptr [rax + 0x280]",
    "movaps xmm15, xmmword ptr [rax + 0x290]",
    "mov rcx, [rax + 0x80]",
    "mov rdx, [rax + 0x88]",
    "mov rbx, [rax + 0x90]",
    "mov rbp, [rax + 0xA0]",
    "mov rsi, [rax + 0xA8]",
    "mov rdi, [rax + 0xB0]",
    "mov r8, [rax + 0xB8]",
    "mov r9, [rax + 0xC0]",
    "mov r10, [rax + 0xC8]",
    "mov r11, [rax + 0xD0]",
    "mov r12, [rax + 0xD8]",
    "mov r13, [rax + 0xE0]",
    "mov r14, [rax + 0xE8]",
    "mov r15, [rax + 0xF0]",
    "mov rsp, [rax + 0x98]",
    "push qword ptr [rax + 0xF8]",
    "mov rax, [rax + 0x78]",
    "ret",
    ".size tequila_import_dispatch, . - tequila_import_dispatch",
    dispatch = sym crate::import::dispatch,
);
