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

    /// Translates a host picker selection into the most specific mapped drive.
    /// Paths outside the namespace and names that Windows cannot represent fail.
    pub fn windows_path(&self, selected: &Path) -> Option<String> {
        let (letter, relative) = self
            .drives()
            .filter_map(|(letter, root)| {
                selected
                    .strip_prefix(root)
                    .ok()
                    .map(|p| (letter, p, root.components().count()))
            })
            .max_by_key(|(_, _, depth)| *depth)
            .map(|(letter, relative, _)| (letter, relative))?;
        let mut names = Vec::new();
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                return None;
            };
            let name = name.to_str()?;
            if name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                || name.ends_with(['.', ' '])
            {
                return None;
            }
            names.push(name);
        }
        let result = format!("{letter}:\\{}", names.join("\\"));
        match crate::parse(&result, &crate::WinCwd::root(letter)).ok()? {
            crate::Parsed::Path(path) if path.to_windows() == result => Some(result),
            _ => None,
        }
    }

    /// The first mapped drive, which is where a process starts if nothing
    /// says otherwise.
    pub fn first_drive(&self) -> Option<char> {
        self.drives.keys().next().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_paths_stay_inside_the_mapped_namespace() {
        let mut namespace = Namespace::new();
        namespace.map_drive('C', "/tmp/documents");
        namespace.map_drive('D', "/tmp/documents/nested");
        assert_eq!(
            namespace.windows_path(Path::new("/tmp/documents/sample.rtf")),
            Some(r"C:\sample.rtf".into())
        );
        assert_eq!(
            namespace.windows_path(Path::new("/tmp/documents/nested/é.txt")),
            Some(r"D:\é.txt".into())
        );
        for invalid in [
            "/tmp/documents-other/a.txt",
            "/tmp/documents/../escape",
            "/tmp/documents/CON",
            "/tmp/documents/a:b",
            "/tmp/documents/trailing.",
        ] {
            assert_eq!(
                namespace.windows_path(Path::new(invalid)),
                None,
                "{invalid}"
            );
        }
    }
}
