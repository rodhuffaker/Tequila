//! tequila-fs: the Windows filesystem namespace (Phase 8 / TQ16).
//!
//! Windows paths are a namespace, not a filesystem layout. A guest sees
//! `C:\Program Files\Foo\data.dat`; this crate turns such a name into a host
//! path, or into a device, without pretending the host has a `C:` drive.
//!
//! * [`parse`] is pure: it applies Windows' path rules (drive-absolute,
//!   drive-relative, rooted and relative forms, `\\?\` extended paths, both
//!   separators, `.` and `..`, trailing dots and spaces, illegal characters,
//!   device names) and yields an absolute, normalized [`Parsed`] path.
//! * A [`Namespace`] says which host directory each drive letter is. Nothing
//!   else about a drive exists: a letter with no mapping is simply not there.
//! * [`resolve`] walks a parsed path through the host, matching each name
//!   case-insensitively (Windows names are case-insensitive; the host's are
//!   not), preferring an exact match, and reports where the path lands or
//!   would land.
//! * [`WinCwd`] is a process's current directory, as a Windows path.
//!
//! What is deliberately absent, and recorded in docs/BEHAVIOR_LEDGER.md:
//! UNC paths, volume and device paths other than the null device and the
//! console, short (8.3) names, alternate data streams, symbolic links and
//! reparse points, and the 260-character `MAX_PATH` rules.

mod namespace;
mod parse;
mod resolve;

pub use namespace::Namespace;
pub use parse::{parse, AbsPath, Device, Parsed, PathError, WinCwd};
pub use resolve::{resolve, Resolution, ResolveError};
