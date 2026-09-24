//! Stack unwinding and exception handling for x86-64 code (TQ61):
//! `RtlCaptureContext`, `RtlRestoreContext`, `RtlLookupFunctionEntry`,
//! `RtlVirtualUnwind` and `RtlPcToFileHeader`, on top of `tequila-unwind`.
//!
//! A guest reaches these the way it reaches any import; what makes them
//! different is that they describe, and can change, where the guest is
//! running: `RtlRestoreContext` continues the guest somewhere else, and the
//! frames in between are abandoned, which is a `longjmp`.

use std::sync::Arc;

use tequila_abi::{GuestRegisters, CONTEXT_SIZE};
use tequila_host::Host;
use tequila_unwind::{Context, Memory, RuntimeFunction};

use super::state::ProcessState;
use super::win32::*;
use super::window::{fail, read_bytes};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const CONTEXT_CAPTURE: &str = "CONTEXT.CAPTURE";
pub const CONTEXT_RESTORE: &str = "CONTEXT.RESTORE";
pub const UNWIND_FUNCTION_FIND: &str = "UNWIND.FUNCTION.FIND";
pub const UNWIND_STEP: &str = "UNWIND.STEP";

const DLLS: &[&str] = &["ntdll.dll", "kernel32.dll", "kernelbase.dll"];

/// `CONTEXT_AMD64 | CONTROL | INTEGER | SEGMENTS | FLOATING_POINT`: what a
/// captured context holds.
const CONTEXT_CAPTURED: u32 = 0x10000F;

/// The offsets of a Windows x64 `CONTEXT`.
mod at {
    pub const FLAGS: usize = 0x30;
    pub const MXCSR: usize = 0x34;
    pub const EFLAGS: usize = 0x44;
    /// `Rax`, `Rcx`, `Rdx`, `Rbx`, `Rsp`, `Rbp`, `Rsi`, `Rdi`, `R8`..`R15`
    /// are 16 consecutive quadwords from here, in the hardware's order.
    pub const GPR: usize = 0x78;
    pub const RIP: usize = 0xF8;
    /// `Xmm0`, 16 bytes each, in the floating-point save area.
    pub const XMM: usize = 0x1A0;
}

/// Reads guest memory for the unwinder.
pub(super) struct GuestMemory<'a, H: Host>(pub &'a H);

impl<H: Host> Memory for GuestMemory<'_, H> {
    fn read(&self, address: u64, buf: &mut [u8]) -> bool {
        self.0.read(address as usize, buf).is_ok()
    }
}

/// A guest `CONTEXT` as the unwinder's registers.
pub(super) fn context_from_bytes(bytes: &[u8]) -> Context {
    let quad = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().expect("8 bytes"));
    let mut context = Context::default();
    for i in 0..16 {
        context.gpr[i] = quad(at::GPR + i * 8);
    }
    context.rip = quad(at::RIP);
    for i in 0..16 {
        context.xmm[i] = u128::from_le_bytes(
            bytes[at::XMM + i * 16..at::XMM + i * 16 + 16].try_into().expect("16 bytes"),
        );
    }
    context
}

/// Writes the unwinder's registers into a guest `CONTEXT`, leaving the rest
/// of it (flags, segment registers, the vector registers) as it was.
pub(super) fn context_into_bytes(context: &Context, bytes: &mut [u8]) {
    for i in 0..16 {
        bytes[at::GPR + i * 8..at::GPR + i * 8 + 8].copy_from_slice(&context.gpr[i].to_le_bytes());
    }
    bytes[at::RIP..at::RIP + 8].copy_from_slice(&context.rip.to_le_bytes());
    for i in 0..16 {
        bytes[at::XMM + i * 16..at::XMM + i * 16 + 16].copy_from_slice(&context.xmm[i].to_le_bytes());
    }
}

/// The context of a guest that made an import call: its non-volatile
/// registers as they were, its stack pointer as it is after the call
/// returns, and its instruction pointer where it will continue. The
/// volatile registers are not known and are zero.
pub(super) fn captured_context(registers: &GuestRegisters, return_address: u64) -> Vec<u8> {
    let mut bytes = vec![0u8; CONTEXT_SIZE];
    bytes[at::FLAGS..at::FLAGS + 4].copy_from_slice(&CONTEXT_CAPTURED.to_le_bytes());
    bytes[at::MXCSR..at::MXCSR + 4].copy_from_slice(&0x1F80u32.to_le_bytes());
    bytes[at::EFLAGS..at::EFLAGS + 4].copy_from_slice(&0x246u32.to_le_bytes());
    let mut context = Context::default();
    let g = &mut context.gpr;
    g[3] = registers.rbx;
    g[tequila_unwind::RSP] = registers.rsp;
    g[tequila_unwind::RBP] = registers.rbp;
    g[6] = registers.rsi;
    g[7] = registers.rdi;
    g[12] = registers.r12;
    g[13] = registers.r13;
    g[14] = registers.r14;
    g[15] = registers.r15;
    context.rip = return_address;
    for (i, v) in registers.xmm.iter().enumerate() {
        context.xmm[6 + i] = *v;
    }
    context_into_bytes(&context, &mut bytes);
    bytes
}

/// The module `pc` is in, and its function `pc` is in.
pub(super) struct Found {
    pub base: u64,
    /// The address of the function's `RUNTIME_FUNCTION` in the guest's memory.
    pub entry_address: u64,
    pub function: RuntimeFunction,
}

/// The base of the module whose image contains `pc`.
pub(super) fn module_of<H: Host>(s: &ProcessState<'_, H>, pc: u64) -> Option<u64> {
    s.modules
        .lock()
        .expect("modules mutex")
        .iter()
        .find(|m| (m.base..m.base + m.size as u64).contains(&pc))
        .map(|m| m.base)
}

/// The function containing `pc`, if some module has unwind information for it.
pub(super) fn function_at<H: Host>(s: &ProcessState<'_, H>, pc: u64) -> Option<Found> {
    let modules = s.modules.lock().expect("modules mutex");
    let module = modules
        .iter()
        .find(|m| (m.base..m.base + m.size as u64).contains(&pc))?;
    let rva = (pc - module.base) as u32;
    let function = *tequila_unwind::lookup(&module.functions, rva)?;
    let index = module.functions.iter().position(|f| f.begin == function.begin)?;
    Some(Found {
        base: module.base,
        entry_address: module.base + u64::from(module.function_table_rva) + index as u64 * 12,
        function,
    })
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // void RtlCaptureContext(CONTEXT *): the caller's state, as it will be
    // when this returns.
    let s = state.clone();
    registry.register(CONTEXT_CAPTURE, Evidence::Documented, DLLS, "RtlCaptureContext", 1, move |call| {
        let bytes = captured_context(&call.guest_registers(), call.return_address());
        if s.host.write(call.u64(0) as usize, &bytes).is_err() {
            s.set_last_error(ERROR_NOACCESS);
        }
    });

    // void RtlRestoreContext(CONTEXT *, EXCEPTION_RECORD *): continue the
    // guest from the context; this does not return.
    let s = state.clone();
    registry.register(CONTEXT_RESTORE, Evidence::Documented, DLLS, "RtlRestoreContext", 2, move |call| {
        let Some(bytes) = read_bytes(&s, call.u64(0), CONTEXT_SIZE) else {
            return fail(&s, call, 0, ERROR_NOACCESS);
        };
        let context: [u8; CONTEXT_SIZE] = bytes.try_into().expect("CONTEXT_SIZE bytes");
        call.request_resume(&context);
    });

    // PRUNTIME_FUNCTION RtlLookupFunctionEntry(ControlPc, PDWORD64 ImageBase,
    // PUNWIND_HISTORY_TABLE): a pointer into the image's `.pdata`, and the
    // image's base through the second argument; NULL (and a zero base if no
    // image has the address) if the code has no unwind information (a leaf).
    let s = state.clone();
    registry.register(UNWIND_FUNCTION_FIND, Evidence::Documented, DLLS, "RtlLookupFunctionEntry", 3, move |call| {
        let (pc, base_out) = (call.u64(0), call.u64(1));
        let found = function_at(&s, pc);
        let base = found
            .as_ref()
            .map(|f| f.base)
            .or_else(|| module_of(&s, pc))
            .unwrap_or(0);
        if base_out != 0 && s.host.write(base_out as usize, &base.to_le_bytes()).is_err() {
            return fail(&s, call, 0, ERROR_NOACCESS);
        }
        call.set_return_u64(found.map_or(0, |f| f.entry_address));
    });

    // PVOID RtlPcToFileHeader(PVOID pc, PVOID *base): the base of the image
    // that contains `pc`, also through the second argument; NULL if none.
    let s = state.clone();
    registry.register(UNWIND_FUNCTION_FIND, Evidence::Documented, DLLS, "RtlPcToFileHeader", 2, move |call| {
        let base = module_of(&s, call.u64(0)).unwrap_or(0);
        if call.u64(1) != 0 && s.host.write(call.u64(1) as usize, &base.to_le_bytes()).is_err() {
            return fail(&s, call, 0, ERROR_NOACCESS);
        }
        call.set_return_u64(base);
    });

    // PEXCEPTION_ROUTINE RtlVirtualUnwind(HandlerType, ImageBase, ControlPc,
    // FunctionEntry, CONTEXT *, PVOID *HandlerData, PDWORD64 EstablisherFrame,
    // PKNONVOLATILE_CONTEXT_POINTERS): steps the context back to the caller
    // and returns the function's handler of the kind asked for (1: exception,
    // 2: unwind), or NULL. Context pointers are not filled in.
    let s = state.clone();
    registry.register(UNWIND_STEP, Evidence::Documented, DLLS, "RtlVirtualUnwind", 8, move |call| {
        let (kind, base, pc, entry, context_ptr) =
            (call.u64(0) as u32, call.u64(1), call.u64(2), call.u64(3), call.u64(4));
        let (data_out, frame_out) = (call.u64(5), call.u64(6));
        let (Some(record), Some(mut bytes)) = (read_bytes(&s, entry, 12), read_bytes(&s, context_ptr, CONTEXT_SIZE))
        else {
            return fail(&s, call, 0, ERROR_NOACCESS);
        };
        let word = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().expect("4 bytes"));
        let function = RuntimeFunction { begin: word(0), end: word(4), unwind_info: word(8) };
        let mut context = context_from_bytes(&bytes);
        let memory = GuestMemory(s.host);
        let Ok(unwound) =
            tequila_unwind::virtual_unwind(&memory, base, &function, pc, &mut context, kind & 3 != 0)
        else {
            return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
        };
        context_into_bytes(&context, &mut bytes);
        if s.host.write(context_ptr as usize, &bytes).is_err() {
            return fail(&s, call, 0, ERROR_NOACCESS);
        }
        if frame_out != 0 {
            let _ = s.host.write(frame_out as usize, &unwound.establisher_frame.to_le_bytes());
        }
        let handler = unwound.handler.filter(|h| {
            (kind & 1 != 0 && h.kind.exception) || (kind & 2 != 0 && h.kind.unwind)
        });
        if let Some(h) = handler {
            if data_out != 0 {
                let _ = s.host.write(data_out as usize, &(base + u64::from(h.data)).to_le_bytes());
            }
            call.set_return_u64(base + u64::from(h.rva));
        } else {
            call.set_return_u64(0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_context_round_trips_through_the_unwinders_registers() {
        let mut context = Context::default();
        for i in 0..16 {
            context.gpr[i] = 0x1000 + i as u64;
            context.xmm[i] = (i as u128) << 64 | 0xAB;
        }
        context.rip = 0x1_4000_1234;
        let mut bytes = vec![0u8; CONTEXT_SIZE];
        context_into_bytes(&context, &mut bytes);
        assert_eq!(context_from_bytes(&bytes), context);
        // The offsets are Windows': Rsp at 0x98, Rip at 0xF8, Xmm6 at 0x200.
        assert_eq!(u64::from_le_bytes(bytes[0x98..0xA0].try_into().unwrap()), 0x1004);
        assert_eq!(u64::from_le_bytes(bytes[0xF8..0x100].try_into().unwrap()), 0x1_4000_1234);
        assert_eq!(u128::from_le_bytes(bytes[0x200..0x210].try_into().unwrap()), 6 << 64 | 0xAB);
    }
}
