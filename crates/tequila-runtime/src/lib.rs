//! tequila-runtime: running mapped Windows images (Phase 3 / TQ7).
//!
//! Where `tequila-loader` stops at "the bytes are in place, correctly
//! addressed, with the right permissions", this crate makes them run:
//! [`GuestStack`] gives the guest a stack of the size its PE header asks
//! for, and [`run_entry_point`] transfers control to the image's entry
//! point on it through the Win64 trampoline and reports the result.
//!
//! Imports are where Windows meets Tequila. A [`Registry`] maps ABI symbols
//! (a DLL name and a function name) to named behaviors and the adapters
//! that translate a Win64 call into them; running an image binds its
//! imports against the registry, so each IAT slot enters the right
//! behavior, or, for an import nothing implements, stops the guest with a
//! diagnostic if it is ever called.
//!
//! What "runs" is still narrow: no TLS to set up and no TEB. An image that
//! needs either is refused with a specific [`RuntimeError`] *before* any
//! guest code executes. Every run is recorded as events, with the call
//! event written before control transfers so that a guest crash still
//! leaves a record of what was executing.

mod behaviors;
mod entry;
mod error;
mod evidence;
mod imports;
mod modules;
mod registry;
mod stack;

pub use behaviors::{
    builtin_registry, ExitCode, ERROR_GET, ERROR_SET, EVENT_CREATE, EVENT_OPEN, EVENT_RESET,
    EVENT_SET, HANDLE_ATTRIBUTES_GET, HANDLE_ATTRIBUTES_SET, HANDLE_CLOSE, HANDLE_DUPLICATE,
    HEAP_ALLOCATE, HEAP_CREATE, HEAP_DESTROY, HEAP_FREE, HEAP_PROCESS, HEAP_REALLOCATE, HEAP_SIZE,
    MEMORY_ALLOCATE, MEMORY_FREE, MEMORY_PROTECT, PROCESS_CURRENT, PROCESS_EXIT, PROCESS_ID_GET,
    THREAD_CURRENT, THREAD_ID_GET,
};
pub use entry::{run_entry_point, run_image, EntryOutcome};
pub use error::RuntimeError;
pub use evidence::Evidence;
pub use modules::{DirectoryModules, ModuleProvider, NoModules};
pub use registry::{Registry, Telemetry};
pub use stack::{GuestStack, MAX_STACK_SIZE, MIN_STACK_SIZE};

#[cfg(test)]
mod dll_tests;
#[cfg(test)]
mod tests;
