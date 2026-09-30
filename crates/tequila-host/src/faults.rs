//! Hardware faults in guest code, delivered as calls.
//!
//! Windows code that divides by zero or touches memory it may not has not
//! done anything Tequila can see through an import: the processor stops it.
//! A host turns that into something the runtime can act on the way
//! structured exception handling expects: it saves the machine state,
//! puts it on the guest's own stack as a [`FaultFrame`], and makes the
//! thread continue at an entry the runtime named, as if the faulting code
//! had called it with the frame's address in `RCX`.

/// What went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum FaultKind {
    /// An access the memory did not allow; see `access` and `address`.
    AccessViolation = 1,
    IntegerDivideByZero = 2,
    IntegerOverflow = 3,
    FloatDivideByZero = 4,
    FloatInvalidOperation = 5,
    FloatOverflow = 6,
    FloatUnderflow = 7,
    FloatInexact = 8,
    IllegalInstruction = 9,
    /// An `int3`; `rip` is after it.
    Breakpoint = 10,
    /// A misaligned or otherwise impossible access (`SIGBUS`).
    DataMisaligned = 11,
    SingleStep = 12,
    /// The stack ran into its guard page. The frame is on the thread's
    /// alternate stack, not the guest's.
    StackOverflow = 13,
}

impl FaultKind {
    pub fn from_u32(v: u32) -> Option<Self> {
        use FaultKind::*;
        [
            AccessViolation,
            IntegerDivideByZero,
            IntegerOverflow,
            FloatDivideByZero,
            FloatInvalidOperation,
            FloatOverflow,
            FloatUnderflow,
            FloatInexact,
            IllegalInstruction,
            Breakpoint,
            DataMisaligned,
            SingleStep,
            StackOverflow,
        ]
        .into_iter()
        .find(|k| *k as u32 == v)
    }
}

/// `access` for an access violation: what the code was doing.
pub const ACCESS_READ: u32 = 0;
pub const ACCESS_WRITE: u32 = 1;
pub const ACCESS_EXECUTE: u32 = 8;

/// The machine state at a fault, in x86-64's own terms. `gpr` is in the
/// hardware's numbering: `RAX`, `RCX`, `RDX`, `RBX`, `RSP`, `RBP`, `RSI`,
/// `RDI`, `R8`..`R15`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C, align(16))]
pub struct FaultFrame {
    pub xmm: [u128; 16],
    pub gpr: [u64; 16],
    pub rip: u64,
    pub eflags: u64,
    pub address: u64,
    pub mxcsr: u32,
    pub kind: u32,
    pub access: u32,
    pub _reserved: u32,
}

/// A host's delivery of hardware faults. The default does nothing: a host
/// that cannot catch faults leaves them to kill the process.
pub trait HostFaults {
    /// From now on, a fault in code inside one of `ranges` (`(start, end)`
    /// addresses of guest images) is delivered: this thread's state is saved
    /// as a [`FaultFrame`] on the guest stack, and the thread continues at
    /// `entry` as a Win64 function called with the frame's address as its
    /// only argument. A fault anywhere else is not the guest's, and is left
    /// to its ordinary consequences.
    fn deliver_faults(&self, _ranges: &[(u64, u64)], _entry: u64) {}

    /// Stops delivering faults.
    fn stop_delivering_faults(&self) {}

    /// The calling thread is about to run guest code on the stack that
    /// reaches from `stack_limit` (its lowest usable address; a guard page
    /// lies below) up to `stack_top`: give it whatever it needs to be able
    /// to take a fault (an alternate stack, so a fault on an overflowed
    /// stack can still be handled) and note where its stack ends.
    fn prepare_faulting_thread(&self, _stack_limit: u64, _stack_top: u64) {}
}
