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
