use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use tequila_host::{
    EntryKind, FileError, FileErrorKind, FileKind, HostFile, HostFiles, Metadata, OpenMode, Stdio,
};

use crate::LinuxHost;

fn error(source: io::Error) -> FileError {
    let kind = match source.raw_os_error() {
        Some(libc::ENOENT) => FileErrorKind::NotFound,
        Some(libc::EEXIST) => FileErrorKind::AlreadyExists,
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => FileErrorKind::PermissionDenied,
        Some(libc::EISDIR) => FileErrorKind::IsADirectory,
        Some(libc::ENOTDIR) => FileErrorKind::NotADirectory,
        Some(libc::ENOTEMPTY) => FileErrorKind::DirectoryNotEmpty,
        Some(libc::EINVAL | libc::ENAMETOOLONG | libc::ELOOP) => FileErrorKind::InvalidInput,
        Some(libc::ENOSPC | libc::EMFILE | libc::ENFILE | libc::EDQUOT) => {
            FileErrorKind::ResourceExhausted
        }
        _ => match source.kind() {
            io::ErrorKind::NotFound => FileErrorKind::NotFound,
            io::ErrorKind::AlreadyExists => FileErrorKind::AlreadyExists,
            io::ErrorKind::PermissionDenied => FileErrorKind::PermissionDenied,
            _ => FileErrorKind::Other,
        },
    };
    FileError { kind, source }
}

/// A regular host file, read and written at explicit offsets.
struct DiskFile(fs::File);

impl HostFile for DiskFile {
    fn read(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FileError> {
        self.0.read_at(buf, offset).map_err(error)
    }

    fn write(&self, offset: u64, data: &[u8]) -> Result<usize, FileError> {
        self.0.write_at(data, offset).map_err(error)
    }

    fn size(&self) -> Result<u64, FileError> {
        self.0.metadata().map(|m| m.len()).map_err(error)
    }

    fn set_len(&self, len: u64) -> Result<(), FileError> {
        self.0.set_len(len).map_err(error)
    }

    fn sync(&self) -> Result<(), FileError> {
        self.0.sync_all().map_err(error)
    }

    fn lock_range(
        &self,
        offset: u64,
        length: u64,
        exclusive: bool,
        wait: bool,
    ) -> Result<(), FileError> {
        let length = i64::try_from(length)
            .map_err(|_| error(io::Error::from_raw_os_error(libc::EOVERFLOW)))?;
        let mut lock = libc::flock {
            l_type: if exclusive {
                libc::F_WRLCK as libc::c_short
            } else {
                libc::F_RDLCK as libc::c_short
            },
            l_whence: libc::SEEK_SET as libc::c_short,
            l_start: i64::try_from(offset)
                .map_err(|_| error(io::Error::from_raw_os_error(libc::EOVERFLOW)))?,
            l_len: length,
            l_pid: 0,
        };
        let command = if wait {
            libc::F_OFD_SETLKW
        } else {
            libc::F_OFD_SETLK
        };
        // Safety: `lock` is a valid `flock`; the fd remains owned by `self`.
        let result =
            unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&self.0), command, &mut lock) };
        if result == -1 {
            return Err(lock_error(io::Error::last_os_error()));
        }
        Ok(())
    }

    fn unlock_range(&self, offset: u64, length: u64) -> Result<(), FileError> {
        let mut lock = libc::flock {
            l_type: libc::F_UNLCK as libc::c_short,
            l_whence: libc::SEEK_SET as libc::c_short,
            l_start: i64::try_from(offset)
                .map_err(|_| error(io::Error::from_raw_os_error(libc::EOVERFLOW)))?,
            l_len: i64::try_from(length)
                .map_err(|_| error(io::Error::from_raw_os_error(libc::EOVERFLOW)))?,
            l_pid: 0,
        };
        // Safety: `lock` is a valid `flock`; the fd remains owned by `self`.
        let result = unsafe {
            libc::fcntl(
                std::os::fd::AsRawFd::as_raw_fd(&self.0),
                libc::F_OFD_SETLK,
                &mut lock,
            )
        };
        if result == -1 {
            return Err(error(io::Error::last_os_error()));
        }
        Ok(())
    }

    fn kind(&self) -> FileKind {
        FileKind::Disk
    }
}

fn lock_error(source: io::Error) -> FileError {
    if matches!(source.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) {
        FileError {
            kind: FileErrorKind::Busy,
            source,
        }
    } else {
        error(source)
    }
}

/// One of the process's standard streams, read and written sequentially
/// with no user-space buffering, so output interleaves with the host
/// process's own in the order it happened.
struct StdStream {
    fd: libc::c_int,
}

impl StdStream {
    fn stat_mode(&self) -> Option<libc::mode_t> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // Safety: `st` is a valid destination for fstat.
        let rc = unsafe { libc::fstat(self.fd, st.as_mut_ptr()) };
        (rc == 0).then(|| unsafe { st.assume_init() }.st_mode & libc::S_IFMT)
    }
}

impl HostFile for StdStream {
    fn read(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FileError> {
        // Safety: `buf` is valid for `buf.size()` bytes.
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            return Err(error(io::Error::last_os_error()));
        }
        Ok(n as usize)
    }

    fn write(&self, _offset: u64, data: &[u8]) -> Result<usize, FileError> {
        // Safety: `data` is valid for `data.size()` bytes.
        let n = unsafe { libc::write(self.fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            return Err(error(io::Error::last_os_error()));
        }
        Ok(n as usize)
    }

    fn size(&self) -> Result<u64, FileError> {
        Err(error(io::Error::from_raw_os_error(libc::ESPIPE)))
    }

    fn set_len(&self, _len: u64) -> Result<(), FileError> {
        Err(error(io::Error::from_raw_os_error(libc::EINVAL)))
    }

    fn sync(&self) -> Result<(), FileError> {
        // Streams have no buffers of ours to flush.
        Ok(())
    }

    fn kind(&self) -> FileKind {
        // Safety: isatty only inspects the descriptor.
        if unsafe { libc::isatty(self.fd) } == 1 {
            return FileKind::Char;
        }
        match self.stat_mode() {
            Some(libc::S_IFREG) => FileKind::Disk,
            Some(libc::S_IFCHR) => FileKind::Char,
            _ => FileKind::Pipe,
        }
    }

    fn seekable(&self) -> bool {
        false
    }
}

/// The null device: reads end at once, writes are accepted and discarded.
struct NullFile;

impl HostFile for NullFile {
    fn read(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize, FileError> {
        Ok(0)
    }

    fn write(&self, _offset: u64, data: &[u8]) -> Result<usize, FileError> {
        Ok(data.len())
    }

    fn size(&self) -> Result<u64, FileError> {
        Ok(0)
    }

    fn set_len(&self, _len: u64) -> Result<(), FileError> {
        Ok(())
    }

    fn sync(&self) -> Result<(), FileError> {
        Ok(())
    }

    fn kind(&self) -> FileKind {
        FileKind::Null
    }

    fn seekable(&self) -> bool {
        false
    }
}

impl HostFiles for LinuxHost {
    fn pick_file(
        &self,
        request: &tequila_host::FileDialogRequest,
    ) -> Option<tequila_host::FileDialogSelection> {
        eprintln!(
            "FILE-PICKER request save={} title={:?} initial_path={:?} initial_name={:?} filter_index={} filters={:?} interactive={} display={:?} wayland={:?}",
            request.save,
            request.title,
            request.initial_path,
            request.initial_name,
            request.filter_index,
            request.filters,
            self.interactive,
            std::env::var_os("DISPLAY"),
            std::env::var_os("WAYLAND_DISPLAY"),
        );
        if !self.interactive
            || (std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none())
        {
            eprintln!("FILE-PICKER unavailable reason=non_interactive_or_no_display");
            return None;
        }
        match gtk_pick_file(request) {
            Ok(Some(selection)) => {
                eprintln!(
                    "FILE-PICKER backend=gtk outcome=selected path={:?}",
                    selection.path
                );
                return Some(selection);
            }
            Ok(None) => {
                eprintln!("FILE-PICKER backend=gtk outcome=cancelled");
                return None;
            }
            Err(()) => eprintln!("FILE-PICKER backend=gtk outcome=failed; trying=zenity"),
        }
        // Zenity cannot report the file chooser's active filter. Select the
        // type explicitly, then offer only that filter in the file chooser.
        let mut filter_index = request.filter_index;
        if request.filters.len() > 1 {
            let mut types = std::process::Command::new("zenity");
            types.args([
                "--list",
                "--radiolist",
                "--title=File type",
                "--column=Select",
                "--column=Index",
                "--column=File type",
                "--hide-column=2",
                "--print-column=2",
            ]);
            for (i, filter) in request.filters.iter().enumerate() {
                types
                    .arg(if i + 1 == filter_index as usize {
                        "TRUE"
                    } else {
                        "FALSE"
                    })
                    .arg((i + 1).to_string())
                    .arg(&filter.name);
            }
            let output = match types.output() {
                Ok(output) => output,
                Err(error) => {
                    eprintln!("FILE-PICKER backend=zenity stage=filter_spawn error={error}");
                    return None;
                }
            };
            if !output.status.success() {
                eprintln!(
                    "FILE-PICKER backend=zenity stage=filter_exit status={} stderr={:?}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr),
                );
                return None;
            }
            filter_index = match std::str::from_utf8(&output.stdout)
                .ok()
                .and_then(|value| value.trim().parse().ok())
            {
                Some(index) => index,
                None => {
                    eprintln!(
                        "FILE-PICKER backend=zenity stage=filter_parse stdout={:?}",
                        String::from_utf8_lossy(&output.stdout),
                    );
                    return None;
                }
            };
        }
        let mut command = std::process::Command::new("zenity");
        command.arg("--file-selection");
        if let Some(filter) = filter_index
            .checked_sub(1)
            .and_then(|i| request.filters.get(i as usize))
        {
            let patterns = gtk_patterns(&filter.patterns).join(" ");
            command.arg(format!(
                "--file-filter={} | {}",
                filter.name.replace('|', " "),
                patterns
            ));
        }
        if request.save {
            command.args(["--save", "--confirm-overwrite"]);
        }
        if let Some(title) = &request.title {
            command.arg(format!("--title={title}"));
        }
        if let Some(directory) = &request.initial_path {
            let mut initial = directory.clone();
            if let Some(name) = &request.initial_name {
                initial.push(name);
            } else {
                initial.push("");
            }
            command.arg(format!("--filename={}", initial.display()));
        }
        let output = match command.output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("FILE-PICKER backend=zenity stage=chooser_spawn error={error}");
                return None;
            }
        };
        if !output.status.success() {
            eprintln!(
                "FILE-PICKER backend=zenity stage=chooser_exit status={} stderr={:?}",
                output.status,
                String::from_utf8_lossy(&output.stderr),
            );
            return None;
        }
        use std::os::unix::ffi::OsStringExt;
        let mut path = output.stdout;
        if path.last() == Some(&b'\n') {
            path.pop();
        }
        let Some(selection) = (!path.is_empty()).then(|| tequila_host::FileDialogSelection {
            path: std::ffi::OsString::from_vec(path).into(),
            filter_index,
        }) else {
            eprintln!("FILE-PICKER backend=zenity outcome=empty_selection");
            return None;
        };
        eprintln!(
            "FILE-PICKER backend=zenity outcome=selected path={:?}",
            selection.path
        );
        Some(selection)
    }

    fn confirm_overwrite(&self, path: &Path) -> bool {
        if !self.interactive
            || (std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none())
        {
            return false;
        }
        std::process::Command::new("zenity")
            .args([
                "--question",
                "--title=Confirm replacement",
                "--no-markup",
                "--ok-label=Replace",
                "--cancel-label=Cancel",
            ])
            .arg(format!("--text=Replace existing file?\n{}", path.display()))
            .status()
            .is_ok_and(|status| status.success())
    }

    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn HostFile>, FileError> {
        let mut options = OpenOptions::new();
        // The host refuses to create or truncate a file it was not asked to
        // write; Windows lets a caller create with read-only access, so the
        // host handle is writable whenever the open may modify the file, and
        // the access the *guest* asked for is enforced above this layer.
        let needs_write = mode.write || mode.create || mode.create_new || mode.truncate;
        options
            .read(mode.read || !needs_write)
            .write(needs_write)
            .create(mode.create && !mode.create_new)
            .create_new(mode.create_new)
            .truncate(mode.truncate);
        options
            .open(path)
            .map(|f| Box::new(DiskFile(f)) as Box<dyn HostFile>)
            .map_err(error)
    }

    fn stat(&self, path: &Path) -> Result<Metadata, FileError> {
        let m = fs::metadata(path).map_err(error)?;
        Ok(Metadata {
            kind: if m.is_dir() {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            size: m.len(),
        })
    }

    fn is_symlink(&self, path: &Path) -> Result<bool, FileError> {
        fs::symlink_metadata(path)
            .map(|metadata| metadata.file_type().is_symlink())
            .map_err(error)
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FileError> {
        fs::canonicalize(path).map_err(error)
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<String>, FileError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(error)? {
            let entry = entry.map_err(error)?;
            // A name that is not valid UTF-8 cannot be spelled in a
            // Windows path here, so it does not exist for the guest.
            if let Ok(name) = entry.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn remove_file(&self, path: &Path) -> Result<(), FileError> {
        fs::remove_file(path).map_err(error)
    }

    fn create_dir(&self, path: &Path) -> Result<(), FileError> {
        fs::create_dir(path).map_err(error)
    }

    fn remove_dir(&self, path: &Path) -> Result<(), FileError> {
        fs::remove_dir(path).map_err(error)
    }

    fn stdio(&self, which: Stdio) -> Box<dyn HostFile> {
        let fd = match which {
            Stdio::In => 0,
            Stdio::Out => 1,
            Stdio::Err => 2,
        };
        Box::new(StdStream { fd })
    }

    fn null(&self) -> Box<dyn HostFile> {
        Box::new(NullFile)
    }
}

fn gtk_pick_file(
    request: &tequila_host::FileDialogRequest,
) -> Result<Option<tequila_host::FileDialogSelection>, ()> {
    use std::io::Write;
    use std::process::Stdio;

    let payload = serde_json::json!({
        "save": request.save,
        "filters": request.filters.iter().map(|filter| serde_json::json!({
            "name": filter.name,
            "patterns": filter.patterns,
        })).collect::<Vec<_>>(),
        "filter_index": request.filter_index,
        "initial_path": request.initial_path.as_ref().and_then(|path| path.to_str()),
        "initial_name": request.initial_name,
        "title": request.title,
    });
    let mut child = std::process::Command::new("python3")
        .arg("-c")
        .arg(include_str!("../../../tools/tequila-file-dialog.py"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            eprintln!("FILE-PICKER backend=gtk stage=python_spawn error={error}");
        })?;
    child
        .stdin
        .take()
        .ok_or(())?
        .write_all(&serde_json::to_vec(&payload).map_err(|_| ())?)
        .map_err(|_| ())?;
    let output = child.wait_with_output().map_err(|_| ())?;
    if !output.status.success() {
        eprintln!(
            "FILE-PICKER backend=gtk stage=python_exit status={} stderr={:?}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
        );
        return Err(());
    }
    if output.stdout.is_empty() {
        return Ok(None);
    }
    let selected: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        eprintln!(
            "FILE-PICKER backend=gtk stage=response_parse error={error} stdout={:?}",
            String::from_utf8_lossy(&output.stdout),
        );
    })?;
    let path = selected["path"].as_str().ok_or_else(|| {
        eprintln!("FILE-PICKER backend=gtk stage=response_path_missing response={selected:?}");
    })?;
    let filter_index = selected["filter_index"].as_u64().ok_or_else(|| {
        eprintln!("FILE-PICKER backend=gtk stage=response_filter_missing response={selected:?}");
    })? as u32;
    Ok(Some(tequila_host::FileDialogSelection {
        path: path.into(),
        filter_index,
    }))
}

/// GTK filename patterns are case-sensitive. Expand ordinary ASCII letters
/// into case variants to approximate Windows filename-filter behavior. For
/// non-ASCII letters, use `*`: Rust's Unicode case mappings do not model
/// Windows' filename comparison rules, and some mappings expand to multiple
/// characters. This deliberately broadens the Zenity fallback rather than
/// hiding files with a case variant. If expansion would exceed 256 patterns,
/// replace literal ASCII letters with `?` for the same reason.
fn gtk_patterns(patterns: &[String]) -> Vec<String> {
    const MAX_VARIANTS: usize = 256;
    let mut result = Vec::new();
    for pattern in patterns {
        let pattern = if pattern == "*.*" { "*" } else { pattern };
        let pattern = pattern
            .chars()
            .map(|c| {
                if !c.is_ascii() && (c.is_lowercase() || c.is_uppercase()) {
                    '*'
                } else {
                    c
                }
            })
            .collect::<String>();
        let pattern = pattern.as_str();
        let letters = pattern.bytes().filter(u8::is_ascii_alphabetic).count();
        if letters > MAX_VARIANTS.trailing_zeros() as usize {
            result.push(
                pattern
                    .chars()
                    .map(|c| if c.is_ascii_alphabetic() { '?' } else { c })
                    .collect(),
            );
            continue;
        }
        let mut variants = vec![String::new()];
        for c in pattern.chars() {
            let choices = if c.is_ascii_alphabetic() {
                [c.to_ascii_lowercase(), c.to_ascii_uppercase()]
            } else {
                [c, c]
            };
            if choices[0] == choices[1] {
                for variant in &mut variants {
                    variant.push(c);
                }
            } else {
                let mut expanded = Vec::with_capacity(variants.len() * 2);
                for variant in variants {
                    let mut lower = variant.clone();
                    lower.push(choices[0]);
                    let mut upper = variant;
                    upper.push(choices[1]);
                    expanded.push(lower);
                    expanded.push(upper);
                }
                variants = expanded;
            }
        }
        result.extend(variants);
    }
    result.sort_unstable();
    result.dedup();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_filter_case_variants_and_dot_star_are_mapped_for_gtk() {
        let patterns = gtk_patterns(&["*.rTf".into(), "*.*".into()]);
        assert_eq!(patterns.len(), 9);
        assert!(patterns.contains(&"*.rtf".to_string()));
        assert!(patterns.contains(&"*.RTF".to_string()));
        assert!(patterns.contains(&"*.RtF".to_string()));
        assert!(patterns.contains(&"*".to_string()));
    }

    #[test]
    fn long_filter_patterns_use_a_case_insensitive_superset() {
        assert_eq!(gtk_patterns(&["*abcdefghij".into()]), ["*??????????"]);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tequila-hostfiles-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const RW: OpenMode = OpenMode {
        read: true,
        write: true,
        create: false,
        create_new: false,
        truncate: false,
    };

    #[test]
    fn positional_io_keeps_no_cursor_and_two_opens_are_independent() {
        let dir = scratch("io");
        let path = dir.join("f");
        let host = LinuxHost::new();
        let a = host
            .open(
                &path,
                OpenMode {
                    create_new: true,
                    ..RW
                },
            )
            .unwrap();
        assert_eq!(a.write(0, b"hello world").unwrap(), 11);
        assert_eq!(a.write(6, b"WORLD").unwrap(), 5);
        let mut buf = [0u8; 11];
        assert_eq!(a.read(0, &mut buf).unwrap(), 11);
        assert_eq!(&buf, b"hello WORLD");
        assert_eq!(a.size().unwrap(), 11);

        let b = host
            .open(
                &path,
                OpenMode {
                    read: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut tail = [0u8; 5];
        assert_eq!(b.read(6, &mut tail).unwrap(), 5);
        assert_eq!(&tail, b"WORLD");
        assert_eq!(
            b.read(11, &mut tail).unwrap(),
            0,
            "end of file reads zero bytes"
        );
        assert_eq!(
            b.read(100, &mut tail).unwrap(),
            0,
            "and so does far past it"
        );

        a.set_len(5).unwrap();
        assert_eq!(b.size().unwrap(), 5);
        a.set_len(20).unwrap();
        let mut grown = [9u8; 4];
        assert_eq!(b.read(16, &mut grown).unwrap(), 4);
        assert_eq!(grown, [0; 4], "extending zero-fills");
        a.sync().unwrap();
        assert!(a.seekable() && a.kind() == FileKind::Disk);
    }

    #[test]
    fn open_modes_map_to_create_and_truncate_behaviors() {
        let dir = scratch("modes");
        let path = dir.join("f");
        let host = LinuxHost::new();

        let missing = host.open(&path, RW).err().unwrap();
        assert_eq!(missing.kind, FileErrorKind::NotFound);

        // create without write access requested still creates.
        let f = host
            .open(
                &path,
                OpenMode {
                    read: true,
                    create: true,
                    ..Default::default()
                },
            )
            .unwrap();
        f.write(0, b"data").unwrap();
        drop(f);
        assert_eq!(fs::read(&path).unwrap(), b"data");

        let exists = host
            .open(
                &path,
                OpenMode {
                    create_new: true,
                    ..RW
                },
            )
            .err()
            .unwrap();
        assert_eq!(exists.kind, FileErrorKind::AlreadyExists);

        let f = host
            .open(
                &path,
                OpenMode {
                    truncate: true,
                    ..RW
                },
            )
            .unwrap();
        assert_eq!(f.size().unwrap(), 0);
        f.write(0, b"x").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"x");
    }

    #[test]
    fn stat_list_and_directory_operations() {
        let dir = scratch("dirs");
        let host = LinuxHost::new();
        fs::write(dir.join("b.txt"), b"12345").unwrap();
        fs::write(dir.join("A.TXT"), b"").unwrap();
        host.create_dir(&dir.join("sub")).unwrap();
        assert_eq!(
            host.create_dir(&dir.join("sub")).unwrap_err().kind,
            FileErrorKind::AlreadyExists
        );
        assert_eq!(
            host.create_dir(&dir.join("x/y")).unwrap_err().kind,
            FileErrorKind::NotFound
        );

        assert_eq!(host.list_dir(&dir).unwrap(), ["A.TXT", "b.txt", "sub"]);
        assert_eq!(
            host.stat(&dir.join("b.txt")).unwrap(),
            Metadata {
                kind: EntryKind::File,
                size: 5
            }
        );
        assert_eq!(
            host.stat(&dir.join("sub")).unwrap().kind,
            EntryKind::Directory
        );
        assert_eq!(
            host.stat(&dir.join("nope")).unwrap_err().kind,
            FileErrorKind::NotFound
        );
        assert_eq!(
            host.list_dir(&dir.join("b.txt")).unwrap_err().kind,
            FileErrorKind::NotADirectory
        );

        assert_eq!(
            host.remove_dir(&dir).unwrap_err().kind,
            FileErrorKind::DirectoryNotEmpty
        );
        host.remove_file(&dir.join("b.txt")).unwrap();
        assert_eq!(
            host.remove_file(&dir.join("b.txt")).unwrap_err().kind,
            FileErrorKind::NotFound
        );
        host.remove_dir(&dir.join("sub")).unwrap();
    }

    #[test]
    fn the_null_device_and_streams_report_what_they_are() {
        let host = LinuxHost::new();
        let null = host.null();
        assert_eq!(null.write(0, b"gone").unwrap(), 4);
        assert_eq!(null.read(0, &mut [0u8; 8]).unwrap(), 0);
        assert_eq!(null.kind(), FileKind::Null);
        assert!(!null.seekable());

        let out = host.stdio(Stdio::Out);
        assert!(!out.seekable());
        assert!(out.size().is_err());
        assert_eq!(out.write(0, b"").unwrap(), 0);
    }
}

impl tequila_host::HostClock for LinuxHost {
    fn utc_offset_seconds(&self, unix_seconds: i64) -> i32 {
        // Safety: `localtime_r` writes only the `tm` it is given, and reads
        // the time zone the C library already loaded.
        unsafe {
            let t: libc::time_t = unix_seconds as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&t, &mut tm).is_null() {
                return 0;
            }
            tm.tm_gmtoff as i32
        }
    }
}
