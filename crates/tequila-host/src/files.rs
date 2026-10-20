//! The host's view of files: what Tequila's filesystem behaviors need from
//! the machine underneath, in host terms (host paths, host errors).
//!
//! Nothing here is Windows: no drive letters, no `\`, no dispositions. The
//! Windows namespace and its rules are layered above (`tequila-fs`, the
//! runtime's adapters); a backend only has to open, read, write and list.

use std::io;
use std::path::Path;

/// Why a host file operation failed, in host-neutral terms. The adapters
/// above decide which Windows error each becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileErrorKind {
    NotFound,
    AlreadyExists,
    PermissionDenied,
    /// A byte-range lock conflicts with another open file description.
    Busy,
    IsADirectory,
    NotADirectory,
    DirectoryNotEmpty,
    InvalidInput,
    /// The host has no space, or too many files are open, or similar.
    ResourceExhausted,
    Other,
}

#[derive(Debug)]
pub struct FileError {
    pub kind: FileErrorKind,
    pub source: io::Error,
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.source)
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// How to open a host file. The Windows create/open dispositions are
/// translated into these by the adapter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenMode {
    pub read: bool,
    pub write: bool,
    /// Create the file if it does not exist.
    pub create: bool,
    /// Create it, failing if it already exists (atomically).
    pub create_new: bool,
    /// Empty it if it exists.
    pub truncate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub kind: EntryKind,
    pub size: u64,
}

/// What an open file is, as far as a program can tell (`GetFileType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A regular file.
    Disk,
    /// A terminal or other character device.
    Char,
    Pipe,
    /// The null device: reads end immediately, writes vanish.
    Null,
}

/// The process's own standard streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdio {
    In,
    Out,
    Err,
}

/// An open host file or stream.
///
/// Positions belong to the caller: a seekable file is read and written at
/// an explicit `offset`, so several handles to one file (and, later, several
/// threads) need no shared cursor in the host. A stream (`seekable() ==
/// false`) is read and written sequentially and ignores offsets.
pub trait HostFile: Send + Sync {
    fn read(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FileError>;
    fn write(&self, offset: u64, data: &[u8]) -> Result<usize, FileError>;
    /// Current size; `Err` for a stream.
    fn size(&self) -> Result<u64, FileError>;
    fn set_len(&self, len: u64) -> Result<(), FileError>;
    fn sync(&self) -> Result<(), FileError>;
    /// Locks a byte range in this open file description. A backend without
    /// range-lock support must report that it cannot honor the request.
    fn lock_range(
        &self,
        _offset: u64,
        _length: u64,
        _exclusive: bool,
        _wait: bool,
    ) -> Result<(), FileError> {
        Err(FileError {
            kind: FileErrorKind::Other,
            source: io::Error::new(io::ErrorKind::Unsupported, "byte-range locks unsupported"),
        })
    }
    /// Releases a previously locked byte range.
    fn unlock_range(&self, _offset: u64, _length: u64) -> Result<(), FileError> {
        Err(FileError {
            kind: FileErrorKind::Other,
            source: io::Error::new(io::ErrorKind::Unsupported, "byte-range locks unsupported"),
        })
    }
    fn kind(&self) -> FileKind;
    fn seekable(&self) -> bool {
        self.kind() == FileKind::Disk
    }
}

/// A named file type offered by a native picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogFilter {
    pub name: String,
    pub patterns: Vec<String>,
}

/// A successful picker selection. Filter indices are one-based; zero means none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogSelection {
    pub path: std::path::PathBuf,
    pub filter_index: u32,
}

/// Parameters supplied to a host's native common-file picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogRequest {
    /// Whether the picker selects an existing file or a save destination.
    pub save: bool,
    pub filters: Vec<FileDialogFilter>,
    pub filter_index: u32,
    /// Initial host directory, translated by the Windows adapter.
    pub initial_path: Option<std::path::PathBuf>,
    /// Initial filename, if the guest supplied one.
    pub initial_name: Option<String>,
    /// Optional title supplied by the guest.
    pub title: Option<String>,
}

/// Host filesystem primitives.
pub trait HostFiles {
    /// Returns the selected host path from a native file picker.
    /// Backends without an interactive picker
    /// should return `None`, which the Windows adapter treats as cancellation.
    fn pick_file(&self, _request: &FileDialogRequest) -> Option<FileDialogSelection> {
        None
    }
    /// Confirms replacement of a final mapped host path that the picker did
    /// not itself check (for example, after a default extension was appended).
    /// A non-interactive backend refuses rather than silently overwriting.
    fn confirm_overwrite(&self, _path: &Path) -> bool {
        false
    }
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn HostFile>, FileError>;
    fn stat(&self, path: &Path) -> Result<Metadata, FileError>;
    /// Whether the path itself is a symbolic link, without following it.
    /// Namespace resolvers use this to prevent a guest path escaping a
    /// mapped drive root through a host link.
    fn is_symlink(&self, path: &Path) -> Result<bool, FileError>;
    /// Resolves a host path through symbolic links. Callers must check the
    /// resulting path against explicitly mapped roots before using it.
    fn canonicalize(&self, path: &Path) -> Result<std::path::PathBuf, FileError>;
    /// The entry names in a directory (not `.` or `..`).
    fn list_dir(&self, path: &Path) -> Result<Vec<String>, FileError>;
    fn remove_file(&self, path: &Path) -> Result<(), FileError>;
    fn create_dir(&self, path: &Path) -> Result<(), FileError>;
    fn remove_dir(&self, path: &Path) -> Result<(), FileError>;
    /// One of the process's standard streams.
    fn stdio(&self, which: Stdio) -> Box<dyn HostFile>;
    /// The null device.
    fn null(&self) -> Box<dyn HostFile>;
}
