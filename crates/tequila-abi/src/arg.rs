/// One Win64 argument, reduced to the 64-bit slot the convention passes it
/// in.
///
/// Win64 assigns registers by *position*, not by class: argument 0 is
/// `RCX` or `XMM0`, argument 1 is `RDX` or `XMM1`, and so on for the first
/// four, then the stack. The trampoline therefore needs only each
/// argument's raw bits. Aggregates are the caller's job to lower first:
/// a 1/2/4/8-byte struct is passed as an integer of that size, and anything
/// larger (including `__m128`) is passed as a pointer to a caller-owned
/// copy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Arg {
    /// An integer or pointer. Callees ignore the bits above their
    /// declared width.
    Int(u64),
    /// A `float`, passed in the low 32 bits of the slot.
    F32(f32),
    /// A `double`.
    F64(f64),
}

impl Arg {
    pub(crate) fn bits(self) -> u64 {
        match self {
            Arg::Int(v) => v,
            Arg::F32(v) => u64::from(v.to_bits()),
            Arg::F64(v) => v.to_bits(),
        }
    }
}

macro_rules! arg_from_int {
    ($($t:ty => $via:ty),* $(,)?) => {$(
        impl From<$t> for Arg {
            /// Signed values are sign-extended to 64 bits, unsigned values
            /// zero-extended.
            fn from(v: $t) -> Self {
                Arg::Int(v as $via as u64)
            }
        }
    )*};
}

arg_from_int!(u64 => u64, usize => u64, u32 => u32, i64 => i64, i32 => i32);

impl From<f32> for Arg {
    fn from(v: f32) -> Self {
        Arg::F32(v)
    }
}

impl From<f64> for Arg {
    fn from(v: f64) -> Self {
        Arg::F64(v)
    }
}

/// What a Win64 callee left behind. Integer and pointer results are in
/// `RAX`; `float`/`double` results are in `XMM0`. Which one is meaningful
/// depends on the callee's declared return type, which the trampoline
/// cannot know, so both are captured. A struct returned through the hidden
/// first argument is written to caller memory, and its address is echoed
/// back in `RAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnValue {
    rax: u64,
    xmm0: u64,
    exited: bool,
}

impl ReturnValue {
    pub(crate) fn new(rax: u64, xmm0: u64, exited: bool) -> Self {
        Self { rax, xmm0, exited }
    }

    /// True if the guest did not return but was stopped by an import
    /// handler's [`crate::ImportCall::request_exit`]; the exit code is
    /// then in [`ReturnValue::as_u64`], and the guest frames between the
    /// import call and this one were abandoned.
    pub fn exited(&self) -> bool {
        self.exited
    }

    pub fn as_u64(&self) -> u64 {
        self.rax
    }

    pub fn as_i64(&self) -> i64 {
        self.rax as i64
    }

    /// The low 32 bits of `RAX` (a Win64 `int`/`DWORD` result).
    pub fn as_u32(&self) -> u32 {
        self.rax as u32
    }

    pub fn as_i32(&self) -> i32 {
        self.rax as i32
    }

    pub fn as_f64(&self) -> f64 {
        f64::from_bits(self.xmm0)
    }

    pub fn as_f32(&self) -> f32 {
        f32::from_bits(self.xmm0 as u32)
    }
}
