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

use std::sync::{Arc, Mutex};

use crate::trampoline::{build_two_hop_stub, mmap32bit, resume32_addr, PROT_EXEC, PROT_READ, PROT_WRITE};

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
    /// Resume 32-bit execution at `eip`/`esp` exactly as given, with
    /// `eax` already in place — unlike `Return`, neither is derived
    /// from this call's own stdcall arguments (the real return address
    /// on the guest's stack, the real post-call `ESP`): the handler
    /// names both outright. What real x86 `RtlUnwind` needs (it
    /// resumes at the context captured at *its own* call site, not by
    /// unwinding through a normal `ret`) and, more generally, what any
    /// "call one 32-bit function after another without ever truly
    /// returning to a waiting Rust stack frame in between" chain needs.
    /// [`Continuation`] is the other half of that: a place such a
    /// chain's *next* handler call can land back in Rust after its own
    /// plain `ret`.
    Jump { eip: u32, esp: u32, eax: u32 },
    /// As [`GateOutcome::Return`], but for a real `stdcall` function
    /// whose documented return type is a genuine 64-bit value
    /// (`ULONGLONG`, e.g. real `VerSetConditionMask`): resumes with
    /// `eax` in `EAX` as usual, *and* `edx` in `EDX` - the high dword,
    /// which the real, ordinary calling convention for that return type
    /// has its caller read immediately after the call, not a rare
    /// corner case. An ordinary [`GateOutcome::Return`]/[`GateOutcome::Jump`]
    /// always resumes with `EDX` simply zeroed; only a handler that
    /// actually needs a real nonzero high dword should reach for this
    /// instead.
    ReturnWide { eax: u32, edx: u32 },
}

/// A gate's handler: receives its stdcall arguments and decides what
/// happens next.
type GateHandler = Box<dyn Fn(&[u32]) -> GateOutcome + Send + Sync>;

/// One registered gate: what [`tequila_gate_dispatch`] looks up by id,
/// and what a guest excursion needs to call `handler`. Stored behind an
/// `Arc` (rather than by value) so dispatch can clone its way to one and
/// drop [`GATES`]'s own lock *before* running `handler` - a handler that
/// itself calls [`Gate::new`] (building another gate on demand, as a
/// dynamically resolved native import does) would otherwise try to lock
/// `GATES` again on the same thread while dispatch still held it, and
/// `std::sync::Mutex` is not reentrant: that is a real deadlock this
/// project hit in practice, not a hypothetical one.
struct GateEntry {
    n_args: u32,
    handler: GateHandler,
}

static GATES: Mutex<Vec<Arc<GateEntry>>> = Mutex::new(Vec::new());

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
            gates.push(Arc::new(GateEntry { n_args, handler }));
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

/// A landing point for 32-bit code that reaches it via an ordinary near
/// `ret`, not a `call` — planted as a fake "return address" below a
/// [`GateOutcome::Jump`]-redirected function call, so that function's own
/// real cdecl return value (left in `EAX` the moment it reaches its own
/// `ret`, the same convention a real `EXCEPTION_DISPOSITION` handler's
/// own return already uses) can be observed in Rust *before* becoming
/// "real Rust code again" has any chance to clobber it.
///
/// A [`Gate`]'s own landing pad cannot be reused for this directly: it
/// uses `EAX` as scratch the moment it runs (`tequila_gate_glue`'s own
/// first instruction is `mov rax, rsp`), so the handler's real return
/// value would already be gone by the time any Rust code saw it.
/// `Continuation` instead runs one extra real 32-bit instruction first —
/// `mov [scratch], eax`, saving the value to a small dedicated slot
/// while still safely in 32-bit mode — before becoming an ordinary,
/// zero-argument [`Gate`] whose handler reads that slot back and reports
/// it as a plain `u32`, not a stdcall argument (nothing pushed it).
///
/// What a chain of 32-bit function calls that must run one after another
/// without ever truly returning to a waiting Rust stack frame in between
/// needs — this loader's own SEH two-pass unwind walk (`RtlUnwind`)
/// calls each intervening frame's handler this way, in turn, deciding
/// whether to call the next one or finish based on what each one's own
/// real return value was.
pub struct Continuation {
    entry: u32,
    // Kept alive for the same reason `Gate::new`'s own `GATES` entry is
    // leaked deliberately (see that method's own doc): this struct's
    // `entry` stays a valid guest-callable address for as long as the
    // guest might reach it, in practice the whole process's lifetime.
    // `Gate` itself holds no real resource beyond that static table
    // entry, but keeping the handle here (rather than letting it drop)
    // documents the real, load-bearing relationship rather than relying
    // on `GATES` never being cleared.
    _gate: Gate,
}

impl Continuation {
    /// `handler` receives the real `EAX` a 32-bit `ret` reaching this
    /// continuation's own `entry()` left there, and returns a
    /// [`GateOutcome`] saying what happens next — ordinarily another
    /// [`GateOutcome::Jump`] (there is no real "caller" to `Return` to;
    /// nothing but the handler's own tracked state knows what running
    /// next actually means), but nothing here enforces that.
    pub fn new(handler: impl Fn(u32) -> GateOutcome + Send + Sync + 'static) -> Self {
        // Safety: a fresh, dedicated, real read/write mapping, at least
        // 4 bytes long - this continuation's own scratch slot, nothing
        // else's.
        let scratch = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        let gate = Gate::new(
            0,
            Box::new(move |_args: &[u32]| {
                // Safety: `scratch` is this continuation's own
                // dedicated slot, written by its own stub (below)
                // immediately before every arrival here.
                let disposition = unsafe { (scratch as *const u32).read() };
                handler(disposition)
            }),
        );

        let stub = mmap32bit(4096, PROT_READ | PROT_WRITE | PROT_EXEC) as u32;
        let mut code = Vec::with_capacity(10);
        code.push(0xA3); // A3 <imm32>: mov [scratch], eax.
        code.extend_from_slice(&scratch.to_le_bytes());
        code.push(0xE9); // E9 <rel32>: jmp gate.entry() (near - both well
        // under 4 GiB, reliably within a rel32's own +-2 GiB reach).
        let next_insn = stub.wrapping_add(10); // this 5+5-byte encoding's own end.
        let rel32 = (gate.entry() as i64 - next_insn as i64) as i32;
        code.extend_from_slice(&rel32.to_le_bytes());
        debug_assert_eq!(code.len(), 10);

        // Safety: `stub` is a fresh mapping, read/write/exec, at least
        // `code.len()` bytes long.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
        }

        Continuation {
            entry: stub,
            _gate: gate,
        }
    }

    /// The guest-visible entry point: plant this as the fake "return
    /// address" below a [`GateOutcome::Jump`]-redirected function call.
    pub fn entry(&self) -> u32 {
        self.entry
    }
}

thread_local! {
    /// `(guest_esp, return_addr)` for whichever [`Gate`] handler is
    /// currently running, set by [`tequila_gate_dispatch`] immediately
    /// before calling it. Tequila runs exactly one guest thread, and
    /// every nested [`GateOutcome::Jump`]/[`Continuation`] call this
    /// handler itself goes on to make happens synchronously, on this
    /// same host thread, before this handler's own call returns - so a
    /// later overwrite (from such a nested call) can never race with,
    /// or retroactively corrupt, a value this handler already read and
    /// saved for itself before making one.
    static CURRENT_FRAME: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// The real stdcall calling-convention state — `(guest_esp, return_addr)` —
/// for whichever [`Gate`] handler is currently running. Ordinary
/// handlers never need this ([`GateOutcome::Return`] already derives
/// the same values on their behalf); it exists for a handler that must
/// eventually resume at *its own* real call site rather than an
/// ordinary stdcall return — real x86 `RtlUnwind` is exactly this: it
/// "returns" to the context captured at its own call site, which this
/// loader's own binding can only reach, once at least one intervening
/// frame needs calling first, through a `Jump`/[`Continuation`] detour
/// built long after this handler's own call has already returned, with
/// no other way left to recover what its own `guest_esp`/return address
/// ever were.
pub fn current_frame() -> (u32, u32) {
    CURRENT_FRAME.with(|f| f.get())
}

/// Called from `tequila_gate_glue` (`asm.rs`) once it has switched to a
/// safe host stack and saved `r8`/`r9`/`r10`. Reads this gate's
/// arguments directly out of guest memory at `guest_esp` (valid: Tequila
/// runs guest code natively, so a guest address *is* a host address),
/// calls its handler, and reports back, through the four out-pointers,
/// what the assembly needs to do next. Returns the value the glue
/// leaves in `EAX`/`R11D` — a guest-visible result for [`GateOutcome::Return`]/
/// [`GateOutcome::ReturnWide`]/[`GateOutcome::Jump`], or an exit code for
/// [`GateOutcome::Exit`].
///
/// The four out-pointers carry one of two different things, which
/// `asm.rs`'s glue distinguishes by whether `out_resume32` comes back
/// zero (a value [`resume32_addr`] never legitimately is):
/// - **Resume** (`out_resume32` nonzero): the guest's own return
///   address in `out_eip32`, and [`resume32_addr`] itself in
///   `out_resume32` (fetched here rather than hard-coded in `asm.rs`,
///   so the assembly need not reference it directly). The real target
///   `ESP` is *not* threaded through an out-pointer at all — it is
///   written directly into [`crate::trampoline::esp_scratch_addr`]'s
///   own fixed slot, which `resume32_addr`'s stub reads back itself;
///   `out_esp32` is still written (for the out-pointer contract's own
///   uniformity) but no longer read by the assembly on this path.
///   `out_edx32` carries the real `EDX` to resume with: `0` for
///   [`GateOutcome::Return`]/[`GateOutcome::Jump`], or a genuine high
///   dword for [`GateOutcome::ReturnWide`] — see that variant's own
///   doc for why `EDX`, specifically, needed a dedicated channel once
///   it could no longer double as `ESP`-transport.
/// - **Exit** (`out_resume32` zero): the low/high halves of the
///   outermost `call32`'s own resume-slot *contents* — a 64-bit address
///   already in 64-bit code, reachable with a plain `jmp`, no mode
///   switch needed — in `out_eip32`/`out_esp32` instead (`out_edx32` is
///   irrelevant here; the assembly never reads it on this path).
///   Reading that slot's contents (rather than its address,
///   [`crate::trampoline::resume_slot_addr`] itself) is only valid
///   because a gate is reachable only from a guest running under an
///   active `call32`, which always holds a fresh, valid value there.
///
/// # Safety
/// `guest_esp` must be a valid, readable guest address with at least
/// `4 + 4 * n_args` bytes available from it (the gate's own entry
/// convention, which only a correctly built two-hop stub triggers);
/// `out_eip32`/`out_esp32`/`out_resume32`/`out_edx32` must be valid,
/// writable addresses.
#[no_mangle]
unsafe extern "C" fn tequila_gate_dispatch(
    gate_id: u32,
    guest_esp: u32,
    out_eip32: *mut u32,
    out_esp32: *mut u32,
    out_resume32: *mut u32,
    out_edx32: *mut u32,
) -> u32 {
    // Cloning the Arc and dropping the lock immediately (rather than
    // holding it across `entry.handler`'s own call below) is what lets a
    // handler safely build another gate of its own - see GateEntry's doc.
    let entry = {
        let gates = GATES.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(&gates[gate_id as usize])
    };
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

    CURRENT_FRAME.with(|f| f.set((guest_esp, return_addr)));
    let outcome = (entry.handler)(&args); // GATES's own lock was already dropped above.

    // Safety: forwarded from this function's own contract - a valid,
    // writable, low address, fixed for the whole process.
    let write_esp =
        |esp: u32| unsafe { (crate::trampoline::esp_scratch_addr() as *mut u32).write(esp) };

    match outcome {
        GateOutcome::Return(result) => {
            let new_esp32 = guest_esp.wrapping_add(4).wrapping_add((n_args * 4) as u32);
            write_esp(new_esp32);
            // Safety: forwarded from this function's own contract.
            unsafe {
                out_eip32.write(return_addr);
                out_esp32.write(new_esp32);
                out_resume32.write(resume32_addr());
                out_edx32.write(0);
            }
            result
        }
        GateOutcome::ReturnWide { eax, edx } => {
            let new_esp32 = guest_esp.wrapping_add(4).wrapping_add((n_args * 4) as u32);
            write_esp(new_esp32);
            // Safety: forwarded from this function's own contract.
            unsafe {
                out_eip32.write(return_addr);
                out_esp32.write(new_esp32);
                out_resume32.write(resume32_addr());
                out_edx32.write(edx);
            }
            eax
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
                out_edx32.write(0);
            }
            code
        }
        GateOutcome::Jump { eip, esp, eax } => {
            write_esp(esp);
            // Safety: forwarded from this function's own contract - the
            // same "Resume" path `Return` uses above, just with `eip`/
            // `esp` the handler named outright instead of ones derived
            // from `guest_esp`/`return_addr`.
            unsafe {
                out_eip32.write(eip);
                out_esp32.write(esp);
                out_resume32.write(resume32_addr());
                out_edx32.write(0);
            }
            eax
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
