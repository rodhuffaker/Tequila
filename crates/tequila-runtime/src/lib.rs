//! tequila-runtime: running mapped Windows images (Phase 3 / TQ7).
//!
//! Where `tequila-loader` stops at "the bytes are in place, correctly
//! addressed, with the right permissions", this crate makes them run:
//! [`GuestStack`] gives the guest a stack of the size its PE header asks
//! for, and [`run_entry_point`] transfers control to the image's entry
//! point on it through the Win64 trampoline and reports the result.
//!
//! What "runs" means so far is deliberately narrow. An image is executed
//! only if nothing it needs is missing: no import table to resolve
//! (TQ8-TQ10), no TLS to set up, no TEB. Anything else is refused with a
//! specific [`RuntimeError`] *before* any guest code executes, rather than
//! being allowed to jump through an unfilled import table. Every run is
//! recorded as events, with the call event written before control
//! transfers so that a guest crash still leaves a record of what was
//! executing.

mod entry;
mod error;
mod stack;

pub use entry::{run_entry_point, EntryOutcome};
pub use error::RuntimeError;
pub use stack::{GuestStack, MAX_STACK_SIZE, MIN_STACK_SIZE};

#[cfg(test)]
mod tests;
