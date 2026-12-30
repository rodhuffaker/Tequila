//! A "gate": the dual of [`crate::call32`]. Where `call32` lets 64-bit
//! host code run 32-bit guest code, a [`Gate`] lets 32-bit guest code —
//! mid-excursion, via an ordinary stdcall `call` through a function
//! pointer, exactly like calling a DLL export — run a 64-bit Rust
//! closure and then resume 32-bit execution as if the call had returned
//! normally. This is what binding a Win32 import to a real
//! implementation needs: the IAT slot holds a [`Gate`]'s
//! [`Gate::entry`], and calling through it looks, from the guest's side,
//! exactly like an ordinary `call dword ptr [iat_slot]`.
//!
//! # Mechanism
//!
//! A gate's own page (built by [`crate::trampoline::build_two_hop_stub`],
//! the same two-hop far-jump pattern `call32`'s own entry/exit uses, but
//! with its *own* resume slot — two excursions in flight at once, the
//! outer `call32` and a nested gate call it made, must not share one) is
//! followed by a small "landing pad": `mov r11d, <this gate's id>`, then
//! an absolute jump to the one shared glue function below. Landing
//! there, `RSP` is already the guest's own `ESP` at the moment of the
//! `call` (a far jump only changes `CS:RIP`, never `RSP`), so `[rsp]` is
//! the guest's stdcall return address and `[rsp+4..]` are its arguments.
//!
//! The glue switches to the *host*'s real stack (recovered from `r8`,
//! which — per the invariant `asm.rs` documents — still holds it; 32-bit
//! code cannot touch `r8`-`r15` at all, so it survived the guest's
//! excursion untouched), saves `r8`/`r9`/`r10` explicitly around the
//! call into Rust (an ordinary 64-bit function is free to clobber them;
//! only the *invariant* that they survive a 32-bit excursion holds, and
//! this is a 64-bit function call, so there is no such protection here),
//! calls [`tequila_gate_dispatch`], and then does one of two things
//! with the handler's [`GateOutcome`]:
//! - **Return**: resumes 32-bit execution — not by writing a far-return
//!   frame into guest memory (which could overlap memory the guest's
//!   caller still actively uses, for a stdcall callee with few enough
//!   arguments), but by far-returning to
//!   [`crate::trampoline::resume32_addr`] with the real target
//!   `ESP`/`EIP` passed through `EAX`/`ECX`, which that tiny stub moves
//!   into place itself once safely back in 32-bit mode.
//! - **Exit**: abandons the guest and jumps — a plain 64-bit `jmp`,
//!   no mode switch, since the glue never left 64-bit mode — straight
//!   to the outermost [`crate::call32`]'s own exit continuation, the
//!   same place it would land had the guest's own code reached it by
//!   an ordinary near `ret`. What a real import like `ExitProcess`
//!   means.

use std::sync::Mutex;

use crate::trampoline::{build_two_hop_stub, resume32_addr};
#[cfg(test)]
use crate::trampoline::{PROT_EXEC, PROT_READ, PROT_WRITE};

/// `tequila_gate_glue()`: the shared 64-bit landing point every gate's
/// per-gate stub jumps to, and [`tequila_gate_dispatch`]: the Rust half
/// it calls once it has switched to a safe stack. See `asm.rs`.
use crate::asm::tequila_gate_glue;

/// What a [`Gate`]'s handler asks to happen once it returns.
pub enum GateOutcome {
    /// Resume 32-bit execution with this value in `EAX`, exactly as if
    /// a real stdcall function had returned it.
    Return(u32),
    /// Abandon the guest entirely: the outermost [`crate::call32`] this
    /// gate was reached from returns `code` directly, without running
    /// any more 32-bit code at all — what a real import like
    /// `ExitProcess` means, and which an ordinary `Return` cannot
    /// express (it always resumes the guest).
    Exit(u32),
}

/// A gate's handler: receives its stdcall arguments and decides what
/// happens next.
type GateHandler = Box<dyn Fn(&[u32]) -> GateOutcome + Send + Sync>;

/// One registered gate: what [`tequila_gate_dispatch`] looks up by id,
/// and what a guest excursion needs to call `handler`.
struct GateEntry {
    n_args: u32,
    handler: GateHandler,
}

static GATES: Mutex<Vec<GateEntry>> = Mutex::new(Vec::new());

/// A guest-callable entry point bound to a Rust closure. `entry()` is
/// what an IAT slot (or any other guest-visible function-pointer slot)
/// should hold; calling it, with `n_args` stdcall `u32` arguments already
/// pushed, runs `handler` and resumes 32-bit execution with its return
/// value in `EAX`, exactly as if a real stdcall function had returned.
///
/// Leaked deliberately: a gate backs a guest-visible function pointer for
/// as long as the guest might call it, which in practice is the whole
/// process lifetime (there is no "unbind this import" operation), so
/// there is no good moment to free either the closure or its stub page.
pub struct Gate {
    entry: u32,
}

impl Gate {
    /// Registers `handler` as a new gate expecting exactly `n_args`
    /// stdcall `u32` arguments (the common case: Win32's own stdcall
    /// convention has no notion of a variable-argument export — a
    /// `cdecl` vararg import, which does, is a separate, not yet
    /// supported case). `handler` receives those arguments, in the order
    /// the guest pushed them (`args[0]` is the first declared
    /// parameter), and returns a [`GateOutcome`] saying what happens
    /// next.
    pub fn new(n_args: u32, handler: GateHandler) -> Self {
        let gate_id = {
            let mut gates = GATES.lock().unwrap_or_else(|p| p.into_inner());
            gates.push(GateEntry { n_args, handler });
            (gates.len() - 1) as u32
        };

        let (stub_entry, resume_slot) = build_two_hop_stub();
        let landing_pad = stub_entry + 24; // past the two-hop stub's own 24 bytes.

        // Safety: `resume_slot` is this fresh stub's own 8-byte slot,
        // just allocated and not yet read by anything.
        unsafe {
            (resume_slot as *mut u64).write(landing_pad as u64);
        }

        let mut pad = Vec::with_capacity(18);
        // 41 BB <imm32>: mov r11d, gate_id.
        pad.push(0x41);
        pad.push(0xBB);
        pad.extend_from_slice(&gate_id.to_le_bytes());
        // 48 B8 <imm64>: movabs rax, tequila_gate_glue. An absolute,
        // not relative, jump target: the glue function lives in the
        // host binary's own normal (likely far-above-4-GiB) address
        // space, well out of a rel32's +-2 GiB reach from this low page.
        pad.push(0x48);
        pad.push(0xB8);
        pad.extend_from_slice(&(tequila_gate_glue as *const () as u64).to_le_bytes());
        // FF E0: jmp rax.
        pad.push(0xFF);
        pad.push(0xE0);
        debug_assert_eq!(pad.len(), 18);

        // Safety: `landing_pad` is inside the same fresh, writable,
        // executable page `stub_entry` is, right after the two-hop
        // stub's own 24 bytes, with room to spare in a 4096-byte page.
        unsafe {
            std::ptr::copy_nonoverlapping(pad.as_ptr(), landing_pad as *mut u8, pad.len());
        }

        Gate { entry: stub_entry }
    }

    /// The guest-visible entry point: what to put in an IAT slot, or
    /// anywhere else guest code finds function pointers.
    pub fn entry(&self) -> u32 {
        self.entry
    }
}

/// Called from `tequila_gate_glue` (`asm.rs`) once it has switched to a
/// safe host stack and saved `r8`/`r9`/`r10`. Reads this gate's
/// arguments directly out of guest memory at `guest_esp` (valid: Tequila
/// runs guest code natively, so a guest address *is* a host address),
/// calls its handler, and reports back, through the three out-pointers,
/// what the assembly needs to do next. Returns the value the glue
/// leaves in `EAX`/`R11D` — a guest-visible result for [`GateOutcome::Return`],
/// or an exit code for [`GateOutcome::Exit`].
///
/// The three out-pointers carry one of two different things, which
/// `asm.rs`'s glue distinguishes by whether `out_resume32` comes back
/// zero (a value [`resume32_addr`] never legitimately is):
/// - **Resume** (`out_resume32` nonzero): the guest's own return
///   address, the stdcall-adjusted `ESP`, and [`resume32_addr`] itself
///   (fetched here rather than hard-coded in `asm.rs`, so the assembly
///   need not reference it directly) — what resuming 32-bit execution
///   needs.
/// - **Exit** (`out_resume32` zero): the low/high halves of the
///   outermost `call32`'s own resume-slot *contents* — a 64-bit address
///   already in 64-bit code, reachable with a plain `jmp`, no mode
///   switch needed — in `out_eip32`/`out_esp32` instead. Reading that
///   slot's contents (rather than its address, [`crate::trampoline::resume_slot_addr`]
///   itself) is only valid because a gate is reachable only from a
///   guest running under an active `call32`, which always holds a
///   fresh, valid value there.
///
/// # Safety
/// `guest_esp` must be a valid, readable guest address with at least
/// `4 + 4 * n_args` bytes available from it (the gate's own entry
/// convention, which only a correctly built two-hop stub triggers);
/// `out_eip32`/`out_esp32`/`out_resume32` must be valid, writable
/// addresses.
#[no_mangle]
unsafe extern "C" fn tequila_gate_dispatch(
    gate_id: u32,
    guest_esp: u32,
    out_eip32: *mut u32,
    out_esp32: *mut u32,
    out_resume32: *mut u32,
) -> u32 {
    let gates = GATES.lock().unwrap_or_else(|p| p.into_inner());
    let entry = &gates[gate_id as usize];
    let n_args = entry.n_args as usize;

    // Safety: forwarded from this function's own contract.
    let return_addr = unsafe { (guest_esp as *const u32).read() };
    let args: Vec<u32> = (0..n_args)
        .map(|i| {
            // Safety: as above; `guest_esp + 4 + i*4` is within the
            // caller-guaranteed `4 + 4*n_args` readable range.
            unsafe { ((guest_esp as usize + 4 + i * 4) as *const u32).read() }
        })
        .collect();

    let outcome = (entry.handler)(&args);
    drop(gates); // nothing below touches GATES; no reason to hold the lock

    match outcome {
        GateOutcome::Return(result) => {
            let new_esp32 = guest_esp.wrapping_add(4).wrapping_add((n_args * 4) as u32);
            // Safety: forwarded from this function's own contract.
            unsafe {
                out_eip32.write(return_addr);
                out_esp32.write(new_esp32);
                out_resume32.write(resume32_addr());
            }
            result
        }
        GateOutcome::Exit(code) => {
            // Safety: see this function's own doc — valid while a gate
            // is being dispatched at all.
            let label2 = unsafe { *(crate::trampoline::resume_slot_addr() as *const u64) };
            // Safety: forwarded from this function's own contract.
            unsafe {
                out_eip32.write(label2 as u32);
                out_esp32.write((label2 >> 32) as u32);
                out_resume32.write(0);
            }
            code
        }
    }
}

/// A fresh, low (`MAP_32BIT`) read/write/exec page: test-only helper so
/// `tests.rs` can build guest code that calls a [`Gate`] without
/// depending on `tequila-loader32` (which would be a dependency cycle:
/// that crate depends on this one).
#[cfg(test)]
pub(crate) fn test_guest_page() -> u32 {
    crate::trampoline::test_support::tracked_mmap32bit(4096, PROT_READ | PROT_WRITE | PROT_EXEC)
        as u32
}
