//! Exercises the real CPU-mode transition against real, hand-assembled
//! 32-bit machine code — this is the regression test for the feasibility
//! probe `next_step.md` describes, turned into permanent, automated
//! coverage rather than a one-off throwaway experiment.

use crate::call32;
use crate::trampoline::test_support::Cleanup;
use crate::trampoline::test_support::tracked_mmap32bit as mmap32bit;
use crate::trampoline::{PROT_EXEC, PROT_READ, PROT_WRITE};

/// A fresh, low (`MAP_32BIT`), read/write/exec page holding `bytes` at its
/// start, returned as the guest-visible (32-bit) address to enter at.
/// Real Tequila would never map guest code W+X at once; a test has no
/// loader to do the write-then-`mprotect` dance a real one would.
fn guest_code(bytes: &[u8]) -> u32 {
    let base = mmap32bit(4096, PROT_READ | PROT_WRITE | PROT_EXEC);
    // Safety: `base` is a fresh mapping at least 4096 bytes long, and
    // `bytes` is at most that.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), base as *mut u8, bytes.len());
    }
    base as u32
}

/// A fresh, low guest stack: the *top* (exclusive) of a 4096-byte mapping,
/// matching [`call32`]'s "`esp32` as the guest will see it on entry"
/// convention.
fn guest_stack() -> u32 {
    let base = mmap32bit(4096, PROT_READ | PROT_WRITE);
    (base + 4096) as u32
}

#[test]
fn returns_a_constant_from_real_32_bit_code() {
    let _cleanup = Cleanup::new();
    // mov eax, 0xCAFEBABE ; ret
    let mut bytes = vec![0xB8];
    bytes.extend_from_slice(&0xCAFEBABEu32.to_le_bytes());
    bytes.push(0xC3);
    let code = guest_code(&bytes);
    let esp = guest_stack();

    // Safety: `code` holds exactly this instruction sequence, which
    // reaches a near `ret` without touching anything but `eax`; `esp` is
    // a fresh, valid low stack with the 20 bytes below it also mapped.
    let result = unsafe { call32(code, esp) };
    assert_eq!(result, 0xCAFEBABE);
}

#[test]
fn writes_to_real_memory_through_a_32_bit_absolute_address() {
    let _cleanup = Cleanup::new();
    let marker = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;

    // mov eax, 0x12345678 ; mov [marker], eax ; mov eax, 1 ; ret
    let mut bytes = vec![0xB8];
    bytes.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    bytes.push(0xA3);
    bytes.extend_from_slice(&marker.to_le_bytes());
    bytes.push(0xB8);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.push(0xC3);
    let code = guest_code(&bytes);
    let esp = guest_stack();

    // Safety: as above; `marker` is a fresh, valid, writable low address.
    let result = unsafe { call32(code, esp) };
    assert_eq!(result, 1);

    // Safety: `marker` was just written by the guest code above and is
    // still a live mapping.
    let value = unsafe { std::ptr::read(marker as usize as *const u32) };
    assert_eq!(value, 0x1234_5678, "32-bit code's memory write did not take");
}

#[test]
fn runs_a_counted_loop_with_a_backward_branch() {
    let _cleanup = Cleanup::new();
    // xor eax, eax ; mov ecx, 10
    // 1: add eax, ecx ; dec ecx ; jnz 1b
    // ret
    // Proves sustained multi-instruction execution with a real backward
    // conditional branch, not just a couple of straight-line instructions.
    let mut bytes = vec![0x31, 0xC0, 0xB9];
    bytes.extend_from_slice(&10u32.to_le_bytes());
    let loop_start = bytes.len();
    bytes.extend_from_slice(&[0x01, 0xC8, 0x49]);
    let jnz_at = bytes.len();
    bytes.extend_from_slice(&[0x75, 0x00]);
    let after_jnz = bytes.len();
    bytes[jnz_at + 1] = (loop_start as isize - after_jnz as isize) as u8;
    bytes.push(0xC3);

    let code = guest_code(&bytes);
    let esp = guest_stack();

    // Safety: as above.
    let result = unsafe { call32(code, esp) };
    assert_eq!(result, 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9 + 10);
}

#[test]
fn ds_es_are_restored_so_ordinary_rust_code_keeps_working_after() {
    let _cleanup = Cleanup::new();
    // The real bug this guards against: during this crate's feasibility
    // probe, leaving DS/ES at the 32-bit flat selector after returning
    // crashed glibc's own code on the very next call (printf, in that
    // case). Interleaving real heap/formatting work after each call is
    // the regression test for that fix staying in place.
    for i in 0..5u32 {
        let mut bytes = vec![0xB8];
        bytes.extend_from_slice(&i.to_le_bytes());
        bytes.push(0xC3); // mov eax, i ; ret
        let code = guest_code(&bytes);
        let esp = guest_stack();

        // Safety: as above.
        let result = unsafe { call32(code, esp) };
        assert_eq!(result, i);

        let text = format!("iteration {i}: {:?}", vec![1, 2, 3]);
        assert!(text.contains("iteration"), "ordinary Rust code broke after call32");
    }
}

mod gate {
    use super::guest_stack;
    use crate::call32;
    use crate::gate::test_guest_page;
    use crate::trampoline::test_support::Cleanup;
    use crate::{current_frame, Continuation, Gate, GateOutcome};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    /// Builds guest code that calls `gate` (through an absolute IAT-style
    /// slot, like a real import) with `args` pushed stdcall-style
    /// (right-to-left, so `args[0]` ends up as the callee's first
    /// parameter), then does `add eax, bonus` before returning — proving
    /// the guest genuinely resumed execution after the call, not just
    /// that some value happened to land in `eax`.
    fn call_gate(gate: &Gate, args: &[u32], bonus: u32) -> u32 {
        let page = test_guest_page();
        let iat_slot = page + 3072; // well past any code or data this writes.
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(gate.entry());
        }

        let mut bytes = Vec::new();
        for &arg in args.iter().rev() {
            bytes.push(0x68); // push imm32
            bytes.extend_from_slice(&arg.to_le_bytes());
        }
        bytes.push(0xFF); // call dword ptr [iat_slot]
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.push(0x05); // add eax, bonus
        bytes.extend_from_slice(&bonus.to_le_bytes());
        bytes.push(0xC3); // ret

        // Safety: `page` is a fresh mapping at least 4096 bytes long, and
        // `bytes` plus the IAT slot fit well within it.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }

        let esp = guest_stack();
        // Safety: `page` holds valid 32-bit code reaching a near `ret`;
        // `esp` is a fresh, valid stack.
        unsafe { call32(page, esp) }
    }

    #[test]
    fn guest_code_calls_a_gate_and_resumes_with_its_result() {
        let _cleanup = Cleanup::new();
        let gate = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0] * 2)));
        let result = call_gate(&gate, &[21], 100);
        assert_eq!(result, 21 * 2 + 100, "guest must resume after the call");
    }

    #[test]
    fn gate_handler_receives_arguments_in_declared_order() {
        let _cleanup = Cleanup::new();
        // sub(a, b) = a - b, to catch an argument-order swap a
        // commutative operation like the test above couldn't.
        let gate = Gate::new(2, Box::new(|args: &[u32]| GateOutcome::Return(args[0].wrapping_sub(args[1]))));
        let result = call_gate(&gate, &[50, 8], 0);
        assert_eq!(result, 42);
    }

    #[test]
    fn gate_with_no_arguments_still_resumes_correctly() {
        let _cleanup = Cleanup::new();
        let gate = Gate::new(0, Box::new(|_args: &[u32]| GateOutcome::Return(7)));
        let result = call_gate(&gate, &[], 1000);
        assert_eq!(result, 1007);
    }

    #[test]
    fn two_distinct_gates_in_one_guest_run_each_reach_their_own_handler() {
        let _cleanup = Cleanup::new();
        // Not just "a gate works" - the per-gate id dispatch in
        // tequila_gate_dispatch must route each call to *its own*
        // handler, proven with two gates whose handlers compute
        // different things from the same input.
        let doubling = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0] * 2)));
        let squaring = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0] * args[0])));

        let page = test_guest_page();
        let slot_a = page + 3072;
        let slot_b = page + 3080;
        // Safety: both slots are inside the fresh page `page` points at.
        unsafe {
            (slot_a as *mut u32).write(doubling.entry());
            (slot_b as *mut u32).write(squaring.entry());
        }

        // push 5; call [slot_a] (-> 10); push eax; push 6; call [slot_b]
        // (-> 36); pop ecx (10); add eax, ecx (46); ret
        let mut bytes = vec![0x68];
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&slot_a.to_le_bytes());
        bytes.push(0x50); // push eax
        bytes.push(0x68); // push 6
        bytes.extend_from_slice(&6u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&slot_b.to_le_bytes());
        bytes.push(0x59); // pop ecx
        bytes.extend_from_slice(&[0x01, 0xC8]); // add eax, ecx
        bytes.push(0xC3);

        // Safety: as in `call_gate`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as in `call_gate`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(result, 10 + 36);
    }

    #[test]
    fn many_sequential_gate_calls_in_one_guest_run_do_not_drift() {
        let _cleanup = Cleanup::new();
        // Each gate call borrows the host stack (rsp <- r8), pushes
        // three registers, calls into Rust, pops them back, and resumes
        // 32-bit mode - if that push/pop or the Rust call itself ever
        // leaked a byte of stack growth, hundreds of calls in one guest
        // run (not just a few, as the other tests use) would corrupt
        // something or crash well before this returns.
        let counter = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0].wrapping_add(1))));
        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(counter.entry());
        }

        // mov ebx, 0 ; 1: push ebx ; call [iat_slot] ; pop ecx ; mov ebx,
        // eax ; inc ecx (unused, just extra guest-side work per
        // iteration) ; dec esi ; jnz 1b ; mov eax, ebx ; ret
        const ITERATIONS: u32 = 500;
        let mut bytes = vec![0xBB]; // mov ebx, 0
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0xBE); // mov esi, ITERATIONS
        bytes.extend_from_slice(&ITERATIONS.to_le_bytes());
        let loop_start = bytes.len();
        bytes.push(0x53); // push ebx
        bytes.push(0xFF); // call dword ptr [iat_slot]
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.extend_from_slice(&[0x89, 0xC3]); // mov ebx, eax
        bytes.push(0x4E); // dec esi
        let jnz_at = bytes.len();
        bytes.extend_from_slice(&[0x0F, 0x85, 0, 0, 0, 0]); // jnz rel32 loop_start
        let after_jnz = bytes.len();
        let rel32 = (loop_start as isize - after_jnz as isize) as i32;
        bytes[jnz_at + 2..jnz_at + 6].copy_from_slice(&rel32.to_le_bytes());
        bytes.extend_from_slice(&[0x89, 0xD8]); // mov eax, ebx
        bytes.push(0xC3);

        // Safety: as in `call_gate`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as in `call_gate`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(result, ITERATIONS);
    }

    #[test]
    fn gate_call_preserves_ebx_ebp_edi_esi_like_a_real_stdcall_callee() {
        let _cleanup = Cleanup::new();
        // The real bug this guards against: the glue code used EDI/ESI
        // as its own argument registers for the Rust call, and EBX as
        // scratch, without saving the guest's values first - silently
        // destroying whatever a guest had stored there, exactly the
        // registers every real x86 calling convention (stdcall and
        // cdecl both) guarantees a callee preserves. Caught by a stress
        // test that happened to use ESI as a loop counter; this pins
        // down all four explicitly, one register at a time.
        let noop = Gate::new(0, Box::new(|_args: &[u32]| GateOutcome::Return(0)));
        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(noop.entry());
        }

        for (load_opcode, marker) in [
            (0xBBu8, 0x1111_1111u32), // mov ebx, marker
            (0xBD, 0x2222_2222),      // mov ebp, marker
            (0xBF, 0x3333_3333),      // mov edi, marker
            (0xBE, 0x4444_4444),      // mov esi, marker
        ] {
            // <load> marker ; call [iat_slot] ; <compare-opcode varies
            // below, assembled the same way for all four registers via
            // their respective CMP r32,imm32 encodings> ; jz ok ; mov
            // eax, 0 ; ret ; ok: mov eax, 1 ; ret
            let cmp_opcode = match load_opcode {
                0xBB => [0x81, 0xFB], // cmp ebx, imm32
                0xBD => [0x81, 0xFD], // cmp ebp, imm32
                0xBF => [0x81, 0xFF], // cmp edi, imm32
                0xBE => [0x81, 0xFE], // cmp esi, imm32
                _ => unreachable!(),
            };
            let mut bytes = vec![load_opcode];
            bytes.extend_from_slice(&marker.to_le_bytes());
            bytes.push(0xFF); // call dword ptr [iat_slot]
            bytes.push(0x15);
            bytes.extend_from_slice(&iat_slot.to_le_bytes());
            bytes.extend_from_slice(&cmp_opcode);
            bytes.extend_from_slice(&marker.to_le_bytes());
            bytes.extend_from_slice(&[0x74, 0x06]); // jz +6 (skip "mov eax,0; ret")
            bytes.push(0xB8); // mov eax, 0
            bytes.extend_from_slice(&0u32.to_le_bytes());
            bytes.push(0xC3); // ret
            bytes.push(0xB8); // mov eax, 1
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.push(0xC3); // ret

            // Safety: as in `call_gate`.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
            }
            let esp = guest_stack();
            // Safety: as in `call_gate`.
            let result = unsafe { call32(page, esp) };
            assert_eq!(
                result, 1,
                "register loaded by opcode {load_opcode:#x} did not survive the gate call"
            );
        }
    }

    #[test]
    fn gate_return_leaves_edx_zero_not_the_internal_esp_transport_value() {
        let _cleanup = Cleanup::new();
        // The real bug this guards against: resume32_addr's stub used
        // to carry the resumed guest's own new ESP through EDX
        // (`mov esp, edx`), so any ordinary GateOutcome::Return left a
        // real, nonzero, guest-visible address sitting in EDX after
        // the call - exactly the register a real ULONGLONG-returning
        // stdcall function's caller reads as the high dword immediately
        // after the call, the ordinary calling convention for that
        // return type, not a rare corner. Loads EDX with a poison
        // marker first so a leaked ESP (itself never zero) cannot be
        // mistaken for this test having simply not overwritten EDX.
        let gate = Gate::new(0, Box::new(|_args: &[u32]| GateOutcome::Return(0)));
        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(gate.entry());
        }

        // mov edx, 0x5A5A5A5A ; call [iat_slot] ; mov eax, edx ; ret
        let mut bytes = vec![0xBA]; // mov edx, imm32
        bytes.extend_from_slice(&0x5A5A_5A5Au32.to_le_bytes());
        bytes.push(0xFF); // call dword ptr [iat_slot]
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.extend_from_slice(&[0x89, 0xD0]); // mov eax, edx
        bytes.push(0xC3);

        // Safety: as in `call_gate`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as in `call_gate`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(
            result, 0,
            "an ordinary GateOutcome::Return must leave EDX zeroed, not the \
             internal ESP-transport value that used to leak through it"
        );
    }

    #[test]
    fn gate_return_wide_delivers_a_genuine_64_bit_result_in_edx_eax() {
        let _cleanup = Cleanup::new();
        // What GateOutcome::ReturnWide exists for: a real
        // ULONGLONG-returning stdcall function (e.g. VerSetConditionMask)
        // needs its own real high dword in EDX, not a zeroed or
        // ESP-garbage value, immediately after the call - the ordinary
        // real calling convention for that return type.
        let gate = Gate::new(
            0,
            Box::new(|_args: &[u32]| GateOutcome::ReturnWide {
                eax: 0x1111_1111,
                edx: 0x2222_2222,
            }),
        );
        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(gate.entry());
        }

        // call [iat_slot] ; cmp edx, 0x22222222 ; jz ok ; mov eax, 0 ;
        // ret ; ok: ret (eax already 0x11111111 from the call itself)
        let mut bytes = vec![0xFF]; // call dword ptr [iat_slot]
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.extend_from_slice(&[0x81, 0xFA]); // cmp edx, imm32
        bytes.extend_from_slice(&0x2222_2222u32.to_le_bytes());
        bytes.extend_from_slice(&[0x74, 0x06]); // jz +6
        bytes.push(0xB8); // mov eax, 0
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0xC3);
        bytes.push(0xC3); // ok: ret

        // Safety: as in `call_gate`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as in `call_gate`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(
            result, 0x1111_1111,
            "EAX must hold ReturnWide's own eax, and EDX must have held \
             its own real edx for the guest's own cmp to have passed"
        );
    }

    #[test]
    fn gate_handler_runs_on_the_host_thread_and_can_touch_rust_state() {
        let _cleanup = Cleanup::new();
        // The handler is ordinary Rust running on the real host thread
        // (via the borrowed host stack in tequila_gate_glue), not some
        // sandboxed callback - closing over and mutating real state
        // works exactly as it would from any other call site.
        let calls = Arc::new(AtomicU32::new(0));
        let calls_clone = calls.clone();
        let gate = Gate::new(1, Box::new(move |args: &[u32]| {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            GateOutcome::Return(args[0] + 1)
        }));

        for expected_calls in 1..=3 {
            let result = call_gate(&gate, &[41], 0);
            assert_eq!(result, 42);
            assert_eq!(calls.load(Ordering::SeqCst), expected_calls);
        }
    }

    #[test]
    fn gate_exit_abandons_the_guest_and_returns_directly() {
        let _cleanup = Cleanup::new();
        let gate = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Exit(args[0])));
        // `call_gate` always builds `add eax, bonus; ret` after the
        // call: a real Exit must skip that entirely (and the guest's
        // `ret` that would otherwise follow it) rather than merely
        // return a value the guest never asked for - a huge bonus here
        // would show up in the result if Exit silently resumed anyway.
        let result = call_gate(&gate, &[99], 123_456);
        assert_eq!(result, 99, "Exit must abandon the guest, not resume it");
    }

    #[test]
    fn gate_exit_after_an_earlier_ordinary_gate_call_still_abandons_the_guest() {
        let _cleanup = Cleanup::new();
        // An Exit reached only after a *different*, already-resumed
        // gate call earlier in the same run - proving Exit's unwind
        // isn't somehow only correct for the very first gate a run
        // makes.
        let doubling = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0] * 2)));
        let exiting = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Exit(args[0])));

        let page = test_guest_page();
        let slot_a = page + 3072;
        let slot_b = page + 3080;
        // Safety: both slots are inside the fresh page `page` points at.
        unsafe {
            (slot_a as *mut u32).write(doubling.entry());
            (slot_b as *mut u32).write(exiting.entry());
        }

        // push 5; call [slot_a] (-> 10, resumes normally); push 7;
        // call [slot_b] (-> Exit(7), must never resume); add eax, 1000;
        // ret - the add and ret must never execute.
        let mut bytes = vec![0x68];
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&slot_a.to_le_bytes());
        bytes.push(0x68); // push 7
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&slot_b.to_le_bytes());
        bytes.push(0x05); // add eax, 1000
        bytes.extend_from_slice(&1000u32.to_le_bytes());
        bytes.push(0xC3);

        // Safety: as in `call_gate`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as in `call_gate`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(result, 7, "the second gate's Exit must still abandon the guest");
    }

    #[test]
    fn current_frame_reports_the_real_guest_esp_and_return_address() {
        let _cleanup = Cleanup::new();
        let seen_esp = Arc::new(AtomicU32::new(0));
        let seen_ret = Arc::new(AtomicU32::new(0));
        let (seen_esp2, seen_ret2) = (Arc::clone(&seen_esp), Arc::clone(&seen_ret));
        let gate = Gate::new(
            1,
            Box::new(move |args: &[u32]| {
                let (esp, ret) = current_frame();
                seen_esp2.store(esp, Ordering::SeqCst);
                seen_ret2.store(ret, Ordering::SeqCst);
                GateOutcome::Return(args[0])
            }),
        );

        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh `page`.
        unsafe { (iat_slot as *mut u32).write(gate.entry()) };
        // push 42 (5 bytes); call dword ptr [iat_slot] (6 bytes); ret -
        // the real return address the `call` itself pushes is right
        // after it, `page + 11`.
        let mut bytes = vec![0x68];
        bytes.extend_from_slice(&42u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.push(0xC3);
        assert_eq!(bytes.len(), 12, "the expected return address below assumes this exact length");
        // Safety: `page` is a fresh mapping at least `bytes.len()` long.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as above.
        let result = unsafe { call32(page, esp) };
        assert_eq!(result, 42, "sanity: the call itself must still behave normally");

        // `esp` already falls by 4 before this code's first instruction
        // even runs: `call32` itself pushes its own exit-trampoline
        // return address onto the guest stack first. Then 4 more for
        // `push 42`, then 4 more for `call`'s own return-address push,
        // before the gate ever sees it.
        assert_eq!(seen_esp.load(Ordering::SeqCst), esp - 12);
        assert_eq!(seen_ret.load(Ordering::SeqCst), page + 11);
    }

    #[test]
    fn gate_jump_redirects_execution_to_an_arbitrary_address_with_a_given_eax() {
        let _cleanup = Cleanup::new();
        // `verify` proves both halves of Jump actually took effect: it
        // only ever runs if execution really landed at `dest` (not
        // wherever an ordinary `Return` would have gone - back to this
        // run's own caller, which has no `call [verify_slot]` in it at
        // all), and its own argument is `dest`'s own `push eax`, proving
        // `eax` really carried Jump's own value across the redirect, not
        // some leftover register value.
        let verify = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Exit(args[0])));

        let dest_page = test_guest_page();
        let verify_slot = dest_page + 3072;
        // Safety: `verify_slot` is inside the fresh `dest_page`.
        unsafe { (verify_slot as *mut u32).write(verify.entry()) };
        // push eax; call dword ptr [verify_slot]
        let mut dest_bytes = vec![0x50, 0xFF, 0x15];
        dest_bytes.extend_from_slice(&verify_slot.to_le_bytes());
        // Safety: `dest_page` is a fresh mapping at least 3072 bytes
        // long (`verify_slot` lives well past this code).
        unsafe {
            std::ptr::copy_nonoverlapping(dest_bytes.as_ptr(), dest_page as *mut u8, dest_bytes.len());
        }
        let dest_esp = guest_stack();

        const JUMP_EAX: u32 = 0xCAFE_F00D;
        let trigger = Gate::new(
            0,
            Box::new(move |_args: &[u32]| GateOutcome::Jump {
                eip: dest_page,
                esp: dest_esp,
                eax: JUMP_EAX,
            }),
        );

        let page = test_guest_page();
        let trigger_slot = page + 3072;
        // Safety: `trigger_slot` is inside the fresh `page`.
        unsafe { (trigger_slot as *mut u32).write(trigger.entry()) };
        // call dword ptr [trigger_slot] - nothing after it ever runs:
        // Jump never returns here.
        let mut bytes = vec![0xFF, 0x15];
        bytes.extend_from_slice(&trigger_slot.to_le_bytes());
        // Safety: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: every address above is a fresh, valid mapping; every
        // piece of guest code reaches either a real `call` through a
        // bound gate or a near `ret`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(
            result, JUMP_EAX,
            "Jump must redirect to dest with eax in place, not resume the caller"
        );
    }

    #[test]
    fn a_continuation_observes_the_real_eax_a_guest_ret_left_there() {
        let _cleanup = Cleanup::new();
        const DISPOSITION: u32 = 0xABCD_1234;
        let continuation = Continuation::new(GateOutcome::Exit);

        let page = test_guest_page();
        // push continuation.entry() (a fake "return address"); mov eax,
        // DISPOSITION; ret - exactly the shape a real EXCEPTION_
        // DISPOSITION handler's own plain `ret` has, driven here by
        // ordinary straight-line code rather than a real call, since
        // this test's only job is the continuation's own landing, not
        // the whole call chain around it.
        let mut bytes = vec![0x68];
        bytes.extend_from_slice(&continuation.entry().to_le_bytes());
        bytes.push(0xB8);
        bytes.extend_from_slice(&DISPOSITION.to_le_bytes());
        bytes.push(0xC3);
        // Safety: `page` is a fresh mapping at least `bytes.len()` long.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as above.
        let result = unsafe { call32(page, esp) };
        assert_eq!(
            result, DISPOSITION,
            "the continuation must see the real EAX the guest's own ret left, \
             not whatever an ordinary gate's own EAX-as-scratch landing pad would"
        );
    }

    #[test]
    fn a_jump_whose_return_address_is_a_continuation_completes_a_full_nested_call_round_trip() {
        let _cleanup = Cleanup::new();
        // The exact shape `tequila-loader32`'s own two-pass SEH unwind
        // walk needs: call one 32-bit function (mimicking a real
        // EXCEPTION_DISPOSITION handler) via Jump, with its "return
        // address" pointing at a Continuation that observes what it
        // returned and decides what runs next - here, simply finishing
        // with a value derived from it, proving the real return value
        // crossed the whole redirect-call-return chain intact.
        const HANDLER_RETURN: u32 = 0x1122_3344;
        let continuation = Continuation::new(|disposition| GateOutcome::Exit(disposition + 1));

        let handler_page = test_guest_page();
        // mov eax, HANDLER_RETURN; ret - a handler that takes no
        // arguments and just returns a known value, the minimal real
        // shape of the cdecl `EXCEPTION_DISPOSITION handler(...)`
        // contract this mechanism exists to serve.
        let mut handler_bytes = vec![0xB8];
        handler_bytes.extend_from_slice(&HANDLER_RETURN.to_le_bytes());
        handler_bytes.push(0xC3);
        // Safety: `handler_page` is a fresh mapping at least 5 bytes long.
        unsafe {
            std::ptr::copy_nonoverlapping(handler_bytes.as_ptr(), handler_page as *mut u8, handler_bytes.len());
        }

        // The handler's own call frame, built by hand exactly as a real
        // `call` would leave it: `[call_esp]` holds its "return
        // address" (the continuation, not a real caller - nothing here
        // ever executes an actual `call` instruction to reach the
        // handler at all), matching `GateOutcome::Jump`'s own contract
        // that `esp` is whatever the handler should see as its `ESP` on
        // entry.
        let call_esp = guest_stack() - 4096; // a whole fresh page of headroom.
        // Safety: `call_esp` is inside the fresh mapping `guest_stack()`
        // just returned (its low end, 4096 bytes below the top it
        // reports).
        unsafe { (call_esp as *mut u32).write(continuation.entry()) };

        let trigger = Gate::new(
            0,
            Box::new(move |_args: &[u32]| GateOutcome::Jump {
                eip: handler_page,
                esp: call_esp,
                eax: 0, // irrelevant: this starts a fresh call, not a resume.
            }),
        );

        let page = test_guest_page();
        let trigger_slot = page + 3072;
        // Safety: `trigger_slot` is inside the fresh `page`.
        unsafe { (trigger_slot as *mut u32).write(trigger.entry()) };
        let mut bytes = vec![0xFF, 0x15];
        bytes.extend_from_slice(&trigger_slot.to_le_bytes());
        // Safety: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: every mapping above is fresh and valid; every guest
        // code path reaches either a bound gate through a real `call`
        // or a near `ret`.
        let result = unsafe { call32(page, esp) };
        assert_eq!(
            result,
            HANDLER_RETURN + 1,
            "the continuation must see the handler's own real return value, \
             not a stale or default one"
        );
    }
}

mod tls32 {
    use super::guest_stack;
    use crate::gate::test_guest_page;
    use crate::trampoline::test_support::tracked_mmap32bit as mmap32bit;
    use crate::trampoline::test_support::Cleanup;
    use crate::trampoline::{PROT_EXEC, PROT_READ, PROT_WRITE};
    use crate::{call32, call32_with_fs32, fsgsbase_available, Gate, GateOutcome};

    fn guest_code(bytes: &[u8]) -> u32 {
        let base = mmap32bit(4096, PROT_READ | PROT_WRITE | PROT_EXEC);
        // Safety: `base` is a fresh mapping at least 4096 bytes long, and
        // `bytes` is at most that.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), base as *mut u8, bytes.len());
        }
        base as u32
    }

    /// `true` (and the test proceeds) if [`fsgsbase_available`] says
    /// this host can run [`call32_with_fs32`] at all; `false` (and the
    /// caller should return early) if not — skipped, not failed,
    /// exactly like a test gated on hardware this crate does not
    /// control, since calling it anyway would be an illegal
    /// instruction fault, not a meaningful failure of anything this
    /// crate did wrong.
    fn require_fsgsbase() -> bool {
        if fsgsbase_available() {
            true
        } else {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            false
        }
    }

    #[test]
    fn guest_can_read_its_own_fs_relative_memory() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        // Safety: a fresh mapping, at least 4 bytes.
        unsafe {
            std::ptr::write(teb as usize as *mut u32, 0x1357_9BDFu32);
        }

        // mov eax, fs:[0] ; ret
        let code = guest_code(&[0x64, 0xA1, 0x00, 0x00, 0x00, 0x00, 0xC3]);
        let esp = guest_stack();

        // Safety: `code` reaches a near `ret` without touching anything
        // but `eax`; `esp` is a fresh, valid stack; `teb` is a fresh,
        // valid, mapped low address; `require_fsgsbase` confirmed above.
        let result = unsafe { call32_with_fs32(code, esp, teb) };
        assert_eq!(
            result, 0x1357_9BDF,
            "fs:[0] should read from fs_base, not from address 0"
        );
    }

    #[test]
    fn host_fs_base_is_restored_so_ordinary_rust_code_keeps_working_after() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        // The real bug this guards against, reproduced directly while
        // building this mechanism: if FS_BASE is not restored to the
        // host's own real value, the very next compiled function's own
        // stack-protector canary check (fs:0x28 on this platform) reads
        // through a dangling pointer and crashes - not a hypothetical,
        // an actual page fault inside an ordinary helper function
        // called right after loading a guest FS value with nothing in
        // between to restore it first.
        for i in 0..5u32 {
            let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
            let mut bytes = vec![0xB8];
            bytes.extend_from_slice(&i.to_le_bytes());
            bytes.push(0xC3); // mov eax, i ; ret
            let code = guest_code(&bytes);
            let esp = guest_stack();

            // Safety: as above.
            let result = unsafe { call32_with_fs32(code, esp, teb) };
            assert_eq!(result, i);

            let text = format!("iteration {i}: {:?}", vec![1, 2, 3]);
            assert!(
                text.contains("iteration"),
                "FS_BASE was not restored after call32_with_fs32"
            );
            let local = std::cell::Cell::new(i);
            assert_eq!(
                local.get(), i,
                "ordinary heap/local state broke after call32_with_fs32"
            );
        }
    }

    #[test]
    fn fs_survives_a_round_trip_through_a_gate_call() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        // Safety: a fresh mapping, at least 4 bytes.
        unsafe {
            std::ptr::write(teb as usize as *mut u32, 0x1357_9BDFu32);
        }
        let gate = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Return(args[0] + 1)));

        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(gate.entry());
        }

        // mov eax, fs:[0] ; push eax ; call [iat_slot] ; mov eax, fs:[0] ; ret
        //
        // Proves FS is not just set for the *outer* call: it must
        // still be correctly in place after a nested gate call returns
        // control to 32-bit code, not just before the first one.
        let mut bytes = vec![0x64, 0xA1, 0x00, 0x00, 0x00, 0x00]; // mov eax, fs:[0]
        bytes.push(0x50); // push eax
        bytes.push(0xFF); // call dword ptr [iat_slot]
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.extend_from_slice(&[0x64, 0xA1, 0x00, 0x00, 0x00, 0x00]); // mov eax, fs:[0]
        bytes.push(0xC3);

        // Safety: `page` is a fresh mapping at least 4096 bytes long,
        // and `bytes` plus the IAT slot fit well within it.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as above; `teb` is a fresh, valid, mapped low address.
        let result = unsafe { call32_with_fs32(page, esp, teb) };
        assert_eq!(
            result, 0x1357_9BDF,
            "fs:[0] should still read correctly after a gate call returns"
        );
    }

    #[test]
    fn host_fs_base_is_restored_after_a_gate_outcome_exit() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        // The Exit path (gate.rs's abandon-and-jump mechanism) lands
        // straight at tequila_call32_with_fs's own label `2:`, skipping
        // every instruction an ordinary near-`ret` return would have
        // run first - this is the regression test proving that path
        // alone still restores FS_BASE, not just the ordinary-return
        // path the tests above exercise.
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        let gate = Gate::new(1, Box::new(|args: &[u32]| GateOutcome::Exit(args[0])));

        let page = test_guest_page();
        let iat_slot = page + 3072;
        // Safety: `iat_slot` is inside the fresh page `page` points at.
        unsafe {
            (iat_slot as *mut u32).write(gate.entry());
        }

        // push 9 ; call [iat_slot] ; add eax, 1000 (never reached) ; ret
        let mut bytes = vec![0x68];
        bytes.extend_from_slice(&9u32.to_le_bytes());
        bytes.push(0xFF);
        bytes.push(0x15);
        bytes.extend_from_slice(&iat_slot.to_le_bytes());
        bytes.push(0x05);
        bytes.extend_from_slice(&1000u32.to_le_bytes());
        bytes.push(0xC3);

        // Safety: as in `fs_survives_a_round_trip_through_a_gate_call`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len());
        }
        let esp = guest_stack();
        // Safety: as above.
        let result = unsafe { call32_with_fs32(page, esp, teb) };
        assert_eq!(result, 9, "GateOutcome::Exit must still abandon the guest");

        // Same regression check as the ordinary-return test above, run
        // again specifically after an Exit-path call.
        let text = format!("after exit: {:?}", vec![1, 2, 3]);
        assert!(
            text.contains("after exit"),
            "FS_BASE was not restored after a GateOutcome::Exit through call32_with_fs32"
        );

        // A plain call32 (no FS involved) right after, to prove this
        // crate's other, older mechanism is unaffected too.
        let code = guest_code(&[0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3]); // mov eax, 42 ; ret
        let esp2 = guest_stack();
        // Safety: as in the top-level `returns_a_constant_from_real_32_bit_code` test.
        let plain_result = unsafe { call32(code, esp2) };
        assert_eq!(plain_result, 42);
    }
}

mod fault32 {
    use super::{guest_code, guest_stack};
    use crate::fault32::{
        call32_catching_faults, call32_with_fs32_catching_faults,
        resume32_with_fs32_catching_faults, FaultKind32, GuestContext32,
    };
    use crate::trampoline::test_support::tracked_mmap32bit as mmap32bit;
    use crate::trampoline::test_support::Cleanup;
    use crate::trampoline::{PROT_READ, PROT_WRITE};
    use crate::fsgsbase_available;

    #[test]
    fn a_null_pointer_write_comes_back_as_an_access_violation_not_a_crash() {
        let _cleanup = Cleanup::new();
        // mov dword ptr [0], 0xDEADBEEF ; ret
        let mut bytes = vec![0xC7, 0x05];
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0xDEADBEEFu32.to_le_bytes());
        bytes.push(0xC3);
        let code = guest_code(&bytes);
        let esp = guest_stack();
        // Safety: `code` is a fresh, valid 32-bit instruction sequence
        // (it does fault, by design, but that is exactly what this
        // function promises to survive); `esp` a fresh guest stack.
        let result = unsafe { call32_catching_faults(code, esp) };
        let fault = result.expect_err("a null-pointer write should fault, not succeed");
        assert_eq!(fault.kind, FaultKind32::AccessViolation);
        assert_eq!(fault.address, 0);
        assert_eq!(
            fault.eip, code,
            "EIP should point at the faulting instruction itself, not somewhere else"
        );
    }

    #[test]
    fn an_int3_breakpoint_comes_back_as_a_breakpoint_not_a_crash() {
        let _cleanup = Cleanup::new();
        // int3 ; ret
        let code = guest_code(&[0xCC, 0xC3]);
        let esp = guest_stack();
        // Safety: as `a_null_pointer_write_comes_back_as_an_access_
        // violation_not_a_crash` above - `int3` is also a deliberate,
        // survivable fault, not a soundness problem.
        let result = unsafe { call32_catching_faults(code, esp) };
        let fault = result.expect_err("int3 should fault, not succeed");
        assert_eq!(fault.kind, FaultKind32::Breakpoint);
        assert_eq!(
            fault.eip,
            code + 1,
            "SIGTRAP from int3 is trap-style, not fault-style: EIP should \
             already point *past* the one-byte 0xCC, the same convention \
             real Windows's own STATUS_BREAKPOINT ExceptionAddress uses"
        );
    }

    #[test]
    fn a_single_step_trap_comes_back_as_a_single_step_not_a_crash() {
        let _cleanup = Cleanup::new();
        // pushfd ; or dword ptr [esp], 0x100 ; popfd ; nop ; ret
        // Sets the trap flag (bit 8) via the stack rather than any
        // single instruction that writes EFLAGS directly, so the trap
        // it causes starts one instruction later - the `nop` - exactly
        // the real hardware semantics `TRAP_TRACE` reports.
        let code = guest_code(&[
            0x9C, 0x81, 0x0C, 0x24, 0x00, 0x01, 0x00, 0x00, 0x9D, 0x90, 0xC3,
        ]);
        let esp = guest_stack();
        // Safety: as above - a deliberate, survivable single-step trap.
        let result = unsafe { call32_catching_faults(code, esp) };
        let fault = result.expect_err("a single-step trap should fault, not succeed");
        assert_eq!(fault.kind, FaultKind32::SingleStep);
        // The CPU does *not* clear the trap flag on delivery (unlike
        // the IF/RF handling some other exceptions get) - confirmed
        // directly, the hard way: a first version of this module
        // cleared it only in this test's own assertion, not in
        // `tequila_fault32_dispatch` itself, and the very next
        // instruction after redirecting to `exit32` - unrelated
        // 64-bit host cleanup code, not the guest - trapped again
        // too, with nothing installed to catch *that*, a real,
        // reproduced crash several traps later inside `tequila_
        // call32`'s own cleanup. `fault.eflags` reports the real,
        // still-set value from the moment of the trap; it is
        // `tequila_fault32_dispatch`'s own job to clear the *live*
        // flag before resuming anything else, not this field's.
        assert_ne!(
            fault.eflags & 0x100,
            0,
            "the captured EFLAGS should show the trap flag as it really was, unmodified"
        );
    }

    #[test]
    fn ordinary_code_still_returns_normally_through_the_same_entry_point() {
        let _cleanup = Cleanup::new();
        // mov eax, 0x42 ; ret
        let code = guest_code(&[0xB8, 0x42, 0x00, 0x00, 0x00, 0xC3]);
        let esp = guest_stack();
        // Safety: as in the top-level `returns_a_constant_from_real_32_bit_code` test.
        let result = unsafe { call32_catching_faults(code, esp) };
        assert_eq!(result, Ok(0x42));
    }

    #[test]
    fn the_guest_stack_still_works_normally_after_a_caught_fault() {
        let _cleanup = Cleanup::new();
        let mut bytes = vec![0xC7, 0x05];
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0xC3);
        let faulting_code = guest_code(&bytes);
        let esp1 = guest_stack();
        // Safety: as above.
        let first = unsafe { call32_catching_faults(faulting_code, esp1) };
        assert!(first.is_err());

        let ok_code = guest_code(&[0xB8, 0x07, 0x00, 0x00, 0x00, 0xC3]); // mov eax, 7 ; ret
        let esp2 = guest_stack();
        // Safety: as above.
        let second = unsafe { call32_catching_faults(ok_code, esp2) };
        assert_eq!(
            second,
            Ok(7),
            "a caught fault must not leave call32 itself unusable afterward"
        );
    }

    /// `true` (test proceeds) or `false` (caller should return early) —
    /// as `tls32`'s own `require_fsgsbase`, see its doc for why this is
    /// a skip, not a failure.
    fn require_fsgsbase() -> bool {
        if fsgsbase_available() {
            true
        } else {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            false
        }
    }

    #[test]
    fn a_fault_during_an_fs_excursion_is_also_caught_not_fatal() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        // mov dword ptr [0], 0xDEADBEEF ; ret - a fault while FS points
        // at `teb`, not at address 0 (so this is genuinely exercising
        // the FS-excursion path, not accidentally hitting the same
        // null-pointer case the plain call32 test already covers).
        let mut bytes = vec![0xC7, 0x05];
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0xDEADBEEFu32.to_le_bytes());
        bytes.push(0xC3);
        let code = guest_code(&bytes);
        let esp = guest_stack();
        // Safety: `code`/`esp` as the plain call32_catching_faults
        // test; `teb` a fresh, valid, mapped low address;
        // `require_fsgsbase` confirmed above.
        let result = unsafe { call32_with_fs32_catching_faults(code, esp, teb) };
        let fault = result.expect_err("a null-pointer write should fault, not succeed");
        assert_eq!(fault.kind, FaultKind32::AccessViolation);
        assert_eq!(fault.address, 0);
    }

    #[test]
    fn ordinary_rust_code_keeps_working_after_a_fault_caught_during_an_fs_excursion() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        let mut bytes = vec![0xC7, 0x05];
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0xC3);
        let code = guest_code(&bytes);
        let esp = guest_stack();
        // Safety: as above.
        let result = unsafe { call32_with_fs32_catching_faults(code, esp, teb) };
        assert!(result.is_err());

        // The real regression this guards against: if the entry
        // trampoline's own FS fixup were missing or wrong, the fault
        // handler's own compiled Rust — or this check, right after —
        // would be reading through a dangling FS_BASE, the same bug
        // `tls32`'s own tests guard against for the synchronous case.
        let text = format!("after a caught FS-excursion fault: {:?}", vec![1, 2, 3]);
        assert!(text.contains("after a caught"));

        let ok_code = guest_code(&[0xB8, 0x09, 0x00, 0x00, 0x00, 0xC3]); // mov eax, 9 ; ret
        let esp2 = guest_stack();
        let teb2 = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        // Safety: as above.
        let second = unsafe { call32_with_fs32_catching_faults(ok_code, esp2, teb2) };
        assert_eq!(second, Ok(9));
    }

    #[test]
    fn resuming_with_a_context_restores_every_register_not_just_eip_and_esp() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;

        // jnc skip; add eax, 0x100; skip: add eax,ebx; add eax,ecx;
        // add eax,edx; add eax,esi; add eax,edi; add eax,ebp; ret -
        // the *first* instruction checks CF (from the resumed EFLAGS,
        // untouched by anything before it), everything after sums
        // every other GPR into EAX, so the one EAX this gets back
        // pins down all eight fields at once: any one wrong and the
        // total is wrong too.
        let code = guest_code(&[
            0x73, 0x05, // jnc +5
            0x05, 0x00, 0x01, 0x00, 0x00, // add eax, 0x100
            0x03, 0xC3, // add eax, ebx
            0x03, 0xC1, // add eax, ecx
            0x03, 0xC2, // add eax, edx
            0x03, 0xC6, // add eax, esi
            0x03, 0xC7, // add eax, edi
            0x03, 0xC5, // add eax, ebp
            0xC3, // ret
        ]);

        // `context.esp` itself holds the return address (exactly what
        // a fresh call's own `esp32 - 4` convention leaves there too,
        // except this test plants it by hand, since a genuine resume
        // trusts whatever the guest's own stack already has) - the 16
        // bytes below it are the far-return frame's own real
        // requirement, and real headroom below *that* keeps this well
        // clear of `guest_stack()`'s lowest mapped byte.
        let esp = guest_stack() - 64;
        // Safety: `esp` is inside a fresh, valid, mapped guest stack
        // page; this is this test's own plant of the return address a
        // real entry would have left there automatically.
        unsafe { (esp as *mut u32).write(crate::trampoline::exit32_addr()) };

        let context = GuestContext32 {
            eax: 1,
            ebx: 2,
            ecx: 4,
            edx: 8,
            esi: 16,
            edi: 32,
            ebp: 64,
            eip: code,
            esp,
            eflags: 0x1, // CF set
        };
        // Safety: `context.eip` holds exactly the instruction sequence
        // above; `context.esp` has the real return address just
        // planted, with 16 real mapped bytes below it (well inside
        // the same page); `teb`/`require_fsgsbase` as above.
        let result = unsafe { resume32_with_fs32_catching_faults(&context, teb) };
        assert_eq!(
            result,
            Ok(1 + 0x100 + 2 + 4 + 8 + 16 + 32 + 64),
            "every field of GuestContext32 should reach the guest exactly, EFLAGS included"
        );
    }

    #[test]
    fn resuming_without_the_carry_flag_skips_the_bonus_the_other_test_relies_on() {
        if !require_fsgsbase() {
            return;
        }
        let _cleanup = Cleanup::new();
        let teb = mmap32bit(4096, PROT_READ | PROT_WRITE) as u32;
        let code = guest_code(&[
            0x73, 0x05, // jnc +5
            0x05, 0x00, 0x01, 0x00, 0x00, // add eax, 0x100
            0x03, 0xC3, // add eax, ebx
            0x03, 0xC1, // add eax, ecx
            0x03, 0xC2, // add eax, edx
            0x03, 0xC6, // add eax, esi
            0x03, 0xC7, // add eax, edi
            0x03, 0xC5, // add eax, ebp
            0xC3, // ret
        ]);
        let esp = guest_stack() - 64;
        // Safety: as above.
        unsafe { (esp as *mut u32).write(crate::trampoline::exit32_addr()) };
        let context = GuestContext32 {
            eax: 1,
            ebx: 2,
            ecx: 4,
            edx: 8,
            esi: 16,
            edi: 32,
            ebp: 64,
            eip: code,
            esp,
            eflags: 0, // CF clear this time
        };
        // Safety: as the test above, with CF clear instead of set -
        // the real, independent half of that test's own proof that
        // EFLAGS genuinely reaches the guest, not just a hardcoded 1.
        let result = unsafe { resume32_with_fs32_catching_faults(&context, teb) };
        assert_eq!(result, Ok(1 + 2 + 4 + 8 + 16 + 32 + 64));
    }

    #[test]
    fn a_catching_call_gives_this_thread_its_own_alternate_signal_stack() {
        let _cleanup = Cleanup::new();
        // Any one of the `*_catching_faults` entry points installs it;
        // an ordinary, fault-free call is enough to prove it, with no
        // need to actually catch anything here.
        let code = guest_code(&[0xB8, 0x42, 0x00, 0x00, 0x00, 0xC3]);
        let esp = guest_stack();
        // Safety: as `ordinary_code_still_returns_normally_through_the_
        // same_entry_point` above.
        let result = unsafe { call32_catching_faults(code, esp) };
        assert_eq!(result, Ok(0x42));

        // Safety: a plain query (`ss_sp`/`ss_flags`/`ss_size` out,
        // nothing in - the `NULL` first argument means "don't change
        // anything").
        let mut current: libc::stack_t = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::sigaltstack(std::ptr::null(), &mut current) };
        assert_eq!(rc, 0, "sigaltstack query itself should never fail");
        assert_eq!(
            current.ss_flags & libc::SS_DISABLE,
            0,
            "this thread should have a real alternate stack configured, not none"
        );
        // Rust's own runtime already configures a small (8 KiB)
        // alternate stack of its own, on every thread, for its own
        // stack-overflow detection - not SS_DISABLE either, so
        // checking the exact size this module's own `ensure_alt_
        // stack` requests is what actually distinguishes "this
        // module's own stack took effect" from "Rust's default was
        // already there regardless," found by checking what a fresh
        // thread reports *before* this module ever runs.
        assert_eq!(
            current.ss_size,
            crate::fault32::ALT_STACK_BYTES,
            "the configured stack should be this module's own, not Rust's unrelated default"
        );
    }
}

/// Real concurrent [`call32`] from more than one host OS thread at
/// once — the regression test for [`trampoline::singleton_stub`]'s own
/// move from one process-wide trampoline page to one per host thread,
/// the exact race this crate's own module doc used to warn was still
/// open ("two threads calling `call32` at once would race on it").
/// Each thread runs its own tight loop of real 32-bit calls, each
/// returning a different constant baked into that thread's own code —
/// a cross-thread corruption of the shared exit trampoline's resume
/// slot would show up here as one thread's call resuming into another
/// thread's own re-entry code, almost certainly returning the wrong
/// value (or crashing) rather than silently agreeing by chance, given
/// how many distinct, per-thread constants and iterations this runs.
mod concurrency {
    use super::{guest_code, guest_stack};
    use crate::call32;
    use crate::fault32::{call32_with_fs32_catching_faults, FaultKind32};
    use crate::trampoline::test_support::Cleanup;

    #[test]
    fn call32_from_several_real_concurrent_threads_never_corrupts_another_threads_resume() {
        let _cleanup = Cleanup::new();
        const THREADS: u32 = 8;
        const ITERATIONS: u32 = 200;

        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                std::thread::spawn(move || {
                    let _cleanup = Cleanup::new();
                    // Each thread's own constant is distinct and has
                    // that thread's own index baked into every byte,
                    // so a wrong result can never be mistaken for a
                    // different thread's own correct one by accident.
                    let constant = 0x1000_0000u32.wrapping_mul(t + 1).wrapping_add(t);
                    let mut bytes = vec![0xB8];
                    bytes.extend_from_slice(&constant.to_le_bytes());
                    bytes.push(0xC3); // mov eax, constant ; ret
                    let code = guest_code(&bytes);

                    for _ in 0..ITERATIONS {
                        let esp = guest_stack();
                        // Safety: `code` reaches a near `ret` without
                        // touching anything but `eax`; `esp` is a
                        // fresh, valid low stack with the 20 bytes
                        // below it also mapped.
                        let result = unsafe { call32(code, esp) };
                        assert_eq!(
                            result, constant,
                            "thread {t} got back a different thread's own resume value"
                        );
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("a worker thread panicked");
        }
    }

    /// Real concurrent [`crate::call32_with_fs32`] — each thread with
    /// its *own* TEB, its own LDT entry ([`crate::tls32::this_threads_
    /// ldt_entry`]'s own doc), and its own [`crate::fault32::
    /// FsExcursionState`] (carried through `R13`, per `asm.rs`'s own
    /// module doc) — the regression test for the LDT/fault-bookkeeping
    /// half of real concurrency, exactly as the test above is for the
    /// trampoline half. Every thread repeatedly: reads its own TEB's
    /// own marker back through `FS` (proving no two threads' `FS`
    /// bases ever cross), then deliberately faults through that same
    /// `FS` (proving the fault path itself resolves the *faulting*
    /// thread's own `FS_BASE` to restore, not some other thread's) —
    /// a cross-thread mixup in either the LDT entry or the `R13`-
    /// carried excursion state would show up here as one thread
    /// reading another's marker, a wrong `FaultFrame32::address`, or a
    /// crash, not a quiet, coincidental pass.
    #[test]
    fn call32_with_fs32_from_several_real_concurrent_threads_keeps_each_threads_own_fs_base() {
        if !crate::fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        let _cleanup = Cleanup::new();
        const THREADS: u32 = 8;
        const ITERATIONS: u32 = 50;

        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                std::thread::spawn(move || {
                    let _cleanup = Cleanup::new();
                    // This thread's own TEB: fs:[0] holds a marker
                    // unique to this thread, fs:[4] the fixed address
                    // every thread's own deliberate fault below writes
                    // through (also unique, so a wrong `address` in
                    // the returned fault can never be mistaken for a
                    // different thread's own).
                    let teb = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE) as u32;
                    let marker = 0x5000_0000u32.wrapping_add(t);
                    let fault_addr = 0x6000_0000u32.wrapping_add(t * 4096);
                    unsafe {
                        std::ptr::write(teb as usize as *mut u32, marker);
                        std::ptr::write((teb + 4) as usize as *mut u32, fault_addr);
                    }

                    // mov eax, fs:[0] ; ret
                    let read_marker = guest_code(&[0x64, 0xA1, 0x00, 0x00, 0x00, 0x00, 0xC3]);
                    // mov eax, fs:[4] ; mov dword ptr [eax], 0 ; ret
                    let fault_through_fs = guest_code(&[
                        0x64, 0xA1, 0x04, 0x00, 0x00, 0x00, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00,
                        0xC3,
                    ]);

                    for _ in 0..ITERATIONS {
                        let esp = guest_stack();
                        // Safety: `read_marker` reaches a near `ret`
                        // touching only `eax`/`fs:[0]`; `teb` is a
                        // fresh, valid, mapped low address; `esp` a
                        // fresh guest stack; `fsgsbase_available`
                        // confirmed above.
                        let result =
                            unsafe { call32_with_fs32_catching_faults(read_marker, esp, teb) };
                        assert_eq!(
                            result,
                            Ok(marker),
                            "thread {t} read back a different thread's own FS-relative marker"
                        );

                        let esp = guest_stack();
                        // Safety: as above; `fault_through_fs` does
                        // fault, by design, at `fault_addr`, which
                        // this function promises to survive.
                        let result = unsafe {
                            call32_with_fs32_catching_faults(fault_through_fs, esp, teb)
                        };
                        let fault =
                            result.expect_err("a null-ish write through fs:[4] should fault");
                        assert_eq!(fault.kind, FaultKind32::AccessViolation);
                        assert_eq!(
                            fault.address, fault_addr,
                            "thread {t}'s own fault resolved a different thread's own FS_BASE"
                        );
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("a worker thread panicked");
        }
    }
}

/// A real, previously-undiscovered System V ABI violation, found with
/// this exact test while restructuring `tequila_call32_with_fs` for
/// per-thread excursion state: `R14` is callee-saved, but an earlier
/// version of that function used it as scratch (the `DS`/`ES` flat
/// selector just before the far return, the guest's own `EAX` just
/// after it) with no save/restore at all. Nothing in this crate's own
/// test suite ever put a live value there across that call site, and
/// in a debug build the compiler happens not to either, so it went
/// unnoticed — the same bug class (and the same reason it stayed
/// hidden) `tequila_resume32_with_context`'s own doc already tells for
/// `RBX` there, found this time by pinning a known marker in `R14`
/// directly with inline assembly, around a real call, rather than
/// hoping an ordinary Rust call site happens to expose it.
#[cfg(test)]
mod r14_survives_call32_with_fs {
    use super::guest_stack;

    #[test]
    fn r14_survives_call32_with_fs() {
        if !crate::fsgsbase_available() {
            return;
        }
        let base = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE | crate::PROT_EXEC);
        let code = base as u32;
        // mov eax, 0 ; ret
        unsafe {
            std::ptr::copy_nonoverlapping([0xB8u8, 0, 0, 0, 0, 0xC3].as_ptr(), code as *mut u8, 6);
        }
        let esp = guest_stack();
        // Installs the real LDT entry `0x0007` names, via the ordinary
        // public entry point, so the raw call below (which reuses that
        // same selector directly) loads a real, present descriptor
        // instead of faulting on one that was never installed at all.
        let teb = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE) as u32;
        unsafe { crate::call32_with_fs32(code, guest_stack(), teb) };

        let mut resume_slot: u64 = 0;
        let exit32 = crate::trampoline::exit32_addr();
        let state_ptr = crate::fault32::excursion_state_ptr();
        let marker: u64 = 0xDEAD_BEEF_CAFE_0001;
        let observed: u64;
        unsafe {
            std::arch::asm!(
                "mov r14, {marker}",
                "call {func}",
                marker = in(reg) marker,
                func = sym crate::asm::tequila_call32_with_fs,
                in("rdi") &mut resume_slot,
                in("esi") exit32,
                in("edx") code,
                in("ecx") esp,
                in("r8w") 0x0007u16,
                in("r9") state_ptr,
                lateout("eax") _,
                lateout("r14") observed,
                clobber_abi("C"),
            );
        }
        eprintln!("r14 before={marker:#x} after={observed:#x}");
        assert_eq!(
            observed, marker,
            "R14 was clobbered across tequila_call32_with_fs (SysV callee-saved violation)"
        );
    }
}

mod suspend32 {
    use crate::{call32_with_fs32_catching_faults, fsgsbase_available, register_current_thread};
    use std::os::unix::thread::JoinHandleExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    /// A real, preemptive suspend and resume (via
    /// [`crate::request_suspend`]/`SuspendToken::resume`) of a host
    /// thread that is doing nothing but ordinary Rust - no 32-bit
    /// excursion in flight at all - proving the basic semaphore-based
    /// mechanism itself, separate from the `FS`-fixup question the
    /// next test covers. The thread sends its own token out over a
    /// channel right after registering, so this test can hold both
    /// halves at once - `SuspendToken` must be `Send` for exactly this
    /// reason.
    #[test]
    fn suspends_and_resumes_an_ordinary_host_thread() {
        let counter = Arc::new(AtomicU32::new(0));
        let counter_for_thread = Arc::clone(&counter);
        let (token_tx, token_rx) = std::sync::mpsc::channel();

        let handle = std::thread::spawn(move || {
            let token = register_current_thread();
            token_tx.send(token).unwrap();
            loop {
                if counter_for_thread.load(Ordering::SeqCst) >= 1_000_000_000 {
                    break;
                }
                counter_for_thread.fetch_add(1, Ordering::SeqCst);
            }
        });
        let token = token_rx.recv().unwrap();
        // Real headroom for the spawned thread to actually be running
        // its loop, not still inside `register_current_thread`.
        std::thread::sleep(std::time::Duration::from_millis(20));

        let pthread = handle.as_pthread_t();
        crate::request_suspend(pthread);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let first = counter.load(Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = counter.load(Ordering::SeqCst);
        assert_eq!(first, second, "a suspended thread must not advance its own counter at all");

        token.resume();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let third = counter.load(Ordering::SeqCst);
        assert!(third > second, "resuming must let the thread continue - {second} then {third}");

        counter.store(1_000_000_000, Ordering::SeqCst);
        handle.join().unwrap();
    }

    /// The harder case: suspending a thread *mid-excursion*, with `FS`
    /// pointing at a guest TEB - the real hazard this module's own doc
    /// describes, proven by running a real 32-bit guest loop and
    /// suspending/resuming it from the outside, then letting it return
    /// normally once resumed enough times to clear the counter target.
    #[test]
    fn suspends_and_resumes_a_thread_mid_fs_excursion() {
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        let base = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE | crate::PROT_EXEC);
        let code = base as u32;
        // mov eax, [esp+4] (counter addr)
        // mov ecx, 0
        // loop: inc ecx ; mov [eax], ecx ; cmp ecx, 1_000_000_000 ; jl loop
        // mov eax, ecx ; ret 4
        let mut bytes: Vec<u8> = vec![
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0xB9, 0x00, 0x00, 0x00, 0x00, // mov ecx, 0
        ];
        let loop_start = bytes.len();
        bytes.extend_from_slice(&[
            0x41, // inc ecx
            0x89, 0x08, // mov [eax], ecx
            0x81, 0xF9, 0x00, 0xCA, 0x9A, 0x3B, // cmp ecx, 1_000_000_000
        ]);
        bytes.extend_from_slice(&[0x7C]); // jl rel8
        let jl_operand_index = bytes.len();
        bytes.push(0); // placeholder, patched below
        bytes[jl_operand_index] = (loop_start as i64 - (jl_operand_index as i64 + 1)) as u8;
        bytes.extend_from_slice(&[0x89, 0xC8]); // mov eax, ecx
        bytes.extend_from_slice(&[0xC2, 0x04, 0x00]); // ret 4
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code as *mut u8, bytes.len()) };

        let counter_page = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE);
        let counter_addr = counter_page as u32;
        let teb = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE) as u32;

        let esp = super::guest_stack();
        let call_esp = esp - 16;
        unsafe { (call_esp as usize as *mut u32).write(counter_addr) };

        let (token_tx, token_rx) = std::sync::mpsc::channel();

        let handle = std::thread::spawn(move || {
            let token = register_current_thread();
            token_tx.send(token).unwrap();
            unsafe { call32_with_fs32_catching_faults(code, call_esp, teb) }
        });
        let token = token_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));

        let pthread = handle.as_pthread_t();
        crate::request_suspend(pthread);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let read = || unsafe { (counter_addr as usize as *const u32).read() };
        let first = read();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = read();
        assert_eq!(
            first, second,
            "a suspended guest excursion must not advance its own counter at all"
        );

        token.resume();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let third = read();
        assert!(third > second, "resuming must let the guest continue - {second} then {third}");

        let result = handle.join().unwrap();
        assert_eq!(result, Ok(1_000_000_000), "the guest loop must run to its real completion");
    }
}

mod terminate32 {
    use crate::{
        call32_catching_faults, call32_with_fs32_catching_faults, fsgsbase_available,
        FaultKind32,
    };
    use std::os::unix::thread::JoinHandleExt;

    /// The mid-excursion case: a real 32-bit guest loop, running
    /// forever (nothing in the guest itself ever breaks out), really
    /// stopped by a *different* real host thread's own
    /// [`crate::request_terminate`] - proving the redirect-to-
    /// `exit32_addr` path this shares with `fault32.rs` actually
    /// abandons the excursion with a real [`FaultKind32::Terminated`]
    /// frame, not a hang and not a silent `Ok`.
    #[test]
    fn terminates_a_thread_mid_fs_excursion() {
        if !fsgsbase_available() {
            eprintln!("skipping: FSGSBASE unavailable on this CPU/kernel");
            return;
        }
        let base = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE | crate::PROT_EXEC);
        let code = base as u32;
        // mov eax, [esp+4] (counter addr)
        // mov ecx, 0
        // loop: inc ecx ; mov [eax], ecx ; jmp loop (no exit at all - only
        // a real termination request ever stops this).
        let mut bytes: Vec<u8> = vec![
            0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]
            0xB9, 0x00, 0x00, 0x00, 0x00, // mov ecx, 0
        ];
        let loop_start = bytes.len();
        bytes.extend_from_slice(&[
            0x41, // inc ecx
            0x89, 0x08, // mov [eax], ecx
        ]);
        bytes.extend_from_slice(&[0xEB]); // jmp rel8
        let jmp_operand_index = bytes.len();
        bytes.push(0); // placeholder, patched below
        bytes[jmp_operand_index] = (loop_start as i64 - (jmp_operand_index as i64 + 1)) as u8;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code as *mut u8, bytes.len()) };

        let counter_page = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE);
        let counter_addr = counter_page as u32;
        let teb = crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE) as u32;

        let esp = super::guest_stack();
        let call_esp = esp - 16;
        unsafe { (call_esp as usize as *mut u32).write(counter_addr) };

        let handle = std::thread::spawn(move || unsafe {
            call32_with_fs32_catching_faults(code, call_esp, teb)
        });
        // Real headroom for the spawned thread to actually be running
        // its guest loop, not still inside `call32_with_fs32_
        // catching_faults`'s own setup.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let read = || unsafe { (counter_addr as usize as *const u32).read() };
        let before = read();
        assert!(before > 0, "the guest loop must really be running before termination");

        let pthread = handle.as_pthread_t();
        crate::request_terminate(pthread);
        let result = handle.join().unwrap();
        match result {
            Err(frame) => assert_eq!(frame.kind, FaultKind32::Terminated),
            Ok(value) => panic!("a terminated excursion must never return Ok - got {value}"),
        }

        // And it really did stop: the counter is not still climbing on
        // some other thread this test forgot to account for.
        let after_join = read();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(
            after_join,
            read(),
            "once terminated, the guest loop must never advance its counter again"
        );
    }

    /// The not-mid-excursion case: a thread with nothing running at
    /// all when [`crate::request_terminate`] reaches it - no excursion
    /// to redirect, only the persistent mark this module's own doc
    /// describes. Proves that mark actually sticks: the *next* attempt
    /// to start a fresh excursion on that same thread must refuse
    /// outright, with a real [`FaultKind32::Terminated`] frame, never
    /// running a single byte of the guest code it was given.
    #[test]
    fn a_terminated_thread_never_starts_a_new_excursion_again() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            // Parked here, doing nothing - no excursion in flight at
            // all - until the main thread has delivered the real
            // termination signal and tells this thread to proceed.
            go_rx.recv().unwrap();

            // A real guest body that would prove it ran, if it ever
            // got the chance to: mov eax, 0x1234 ; ret.
            let base =
                crate::mmap32bit(4096, crate::PROT_READ | crate::PROT_WRITE | crate::PROT_EXEC);
            let code = base as u32;
            let bytes: [u8; 6] = [0xB8, 0x34, 0x12, 0x00, 0x00, 0xC3];
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code as *mut u8, bytes.len()) };
            let esp = super::guest_stack();
            unsafe { call32_catching_faults(code, esp) }
        });
        ready_rx.recv().unwrap();
        // Real headroom for the spawned thread to actually have
        // reached its own blocking `go_rx.recv()`, not still on its
        // way there.
        std::thread::sleep(std::time::Duration::from_millis(20));

        let pthread = handle.as_pthread_t();
        crate::request_terminate(pthread);
        go_tx.send(()).unwrap();

        let result = handle.join().unwrap();
        match result {
            Err(frame) => {
                assert_eq!(frame.kind, FaultKind32::Terminated);
                assert_eq!(frame.eax, 0, "a refused excursion never ran, so it has no real EAX");
            }
            Ok(value) => {
                panic!("a thread terminated before its own call must never actually run it - got 0x{value:x}")
            }
        }
    }
}
