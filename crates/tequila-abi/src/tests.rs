//! Trampoline tests. The main oracle is `tests/abi/probes.bin`: Win64
//! functions compiled by MinGW-w64, an independent Windows x86-64
//! compiler, loaded into real executable memory. A few Rust
//! `extern "win64"` functions and a hand-assembled function cover the
//! guest-to-host direction and the smallest possible case.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use tequila_host::{HostMemory, Protection};
use tequila_host_linux::LinuxHostMemory;
use tequila_memory::MappedRegion;

use crate::call::{RawReturn, ACTIVE};
use crate::{call, call_on_stack, AbiError, Arg, ImportEntry, MAX_ARGS, STUB_SIZE};

const PROBES_BIN: &[u8] = include_bytes!("../../../tests/abi/probes.bin");
const PROBES_OFFSETS: &str = include_str!("../../../tests/abi/probes.offsets");

/// The compiled probes, copied into an executable region.
struct Probes<'h, H: HostMemory> {
    region: MappedRegion<'h, H>,
    offsets: HashMap<&'static str, usize>,
}

impl<'h, H: HostMemory> Probes<'h, H> {
    fn load(host: &'h H) -> Self {
        let len = PROBES_BIN.len().div_ceil(0x1000) * 0x1000;
        let region = MappedRegion::reserve(host, len, None).expect("reserve");
        region
            .protect(0, len, Protection::READ_WRITE)
            .expect("make writable");
        region.write_at(0, PROBES_BIN).expect("copy probes");
        region
            .protect(0, len, Protection::READ_EXECUTE)
            .expect("make executable");

        let offsets = PROBES_OFFSETS
            .lines()
            .map(|line| {
                let (name, off) = line.split_once(' ').expect("`name offset` line");
                let off = usize::from_str_radix(off.trim_start_matches("0x"), 16).expect("hex");
                (name, off)
            })
            .collect();
        Self { region, offsets }
    }

    fn addr(&self, name: &str) -> usize {
        self.region.base() + self.offsets[name]
    }

    fn call(&self, name: &str, args: &[Arg]) -> crate::ReturnValue {
        // Safety: the address is a probe function compiled for Win64.
        unsafe { call(self.addr(name), args) }.expect("call")
    }
}

fn ints(values: &[i64]) -> Vec<Arg> {
    values.iter().map(|&v| Arg::from(v)).collect()
}

#[test]
fn hand_assembled_function_returns_known_value() {
    // mov eax, 42 ; ret
    let code = [0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3];
    let host = LinuxHostMemory::new();
    let region = MappedRegion::reserve(&host, 0x1000, None).unwrap();
    region.protect(0, 0x1000, Protection::READ_WRITE).unwrap();
    region.write_at(0, &code).unwrap();
    region.protect(0, 0x1000, Protection::READ_EXECUTE).unwrap();

    let ret = unsafe { call(region.base(), &[]) }.unwrap();
    assert_eq!(ret.as_i32(), 42);
}

#[test]
fn four_register_arguments_arrive_in_order() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let ret = probes.call("probe_add4", &ints(&[1, 2, 3, 4]));
    assert_eq!(ret.as_i64(), 1 + 20 + 300 + 4000);
}

#[test]
fn stack_arguments_arrive_in_order() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);

    let sum = |w: &[i64], v: &[i64]| -> i64 { w.iter().zip(v).map(|(w, v)| w * v).sum() };

    let v5 = [11, -22, 33, -44, 55];
    let ret = probes.call("probe_sum5", &ints(&v5));
    assert_eq!(ret.as_i64(), sum(&[1, 2, 3, 4, 5], &v5));

    let v8 = [1, 2, 3, 4, 5, 6, 7, 8];
    let ret = probes.call("probe_sum8", &ints(&v8));
    assert_eq!(ret.as_i64(), sum(&[1, 2, 3, 4, 5, 6, 7, 8], &v8));

    let v12 = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8];
    let w12: Vec<i64> = (1..=12).collect();
    let ret = probes.call("probe_sum12", &ints(&v12));
    assert_eq!(ret.as_i64(), sum(&w12, &v12));
}

#[test]
fn full_width_and_negative_integers_survive() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let ret = probes.call("probe_add4", &ints(&[i64::MIN, -1, 0, 0]));
    assert_eq!(ret.as_i64(), i64::MIN.wrapping_add(-10));
}

#[test]
fn floating_point_arguments_use_positional_xmm_registers() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);

    // a -> XMM0, b -> XMM1 (float), c -> R8, d -> XMM3
    let ret = probes.call(
        "probe_mixed",
        &[
            Arg::F64(1.5),
            Arg::F32(2.25),
            Arg::from(7i64),
            Arg::F64(0.5),
        ],
    );
    assert_eq!(ret.as_f64(), 1.5 + 2.25 * 10.0 + 700.0 + 500.0);
}

#[test]
fn float_result_comes_back_in_xmm0() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let ret = probes.call("probe_f32_scale", &[Arg::F32(1.5), Arg::from(4i64)]);
    assert_eq!(ret.as_f32(), 6.0);
}

#[test]
fn doubles_beyond_the_fourth_go_on_the_stack() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let v = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let args: Vec<Arg> = v.iter().map(|&d| Arg::F64(d)).collect();
    let ret = probes.call("probe_sum_doubles8", &args);
    let expected: f64 = v.iter().enumerate().map(|(i, d)| d * (i + 1) as f64).sum();
    assert_eq!(ret.as_f64(), expected);
}

#[test]
fn stack_is_16_byte_aligned_at_the_call_for_every_argument_count() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    // The probe takes no arguments; extra ones only change how much the
    // trampoline pushes, and hence what parity it must compensate for.
    for count in 0..=MAX_ARGS {
        let args = vec![Arg::Int(0xdead_beef); count];
        let ret = probes.call("probe_frame_misalignment", &args);
        assert_eq!(ret.as_u64(), 0, "misaligned with {count} arguments");
    }
}

#[test]
fn small_struct_by_value_is_one_integer_slot() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    // struct { int32_t lo; int32_t hi; } laid out as one little-endian u64.
    let packed = (9u64 << 32) | 7;
    let ret = probes.call("probe_pair_by_value", &[Arg::Int(packed)]);
    assert_eq!(ret.as_i64(), 7 * 1000 + 9);
}

#[test]
fn large_struct_is_passed_by_pointer_to_a_copy() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let s: [i64; 3] = [1, 2, 3];
    let ret = probes.call("probe_big_by_pointer", &[Arg::Int(s.as_ptr() as u64)]);
    assert_eq!(ret.as_i64(), 1 + 20 + 300);
}

#[test]
fn large_struct_return_uses_hidden_first_argument() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let mut out = [0i64; 3];
    let ret = probes.call(
        "probe_make_big",
        &[
            Arg::Int(out.as_mut_ptr() as u64),
            Arg::from(5i64),
            Arg::from(8i64),
        ],
    );
    assert_eq!(out, [5, 8, 13]);
    assert_eq!(
        ret.as_u64(),
        out.as_ptr() as u64,
        "RAX echoes the hidden pointer"
    );
}

#[test]
fn variadic_floating_point_arguments_are_duplicated_into_integer_slots() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    // Doubles in variadic positions are read from the home slots, which
    // the callee fills from RDX/R8/R9 and the stack.
    let ret = probes.call(
        "probe_vsum",
        &[
            Arg::from(5i64),
            Arg::F64(1.5),
            Arg::F64(2.5),
            Arg::F64(3.0),
            Arg::F64(4.0),
            Arg::F64(-2.0),
        ],
    );
    assert_eq!(ret.as_f64(), 9.0);
}

#[test]
fn variadic_integer_arguments() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let ret = probes.call("probe_visum", &ints(&[6, 10, 20, 30, 40, 50, 60]));
    assert_eq!(ret.as_i64(), 10 + 40 + 90 + 160 + 250 + 360);
}

extern "win64" fn double_it(x: i64) -> i64 {
    x * 2
}

#[test]
fn guest_code_can_call_back_into_a_rust_win64_function() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let ret = probes.call(
        "probe_call_callback",
        &[Arg::Int(double_it as *const () as u64), Arg::from(20i64)],
    );
    assert_eq!(ret.as_i64(), 41);
}

static ADD4_ADDR: AtomicUsize = AtomicUsize::new(0);

extern "win64" fn reenter(x: i64) -> i64 {
    // A callback that itself calls back into guest code through the
    // trampoline: the two frames must nest cleanly.
    let target = ADD4_ADDR.load(Ordering::SeqCst);
    let ret = unsafe { call(target, &ints(&[x, x, x, x])) }.unwrap();
    ret.as_i64()
}

#[test]
fn callbacks_can_reenter_the_trampoline() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    ADD4_ADDR.store(probes.addr("probe_add4"), Ordering::SeqCst);
    let ret = probes.call(
        "probe_call_callback",
        &[Arg::Int(reenter as *const () as u64), Arg::from(3i64)],
    );
    assert_eq!(ret.as_i64(), 3 * 1111 + 1);
}

extern "win64" fn rust_mixed(a: i64, b: f64, c: i64, d: f32, e: i64, f: f64) -> f64 {
    a as f64 + b * 10.0 + c as f64 * 100.0 + d as f64 * 1000.0 + e as f64 * 10000.0 + f * 100000.0
}

#[test]
fn trampoline_agrees_with_rustc_win64_for_a_rust_callee() {
    let args = [
        Arg::from(1i64),
        Arg::F64(2.0),
        Arg::from(3i64),
        Arg::F32(4.0),
        Arg::from(5i64),
        Arg::F64(6.0),
    ];
    let ret = unsafe { call(rust_mixed as *const () as usize, &args) }.unwrap();
    assert_eq!(
        ret.as_f64(),
        1.0 + 20.0 + 300.0 + 4000.0 + 50000.0 + 600000.0
    );
}

#[test]
fn repeated_calls_are_stable() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    for i in 0..10_000i64 {
        let ret = probes.call("probe_sum8", &ints(&[i, 0, 0, 0, 0, 0, 0, i]));
        assert_eq!(ret.as_i64(), i * 9);
    }
}

#[test]
fn rejects_null_target() {
    assert_eq!(unsafe { call(0, &[]) }.unwrap_err(), AbiError::NullTarget);
}

#[test]
fn rejects_too_many_arguments() {
    let args = vec![Arg::Int(0); MAX_ARGS + 1];
    assert_eq!(
        unsafe { call(1, &args) }.unwrap_err(),
        AbiError::TooManyArguments {
            count: MAX_ARGS + 1,
            max: MAX_ARGS
        }
    );
}

/// A page-aligned, writable scratch stack for `call_on_stack` tests.
fn scratch_stack<'h>(host: &'h LinuxHostMemory, len: usize) -> MappedRegion<'h, LinuxHostMemory> {
    let region = MappedRegion::reserve(host, len, None).unwrap();
    region.protect(0, len, Protection::READ_WRITE).unwrap();
    region
}

#[test]
fn call_on_stack_runs_the_callee_on_the_given_stack() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let stack = scratch_stack(&host, 0x10000);
    let top = stack.base() + stack.len();

    // Eight stack arguments exercise the copy on the new stack.
    let v8 = [1, 2, 3, 4, 5, 6, 7, 8];
    let ret = unsafe { call_on_stack(top, probes.addr("probe_sum8"), &ints(&v8)) }.unwrap();
    assert_eq!(ret.as_i64(), 1 + 4 + 9 + 16 + 25 + 36 + 49 + 64);

    // The probe reports its frame address, which must lie in our stack.
    let ret = unsafe { call_on_stack(top, probes.addr("probe_frame_address"), &[]) }.unwrap();
    let frame = ret.as_u64() as usize;
    assert!(
        (stack.base()..top).contains(&frame),
        "frame {frame:#x} outside stack {:#x}..{top:#x}",
        stack.base()
    );
    assert_eq!(frame % 16, 0);
}

#[test]
fn call_on_stack_restores_the_host_stack_and_stays_aligned() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let stack = scratch_stack(&host, 0x10000);
    let top = stack.base() + stack.len();
    for count in 0..=MAX_ARGS {
        let args = vec![Arg::Int(1); count];
        let ret = unsafe { call_on_stack(top, probes.addr("probe_frame_misalignment"), &args) };
        assert_eq!(
            ret.unwrap().as_u64(),
            0,
            "misaligned with {count} arguments"
        );
    }
    // The host stack is intact: ordinary calls still work afterwards.
    let ret = probes.call("probe_add4", &ints(&[1, 2, 3, 4]));
    assert_eq!(ret.as_i64(), 4321);
}

#[test]
fn call_on_stack_rejects_bad_stack_tops() {
    for top in [0usize, 0x1008] {
        assert_eq!(
            unsafe { call_on_stack(top, 1, &[]) }.unwrap_err(),
            AbiError::BadStackTop(top)
        );
    }
}

// ---------------------------------------------------------------------
// Imports: guest -> host through stubs and the dispatcher.
// ---------------------------------------------------------------------

/// Executable memory holding one stub per entry, in order.
struct Stubs<'h, H: HostMemory> {
    region: MappedRegion<'h, H>,
}

impl<'h, H: HostMemory> Stubs<'h, H> {
    fn install(host: &'h H, entries: &[&ImportEntry<'_>]) -> Self {
        let len = (entries.len() * STUB_SIZE).next_multiple_of(0x1000);
        let region = MappedRegion::reserve(host, len, None).unwrap();
        region.protect(0, len, Protection::READ_WRITE).unwrap();
        for (i, entry) in entries.iter().enumerate() {
            region.write_at(i * STUB_SIZE, &entry.stub()).unwrap();
        }
        region.protect(0, len, Protection::READ_EXECUTE).unwrap();
        Self { region }
    }

    fn addr(&self, index: usize) -> usize {
        self.region.base() + index * STUB_SIZE
    }
}

/// Weighted sum of the first `n` integer arguments.
fn weighted(n: usize) -> ImportEntry<'static> {
    ImportEntry::new(n, move |call| {
        let total = (0..n).fold(0u64, |acc, i| {
            acc.wrapping_add(call.u64(i).wrapping_mul(i as u64 + 1))
        });
        call.set_return_u64(total);
    })
}

#[test]
fn import_handler_receives_register_and_stack_arguments() {
    let host = LinuxHostMemory::new();
    for n in [0usize, 1, 4, 5, 6, 8, 11, 12, 20] {
        let entry = weighted(n);
        let stubs = Stubs::install(&host, &[&entry]);
        let values: Vec<i64> = (0..n as i64).map(|i| 100 - i * 7).collect();
        let ret = unsafe { call(stubs.addr(0), &ints(&values)) }.unwrap();
        let expected: i64 = values
            .iter()
            .enumerate()
            .map(|(i, v)| v * (i as i64 + 1))
            .sum();
        assert_eq!(ret.as_i64(), expected, "{n} arguments");
        assert!(!ret.exited());
    }
}

#[test]
fn import_handler_reads_floats_by_position_and_returns_them_in_xmm0() {
    let host = LinuxHostMemory::new();
    // (double a, float b, int64 c, double d, double e) -> double
    let entry = ImportEntry::new(5, |call| {
        let sum = call.f64(0)
            + f64::from(call.f32(1)) * 10.0
            + call.u64(2) as f64 * 100.0
            + call.f64(3) * 1000.0
            + call.f64(4) * 10000.0; // fifth argument: on the stack
        call.set_return_f64(sum);
    });
    let single = ImportEntry::new(1, |call| call.set_return_f32(call.f32(0) * 2.0));
    let stubs = Stubs::install(&host, &[&entry, &single]);

    let args = [
        Arg::F64(1.5),
        Arg::F32(2.25),
        Arg::from(7i64),
        Arg::F64(0.5),
        Arg::F64(0.25),
    ];
    let ret = unsafe { call(stubs.addr(0), &args) }.unwrap();
    assert_eq!(ret.as_f64(), 1.5 + 22.5 + 700.0 + 500.0 + 2500.0);

    let ret = unsafe { call(stubs.addr(1), &[Arg::F32(3.5)]) }.unwrap();
    assert_eq!(ret.as_f32(), 7.0);
}

#[test]
fn compiled_guest_code_can_call_an_import_through_its_stub() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let entry = ImportEntry::new(1, |call| call.set_return_u64(call.u64(0) * 2));
    let stubs = Stubs::install(&host, &[&entry]);
    // probe_call_callback(cb, x) = cb(x) + 1, compiled by MinGW.
    let ret = probes.call(
        "probe_call_callback",
        &[Arg::Int(stubs.addr(0) as u64), Arg::from(20i64)],
    );
    assert_eq!(ret.as_i64(), 41);
}

#[test]
fn return_address_identifies_the_guest_caller() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let seen = std::sync::atomic::AtomicU64::new(0);
    let entry = ImportEntry::new(1, |call| {
        seen.store(call.return_address(), Ordering::SeqCst);
    });
    let stubs = Stubs::install(&host, &[&entry]);
    probes.call(
        "probe_call_callback",
        &[Arg::Int(stubs.addr(0) as u64), Arg::from(0i64)],
    );
    let ra = seen.load(Ordering::SeqCst) as usize;
    let start = probes.addr("probe_call_callback");
    assert!(
        (start..start + 0x30).contains(&ra),
        "return address {ra:#x} not inside the caller"
    );
}

/// Stack pointer bookkeeping: an import that returns must leave the guest
/// with the stack it had, for any number of stack arguments.
#[test]
fn many_import_calls_leave_the_guest_stack_intact() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let entry = weighted(1);
    let stubs = Stubs::install(&host, &[&entry]);
    for i in 0..1000i64 {
        let ret = probes.call(
            "probe_call_callback",
            &[Arg::Int(stubs.addr(0) as u64), Arg::from(i)],
        );
        assert_eq!(ret.as_i64(), i + 1);
    }
}

/// Win64 makes RSI, RDI and XMM6-XMM15 callee-saved; System V does not. A
/// handler that trashes them (as compiled Rust is entitled to) must not
/// corrupt the guest. `probe_call_preserves` is MinGW-assembled code that
/// checks every callee-saved register around a call.
#[test]
fn import_handler_cannot_clobber_win64_callee_saved_registers() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let entry = ImportEntry::new(0, |_| unsafe {
        std::arch::asm!(
            "mov rsi, -1",
            "mov rdi, -1",
            "pcmpeqd xmm6, xmm6",
            "pcmpeqd xmm7, xmm7",
            "pcmpeqd xmm8, xmm8",
            "pcmpeqd xmm9, xmm9",
            "pcmpeqd xmm10, xmm10",
            "pcmpeqd xmm11, xmm11",
            "pcmpeqd xmm12, xmm12",
            "pcmpeqd xmm13, xmm13",
            "pcmpeqd xmm14, xmm14",
            "pcmpeqd xmm15, xmm15",
            out("rsi") _, out("rdi") _,
            out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _,
            out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    });
    let stubs = Stubs::install(&host, &[&entry]);
    let mask = probes.call("probe_call_preserves", &[Arg::Int(stubs.addr(0) as u64)]);
    assert_eq!(
        mask.as_u64(),
        0,
        "changed registers (bit mask): {:#x}",
        mask.as_u64()
    );
}

#[test]
fn guest_exit_abandons_the_guest_and_reports_the_code() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let entry = ImportEntry::new(1, |call| call.request_exit(9));
    let stubs = Stubs::install(&host, &[&entry]);

    // Were the guest resumed, probe_call_callback would return cb(x) + 1.
    let ret = probes.call(
        "probe_call_callback",
        &[Arg::Int(stubs.addr(0) as u64), Arg::from(5i64)],
    );
    assert!(ret.exited());
    assert_eq!(ret.as_u64(), 9);

    // The host is unharmed, and ordinary calls afterwards work.
    let ret = probes.call("probe_add4", &ints(&[1, 2, 3, 4]));
    assert!(!ret.exited());
    assert_eq!(ret.as_i64(), 4321);
}

#[test]
fn guest_exit_works_on_a_guest_stack_too() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    let entry = ImportEntry::new(1, |call| call.request_exit(0xABCD));
    let stubs = Stubs::install(&host, &[&entry]);
    let stack = scratch_stack(&host, 0x10000);
    let top = stack.base() + stack.len();
    let args = [Arg::Int(stubs.addr(0) as u64), Arg::from(1i64)];
    for _ in 0..100 {
        let ret = unsafe { call_on_stack(top, probes.addr("probe_call_callback"), &args) }.unwrap();
        assert!(ret.exited());
        assert_eq!(ret.as_u64(), 0xABCD);
    }
}

// Sets every System V callee-saved register to a sentinel, calls
// `tequila_win64_call(target, slots, 4, out, 0)`, and returns a bitmask of
// the registers that changed (rbx, r12, r13, r14, r15 = bits 0-4).
std::arch::global_asm!(
    ".text",
    ".globl test_call_preserves_host",
    "test_call_preserves_host:",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rbp",
    "sub rsp, 8",
    "mov rbx, 0x1111111111111111",
    "mov r12, 0x2222222222222222",
    "mov r13, 0x3333333333333333",
    "mov r14, 0x4444444444444444",
    "mov r15, 0x5555555555555555",
    "mov rcx, rdx",
    "mov rdx, 4",
    "xor r8d, r8d",
    "call tequila_win64_call",
    "xor eax, eax",
    "mov rcx, 0x1111111111111111",
    "cmp rbx, rcx",
    "je 2f",
    "or rax, 1",
    "2:",
    "mov rcx, 0x2222222222222222",
    "cmp r12, rcx",
    "je 3f",
    "or rax, 2",
    "3:",
    "mov rcx, 0x3333333333333333",
    "cmp r13, rcx",
    "je 4f",
    "or rax, 4",
    "4:",
    "mov rcx, 0x4444444444444444",
    "cmp r14, rcx",
    "je 5f",
    "or rax, 8",
    "5:",
    "mov rcx, 0x5555555555555555",
    "cmp r15, rcx",
    "je 6f",
    "or rax, 16",
    "6:",
    "add rsp, 8",
    "pop rbp",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "ret",
);

extern "C" {
    fn test_call_preserves_host(target: usize, slots: *const u64, out: *mut RawReturn) -> u64;
}

/// After a guest exit the abandoned guest frames had saved RBX and R12-R15
/// that will never be popped; the trampoline must restore the host's own
/// values itself.
#[test]
fn guest_exit_restores_the_hosts_callee_saved_registers() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    // `probe_call_preserves` sets rbx and r12-r15 (among others) to its own
    // sentinels before calling the stub, so leaving through an exit really
    // does abandon a frame holding different values than the host's.
    let exit = ImportEntry::new(0, |call| call.request_exit(1));
    let stubs = Stubs::install(&host, &[&exit]);

    let slots = [stubs.addr(0) as u64, 0, 0, 0];
    let mut out = RawReturn {
        rax: 0,
        xmm0: 0,
        frame: 0,
        exited: 0,
        outer: std::ptr::null_mut(),
        separate_stack: 0,
    };
    // Register the frame as `call` does, so the exit knows where to unwind.
    let outer = ACTIVE.replace(&mut out);
    let mask = unsafe {
        test_call_preserves_host(
            probes.addr("probe_call_preserves"),
            slots.as_ptr(),
            &mut out,
        )
    };
    ACTIVE.set(outer);
    assert_eq!(mask, 0, "host registers changed (bit mask): {mask:#x}");
    assert_eq!(out.exited, 1, "the guest should have exited");
}

static PROBE_ADD4: AtomicUsize = AtomicUsize::new(0);
static PROBE_CALL_CALLBACK: AtomicUsize = AtomicUsize::new(0);

#[test]
fn a_handler_can_call_back_into_the_guest_and_propagate_its_exit() {
    let host = LinuxHostMemory::new();
    let probes = Probes::load(&host);
    PROBE_ADD4.store(probes.addr("probe_add4"), Ordering::SeqCst);
    PROBE_CALL_CALLBACK.store(probes.addr("probe_call_callback"), Ordering::SeqCst);

    // Import 0 calls back into the guest (a nested trampoline call).
    let reenter = ImportEntry::new(1, |call| {
        let x = call.u64(0) as i64;
        let inner = unsafe { call_guest(PROBE_ADD4.load(Ordering::SeqCst), &ints(&[x, x, x, x])) };
        call.set_return_u64(inner.as_u64());
    });
    // Import 1 exits the guest.
    let exit = ImportEntry::new(1, |call| call.request_exit(77));
    // Import 2 runs guest code that calls the stub whose address it is
    // given, and passes on an exit if that guest code was stopped by one.
    let propagate = ImportEntry::new(1, |call| {
        let callback = Arg::Int(call.u64(0));
        let inner = unsafe {
            call_guest(
                PROBE_CALL_CALLBACK.load(Ordering::SeqCst),
                &[callback, Arg::from(0i64)],
            )
        };
        if inner.exited() {
            call.request_exit(inner.as_u64());
        }
    });
    let stubs = Stubs::install(&host, &[&reenter, &exit, &propagate]);

    let ret = probes.call(
        "probe_call_callback",
        &[Arg::Int(stubs.addr(0) as u64), Arg::from(3i64)],
    );
    assert!(!ret.exited());
    assert_eq!(ret.as_i64(), 3 * 1111 + 1);

    // Outer guest -> import 2 -> inner guest -> import 1 (exit 77). Only
    // the inner call is unwound; import 2 then propagates the exit outward.
    let ret = probes.call(
        "probe_call_callback",
        &[
            Arg::Int(stubs.addr(2) as u64),
            Arg::Int(stubs.addr(1) as u64),
        ],
    );
    assert!(ret.exited());
    assert_eq!(ret.as_u64(), 77);
}

unsafe fn call_guest(target: usize, args: &[Arg]) -> crate::ReturnValue {
    unsafe { call(target, args) }.unwrap()
}
