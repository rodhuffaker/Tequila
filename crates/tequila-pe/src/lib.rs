//! Tequila's own PE32+ parser (Phase 2 / TQ2).
//!
//! This does not wrap an existing PE-parsing crate: understanding the
//! format ourselves, with our own error handling for hostile/malformed
//! input, is the point of this phase. See docs/ARCHITECTURE.md.

mod coff;
mod dos;
mod error;
mod exceptions;
mod exports;
mod image;
mod imports;
mod optional;
mod reader;
mod relocations;
mod resources;
mod sections;
mod tls;

pub use coff::{CoffHeader, Machine, PE_SIGNATURE};
pub use dos::{DosHeader, MZ_MAGIC};
pub use error::PeError;
pub use exceptions::RuntimeFunction;
pub use exports::ExportedFunction;
pub use image::{PeImage, PeImage32};
pub use imports::{ImportedFunction, ImportedModule};
pub use optional::{
    DataDirectory, DataDirectoryIndex, OptionalHeader32, OptionalHeader64, PE32_MAGIC,
    PE32_PLUS_MAGIC,
};
pub use relocations::{Relocation, RelocationType};
pub use resources::{
    ResourceDataEntry, ResourceDirectory, ResourceEntry, ResourceId, ResourceNode,
};
pub use sections::{SectionHeader, SectionTable};
pub use tls::{TlsDirectory, TlsDirectory32};

#[cfg(test)]
mod tests;
