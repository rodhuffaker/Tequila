use std::fmt;

use tequila_abi::AbiError;
use tequila_memory::MemoryError;
use tequila_pe::Machine;

/// Why an image was not run, or could not be. Every variant other than
/// `Memory` and `Abi` is a refusal made before guest code executed.
#[derive(Debug)]
pub enum RuntimeError {
    /// Only x86-64 images can run on the host CPU.
    UnsupportedMachine(Machine),
    /// A DLL has no process entry point: its entry is `DllMain`, which
    /// needs module-load semantics (TQ13).
    NotAnExecutable,
    /// The image imports functions, and there is no import resolution yet.
    UnresolvedImports,
    /// The image has a TLS directory, and there is no TLS setup yet.
    UnsupportedTls,
    /// The entry point does not lie inside an executable section.
    EntryPointNotExecutable {
        rva: u32,
    },
    Memory(MemoryError),
    Abi(AbiError),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::UnsupportedMachine(m) => {
                write!(f, "cannot run a {m:?} image on an x86-64 host")
            }
            RuntimeError::NotAnExecutable => write!(f, "image is a DLL, not an executable"),
            RuntimeError::UnresolvedImports => {
                write!(f, "image has imports, which cannot be resolved yet")
            }
            RuntimeError::UnsupportedTls => {
                write!(f, "image has a TLS directory, which is not supported yet")
            }
            RuntimeError::EntryPointNotExecutable { rva } => {
                write!(
                    f,
                    "entry point {rva:#x} is not inside an executable section"
                )
            }
            RuntimeError::Memory(e) => write!(f, "{e}"),
            RuntimeError::Abi(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RuntimeError::Memory(e) => Some(e),
            RuntimeError::Abi(e) => Some(e),
            _ => None,
        }
    }
}

impl From<MemoryError> for RuntimeError {
    fn from(e: MemoryError) -> Self {
        RuntimeError::Memory(e)
    }
}

impl From<AbiError> for RuntimeError {
    fn from(e: AbiError) -> Self {
        RuntimeError::Abi(e)
    }
}
