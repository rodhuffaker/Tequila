//! The behaviors Tequila implements.
//!
//! A behavior is named for what it does (`PROCESS.EXIT`), not for the
//! Windows function that asks for it. Each behavior module registers the
//! ABI symbols that mean it: the adapter there does the Win64 translation
//! (which argument is the exit code, how wide it is), and the behavior
//! itself is written in terms of Tequila's own types.
//!
//! Behaviors are added when an application first needs them; see
//! docs/BEHAVIOR_MODEL.md.

mod process;

pub use process::{ExitCode, PROCESS_EXIT};

use crate::registry::Registry;

/// A registry holding every behavior Tequila implements so far.
pub fn builtin_registry() -> Registry<'static> {
    let mut registry = Registry::new();
    process::register(&mut registry);
    registry
}
