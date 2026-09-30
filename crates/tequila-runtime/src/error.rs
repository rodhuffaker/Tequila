use std::fmt;

use tequila_abi::AbiError;
use tequila_loader::LoaderError;
use tequila_memory::MemoryError;
use tequila_pe::Machine;

/// Why an image was not run to completion. `UnresolvedImportCalled` is a
/// guest that ran and was stopped; `Memory`, `Loader` and `Abi` are host
/// failures; the rest are refusals made before guest code executed.
#[derive(Debug)]
pub enum RuntimeError {
    /// Only x86-64 images can run on the host CPU.
    UnsupportedMachine(Machine),
    /// A DLL has no process entry point: its entry is `DllMain`, which
    /// needs module-load semantics (TQ13).
    NotAnExecutable,
    /// The guest called an imported function that no behavior implements.
    /// The guest was stopped at that call; `dll` is normalized (lowercase,
    /// with extension) and `function` is a name or `#<ordinal>`.
    UnresolvedImportCalled {
        dll: String,
        function: String,
    },
    /// The image has a TLS directory, and there is no TLS setup yet.
    /// An image's TLS directory names memory outside the image, or asks
    /// for an absurd amount.
    MalformedTls,
    /// The entry point does not lie inside an executable section.
    EntryPointNotExecutable {
        rva: u32,
    },
    /// An application DLL was found but could not be mapped.
    ModuleLoad {
        dll: String,
        error: LoaderError,
    },
    /// An application DLL was mapped but cannot be run (wrong kind of
    /// image, or a feature not supported yet).
    InvalidModule {
        dll: String,
        reason: &'static str,
    },
    /// `importer` imports `function` from an application DLL that does not
    /// export it. Windows refuses to start the process in this case.
    ImportNotFound {
        importer: String,
        dll: String,
        function: String,
    },
    /// An application DLL's `DllMain` returned FALSE for
    /// `DLL_PROCESS_ATTACH`.
    DllInitFailed {
        dll: String,
    },
    Memory(MemoryError),
    Loader(LoaderError),
    Abi(AbiError),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::UnsupportedMachine(m) => {
                write!(f, "cannot run a {m:?} image on an x86-64 host")
            }
            RuntimeError::NotAnExecutable => write!(f, "image is a DLL, not an executable"),
            RuntimeError::UnresolvedImportCalled { dll, function } => {
                write!(f, "guest called {dll}!{function}, which is not implemented")
            }
            RuntimeError::MalformedTls => {
                write!(
                    f,
                    "image has a TLS directory that names memory outside the image"
                )
            }
            RuntimeError::EntryPointNotExecutable { rva } => {
                write!(
                    f,
                    "entry point {rva:#x} is not inside an executable section"
                )
            }
            RuntimeError::ModuleLoad { dll, error } => {
                write!(f, "cannot load {dll}: {error}")
            }
            RuntimeError::InvalidModule { dll, reason } => {
                write!(f, "cannot load {dll}: it {reason}")
            }
            RuntimeError::ImportNotFound {
                importer,
                dll,
                function,
            } => write!(
                f,
                "{importer} imports {dll}!{function}, which {dll} does not export"
            ),
            RuntimeError::DllInitFailed { dll } => {
                write!(f, "{dll} failed to initialize (DllMain returned FALSE)")
            }
            RuntimeError::Memory(e) => write!(f, "{e}"),
            RuntimeError::Loader(e) => write!(f, "{e}"),
            RuntimeError::Abi(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RuntimeError::ModuleLoad { error, .. } => Some(error),
            RuntimeError::Memory(e) => Some(e),
            RuntimeError::Loader(e) => Some(e),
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

impl From<LoaderError> for RuntimeError {
    fn from(e: LoaderError) -> Self {
        RuntimeError::Loader(e)
    }
}

impl From<AbiError> for RuntimeError {
    fn from(e: AbiError) -> Self {
        RuntimeError::Abi(e)
    }
}
