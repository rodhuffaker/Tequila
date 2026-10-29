//! Stack unwinding and exception handling for x86-64 code (TQ61):
//! `RtlCaptureContext`, `RtlRestoreContext`, `RtlLookupFunctionEntry`,
//! `RtlVirtualUnwind` and `RtlPcToFileHeader`, on top of `tequila-unwind`.
//!
//! A guest reaches these the way it reaches any import; what makes them
//! different is that they describe, and can change, where the guest is
//! running: `RtlRestoreContext` continues the guest somewhere else, and the
//! frames in between are abandoned, which is a `longjmp`.

use std::sync::Arc;

use std::cell::RefCell;

use tequila_abi::{Arg, GuestRegisters, ImportCall, CONTEXT_SIZE};
use tequila_host::{FaultFrame, FaultKind, Host, ACCESS_EXECUTE, ACCESS_WRITE};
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
pub const EXCEPTION_RAISE: &str = "EXCEPTION.RAISE";
pub const EXCEPTION_UNWIND: &str = "EXCEPTION.UNWIND";
pub const EXCEPTION_HANDLER_SET: &str = "EXCEPTION.HANDLER.SET";
pub const EXCEPTION_FAULT: &str = "EXCEPTION.FAULT";
/// The import a hardware fault is delivered to (see `tequila_host::HostFaults`).
pub(super) const FAULT_DLL: &str = "tequila-internal.dll";
pub(super) const FAULT_FUNCTION: &str = "__tequila_fault";
pub const JUMP_SET: &str = "JUMP.SET";
pub const JUMP_LONG: &str = "JUMP.LONG";
pub const EXCEPTION_HANDLER_C: &str = "EXCEPTION.HANDLER.C";

const DLLS: &[&str] = &["ntdll.dll", "kernel32.dll", "kernelbase.dll"];

/// `CONTEXT_AMD64 | CONTROL | INTEGER | SEGMENTS | FLOATING_POINT`: what a
/// captured context holds.
pub(super) const CONTEXT_CAPTURED: u32 = 0x10000F;

/// The offsets of a Windows x64 `CONTEXT`.
pub(super) mod at {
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
            bytes[at::XMM + i * 16..at::XMM + i * 16 + 16]
                .try_into()
                .expect("16 bytes"),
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
        bytes[at::XMM + i * 16..at::XMM + i * 16 + 16]
            .copy_from_slice(&context.xmm[i].to_le_bytes());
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
    let index = module
        .functions
        .iter()
        .position(|f| f.begin == function.begin)?;
    Some(Found {
        base: module.base,
        entry_address: module.base + u64::from(module.function_table_rva) + index as u64 * 12,
        function,
    })
}

// ---- exception dispatch -----------------------------------------------------

const STATUS_UNWIND: u32 = 0xC000_0027;
const EXCEPTION_NONCONTINUABLE: u32 = 0x1;
const EXCEPTION_UNWINDING: u32 = 0x2;
const EXCEPTION_EXIT_UNWIND: u32 = 0x4;
const EXCEPTION_TARGET_UNWIND: u32 = 0x20;
const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
const EXCEPTION_EXECUTE_HANDLER: i32 = 1;
/// The most frames an exception looks at: a loop's, or a corrupt stack's,
/// limit.
const MAX_FRAMES: usize = 4096;
/// `EXCEPTION_MAXIMUM_PARAMETERS`.
const MAX_PARAMETERS: usize = 15;

/// An `EXCEPTION_RECORD`, in guest memory (a local of a handler, so on the
/// guest's own stack): the code, flags, chain, address, parameters.
#[repr(C, align(16))]
struct GuestRecord([u8; 160]);
#[repr(C, align(16))]
struct GuestContext([u8; CONTEXT_SIZE]);
/// A `DISPATCHER_CONTEXT` (80 bytes) and an `EXCEPTION_POINTERS` (16).
#[repr(C, align(16))]
struct GuestScratch([u8; 96]);

impl GuestRecord {
    fn new(code: u32, flags: u32, address: u64, parameters: &[u64]) -> Self {
        let mut r = Self([0; 160]);
        r.0[0..4].copy_from_slice(&code.to_le_bytes());
        r.0[4..8].copy_from_slice(&flags.to_le_bytes());
        r.0[16..24].copy_from_slice(&address.to_le_bytes());
        let n = parameters.len().min(MAX_PARAMETERS);
        r.0[24..28].copy_from_slice(&(n as u32).to_le_bytes());
        for (i, p) in parameters.iter().take(n).enumerate() {
            r.0[32 + i * 8..40 + i * 8].copy_from_slice(&p.to_le_bytes());
        }
        r
    }
    fn address_of(&self) -> u64 {
        self as *const Self as u64
    }
    fn code(&self) -> u32 {
        u32::from_le_bytes(self.0[0..4].try_into().expect("4 bytes"))
    }
    fn flags(&self) -> u32 {
        u32::from_le_bytes(self.0[4..8].try_into().expect("4 bytes"))
    }
    fn set_flags(&mut self, flags: u32) {
        self.0[4..8].copy_from_slice(&flags.to_le_bytes());
    }
}

thread_local! {
    /// The exceptions being dispatched on this thread, innermost last: the
    /// context each was raised in (so `RtlUnwindEx` can start there, the
    /// frames between it and the raise being the host's) and the address of
    /// the dispatcher's own frame (so an entry is dropped when an unwind
    /// abandons it).
    static DISPATCHING: RefCell<Vec<(Vec<u8>, u64)>> = const { RefCell::new(Vec::new()) };
}

fn dispatching_context() -> Option<Vec<u8>> {
    DISPATCHING.with(|d| d.borrow().last().map(|(c, _)| c.clone()))
}

/// Forgets the dispatches whose frames the guest is about to abandon by
/// continuing at `stack_pointer`.
fn abandon_dispatches_below(stack_pointer: u64) {
    DISPATCHING.with(|d| d.borrow_mut().retain(|(_, frame)| *frame >= stack_pointer));
}

/// What became of an exception.
enum Dispatched {
    /// A handler chose to continue where it was raised.
    Continue,
    /// Nothing handled it.
    Unhandled,
    /// The guest ended the process from a handler, with this code.
    Exit(u64),
}

/// One step of a stack walk from `context`.
enum Step {
    /// No code with unwind information: the host's, or garbage.
    End,
    /// Code with no unwind information but in an image: a leaf, whose caller
    /// is at the top of the stack.
    Leaf(Context),
    Frame {
        found: Found,
        next: Context,
        unwound: tequila_unwind::Unwound,
    },
}

/// A context whose instruction pointer is in no image (a call through a
/// null or wild pointer) is a frame with no code: its caller is at the top
/// of the stack, and that is where the walk starts, as Windows' does.
fn skip_codeless_frame<H: Host>(s: &ProcessState<'_, H>, context: &mut Context) {
    if module_of(s, context.rip).is_some() {
        return;
    }
    let rsp = context.gpr[tequila_unwind::RSP];
    if let Some(rip) = GuestMemory(s.host).read_u64(rsp) {
        if module_of(s, rip).is_some() {
            context.rip = rip;
            context.gpr[tequila_unwind::RSP] = rsp + 8;
        }
    }
}

fn step<H: Host>(s: &ProcessState<'_, H>, context: &Context, kind: u32) -> Step {
    let pc = context.rip;
    let Some(found) = function_at(s, pc) else {
        if module_of(s, pc).is_none() {
            return Step::End;
        }
        let memory = GuestMemory(s.host);
        let rsp = context.gpr[tequila_unwind::RSP];
        let (Some(rip), true) = (memory.read_u64(rsp), true) else {
            return Step::End;
        };
        let mut next = context.clone();
        next.rip = rip;
        next.gpr[tequila_unwind::RSP] = rsp + 8;
        return Step::Leaf(next);
    };
    let mut next = context.clone();
    match tequila_unwind::virtual_unwind(
        &GuestMemory(s.host),
        found.base,
        &found.function,
        pc,
        &mut next,
        kind != 0,
    ) {
        Ok(unwound) => Step::Frame {
            found,
            next,
            unwound,
        },
        Err(_) => Step::End,
    }
}

/// Capture guest return addresses by unwinding the PE runtime-function table.
/// The frame-pointer chain is not reliable for optimized x64 code.
pub(super) fn capture_frames<H: Host>(
    s: &ProcessState<'_, H>,
    registers: &GuestRegisters,
    return_address: u64,
    skip: usize,
    count: usize,
) -> Vec<u64> {
    let context = context_from_bytes(&captured_context(registers, return_address));
    capture_context_frames(s, context, skip, count)
}

fn capture_context_frames<H: Host>(
    s: &ProcessState<'_, H>,
    mut context: Context,
    skip: usize,
    count: usize,
) -> Vec<u64> {
    let mut frames = Vec::new();
    let limit = skip.saturating_add(count).min(62);
    for _ in 0..limit {
        if module_of(s, context.rip).is_none() {
            break;
        }
        let pc = context.rip;
        let old_rsp = context.gpr[tequila_unwind::RSP];
        let next = match step(s, &context, 0) {
            Step::Leaf(next) | Step::Frame { next, .. } => next,
            Step::End => break,
        };
        if next.rip == 0 || next.gpr[tequila_unwind::RSP] <= old_rsp {
            break;
        }
        if frames.len() >= skip {
            frames.push(pc);
        }
        context = next;
    }
    frames
}

/// Calls a language-specific handler (an `EXCEPTION_ROUTINE`) on the guest
/// stack: `(record, establisher frame, context, dispatcher context)`.
fn run_handler(
    handler: u64,
    record: u64,
    frame: u64,
    context: u64,
    dispatcher: u64,
) -> Result<u32, u64> {
    // Safety: `handler` is code the image's own unwind information names,
    // a Win64 routine taking these four arguments; the pointers are to
    // memory that lives through the call.
    match unsafe {
        tequila_abi::call(
            handler as usize,
            &[
                Arg::Int(record),
                Arg::Int(frame),
                Arg::Int(context),
                Arg::Int(dispatcher),
            ],
        )
    } {
        Ok(returned) if returned.exited() => Err(u64::from(returned.as_u32())),
        Ok(returned) => Ok(returned.as_u32()),
        Err(_) => Ok(1), // the call could not be made: ContinueSearch
    }
}

/// Fills a `DISPATCHER_CONTEXT`.
#[allow(clippy::too_many_arguments)]
fn dispatcher_context(
    scratch: &mut GuestScratch,
    pc: u64,
    found: &Found,
    frame: u64,
    target_ip: u64,
    context: u64,
    handler: u64,
    handler_data: u64,
) {
    let fields = [
        pc,
        found.base,
        found.entry_address,
        frame,
        target_ip,
        context,
        handler,
        handler_data,
        0,
    ];
    for (i, v) in fields.iter().enumerate() {
        scratch.0[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
    }
    scratch.0[72..80].copy_from_slice(&[0; 8]); // ScopeIndex, padding
}

/// `RtlDispatchException`: gives each frame's exception handler the chance
/// to handle the exception raised in `context`, innermost first. A handler
/// that returns `ExceptionContinueExecution` ends the search; one that
/// unwinds (through `RtlUnwindEx`) never returns here.
fn dispatch<H: Host>(
    s: &ProcessState<'_, H>,
    record: &mut GuestRecord,
    context_bytes: &[u8],
) -> Dispatched {
    let mut original = GuestContext([0; CONTEXT_SIZE]);
    original.0.copy_from_slice(context_bytes);
    let frame_marker = &original as *const GuestContext as u64;
    DISPATCHING.with(|d| d.borrow_mut().push((context_bytes.to_vec(), frame_marker)));

    // Vectored handlers see it first (`AddVectoredExceptionHandler`).
    let vectored: Vec<u64> = s
        .seh
        .lock()
        .expect("seh mutex")
        .vectored
        .iter()
        .map(|(_, h)| *h)
        .collect();
    let mut pointers = GuestScratch([0; 96]);
    pointers.0[0..8].copy_from_slice(&record.address_of().to_le_bytes());
    pointers.0[8..16].copy_from_slice(&(original.0.as_ptr() as u64).to_le_bytes());
    for handler in vectored {
        // Safety: as in `run_handler`; a vectored handler takes the
        // `EXCEPTION_POINTERS` and returns a `LONG`.
        let returned =
            unsafe { tequila_abi::call(handler as usize, &[Arg::Int(pointers.0.as_ptr() as u64)]) };
        match returned {
            Ok(r) if r.exited() => return pop(Dispatched::Exit(u64::from(r.as_u32()))),
            Ok(r) if r.as_u32() as i32 == EXCEPTION_CONTINUE_EXECUTION => {
                return pop(Dispatched::Continue)
            }
            _ => {}
        }
    }

    let mut walk = context_from_bytes(context_bytes);
    skip_codeless_frame(s, &mut walk);
    for _ in 0..MAX_FRAMES {
        let pc = walk.rip;
        match step(s, &walk, 1) {
            Step::End => break,
            Step::Leaf(next) => walk = next,
            Step::Frame {
                found,
                next,
                unwound,
            } => {
                if let Some(h) = unwound.handler.filter(|h| h.kind.exception) {
                    // The handler sees the frame's own state as a CONTEXT.
                    let mut frame_context = GuestContext([0; CONTEXT_SIZE]);
                    frame_context.0.copy_from_slice(context_bytes);
                    context_into_bytes(&walk, &mut frame_context.0);
                    let mut scratch = GuestScratch([0; 96]);
                    dispatcher_context(
                        &mut scratch,
                        pc,
                        &found,
                        unwound.establisher_frame,
                        0,
                        frame_context.0.as_ptr() as u64,
                        found.base + u64::from(h.rva),
                        found.base + u64::from(h.data),
                    );
                    match run_handler(
                        found.base + u64::from(h.rva),
                        record.address_of(),
                        unwound.establisher_frame,
                        frame_context.0.as_ptr() as u64,
                        scratch.0.as_ptr() as u64,
                    ) {
                        Err(code) => return pop(Dispatched::Exit(code)),
                        Ok(0) => {
                            // ExceptionContinueExecution.
                            if record.flags() & EXCEPTION_NONCONTINUABLE != 0 {
                                return pop(Dispatched::Unhandled);
                            }
                            return pop(Dispatched::Continue);
                        }
                        Ok(_) => {} // ContinueSearch, and the nested cases treated as it
                    }
                }
                walk = next;
            }
        }
    }
    pop(Dispatched::Unhandled)
}

fn pop(outcome: Dispatched) -> Dispatched {
    DISPATCHING.with(|d| {
        d.borrow_mut().pop();
    });
    outcome
}

/// What to do with an exception nothing handled: the process's unhandled
/// exception filter (`SetUnhandledExceptionFilter`), and failing that the
/// process ends with the exception's code, as Windows' does.
fn unhandled<H: Host>(
    s: &ProcessState<'_, H>,
    call: &mut ImportCall,
    record: &GuestRecord,
    context: &[u8],
) {
    let filter = s.seh.lock().expect("seh mutex").filter;
    if filter != 0 {
        let mut copy = GuestContext([0; CONTEXT_SIZE]);
        copy.0.copy_from_slice(context);
        let mut pointers = GuestScratch([0; 96]);
        pointers.0[0..8].copy_from_slice(&record.address_of().to_le_bytes());
        pointers.0[8..16].copy_from_slice(&(copy.0.as_ptr() as u64).to_le_bytes());
        // Safety: as in `dispatch`.
        match unsafe { tequila_abi::call(filter as usize, &[Arg::Int(pointers.0.as_ptr() as u64)]) }
        {
            Ok(r) if r.exited() => return call.request_exit(u64::from(r.as_u32())),
            Ok(r) if r.as_u32() as i32 == EXCEPTION_CONTINUE_EXECUTION => {
                let mut bytes = [0u8; CONTEXT_SIZE];
                bytes.copy_from_slice(&copy.0);
                return resume(call, &bytes);
            }
            Ok(r) if r.as_u32() as i32 == EXCEPTION_EXECUTE_HANDLER => {
                s.begin_process_exit(record.code());
                return call.request_exit(u64::from(record.code()));
            }
            _ => {}
        }
    }
    let quad = |o: usize| u64::from_le_bytes(record.0[o..o + 8].try_into().expect("8 bytes"));
    // An access violation says what was attempted, and where.
    let detail = if record.code() == 0xC000_0005 {
        let what = match quad(32) {
            0 => "read of",
            1 => "write to",
            _ => "execution of",
        };
        // Preserve the faulting register state in the diagnostic. This is
        // essential for distinguishing a bad guest object from a bad address
        // calculation when an unhandled access violation ends the process.
        let reg = |offset: usize| {
            u64::from_le_bytes(context[offset..offset + 8].try_into().expect("8 bytes"))
        };
        format!(
            " ({what} {:#x}; rax={:#x} rbx={:#x} rcx={:#x} rdx={:#x} rsi={:#x} rdi={:#x} rsp={:#x} rbp={:#x})",
            quad(40),
            reg(0x78),
            reg(0x90),
            reg(0x80),
            reg(0x88),
            reg(0xa8),
            reg(0xb0),
            reg(0x98),
            reg(0xa0),
        )
    } else {
        String::new()
    };
    eprintln!(
        "tequila: unhandled exception {:#010x} at {:#x}{detail}",
        record.code(),
        quad(16),
    );
    s.begin_process_exit(record.code());
    call.request_exit(u64::from(record.code()));
}

/// Continues the guest from `bytes`, forgetting the dispatches it abandons.
fn resume(call: &mut ImportCall, bytes: &[u8; CONTEXT_SIZE]) {
    let rsp = u64::from_le_bytes(bytes[0x98..0xA0].try_into().expect("8 bytes"));
    abandon_dispatches_below(rsp);
    call.request_resume(bytes);
}

/// Raises `record` in the context `context` and acts on the outcome: a
/// handler that continues returns the guest to `context`, an unhandled
/// exception ends the process.
fn raise<H: Host>(
    s: &ProcessState<'_, H>,
    call: &mut ImportCall,
    mut record: GuestRecord,
    context: Vec<u8>,
) {
    let operation = u64::from_le_bytes(record.0[32..40].try_into().expect("8 bytes"));
    let fault_address = u64::from_le_bytes(record.0[40..48].try_into().expect("8 bytes"));
    if record.code() == 0xC000_0005 {
        let registers = context_from_bytes(&context);
        let mut return_bytes = [0u8; 8];
        let _ = s.host.read(registers.gpr[4] as usize, &mut return_bytes);
        let caller = u64::from_le_bytes(return_bytes);
        let read_quad = |address: u64| {
            let mut bytes = [0u8; 8];
            if s.host.read(address as usize, &mut bytes).is_ok() {
                u64::from_le_bytes(bytes)
            } else {
                0
            }
        };
        let r14 = registers.gpr[14];
        let interface = read_quad(r14 + 0x38);
        let vtable = read_quad(interface);
        let slot23 = read_quad(vtable + 23 * 8);
        eprintln!(
            "tequila: first-chance access violation operation={operation} address={fault_address:#x} rip={:#x} caller={caller:#x} rsp={:#x} rax={:#x} rcx={:#x} rdx={:#x} r14={r14:#x} interface={interface:#x} vtable={vtable:#x} slot23={slot23:#x}",
            registers.rip,
            registers.gpr[4],
            registers.gpr[0],
            registers.gpr[1],
            registers.gpr[2],
        );
    }
    match dispatch(s, &mut record, &context) {
        Dispatched::Continue => {
            let mut bytes = [0u8; CONTEXT_SIZE];
            bytes.copy_from_slice(&context);
            resume(call, &bytes);
        }
        Dispatched::Unhandled => unhandled(s, call, &record, &context),
        Dispatched::Exit(code) => call.request_exit(code),
    }
}

/// `RtlUnwindEx`: unwinds from where the current exception was raised (or,
/// with none in progress, from the caller) up to `target_frame`, calling the
/// frames' termination handlers on the way, then continues at `target_ip`
/// with `return_value` in `RAX`. A `target_frame` of 0 unwinds everything
/// (an exit unwind) and, having no frame to stop at, ends the process's
/// walk at the host.
fn unwind_ex<H: Host>(
    s: &ProcessState<'_, H>,
    call: &mut ImportCall,
    target_frame: u64,
    target_ip: u64,
    record_ptr: u64,
    return_value: u64,
) {
    let start = dispatching_context()
        .unwrap_or_else(|| captured_context(&call.guest_registers(), call.return_address()));
    let mut own = GuestRecord::new(STATUS_UNWIND, 0, 0, &[]);
    let record_address;
    let mut given;
    if record_ptr != 0 {
        // The caller's own record: only its flags change.
        given = read_bytes(s, record_ptr, 160).unwrap_or_else(|| vec![0; 160]);
        record_address = record_ptr;
    } else {
        given = own.0.to_vec();
        record_address = own.address_of();
    }
    let mut flags =
        u32::from_le_bytes(given[4..8].try_into().expect("4 bytes")) | EXCEPTION_UNWINDING;
    if target_frame == 0 {
        flags |= EXCEPTION_EXIT_UNWIND;
    }
    let set_flags = |flags: u32, given: &mut Vec<u8>, own: &mut GuestRecord| {
        given[4..8].copy_from_slice(&flags.to_le_bytes());
        if record_ptr != 0 {
            let _ = s.host.write(record_ptr as usize, given);
        } else {
            own.set_flags(flags);
        }
    };
    set_flags(flags, &mut given, &mut own);

    let mut walk = context_from_bytes(&start);
    skip_codeless_frame(s, &mut walk);
    for _ in 0..MAX_FRAMES {
        let pc = walk.rip;
        match step(s, &walk, 2) {
            Step::End => break,
            Step::Leaf(next) => walk = next,
            Step::Frame {
                found,
                next,
                unwound,
            } => {
                let is_target = target_frame != 0 && unwound.establisher_frame == target_frame;
                // The context a handler ran with; it may change it (GCC's
                // personality routine leaves the exception's selector in
                // `RDX` for the landing pad), and a resume at the target
                // continues from what it left, as Windows does.
                let mut handled_context = None;
                if let Some(h) = unwound
                    .handler
                    .filter(|h| h.kind.unwind || h.kind.exception)
                {
                    if is_target {
                        flags |= EXCEPTION_TARGET_UNWIND;
                        set_flags(flags, &mut given, &mut own);
                    }
                    let mut frame_context = GuestContext([0; CONTEXT_SIZE]);
                    frame_context.0.copy_from_slice(&start);
                    context_into_bytes(&walk, &mut frame_context.0);
                    let mut scratch = GuestScratch([0; 96]);
                    dispatcher_context(
                        &mut scratch,
                        pc,
                        &found,
                        unwound.establisher_frame,
                        target_ip,
                        frame_context.0.as_ptr() as u64,
                        found.base + u64::from(h.rva),
                        found.base + u64::from(h.data),
                    );
                    if let Err(code) = run_handler(
                        found.base + u64::from(h.rva),
                        record_address,
                        unwound.establisher_frame,
                        frame_context.0.as_ptr() as u64,
                        scratch.0.as_ptr() as u64,
                    ) {
                        return call.request_exit(code);
                    }
                    handled_context = Some(context_from_bytes(&frame_context.0));
                }
                if is_target {
                    // Continue in the target frame, at the target address.
                    let mut resumed = handled_context.unwrap_or_else(|| walk.clone());
                    resumed.rip = target_ip;
                    resumed.gpr[0] = return_value;
                    let mut bytes = [0u8; CONTEXT_SIZE];
                    bytes.copy_from_slice(&start);
                    context_into_bytes(&resumed, &mut bytes);
                    bytes[at::EFLAGS..at::EFLAGS + 4].copy_from_slice(&0x246u32.to_le_bytes());
                    return resume(call, &bytes);
                }
                walk = next;
            }
        }
    }
    // The target frame is not on the stack.
    s.set_last_error(ERROR_INVALID_PARAMETER);
    call.set_return_u64(0);
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for name in ["RtlCaptureStackBackTrace", "CaptureStackBackTrace"] {
        let s = state.clone();
        registry.register(
            "STACK.BACKTRACE.CAPTURE",
            Evidence::Inferred,
            DLLS,
            name,
            4,
            move |call| {
                let (skip, count, output, hash) = (
                    call.u64(0) as usize,
                    (call.u64(1) as usize).min(62),
                    call.u64(2) as usize,
                    call.u64(3) as usize,
                );
                if count == 0 || output == 0 {
                    return call.set_return_u64(0);
                }
                let frames = capture_frames(
                    &s,
                    &call.guest_registers(),
                    call.return_address(),
                    skip,
                    count,
                );
                let bytes: Vec<u8> = frames
                    .iter()
                    .flat_map(|address| address.to_le_bytes())
                    .collect();
                if s.host.write(output, &bytes).is_err() {
                    return call.set_return_u64(0);
                }
                if hash != 0 {
                    let value = frames.iter().fold(0u32, |value, address| {
                        value.wrapping_mul(37).wrapping_add(*address as u32)
                    });
                    let _ = s.host.write(hash, &value.to_le_bytes());
                }
                call.set_return_u64(frames.len() as u64);
            },
        );
    }
    // void RtlCaptureContext(CONTEXT *): the caller's state, as it will be
    // when this returns.
    let s = state.clone();
    registry.register(
        CONTEXT_CAPTURE,
        Evidence::Documented,
        DLLS,
        "RtlCaptureContext",
        1,
        move |call| {
            let bytes = captured_context(&call.guest_registers(), call.return_address());
            if s.host.write(call.u64(0) as usize, &bytes).is_err() {
                s.set_last_error(ERROR_NOACCESS);
            }
        },
    );

    // void RtlRestoreContext(CONTEXT *, EXCEPTION_RECORD *): continue the
    // guest from the context; this does not return.
    let s = state.clone();
    registry.register(
        CONTEXT_RESTORE,
        Evidence::Documented,
        DLLS,
        "RtlRestoreContext",
        2,
        move |call| {
            let Some(bytes) = read_bytes(&s, call.u64(0), CONTEXT_SIZE) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let context: [u8; CONTEXT_SIZE] = bytes.try_into().expect("CONTEXT_SIZE bytes");
            call.request_resume(&context);
        },
    );

    // PRUNTIME_FUNCTION RtlLookupFunctionEntry(ControlPc, PDWORD64 ImageBase,
    // PUNWIND_HISTORY_TABLE): a pointer into the image's `.pdata`, and the
    // image's base through the second argument; NULL (and a zero base if no
    // image has the address) if the code has no unwind information (a leaf).
    let s = state.clone();
    registry.register(
        UNWIND_FUNCTION_FIND,
        Evidence::Documented,
        DLLS,
        "RtlLookupFunctionEntry",
        3,
        move |call| {
            let (pc, base_out) = (call.u64(0), call.u64(1));
            let found = function_at(&s, pc);
            let base = found
                .as_ref()
                .map(|f| f.base)
                .or_else(|| module_of(&s, pc))
                .unwrap_or(0);
            if base_out != 0
                && s.host
                    .write(base_out as usize, &base.to_le_bytes())
                    .is_err()
            {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(found.map_or(0, |f| f.entry_address));
        },
    );

    // PVOID RtlPcToFileHeader(PVOID pc, PVOID *base): the base of the image
    // that contains `pc`, also through the second argument; NULL if none.
    let s = state.clone();
    registry.register(
        UNWIND_FUNCTION_FIND,
        Evidence::Documented,
        DLLS,
        "RtlPcToFileHeader",
        2,
        move |call| {
            let base = module_of(&s, call.u64(0)).unwrap_or(0);
            if call.u64(1) != 0
                && s.host
                    .write(call.u64(1) as usize, &base.to_le_bytes())
                    .is_err()
            {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            call.set_return_u64(base);
        },
    );

    // PEXCEPTION_ROUTINE RtlVirtualUnwind(HandlerType, ImageBase, ControlPc,
    // FunctionEntry, CONTEXT *, PVOID *HandlerData, PDWORD64 EstablisherFrame,
    // PKNONVOLATILE_CONTEXT_POINTERS): steps the context back to the caller
    // and returns the function's handler of the kind asked for (1: exception,
    // 2: unwind), or NULL. Context pointers are not filled in.
    let s = state.clone();
    registry.register(
        UNWIND_STEP,
        Evidence::Documented,
        DLLS,
        "RtlVirtualUnwind",
        8,
        move |call| {
            let (kind, base, pc, entry, context_ptr) = (
                call.u64(0) as u32,
                call.u64(1),
                call.u64(2),
                call.u64(3),
                call.u64(4),
            );
            let (data_out, frame_out) = (call.u64(5), call.u64(6));
            let (Some(record), Some(mut bytes)) = (
                read_bytes(&s, entry, 12),
                read_bytes(&s, context_ptr, CONTEXT_SIZE),
            ) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let word = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().expect("4 bytes"));
            let function = RuntimeFunction {
                begin: word(0),
                end: word(4),
                unwind_info: word(8),
            };
            let mut context = context_from_bytes(&bytes);
            let memory = GuestMemory(s.host);
            let Ok(unwound) = tequila_unwind::virtual_unwind(
                &memory,
                base,
                &function,
                pc,
                &mut context,
                kind & 3 != 0,
            ) else {
                return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
            };
            context_into_bytes(&context, &mut bytes);
            if s.host.write(context_ptr as usize, &bytes).is_err() {
                return fail(&s, call, 0, ERROR_NOACCESS);
            }
            if frame_out != 0 {
                let _ = s
                    .host
                    .write(frame_out as usize, &unwound.establisher_frame.to_le_bytes());
            }
            let handler = unwound.handler.filter(|h| {
                (kind & 1 != 0 && h.kind.exception) || (kind & 2 != 0 && h.kind.unwind)
            });
            if let Some(h) = handler {
                if data_out != 0 {
                    let _ = s
                        .host
                        .write(data_out as usize, &(base + u64::from(h.data)).to_le_bytes());
                }
                call.set_return_u64(base + u64::from(h.rva));
            } else {
                call.set_return_u64(0);
            }
        },
    );

    // void RaiseException(DWORD code, DWORD flags, DWORD count, const ULONG_PTR *arguments)
    let s = state.clone();
    registry.register(
        EXCEPTION_RAISE,
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "RaiseException",
        4,
        move |call| {
            let (code, flags, count, args) = (
                call.u64(0) as u32,
                call.u64(1) as u32,
                call.u64(2) as usize,
                call.u64(3),
            );
            let count = count.min(MAX_PARAMETERS);
            let mut parameters = Vec::new();
            if args != 0 && count > 0 {
                match read_bytes(&s, args, count * 8) {
                    Some(b) => parameters.extend(
                        b.chunks_exact(8)
                            .map(|c| u64::from_le_bytes(c.try_into().expect("8 bytes"))),
                    ),
                    None => return fail(&s, call, 0, ERROR_NOACCESS),
                }
            }
            // Only the noncontinuable flag is the caller's to set.
            let record = GuestRecord::new(
                code,
                flags & EXCEPTION_NONCONTINUABLE,
                call.return_address(),
                &parameters,
            );
            let context = captured_context(&call.guest_registers(), call.return_address());
            raise(&s, call, record, context);
        },
    );

    // void RtlRaiseException(EXCEPTION_RECORD *)
    let s = state.clone();
    registry.register(
        EXCEPTION_RAISE,
        Evidence::Documented,
        DLLS,
        "RtlRaiseException",
        1,
        move |call| {
            let Some(bytes) = read_bytes(&s, call.u64(0), 160) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let mut record = GuestRecord([0; 160]);
            record.0.copy_from_slice(&bytes);
            let context = captured_context(&call.guest_registers(), call.return_address());
            raise(&s, call, record, context);
        },
    );

    // void RtlUnwindEx(PVOID TargetFrame, PVOID TargetIp, EXCEPTION_RECORD *,
    // PVOID ReturnValue, CONTEXT *, UNWIND_HISTORY_TABLE *)
    let s = state.clone();
    registry.register(
        EXCEPTION_UNWIND,
        Evidence::Documented,
        DLLS,
        "RtlUnwindEx",
        6,
        move |call| {
            unwind_ex(&s, call, call.u64(0), call.u64(1), call.u64(2), call.u64(3));
        },
    );
    // void RtlUnwind(PVOID TargetFrame, PVOID TargetIp, EXCEPTION_RECORD *, PVOID ReturnValue)
    let s = state.clone();
    registry.register(
        EXCEPTION_UNWIND,
        Evidence::Documented,
        DLLS,
        "RtlUnwind",
        4,
        move |call| {
            unwind_ex(&s, call, call.u64(0), call.u64(1), call.u64(2), call.u64(3));
        },
    );

    // LPTOP_LEVEL_EXCEPTION_FILTER SetUnhandledExceptionFilter(filter): the previous one
    let s = state.clone();
    registry.register(
        EXCEPTION_HANDLER_SET,
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "SetUnhandledExceptionFilter",
        1,
        move |call| {
            let previous =
                std::mem::replace(&mut s.seh.lock().expect("seh mutex").filter, call.u64(0));
            call.set_return_u64(previous);
        },
    );
    registry.register(
        EXCEPTION_HANDLER_SET,
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "UnhandledExceptionFilter",
        1,
        |call| call.set_return_u64(0), // EXCEPTION_CONTINUE_SEARCH
    );
    // PVOID AddVectoredExceptionHandler(ULONG first, PVECTORED_EXCEPTION_HANDLER):
    // a cookie for RemoveVectoredExceptionHandler; ULONG RemoveVectoredExceptionHandler(cookie)
    for (dlls, name) in [
        (DLLS, "RtlAddVectoredExceptionHandler"),
        (DLLS, "AddVectoredExceptionHandler"),
    ] {
        let s = state.clone();
        registry.register(
            EXCEPTION_HANDLER_SET,
            Evidence::Documented,
            dlls,
            name,
            2,
            move |call| {
                let mut seh = s.seh.lock().expect("seh mutex");
                seh.next_cookie += 1;
                let cookie = seh.next_cookie;
                if call.u64(0) != 0 {
                    seh.vectored.insert(0, (cookie, call.u64(1)));
                } else {
                    seh.vectored.push((cookie, call.u64(1)));
                }
                call.set_return_u64(cookie);
            },
        );
    }
    for name in [
        "RtlRemoveVectoredExceptionHandler",
        "RemoveVectoredExceptionHandler",
    ] {
        let s = state.clone();
        registry.register(
            EXCEPTION_HANDLER_SET,
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let mut seh = s.seh.lock().expect("seh mutex");
                let before = seh.vectored.len();
                seh.vectored.retain(|(c, _)| *c != call.u64(0));
                call.set_return_u64(u64::from(seh.vectored.len() != before));
            },
        );
    }

    // EXCEPTION_DISPOSITION __C_specific_handler(EXCEPTION_RECORD *, PVOID
    // EstablisherFrame, CONTEXT *, DISPATCHER_CONTEXT *): the language handler
    // of C's `__try`/`__except`/`__finally`. The scope table (after the
    // function's unwind information) lists, as RVAs, each `__try`'s range, its
    // filter (1 is "always") and where its `__except` block continues; a
    // `__finally` has no continuation and a termination handler in the
    // filter's place.
    let s = state.clone();
    registry.register(
        EXCEPTION_HANDLER_C,
        Evidence::Documented,
        &[
            "ntdll.dll",
            "kernel32.dll",
            "msvcrt.dll",
            "ucrtbase.dll",
            "vcruntime140.dll",
            "kernelbase.dll",
        ],
        "__C_specific_handler",
        4,
        move |call| {
            const CONTINUE_EXECUTION: u64 = 0;
            const CONTINUE_SEARCH: u64 = 1;
            let (record, frame, context) = (call.u64(0), call.u64(1), call.u64(2));
            let (Some(rec), Some(dc)) =
                (read_bytes(&s, record, 160), read_bytes(&s, call.u64(3), 80))
            else {
                return call.set_return_u64(CONTINUE_SEARCH);
            };
            let quad =
                |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().expect("8 bytes"));
            let (control_pc, base, table) = (quad(&dc, 0), quad(&dc, 8), quad(&dc, 56));
            let code = u32::from_le_bytes(rec[0..4].try_into().expect("4 bytes"));
            let flags = u32::from_le_bytes(rec[4..8].try_into().expect("4 bytes"));
            let rva = control_pc.wrapping_sub(base) as u32;
            let Some(count) = s.host_u32(table) else {
                return call.set_return_u64(CONTINUE_SEARCH);
            };
            let mut scopes = Vec::new();
            for i in 0..count.min(4096) as u64 {
                let Some(e) = read_bytes(&s, table + 4 + i * 16, 16) else {
                    break;
                };
                let f = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().expect("4 bytes"));
                scopes.push((f(0), f(4), f(8), f(12)));
            }
            let unwinding = flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) != 0;
            for (begin, end, handler, jump) in scopes {
                if rva < begin || rva >= end {
                    continue;
                }
                if !unwinding {
                    if jump == 0 {
                        continue; // a __finally: nothing to filter
                    }
                    let verdict = if handler == 1 {
                        EXCEPTION_EXECUTE_HANDLER
                    } else {
                        let mut pointers = GuestScratch([0; 96]);
                        pointers.0[0..8].copy_from_slice(&record.to_le_bytes());
                        pointers.0[8..16].copy_from_slice(&context.to_le_bytes());
                        // Safety: a filter is `LONG (EXCEPTION_POINTERS *, PVOID frame)`.
                        match unsafe {
                            tequila_abi::call(
                                (base + u64::from(handler)) as usize,
                                &[Arg::Int(pointers.0.as_ptr() as u64), Arg::Int(frame)],
                            )
                        } {
                            Ok(r) if r.exited() => return call.request_exit(u64::from(r.as_u32())),
                            Ok(r) => r.as_u32() as i32,
                            Err(_) => 0,
                        }
                    };
                    if verdict == EXCEPTION_CONTINUE_EXECUTION {
                        return call.set_return_u64(CONTINUE_EXECUTION);
                    }
                    if verdict == EXCEPTION_EXECUTE_HANDLER {
                        // Unwind to this frame and continue in the __except
                        // block. This does not return.
                        return unwind_ex(
                            &s,
                            call,
                            frame,
                            base + u64::from(jump),
                            record,
                            u64::from(code),
                        );
                    }
                } else if jump == 0 && handler != 0 {
                    // A __finally block: run it (abnormal termination).
                    // Safety: a termination handler is `void (BOOLEAN, PVOID frame)`.
                    if let Ok(r) = unsafe {
                        tequila_abi::call(
                            (base + u64::from(handler)) as usize,
                            &[Arg::Int(1), Arg::Int(frame)],
                        )
                    } {
                        if r.exited() {
                            return call.request_exit(u64::from(r.as_u32()));
                        }
                    }
                }
            }
            call.set_return_u64(CONTINUE_SEARCH);
        },
    );

    // The entry a hardware fault is delivered to: `void fault(FaultFrame *)`.
    // The host saved the machine state on the guest's stack; this builds the
    // exception a Windows program would have seen, and raises it there.
    let s = state.clone();
    registry.register(
        EXCEPTION_FAULT,
        Evidence::Inferred,
        &[FAULT_DLL],
        FAULT_FUNCTION,
        1,
        move |call| {
            let Some(bytes) = read_bytes(&s, call.u64(0), std::mem::size_of::<FaultFrame>()) else {
                return call.request_exit(0xC000_0005);
            };
            // Safety: `FaultFrame` is plain integers, and `bytes` is exactly its size.
            let frame: FaultFrame =
                unsafe { std::ptr::read_unaligned(bytes.as_ptr() as *const FaultFrame) };
            // A breakpoint set by the diagnostic probe (TEQUILA_PROBE_BP) is
            // serviced and the guest resumed here, never raised at the guest.
            if super::probe::enabled(&s) {
                super::probe::arm(&s);
                let kind = FaultKind::from_u32(frame.kind);
                if let Some(breakpoint @ (FaultKind::Breakpoint | FaultKind::SingleStep)) = kind {
                    let is_breakpoint = matches!(breakpoint, FaultKind::Breakpoint);
                    if super::probe::on_trap(&s, call, &frame, is_breakpoint) {
                        return;
                    }
                }
            }
            let stack = read_bytes(&s, frame.gpr[4], 128).map(|bytes| {
                bytes
                    .chunks_exact(8)
                    .map(|word| {
                        format!("{:#x}", u64::from_le_bytes(word.try_into().expect("qword")))
                    })
                    .collect::<Vec<_>>()
            });
            let bad_object = read_bytes(&s, frame.gpr[1], 32).map(|bytes| {
                bytes
                    .chunks_exact(8)
                    .map(|word| {
                        format!("{:#x}", u64::from_le_bytes(word.try_into().expect("qword")))
                    })
                    .collect::<Vec<_>>()
            });
            s.emit(
                "EXCEPTION.FAULT.DETAIL",
                None,
                serde_json::json!({
                    "rip": format!("{:#x}", frame.rip),
                    "address": format!("{:#x}", frame.address),
                    "kind": frame.kind,
                    "access": frame.access,
                    "rax": format!("{:#x}", frame.gpr[0]),
                    "rcx": format!("{:#x}", frame.gpr[1]),
                    "rdx": format!("{:#x}", frame.gpr[2]),
                    "rbx": format!("{:#x}", frame.gpr[3]),
                    "rsp": format!("{:#x}", frame.gpr[4]),
                    "rbp": format!("{:#x}", frame.gpr[5]),
                    "rsi": format!("{:#x}", frame.gpr[6]),
                    "rdi": format!("{:#x}", frame.gpr[7]),
                    "stack": stack,
                    "object": bad_object,
                }),
                serde_json::json!({}),
            );
            let (code, address, parameters): (u32, u64, Vec<u64>) =
                match FaultKind::from_u32(frame.kind) {
                    Some(FaultKind::AccessViolation) => (
                        0xC000_0005,
                        frame.rip,
                        vec![
                            match frame.access {
                                ACCESS_WRITE => 1,
                                ACCESS_EXECUTE => 8,
                                _ => 0,
                            },
                            frame.address,
                        ],
                    ),
                    Some(FaultKind::IntegerDivideByZero) => (0xC000_0094, frame.rip, vec![]),
                    Some(FaultKind::IntegerOverflow) => (0xC000_0095, frame.rip, vec![]),
                    Some(FaultKind::FloatDivideByZero) => (0xC000_008E, frame.rip, vec![]),
                    Some(FaultKind::FloatInvalidOperation) => (0xC000_0090, frame.rip, vec![]),
                    Some(FaultKind::FloatOverflow) => (0xC000_0091, frame.rip, vec![]),
                    Some(FaultKind::FloatUnderflow) => (0xC000_0093, frame.rip, vec![]),
                    Some(FaultKind::FloatInexact) => (0xC000_008F, frame.rip, vec![]),
                    Some(FaultKind::IllegalInstruction) => (0xC000_001D, frame.rip, vec![]),
                    // An `int3`: reported at the instruction, resumed after it.
                    Some(FaultKind::Breakpoint) => (0x8000_0003, frame.rip.wrapping_sub(1), vec![]),
                    Some(FaultKind::DataMisaligned) => (0x8000_0002, frame.rip, vec![]),
                    Some(FaultKind::SingleStep) => (0x8000_0004, frame.rip, vec![]),
                    Some(FaultKind::StackOverflow) => (0xC000_00FD, frame.rip, vec![]),
                    None => (0xC000_0005, frame.rip, vec![]),
                };
            let mut context = vec![0u8; CONTEXT_SIZE];
            let mut regs = Context::default();
            regs.gpr = frame.gpr;
            regs.rip = frame.rip;
            regs.xmm = frame.xmm;
            context_into_bytes(&regs, &mut context);
            context[at::FLAGS..at::FLAGS + 4].copy_from_slice(&CONTEXT_CAPTURED.to_le_bytes());
            context[at::MXCSR..at::MXCSR + 4].copy_from_slice(&frame.mxcsr.to_le_bytes());
            context[at::EFLAGS..at::EFLAGS + 4]
                .copy_from_slice(&(frame.eflags as u32).to_le_bytes());
            raise(
                &s,
                call,
                GuestRecord::new(code, 0, address, &parameters),
                context,
            );
        },
    );

    // int _setjmp(jmp_buf, frame), _setjmpex, setjmp, __intrinsic_setjmp(ex):
    // saves what a caller's caller needs (the non-volatile registers, the
    // stack pointer as it will be after the return, the return address, the
    // floating-point control words and XMM6..XMM15) in the buffer, in the
    // layout of the C runtime's `_JUMP_BUFFER` (256 bytes), and returns 0.
    // `longjmp` continues from it.
    const RUNTIMES: &[&str] = &["ucrtbase.dll", "msvcrt.dll", "vcruntime140.dll"];
    for name in [
        "_setjmp",
        "_setjmpex",
        "setjmp",
        "__intrinsic_setjmp",
        "__intrinsic_setjmpex",
    ] {
        let s = state.clone();
        registry.register(
            JUMP_SET,
            Evidence::Documented,
            RUNTIMES,
            name,
            2,
            move |call| {
                let regs = call.guest_registers();
                let mut buffer = vec![0u8; 256];
                let quads = [
                    call.u64(1),
                    regs.rbx,
                    regs.rsp,
                    regs.rbp,
                    regs.rsi,
                    regs.rdi,
                    regs.r12,
                    regs.r13,
                    regs.r14,
                    regs.r15,
                    call.return_address(),
                ];
                for (i, q) in quads.iter().enumerate() {
                    buffer[i * 8..i * 8 + 8].copy_from_slice(&q.to_le_bytes());
                }
                buffer[88..92].copy_from_slice(&0x1F80u32.to_le_bytes()); // MxCsr
                buffer[92..94].copy_from_slice(&0x27Fu16.to_le_bytes()); // FpCsr
                for (i, x) in regs.xmm.iter().enumerate() {
                    buffer[96 + i * 16..112 + i * 16].copy_from_slice(&x.to_le_bytes());
                }
                if s.host.write(call.u64(0) as usize, &buffer).is_err() {
                    return fail(&s, call, 0, ERROR_NOACCESS);
                }
                call.set_return_u64(0);
            },
        );
    }
    // void longjmp(jmp_buf, int value): the matching `_setjmp` returns again,
    // with `value` (1 if it is 0). The frames between are abandoned; their
    // termination handlers are not run.
    let s = state.clone();
    registry.register(
        JUMP_LONG,
        Evidence::Documented,
        RUNTIMES,
        "longjmp",
        2,
        move |call| {
            let Some(b) = read_bytes(&s, call.u64(0), 256) else {
                return fail(&s, call, 0, ERROR_NOACCESS);
            };
            let quad =
                |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().expect("8 bytes"));
            let mut context = Context::default();
            context.gpr[3] = quad(1); // rbx
            context.gpr[tequila_unwind::RSP] = quad(2);
            context.gpr[tequila_unwind::RBP] = quad(3);
            context.gpr[6] = quad(4);
            context.gpr[7] = quad(5);
            for i in 0..4 {
                context.gpr[12 + i] = quad(6 + i);
            }
            context.rip = quad(10);
            let value = call.u64(1) as u32;
            context.gpr[0] = u64::from(if value == 0 { 1 } else { value });
            for i in 0..10 {
                context.xmm[6 + i] =
                    u128::from_le_bytes(b[96 + i * 16..112 + i * 16].try_into().expect("16 bytes"));
            }
            let mut bytes = [0u8; CONTEXT_SIZE];
            context_into_bytes(&context, &mut bytes);
            bytes[at::FLAGS..at::FLAGS + 4].copy_from_slice(&CONTEXT_CAPTURED.to_le_bytes());
            bytes[at::MXCSR..at::MXCSR + 4].copy_from_slice(&0x1F80u32.to_le_bytes());
            bytes[at::EFLAGS..at::EFLAGS + 4].copy_from_slice(&0x246u32.to_le_bytes());
            resume(call, &bytes);
        },
    );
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
        assert_eq!(
            u64::from_le_bytes(bytes[0x98..0xA0].try_into().unwrap()),
            0x1004
        );
        assert_eq!(
            u64::from_le_bytes(bytes[0xF8..0x100].try_into().unwrap()),
            0x1_4000_1234
        );
        assert_eq!(
            u128::from_le_bytes(bytes[0x200..0x210].try_into().unwrap()),
            6 << 64 | 0xAB
        );
    }
}
