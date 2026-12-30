//! Exercises the real CPU-mode transition against real, hand-assembled
//! 32-bit machine code — this is the regression test for the feasibility
//! probe `next_step.md` describes, turned into permanent, automated
//! coverage rather than a one-off throwaway experiment.

use crate::call32;
use crate::trampoline::{mmap32bit, PROT_EXEC, PROT_READ, PROT_WRITE};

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
