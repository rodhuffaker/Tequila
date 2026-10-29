//! Hardware faults as signals: `SIGSEGV`, `SIGBUS`, `SIGFPE`, `SIGILL` and
//! `SIGTRAP` in guest code become a [`FaultFrame`] on the guest's stack and
//! a jump to the runtime's entry (see `tequila_host::faults`).
//!
//! The handler runs in signal context, so it only reads statics and writes
//! memory and registers: no allocation, no locks. Whatever it cannot deliver
//! (a fault outside guest code, or a stack it cannot write to) is passed to
//! the handler that was installed before it, so the process fails as it
//! would have.

use std::cell::Cell;
use std::mem::size_of;
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Once;

use tequila_host::{FaultFrame, FaultKind, HostFaults, ACCESS_EXECUTE, ACCESS_READ, ACCESS_WRITE};

use crate::LinuxHost;

const MAX_RANGES: usize = 128;
/// The signals taken, and where their previous handlers are kept.
const SIGNALS: [libc::c_int; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGFPE,
    libc::SIGILL,
    libc::SIGTRAP,
];
// Fault delivery enters the runtime on this stack when the guest stack is
// exhausted. Exception dispatch and unwind callbacks then run there too, so
// leave enough room for the host's Rust frames as well as the signal frame.
const ALT_STACK_BYTES: usize = 1024 * 1024;
/// Stack left untouched below the guest's `RSP` (Win64 has no red zone, but
/// an unwinder may look a little below).
const STACK_GAP: u64 = 256;

// `si_code` for a single-step `SIGTRAP` (`TRAP_TRACE`): the trap flag stepped
// one instruction, as opposed to an `int3` breakpoint. The `libc` crate does
// not name it.
const TRAP_TRACE: libc::c_int = 2;

// `si_code` values of `SIGFPE` (the `libc` crate does not name them).
const FPE_INTDIV: libc::c_int = 1;
const FPE_INTOVF: libc::c_int = 2;
const FPE_FLTDIV: libc::c_int = 3;
const FPE_FLTOVF: libc::c_int = 4;
const FPE_FLTUND: libc::c_int = 5;
const FPE_FLTRES: libc::c_int = 6;

static RANGE_START: [AtomicU64; MAX_RANGES] = [const { AtomicU64::new(0) }; MAX_RANGES];
static RANGE_END: [AtomicU64; MAX_RANGES] = [const { AtomicU64::new(0) }; MAX_RANGES];
static RANGE_COUNT: AtomicUsize = AtomicUsize::new(0);
static ENTRY: AtomicU64 = AtomicU64::new(0);
/// `/dev/zero`, to test with `read` that memory is writable without faulting.
static ZERO_FD: AtomicI32 = AtomicI32::new(-1);
static INSTALL: Once = Once::new();

static mut PREVIOUS: [std::mem::MaybeUninit<libc::sigaction>; 5] =
    [const { std::mem::MaybeUninit::zeroed() }; 5];

thread_local! {
    /// The lowest usable address of this thread's guest stack (0: unknown).
    static STACK_LIMIT: Cell<u64> = const { Cell::new(0) };
    static ALT_STACK: Cell<*mut libc::c_void> = const { Cell::new(std::ptr::null_mut()) };
}

struct AltStack;
impl Drop for AltStack {
    fn drop(&mut self) {
        ALT_STACK.with(|s| {
            let p = s.replace(std::ptr::null_mut());
            if !p.is_null() {
                let disable = libc::stack_t {
                    ss_sp: std::ptr::null_mut(),
                    ss_flags: libc::SS_DISABLE,
                    ss_size: 0,
                };
                // Safety: disabling this thread's alternate stack, then
                // releasing the memory that was its stack.
                unsafe {
                    libc::sigaltstack(&disable, std::ptr::null_mut());
                    libc::munmap(p, ALT_STACK_BYTES);
                }
            }
        });
    }
}
thread_local! {
    static ALT_STACK_GUARD: AltStack = const { AltStack };
}

fn in_guest_code(rip: u64) -> bool {
    let n = RANGE_COUNT.load(Ordering::Acquire).min(MAX_RANGES);
    (0..n).any(|i| {
        rip >= RANGE_START[i].load(Ordering::Relaxed) && rip < RANGE_END[i].load(Ordering::Relaxed)
    })
}

/// Hands the signal to whoever had it before.
///
/// # Safety
/// Called from the signal handler with its own arguments.
unsafe fn chain(
    index: usize,
    sig: libc::c_int,
    info: *mut libc::siginfo_t,
    ctx: *mut libc::c_void,
) {
    // Safety: PREVIOUS[index] was filled before the handler was installed and
    // is not written again.
    let previous = unsafe { (*std::ptr::addr_of!(PREVIOUS))[index].assume_init_ref() };
    let handler = previous.sa_sigaction;
    if handler == libc::SIG_DFL || handler == libc::SIG_IGN {
        // Back to the default and return: the instruction runs again and
        // the process dies as it would have.
        unsafe { libc::signal(sig, libc::SIG_DFL) };
    } else if previous.sa_flags & libc::SA_SIGINFO != 0 {
        let f: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
            unsafe { std::mem::transmute(handler) };
        f(sig, info, ctx);
    } else {
        let f: extern "C" fn(libc::c_int) = unsafe { std::mem::transmute(handler) };
        f(sig);
    }
}

/// The hardware's number of each general register, as `ucontext` names it.
const GREGS: [libc::c_int; 16] = [
    libc::REG_RAX,
    libc::REG_RCX,
    libc::REG_RDX,
    libc::REG_RBX,
    libc::REG_RSP,
    libc::REG_RBP,
    libc::REG_RSI,
    libc::REG_RDI,
    libc::REG_R8,
    libc::REG_R9,
    libc::REG_R10,
    libc::REG_R11,
    libc::REG_R12,
    libc::REG_R13,
    libc::REG_R14,
    libc::REG_R15,
];

fn classify(
    sig: libc::c_int,
    code: libc::c_int,
    rip: u64,
    address: u64,
    error: u64,
) -> (FaultKind, u32, u64) {
    match sig {
        libc::SIGSEGV => {
            let access = if address == rip {
                ACCESS_EXECUTE
            } else if error & 2 != 0 {
                ACCESS_WRITE
            } else {
                ACCESS_READ
            };
            (FaultKind::AccessViolation, access, address)
        }
        libc::SIGBUS => (FaultKind::DataMisaligned, ACCESS_READ, address),
        libc::SIGFPE => (
            match code {
                FPE_INTDIV => FaultKind::IntegerDivideByZero,
                FPE_INTOVF => FaultKind::IntegerOverflow,
                FPE_FLTDIV => FaultKind::FloatDivideByZero,
                FPE_FLTOVF => FaultKind::FloatOverflow,
                FPE_FLTUND => FaultKind::FloatUnderflow,
                FPE_FLTRES => FaultKind::FloatInexact,
                _ => FaultKind::FloatInvalidOperation,
            },
            0,
            0,
        ),
        libc::SIGILL => (FaultKind::IllegalInstruction, 0, 0),
        // `SIGTRAP`: a single-step (trap flag) or an `int3` breakpoint.
        _ if code == TRAP_TRACE => (FaultKind::SingleStep, 0, 0),
        _ => (FaultKind::Breakpoint, 0, 0),
    }
}

extern "C" fn on_fault(sig: libc::c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    let index = SIGNALS.iter().position(|s| *s == sig).unwrap_or(0);
    // Safety: the kernel passes a valid `siginfo_t` and `ucontext_t`.
    unsafe {
        let uc = ctx as *mut libc::ucontext_t;
        let gregs = &mut (*uc).uc_mcontext.gregs;
        let rip = gregs[libc::REG_RIP as usize] as u64;
        let entry = ENTRY.load(Ordering::Acquire);
        let fd = ZERO_FD.load(Ordering::Relaxed);
        let rsp = gregs[libc::REG_RSP as usize] as u64;
        // A fault in guest code, or the guest calling somewhere it cannot
        // execute (the fault is at the target, so the return address is
        // what is in guest code).
        let guest = in_guest_code(rip)
            || (sig == libc::SIGSEGV
                && (*info).si_addr() as u64 == rip
                && in_guest_code(*(rsp as *const u64)));
        if entry == 0 || fd < 0 || !guest {
            return chain(index, sig, info, ctx);
        }
        let size = size_of::<FaultFrame>() as u64;
        let mut frame_at = (rsp.wrapping_sub(STACK_GAP + size)) & !0xF;
        // Did the stack run out? A fault at or below its limit (within 64 KiB
        // of it: a frame may skip the guard page), or the stack pointer already
        // past it. Then the frame goes on this thread's alternate stack, which
        // is where the handler runs, since the guest's has no room.
        let limit = STACK_LIMIT.with(Cell::get);
        let at = (*info).si_addr() as u64;
        let overflow = sig == libc::SIGSEGV
            && limit != 0
            && (rsp < limit || (at < limit + 4096 && at + 65536 >= limit));
        if overflow {
            // Well below where this handler and what it calls are using.
            let sp: u64;
            std::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
            frame_at = (sp.wrapping_sub(4096 + size)) & !0xF;
        }
        // Is the place for the frame writable? `read` from /dev/zero fails
        // with EFAULT where it is not, without taking a fault of its own.
        if libc::read(fd, frame_at as *mut libc::c_void, size as usize) != size as isize {
            return chain(index, sig, info, ctx);
        }
        let (mut kind, access, address) = classify(
            sig,
            (*info).si_code,
            rip,
            (*info).si_addr() as u64,
            gregs[libc::REG_ERR as usize] as u64,
        );
        if overflow {
            kind = FaultKind::StackOverflow;
        }
        let frame = &mut *(frame_at as *mut FaultFrame);
        for (i, r) in GREGS.iter().enumerate() {
            frame.gpr[i] = gregs[*r as usize] as u64;
        }
        frame.rip = rip;
        frame.eflags = gregs[libc::REG_EFL as usize] as u64;
        frame.address = address;
        frame.kind = kind as u32;
        frame.access = access;
        let fp = (*uc).uc_mcontext.fpregs;
        if !fp.is_null() {
            frame.mxcsr = (*fp).mxcsr;
            for i in 0..16 {
                let words = &(*fp)._xmm[i].element;
                frame.xmm[i] = u128::from(words[0])
                    | (u128::from(words[1]) << 32)
                    | (u128::from(words[2]) << 64)
                    | (u128::from(words[3]) << 96);
            }
        }
        // Continue as if the faulting code had called `entry(frame)`: the
        // stack pointer 8 below a 16-byte boundary (a return address, which
        // is 0, sits there) with 32 bytes of shadow space above it.
        let call_rsp = frame_at - 40;
        *(call_rsp as *mut u64) = 0;
        gregs[libc::REG_RSP as usize] = call_rsp as i64;
        gregs[libc::REG_RIP as usize] = entry as i64;
        gregs[libc::REG_RCX as usize] = frame_at as i64;
        gregs[libc::REG_EFL as usize] &= !0x500; // direction flag, trap flag
    }
}

fn install() {
    INSTALL.call_once(|| {
        // Safety: opening a device and installing signal handlers, once.
        unsafe {
            ZERO_FD.store(
                libc::open(c"/dev/zero".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC),
                Ordering::Relaxed,
            );
            for (i, sig) in SIGNALS.iter().enumerate() {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_fault as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
                libc::sigemptyset(&mut action.sa_mask);
                let mut previous: libc::sigaction = std::mem::zeroed();
                libc::sigaction(*sig, std::ptr::null(), &mut previous);
                (*std::ptr::addr_of_mut!(PREVIOUS))[i] = std::mem::MaybeUninit::new(previous);
                libc::sigaction(*sig, &action, std::ptr::null_mut());
            }
        }
    });
}

impl HostFaults for LinuxHost {
    fn deliver_faults(&self, ranges: &[(u64, u64)], entry: u64) {
        install();
        let n = ranges.len().min(MAX_RANGES);
        RANGE_COUNT.store(0, Ordering::Release);
        for (i, (start, end)) in ranges.iter().take(n).enumerate() {
            RANGE_START[i].store(*start, Ordering::Relaxed);
            RANGE_END[i].store(*end, Ordering::Relaxed);
        }
        ENTRY.store(entry, Ordering::Release);
        RANGE_COUNT.store(n, Ordering::Release);
    }

    fn stop_delivering_faults(&self) {
        RANGE_COUNT.store(0, Ordering::Release);
        ENTRY.store(0, Ordering::Release);
    }

    fn prepare_faulting_thread(&self, stack_limit: u64, _stack_top: u64) {
        install();
        STACK_LIMIT.with(|l| l.set(stack_limit));
        ALT_STACK.with(|slot| {
            if !slot.get().is_null() {
                return;
            }
            // Safety: a private anonymous mapping becomes this thread's
            // alternate signal stack, until the thread's guard releases it.
            unsafe {
                let p = libc::mmap(
                    std::ptr::null_mut(),
                    ALT_STACK_BYTES,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                );
                if p == libc::MAP_FAILED {
                    return;
                }
                let stack = libc::stack_t {
                    ss_sp: p,
                    ss_flags: 0,
                    ss_size: ALT_STACK_BYTES,
                };
                if libc::sigaltstack(&stack, std::ptr::null_mut()) != 0 {
                    libc::munmap(p, ALT_STACK_BYTES);
                    return;
                }
                slot.set(p);
            }
        });
        ALT_STACK_GUARD.with(|_| {});
    }
}
