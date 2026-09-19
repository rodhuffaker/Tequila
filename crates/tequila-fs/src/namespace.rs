use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Which host directory each drive letter is. A drive letter with no
/// mapping does not exist: paths on it are simply not found. There is no
/// default `C:` and no fake tree beneath one: only what is mapped is there.
#[derive(Debug, Clone, Default)]
pub struct Namespace {
    drives: BTreeMap<char, PathBuf>,
}

impl Namespace {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `letter` (case-insensitive, `A`-`Z`) refer to `host_root`.
    /// Returns false, changing nothing, if `letter` is not a drive letter.
    pub fn map_drive(&mut self, letter: char, host_root: impl Into<PathBuf>) -> bool {
        if !letter.is_ascii_alphabetic() {
            return false;
        }
        self.drives
            .insert(letter.to_ascii_uppercase(), host_root.into());
        true
    }

    pub fn drive_root(&self, letter: char) -> Option<&Path> {
        self.drives
            .get(&letter.to_ascii_uppercase())
            .map(PathBuf::as_path)
    }

    /// The mapped drives, in letter order.
    pub fn drives(&self) -> impl Iterator<Item = (char, &Path)> {
        self.drives.iter().map(|(l, p)| (*l, p.as_path()))
    }

    /// The first mapped drive, which is where a process starts if nothing
    /// says otherwise.
    pub fn first_drive(&self) -> Option<char> {
        self.drives.keys().next().copied()
    }
}
