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
//!
//! `R15` carries one more piece of shared state now, read (never
//! written) by [`tequila_gate_glue`]: `0` means "no `FS` switching is
//! needed for a gate call under this excursion" (what every call
//! through plain [`tequila_call32`] sets it to, right at entry, so
//! that function's existing behavior is unchanged bit-for-bit once a
//! guest never calls back into a gate at all), nonzero means "this is
//! a guest `FS` selector — reload it after any gate call that needs
//! to resume 32-bit execution" (set by `tequila_call32_with_fs` in
//! `tls32.rs`, whose own module doc explains why a gate call needs
//! `FS` switched to the *host's* value for its own Rust dispatch and
//! back to the *guest's* value to resume — found, not assumed, by a
//! real crash the first time a gate call happened while a guest `FS`
//! segment was active).
//!
//! `R13` carries a second, analogous signal, read by
//! `tequila_fault32_entry` (`fault32.rs`'s real signal entry point,
//! not a gate call): `0` means "no `fault32::FsExcursionState` is
//! live for this thread right now" (what plain [`tequila_call32`]
//! also sets it to, right at entry, exactly mirroring `R15` above —
//! found needing the same fix, and the same way: a real `SIGSEGV`
//! inside the fault handler itself, the first time it unconditionally
//! trusted a garbage `R13` left over from whatever the *caller* of a
//! plain `call32` happened to have there), nonzero means "this is a
//! pointer to this thread's own excursion state — read `FS_BASE` back
//! out of it before trusting `FS` at all" (set by `tequila_call32_
//! with_fs`/`tequila_resume32_with_context`, whose own docs explain
//! why `FS` needs fixing up before the fault handler's own compiled
//! Rust runs).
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
// ordinary near `ret`. R15/R13 are saved/restored (both callee-saved in
// System V, and this function's Rust caller is owed their original
// values back) purely to zero them for the module doc's
// `tequila_gate_glue`/`tequila_fault32_entry` contracts above — this
// function itself never reads either again.
//
// Three real crashes, found empirically rather than guessed, shape how
// that save/restore is done:
//
// 1. The save happens *before* `mov r8, rsp` captures RSP, via pushes
//    (an even count, a clean multiple-of-16 shift with no separate
//    padding needed) so R8 keeps the exact 16-byte-call alignment
//    `tequila_gate_glue` needs for its own internal `call` two frames
//    down. An earlier version (with R15 alone, needing `sub rsp, 8`
//    for the same 16 bytes) captured R8 first and pushed R15 after, an
//    8-byte shift that misaligned that call and crashed inside it.
//
// 2. The saved values are read back with plain loads from `[r8]`/
//    `[r8 + 8]`/etc, not `pop`, and critically live *at or above* R8,
//    never below it: `tequila_gate_glue` treats every address *below*
//    R8 as its own free scratch space for however many gate calls
//    happen during the excursion (see its own doc), and will silently
//    overwrite anything stashed there. An earlier version padded/
//    pushed *after* capturing R8, landing the saved R15 at `[r8 - 8]`
//    — square in that scratch range — and a single gate call during
//    the guest run was enough to corrupt it before this restore ever
//    ran.
//
// 3. `RBX`/`RBP`/`RDI`/`RSI` are pushed and restored too, for a third
//    reason distinct from either above: all four are ordinary *guest*
//    registers (`EBX`/`EBP`/`EDI`/`ESI`), freely readable and writable
//    by 32-bit code with no restriction at all (unlike R8-R15, which
//    32-bit code cannot even encode) — so nothing stops a guest from
//    leaving any of them changed when it reaches `exit32`. All four
//    are also callee-saved in System V, a promise this function's own
//    `extern "C"` signature makes to its Rust caller regardless of
//    what the guest inside does. A version without this save/restore
//    passed every test here, because none of them needed a live value
//    in exactly one of these four registers across the call *and*
//    exercised a guest that changes it — until a register-pressure
//    change elsewhere in this crate made the compiler start keeping a
//    real loop-carried value in `RBP` across a `call32` whose guest
//    loads `EBP` deliberately, and it came back as the guest's value,
//    not the caller's own — a real, reproduced crash (`SIGSEGV`/
//    `SIGBUS` depending on what the stale value landed on next), not
//    a theoretical one. Fixed the same way R13/R15 already were:
//    pushed before `mov r8, rsp`, restored from `[r8 + n]` before RSP
//    is repointed at R8.
global_asm!(
    ".text",
    ".globl tequila_call32",
    ".type tequila_call32,@function",
    "tequila_call32:",
    ".cfi_startproc",
    "push r13",
    "push r15",
    "push rbx",
    "push rbp",
    "push rdi",
    "push rsi",
    "mov r8, rsp",
    "xor r15d, r15d",
    "xor r13d, r13d",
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
    "mov rsi, qword ptr [r8]",
    "mov rdi, qword ptr [r8 + 8]",
    "mov rbp, qword ptr [r8 + 16]",
    "mov rbx, qword ptr [r8 + 24]",
    "mov r15, qword ptr [r8 + 32]",
    "mov r13, qword ptr [r8 + 40]",
    "mov rsp, r8",
    "add rsp, 48",
    "mov ds, r9w",
    "mov es, r10w",
    "mov eax, r11d",
    "ret",
    ".cfi_endproc",
);

extern "C" {
    pub(crate) fn tequila_call32(resume_slot: u64, exit32: u32, eip: u32, esp32: u32) -> u32;
}

// `tequila_call32_with_fs(resume_slot, exit32, eip, esp32, fs_selector,
// state_ptr) -> eax`: exactly [`tequila_call32`] (duplicated rather
// than shared — see `tls32.rs`'s module doc for why a near-identical
// copy is the right call here, not a refactor), plus loading `FS` with
// `fs_selector` (a GDT/LDT selector) for the guest's duration, and
// restoring the *host's* real `FS_BASE` — not just its selector, see
// `tls32.rs` for why those are different things on this CPU — before
// returning.
//
// R8 keeps meaning exactly what it does in `tequila_call32`: the
// saved host RSP, in the one specific register `tequila_gate_glue`
// *actively reads* (not just avoids clobbering) to borrow as a safe
// stack for its own Rust call — a real, load-bearing contract, not a
// convention this function is free to renumber. `fs_selector` arrives
// in R8 too (System V's 5th integer argument), so it is read out (into
// both R11W, for this function's own initial `FS` load, and R15W, for
// `tequila_gate_glue`'s contract — see `asm.rs`'s own module doc)
// before R8 is repurposed for RSP. DS/ES keep using R9/R10 as before.
//
// The new FS_BASE goes in R12; R15 carries the guest's own selector
// for the module-doc contract above; R13 carries `state_ptr` (System
// V's 6th integer argument, arriving in R9) — this thread's own
// `fault32::FsExcursionState`, see that module's doc, held live in R13
// for this whole function's entire body, through the 32-bit excursion
// and back, exactly the same way R12/R15 already are, so that a fault
// at *any* point finds it in the *same* register regardless of where
// execution actually was. All three are callee-saved in System V, so
// all three are saved/restored around the whole body — unlike R8-R11,
// which `tequila_gate_glue` already promises never to touch, R12/R13/
// R15 need that promise honored for *this function's own Rust caller*,
// not just the guest, and giving them back their original values is
// this function's job either way. All three also survive
// [`crate::GateOutcome::Exit`]'s abandon-and-jump path for the same
// reason R8-R10 do: that path lands straight at this function's own
// label `2:`, which needs R12 (and R8-R10) still correct, without
// ever running the "normal return" code that would have gotten them
// there otherwise — R13/R15 do not need to survive to label `2:`
// itself (nothing there reads R15, and R13 is read once more right at
// `2:`'s own start before anything else touches it), only through
// however many gate calls happen first.
//
// R14 is pushed/restored too now — a real, if never yet triggered,
// System V violation in an earlier version of this function: it is
// used below as scratch, both for the `DS`/`ES` selector value just
// before the far return and again for the guest's own `EAX` just
// after it, with nothing saving the *caller's* original value either
// time, and R14 is callee-saved. A debug build never put a live value
// there across this call site and every test passed; a direct,
// targeted test pinning a marker in R14 around a real call (not
// relying on the optimizer to expose it) caught it directly — the
// same bug class, in a different function, `tequila_resume32_with_
// context`'s own doc already tells a version of for R13/R14/RBX there.
//
// R8 and the save/restore discipline for R12/R13/R15/R14 all follow
// `tequila_call32`'s own two hard-learned lessons (see that function's
// comment for the full story of the crashes that taught them): the
// pushes happen *before* `mov r8, rsp` captures RSP, as an even number
// of 8-byte pushes (eight here — R12, R15, R13, R14, RBX, RBP, RDI,
// RSI — needing no extra padding) so R8 keeps the exact 16-byte-call
// alignment `tequila_gate_glue` needs; and R8 ends up *pointing at*
// the last-pushed value, never below it, since everything below R8 is
// `tequila_gate_glue`'s own free scratch for however many gate calls
// happen during the excursion, and anything stashed there is
// corrupted by the very first one.
//
// RBX/RBP/RDI/RSI are this function's own share of `tequila_call32`'s
// third hard-learned lesson (see that function's own comment for the
// full story): ordinary *guest* registers (`EBX`/`EBP`/`EDI`/`ESI`),
// freely changeable by 32-bit code with nothing stopping it, yet
// callee-saved in System V — a promise this function's signature
// makes to its own Rust caller regardless of what the guest does to
// them. Saved and restored exactly like R12/R13/R14/R15.
//
// `fs_selector` arrives in R8 too (System V's 5th integer argument),
// so it is read out into R11W *before* R8 is touched at all — not even
// the pushes disturb R8's incoming value, only `mov r8, rsp` does —
// and R15 is only set from R11W *after* its own prior (caller's) value
// is already pushed to memory. `state_ptr` arrives in R9, read into
// R13 *after* the pushes (R9's incoming value is undisturbed by any of
// them) but *before* R9 is repurposed for `DS`, with nothing else
// between the two that could clobber R9 first.
//
// SysV: rdi=resume_slot, esi=exit32, edx=eip, ecx=esp32,
// r8w=fs_selector, r9=state_ptr.
global_asm!(
    ".text",
    ".globl tequila_call32_with_fs",
    ".type tequila_call32_with_fs,@function",
    "tequila_call32_with_fs:",
    ".cfi_startproc",
    "mov r11w, r8w",
    "push r12",
    "push r15",
    "push r13",
    "push r14",
    "push rbx",
    "push rbp",
    "push rdi",
    "push rsi",
    "mov r8, rsp",
    "mov r13, r9",
    "mov r15w, r11w",
    "xor r9d, r9d",
    "mov r9w, ds",
    "xor r10d, r10d",
    "mov r10w, es",
    "rdfsbase r12",
    // `fault32.rs`'s own asm entry trampoline reads this back (via R13,
    // found in the fault's own saved register snapshot — see that
    // module's doc) to make its own, asynchronous FS-safety fixup
    // possible. Stored here, not computed there, because this is the
    // one place that already has the real value in a register with
    // zero extra cost; same reasoning as R12 itself.
    "mov qword ptr [r13], 1",
    "mov qword ptr [r13 + 8], r12",
    "lea rax, [rip + 2f]",
    "mov [rdi], rax",
    "mov eax, ecx",
    "sub eax, 20",
    "mov dword ptr [rax], edx",
    "mov dword ptr [rax + 4], 0",
    "mov dword ptr [rax + 8], 0x23",
    "mov dword ptr [rax + 12], 0",
    "mov dword ptr [rax + 16], esi",
    "mov r14w, 0x2b",
    "mov ds, r14w",
    "mov es, r14w",
    "mov fs, r11w",
    "mov esp, eax",
    "retfq",
    "2:",
    "mov r11d, eax",
    "wrfsbase r12",
    "mov qword ptr [r13], 0",
    "mov rsi, qword ptr [r8]",
    "mov rdi, qword ptr [r8 + 8]",
    "mov rbp, qword ptr [r8 + 16]",
    "mov rbx, qword ptr [r8 + 24]",
    "mov r14, qword ptr [r8 + 32]",
    "mov r13, qword ptr [r8 + 40]",
    "mov r15, qword ptr [r8 + 48]",
    "mov r12, qword ptr [r8 + 56]",
    "mov rsp, r8",
    "add rsp, 64",
    "mov ds, r9w",
    "mov es, r10w",
    "mov eax, r11d",
    "ret",
    ".cfi_endproc",
);

extern "C" {
    pub(crate) fn tequila_call32_with_fs(
        resume_slot: u64,
        exit32: u32,
        eip: u32,
        esp32: u32,
        fs_selector: u16,
        state_ptr: u64,
    ) -> u32;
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
// R12-R15 are *never written* here, deliberately, even though nothing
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
// R12/R15 are *read* (R15 always; R12 only when R15W is nonzero) for
// the FS-switching contract documented at the top of `asm.rs` — reading
// without writing keeps the promise above exactly as true as it always
// was: whatever `tequila_call32`/`tequila_call32_with_fs` left there
// is still there, unperturbed, when this returns to 32-bit mode or
// jumps to the outer function's own exit.
//
// r8's value is also the *host's own real stack pointer* (it was
// `rsp` right when the outermost tequila_call32 began), so it is
// temporarily borrowed as a safe stack for the Rust call below — stack
// memory below it is exactly as available as it would be had this
// thread never entered 32-bit mode at all.
//
// tequila_gate_dispatch's four out-pointers (the scratch slots at
// [rsp+8]/[rsp+16]/[rsp+24]/[rsp+32] below) carry one of two different
// things, told apart by whether the [rsp+24] slot comes back zero (a
// value resume32_addr never legitimately is — see gate.rs's own doc on
// tequila_gate_dispatch for the full reasoning): nonzero means *resume*
// ([rsp+8] holds the guest's real EIP, loaded into ECX below;
// [rsp+32] holds the real EDX to resume with — 0 for an ordinary
// GateOutcome::Return/Jump, a genuine high dword for
// GateOutcome::ReturnWide; the real target ESP is no longer threaded
// through this call at all — tequila_gate_dispatch itself writes it
// straight into trampoline::esp_scratch_addr()'s own fixed slot, since
// EDX is needed for the real result now, not as ESP-transport; [rsp+16]
// is written but no longer read on this path, kept only so the
// out-pointer contract stays uniform across both outcomes); zero means
// *exit* ([rsp+8]/[rsp+16] instead hold the low/high halves of a 64-bit
// address to jump straight to, already in 64-bit mode — the outermost
// tequila_call32's own exit continuation — with R11D, not EAX, holding
// the exit code it expects, exactly as it expects from a guest's own
// near `ret` reaching it for real).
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
    // 48, not 32: one 16-byte unit more than the four 8-byte out-slots
    // alone need, to keep this `call`'s own alignment bit-for-bit what
    // it was before (see this function's own module-level doc on the
    // two real alignment crashes already found in this exact area) -
    // [rsp+40] is reserved padding, never read or written below.
    "sub rsp, 48",
    "mov qword ptr [rsp], rax",
    "lea rdx, [rsp + 8]",
    "lea rcx, [rsp + 16]",
    "lea r8, [rsp + 24]",
    "lea r9, [rsp + 32]",
    "mov edi, r11d",
    "mov esi, dword ptr [rsp]",
    // If R15W is nonzero (see asm.rs's module doc: a guest FS selector
    // is active under this excursion), FS must be switched to the
    // *host's* real value before this call — tequila_gate_dispatch is
    // real compiled Rust, and its own stack-protector check alone
    // depends on that, as a real crash while building this confirmed
    // directly. R12 still holds it, untouched since
    // tequila_call32_with_fs's own rdfsbase.
    "test r15w, r15w",
    "jz 4f",
    "wrfsbase r12",
    "4:",
    "call tequila_gate_dispatch",
    "mov r11d, eax",
    "mov r9d, dword ptr [rsp + 24]",
    "test r9d, r9d",
    "jz 3f",
    // ---- resume path: ordinary return, as before ----
    "mov ecx, dword ptr [rsp + 8]",
    // EDX now comes from [rsp+32] (the real result's own high dword -
    // 0 for an ordinary Return/Jump, see this function's own module
    // doc), not [rsp+16] (the old ESP-transport value, which
    // tequila_gate_dispatch now writes straight into
    // trampoline::esp_scratch_addr()'s fixed slot instead, freeing EDX
    // for this).
    "mov edx, dword ptr [rsp + 32]",
    "mov eax, r9d",
    "add rsp, 48",
    "pop rsi",
    "pop rdi",
    "pop rbp",
    "pop rbx",
    "pop r10",
    "pop r9",
    "pop r8",
    // Reload FS with the guest's own selector (R15W, read but never
    // written here) before resuming 32-bit execution - the mirror of
    // the switch-to-host above, needed only on the path that actually
    // returns to 32-bit code; the exit path below never resumes
    // anything, so it has no matching reload (FS is simply left at
    // the host's value tequila_call32_with_fs's own label `2:` will
    // set again regardless, via wrfsbase, redundantly but harmlessly).
    "test r15w, r15w",
    "jz 5f",
    "mov fs, r15w",
    "5:",
    // Resume 32-bit execution via trampoline::resume32_addr (still in
    // eax at this point): far-return there with the real target EIP
    // already in ECX, and the real EDX to resume with already in EDX
    // (not EAX, which the guest expects to hold the real stdcall
    // result, now saved in r11d — resume32_addr leaves EAX alone, and
    // reads the real target ESP out of its own fixed memory slot, not
    // a register - see trampoline.rs's doc on resume32_addr and
    // esp_scratch_addr for why), rather than writing a far-return frame
    // into guest memory (see that same doc for why not guest memory
    // either).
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
    "add rsp, 48",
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

// tequila_fault32_entry: the real signal entry point `fault32.rs`
// registers with `sigaction`, not `tequila_fault32_dispatch` itself —
// see that module's own doc for why. SysV signal handler ABI:
// edi=sig, rsi=info, rdx=ctx — all three untouched below, so a plain
// `jmp` into the ordinary compiled Rust dispatcher, once `FS` is safe
// for it, forwards them exactly as the kernel passed them in.
//
// `R13_GREG_OFFSET` (`fault32.rs`, `#[no_mangle]` so this can name it)
// is a plain qword — the real, compiler-computed byte offset of
// `gregs[REG_R13]` within `libc::ucontext_t` — so reading *through* it
// needs nothing from `FS` either: `[rdx + that offset]` is the
// faulting thread's own `R13` at the instant it faulted, exactly as
// real as every other field this function's own Rust sibling already
// reads out of the same `ucontext_t`. `R13` is that thread's own
// pointer to a `fault32::FsExcursionState` (see that struct's own
// doc) — `active` nonzero and `host_fs_base` meaningful only while one
// of `tequila_call32_with_fs`/`tequila_resume32_with_context` has that
// same thread's own instance loaded there, for that call's whole
// duration, so checking "is FS maybe wrong, for *this* thread" and
// fixing it needs nothing process-wide and nothing from `FS` itself,
// *before* a single instruction of compiled Rust runs — the same
// guarantee `tequila_gate_glue` already gives `tequila_gate_dispatch`
// for a synchronous gate call, now given to an asynchronous fault too,
// safely, on as many real concurrent host threads as are faulting at
// once. No stack frame of its own (no push/pop at all): the kernel's
// own signal frame, including its restorer return address, is
// completely undisturbed, so `tequila_fault32_dispatch`'s own
// eventual `ret` reaches it exactly as if the kernel had called it
// directly.
// tequila_resume32_with_context(resume_slot, context, fs_selector,
// state_ptr) -> eax: not a fresh call like `tequila_call32_with_fs` —
// a genuine mid-function *resume*, restoring every GPR a guest SEH
// handler may have modified (`EXCEPTION_CONTINUE_EXECUTION`'s own real
// meaning), not just starting execution at a new EIP with a fresh
// ESP/EAX.
//
// `GuestContext32`'s own field order (`fault32.rs`) is this function's
// entire contract with Rust: `eax, ebx, ecx, edx, esi, edi, ebp, eip,
// esp, eflags`, ten `u32`s at offsets `0, 4, .., 36` — this reads every
// one of them, by that exact offset, with nothing computed from
// `#[repr(C)]` beyond "all `u32` fields are sequential with no
// padding," which is simple enough to state in this comment and rely
// on directly.
//
// SysV: rdi=resume_slot, rsi=context (a `*const GuestContext32`),
// dx=fs_selector, rcx=state_ptr.
//
// Register roles mirror `tequila_call32_with_fs` wherever the job is
// the same — R8 the saved host RSP (`tequila_gate_glue`'s own
// contract, unchanged), R9/R10 saved DS/ES, R12 the host `FS_BASE`,
// R13 `state_ptr` (this thread's own `fault32::FsExcursionState`,
// held live for this whole function's body exactly as
// `tequila_call32_with_fs` now also does — see that function's own
// doc for why the *same* register, in both functions, is what lets a
// fault find it unambiguously regardless of which of the two was
// actually in flight), R15 the guest's `FS` selector for that same
// gate-glue contract (a resumed guest can still make gate calls) —
// plus R14 and RBX, two more pushed, properly saved/restored
// registers this function alone needs: building a genuine resume has
// more live state in flight at once (a frame-base address *and* a
// staged `EIP`/`EFLAGS` value, all before any guest register can be
// loaded) than a fresh call's simpler "ESP and EIP, nothing else"
// ever does — R14 holds the frame-base address (R13's own job here
// before `state_ptr` needed it instead; staging `EIP`/`EFLAGS`
// themselves moved to EAX, volatile and not yet needed for anything
// else at that point, so nothing extra needs saving for it). Eight
// pushes (R12, R15, R13, R14, RBX, RBP, RDI, RSI — 64 bytes) before
// `mov r8, rsp`, keeping the even-push-count, 16-byte-multiple
// discipline `tequila_call32`'s own doc explains the *reason* for; R8
// still ends up pointing at the topmost saved value, never below it,
// same reason.
// R11 (SysV-volatile, nothing to preserve for this function's own
// caller) holds the context pointer, freely reused once every field
// has been read out of it.
//
// Found the hard way, the same bug class `tequila_call32`'s own doc
// already warns about: at label `2:`, `wrfsbase r12` must run *before*
// `r12` is restored from `[r8 + 24]`, not after — otherwise it writes
// back the *caller's* leftover `r12`, not the real host `FS_BASE` this
// function itself captured earlier, corrupting `FS_BASE` for
// everything that runs next on this thread. A first version restored
// `r12` first; the very first real resume this function ever ran
// crashed inside the fault handler's own signal-delivery path with
// `FS_BASE` reading back as the caller's unrelated leftover `r12`
// value — not a theoretical risk, a real, reproduced crash, fixed by
// matching `tequila_call32_with_fs`'s own already-correct order
// exactly.
//
// Found the hard way, a second time: `EBX` is loaded with the guest's
// own value below, but `RBX` is callee-saved under the SysV ABI this
// `extern "C"` function's own signature promises its Rust caller —
// the same contract `tequila_call32_with_fs` itself already respects
// with its own `push rbx`/`pop rbx` pair. A first version of this
// function clobbered it with no save/restore at all; debug builds
// never put a live value in `RBX` across this particular call site,
// so every test passed there, but a release build did, and reusing
// this function from `tequila-loader32` crashed — not inside this
// function's own asm at all, but later, inside its Rust *caller*,
// writing through a now-zeroed pointer that had been sitting safely in
// `RBX` the whole time. Fixed by saving/restoring it exactly where
// `R12`/`R13`/`R14`/`R15` already are.
//
// `RBP`/`RDI`/`RSI` get the exact same treatment now, for the exact
// same reason: each is loaded with the guest's own value a few lines
// below (`EBP`, `EDI`, `ESI`), each is callee-saved in System V, and
// until now none of the three were saved/restored either — the same
// gap `RBX` itself had, just not yet caught by a test exercising a
// live value in one of *these* three registers across the call (see
// `tequila_call32`'s own doc for the real crash that finally did, and
// why it took a register-pressure change elsewhere in this crate to
// surface a bug that was always there).
//
// The far-return frame goes on the *guest's own stack*, just below
// its real post-resume `ESP` (`context.esp - 16`), not a fresh
// `esp32` this function invents — there is no "fresh call" here to
// give a synthetic return address to, only a real mid-function
// resume, so nothing is planted at `[context.esp]` itself at all. This
// is exactly the same convention real hardware interrupt/exception
// delivery itself relies on: pushing onto the *current* stack, below
// whatever is already live there, trusting that any real calling
// convention leaves that space free. `EFLAGS` is restored via `popfq`
// *before* the far return — `retfq` itself never touches it, so this
// is the only place that can happen while still in 64-bit mode, with
// 64-bit `RSP` still addressable the ordinary way.
global_asm!(
    ".text",
    ".globl tequila_resume32_with_context",
    ".type tequila_resume32_with_context,@function",
    "tequila_resume32_with_context:",
    ".cfi_startproc",
    "mov r11, rsi",
    "push r12",
    "push r15",
    "push r13",
    "push r14",
    "push rbx",
    "push rbp",
    "push rdi",
    "push rsi",
    "mov r8, rsp",
    "mov r13, rcx",
    "mov r15w, dx",
    "xor r9d, r9d",
    "mov r9w, ds",
    "xor r10d, r10d",
    "mov r10w, es",
    "rdfsbase r12",
    "mov qword ptr [r13], 1",
    "mov qword ptr [r13 + 8], r12",
    "lea rax, [rip + 2f]",
    "mov [rdi], rax",
    "mov r14d, dword ptr [r11 + 32]",
    "sub r14, 16",
    "mov eax, dword ptr [r11 + 28]",
    "mov dword ptr [r14], eax",
    "mov dword ptr [r14 + 4], 0",
    "mov dword ptr [r14 + 8], 0x23",
    "mov dword ptr [r14 + 12], 0",
    "mov eax, dword ptr [r11 + 36]",
    "push rax",
    "popfq",
    "mov ebx, dword ptr [r11 + 4]",
    "mov ecx, dword ptr [r11 + 8]",
    "mov edx, dword ptr [r11 + 12]",
    "mov esi, dword ptr [r11 + 16]",
    "mov edi, dword ptr [r11 + 20]",
    "mov ebp, dword ptr [r11 + 24]",
    "mov eax, dword ptr [r11]",
    "mov r11w, 0x2b",
    "mov ds, r11w",
    "mov es, r11w",
    "mov fs, r15w",
    "mov rsp, r14",
    "retfq",
    "2:",
    "mov r11d, eax",
    "wrfsbase r12",
    "mov qword ptr [r13], 0",
    "mov rsi, qword ptr [r8]",
    "mov rdi, qword ptr [r8 + 8]",
    "mov rbp, qword ptr [r8 + 16]",
    "mov rbx, qword ptr [r8 + 24]",
    "mov r14, qword ptr [r8 + 32]",
    "mov r13, qword ptr [r8 + 40]",
    "mov r15, qword ptr [r8 + 48]",
    "mov r12, qword ptr [r8 + 56]",
    "mov rsp, r8",
    "add rsp, 64",
    "mov ds, r9w",
    "mov es, r10w",
    "mov eax, r11d",
    "ret",
    ".cfi_endproc",
);

extern "C" {
    pub(crate) fn tequila_resume32_with_context(
        resume_slot: u64,
        context: *const crate::fault32::GuestContext32,
        fs_selector: u16,
        state_ptr: u64,
    ) -> u32;
}

global_asm!(
    ".text",
    ".globl tequila_fault32_entry",
    ".type tequila_fault32_entry,@function",
    "tequila_fault32_entry:",
    ".cfi_startproc",
    // `CS` first, from the signal's own saved register snapshot - the
    // one thing the kernel always reports accurately and nothing in
    // this process ever sets to `0x23` except a real guest excursion
    // (`USER_CS32`; see `CSGSFS_GREG_OFFSET`'s own doc for why this
    // must come *before* trusting `R13` at all, not after).
    "mov rax, qword ptr [rip + CSGSFS_GREG_OFFSET]",
    "movzx eax, word ptr [rdx + rax]",
    "cmp eax, 0x23",
    "jne 1f",
    "mov rax, qword ptr [rip + R13_GREG_OFFSET]",
    "mov rax, qword ptr [rdx + rax]",
    // `0` (plain `tequila_call32`'s own doc, and `tequila_call32`
    // itself, both explain why) means no `FsExcursionState` exists
    // for this thread at all - found the hard way, as a real SIGSEGV
    // inside this very handler, the first version of this check
    // dereferenced an uninitialized `R13` unconditionally.
    "test rax, rax",
    "jz 1f",
    "mov rcx, qword ptr [rax]",
    "test rcx, rcx",
    "jz 1f",
    "mov rax, qword ptr [rax + 8]",
    "wrfsbase rax",
    "1:",
    "jmp tequila_fault32_dispatch",
    ".cfi_endproc",
);

// tequila_suspend_entry: the real signal entry point
// `suspend32.rs` registers with `sigaction` for its own preemptive
// per-thread suspend signal - line-for-line the same `FS`-fixup
// trampoline as `tequila_fault32_entry` just above, for the exact
// same reason (see that function's own comment and
// `fault32.rs`'s module doc): reaching *this* code at all can mean
// the interrupted thread was mid-`call32_with_fs32`/
// `resume32_with_context`, with `FS` pointing at a guest TEB, and
// `tequila_suspend_dispatch` is ordinary compiled Rust (it calls
// `sem_wait`, which itself touches `errno` through `FS`) that needs
// `FS` fixed before a single instruction of it runs. Unlike
// `tequila_fault32_dispatch`, which redirects `RIP` and never
// returns to the interrupted code, `tequila_suspend_dispatch` blocks
// and then returns *normally* - the kernel's own `sigreturn` restores
// every field of the signal's saved context, `FS_BASE` included, from
// the copy it took at delivery, completely unaffected by this
// trampoline's own transient `wrfsbase` above (a live CPU register
// write, never written back into that saved copy) - so the
// interrupted thread resumes with its own original `FS_BASE` exactly
// as it was, guest TEB or host, with no explicit restore needed here
// at all.
//
// Unlike a guest fault, which can only ever be delivered mid-excursion,
// this signal can interrupt a thread at *any* point in its life,
// including ordinary host Rust with no excursion in flight at all and
// `R13` holding nothing this module put there - the `CS` check below
// is not optional the way it would almost be for the fault entry
// above; this is the trampoline whose real, reproduced crash taught
// why it is needed in both (see `CSGSFS_GREG_OFFSET`'s own doc).
global_asm!(
    ".text",
    ".globl tequila_suspend_entry",
    ".type tequila_suspend_entry,@function",
    "tequila_suspend_entry:",
    ".cfi_startproc",
    "mov rax, qword ptr [rip + CSGSFS_GREG_OFFSET]",
    "movzx eax, word ptr [rdx + rax]",
    "cmp eax, 0x23",
    "jne 1f",
    "mov rax, qword ptr [rip + R13_GREG_OFFSET]",
    "mov rax, qword ptr [rdx + rax]",
    "test rax, rax",
    "jz 1f",
    "mov rcx, qword ptr [rax]",
    "test rcx, rcx",
    "jz 1f",
    "mov rax, qword ptr [rax + 8]",
    "wrfsbase rax",
    "1:",
    "jmp tequila_suspend_dispatch",
    ".cfi_endproc",
);

// tequila_terminate32_entry: the real signal entry point
// `terminate32.rs` registers with `sigaction` for its own real
// cross-thread termination signal - line-for-line the identical `FS`-
// fixup trampoline `tequila_fault32_entry`/`tequila_suspend_entry`
// already use, for the exact same reason (see `fault32.rs`'s module
// doc, and `terminate32.rs`'s own): reaching this code at all can mean
// the interrupted thread was mid-`call32_with_fs32`/
// `resume32_with_context`, with `FS` pointing at a guest TEB, and
// `tequila_terminate32_dispatch` is ordinary compiled Rust that needs
// `FS` fixed before a single instruction of it runs. Like the fault
// entry above, and unlike the suspend one, this redirects `RIP` and
// never returns to the interrupted context - but only when `CS` reads
// `0x23` at all; unlike a guest fault, which can only ever be
// delivered mid-excursion, this signal can interrupt a thread at any
// point in its life, including ordinary host Rust with no excursion
// in flight and `R13` holding nothing this module put there - the
// same reason the suspend entry's own `CS` check is not optional,
// here either.
global_asm!(
    ".text",
    ".globl tequila_terminate32_entry",
    ".type tequila_terminate32_entry,@function",
    "tequila_terminate32_entry:",
    ".cfi_startproc",
    "mov rax, qword ptr [rip + CSGSFS_GREG_OFFSET]",
    "movzx eax, word ptr [rdx + rax]",
    "cmp eax, 0x23",
    "jne 1f",
    "mov rax, qword ptr [rip + R13_GREG_OFFSET]",
    "mov rax, qword ptr [rdx + rax]",
    "test rax, rax",
    "jz 1f",
    "mov rcx, qword ptr [rax]",
    "test rcx, rcx",
    "jz 1f",
    "mov rax, qword ptr [rax + 8]",
    "wrfsbase rax",
    "1:",
    "jmp tequila_terminate32_dispatch",
    ".cfi_endproc",
);
