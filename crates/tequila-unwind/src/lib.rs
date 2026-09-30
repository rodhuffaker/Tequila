//! Stack unwinding for x86-64 Windows code: what `RtlVirtualUnwind` does.
//!
//! Every function that is not a leaf has a `RUNTIME_FUNCTION` in its
//! image's exception directory (`.pdata`) naming an `UNWIND_INFO` (`.xdata`):
//! a description of its prologue, as codes, from which the state the caller
//! had can be rebuilt from the state inside the callee. That is unwinding,
//! and structured exception handling, C++ exceptions, `longjmp` across
//! frames and debuggers' stack traces are all built on it.
//!
//! This crate is pure: memory is read through the [`Memory`] trait, and a
//! [`Context`] is the machine state that is unwound, so it needs no host and
//! is tested without one.
//!
//! What it does not do: unwind from inside an epilogue by decoding the
//! instructions there (Windows does; for a control address that is a return
//! address, which is what a stack walk has, the result is the same).

/// Something to read the unwound program's memory from.
pub trait Memory {
    /// Fills `buf` from `address`; `false` if any of it is unreadable.
    fn read(&self, address: u64, buf: &mut [u8]) -> bool;

    fn read_u8(&self, address: u64) -> Option<u8> {
        let mut b = [0u8; 1];
        self.read(address, &mut b).then_some(b[0])
    }
    fn read_u16(&self, address: u64) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read(address, &mut b).then(|| u16::from_le_bytes(b))
    }
    fn read_u32(&self, address: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(address, &mut b).then(|| u32::from_le_bytes(b))
    }
    fn read_u64(&self, address: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read(address, &mut b).then(|| u64::from_le_bytes(b))
    }
    fn read_u128(&self, address: u64) -> Option<u128> {
        let mut b = [0u8; 16];
        self.read(address, &mut b).then(|| u128::from_le_bytes(b))
    }
}

/// The registers unwinding reads and rewrites, in the order the hardware
/// numbers them (`RAX`, `RCX`, `RDX`, `RBX`, `RSP`, `RBP`, `RSI`, `RDI`,
/// `R8`..`R15`), the instruction pointer, and `XMM0`..`XMM15` (only the
/// non-volatile ones, `XMM6`..`XMM15`, are ever changed by unwinding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub xmm: [u128; 16],
}

pub const RSP: usize = 4;
pub const RBP: usize = 5;

impl Default for Context {
    fn default() -> Self {
        Self {
            gpr: [0; 16],
            rip: 0,
            xmm: [0; 16],
        }
    }
}

/// `RUNTIME_FUNCTION`: a function's extent and where its unwind information is,
/// all as RVAs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin: u32,
    pub end: u32,
    pub unwind_info: u32,
}

/// The function of `table` (sorted by `begin`, as the linker writes it) that
/// contains `rva`.
pub fn lookup(table: &[RuntimeFunction], rva: u32) -> Option<&RuntimeFunction> {
    let after = table.partition_point(|f| f.begin <= rva);
    let candidate = table.get(after.checked_sub(1)?)?;
    (rva < candidate.end).then_some(candidate)
}

const UNW_FLAG_EHANDLER: u8 = 0x1;
const UNW_FLAG_UHANDLER: u8 = 0x2;
const UNW_FLAG_CHAININFO: u8 = 0x4;

/// What a function's handler is for, from its `UNWIND_INFO` flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandlerKind {
    /// Called to see whether it handles an exception (`UNW_FLAG_EHANDLER`).
    pub exception: bool,
    /// Called during unwinding (`UNW_FLAG_UHANDLER`), to clean up.
    pub unwind: bool,
}

/// A function's language-specific handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handler {
    pub kind: HandlerKind,
    /// The handler's RVA.
    pub rva: u32,
    /// The RVA of the data after it (the scope table, for C's handler).
    pub data: u32,
}

/// The result of one step of unwinding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unwound {
    /// The frame the function established: its stack pointer after the
    /// prolog's fixed allocation, or the frame register's value less its
    /// offset; what a handler is told is its `EstablisherFrame`.
    pub establisher_frame: u64,
    pub handler: Option<Handler>,
}

/// Why a step could not be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwindError {
    /// The unwind information or the stack could not be read.
    Unreadable,
    /// The unwind information is not a version this understands, or is
    /// malformed.
    Malformed,
}

/// Steps `context` from inside `function` (whose image is at `image_base`) to
/// the state in its caller, as `RtlVirtualUnwind` does with
/// `UNW_FLAG_NHANDLER`... plus the handler it finds, if `want_handler`.
///
/// `control_pc` is where the function was executing: the instruction that
/// faulted, or the return address of the call it made. If it is inside the
/// prolog only the prolog's instructions that had run are undone.
pub fn virtual_unwind<M: Memory>(
    memory: &M,
    image_base: u64,
    function: &RuntimeFunction,
    control_pc: u64,
    context: &mut Context,
    want_handler: bool,
) -> Result<Unwound, UnwindError> {
    let mut info_rva = function.unwind_info;
    let mut function = *function;
    let mut handler = None;
    let mut establisher = None;
    let mut first = true;
    let mut popped_return = true;
    // A chain of at most a few entries; the limit is against loops.
    for _ in 0..32 {
        let info = image_base + u64::from(info_rva & !1);
        let header = memory.read_u32(info).ok_or(UnwindError::Unreadable)?;
        let version = (header & 7) as u8;
        let flags = ((header >> 3) & 0x1f) as u8;
        let prolog_size = (header >> 8) as u8 as u32;
        let count = (header >> 16) as u8 as usize;
        let frame_register = ((header >> 24) & 0xf) as usize;
        let frame_offset = (header >> 28) as u64;
        if version != 1 && version != 2 {
            return Err(UnwindError::Malformed);
        }
        // How far into the prolog control was, if it was (only for the
        // function itself, not for the chained parts, which are applied whole).
        let into_prolog = if first {
            let offset = control_pc.wrapping_sub(image_base + u64::from(function.begin));
            (offset < u64::from(prolog_size)).then_some(offset as u32)
        } else {
            None
        };

        // The establisher frame: from the frame register if the function has
        // one and it has been set up, else the stack pointer as it was.
        if first {
            let frame_set = frame_register != 0
                && into_prolog.is_none_or(|offset| {
                    // Only once the SET_FPREG code has run.
                    codes(memory, info, count)
                        .map(|c| {
                            c.iter()
                                .any(|(at, op, _)| *op == 3 && u32::from(*at) <= offset)
                        })
                        .unwrap_or(false)
                });
            establisher = Some(if frame_set {
                context.gpr[frame_register].wrapping_sub(frame_offset * 16)
            } else {
                context.gpr[RSP]
            });
            // With the frame register set the stack pointer may have moved
            // since (a dynamic allocation); the frame is where the saved
            // registers are, so start from it.
            if frame_set {
                context.gpr[RSP] = establisher.expect("just set");
            }
        }

        let codes = codes(memory, info, count)?;
        // The codes are in reverse order of execution; undo the ones that ran.
        let mut i = 0;
        while i < codes.len() {
            let (at, op, op_info) = codes[i];
            let slots = slots_of(op, op_info)?;
            let ran = into_prolog.is_none_or(|offset| u32::from(at) <= offset);
            if ran {
                let next = |n: usize| -> Result<u16, UnwindError> {
                    codes
                        .get(i + n)
                        .map(|c| raw(*c))
                        .ok_or(UnwindError::Malformed)
                };
                match op {
                    0 => {
                        // UWOP_PUSH_NONVOL
                        let value = memory
                            .read_u64(context.gpr[RSP])
                            .ok_or(UnwindError::Unreadable)?;
                        context.gpr[op_info as usize] = value;
                        context.gpr[RSP] += 8;
                    }
                    1 => {
                        // UWOP_ALLOC_LARGE
                        let size = if op_info == 0 {
                            u64::from(next(1)?) * 8
                        } else {
                            u64::from(next(1)?) | (u64::from(next(2)?) << 16)
                        };
                        context.gpr[RSP] += size;
                    }
                    2 => context.gpr[RSP] += u64::from(op_info) * 8 + 8, // UWOP_ALLOC_SMALL
                    3 => {
                        // UWOP_SET_FPREG: rsp was set from the frame register
                        context.gpr[RSP] =
                            context.gpr[frame_register].wrapping_sub(frame_offset * 16);
                    }
                    4 | 5 => {
                        // UWOP_SAVE_NONVOL / _FAR
                        let offset = if op == 4 {
                            u64::from(next(1)?) * 8
                        } else {
                            u64::from(next(1)?) | (u64::from(next(2)?) << 16)
                        };
                        let value = memory
                            .read_u64(context.gpr[RSP] + offset)
                            .ok_or(UnwindError::Unreadable)?;
                        context.gpr[op_info as usize] = value;
                    }
                    8 | 9 => {
                        // UWOP_SAVE_XMM128 / _FAR
                        let offset = if op == 8 {
                            u64::from(next(1)?) * 16
                        } else {
                            u64::from(next(1)?) | (u64::from(next(2)?) << 16)
                        };
                        let value = memory
                            .read_u128(context.gpr[RSP] + offset)
                            .ok_or(UnwindError::Unreadable)?;
                        context.xmm[op_info as usize] = value;
                    }
                    10 => {
                        // UWOP_PUSH_MACHFRAME: a hardware or interrupt frame:
                        // [error code], rip, cs, eflags, rsp, ss
                        let base = context.gpr[RSP] + if op_info == 1 { 8 } else { 0 };
                        context.rip = memory.read_u64(base).ok_or(UnwindError::Unreadable)?;
                        context.gpr[RSP] =
                            memory.read_u64(base + 24).ok_or(UnwindError::Unreadable)?;
                        popped_return = false;
                    }
                    _ => return Err(UnwindError::Malformed), // epilog and reserved codes
                }
            }
            i += slots;
        }

        // The handler, and where the chain goes on. The data after the
        // codes (rounded up to an even count) is a chained RUNTIME_FUNCTION,
        // or the handler's RVA and its data.
        let after = info + 4 + (((count + 1) & !1) as u64) * 2;
        if flags & UNW_FLAG_CHAININFO != 0 {
            let begin = memory.read_u32(after).ok_or(UnwindError::Unreadable)?;
            let end = memory.read_u32(after + 4).ok_or(UnwindError::Unreadable)?;
            let next_info = memory.read_u32(after + 8).ok_or(UnwindError::Unreadable)?;
            function = RuntimeFunction {
                begin,
                end,
                unwind_info: next_info,
            };
            info_rva = next_info;
            first = false;
            continue;
        }
        if want_handler
            && first_handler_wanted(&handler)
            && flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER) != 0
        {
            let rva = memory.read_u32(after).ok_or(UnwindError::Unreadable)?;
            handler = Some(Handler {
                kind: HandlerKind {
                    exception: flags & UNW_FLAG_EHANDLER != 0,
                    unwind: flags & UNW_FLAG_UHANDLER != 0,
                },
                rva,
                data: (after + 4).wrapping_sub(image_base) as u32,
            });
        }
        break;
    }

    if popped_return {
        context.rip = memory
            .read_u64(context.gpr[RSP])
            .ok_or(UnwindError::Unreadable)?;
        context.gpr[RSP] += 8;
    }
    Ok(Unwound {
        establisher_frame: establisher.expect("the first step sets it"),
        handler,
    })
}

fn first_handler_wanted(found: &Option<Handler>) -> bool {
    found.is_none()
}

/// Unwind codes as `(prolog offset, operation, operation info)`, each
/// followed in the raw stream by however many extra slots it has; extra
/// slots are kept in the list too (as `(low, high, 0)` of the raw word) so
/// that the code at index `i + n` can be read back with [`raw`].
fn codes<M: Memory>(memory: &M, info: u64, count: usize) -> Result<Vec<(u8, u8, u8)>, UnwindError> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let word = memory
            .read_u16(info + 4 + i as u64 * 2)
            .ok_or(UnwindError::Unreadable)?;
        out.push((word as u8, ((word >> 8) & 0xf) as u8, (word >> 12) as u8));
    }
    Ok(out)
}

/// The raw 16-bit word a code slot was made from.
fn raw(code: (u8, u8, u8)) -> u16 {
    u16::from(code.0) | (u16::from(code.1) << 8) | (u16::from(code.2) << 12)
}

/// How many 16-bit slots the code `op` with `info` takes.
fn slots_of(op: u8, info: u8) -> Result<usize, UnwindError> {
    Ok(match op {
        0 | 2 | 3 | 10 => 1,
        1 => {
            if info == 0 {
                2
            } else {
                3
            }
        }
        4 | 8 => 2,
        5 | 9 => 3,
        6 | 7 => 2, // epilog / reserved (v2); refused when applied
        _ => return Err(UnwindError::Malformed),
    })
}

#[cfg(test)]
mod tests;
