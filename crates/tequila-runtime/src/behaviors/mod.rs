//! The behaviors Tequila implements.
//!
//! A behavior is named for what it does (`PROCESS.EXIT`, `MEMORY.ALLOCATE`),
//! not for the Windows function that asks for it. Each behavior module
//! registers the ABI symbols that mean it: the adapter there does the
//! Win64 translation (which argument is what, how wide it is, which
//! Windows error code a failure becomes), and the work itself is done by
//! Tequila's own crates in terms of Tequila's own types.
//!
//! Behaviors are added when an application first needs them; see
//! docs/BEHAVIOR_MODEL.md, and docs/BEHAVIOR_LEDGER.md for what each rests on.

mod error;
mod heap;
mod memory;
mod process;
mod state;
mod win32;

use std::sync::Arc;

use tequila_host::HostMemory;

use crate::registry::Registry;

pub use error::{ERROR_GET, ERROR_SET};
pub use heap::{
    HEAP_ALLOCATE, HEAP_CREATE, HEAP_DESTROY, HEAP_FREE, HEAP_PROCESS, HEAP_REALLOCATE, HEAP_SIZE,
};
pub use memory::{MEMORY_ALLOCATE, MEMORY_FREE, MEMORY_PROTECT};
pub use process::{ExitCode, PROCESS_EXIT};

/// A registry holding every behavior Tequila implements so far, over a
/// fresh process's state: its own address space, heaps and last-error
/// value, all allocated through `host`. Registries do not share state, so
/// each is, in effect, one process.
pub fn builtin_registry<'h, H: HostMemory + Sync + 'h>(host: &'h H) -> Registry<'h> {
    let state = Arc::new(state::ProcessState::new(host));
    let mut registry = Registry::new();
    process::register(&mut registry);
    error::register(&mut registry, &state);
    memory::register(&mut registry, &state);
    heap::register(&mut registry, &state);
    registry
}
