use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Which host directory each drive letter is. A drive letter with no
/// mapping does not exist: paths on it are simply not found. There is no
/// default `C:` and no fake tree beneath one: only what is mapped is there.
#[derive(Debug, Clone, Default)]
pub struct Namespace {
    drives: BTreeMap<char, PathBuf>,
    aliases: Vec<PathAlias>,
}

/// A guest path explicitly backed by a host directory. Wine commonly uses
/// this for `C:\\users\\name\\Documents`, which is a host symlink outside
/// the mapped `drive_c` tree.
#[derive(Debug, Clone)]
struct PathAlias {
    guest_prefix: String,
    host_root: PathBuf,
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

    /// Maps a guest directory path to a host directory without exposing a
    /// second drive letter. The CLI uses this for the standard Wine Documents
    /// symlink; callers must choose the host root explicitly.
    pub fn map_path_alias(
        &mut self,
        guest_prefix: impl Into<String>,
        host_root: impl Into<PathBuf>,
    ) {
        self.aliases.push(PathAlias {
            guest_prefix: guest_prefix
                .into()
                .trim_end_matches(['\\', '/'])
                .to_string(),
            host_root: host_root.into(),
        });
    }

    /// Host roots explicitly exposed through guest path aliases.
    pub(crate) fn alias_roots(&self) -> impl Iterator<Item = &Path> {
        self.aliases.iter().map(|alias| alias.host_root.as_path())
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
        let drive = self
            .drives()
            .filter_map(|(letter, root)| {
                selected
                    .strip_prefix(root)
                    .ok()
                    .map(|p| (format!("{letter}:\\"), p, root.components().count()))
            })
            .map(|(prefix, relative, depth)| (prefix, relative, depth));
        let alias = self.aliases.iter().filter_map(|alias| {
            selected.strip_prefix(&alias.host_root).ok().map(|p| {
                (
                    format!("{}\\", alias.guest_prefix),
                    p,
                    alias.host_root.components().count(),
                )
            })
        });
        let (prefix, relative, _) = drive.chain(alias).max_by_key(|(_, _, depth)| *depth)?;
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
        let result = format!("{prefix}{}", names.join("\\"));
        let drive = result.chars().next()?;
        match crate::parse(&result, &crate::WinCwd::root(drive)).ok()? {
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
