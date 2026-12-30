//! The 64-bit <-> 32-bit (compatibility mode) CPU transition itself.
//!
//! Register discipline here rests on one hardware fact: 32-bit
//! (compatibility-mode) code cannot address or even encode `r8`-`r15` at
//! all (there is no REX prefix in that mode), so whatever Tequila's own
//! 32-bit guest code does to `eax`, `ebx`, `ecx`, `edx`, `esi`, `edi`,
//! `ebp` or `esp`, registers `r8`-`r11` are guaranteed to come back
//! exactly as left. Rather than save state on a stack that the guest
//! excursion's own stack-pointer games could disturb, this keeps
//! everything that must survive the excursion — the real host `RSP`, and
//! the original `DS`/`ES` selectors — in `r8`-`r10`, all caller-saved in
//! System V, so there is nothing to restore for the Rust caller either.
//!
//! The far-return protocol a caller must set up (see [`crate::call32`])
//! and the two-hop exit trampoline are documented in `trampoline.rs`.
use std::arch::global_asm;

// `tequila_call32(resume_slot, exit32, eip, esp32) -> eax`, System V:
//   rdi = resume_slot (where this writes the address of label `2:`, for
//         the exit trampoline's indirect jump to read),
//   esi = exit32 (the trampoline's 32-bit entry address),
//   edx = eip (where to start the guest in 32-bit mode),
//   ecx = esp32 (the top of the guest's own stack, see trampoline.rs for
//         the exact frame layout written at `esp32 - 20`).
//
// Returns whatever the guest left in `eax` when it reached `exit32` by an
// ordinary near `ret`.
global_asm!(
    ".text",
    ".globl tequila_call32",
    ".type tequila_call32,@function",
    "tequila_call32:",
    ".cfi_startproc",
    "mov r8, rsp",
    "xor r9d, r9d",
    "mov r9w, ds",
    "xor r10d, r10d",
    "mov r10w, es",
    "lea rax, [rip + 2f]",
    "mov [rdi], rax",
    "mov eax, ecx",
    "sub eax, 20",
    "mov dword ptr [rax], edx",
    "mov dword ptr [rax + 4], 0",
    "mov dword ptr [rax + 8], 0x23",
    "mov dword ptr [rax + 12], 0",
    "mov dword ptr [rax + 16], esi",
    "mov r11w, 0x2b",
    "mov ds, r11w",
    "mov es, r11w",
    "mov esp, eax",
    "retfq",
    "2:",
    "mov r11d, eax",
    "mov rsp, r8",
    "mov ds, r9w",
    "mov es, r10w",
    "mov eax, r11d",
    "ret",
    ".cfi_endproc",
);

extern "C" {
    pub(crate) fn tequila_call32(resume_slot: u64, exit32: u32, eip: u32, esp32: u32) -> u32;
}

// tequila_gate_glue: the shared landing point every Gate's per-gate
// stub jumps to (see gate.rs's module doc for the full mechanism).
//
// On entry: r11d = this call's gate id, rsp = the guest's own ESP
// (zero-extended; a far jump changes only CS:RIP, never RSP) at the
// moment of its `call [iat_slot]`, so [rsp] is the guest's stdcall
// return address and [rsp+4..] its arguments. r8/r9/r10 still hold the
// outermost call32's saved host RSP/DS/ES (untouched — 32-bit code
// cannot address r8-r15 at all), and must still hold them, unperturbed,
// when this returns to 32-bit mode: the guest may make more gate calls,
// or finally reach the outermost call32's own exit, before this thread
// ever restores them for real.
//
// EBX/EBP/EDI/ESI (the low 32 bits of RBX/RBP/RDI/RSI) are *guest*
// registers at this point — real 32-bit calling conventions guarantee a
// callee preserves them, so this does too, saving each around the part
// that needs it as scratch (RDI/RSI for the Rust call's own arguments)
// and restoring all four before resuming 32-bit mode, exactly as any
// real stdcall function would.
//
// R12-R15 are *not* touched at all, deliberately, even though nothing
// here is entered via an ordinary `call` the compiler could see: a
// first version used them as free scratch, reasoning (wrongly) that
// since nothing calls this function in the usual sense, their SysV
// callee-saved status didn't apply. It does, once "the function"
// actually meant is tequila_call32 itself — Rust code at the outer
// `call32()` call site trusts the ABI's promise that r12-r15 survive
// that whole call, gate dispatch or not, and in a release build the
// optimizer really does keep live values there across it (a debug
// build happens not to, so this only ever broke optimized builds, and
// only when a guest import called one of these gates). Every value
// that must survive the call into Rust below is threaded through
// EAX/ECX/EDX/R11 and a few bytes of the host stack instead.
//
// r8's value is also the *host's own real stack pointer* (it was
// `rsp` right when the outermost tequila_call32 began), so it is
// temporarily borrowed as a safe stack for the Rust call below — stack
// memory below it is exactly as available as it would be had this
// thread never entered 32-bit mode at all.
//
// tequila_gate_dispatch's three out-pointers (the scratch slots at
// [rsp+8]/[rsp+16]/[rsp+24] below) carry one of two different things,
// told apart by whether the [rsp+24] slot comes back zero (a value
// resume32_addr never legitimately is — see gate.rs's own doc on
// tequila_gate_dispatch for the full reasoning): nonzero means *resume*
// (the slots hold the guest's EIP/ESP and resume32_addr itself, as
// before); zero means *exit* (the other two slots hold the low/high
// halves of a 64-bit address to jump straight to, already in 64-bit
// mode — the outermost tequila_call32's own exit continuation — with
// R11D, not EAX, holding the exit code it expects, exactly as it
// expects from a guest's own near `ret` reaching it for real).
global_asm!(
    ".text",
    ".globl tequila_gate_glue",
    ".type tequila_gate_glue,@function",
    "tequila_gate_glue:",
    ".cfi_startproc",
    "mov rax, rsp",
    "mov rsp, r8",
    "push r8",
    "push r9",
    "push r10",
    "push rbx",
    "push rbp",
    "push rdi",
    "push rsi",
    "sub rsp, 32",
    "mov qword ptr [rsp], rax",
    "lea rdx, [rsp + 8]",
    "lea rcx, [rsp + 16]",
    "lea r8, [rsp + 24]",
    "mov edi, r11d",
    "mov esi, dword ptr [rsp]",
    "call tequila_gate_dispatch",
    "mov r11d, eax",
    "mov r9d, dword ptr [rsp + 24]",
    "test r9d, r9d",
    "jz 3f",
    // ---- resume path: ordinary return, as before ----
    "mov ecx, dword ptr [rsp + 8]",
    "mov edx, dword ptr [rsp + 16]",
    "mov eax, r9d",
    "add rsp, 32",
    "pop rsi",
    "pop rdi",
    "pop rbp",
    "pop rbx",
    "pop r10",
    "pop r9",
    "pop r8",
    // Resume 32-bit execution via trampoline::resume32_addr (still in
    // eax at this point): far-return there with the real target
    // ESP/EIP already in EDX/ECX (not EAX, which the guest expects to
    // hold the real stdcall result, now saved in r11d — resume32_addr
    // leaves EAX alone, only EDX/ECX are its own inputs), rather than
    // writing a far-return frame into guest memory (see trampoline.rs's
    // doc on resume32_addr for why).
    "sub rsp, 16",
    "mov dword ptr [rsp], eax",
    "mov dword ptr [rsp + 4], 0",
    "mov dword ptr [rsp + 8], 0x23",
    "mov dword ptr [rsp + 12], 0",
    "mov eax, r11d",
    "mov r11w, 0x2b",
    "mov ds, r11w",
    "mov es, r11w",
    "retfq",
    "3:",
    // ---- exit path: abandon the guest, jump straight to the outermost
    // call32's own exit continuation (already 64-bit code, so a plain
    // jmp, no mode switch) ----
    "mov eax, dword ptr [rsp + 8]",
    "mov edx, dword ptr [rsp + 16]",
    "shl rdx, 32",
    "or rax, rdx",
    "mov rcx, rax",
    "add rsp, 32",
    "pop rsi",
    "pop rdi",
    "pop rbp",
    "pop rbx",
    "pop r10",
    "pop r9",
    "pop r8",
    // label `2:` in tequila_call32 (the jump target in rcx) expects the
    // exit code in EAX, the same way it expects a guest's real near
    // `ret` result there — EAX was repurposed above to help assemble
    // that very address, so it is restored from R11D (untouched since
    // right after the call into Rust, and not among the registers the
    // pops above just restored) only now, right before the jump.
    "mov eax, r11d",
    "jmp rcx",
    ".cfi_endproc",
);

extern "C" {
    pub(crate) fn tequila_gate_glue();
}
