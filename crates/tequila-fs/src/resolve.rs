use std::path::{Path, PathBuf};

use tequila_host::{EntryKind, FileError, HostFiles};

use crate::namespace::Namespace;
use crate::parse::AbsPath;

/// Where a parsed path lands on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// The host path. If the final component did not exist it is the parent
    /// (resolved with the host's spelling) joined with the name as written,
    /// so creating there keeps the case the guest chose.
    pub host: PathBuf,
    /// What is there now, or `None` if the final component does not exist.
    pub existing: Option<EntryKind>,
}

#[derive(Debug)]
pub enum ResolveError {
    /// The drive is not mapped.
    NoSuchDrive,
    /// A directory on the way does not exist, or is not a directory.
    PathNotFound,
    /// A component cannot be a name on the host: `.` or `..` (which an
    /// extended path leaves literal, and which would otherwise walk the
    /// host's directory structure), or a name containing a host separator or
    /// NUL.
    InvalidName,
    Host(FileError),
}

/// Finds the entry in `dir` named `name`, ignoring case, and returns the
/// host's spelling. An exact match wins; among several case variants the
/// first in name order is taken, so the answer is deterministic.
fn find(files: &dyn HostFiles, dir: &Path, name: &str) -> Result<Option<String>, FileError> {
    match files.stat(&dir.join(name)) {
        Ok(_) => return Ok(Some(name.to_string())),
        Err(error) if error.kind == tequila_host::FileErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let wanted = name.to_lowercase();
    Ok(files
        .list_dir(dir)?
        .into_iter()
        .find(|candidate| candidate.to_lowercase() == wanted))
}

fn is_symlink(files: &dyn HostFiles, path: &Path) -> Result<bool, ResolveError> {
    match files.is_symlink(path) {
        Ok(value) => Ok(value),
        Err(error) if error.kind == tequila_host::FileErrorKind::NotFound => {
            Err(ResolveError::PathNotFound)
        }
        Err(error) => Err(ResolveError::Host(error)),
    }
}

/// Whether a symlink target stays within a mapped drive or an explicitly
/// configured guest-path alias. This permits standard Wine folder links
/// without opening arbitrary host paths.
fn is_mapped_target(namespace: &Namespace, files: &dyn HostFiles, target: &Path) -> bool {
    namespace
        .drives()
        .map(|(_, root)| root)
        .chain(namespace.alias_roots())
        .any(|root| {
            files
                .canonicalize(root)
                .map(|mapped| target.starts_with(mapped))
                .unwrap_or(false)
        })
}

/// Whether `name` could be one entry in a host directory. This is a
/// security boundary, not tidiness: a component that fails it must never be
/// joined onto a host path, or it would reach outside the drive's root.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// Resolves `path` on the host through `namespace`.
pub fn resolve(
    namespace: &Namespace,
    files: &dyn HostFiles,
    path: &AbsPath,
) -> Result<Resolution, ResolveError> {
    let root = namespace
        .drive_root(path.drive)
        .ok_or(ResolveError::NoSuchDrive)?;
    // Checked up front, before any host access, so nothing is ever created
    // or probed at an escaped location.
    if !path.components.iter().all(|c| is_plain_name(c)) {
        return Err(ResolveError::InvalidName);
    }
    let mut current = root.to_path_buf();
    if is_symlink(files, &current)? {
        return Err(ResolveError::PathNotFound);
    }
    match files.stat(&current) {
        Ok(m) if m.kind == EntryKind::Directory => {}
        _ => return Err(ResolveError::PathNotFound),
    }

    let count = path.components.len();
    for (i, component) in path.components.iter().enumerate() {
        let last = i + 1 == count;
        match find(files, &current, component).map_err(ResolveError::Host)? {
            Some(actual) => {
                let next = current.join(&actual);
                if is_symlink(files, &next)? {
                    // Follow a host link only when its resolved target is
                    // inside a drive the caller explicitly mapped.
                    let target = files.canonicalize(&next).map_err(ResolveError::Host)?;
                    if !is_mapped_target(namespace, files, &target) {
                        return Err(ResolveError::PathNotFound);
                    }
                    current = target;
                } else {
                    current = next;
                }
                if !last {
                    match files.stat(&current) {
                        Ok(m) if m.kind == EntryKind::Directory => {}
                        _ => return Err(ResolveError::PathNotFound),
                    }
                }
            }
            None if last => {
                return Ok(Resolution {
                    host: current.join(component),
                    existing: None,
                });
            }
            None => return Err(ResolveError::PathNotFound),
        }
    }

    let existing = files.stat(&current).map_err(ResolveError::Host)?.kind;
    Ok(Resolution {
        host: current,
        existing: Some(existing),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tequila_host_linux::LinuxHost;

    use super::*;
    use crate::parse::{parse, Parsed, WinCwd};

    struct Fixture {
        ns: Namespace,
        root: PathBuf,
    }

    fn fixture(name: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("tequila-fs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Program Files/Foo")).unwrap();
        fs::write(root.join("Program Files/Foo/data.dat"), b"x").unwrap();
        fs::write(root.join("readme.TXT"), b"hi").unwrap();
        fs::create_dir_all(root.join("Users")).unwrap();
        let mut ns = Namespace::new();
        assert!(ns.map_drive('c', &root));
        Fixture { ns, root }
    }

    fn resolve_str(f: &Fixture, input: &str) -> Result<Resolution, ResolveError> {
        let cwd = WinCwd::root('C');
        let Parsed::Path(p) = parse(input, &cwd).unwrap() else {
            panic!("device")
        };
        resolve(&f.ns, &LinuxHost::new(), &p)
    }

    #[test]
    fn names_match_case_insensitively_and_report_the_hosts_spelling() {
        let f = fixture("case");
        let r = resolve_str(&f, r"C:\PROGRAM FILES\foo\DATA.DAT").unwrap();
        assert_eq!(r.host, f.root.join("Program Files/Foo/data.dat"));
        assert_eq!(r.existing, Some(EntryKind::File));
        let r = resolve_str(&f, r"c:/README.txt").unwrap();
        assert_eq!(r.host, f.root.join("readme.TXT"));
    }

    #[test]
    fn a_missing_final_component_keeps_the_guests_spelling_for_creation() {
        let f = fixture("create");
        let r = resolve_str(&f, r"C:\program files\FOO\New File.TXT").unwrap();
        assert_eq!(r.existing, None);
        // Parent directories in the host's case, the new name as written.
        assert_eq!(r.host, f.root.join("Program Files/Foo/New File.TXT"));
    }

    #[test]
    fn missing_or_non_directory_parents_are_path_not_found() {
        let f = fixture("parents");
        assert!(matches!(
            resolve_str(&f, r"C:\nope\x"),
            Err(ResolveError::PathNotFound)
        ));
        assert!(matches!(
            resolve_str(&f, r"C:\readme.txt\x"),
            Err(ResolveError::PathNotFound)
        ));
        assert!(matches!(
            resolve_str(&f, r"C:\Users\a\b\c"),
            Err(ResolveError::PathNotFound)
        ));
    }

    #[test]
    fn the_drive_root_resolves_and_unmapped_drives_do_not_exist() {
        let f = fixture("roots");
        let r = resolve_str(&f, r"C:\").unwrap();
        assert_eq!(
            (r.host.as_path(), r.existing),
            (f.root.as_path(), Some(EntryKind::Directory))
        );
        assert!(matches!(
            resolve_str(&f, r"D:\x"),
            Err(ResolveError::NoSuchDrive)
        ));
        let mut broken = Namespace::new();
        broken.map_drive('Z', f.root.join("missing"));
        let Parsed::Path(p) = parse(r"Z:\x", &WinCwd::root('Z')).unwrap() else {
            panic!()
        };
        assert!(matches!(
            resolve(&broken, &LinuxHost::new(), &p),
            Err(ResolveError::PathNotFound)
        ));
    }

    #[test]
    fn an_exact_match_beats_a_case_variant_and_ties_are_deterministic() {
        let f = fixture("ambiguous");
        fs::write(f.root.join("Users/File"), b"1").unwrap();
        fs::write(f.root.join("Users/file"), b"2").unwrap();
        fs::write(f.root.join("Users/FILE"), b"3").unwrap();
        // Exact spellings resolve to themselves.
        for exact in ["File", "file", "FILE"] {
            let r = resolve_str(&f, &format!(r"C:\Users\{exact}")).unwrap();
            assert_eq!(r.host, f.root.join("Users").join(exact));
        }
        // Another spelling picks the first in name order, every time.
        let first = resolve_str(&f, r"C:\Users\fIlE").unwrap().host;
        assert_eq!(first, f.root.join("Users/FILE"));
        assert_eq!(resolve_str(&f, r"C:\Users\fIlE").unwrap().host, first);
    }

    #[test]
    fn dotdot_cannot_climb_out_of_the_drive_root() {
        let f = fixture("escape");
        // Normalization happens in `parse`, so ordinary paths never carry
        // `..` to the resolver.
        let r = resolve_str(&f, r"C:\Users\..\..\..\..\readme.txt").unwrap();
        assert_eq!(r.host, f.root.join("readme.TXT"));
    }

    /// Extended paths are taken literally, so `..`, and a `/` (a literal
    /// character there, but a separator on the host), reach the resolver.
    /// None of them may ever be joined onto a host path. A file placed
    /// *outside* the drive root is the witness.
    #[test]
    fn extended_paths_cannot_escape_the_drive_root_by_any_spelling() {
        let outside = f_outside("witness");
        let f = fixture("escape2");
        let secret = outside.join("secret.txt");
        fs::write(&secret, b"outside the root").unwrap();
        let up = |n: usize| "..\\".repeat(n);
        let relative = pathdiff(&f.root, &outside);
        for spelling in [
            format!(r"\\?\C:\{}secret.txt", up(20)),
            format!(r"\\?\C:\Users\..\..\{relative}\secret.txt"),
            format!(r"\\?\C:\a/../../{relative}/secret.txt"),
            format!(r"\\?\C:\..\{relative}\secret.txt"),
            r"\\?\C:\Users\.".to_string(),
            r"\\?\C:\.\readme.txt".to_string(),
            "\\\\?\\C:\\x\0y".to_string(),
        ] {
            let Ok(Parsed::Path(p)) = parse(&spelling, &WinCwd::root('C')) else {
                continue;
            };
            match resolve(&f.ns, &LinuxHost::new(), &p) {
                Err(ResolveError::InvalidName) | Err(ResolveError::PathNotFound) => {}
                Ok(r) => assert!(
                    r.host.starts_with(&f.root),
                    "{spelling:?} resolved outside the drive root: {:?}",
                    r.host
                ),
                Err(e) => panic!("{spelling:?}: {e:?}"),
            }
        }
        // And the plain literal cases are refused outright.
        let Parsed::Path(p) = parse(r"\\?\C:\Users\..\readme.txt", &WinCwd::root('C')).unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            resolve(&f.ns, &LinuxHost::new(), &p),
            Err(ResolveError::InvalidName)
        ));
        let Parsed::Path(p) = parse(r"\\?\C:\a/b", &WinCwd::root('C')).unwrap() else {
            panic!()
        };
        assert!(matches!(
            resolve(&f.ns, &LinuxHost::new(), &p),
            Err(ResolveError::InvalidName)
        ));
    }

    fn f_outside(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tequila-fs-outside-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `target` as a path relative to `from`, spelled with `..\` steps and
    /// `\` separators.
    fn pathdiff(from: &Path, target: &Path) -> String {
        let from: Vec<_> = from.components().collect();
        let target: Vec<_> = target.components().collect();
        let common = from.iter().zip(&target).take_while(|(a, b)| a == b).count();
        let mut parts: Vec<String> = vec!["..".into(); from.len() - common];
        parts.extend(
            target[common..]
                .iter()
                .map(|c| c.as_os_str().to_string_lossy().into_owned()),
        );
        parts.join("\\")
    }

    #[test]
    fn namespace_mapping_rules() {
        let mut ns = Namespace::new();
        assert!(!ns.map_drive('1', "/x") && !ns.map_drive(':', "/x"));
        assert!(ns.map_drive('d', "/d") && ns.map_drive('C', "/c"));
        assert_eq!(ns.drive_root('D'), Some(Path::new("/d")));
        assert_eq!(ns.first_drive(), Some('C'));
        assert_eq!(ns.drives().map(|(l, _)| l).collect::<String>(), "CD");
        assert_eq!(ns.drive_root('E'), None);
    }
}
