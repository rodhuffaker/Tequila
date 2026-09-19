//! tequila-abi: the Microsoft x64 calling-convention boundary (Phase 4 /
//! TQ6).
//!
//! Tequila runs Windows code directly in the host process, so a call into
//! guest code has to translate from the host's System V AMD64 convention
//! to Win64. [`call`] does that: given the address of a Win64 function and
//! its arguments, it lays out the shadow space and stack arguments, aligns
//! the stack, loads the argument registers, transfers control, and returns
//! whatever the callee left in `RAX` and `XMM0` as a [`ReturnValue`].
//!
//! Guest-to-host calls (callbacks, and later Windows imports) need no
//! assembly: a Rust `extern "win64" fn` already speaks the convention, and
//! the compiler saves the registers the two conventions disagree about.
//!
//! This crate owns the unsafe foreign-ABI boundary. Nothing above it should
//! need `unsafe` to *describe* a call, only to assert that the target
//! address really is Win64 code.
//!
//! [`call_on_stack`] does the same on a caller-supplied stack, which is how
//! the runtime gives guest code a stack of the size its PE header asks for.
//!
//! Not handled here, by design: allocating that stack, the TEB/`gs`
//! segment Windows code expects, exception unwinding, and structured
//! events for calls. Those belong to the runtime; this crate is the
//! mechanical transfer of control.

#[cfg(not(target_arch = "x86_64"))]
compile_error!("tequila-abi supports x86-64 hosts only");

mod arg;
mod call;
mod error;

pub use arg::{Arg, ReturnValue};
pub use call::{call, call_on_stack, MAX_ARGS};
pub use error::AbiError;

#[cfg(test)]
mod tests;
